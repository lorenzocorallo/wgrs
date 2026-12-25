//! What the icon and the menu show, and what a click does.

use async_channel::Sender;
use futures_lite::future;
use ksni::{
    Icon, MenuItem, OfflineReason, ToolTip,
    menu::{CheckmarkItem, StandardItem, SubMenu},
};
use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    env,
    path::PathBuf,
    process::Command,
    thread,
};
use wgrs_common::dbus::{CANCELLED, Error, Outcome, TunnelInfo};

include!(concat!(env!("OUT_DIR"), "/icons.rs"));

/// With more tunnels than this, the inactive ones that do not fit are in a submenu.
const MENU_LIMIT: usize = 10;

/// Work that needs a bus connection.
pub enum Request {
    Switch(Switch),
    Notify {
        summary: String,
        body: String,
    },
    /// The settings changed. `answered` ends when whoever said so has got a reply.
    Reload {
        answered: future::Boxed<()>,
    },
    Quit,
}

pub struct Switch {
    id: u64,
    pub names: Vec<String>,
    pub active: bool,
}

#[derive(PartialEq)]
struct Tunnel {
    name: String,
    has_problem: bool,
}

struct Switching {
    id: u64,
    active: bool,
}

pub struct Tray {
    requests: Sender<Request>,
    refresh: Sender<()>,
    /// `None` until the daemon has answered once.
    tunnels: Option<Vec<Tunnel>>,
    /// Why the last attempt to list the tunnels failed.
    problem: Option<String>,
    hidden: BTreeSet<String>,
    /// All WireGuard interfaces, including those that are not wgrs tunnels.
    active: BTreeSet<String>,
    /// Interfaces the daemon was already asked about and does not know. Something may set one of them up
    /// and down all day, which must not start the daemon every time.
    strangers: BTreeSet<String>,
    switching: BTreeMap<String, Switching>,
    last_switch: u64,
    /// The tunnels that are not in the submenu. Tunnels that change their state stay where they are until
    /// the menu opens again, or a click could hit the wrong one: it only says which position was clicked.
    top: BTreeSet<String>,
    /// No tray host was running at some point. A `Cell`, because ksni reports it with `&self`.
    pub host_missing: Cell<bool>,
}

impl Tray {
    pub fn new(
        hidden: BTreeSet<String>,
        active: BTreeSet<String>,
        requests: Sender<Request>,
        refresh: Sender<()>,
    ) -> Self {
        Self {
            requests,
            refresh,
            tunnels: None,
            problem: None,
            hidden,
            active,
            strangers: BTreeSet::new(),
            switching: BTreeMap::new(),
            last_switch: 0,
            top: BTreeSet::new(),
            host_missing: Cell::new(false),
        }
    }

    pub fn set_hidden(&mut self, hidden: BTreeSet<String>) {
        if self.hidden != hidden {
            self.hidden = hidden;
            self.arrange();
        }
    }

    /// Chooses the tunnels at the top of the menu: all that are in use, then the first others.
    fn arrange(&mut self) {
        let in_use = |name: &String| self.active.contains(name) || self.switching.contains_key(name);
        let (mut top, others): (Vec<_>, Vec<_>) =
            self.visible().map(|t| t.name.clone()).partition(|name| in_use(name));
        let free = MENU_LIMIT.saturating_sub(top.len());
        top.extend(others.into_iter().take(free));
        self.top = top.into_iter().collect();
    }

    pub fn set_tunnels(&mut self, tunnels: Result<Vec<TunnelInfo>, Error>, hidden: BTreeSet<String>) {
        self.set_hidden(hidden);
        match tunnels {
            Ok(tunnels) => {
                let tunnels = tunnels.into_iter();
                let tunnels = tunnels.map(|t| Tunnel { name: t.name, has_problem: !t.problem.is_empty() });
                let tunnels: Vec<_> = tunnels.collect();
                self.strangers.extend(self.active.iter().cloned());
                self.strangers.retain(|name| !tunnels.iter().any(|t| t.name == *name));
                if self.tunnels.as_ref() != Some(&tunnels) {
                    self.tunnels = Some(tunnels);
                    self.arrange();
                }
                self.problem = None;
            }
            // An old list is still useful, so it stays.
            Err(error) => self.problem = Some(message(&error)),
        }
    }

