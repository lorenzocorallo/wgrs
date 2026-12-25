//! The D-Bus interface. `wgrs_common::dbus::Manager` is its documentation.
//!
//! Messages are dispatched by hand instead of with zbus' object server, because that unpacks the
//! arguments of every call before it can be refused, and starts any number of calls at once.

use crate::{
    calls::{Calls, MAX_MESSAGE, Ticket},
    counters::Counters,
    polkit::{self, Details},
    store::{self, ReadError, Staged, Stored},
    systemd::{self, Systemd, error_text},
    tunnels::{self, Tunnels, Turn},
};
use async_executor::LocalExecutor;
use async_lock::{RwLock, Semaphore};
use futures_lite::future;
use rustix::io::Errno;
use serde::Serialize;
use std::{fmt::Display, rc::Rc, sync::Arc, time::Duration};
use wgrs_common::{
    dbus::{
        Error, NamedConfig, Outcome, PATH, PeerInfo, SERVICE, SaveRequest, TunnelInfo, TunnelStats, actions,
    },
    links,
};
use wgrs_core::{
    Config, TunnelName,
    config::{Interface, normalize},
    parse,
};
use zbus::{
    Connection, DBusError as _, fdo,
    message::{Flags, Message},
    zvariant::DynamicType,
};
use zeroize::{Zeroize as _, Zeroizing};

/// Names in one call, and tunnels that can be created.
const MAX_TUNNELS: usize = 1000;

/// Config text that one call reads.
const MAX_READ: usize = 16 * 1024 * 1024;

/// How many calls are refused with an answer in a second. More get none: whoever sends them faster
/// than that must not hold up everybody else.
const MAX_REFUSALS: usize = 64;

type Result<T, E = Error> = std::result::Result<T, E>;

pub struct Service {
    callers: Connection,
    system: Connection,
    executor: Rc<LocalExecutor<'static>>,
    calls: Rc<Calls>,
    pub tunnels: Tunnels,
    /// Held for reading during changes that take several steps, and for writing to exit.
    pub changing: RwLock<()>,
    refusals: Arc<Semaphore>,
}

struct Call {
    message: Message,
    ticket: Ticket,
}

/// A config that is good enough to be stored. Parsed again when needed, because the result can take
/// many times the memory of the text.
struct Candidate {
    name: TunnelName,
    text: Zeroizing<String>,
    has_hooks: bool,
    save_config: bool,
}

impl Candidate {
    fn new(name: &str, text: String) -> Result<Self> {
        let text = Zeroizing::new(text);
        let name = parse_name(name)?;
        let text = normalize(&text);
        if text.len() > wgrs_core::config::MAX_CONFIG_LEN {
            return Err(Error::InvalidConfig("the config is larger than 1 MiB".into()));
        }
        let parsed = parse(&text);
        if !parsed.is_valid() {
            return Err(Error::InvalidConfig(problem(&parsed)));
        }
        let Interface { hooks, save_config, .. } = parsed.config.interface;
        Ok(Self { name, text, has_hooks: !hooks.is_empty(), save_config })
    }

    /// Whether storing this under the name of `stored` lets root run something new. Commands are
    /// only trusted if they come from a file in which `wg-quick` sees the same commands as we do.
    fn adds_hooks_to(&self, stored: &Stored) -> bool {
        if !self.has_hooks {
            return false;
        }
        let stored = parse(&stored.text);
        !(stored.is_valid() && parse(&self.text).config.hooks_are_subset_of(&stored.config))
    }
}

/// The first reason why `wgrs` would not store a config, or an empty string.
fn problem(parsed: &wgrs_core::Parsed) -> String {
    let problem = parsed.first_error().map(|error| format!("line {}: {}", error.line + 1, error.message));
    problem.unwrap_or_default()
}

fn parse_name(name: &str) -> Result<TunnelName> {
    TunnelName::new(name).map_err(|e| Error::InvalidName(e.to_string()))
}

fn failed(e: impl Display) -> Error {
    Error::Failed(e.to_string())
}

fn not_found(name: &TunnelName) -> Error {
    Error::NotFound(format!("there is no tunnel named {name}"))
}

fn exists(name: &TunnelName) -> Error {
    Error::Exists(format!("a tunnel named {name} already exists"))
}

