//! Bringing tunnels up and down.
//!
//! systemd's view and the kernel's can differ, because `wg-quick` and `ip` can be used in a
//! terminal. The interface is the truth, the unit is only the means.

use crate::{
    counters::Counters,
    rules::Rules,
    store,
    systemd::{self, Systemd, UnitState, error_text},
};
use async_lock::{Mutex, MutexGuardArc};
use event_listener::Event;
use futures_lite::future;
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeSet, HashMap},
    fs, mem,
    rc::{Rc, Weak},
    sync::Arc,
    time::Duration,
};
use wgrs_common::{dbus::CANCELLED, links};
use wgrs_core::{
    TunnelName,
    config::{Config, HookKind},
    parse,
};

/// How long the interface may take to come up. `wg-quick@.service` retries forever when a host name
/// does not resolve.
const CONNECT_DEADLINE: Duration = Duration::from_secs(25);

/// How long all of it may take if the interface did come up. `wg-quick` adds one route after the other, about 300
/// in a second, and some configs have thousands. But a command in `PostUp` may never end. Less than what
/// [`Systemd`] waits for a job, because it does not know the reason.
const FINISH_DEADLINE: Duration = Duration::from_secs(110);

pub struct Tunnels {
    pub systemd: Systemd,
    slots: RefCell<HashMap<TunnelName, Weak<Slot>>>,
    /// Held while a full-tunnel config comes up. `wg-quick` picks a free routing table without
    /// locking, so two of them at the same time can pick the same one.
    full_tunnel: Mutex<()>,
    /// Held while a full tunnel goes down, until the routing rules of the others are restored.
    /// `wg-quick` deletes such rules in a loop and fails when somebody else is faster. Not the lock
    /// above, because connecting can take long.
    ///
    /// Has the full tunnel that is coming up, and the rules from before that.
    rules: Mutex<Option<(TunnelName, Rules)>>,
    /// What this process is bringing up, and would give up on. `None` once it leaves.
    starting: RefCell<Option<BTreeSet<TunnelName>>>,
    /// What [`Self::failures`] found, with the runs that it was about. Reading a log takes longer than
    /// all the rest of a list.
    failures: Mutex<HashMap<TunnelName, (Vec<u8>, String)>>,
}

/// Makes operations on one tunnel wait for each other.
#[derive(Default)]
struct Slot {
    lock: Arc<Mutex<()>>,
    /// Counts the requests that made connecting pointless.
    interruptions: Cell<u64>,
    interrupted: Event,
}

/// The right to change one tunnel.
pub struct Turn {
    slot: Rc<Slot>,
    /// `Slot::interruptions` when the request arrived.
    interruptions: u64,
    _guard: MutexGuardArc<()>,
}

enum Attempt {
    Done(zbus::Result<()>),
    Interrupted,
    /// With the reason.
    TimedOut(String),
}

/// Whether there is a WireGuard interface with this name, even if it is only half configured.
pub fn exists(name: &TunnelName) -> bool {
    let uevent = fs::read_to_string(format!("/sys/class/net/{name}/uevent"));
    uevent.is_ok_and(|uevent| uevent.lines().any(|line| line == "DEVTYPE=wireguard"))
}

fn is_active(name: &TunnelName) -> bool {
    links::active().is_ok_and(|active| active.contains(name.as_str()))
}

/// `None` if we do not understand the config. `wg-quick` may still be able to use it.
fn config(name: &TunnelName) -> Option<Config> {
    let parsed = parse(&store::read(name).ok()?.text);
    parsed.is_valid().then_some(parsed.config)
}

/// Whether the config makes `wg-quick` send everything through the tunnel, with its routing rules.
fn is_full_tunnel(name: &TunnelName) -> bool {
    config(name).is_none_or(|config| config.is_full_tunnel())
}

/// The firewall mark of a tunnel that is up, if `wg-quick` can have made routing rules for it.
fn mark(name: &TunnelName) -> Option<u32> {
    Counters::open().ok()?.default_route_mark(name.as_str())
}

