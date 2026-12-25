//! `wgrsd`, the only part of wgrs that runs as root. See `docs/ARCHITECTURE.md`.
//!
//! One thread, started by D-Bus activation, gone after a minute without calls.

mod bus;
mod calls;
mod counters;
mod netlink;
mod polkit;
mod rules;
mod service;
mod store;
mod systemd;
mod tunnels;

use async_executor::LocalExecutor;
use calls::Calls;
use futures_lite::{StreamExt as _, future};
use service::Service;
use std::{
    env, error::Error, ops::ControlFlow, os::unix::net::UnixDatagram, pin::pin, process::ExitCode, rc::Rc,
    time::Duration,
};
use wgrs_common::dbus::SERVICE;
use zbus::{Connection, MatchRule, MessageStream, fdo::RequestNameFlags, message::Type as MessageType};

const IDLE: Duration = Duration::from_secs(60);

/// How long calls that arrived while the daemon was about to exit may take. Everybody else waits
/// meanwhile, because the next instance starts only after this one is gone.
const GRACE: Duration = Duration::from_secs(3);

fn main() -> ExitCode {
    let executor = Rc::new(LocalExecutor::new());
    // As a task like all others: they switch between each other without a system call.
    let run = executor.spawn(run(executor.clone()));
    match async_io::block_on(executor.run(run)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

async fn run(executor: Rc<LocalExecutor<'static>>) -> Result<(), Box<dyn Error>> {
    // Two connections. Callers can fill the queue of the one that they send to, and what the daemon
    // itself asks polkit or systemd must neither wait behind them nor get stuck when it is full.
    let callers = bus::connect(&executor).await?;
    let system = bus::connect(&executor).await?;

    let calls = Calls::new(&system);
    let service = Rc::new(Service::new(&callers, &system, &executor, &calls).await?);
    // systemd runs one instance at a time, so these files are nobody's.
    store::remove_leftovers().unwrap_or_else(|e| eprintln!("cannot clean up /etc/wireguard: {e}"));

    // With only one of them, calls would remain without an answer. The next instance has both again.
    let lost = async {
        future::or(callers.closed(), system.closed()).await;
        Err("lost a connection to the bus".into())
    };
    let left = future::or(lost, answer(&service, &callers, &calls)).await;
    // The callers of what still runs get an error from the bus. Only a change of files that has
    // begun is completed.
    let _no_more_changes = service.changing.write().await;
    service.tunnels.abandon().await;
    left
}

/// Answers calls until there were none for a while.
async fn answer(service: &Rc<Service>, callers: &Connection, calls: &Calls) -> Result<(), Box<dyn Error>> {
    // The bus holds back what we do not read, at the expense of the sender. So keep nothing here: a
    // message can have 128 MiB.
    let rule = MatchRule::builder().msg_type(MessageType::MethodCall).build();
    let mut messages = MessageStream::for_match_rule(rule, callers, Some(1)).await?;
    // Calls arrive before the reply that says that we have the name.
    let name = callers.request_name_with_flags(SERVICE, RequestNameFlags::DoNotQueue.into());
    serve(service, &mut messages, name).await?;
    serve(service, &mut messages, calls.idle(IDLE)).await;

    // A call that is sent from now on must start a new instance, and one that is already on its
    // way to us must still be answered. After `STOPPING=1`, systemd queues a request to start us
    // instead of ignoring it because we are still running, and does not take the release of the
    // name as a reason to kill us. The reply to the release comes after everything that the bus
    // sent to us before, and nothing follows it.
    notify_stopping();
    serve(service, &mut messages, callers.release_name(SERVICE)).await?;
    let grace = async_io::Timer::after(GRACE);
    future::or(calls.finished(), async {
        grace.await;
    })
    .await;
    Ok(())
}

/// Processes calls until `stop` is ready. As long as there is a [`MessageStream`], somebody has to
/// read it: when its queue is full, zbus delivers nothing at all on that connection.
async fn serve<T>(service: &Rc<Service>, messages: &mut MessageStream, stop: impl Future<Output = T>) -> T {
    let mut stop = pin!(stop);
    loop {
        let next = async { ControlFlow::Continue(messages.next().await) };
        match future::or(next, async { ControlFlow::Break(stop.as_mut().await) }).await {
            ControlFlow::Continue(Some(Ok(message))) => service.accept(message).await,
            // The connection is lost, which `run` notices.
            ControlFlow::Continue(_) => future::pending().await,
            ControlFlow::Break(result) => return result,
        }
    }
}

fn notify_stopping() {
    if let Some(socket) = env::var_os("NOTIFY_SOCKET") {
        let sent = UnixDatagram::unbound().and_then(|s| s.send_to(b"STOPPING=1", socket));
        sent.map(drop).unwrap_or_else(|e| eprintln!("cannot notify systemd: {e}"));
    }
}
