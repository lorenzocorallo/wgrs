//! What the window knows about the tunnels, and the operations on them.
//!
//! The daemon has the truth. This is its last answer plus the operations that are still running,
//! so that every view shows the same thing.

use crate::{
    backend::{Backend, Failure},
    format,
    preferences::Preferences,
};
use futures::{StreamExt as _, channel::mpsc};
use gpui_kit::{Context, Entity, EventEmitter, SharedString, Subscription, Task};
use std::{collections::HashMap, mem, rc::Rc, thread, time::Duration};
use wgrs_common::{
    dbus::{CANCELLED, Outcome, TunnelInfo},
    links::LinkWatcher,
};

pub struct Tunnel {
    pub name: SharedString,
    /// The second line of a row in the list.
    pub summary: SharedString,
    /// What the filter looks at, in lower case.
    pub search: String,
    /// [`TunnelInfo::failure`] as a sentence.
    failure: Option<SharedString>,
    pub info: TunnelInfo,
}

impl Tunnel {
    fn new(info: TunnelInfo) -> Self {
        let endpoint = || info.peers.iter().map(|peer| &peer.endpoint).find(|endpoint| !endpoint.is_empty());
        let summary = match info.addresses.first().or_else(endpoint) {
            Some(summary) => summary.clone().into(),
            None => "No address".into(),
        };
        let endpoints = info.peers.iter().map(|peer| &peer.endpoint);
        let search: Vec<_> =
            [&info.name].into_iter().chain(&info.addresses).chain(endpoints).map(String::as_str).collect();
        let search = search.join("\n").to_lowercase();
        let failure = (!info.failure.is_empty()).then(|| wgrs_common::sentence(&info.failure).into());
        Self { name: info.name.clone().into(), summary, search, failure, info }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Disconnected,
    Connecting,
    Connected,
    Disconnecting,
    Deleting,
}

impl Phase {
    /// Where the switch stands: where the tunnel is going, not where it is.
    pub fn is_on(self) -> bool {
        matches!(self, Self::Connecting | Self::Connected)
    }

    pub fn is_busy(self) -> bool {
        matches!(self, Self::Connecting | Self::Disconnecting | Self::Deleting)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Disconnected => "Disconnected",
            Self::Connecting => "Connecting…",
            Self::Connected => "Connected",
            Self::Disconnecting => "Disconnecting…",
            Self::Deleting => "Deleting…",
        }
    }
}

pub enum Status {
    /// `late` if this takes long enough to say so.
    Loading {
        late: bool,
    },
    Ready,
    /// There never was an answer.
    Failed(Failure),
}

/// Something the user has to hear about.
#[derive(Clone)]
pub struct Notice {
    pub title: SharedString,
    pub text: SharedString,
    /// The tunnels that go on showing this failure in the list and in their details.
    pub about: Vec<SharedString>,
    /// Not an error: the user decided against it.
    pub quiet: bool,
}

impl Notice {
    pub fn new(title: impl Into<SharedString>, failure: &Failure) -> Self {
        let quiet = matches!(failure, Failure::NotAuthorized(_));
        Self { title: title.into(), text: failure.message().into(), about: Vec::new(), quiet }
    }

    /// Errors stay on the screen until they are read, here or in the list.
    pub fn stays(&self) -> bool {
        !self.quiet && self.about.is_empty()
    }
}

struct Pending {
    /// Tells an operation apart from the one that replaced it.
    id: u64,
    phase: Phase,
    /// It is only down for a moment and must not stay that way.
    reconnecting: bool,
}

pub struct Store {
    pub backend: Backend,
    pub status: Status,
    /// Sorted by name.
    all: Vec<Rc<Tunnel>>,
    /// Those that the user did not hide.
    shown: Vec<Rc<Tunnel>>,
    preferences: Entity<Preferences>,
    /// The old and the new name of the tunnel that the editor is saving. The daemon tells about the
    /// change before it answers, and the selection has to follow.
    pub renaming: Option<(SharedString, SharedString)>,
    pending: HashMap<SharedString, Pending>,
    autostart: HashMap<SharedString, bool>,
    /// Why the last attempt to connect failed. For attempts made here, because the daemon does not
    /// remember them.
    failures: HashMap<SharedString, SharedString>,
    /// The etag of the config that a connected tunnel uses, if this window has stored another one since. Only a
    /// reminder: the next window does not know it.
    in_use: HashMap<SharedString, String>,
    next_id: u64,
    listing: bool,
    /// Something changed while listing, so that answer may already be old.
    stale: bool,
    changes: Option<Task<()>>,
    _links: Task<()>,
    _preferences: Subscription,
}