fn changed_meanwhile() -> Error {
    Error::Conflict("the tunnel was changed by somebody else; try again".into())
}

fn text_of(error: Error) -> String {
    match error {
        Error::ZBus(e) => error_text(e),
        Error::NotAuthorized(text)
        | Error::InvalidName(text)
        | Error::InvalidConfig(text)
        | Error::NotFound(text)
        | Error::Exists(text)
        | Error::Conflict(text)
        | Error::Failed(text) => text,
    }
}

fn read(name: &TunnelName) -> Result<Stored> {
    store::read(name).map_err(|e| match e {
        ReadError::Missing => not_found(name),
        ReadError::NotAFile => Error::Failed(format!("{name}.conf is not a regular file")),
        ReadError::Unusable(why) => Error::Failed(format!("{name}.conf {why}")),
    })
}

fn require(name: &TunnelName) -> Result<()> {
    if store::exists(name).map_err(failed)? { Ok(()) } else { Err(not_found(name)) }
}

fn check_count(count: usize) -> Result<()> {
    if count > MAX_TUNNELS {
        return Err(Error::Failed(format!("at most {MAX_TUNNELS} tunnels at a time")));
    }
    Ok(())
}

impl Call {
    fn args<'a, T: zbus::zvariant::DynamicDeserialize<'a>>(
        &self,
        body: &'a zbus::message::Body,
    ) -> Result<T> {
        body.deserialize().map_err(|_| Error::Failed("the arguments are malformed".into()))
    }

    /// One short line per change, for the journal.
    fn log(&self, action: &str, name: &TunnelName, result: std::result::Result<(), &str>) {
        let result = match result {
            Ok(()) => "ok".into(),
            Err(e) => e.replace('\n', " "),
        };
        eprintln!("uid {}: {action} {name}: {result}", self.ticket.uid);
    }
}

impl Service {
    /// Answers calls on the connection `callers` and uses `system` for its own.
    pub async fn new(
        callers: &Connection,
        system: &Connection,
        executor: &Rc<LocalExecutor<'static>>,
        calls: &Rc<Calls>,
    ) -> zbus::Result<Self> {
        Ok(Self {
            callers: callers.clone(),
            system: system.clone(),
            executor: executor.clone(),
            calls: calls.clone(),
            tunnels: Tunnels::new(Systemd::new(system).await?),
            changing: RwLock::default(),
            refusals: Arc::new(Semaphore::new(MAX_REFUSALS)),
        })
    }

    /// Starts to process a method call. Never waits for anything that a caller controls, because
    /// everybody else's calls come after this one.
    pub async fn accept(self: &Rc<Self>, message: Message) {
        let ticket = {
            let header = message.header();
            let Some(sender) = header.sender() else { return };
            if message.data().len() > MAX_MESSAGE {
                Err("this is too large; try fewer tunnels at once")
            } else {
                let Ok(uid) = self.calls.user(sender).await else { return };
                self.calls.admit(uid, message.data().len()).ok_or("too much at once; try again later")
            }
        };
        let ticket = match ticket {
            Ok(ticket) => ticket,
            Err(reason) => {
                self.refuse(message, reason);
                return;
            }
        };
        let service = self.clone();
        // Failing to reply means that the caller is gone or the bus is, and then nobody is
        // interested in the error.
        self.executor.spawn(async move { drop(service.process(Call { message, ticket }).await) }).detach();
    }

    /// Answers a call that is not processed. At a limited rate, and beyond that not at all.
    fn refuse(&self, message: Message, reason: &str) {
        let Some(permit) = self.refusals.try_acquire_arc() else { return };
        let reply = fdo::Error::LimitsExceeded(reason.into()).create_reply(&message.header());
        drop(message);
        let callers = self.callers.clone();
        self.executor
            .spawn(async move {
                if let Ok(reply) = reply {
                    let _ = callers.send(&reply).await;
                }
                async_io::Timer::after(Duration::from_secs(1)).await;
                drop(permit);
            })
            .detach();
    }

