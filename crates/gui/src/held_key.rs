//! Decides what a key does while it is held down.
//!
//! A key usually moves the focus on: Enter goes from the filter to the list, to the details, to their
//! button. If its repeats did the same, a key held for a second would switch a connection or confirm a
//! dialog that nobody has read. So repeats only move and type. Everything else takes another press.

use gpui_kit::{
    AnyElement, App, Context, Empty, InteractiveElement as _, IntoElement, KeyUpEvent, KeystrokeEvent,
    ParentElement as _, Render, Styled as _, Subscription, WeakFocusHandle, Window,
    base::{Root, RootPlugin},
    div,
};
use std::slice;

pub fn install(cx: &mut App) {
    Root::register_plugin::<HeldKey>(cx, HeldKey::new);
}

struct HeldKey {
    /// The key that went down last and has not come up yet, and what had the focus then.
    down: Option<(String, Option<WeakFocusHandle>)>,
    _subscriptions: [Subscription; 2],
}

impl HeldKey {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let this = cx.weak_entity();
        let own_window = window.window_handle();
        let keys = cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle() != own_window {
                return;
            }
            if this.update(cx, |this, cx| this.is_unwanted(event, window, cx)).unwrap_or(false) {
                cx.stop_propagation();
            }
        });
        // A key that comes up while another window has the focus is not reported.
        let activation = cx.observe_window_activation(window, |this, _, _| this.down = None);
        Self { down: None, _subscriptions: [keys, activation] }
    }

    fn is_unwanted(&mut self, event: &KeystrokeEvent, window: &Window, cx: &App) -> bool {
        let focus = window.focused(cx).map(|focus| focus.downgrade());
        match &self.down {
            Some((key, began)) if *key == event.keystroke.key => !may_repeat(event, *began == focus, cx),
            _ => {
                self.down = Some((event.keystroke.key.clone(), focus));
                false
            }
        }
    }
}

fn may_repeat(event: &KeystrokeEvent, same_focus: bool, cx: &App) -> bool {
    let key = event.keystroke.key.as_str();
    if matches!(key, "up" | "down" | "left" | "right" | "home" | "end" | "pageup" | "pagedown" | "tab") {
        return true;
    }
    let Some(input) = event.context_stack.last().filter(|context| context.contains("Input")) else {
        return false;
    };
    let many_lines = input.get("mode").is_some_and(|mode| mode == "editor");
    let keymap = cx.key_bindings();
    let (bindings, _) =
        keymap.borrow().bindings_for_input(slice::from_ref(&event.keystroke), &event.context_stack);
    let is_shortcut = bindings.first().is_some_and(|binding| binding.action().name().starts_with("wgrs::"));
    same_focus && !is_shortcut && key != "escape" && (key != "enter" || many_lines)
}

impl RootPlugin for HeldKey {
    fn decorate(&self, surface: AnyElement, root: &Root, _: &mut Window, _: &mut App) -> impl IntoElement {
        let this = root.plugin::<Self>();
        // Around everything, dialogs included, because the focus can be anywhere when a key comes up.
        div().size_full().child(surface).capture_key_up(move |event: &KeyUpEvent, _, cx| {
            if let Some(this) = &this {
                this.update(cx, |this, _| {
                    this.down.take_if(|(key, _)| *key == event.keystroke.key);
                });
            }
        })
    }

    fn has_open_layers(&self, _: &App) -> bool {
        false
    }
}

impl Render for HeldKey {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}
