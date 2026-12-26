---
name: gpui-keymap-crash
description: GPUI 0.3.0 panics at start on sway when the last used keyboard is gone; wtype in tests triggers it
metadata:
  type: project
---

`gpui_platform_linux` 0.3.0 (`wayland/client.rs`, `Event::Modifiers`, `keymap_state…unwrap()`) panics when
`modifiers` arrives before any `keymap`. sway does that after the last used keyboard went away (unplugged, or a
`wtype` call ended) while another one is still there. Upstream `main` had the same code on 2026-12-25. Hyprland
0.57.2 is safe: `destroyKeyboard` switches to the next keyboard (read in its source, not tested by unplugging).

**Why:** we documented it in the README instead of carrying a copy of the 17.7k line backend. Reporting it to
GPUI needs the user's OK.

**How to apply:** in the testbed, send all keys with one `wtype -s 500 -k Down -s 300 -k Down`; separate calls
lose keys, and a call before the window opens can crash it. On a GPUI update, check whether the note in the README
can go. See [[wgrs-testbed-gotchas]], [[gpui-event-delivery-traps]].