    async fn process(self: &Rc<Self>, call: Call) -> zbus::Result<()> {
        let call = Rc::new(call);
        let header = call.message.header();
        let ours = header.path().is_some_and(|path| path == PATH)
            && header.interface().is_none_or(|interface| interface == SERVICE);
        let method = header.member().map(|member| member.as_str()).filter(|_| ours).unwrap_or_default();
        match method {
            "ListTunnels" => self.reply(&call, self.list_tunnels(&call).await).await,
            "Stats" => self.reply(&call, self.stats(&call).await).await,
            "SetActive" => self.reply(&call, self.set_active(&call).await).await,
            "ReadConfigs" => match self.read_configs(&call).await {
                Ok(mut tunnels) => {
                    let sent = self.reply(&call, Ok(&tunnels)).await;
                    tunnels.iter_mut().for_each(|tunnel| tunnel.config.zeroize());
                    sent
                }
                Err(e) => self.reply::<()>(&call, Err(e)).await,
            },
            "SaveTunnel" => self.reply(&call, self.save_tunnel(&call).await).await,
            "ImportTunnels" => self.reply(&call, self.import_tunnels(&call).await).await,
            "DeleteTunnels" => self.reply(&call, self.delete_tunnels(&call).await).await,
            "SetAutostart" => self.reply(&call, self.set_autostart(&call).await).await,
            _ => {
                let error = fdo::Error::UnknownMethod("no such method".into());
                self.callers.reply_dbus_error(&header, error).await
            }
        }
    }

    async fn reply<T: Serialize + DynamicType>(&self, call: &Call, result: Result<T>) -> zbus::Result<()> {
        let header = call.message.header();
        if header.primary().flags().contains(Flags::NoReplyExpected) {
            return Ok(());
        }
        match result {
            Ok(value) => self.callers.reply(&header, &value).await,
            Err(error) => self.callers.reply_dbus_error(&header, error).await,
        }
    }

    async fn authorize(&self, call: &Call, action: &str) -> Result<()> {
        self.authorize_with(call, action, &Details::new()).await
    }

    async fn authorize_with(&self, call: &Call, action: &str, details: &Details) -> Result<()> {
        let header = call.message.header();
        let interactive = header.primary().flags().contains(Flags::AllowInteractiveAuth);
        let sender = header.sender().expect("checked by `accept`");
        polkit::authorize(&self.system, sender, action, details, interactive).await
    }

    async fn tunnels_changed(&self) {
        let _ = self.callers.emit_signal(None::<&str>, PATH, SERVICE, "TunnelsChanged", &()).await;
    }

    async fn list_tunnels(&self, call: &Call) -> Result<Vec<TunnelInfo>> {
        self.authorize(call, actions::STATUS).await?;
        let mut failures = self.tunnels.failures().await;
        let active = links::active().map_err(failed)?;
        let enabled = systemd::enabled();
        let mut read = 0;
        let mut tunnels = Vec::new();
        for name in store::names().map_err(failed)? {
            let mut info = TunnelInfo {
                active: active.contains(name.as_str()),
                autostart: enabled.contains(name.as_str()),
                ..Default::default()
            };
            if !info.active {
                info.failure = failures.remove(&name).unwrap_or_default();
            }
            let too_large = "not shown, because the configs are too large";
            if read < MAX_READ {
                match store::read(&name) {
                    Ok(Stored { text, etag }) => {
                        read += text.len();
                        // Also without a description: it can be read.
                        info.etag = etag;
                        let described = describe(info.clone(), &text);
                        if call.ticket.charge(text.len() + size(&described)) {
                            info = described;
                        } else {
                            info.problem = too_large.into();
                        }
                    }
                    Err(ReadError::Missing) => continue,
                    Err(ReadError::NotAFile) => info.problem = "this is not a regular file".into(),
                    Err(ReadError::Unusable(why)) => info.problem = format!("the file {why}"),
                }
                future::yield_now().await;
            } else {
                info.problem = too_large.into();
            }
            info.name = name.to_string();
            tunnels.push(info);
        }
        Ok(tunnels)
    }

