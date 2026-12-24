//! The first steps: is the service there, which tunnels does the user want to see, and how should
//! wgrs look. Every choice takes effect at once, so leaving early loses nothing.

use crate::{
    page::{PageEvent, column, footer, page},
    preferences::Preferences,
    settings::{setting, theme_choice, tray_switch},
    state::{Status, Store},
    widgets::{Tone, banner},
};
use gpui_kit::{
    AnyElement, Context, Div, Entity, EventEmitter, FocusHandle, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, Styled as _, Subscription, Window,
    component::{
        ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _,
        button::{Button, ButtonVariants as _},
        checkbox::Checkbox,
        h_flex,
        scroll::ScrollableElement as _,
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px, uniform_list,
};
use std::ops::Range;

#[derive(Clone, Copy, PartialEq)]
enum Step {
    Service,
    Tunnels,
    Look,
    Done,
}

impl Step {
    const ALL: [Self; 4] = [Self::Service, Self::Tunnels, Self::Look, Self::Done];

    fn title(self) -> &'static str {
        match self {
            Self::Service => "Welcome to wgrs",
            Self::Tunnels => "Your tunnels",
            Self::Look => "Appearance",
            Self::Done => "Setup finished",
        }
    }
}

pub struct Setup {
    store: Entity<Store>,
    preferences: Entity<Preferences>,
    step: Step,
    next: FocusHandle,
    _subscriptions: [Subscription; 2],
}

impl EventEmitter<PageEvent> for Setup {}

impl Setup {
    pub fn new(store: Entity<Store>, preferences: Entity<Preferences>, cx: &mut Context<Self>) -> Self {
        let subscriptions =
            [cx.observe(&store, |_, _, cx| cx.notify()), cx.observe(&preferences, |_, _, cx| cx.notify())];
        let next = cx.focus_handle().tab_stop(true);
        Self { store, preferences, step: Step::Service, next, _subscriptions: subscriptions }
    }

    pub fn enter(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.next.focus(window, cx);
    }

