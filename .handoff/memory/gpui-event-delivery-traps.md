---
name: gpui-event-delivery-traps
description: "gpui 0.3 / gpui-kit 1.1 behaviour that loses events or focus when windows, pages or messages cover each other"
metadata:
  type: reference
---

Learned on 2026-12-24 from the sources of gpui 0.3.0 and gpui-kit 1.1.0 while fixing the wgrs window:

- `subscribe_in`, `defer_in` and `WeakEntity::update_in` go to the window that last drew or read the entity. If that window is closed, the event or answer is dropped without an error. An entity that is covered by a page is not drawn, so after a window move it must be read during a draw (`keep_reachable` in `shell.rs`).
- Close an old window inside the build closure of the new one, before its first draw, so there is no gap.
- Messages (notifications) and dialogs are outside the `Shell` key context: shortcuts of the shell do not work while one has the focus. Use an application-level handler (`App::on_action`).
- `list()` renders only visible rows. A row that scrolls out of sight loses the focus and `on_focus_lost` fires.
- Test runs share settings: hiding a tunnel in one run moves the rows for the next one, so coordinates then hit another tunnel.

How the machine itself misleads is in [[wgrs-testbed-gotchas]].