    async fn stats(&self, call: &Call) -> Result<Vec<TunnelStats>> {
        self.authorize(call, actions::STATUS).await?;
        let mut active = links::active().map_err(failed)?;
        // Other programs' interfaces are none of our business.
        let stored = store::names().map_err(failed)?;
        active.retain(|name| stored.iter().any(|stored| stored.as_str() == name));
        if active.is_empty() {
            return Ok(Vec::new());
        }
        let mut counters = Counters::open().map_err(failed)?;
        // An interface that disappeared just now is not an error.
        Ok(active.iter().filter_map(|name| counters.read(name).ok()).collect())
    }

    async fn set_active(self: &Rc<Self>, call: &Rc<Call>) -> Result<Vec<Outcome>> {
        self.authorize(call, actions::CONTROL).await?;
        let body = call.message.body();
        let (names, active): (Vec<String>, bool) = call.args(&body)?;
        self.for_each(call, names, async move |service, call, name| {
            require(name)?;
            // With `SaveConfig`, `wg-quick down` rewrites the file. Connecting may have to use it too.
            let etag = || store::read(name).map(|stored| stored.etag).ok();
            let before = etag();
            let (action, result) = if active {
                let turn = service.tunnels.turn(name).await;
                ("connect", service.tunnels.connect(name, &turn).await)
            } else {
                let turn = service.tunnels.interrupt(name).await;
                ("disconnect", service.tunnels.disconnect(name, &turn).await)
            };
            if etag() != before {
                service.tunnels_changed().await;
            }
            call.log(action, name, result.as_ref().map(|_| ()).map_err(String::as_str));
            result.map_err(Error::Failed)
        })
        .await
    }

    /// Does the same to every tunnel at the same time.
    async fn for_each<F>(
        self: &Rc<Self>,
        call: &Rc<Call>,
        names: Vec<String>,
        action: F,
    ) -> Result<Vec<Outcome>>
    where
        F: AsyncFn(&Rc<Self>, &Call, &TunnelName) -> Result<()> + Clone + 'static,
    {
        check_count(names.len())?;
        let tasks: Vec<_> = names
            .into_iter()
            .map(|name| {
                let (service, call, action) = (self.clone(), call.clone(), action.clone());
                self.executor.spawn(async move {
                    let result = match parse_name(&name) {
                        Ok(name) => action(&service, &call, &name).await,
                        Err(e) => Err(e),
                    };
                    Outcome { name, error: result.err().map(text_of).unwrap_or_default() }
                })
            })
            .collect();
        let mut outcomes = Vec::with_capacity(tasks.len());
        for task in tasks {
            outcomes.push(task.await);
        }
        Ok(outcomes)
    }

    async fn read_configs(&self, call: &Call) -> Result<Vec<NamedConfig>> {
        self.authorize(call, actions::MANAGE).await?;
        let body = call.message.body();
        let (names,): (Vec<String>,) = call.args(&body)?;
        check_count(names.len())?;
        let mut size = 0;
        let mut tunnels = Vec::with_capacity(names.len());
        for name in names {
            let mut stored = read(&parse_name(&name)?)?;
            size += stored.text.len();
            if size > MAX_READ || !call.ticket.charge(stored.text.len()) {
                return Err(Error::Failed("this is too much; read fewer tunnels at a time".into()));
            }
            tunnels.push(NamedConfig { name, config: std::mem::take(&mut stored.text) });
        }
        Ok(tunnels)
    }