impl Slot {
    fn interrupt(&self) {
        self.interruptions.set(self.interruptions.get() + 1);
        self.interrupted.notify(usize::MAX);
    }

    /// Returns once somebody interrupted what was requested when the count was `since`.
    async fn interrupted(&self, since: u64) {
        while self.interruptions.get() == since {
            self.interrupted.listen().await;
        }
    }
}

impl Tunnels {
    pub fn new(systemd: Systemd) -> Self {
        Self {
            systemd,
            slots: RefCell::default(),
            full_tunnel: Mutex::new(()),
            rules: Mutex::new(None),
            starting: RefCell::new(Some(BTreeSet::new())),
            failures: Mutex::default(),
        }
    }

    fn slot(&self, name: &TunnelName) -> Rc<Slot> {
        let mut slots = self.slots.borrow_mut();
        slots.retain(|_, slot| slot.strong_count() > 0);
        if let Some(slot) = slots.get(name).and_then(Weak::upgrade) {
            return slot;
        }
        let slot = Rc::new(Slot::default());
        slots.insert(name.clone(), Rc::downgrade(&slot));
        slot
    }

    /// Waits until nothing else happens to the tunnel.
    pub async fn turn(&self, name: &TunnelName) -> Turn {
        let slot = self.slot(name);
        let interruptions = slot.interruptions.get();
        let guard = slot.lock.lock_arc().await;
        Turn { slot, interruptions, _guard: guard }
    }

    /// Like [`Self::turn`], but ends attempts to connect that are running or waiting.
    pub async fn interrupt(&self, name: &TunnelName) -> Turn {
        self.slot(name).interrupt();
        self.turn(name).await
    }

    pub async fn connect(&self, name: &TunnelName, turn: &Turn) -> Result<(), String> {
        let unit = systemd::unit(name);
        let is_full_tunnel = is_full_tunnel(name);
        let _alone = if is_full_tunnel {
            Some(self.unless_interrupted(turn, self.full_tunnel.lock()).await?)
        } else {
            None
        };

        let before = self.systemd.state(&unit).await.map_err(error_text)?;
        if is_active(name) && (before.is_down() || before.active == "active") {
            return Ok(());
        }
        if before.active == "active" || (before.is_down() && exists(name)) {
            // Somebody removed the interface or set it down, or did not finish connecting. Starting
            // an active unit does nothing, and `wg-quick up` refuses if there is an interface.
            self.disconnect(name, turn).await?;
        }
        if is_full_tunnel {
            let mut connecting = self.unless_interrupted(turn, self.rules.lock()).await?;
            *connecting = Some((name.clone(), Rules::read()));
        }
        if !self.starting.borrow_mut().as_mut().is_some_and(|starting| starting.insert(name.clone())) {
            return Err(self.cancelled());
        }
        let started = self.start(name, turn, &unit, &before).await;
        if let Some(starting) = self.starting.borrow_mut().as_mut() {
            starting.remove(name);
        }
        if is_full_tunnel {
            self.came_up(name, started.is_ok()).await;
        }
        started
    }

    async fn unless_interrupted<T>(&self, turn: &Turn, wait: impl Future<Output = T>) -> Result<T, String> {
        let interrupted = async {
            turn.slot.interrupted(turn.interruptions).await;
            Err(self.cancelled())
        };
        future::or(interrupted, async { Ok(wait.await) }).await
    }

    /// Another full tunnel that went down meanwhile may have taken the exemption of this one. But if it has
    /// commands of its own, they may have deleted it on purpose, and then it stays as it is.
    async fn came_up(&self, name: &TunnelName, connected: bool) {
        let mut connecting = self.rules.lock().await;
        let Some((_, before)) = connecting.take() else { return };
        let runs_no_commands = |config: Config| {
            !config.interface.hooks.iter().any(|h| matches!(h.kind, HookKind::PreUp | HookKind::PostUp))
        };
        if connected
            && config(name).is_some_and(runs_no_commands)
            && let Some(mark) = mark(name)
        {
            before.restore_new(mark);
        }
    }

