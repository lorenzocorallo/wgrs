//! The first start: which tunnels are there, and how should wgrs look. Every choice takes effect at once, so
//! leaving early loses nothing.

use crate::{
    frame,
    page::{self, FORM, PageEvent, column, is_low},
    preferences::Preferences,
    settings::{theme_choice, tray_choice},
    state::{Status, Store},
    widgets::{Tone, banner, check, heading, mono, own_click, panel, tunnel_mark},
};
use gpui_kit::{
    AnyElement, Context, Div, Entity, EventEmitter, FocusHandle, InteractiveElement as _, IntoElement,
    KeyDownEvent, ParentElement as _, Pixels, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, UniformListScrollHandle, Window,
    component::{
        ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _,
        button::{Button, ButtonVariants as _},
        h_flex,
        scroll::ScrollableElement as _,
        v_flex,
    },
    div, point,
    prelude::FluentBuilder as _,
    px, uniform_list,
};
use std::ops::Range;

const ROW: Pixels = px(36.);
/// Around the rows.
const INSET: Pixels = px(4.);

#[derive(Clone, Copy, PartialEq)]
enum Step {
    Tunnels,
    Look,
}

pub struct Setup {
    store: Entity<Store>,
    preferences: Entity<Preferences>,
    step: Step,
    scroll: UniformListScrollHandle,
    /// The button that goes on.
    next: FocusHandle,
    _subscriptions: [Subscription; 2],
}

impl EventEmitter<PageEvent> for Setup {}

impl Setup {
    pub fn new(store: Entity<Store>, preferences: Entity<Preferences>, cx: &mut Context<Self>) -> Self {
        let subscriptions =
            [cx.observe(&store, |_, _, cx| cx.notify()), cx.observe(&preferences, |_, _, cx| cx.notify())];
        Self {
            store,
            preferences,
            step: Step::Tunnels,
            scroll: UniformListScrollHandle::new(),
            next: cx.focus_handle().tab_stop(true),
            _subscriptions: subscriptions,
        }
    }

    pub fn enter(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.next.focus(window, cx);
    }