    /// Asks for an administrator's password. `Err` when it was not given.
    async fn approve_hooks<'a>(
        &self,
        call: &Call,
        candidates: impl Iterator<Item = &'a Candidate>,
    ) -> Result<()> {
        let candidates: Vec<_> = candidates.collect();
        let configs = candidates.iter().map(|c| (&c.name, parse(&c.text).config));
        let Some(details) = polkit::describe_hooks(configs) else {
            return Err(Error::Failed(match candidates.len() {
                1 => "the password prompt has no room for all commands of this config; as root, \
                      put the file into /etc/wireguard"
                    .into(),
                _ => "the password prompt has no room for all commands of these configs; import \
                      fewer at once"
                    .into(),
            }));
        };
        self.authorize_with(call, actions::HOOKS, &details).await
    }

    async fn save_tunnel(&self, call: &Call) -> Result<String> {
        self.authorize(call, actions::MANAGE).await?;
        let body = call.message.body();
        let (request,): (SaveRequest,) = call.args(&body)?;
        let new = Candidate::new(&request.name, request.config)?;
        let result = if request.replaces.is_empty() {
            self.store_all(call, &[&new], false).await.and_then(|mut results| results.remove(0))
        } else {
            let old = parse_name(&request.replaces)?;
            self.edit(call, &new, &old, &request.etag, request.reconnect).await
        };
        let error = result.as_ref().map(|_| ()).map_err(|e| e.description().unwrap_or_default());
        call.log("save", &new.name, error);
        result
    }

    async fn import_tunnels(&self, call: &Call) -> Result<Vec<Outcome>> {
        self.authorize(call, actions::MANAGE).await?;
        let body = call.message.body();
        let (tunnels, overwrite): (Vec<NamedConfig>, bool) = call.args(&body)?;
        check_count(tunnels.len())?;
        let mut names = Vec::with_capacity(tunnels.len());
        let mut candidates = Vec::with_capacity(tunnels.len());
        for tunnel in tunnels {
            candidates.push(Candidate::new(&tunnel.name, tunnel.config));
            names.push(tunnel.name);
            future::yield_now().await;
        }
        let valid: Vec<_> = candidates.iter().filter_map(|c| c.as_ref().ok()).collect();
        let mut stored = self.store_all(call, &valid, overwrite).await?.into_iter();
        let results = candidates.iter().map(|candidate| match candidate {
            Ok(new) => {
                let result = stored.next().expect("one result per candidate").map(drop).map_err(text_of);
                call.log("import", &new.name, result.as_ref().map(|_| ()).map_err(String::as_str));
                result
            }
            Err(e) => Err(e.description().unwrap_or_default().to_owned()),
        });
        Ok(names
            .into_iter()
            .zip(results)
            .map(|(name, result)| Outcome { name, error: result.err().unwrap_or_default() })
            .collect())
    }

    /// Stores tunnels that are new or, with `overwrite`, replace what is there. One prompt covers
    /// the commands of all of them, and without an approval nothing is stored.
    async fn store_all(
        &self,
        call: &Call,
        tunnels: &[&Candidate],
        overwrite: bool,
    ) -> Result<Vec<Result<String>>> {
        let mut checked = Vec::with_capacity(tunnels.len());
        for new in tunnels {
            checked.push(check_new(new, overwrite));
            future::yield_now().await;
        }
        let to_approve = || tunnels.iter().zip(&checked).filter(|(_, check)| matches!(check, Ok(true)));
        if to_approve().next().is_some() {
            self.approve_hooks(call, to_approve().map(|(new, _)| *new)).await?;
        }
        let mut results = Vec::with_capacity(tunnels.len());
        for (new, checked) in tunnels.iter().zip(checked) {
            results.push(match checked {
                Ok(approved) => self.store_new(new, overwrite, approved).await,
                Err(e) => Err(e),
            });
            future::yield_now().await;
        }
        if results.iter().any(Result::is_ok) {
            self.tunnels_changed().await;
        }
        Ok(results)
    }

    async fn store_new(&self, new: &Candidate, overwrite: bool, approved: bool) -> Result<String> {
        let _turn = self.tunnels.turn(&new.name).await;
        // Once more, because the files may have changed while a prompt was open.
        if check_new(new, overwrite)? && !approved {
            return Err(changed_meanwhile());
        }
        if new.save_config && tunnels::exists(&new.name) {
            return Err(would_be_lost());
        }
        let staged = store::stage(&new.text).map_err(failed)?;
        let etag = staged.commit(&new.name, overwrite).map_err(|e| match e {
            Errno::EXIST => exists(&new.name),
            e => failed(e),
        })?;
        // If the unit failed at boot, that was with an old config.
        self.tunnels.systemd.reset_failed(&systemd::unit(&new.name)).await;
        Ok(etag)
    }

    async fn edit(
        &self,
        call: &Call,
        new: &Candidate,
        old: &TunnelName,
        etag: &str,
        reconnect: bool,
    ) -> Result<String> {
        let approved = check_edit(new, old, etag)?;
        if approved {
            self.approve_hooks(call, [new].into_iter()).await?;
        }

        let connecting = reconnect && tunnels::exists(old);
        let turn = if connecting { self.tunnels.interrupt(old).await } else { self.tunnels.turn(old).await };
        // Once more, because the files may have changed while the prompt was open.
        if check_edit(new, old, etag)? && !approved {
            return Err(changed_meanwhile());
        }
        let rename = new.name != *old;
        let up = tunnels::exists(old);
        if up && !reconnect {
            if rename {
                return Err(Error::Failed(format!("disconnect {old} to rename it")));
            }
            if new.save_config {
                return Err(would_be_lost());
            }
        }
        if rename && tunnels::exists(&new.name) {
            return Err(Error::Exists(format!("a network interface named {} already exists", new.name)));
        }

        // Do what can fail while the tunnel is still up. Then disconnect before the file is
        // replaced: the old commands have to undo what the old commands did, and with `SaveConfig`
        // `wg-quick down` writes to the file.
        let staged = store::stage(&new.text).map_err(failed)?;
        let stopped = if up && reconnect { self.tunnels.disconnect(old, &turn).await } else { Ok(()) };
        let stored = match &stopped {
            Err(e) if rename => return Err(Error::Failed(format!("not renamed: {e}"))),
            _ if rename => self.rename(staged, &new.name, old).await,
            _ => staged.commit(old, true).map_err(failed),
        };
        let connect = connecting || (up && reconnect);
        if stored.is_err() && connect {
            let _ = self.tunnels.connect(old, &turn).await;
        }
        let etag = stored?;
        self.tunnels.systemd.reset_failed(&systemd::unit(&new.name)).await;
        self.tunnels_changed().await;

        stopped.map_err(|e| Error::Failed(format!("saved, but still connected as before: {e}")))?;
        if connect {
            // Never wait for one tunnel while holding another: two renames could block each other.
            drop(turn);
            let turn = self.tunnels.turn(&new.name).await;
            let connected = self.tunnels.connect(&new.name, &turn).await;
            connected.map_err(|e| Error::Failed(format!("saved, but not connected: {e}")))?;
        }
        Ok(etag)
    }

    /// At every moment there is a complete tunnel under one of the names, and it is the one that
    /// connects at boot.
    async fn rename(&self, staged: Staged, new: &TunnelName, old: &TunnelName) -> Result<String> {
        let _complete = self.changing.read().await;
        let etag = staged.commit(new, false).map_err(|e| match e {
            Errno::EXIST => exists(new),
            e => failed(e),
        })?;
        if systemd::enabled().contains(old.as_str()) {
            if let Err(e) = self.enable(new, true).await {
                let _ = store::remove(new);
                return Err(e);
            }
            self.enable(old, false).await?;
            self.reload().await;
        }
        store::remove(old).map_err(|e| Error::Failed(format!("copied, but {old} cannot be removed: {e}")))?;
        Ok(etag)
    }

    async fn delete_tunnels(self: &Rc<Self>, call: &Rc<Call>) -> Result<Vec<Outcome>> {
        self.authorize(call, actions::MANAGE).await?;
        let body = call.message.body();
        let (names,): (Vec<String>,) = call.args(&body)?;
        let enabled = systemd::enabled();
        let outcomes = self
            .for_each(call, names, async |service, call, name| {
                require(name)?;
                let turn = service.tunnels.interrupt(name).await;
                let result = service.delete(name, &turn).await;
                let error = result.as_ref().map(|_| ()).map_err(|e| e.description().unwrap_or_default());
                call.log("delete", name, error);
                result
            })
            .await?;
        if systemd::enabled() != enabled {
            self.reload().await;
        }
        if outcomes.iter().any(|outcome| outcome.error.is_empty()) {
            self.tunnels_changed().await;
        }
        Ok(outcomes)
    }

    async fn delete(&self, name: &TunnelName, turn: &Turn) -> Result<()> {
        // `wg-quick down` needs the file.
        let disconnected = self.tunnels.disconnect(name, turn).await;
        disconnected
            .map_err(|e| Error::Failed(format!("not deleted, because it is still connected: {e}")))?;
        let _complete = self.changing.read().await;
        if systemd::enabled().contains(name.as_str()) {
            self.enable(name, false).await?;
        }
        store::remove(name).map_err(|e| if e == Errno::NOENT { not_found(name) } else { failed(e) })
    }

    async fn set_autostart(&self, call: &Call) -> Result<()> {
        self.authorize(call, actions::MANAGE).await?;
        let body = call.message.body();
        let (name, enabled): (String, bool) = call.args(&body)?;
        let name = parse_name(&name)?;
        let _turn = self.tunnels.turn(&name).await;
        require(&name)?;
        let result = self.enable(&name, enabled).await;
        let error = result.as_ref().map(|_| ()).map_err(|e| e.description().unwrap_or_default());
        call.log(if enabled { "enable" } else { "disable" }, &name, error);
        result?;
        self.reload().await;
        self.tunnels_changed().await;
        Ok(())
    }

    /// Changes whether a tunnel connects at boot. Call [`Self::reload`] afterwards.
    async fn enable(&self, name: &TunnelName, enabled: bool) -> Result<()> {
        let unit = systemd::unit(name);
        self.tunnels.systemd.set_enabled(&unit, enabled).await.map_err(|e| failed(error_text(e)))
    }

    /// Lets systemd notice changed links. What happens at boot does not depend on it.
    async fn reload(&self) {
        let _ = self.tunnels.systemd.reload().await;
    }
}