    /// Why an attempt to connect was given up.
    fn cancelled(&self) -> String {
        let leaving = self.starting.borrow().is_none();
        if leaving { "the wgrs service is stopping" } else { CANCELLED }.into()
    }

    /// Starts the unit and gives up when the interface does not come up in time.
    async fn start(
        &self,
        name: &TunnelName,
        turn: &Turn,
        unit: &str,
        before: &UnitState,
    ) -> Result<(), String> {
        self.systemd.reset_failed(unit).await;
        // Joins a start that is already in progress, for example at boot.
        let attempt = async { Attempt::Done(self.systemd.start(unit).await) };
        let interrupted = async {
            turn.slot.interrupted(turn.interruptions).await;
            Attempt::Interrupted
        };
        let timeout = async {
            async_io::Timer::after(CONNECT_DEADLINE).await;
            if !is_active(name) {
                return Attempt::TimedOut(format!(
                    "no connection within {} seconds",
                    CONNECT_DEADLINE.as_secs()
                ));
            }
            // The name was resolved.
            async_io::Timer::after(FINISH_DEADLINE - CONNECT_DEADLINE).await;
            Attempt::TimedOut(format!("wg-quick did not finish within {} seconds", FINISH_DEADLINE.as_secs()))
        };
        match future::or(future::or(interrupted, attempt), timeout).await {
            Attempt::Done(Err(error)) => {
                // systemd may still be at it.
                let _ = self.disconnect(name, turn).await;
                Err(error_text(error))
            }
            Attempt::Done(Ok(())) => {
                let failed = self.systemd.state(unit).await.map_err(error_text)?.active == "failed";
                if is_active(name) && !failed {
                    return Ok(());
                }
                let error = self.explain(unit, Some(before), "").await;
                // `wg-quick up` removes what it made before it fails, in the same way as `wg-quick down`,
                // so it can fail at that too and also takes rules from others.
                self.disconnect(name, turn).await?;
                Err(error)
            }
            Attempt::Interrupted => {
                self.disconnect(name, turn).await?;
                Err(self.cancelled())
            }
            Attempt::TimedOut(reason) => {
                // Before stopping, because systemd then forgets the run, and wg-quick complains
                // about being killed.
                let error = self.explain(unit, Some(before), &reason).await;
                self.disconnect(name, turn).await?;
                Err(error)
            }
        }
    }

    /// Stops what is still starting, before this process leaves: nobody else would give up on it.
    /// From now on nothing can be connected.
    ///
    /// Waits only for a full tunnel that is going down: nobody else would restore the rules either.
    pub async fn abandon(&self) {
        for name in self.starting.take().into_iter().flatten() {
            // If it is up, only the caller does not know yet.
            if !is_active(&name) {
                // Otherwise the request to start it could still follow.
                self.slot(&name).interrupt();
                self.systemd.abandon(&systemd::unit(&name)).await;
            }
        }
        self.rules.lock().await;
    }

    pub async fn disconnect(&self, name: &TunnelName, _turn: &Turn) -> Result<(), String> {
        // The config may be another one than when the tunnel came up.
        let own_mark = mark(name);
        if own_mark.is_none() && !is_full_tunnel(name) {
            return self.keep_disconnecting(name).await;
        }
        let connecting = self.rules.lock().await;
        let mut before = match &*connecting {
            // `wg-quick up` has already deleted rules, if it failed.
            Some((connecting, before)) if connecting == name => before.clone(),
            // Whether that one gets an exemption is not decided yet, see `Self::came_up`. Its rules can look
            // like those of a tunnel that was there before, because `wg-quick` uses free numbers again. It has
            // its mark before it has rules, so look for that afterwards.
            Some((connecting, before)) => {
                let rules = Rules::read().also_in(before);
                match mark(connecting) {
                    Some(mark) => rules.without(mark),
                    None => rules,
                }
            }
            None => Rules::read(),
        };
        let result = self.keep_disconnecting(name).await;
        // The one that is coming up can have the same mark by now.
        if let (Ok(()), Some(mark)) = (&result, own_mark) {
            before = before.without(mark);
        }
        before.restore();
        result
    }