    pub fn set_active(&mut self, active: BTreeSet<String>) {
        self.active = active;
        let is_listed = |name: &String| self.tunnels.iter().flatten().any(|t| t.name == *name);
        let unknown: Vec<_> =
            self.active.difference(&self.strangers).filter(|n| !is_listed(n)).cloned().collect();
        if !unknown.is_empty() {
            self.strangers.extend(unknown);
            self.request_refresh();
        }
    }

    /// Returns a title and a message for each failure the user should hear about.
    pub fn finish(
        &mut self,
        switch: &Switch,
        result: Result<Vec<Outcome>, Error>,
        active: Option<BTreeSet<String>>,
    ) -> Vec<(String, String)> {
        if let Some(active) = active {
            self.set_active(active);
        }
        // Disconnecting a tunnel here makes an earlier attempt to connect it fail, as intended.
        let is_current = |name: &str| self.switching.get(name).is_some_and(|s| s.id == switch.id);
        let mut failures = Vec::new();
        match result {
            Ok(outcomes) => {
                let is_failure = |error: &str| !error.is_empty() && error != CANCELLED;
                let failed = outcomes.into_iter().filter(|o| is_failure(&o.error) && is_current(&o.name));
                failures.extend(failed.map(|o| (o.name, o.error)));
            }
            Err(error) => {
                if matches!(error, Error::ZBus(_)) {
                    self.problem = Some(message(&error));
                }
                let names: Vec<_> =
                    switch.names.iter().map(String::as_str).filter(|n| is_current(n)).collect();
                if !names.is_empty() {
                    failures.push((names.join(", "), message(&error)));
                }
            }
        }
        self.switching.retain(|_, s| s.id != switch.id);
        if !failures.is_empty() {
            // The tunnel may be gone, or the daemon.
            self.request_refresh();
        }
        let verb = if switch.active { "connect" } else { "disconnect" };
        failures.into_iter().map(|(names, error)| (format!("Could not {verb} {names}"), error)).collect()
    }

    fn request_refresh(&self) {
        // Full means that a refresh is about to happen anyway.
        let _ = self.refresh.try_send(());
    }

    fn request(&self, request: Request) {
        // Unbounded, and only closed when the process ends.
        let _ = self.requests.try_send(request);
    }

    /// Marks the tunnels before the daemon hears of it, so that a second click finds them busy.
    fn switch(&mut self, names: Vec<String>, active: bool) {
        self.last_switch += 1;
        let id = self.last_switch;
        self.switching.extend(names.iter().map(|name| (name.clone(), Switching { id, active })));
        self.request(Request::Switch(Switch { id, names, active }));
    }

    /// Tunnels the user wants to see, sorted by name.
    fn visible(&self) -> impl Iterator<Item = &Tunnel> {
        self.tunnels.iter().flatten().filter(|t| !self.hidden.contains(&t.name))
    }

    fn connected(&self) -> Vec<&str> {
        if self.tunnels.is_none() {
            // Without a list, any WireGuard interface is the best guess.
            return self.active.difference(&self.hidden).map(String::as_str).collect();
        }
        self.visible().map(|t| t.name.as_str()).filter(|name| self.active.contains(*name)).collect()
    }

    /// Everything that is up or coming up.
    fn disconnectable(&self) -> Vec<String> {
        self.visible()
            .filter(|t| match self.switching.get(&t.name) {
                Some(switching) => switching.active,
                None => self.active.contains(&t.name),
            })
            .map(|t| t.name.clone())
            .collect()
    }

    fn tunnel_item(&self, tunnel: &Tunnel) -> MenuItem<Self> {
        let active = self.active.contains(&tunnel.name);
        let switching = self.switching.get(&tunnel.name);
        let note = match switching {
            Some(Switching { active: true, .. }) => " (connecting…)",
            Some(Switching { active: false, .. }) => " (disconnecting…)",
            // Only a hint: wg-quick may accept what the checks of wgrs do not.
            None if tunnel.has_problem => " (check config)",
            None => "",
        };
        let name = tunnel.name.clone();
        CheckmarkItem {
            label: escape_label(&format!("{name}{note}")),
            enabled: switching.is_none(),
            checked: active,
            activate: Box::new(move |tray: &mut Self| {
                // A host can still send a click that was made before it saw the item disabled.
                if !tray.switching.contains_key(&name) {
                    tray.switch(vec![name.clone()], !active);
                }
            }),
            ..Default::default()
        }
        .into()
    }