/// Whether the user has to approve the commands in `new` before it can be stored.
fn check_new(new: &Candidate, overwrite: bool) -> Result<bool> {
    match store::read(&new.name) {
        Err(ReadError::Missing) if store::names().map_err(failed)?.len() >= MAX_TUNNELS => {
            Err(Error::Failed(format!("there are already {MAX_TUNNELS} tunnels")))
        }
        Err(ReadError::Missing) => Ok(new.has_hooks),
        _ if !overwrite => Err(exists(&new.name)),
        Err(ReadError::NotAFile) => Err(Error::Failed(format!("{}.conf is not a regular file", new.name))),
        Err(ReadError::Unusable(_)) => Ok(new.has_hooks),
        Ok(stored) => Ok(new.adds_hooks_to(&stored)),
    }
}

/// Like [`check_new`], for changing or renaming `old`.
fn check_edit(new: &Candidate, old: &TunnelName, etag: &str) -> Result<bool> {
    let stored = read(old)?;
    if stored.etag != etag {
        return Err(Error::Conflict(format!("{old} was changed since you opened it")));
    }
    if new.name == *old {
        return Ok(new.adds_hooks_to(&stored));
    }
    if store::exists(&new.name).map_err(failed)? {
        return Err(exists(&new.name));
    }
    // `%i` in a command stands for the name, so the same commands do something else now.
    Ok(new.has_hooks)
}

