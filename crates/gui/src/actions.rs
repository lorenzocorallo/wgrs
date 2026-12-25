//! Keyboard shortcuts.

use gpui_kit::{App, KeyBinding, actions, component::input::Redo};

actions!(
    wgrs,
    [
        // Everywhere
        NewTunnel,
        ImportFiles,
        BackUp,
        OpenSettings,
        EditTunnel,
        ExportSelected,
        HideSelected,
        DeleteSelected,
        Save,
        NextProblem,
        FocusFilter,
        Back,
        CloseMessage,
        ShowShortcuts,
        Quit,
        // In the filter field
        FocusList,
        // In the list, and most of them in the details
        SelectPrevious,
        SelectNext,
        ExtendPrevious,
        ExtendNext,
        PreviousPage,
        NextPage,
        SelectFirst,
        SelectLast,
        SelectAll,
        Toggle,
        Open,
    ]
);

pub fn bind_keys(cx: &mut App) {
    let shell = Some("Shell");
    let list = Some("TunnelList");
    let details = Some("Details");
    cx.bind_keys([
        KeyBinding::new("ctrl-n", NewTunnel, shell),
        KeyBinding::new("ctrl-o", ImportFiles, shell),
        KeyBinding::new("ctrl-,", OpenSettings, shell),
        KeyBinding::new("ctrl-e", EditTunnel, shell),
        KeyBinding::new("ctrl-s", Save, shell),
        // The toolkit has only Ctrl+Y.
        KeyBinding::new("ctrl-shift-z", Redo, Some("Input")),
        KeyBinding::new("f8", NextProblem, Some("Editing")),
        KeyBinding::new("ctrl-f", FocusFilter, shell),
        KeyBinding::new("escape", Back, shell),
        // Comes before the one above, and leaves the key to it if there is no message.
        KeyBinding::new("escape", CloseMessage, shell),
        KeyBinding::new("escape", CloseMessage, None),
        KeyBinding::new("f1", ShowShortcuts, shell),
        KeyBinding::new("ctrl-q", Quit, shell),
        KeyBinding::new("delete", DeleteSelected, Some("Shell && !Editing && !Input")),
        KeyBinding::new("down", FocusList, Some("Filter > Input")),
        KeyBinding::new("escape", Back, Some("Filter")),
        KeyBinding::new("escape", CloseMessage, Some("Filter")),
        KeyBinding::new("up", SelectPrevious, list),
        KeyBinding::new("down", SelectNext, list),
        KeyBinding::new("shift-up", ExtendPrevious, list),
        KeyBinding::new("shift-down", ExtendNext, list),
        KeyBinding::new("pageup", PreviousPage, list),
        KeyBinding::new("pagedown", NextPage, list),
        KeyBinding::new("home", SelectFirst, list),
        KeyBinding::new("end", SelectLast, list),
        KeyBinding::new("ctrl-a", SelectAll, list),
        KeyBinding::new("space", Toggle, list),
        KeyBinding::new("enter", Open, list),
        KeyBinding::new("up", SelectPrevious, details),
        KeyBinding::new("down", SelectNext, details),
        KeyBinding::new("pageup", PreviousPage, details),
        KeyBinding::new("pagedown", NextPage, details),
        KeyBinding::new("home", SelectFirst, details),
        KeyBinding::new("end", SelectLast, details),
        KeyBinding::new("enter", Open, Some("Peers")),
        KeyBinding::new("space", Open, Some("Peers")),
    ]);
}

/// What it does, and its keys.
pub type Shortcut = (&'static str, &'static [&'static str]);

/// For the overview, in the order people need them.
pub const SHORTCUTS: [(&str, &[Shortcut]); 3] = [
    (
        "In the list",
        &[
            ("Choose a tunnel", &["up", "down"]),
            ("Connect or disconnect", &["space"]),
            ("Show details", &["enter"]),
            ("Select several", &["shift-up", "shift-down"]),
            ("Select all", &["ctrl-a"]),
            ("Filter", &["ctrl-f"]),
        ],
    ),
    (
        "Tunnels",
        &[
            ("New", &["ctrl-n"]),
            ("Import", &["ctrl-o"]),
            ("Edit", &["ctrl-e"]),
            ("Delete", &["delete"]),
            ("Save", &["ctrl-s"]),
            ("Next problem in a config", &["f8"]),
        ],
    ),
    (
        "Window",
        &[
            ("Go back, or close a message", &["escape"]),
            ("Settings", &["ctrl-,"]),
            ("These shortcuts", &["f1"]),
            ("Quit", &["ctrl-q"]),
        ],
    ),
];