    fn tunnel_items(&self) -> Vec<MenuItem<Self>> {
        let (top, rest): (Vec<_>, Vec<_>) = self.visible().partition(|t| self.top.contains(&t.name));
        let mut items: Vec<_> = top.into_iter().map(|t| self.tunnel_item(t)).collect();
        if !rest.is_empty() {
            let submenu = rest.into_iter().map(|t| self.tunnel_item(t)).collect();
            items.push(SubMenu { label: "More tunnels".into(), submenu, ..Default::default() }.into());
        }
        items
    }
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        "wgrs".into()
    }

    fn title(&self) -> String {
        "wgrs".into()
    }

    /// Not installed by wgrs: the names let icon themes replace the pixmaps. They must not start with
    /// the app id, because hosts that shorten unknown names at dashes would show the app icon.
    fn icon_name(&self) -> String {
        if self.connected().is_empty() { "wgrs-disconnected" } else { "wgrs-connected" }.into()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        let icons = if self.connected().is_empty() { DISCONNECTED } else { CONNECTED };
        icons.iter().map(|&(size, data)| Icon { width: size, height: size, data: data.to_vec() }).collect()
    }

    fn tool_tip(&self) -> ToolTip {
        let connected = self.connected();
        let description = match connected.as_slice() {
            [] => "Not connected".into(),
            names => format!("Connected: {}", escape_markup(&names.join(", "))),
        };
        ToolTip { title: "wgrs".into(), description, ..Default::default() }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.open_window(None);
    }

    fn menu_about_to_show(&mut self) {
        self.arrange();
        // The config of a stranger may have been added by hand since.
        if self.problem.is_some() || !self.strangers.is_disjoint(&self.active) {
            self.request_refresh();
        }
    }

    fn watcher_offline(&self, _reason: OfflineReason) -> bool {
        self.host_missing.set(true);
        true
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let mut items = self.tunnel_items();
        let status = match (&self.problem, &self.tunnels) {
            (Some(problem), _) => Some(problem.as_str()),
            (None, None) => Some("Loading tunnels…"),
            (None, Some(_)) if items.is_empty() => Some("No tunnels"),
            (None, Some(_)) => None,
        };
        if let Some(status) = status {
            items.push(
                StandardItem { label: escape_label(status), enabled: false, ..Default::default() }.into(),
            );
        }
        if self.problem.is_some() {
            items.push(item("Try again", |tray| tray.request_refresh()));
        }
        items.push(MenuItem::Separator);
        items.push(
            StandardItem {
                label: "Disconnect all".into(),
                enabled: !self.disconnectable().is_empty(),
                activate: Box::new(|tray: &mut Self| {
                    let names = tray.disconnectable();
                    if !names.is_empty() {
                        tray.switch(names, false);
                    }
                }),
                ..Default::default()
            }
            .into(),
        );
        items.push(item("Open wgrs", |tray| tray.open_window(None)));
        items.push(item("Import tunnels…", |tray| tray.open_window(Some("--import"))));
        items.push(item("Quit", |tray| tray.request(Request::Quit)));
        items
    }
}

impl Tray {
    fn open_window(&self, argument: Option<&str>) {
        // Next to this executable first, so that a build directory uses its own window.
        let sibling = env::current_exe().ok().map(|exe| exe.with_file_name("wgrs"));
        let program = sibling.filter(|path| path.is_file()).unwrap_or_else(|| PathBuf::from("wgrs"));
        let mut command = Command::new(program);
        command.args(argument);
        if let Some(token) = ksni::current_xdg_activation_token() {
            // Lets the compositor focus the window. Not every host sends one: waybar does not.
            command.env("XDG_ACTIVATION_TOKEN", token);
        }
        let spawned = command.spawn().and_then(|mut child| {
            // Something has to wait for the child, or it stays behind as a zombie.
            thread::Builder::new().name("window".into()).spawn(move || child.wait())
        });
        if let Err(error) = spawned {
            self.request(Request::Notify {
                summary: "Could not open wgrs".into(),
                body: format!("The program wgrs did not start: {error}"),
            });
        }
    }
}

fn item(label: &str, activate: impl Fn(&mut Tray) + Send + 'static) -> MenuItem<Tray> {
    StandardItem { label: label.into(), activate: Box::new(activate), ..Default::default() }.into()
}

/// In menus, a single underscore marks the access key.
fn escape_label(text: &str) -> String {
    text.replace('_', "__")
}