    /// Goes to the step before, if there is one.
    pub fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.go(-1, window, cx);
    }

    fn go(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let now = Step::ALL.iter().position(|step| *step == self.step).unwrap_or_default();
        match now.checked_add_signed(by).and_then(|next| Step::ALL.get(next)) {
            Some(step) => self.step = *step,
            None if by > 0 => self.finish(cx),
            None => {}
        }
        self.enter(window, cx);
        cx.notify();
    }

    pub fn finish(&mut self, cx: &mut Context<Self>) {
        self.preferences.update(cx, |preferences, cx| {
            preferences.change(|settings| settings.setup_done = true, cx);
        });
        cx.emit(PageEvent::Close);
    }

    fn is_ready(&self, cx: &Context<Self>) -> bool {
        matches!(self.store.read(cx).status, Status::Ready)
    }

    /// Whether the service answers. Without an answer it stands on every step that needs the
    /// tunnels, as nothing is known about them.
    fn state(&self, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let store = self.store.read(cx);
        match &store.status {
            Status::Loading => h_flex().text_sm().text_color(muted).child("Looking for the service…"),
            Status::Ready => h_flex()
                .gap_2()
                .text_sm()
                .child(Icon::new(IconName::CircleCheck).size_4().text_color(cx.theme().success))
                .child("The system service is working."),
            Status::Failed(failure) => {
                let (title, text) = failure.explain_no_list();
                let busy = store.is_listing();
                let retry = Button::new("retry")
                    .outline()
                    .small()
                    .label(if busy { "Trying…" } else { "Retry" })
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.store.update(cx, |store, cx| store.refresh(cx));
                        cx.notify();
                    }));
                let text = v_flex()
                    .child(div().font_medium().child(title))
                    .child(div().text_color(muted).child(text));
                banner(Tone::Error, text, Some(retry.into_any_element()), cx)
            }
        }
    }

    fn service(&self, cx: &mut Context<Self>) -> Div {
        let state = self.state(cx);
        v_flex()
            .gap_4()
            .child(div().text_sm().child(
                "wgrs connects the WireGuard tunnels of this computer. They stay in /etc/wireguard, \
                 where wg-quick and other tools find them, too.",
            ))
            .child(state)
            .child(div().text_sm().text_color(cx.theme().muted_foreground).child(
                "You are not asked for a password in daily use. The exception is saving a tunnel \
                 with commands, because those run as root.",
            ))
    }

    fn tunnel(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let tunnel = &self.store.read(cx).all()[index];
        let name = tunnel.name.clone();
        let shown = !self.preferences.read(cx).get().hidden.contains(name.as_str());
        let info = &tunnel.info;
        let endpoint = info.peers.iter().map(|peer| peer.endpoint.as_str()).find(|text| !text.is_empty());
        let (text, color): (SharedString, _) = if info.problem.is_empty() {
            let parts: Vec<_> =
                info.addresses.first().map(String::as_str).into_iter().chain(endpoint).collect();
            (parts.join(" · ").into(), theme.muted_foreground)
        } else {
            (crate::format::sentence(&info.problem).into(), theme.warning)
        };
        let row = h_flex()
            .h(px(52.))
            .gap_3()
            .border_b_1()
            .border_color(theme.border)
            .child(Checkbox::new(index).checked(shown).accessibility_label(format!("Show {name}")).on_click(
                {
                    let name = name.clone();
                    cx.listener(move |this, &shown, _, cx| {
                        this.preferences.update(cx, |preferences, cx| {
                            if shown {
                                preferences.show(vec![name.to_string()], cx);
                            } else {
                                preferences.hide(name.to_string(), cx);
                            }
                        });
                    })
                },
            ))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().text_sm().font_medium().child(name))
                    .child(div().truncate().text_xs().text_color(color).child(text)),
            );
        div().w_full().child(column().child(row)).into_any_element()
    }

    fn tunnels(&self, cx: &mut Context<Self>) -> Div {
        let count = self.store.read(cx).all().len();
        let import = Button::new("import")
            .outline()
            .label("Import files or a backup…")
            .on_click(cx.listener(|_, _, _, cx| cx.emit(PageEvent::Import)));
        let text = if count == 0 {
            "There are no tunnels on this computer yet. Import some now, or create one later."
        } else {
            "Uncheck those that you do not want to see in wgrs. They keep working."
        };
        let intro = v_flex().gap_4().py_5().child(div().text_sm().child(text)).child(h_flex().child(import));
        let list = uniform_list(
            "found",
            count,
            cx.processor(|this, range: Range<usize>, _, cx| {
                range.map(|index| this.tunnel(index, cx)).collect::<Vec<_>>()
            }),
        );
        v_flex()
            .size_full()
            .child(column().flex_none().child(intro))
            .child(div().flex_1().min_h_0().child(list.size_full()))
    }

    fn look(&self, cx: &mut Context<Self>) -> Div {
        v_flex()
            .child(setting(
                "Theme",
                "“System” follows the setting of your desktop.",
                theme_choice(&self.preferences, cx),
                cx,
            ))
            .child(setting(
                "Tray icon",
                "Connect and disconnect from the panel, without this window.",
                tray_switch(&self.preferences, cx),
                cx,
            ))
    }

    fn done(&self, cx: &mut Context<Self>) -> Div {
        let text = match self.store.read(cx).tunnels().len() {
            0 => "Create a tunnel with Ctrl+N, or import one with Ctrl+O.",
            1 => "Your tunnel is in the list. Connect it with its switch or the space bar.",
            _ => "Your tunnels are in the list. Connect them with their switches or the space bar.",
        };
        let state = if self.is_ready(cx) { div().text_sm().child(text) } else { self.state(cx) };
        v_flex().gap_4().child(state).child(
            div()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child("Press F1 for all shortcuts. You can run this setup again from the settings."),
        )
    }
}

impl Render for Setup {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.step {
            Step::Tunnels if self.is_ready(cx) => self.tunnels(cx).into_any_element(),
            step => {
                let content = match step {
                    Step::Service => self.service(cx),
                    Step::Tunnels => self.state(cx),
                    Step::Look => self.look(cx),
                    _ => self.done(cx),
                };
                let content = column().py_5().child(content);
                div().id("setup").size_full().overflow_y_scrollbar().child(content).into_any_element()
            }
        };
        let theme = cx.theme();
        let dots = Step::ALL.map(|step| {
            let color = if step == self.step { theme.primary } else { theme.border };
            div().size(px(6.)).rounded_full().bg(color)
        });
        let actions = div()
            .child(h_flex().flex_1().gap_1p5().children(dots))
            .when(self.step != Step::Service, |actions| {
                actions.child(
                    Button::new("previous")
                        .label("Back")
                        .on_click(cx.listener(|this, _, window, cx| this.back(window, cx))),
                )
            })
            .when(self.step == Step::Service, |actions| {
                actions.child(
                    Button::new("skip")
                        .ghost()
                        .label("Skip setup")
                        .on_click(cx.listener(|this, _, _, cx| this.finish(cx))),
                )
            })
            .child(
                Button::new("next")
                    .primary()
                    .track_focus(&self.next)
                    .label(if self.step == Step::Done { "Finish" } else { "Continue" })
                    .on_click(cx.listener(|this, _, window, cx| this.go(1, window, cx))),
            );
        page(self.step.title(), false, content, cx).child(footer(actions, cx))
    }
}