    /// Goes to the step before, if there is one.
    pub fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.go(Step::Tunnels, window, cx);
    }

    fn go(&mut self, step: Step, window: &mut Window, cx: &mut Context<Self>) {
        self.step = step;
        self.enter(window, cx);
        cx.notify();
    }

    fn finish(&mut self, cx: &mut Context<Self>) {
        self.preferences.update(cx, |preferences, cx| {
            preferences.change(|settings| settings.setup_done = true, cx);
        });
        cx.emit(PageEvent::Close);
    }

    fn tunnel(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let tunnel = &self.store.read(cx).all()[index];
        let name = tunnel.name.clone();
        let shown = !self.preferences.read(cx).get().hidden.contains(name.as_str());
        let info = &tunnel.info;
        let about = if info.problem.is_empty() {
            let address = info.addresses.first().cloned().unwrap_or_default();
            mono(address, cx).text_color(theme.muted_foreground)
        } else {
            div().text_color(theme.warning).child("Config has a problem")
        };
        let label = format!("Show {name}");
        let change = cx.processor({
            let name = name.clone();
            move |this, shown, _, cx| this.show(name.clone(), shown, cx)
        });
        let check = check("shown", label, Some(shown), false, change, cx);
        let hover = theme.list_hover;
        h_flex()
            .id(index)
            .h(ROW)
            .w_full()
            .px_2()
            .gap_3()
            .rounded(theme.radius)
            .text_sm()
            .cursor_pointer()
            .hover(move |row| row.bg(hover))
            .child(own_click(check))
            .child(
                div()
                    .flex_1()
                    .min_w(px(96.))
                    .truncate()
                    .when(!shown, |text| text.text_color(theme.muted_foreground))
                    .child(name.clone()),
            )
            .child(about.min_w_0().truncate())
            .on_click(cx.listener(move |this, _, _, cx| this.show(name.clone(), !shown, cx)))
            .into_any_element()
    }

    fn show(&mut self, name: SharedString, shown: bool, cx: &mut Context<Self>) {
        self.preferences.update(cx, |preferences, cx| match shown {
            true => preferences.show(vec![name.to_string()], cx),
            false => preferences.hide(name.to_string(), cx),
        });
    }

    /// Rows out of sight cannot get the focus, so the keyboard has to be able to scroll.
    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let list = self.scroll.0.borrow().base_handle.clone();
        let page = list.bounds().size.height - ROW;
        let distance = match event.keystroke.key.as_str() {
            "up" => -ROW,
            "down" => ROW,
            "pageup" => -page,
            "pagedown" => page,
            _ => return,
        };
        let offset = list.offset();
        list.set_offset(point(offset.x, (offset.y - distance).clamp(-list.max_offset().y, px(0.))));
        cx.notify();
    }

    /// The tunnels that are there already. They are the reason why nobody has to fill in anything here.
    fn found(&self, count: usize, cx: &mut Context<Self>) -> Div {
        let title = match count {
            1 => "1 tunnel on this computer".to_owned(),
            count => format!("{count} tunnels on this computer"),
        };
        let list = uniform_list(
            "found",
            count,
            cx.processor(|this, range: Range<usize>, _, cx| {
                range.map(|index| this.tunnel(index, cx)).collect::<Vec<_>>()
            }),
        );
        v_flex()
            .min_h_0()
            .gap_3()
            .child(
                v_flex()
                    .flex_none()
                    .child(heading(title, cx).line_height(px(20.)))
                    .child(page::text("Uncheck what you do not want to see here. It keeps working.", cx)),
            )
            .child(
                panel(cx)
                    .relative()
                    .h(ROW * count as f32 + INSET * 2.)
                    // Half a row says that there are more.
                    .max_h(ROW * 7.5 + INSET)
                    .min_h(ROW + INSET * 2.)
                    .p(INSET)
                    .on_key_down(cx.listener(Self::on_key))
                    .child(list.track_scroll(&self.scroll).size_full())
                    .vertical_scrollbar(&self.scroll),
            )
    }

    fn tunnels(&self, low: bool, cx: &mut Context<Self>) -> (Div, Div) {
        let store = self.store.read(cx);
        let count = store.all().len();
        let go_on = |button: Button| {
            button
                .label("Continue")
                .on_click(cx.listener(|this, _, window, cx| this.go(Step::Look, window, cx)))
        };
        let import = |button: Button| {
            button.label("Import…").on_click(cx.listener(|_, _, _, cx| cx.emit(PageEvent::Import)))
        };
        let next = Button::new("next").primary().track_focus(&self.next);
        let intro = v_flex()
            .flex_none()
            .gap_1()
            .when(!low, |intro| intro.child(tunnel_mark(cx).ml(px(-4.)).mb_3()))
            .child(title("Welcome to wgrs"))
            .when(!low, |intro| {
                intro.child(page::text("Switch your WireGuard tunnels on and off, without a password.", cx))
            });
        let (content, actions) = match &store.status {
            Status::Loading { late: false } => (div(), div()),
            Status::Loading { late: true } => (page::text("Looking for your tunnels…", cx), div()),
            Status::Failed(failure) => {
                let (title, text) = failure.explain_no_list();
                let busy = store.is_listing();
                let retry = Button::new("retry")
                    .small()
                    .label(if busy { "Trying…" } else { "Retry" })
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.store.update(cx, |store, cx| store.refresh(cx));
                        cx.notify();
                    }));
                let text = v_flex()
                    .child(div().font_medium().child(title))
                    .child(div().text_color(cx.theme().sidebar_foreground).child(text));
                // Nothing works yet, so going on is not what to do first.
                let next = Button::new("next").track_focus(&self.next);
                (banner(Tone::Error, text, Some(retry.into_any_element()), cx), div().child(go_on(next)))
            }
            Status::Ready if count == 0 => {
                let content = v_flex()
                    .child(heading("No tunnels on this computer yet", cx).line_height(px(20.)))
                    .child(page::text("Import a config or a backup, or create a tunnel later.", cx));
                let later = go_on(Button::new("later").ghost());
                (content, div().child(later).child(import(next)))
            }
            Status::Ready => {
                let actions = div().child(import(Button::new("import").ghost())).child(go_on(next));
                (self.found(count, cx), actions)
            }
        };
        (v_flex().min_h_0().gap(if low { px(8.) } else { px(28.) }).child(intro).child(content), actions)
    }

    fn look(&self, low: bool, cx: &mut Context<Self>) -> (Div, Div) {
        let intro = v_flex()
            .flex_none()
            .gap_1()
            .child(title("Make it yours"))
            .child(page::text("You can change this later in the settings.", cx));
        let content = v_flex()
            .gap(if low { px(16.) } else { px(28.) })
            .child(intro)
            .child(theme_choice(&self.preferences, cx))
            .child(tray_choice(&self.preferences, cx));
        let back = Button::new("previous")
            .ghost()
            .label("Back")
            .on_click(cx.listener(|this, _, window, cx| this.back(window, cx)));
        let done = Button::new("next")
            .primary()
            .track_focus(&self.next)
            .label("Done")
            .on_click(cx.listener(|this, _, _, cx| this.finish(cx)));
        (content, div().child(back).child(done))
    }
}

fn title(text: &'static str) -> Div {
    div().text_xl().line_height(px(28.)).font_semibold().child(text)
}

impl Render for Setup {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let low = is_low(window);
        let has_list = self.step == Step::Tunnels
            && matches!(self.store.read(cx).status, Status::Ready)
            && !self.store.read(cx).all().is_empty();
        let (content, actions) = match self.step {
            Step::Tunnels => self.tunnels(low, cx),
            Step::Look => self.look(low, cx),
        };
        // The same place in every step, so that nothing jumps.
        let above = if low { px(16.) } else { frame::content_size(window).height * 0.1 };
        let content = match has_list {
            // It scrolls by itself.
            true => content.into_any_element(),
            false => {
                // What stands out a little to the left and right must not be cut.
                let room = px(9.);
                let content =
                    div().id("setup").min_h_0().mx(-room).px(room).overflow_y_scroll().child(content);
                content.into_any_element()
            }
        };
        v_flex().size_full().child(
            column(FORM, window)
                .flex()
                .flex_col()
                .max_h_full()
                .min_h_0()
                .pt(above)
                .pb(if low { px(12.) } else { px(24.) })
                .child(content)
                .child(page::buttons(actions).flex_none().pt(if low { px(12.) } else { px(24.) })),
        )
    }
}