/// Tooltips and notifications are a subset of HTML.
pub fn escape_markup(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn message(error: &Error) -> String {
    match error {
        Error::ZBus(error) => match zbus::fdo::Error::from(error.clone()) {
            zbus::fdo::Error::ServiceUnknown(_) => "The wgrs service is not installed".into(),
            _ => "The wgrs service does not respond".into(),
        },
        Error::NotAuthorized(text)
        | Error::InvalidName(text)
        | Error::InvalidConfig(text)
        | Error::NotFound(text)
        | Error::Exists(text)
        | Error::Conflict(text)
        | Error::Failed(text) => text.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_channel::Receiver;

    fn tray(names: &[&str], active: &[&str]) -> (Tray, Receiver<Request>, Receiver<()>) {
        let (requests, sent) = async_channel::unbounded();
        let (refresh, refreshes) = async_channel::bounded(1);
        let mut tray = Tray::new(BTreeSet::new(), set(active), requests, refresh);
        let info = |name: &&str| TunnelInfo { name: name.to_string(), ..Default::default() };
        tray.set_tunnels(Ok(names.iter().map(info).collect()), BTreeSet::new());
        (tray, sent, refreshes)
    }

    fn set(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    fn sent(requests: &Receiver<Request>) -> Switch {
        match requests.try_recv() {
            Ok(Request::Switch(switch)) => switch,
            _ => panic!("the daemon was not asked to switch anything"),
        }
    }

    fn outcome(name: &str, error: &str) -> Outcome {
        Outcome { name: name.into(), error: error.into() }
    }

    #[test]
    fn cancelling_an_attempt_is_not_reported_as_its_failure() {
        let (mut tray, requests, _refreshes) = tray(&["home", "office"], &["office"]);
        tray.switch(vec!["home".into()], true);
        let connect = sent(&requests);
        assert_eq!(tray.disconnectable(), ["home", "office"]);
        tray.switch(tray.disconnectable(), false);
        let disconnect = sent(&requests);

        let failures = tray.finish(&connect, Ok(vec![outcome("home", "cancelled")]), None);
        assert!(failures.is_empty());
        // Still busy with the second request.
        assert!(tray.switching.contains_key("home"));
        assert!(tray.disconnectable().is_empty());

        let outcomes = vec![outcome("home", ""), outcome("office", "stuck")];
        let failures = tray.finish(&disconnect, Ok(outcomes), Some(set(&["office"])));
        assert_eq!(failures, [("Could not disconnect office".into(), "stuck".into())]);
        assert!(tray.switching.is_empty());
    }

    #[test]
    fn the_daemon_is_asked_only_once_about_a_foreign_interface() {
        let (mut tray, _requests, refreshes) = tray(&["home"], &[]);
        tray.set_active(set(&["home"]));
        assert!(refreshes.try_recv().is_err());
        tray.set_active(set(&["foreign", "home"]));
        assert!(refreshes.try_recv().is_ok());
        // It is gone again before the answer, and then comes back.
        tray.set_active(set(&["home"]));
        tray.set_tunnels(Ok(vec![TunnelInfo { name: "home".into(), ..Default::default() }]), BTreeSet::new());
        tray.set_active(set(&["foreign", "home"]));
        assert!(refreshes.try_recv().is_err());
        ksni::Tray::menu_about_to_show(&mut tray);
        assert!(refreshes.try_recv().is_ok());
    }

    #[test]
    fn a_long_menu_moves_tunnels_only_when_it_opens() {
        let names: Vec<_> = (10..30).map(|n| format!("t{n}")).collect();
        let names: Vec<_> = names.iter().map(String::as_str).collect();
        let (mut tray, _requests, _refreshes) = tray(&names, &["t25"]);
        let top = |tray: &Tray| {
            let mut items = tray.tunnel_items();
            let Some(MenuItem::SubMenu(more)) = items.pop() else { panic!("no submenu") };
            assert_eq!(items.len() + more.submenu.len(), 20);
            let label = |item| match item {
                MenuItem::Checkmark(tunnel) => tunnel.label,
                _ => panic!("not a tunnel"),
            };
            items.into_iter().map(label).collect::<Vec<_>>()
        };
        let before = top(&tray);
        assert_eq!(before, ["t10", "t11", "t12", "t13", "t14", "t15", "t16", "t17", "t18", "t25"]);

        tray.set_active(set(&names[8..]));
        assert_eq!(top(&tray), before);
        ksni::Tray::menu_about_to_show(&mut tray);
        assert_eq!(top(&tray), names[8..]);
    }
}