impl EventEmitter<Notice> for Store {}

impl Store {
    pub fn new(preferences: Entity<Preferences>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&preferences, |this, _, cx| {
            this.update_shown(cx);
            cx.notify();
        });
        let mut this = Self {
            backend: Backend::default(),
            status: Status::Loading { late: false },
            all: Vec::new(),
            shown: Vec::new(),
            preferences,
            renaming: None,
            pending: HashMap::new(),
            autostart: HashMap::new(),
            failures: HashMap::new(),
            in_use: HashMap::new(),
            next_id: 0,
            listing: false,
            stale: false,
            changes: None,
            _links: watch_links(cx),
            _preferences: subscription,
        };
        this.refresh(cx);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            let _ = this.update(cx, |this, cx| {
                if let Status::Loading { late } = &mut this.status {
                    *late = true;
                    cx.notify();
                }
            });
        })
        .detach();
        this
    }

    /// Sorted by name, without the hidden ones.
    pub fn tunnels(&self) -> &[Rc<Tunnel>] {
        &self.shown
    }

    /// Sorted by name, with the hidden ones.
    pub fn all(&self) -> &[Rc<Tunnel>] {
        &self.all
    }

    /// One that is not hidden.
    pub fn get(&self, name: &str) -> Option<&Rc<Tunnel>> {
        self.shown.iter().find(|tunnel| tunnel.name == name)
    }

    /// The tunnel that has this name, hidden or not.
    pub fn owner(&self, name: &str) -> Option<&Rc<Tunnel>> {
        self.all.iter().find(|tunnel| tunnel.name == name)
    }

    /// To be called when `all` or the hidden names changed.
    pub fn update_shown(&mut self, cx: &mut Context<Self>) {
        let hidden = &self.preferences.read(cx).get().hidden;
        let shown = self.all.iter().filter(|tunnel| !hidden.contains(tunnel.name.as_str()));
        self.shown = shown.cloned().collect();
    }

    pub fn phase(&self, tunnel: &Tunnel) -> Phase {
        match self.pending.get(&tunnel.name) {
            // The others of its batch may take longer.
            Some(Pending { phase: Phase::Connecting, .. }) if tunnel.info.active => Phase::Connected,
            Some(pending) => pending.phase,
            None if tunnel.info.active => Phase::Connected,
            None => Phase::Disconnected,
        }
    }

    /// Whether an operation is running that may fail.
    pub fn is_busy(&self) -> bool {
        !self.pending.is_empty() || !self.autostart.is_empty()
    }

    pub fn is_deleting(&self, name: &str) -> bool {
        self.pending.get(name).is_some_and(|pending| pending.phase == Phase::Deleting)
    }

    pub fn autostart(&self, tunnel: &Tunnel) -> bool {
        self.autostart.get(&tunnel.name).copied().unwrap_or(tunnel.info.autostart)
    }

    pub fn failure(&self, name: &str) -> Option<&SharedString> {
        self.failures.get(name).or_else(|| self.get(name)?.failure.as_ref())
    }

    /// To be called after storing another config for a tunnel. If it is connected, it goes on using the one
    /// with this `etag`.
    pub fn stored_for_later(&mut self, name: &SharedString, etag: String, cx: &mut Context<Self>) {
        if self.owner(name).is_some_and(|tunnel| tunnel.info.active) {
            self.in_use.entry(name.clone()).or_insert(etag);
            cx.notify();
        }
    }

    /// To be called after a tunnel was connected again with the config that is stored now.
    pub fn reconnected(&mut self, name: &str, cx: &mut Context<Self>) {
        self.in_use.remove(name);
        cx.notify();
    }

    /// Whether a connected tunnel uses another config than the one that is stored.
    pub fn needs_reconnect(&self, tunnel: &Tunnel) -> bool {
        self.phase(tunnel) == Phase::Connected
            && self.in_use.get(&tunnel.name).is_some_and(|etag| *etag != tunnel.info.etag)
    }

    /// How many are connected although the list does not show them.
    pub fn hidden_connected(&self) -> usize {
        let connected = |tunnels: &[Rc<Tunnel>]| tunnels.iter().filter(|tunnel| tunnel.info.active).count();
        connected(&self.all) - connected(&self.shown)
    }

    /// Those that are up or coming up, without the hidden ones.
    pub fn switched_on(&self) -> Vec<SharedString> {
        let on = self.shown.iter().filter(|tunnel| self.phase(tunnel).is_on());
        on.map(|tunnel| tunnel.name.clone()).collect()
    }

    pub fn is_listing(&self) -> bool {
        self.listing || matches!(self.status, Status::Loading { .. })
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.changes.is_some() {
            self.list(cx);
            return;
        }
        // Subscribe first and list second, so that no change is lost in between.
        let subscription = self.backend.changes(cx);
        self.changes = Some(cx.spawn(async move |this, cx| {
            match subscription.await {
                Ok(mut changes) => {
                    while this.update(cx, |this, cx| this.list(cx)).is_ok() && changes.next().await.is_some()
                    {
                    }
                }
                Err(failure) => drop(this.update(cx, |this, cx| this.listed(Err(failure), cx))),
            }
            let _ = this.update(cx, |this, _| this.changes = None);
        }));
    }

    fn list(&mut self, cx: &mut Context<Self>) {
        if self.listing {
            self.stale = true;
            return;
        }
        self.listing = true;
        let call = self.backend.read(cx, async |manager| manager.list_tunnels().await);
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                this.listing = false;
                let stale = mem::take(&mut this.stale);
                if !stale || !matches!(this.status, Status::Ready) {
                    this.listed(result, cx);
                }
                if stale {
                    this.list(cx);
                }
            })
        })
        .detach();
    }

    /// Takes a list that was read after an operation.
    pub fn replace(&mut self, tunnels: Vec<TunnelInfo>, cx: &mut Context<Self>) {
        self.stale |= self.listing;
        self.listed(Ok(tunnels), cx);
    }

    fn listed(&mut self, result: Result<Vec<TunnelInfo>, Failure>, cx: &mut Context<Self>) {
        let was_ready = matches!(self.status, Status::Ready);
        let infos = match result {
            Ok(infos) => infos,
            Err(failure) if was_ready => {
                cx.emit(Notice::new("Could not refresh the tunnels", &failure));
                return;
            }
            Err(failure) => {
                self.status = Status::Failed(failure);
                cx.notify();
                return;
            }
        };
        let mut known: HashMap<_, _> =
            self.all.iter().map(|tunnel| (tunnel.name.clone(), tunnel.clone())).collect();
        let tunnels: Vec<_> = infos
            .into_iter()
            .map(|info| match known.remove(info.name.as_str()) {
                Some(tunnel) if tunnel.info == info => tunnel,
                _ => Rc::new(Tunnel::new(info)),
            })
            .collect();
        let unchanged = tunnels.len() == self.all.len()
            && tunnels.iter().zip(&self.all).all(|(new, old)| Rc::ptr_eq(new, old));
        if was_ready && unchanged {
            return;
        }
        self.all = tunnels;
        self.update_shown(cx);
        self.status = Status::Ready;
        let Self { failures, in_use, all, .. } = self;
        let is = |name: &str, active| all.iter().any(|t| t.name == name && t.info.active == active);
        failures.retain(|name, _| is(name, false));
        in_use.retain(|name, _| is(name, true));
        cx.notify();
    }

    /// Connects or disconnects those that are not already in that state or on the way to it.
    /// Disconnecting cancels a connection attempt.
    pub fn set_active(
        &mut self,
        names: impl IntoIterator<Item = SharedString>,
        active: bool,
        cx: &mut Context<Self>,
    ) {
        let switchable = |tunnel: &Rc<Tunnel>| {
            let phase = self.phase(tunnel);
            phase != Phase::Deleting && phase.is_on() != active
        };
        let names: Vec<_> = names.into_iter().filter(|name| self.get(name).is_some_and(switchable)).collect();
        let phase = if active { Phase::Connecting } else { Phase::Disconnecting };
        let Some(id) = self.begin(&names, phase, cx) else { return };
        let request: Vec<String> = names.iter().map(|name| name.to_string()).collect();
        let call = self.backend.call(cx, async move |manager| manager.set_active(&request, active).await);
        let doing = if active { "connect" } else { "disconnect" };
        self.finish(id, doing, names, call, cx, move |this, name, _| this.switched(name, active));
    }

    /// Disconnects and connects again, unless the user wants something else in between.
    pub fn reconnect(&mut self, name: SharedString, cx: &mut Context<Self>) {
        let names = vec![name.clone()];
        let Some(id) = self.begin(&names, Phase::Disconnecting, cx) else { return };
        let request: Vec<String> = names.iter().map(|name| name.to_string()).collect();
        let call = self.backend.call(cx, async move |manager| manager.set_active(&request, false).await);
        self.finish(id, "disconnect", names, call, cx, |this, name, cx| {
            this.switched(name, false);
            this.update_shown(cx);
            this.set_active([name.clone()], true, cx);
            this.mark_reconnecting(name);
        });
        self.mark_reconnecting(&name);
    }

    fn mark_reconnecting(&mut self, name: &SharedString) {
        if let Some(pending) = self.pending.get_mut(name) {
            pending.reconnecting = true;
        }
    }

    /// Whether ending now could leave a tunnel disconnected that the user wants to be connected.
    pub fn is_reconnecting(&self) -> bool {
        self.pending.values().any(|pending| pending.reconnecting)
    }

    pub fn delete(&mut self, mut names: Vec<SharedString>, cx: &mut Context<Self>) {
        names.retain(|name| !self.is_deleting(name));
        let Some(id) = self.begin(&names, Phase::Deleting, cx) else { return };
        let request: Vec<String> = names.iter().map(|name| name.to_string()).collect();
        let call = self.backend.call(cx, async move |manager| manager.delete_tunnels(&request).await);
        self.finish(id, "delete", names, call, cx, |this, name, _| {
            this.all.retain(|tunnel| tunnel.name != *name);
        });
    }

    fn begin(&mut self, names: &[SharedString], phase: Phase, cx: &mut Context<Self>) -> Option<u64> {
        if names.is_empty() {
            return None;
        }
        self.next_id += 1;
        for name in names {
            self.pending.insert(name.clone(), Pending { id: self.next_id, phase, reconnecting: false });
            self.failures.remove(name);
            self.edit(name, |info| info.failure.clear());
        }
        self.update_shown(cx);
        cx.notify();
        Some(self.next_id)
    }

    /// Waits for a batch. `apply` writes a success into the local state, so that nothing flickers
    /// until the daemon has listed the tunnels again.
    fn finish(
        &mut self,
        id: u64,
        doing: &'static str,
        names: Vec<SharedString>,
        call: Task<Result<Vec<Outcome>, Failure>>,
        cx: &mut Context<Self>,
        apply: impl Fn(&mut Self, &SharedString, &mut Context<Self>) + 'static,
    ) {
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                // Those that were switched again in the meantime belong to a later operation.
                let current: Vec<_> = names
                    .into_iter()
                    .filter(|name| this.pending.get(name).is_some_and(|pending| pending.id == id))
                    .collect();
                for name in &current {
                    this.pending.remove(name);
                }
                match result {
                    Ok(outcomes) => {
                        let mut failed = Vec::new();
                        for name in &current {
                            match outcomes.iter().find(|outcome| outcome.name == *name) {
                                // From the tray, for example.
                                Some(outcome) if outcome.error == CANCELLED => {}
                                Some(outcome) if !outcome.error.is_empty() => {
                                    let error = SharedString::from(wgrs_common::sentence(&outcome.error));
                                    if doing == "connect" {
                                        this.failures.insert(name.clone(), error.clone());
                                    }
                                    failed.push((name.clone(), error));
                                }
                                _ => apply(this, name, cx),
                            }
                        }
                        this.update_shown(cx);
                        if let Some(notice) = failed_notice(doing, &failed, current.len()) {
                            cx.emit(notice);
                        }
                    }
                    Err(failure) if !current.is_empty() => {
                        let title = match &current[..] {
                            [name] => format!("Could not {doing} {name}"),
                            _ => format!("Could not {doing} {} tunnels", current.len()),
                        };
                        cx.emit(Notice::new(title, &failure));
                    }
                    Err(_) => {}
                }
                this.refresh(cx);
                cx.notify();
            })
        })
        .detach();
    }

    pub fn set_autostart(&mut self, name: SharedString, enabled: bool, cx: &mut Context<Self>) {
        // One change at a time, so that the last click is also the last write.
        if self.autostart.contains_key(&name) {
            return;
        }
        self.autostart.insert(name.clone(), enabled);
        cx.notify();
        let request = name.to_string();
        let call = self.backend.call(cx, async move |manager| manager.set_autostart(&request, enabled).await);
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                this.autostart.remove(&name);
                match result {
                    Ok(()) => {
                        this.edit(&name, |info| info.autostart = enabled);
                        this.update_shown(cx);
                    }
                    Err(failure) => {
                        cx.emit(Notice::new(format!("Could not change {name}"), &failure));
                    }
                }
                this.refresh(cx);
                cx.notify();
            })
        })
        .detach();
    }

    /// Needs [`Self::update_shown`] afterwards.
    fn switched(&mut self, name: &str, active: bool) {
        self.edit(name, |info| info.active = active);
        self.in_use.remove(name);
    }

    /// Needs [`Self::update_shown`] afterwards.
    fn edit(&mut self, name: &str, change: impl FnOnce(&mut TunnelInfo)) {
        if let Some(tunnel) = self.all.iter_mut().find(|tunnel| tunnel.name == name) {
            let mut info = tunnel.info.clone();
            change(&mut info);
            *tunnel = Rc::new(Tunnel::new(info));
        }
    }
}

