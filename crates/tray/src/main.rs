//! The tray agent. It stays resident, so everything here waits for events: the kernel reports links,
//! the daemon reports changed configs, and the tray host reports clicks. See `docs/ARCHITECTURE.md`.

mod tray;

use anyhow::{Context as _, bail};
use async_channel::{Receiver, Sender};
use async_executor::LocalExecutor;
use async_io::Timer;
use futures_lite::{StreamExt as _, future::or};
use ksni::TrayMethods as _;
use std::{collections::BTreeSet, io, mem::ManuallyDrop, process::ExitCode, thread, time::Duration};
use tray::{Request, Switch, Tray};
use wgrs_common::{
    APP_ID,
    dbus::{self, ManagerProxy, TRAY_PATH, TRAY_SERVICE},
    links::{self, LinkWatcher},
    sentence,
    settings::Settings,
};
use zbus::{
    Connection, connection, fdo::RequestNameFlags, object_server::ResponseDispatchNotifier, zvariant::Value,
};

/// Listing reads a few files. A daemon that takes longer is broken, and the menu has to say so.
const LIST_DEADLINE: Duration = Duration::from_secs(20);

/// Longer than a working daemon can need: it gives up on each tunnel after 25 seconds, connects some
/// of them one after the other, and may first have to wait for somebody to type a password.
fn switch_deadline(tunnels: usize) -> Duration {
    Duration::from_secs(180 + 30 * tunnels as u64)
}

/// What the agent offers on the session bus, see [`dbus::TrayProxy`].
struct Agent {
    requests: Sender<Request>,
}

#[zbus::interface(name = "io.github.lorenzocorallo.wgrs.Tray")]
impl Agent {
    fn reload(&self) -> ResponseDispatchNotifier<()> {
        // The agent may exit because of this, and the caller should have its answer by then.
        let (response, answered) = ResponseDispatchNotifier::new(());
        let _ = self.requests.try_send(Request::Reload { answered: Box::pin(answered) });
        response
    }
}