fn would_be_lost() -> Error {
    Error::Failed(
        "with SaveConfig, WireGuard overwrites this file when the tunnel disconnects; \
         disconnect first, or save and reconnect"
            .into(),
    )
}

/// Fills in what the file says.
fn describe(mut info: TunnelInfo, text: &str) -> TunnelInfo {
    let parsed = parse(text);
    info.problem = problem(&parsed);
    let Config { interface, peers } = parsed.config;
    let strings = |list: &[wgrs_core::config::Cidr]| list.iter().map(ToString::to_string).collect();
    info.has_hooks = !interface.hooks.is_empty();
    info.public_key = interface.private_key.map(|key| key.public_key().to_string()).unwrap_or_default();
    info.addresses = strings(&interface.addresses);
    info.dns = interface.dns;
    info.listen_port = interface.listen_port.unwrap_or_default();
    info.mtu = interface.mtu.unwrap_or_default();
    info.peers = peers
        .into_iter()
        .map(|peer| PeerInfo {
            public_key: peer.public_key.to_string(),
            endpoint: peer.endpoint.unwrap_or_default(),
            allowed_ips: strings(&peer.allowed_ips),
            persistent_keepalive: peer.persistent_keepalive.unwrap_or_default(),
            has_preshared_key: peer.preshared_key.is_some(),
        })
        .collect();
    info
}

/// Roughly the memory that `info` and the message with it take in addition to the text. For lists of
/// very short entries this is many times as much.
fn size(info: &TunnelInfo) -> usize {
    let lists = info.addresses.len() + info.dns.len();
    let peers = info.peers.iter().map(|peer| 4 + peer.allowed_ips.len()).sum::<usize>();
    100 * (lists + peers)
}