fn failed_notice(doing: &str, failed: &[(SharedString, SharedString)], total: usize) -> Option<Notice> {
    // Only these failures are remembered, see `Store::failures`.
    let is_remembered = doing == "connect";
    let (title, text) = match failed {
        [] => return None,
        [(name, error)] => {
            let text = if is_remembered { format::beginning(error).into() } else { error.clone() };
            (format!("Could not {doing} {name}"), text)
        }
        _ => {
            let names: Vec<_> = failed.iter().take(5).map(|(name, _)| name.as_str()).collect();
            let more = if failed.len() > names.len() { ", …" } else { "" };
            let title = format!("Could not {doing} {} of {total} tunnels", failed.len());
            (title, format!("{}{more}", names.join(", ")).into())
        }
    };
    let failed = failed.iter().filter(|_| is_remembered);
    let about = failed.map(|(name, _)| name.clone()).collect();
    Some(Notice { title: title.into(), text, about, quiet: false })
}

/// Refreshes when a WireGuard interface comes or goes, whoever caused it. The kernel wakes the
/// thread, so it costs nothing in between.
fn watch_links(cx: &mut Context<Store>) -> Task<()> {
    let (sender, mut changes) = mpsc::unbounded();
    thread::spawn(move || {
        let watch = || {
            let mut watcher = LinkWatcher::new()?;
            loop {
                watcher.wait()?;
                if sender.unbounded_send(Ok(())).is_err() {
                    return Ok(());
                }
            }
        };
        let result: std::io::Result<()> = watch();
        if let Err(error) = result {
            let _ = sender.unbounded_send(Err(error.to_string()));
        }
    });
    cx.spawn(async move |this, cx| {
        while let Some(change) = changes.next().await {
            let updated = this.update(cx, |this, cx| match change {
                Ok(()) => this.refresh(cx),
                Err(error) => cx.emit(Notice {
                    title: "Changes made by other programs are not noticed".into(),
                    text: error.into(),
                    about: Vec::new(),
                    quiet: false,
                }),
            });
            if updated.is_err() {
                break;
            }
        }
    })
}