    async fn keep_disconnecting(&self, name: &TunnelName) -> Result<(), String> {
        for _ in 0..5 {
            match self.try_disconnect(name).await {
                // While other interfaces come and go, `wg` can miss one when it lists them, and
                // then `wg-quick down` gives up before it has done anything.
                Err(e) if e.contains("is not a WireGuard interface") => {}
                // A `wg-quick` that is not under our control deleted the same rules, for example an
                // `up` that failed. Without its rules, the tunnel looks connected but is not used.
                Err(e) if e.contains(systemd::RULE_GONE) => {}
                result => return result,
            }
        }
        self.try_disconnect(name).await
    }

    async fn try_disconnect(&self, name: &TunnelName) -> Result<(), String> {
        let mut unit = systemd::unit(name);
        let external = self.systemd.state(&unit).await.map_err(error_text)?.is_down();
        if !external {
            self.systemd.stop(&unit).await.map_err(error_text)?;
        } else if exists(name) {
            // Not started by systemd, which therefore has nothing to stop. Undo it the same way.
            unit = format!("wgrs-disconnect-{name}.service");
            self.systemd.reset_failed(&unit).await;
            let description = format!("Disconnect WireGuard tunnel {name}");
            let argv = ["/usr/bin/wg-quick", "down", name.as_str()];
            self.systemd.run(&unit, &description, &argv).await.map_err(error_text)?;
        }
        let result = if exists(name) { Err(self.explain(&unit, None, "").await) } else { Ok(()) };
        // `wg-quick down` also fails when somebody removed the interface before us. That is not
        // worth a failed unit. A failed transient unit would stay in memory.
        if result.is_ok() || external {
            self.systemd.reset_failed(&unit).await;
        }
        result
    }

    /// What to tell the user about a failure: `reason` and what the unit printed, unless it did
    /// not run again since `before`.
    async fn explain(&self, unit: &str, before: Option<&UnitState>, reason: &str) -> String {
        let run = match self.systemd.state(unit).await {
            Ok(now) if before.is_none_or(|before| before.active == "activating" || before.run != now.run) => {
                now.run
            }
            _ => Vec::new(),
        };
        explain_run(unit, &run, reason).await
    }

    /// Why tunnels did not come up when something else started them, for example at boot.
    ///
    /// What is started here is not among them: whoever wanted it gets the reason, and then
    /// [`Self::disconnect`] clears the failure of the unit.
    pub async fn failures(&self) -> HashMap<TunnelName, String> {
        // Calls that arrive meanwhile wait, instead of reading the same logs.
        let mut known = self.failures.lock().await;
        let mut old = mem::take(&mut *known);
        let failed = self.systemd.failed().await.unwrap_or_else(|e| {
            eprintln!("cannot list the units that failed: {}", error_text(e));
            Vec::new()
        });
        for name in failed {
            let unit = systemd::unit(&name);
            let Ok(state) = self.systemd.state(&unit).await else { continue };
            let ours = self.starting.borrow().as_ref().is_some_and(|starting| starting.contains(&name));
            // It may have been cleared just now. And if it was active, it is stopping that failed.
            if ours || state.active != "failed" || state.was_active {
                continue;
            }
            let reason = match old.remove(&name) {
                Some((run, reason)) if run == state.run => reason,
                _ => explain_run(&unit, &state.run, "").await,
            };
            known.insert(name, (state.run, reason));
        }
        known.iter().map(|(name, (_, reason))| (name.clone(), reason.clone())).collect()
    }
}

async fn explain_run(unit: &str, run: &[u8], reason: &str) -> String {
    let log = systemd::log(run).await;
    match (reason, log.as_str()) {
        ("", "") => format!("wg-quick failed; see `journalctl -u {unit}`"),
        ("", log) => log.into(),
        (reason, "") => reason.into(),
        (reason, log) => format!("{reason}: {log}"),
    }
}