fn main() -> ExitCode {
    // SIGTERM keeps its default action. There is nothing to save, and the bus tells the tray host.
    match async_io::block_on(run()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("wgrs-tray: {error:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> anyhow::Result<()> {
    let (requests, incoming) = async_channel::unbounded();
    let session = connection::Builder::session()?
        .serve_at(TRAY_PATH, Agent { requests: requests.clone() })?
        .build()
        .await
        .context("cannot connect to the session bus")?;
    // `request_name` alone would queue a second instance, which would then show a second icon.
    match session.request_name_with_flags(TRAY_SERVICE, RequestNameFlags::DoNotQueue.into()).await {
        Err(zbus::Error::NameTaken) => {
            eprintln!("wgrs-tray: already running in this session");
            return Ok(());
        }
        result => result?,
    };
    // Only now, because whoever changes the settings from here on can already call `Reload`.
    let settings = Settings::load();
    if !settings.wants_tray() {
        return Ok(());
    }
    let system = Connection::system().await.context("cannot connect to the system bus")?;
    // Neither this nor the subscription below starts the daemon; only method calls do.
    let daemon = ManagerProxy::new(&system).await?;
    let mut changes = daemon.receive_tunnels_changed().await?;

    let (active, link_changes) = watch_links().context("cannot watch network interfaces")?;
    // One waiting refresh is enough, whatever the number of reasons for it.
    let (refresh, refreshes) = async_channel::bounded(1);
    let _ = refresh.try_send(());

    // The session may start the agent before the bar.
    let tray = Tray::new(settings.hidden, active, requests, refresh.clone())
        .assume_sni_available(true)
        .spawn()
        .await?;
    // ksni panics if its last handle is dropped after it lost the bus, so this one lives until the end.
    let tray = ManuallyDrop::new(tray);
    if tray.update(|tray| tray.host_missing.get()).await == Some(true) {
        register(&session).await;
    }

    let list = async {
        while refreshes.recv().await.is_ok() {
            let tunnels = or(daemon.list_tunnels(), no_answer(LIST_DEADLINE)).await;
            let hidden = Settings::load().hidden;
            tray.update(|tray| tray.set_tunnels(tunnels, hidden)).await;
        }
        Ok(())
    };
    let follow_daemon = async {
        while changes.next().await.is_some() {
            let _ = refresh.try_send(());
        }
        bail!("lost the system bus")
    };
    let follow_links = async {
        while let Ok(active) = link_changes.recv().await {
            let active = active?;
            tray.update(|tray| tray.set_active(active)).await;
        }
        bail!("the link watcher stopped")
    };
    let follow_session = async {
        session.closed().await;
        bail!("lost the session bus")
    };
    // Each request in its own task: a password prompt or a slow notification server holds up nothing else.
    let executor = LocalExecutor::new();
    let serve = executor.run(async {
        while let Ok(request) = incoming.recv().await {
            match request {
                Request::Switch(switch) => {
                    executor.spawn(self::switch(&daemon, &session, &tray, switch)).detach();
                }
                Request::Notify { summary, body } => {
                    let session = &session;
                    executor.spawn(async move { notify(session, &summary, &body).await }).detach();
                }
                Request::Reload { answered } => {
                    answered.await;
                    let settings = Settings::load();
                    if !settings.wants_tray() {
                        break;
                    }
                    tray.update(|tray| tray.set_hidden(settings.hidden)).await;
                }
                Request::Quit => break,
            }
        }
        tray.shutdown().await;
        Ok(())
    });
    or(serve, or(follow_links, or(follow_session, or(follow_daemon, list)))).await
}

/// Ends the wait for a daemon that hangs.
async fn no_answer<T>(deadline: Duration) -> Result<T, dbus::Error> {
    Timer::after(deadline).await;
    Err(zbus::Error::from(io::Error::from(io::ErrorKind::TimedOut)).into())
}

type LinkChanges = Receiver<io::Result<BTreeSet<String>>>;

/// Returns the WireGuard interfaces that exist now, and a channel with every later state.
fn watch_links() -> io::Result<(BTreeSet<String>, LinkChanges)> {
    let mut watcher = LinkWatcher::new()?;
    let active = watcher.known().clone();
    let (sender, receiver): (Sender<_>, _) = async_channel::unbounded();
    thread::Builder::new().name("links".into()).spawn(move || {
        loop {
            let change = watcher.wait().cloned();
            let failed = change.is_err();
            if sender.try_send(change).is_err() || failed {
                break;
            }
        }
    })?;
    Ok((active, receiver))
}

/// Announces the icon once more, for a host that appeared between ksni's attempt to register and its
/// subscription to hosts coming up. Both start with the session, so they do race.
async fn register(session: &Connection) {
    const HOST: &str = "org.kde.StatusNotifierWatcher";
    // The name ksni owns for the first icon of a process.
    let item = format!("org.kde.StatusNotifierItem-{}-1", std::process::id());
    let path = "/StatusNotifierWatcher";
    // This fails when there still is no host, and then ksni will notice it coming up.
    let _ = session.call_method(Some(HOST), path, Some(HOST), "RegisterStatusNotifierItem", &item).await;
}

async fn switch(daemon: &ManagerProxy<'_>, session: &Connection, tray: &ksni::Handle<Tray>, switch: Switch) {
    let deadline = switch_deadline(switch.names.len());
    let result = or(daemon.set_active(&switch.names, switch.active), no_answer(deadline)).await;
    // The watcher reports the same a moment later. Without this, the old state would flash up.
    let active = links::active();
    let failures = tray.update(|tray| tray.finish(&switch, result, active.ok())).await;
    for (summary, body) in failures.unwrap_or_default() {
        notify(session, &summary, &body).await;
    }
}

async fn notify(session: &Connection, summary: &str, body: &str) {
    const SERVICE: &str = "org.freedesktop.Notifications";
    let actions: &[&str] = &[];
    let hints = std::collections::HashMap::from([("desktop-entry", Value::from(APP_ID))]);
    let body = tray::escape_markup(&sentence(body));
    let message = ("wgrs", 0u32, APP_ID, summary, body, actions, hints, -1i32);
    let path = "/org/freedesktop/Notifications";
    if let Err(error) = session.call_method(Some(SERVICE), path, Some(SERVICE), "Notify", &message).await {
        eprintln!("wgrs-tray: cannot show a notification: {error}");
    }
}
