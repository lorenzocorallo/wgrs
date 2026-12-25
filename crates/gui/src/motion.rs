//! How things move. Motion explains or confirms, never makes anyone wait, and ends: afterwards the window
//! draws nothing. What people do often or with the keyboard (moving through the list, filtering) does not move.

use gpui_kit::{
    Animation, AnimationElement, AnimationExt as _, App, ElementId, Hsla, IntoElement, ParentElement as _,
    Styled, Svg, TimedTransformation, Transformation, Window,
    base::{
        ReduceMotionPreference, ReducedMotion, Spring, Transition, TransitionId,
        set_reduce_motion_preference, transition,
    },
    component::{IconName, IconNamed as _, MotionTokens},
    div, px, size, svg,
};
use std::time::Duration;

/// For what answers the pointer: colours below it, a switch.
pub const QUICK: Duration = Duration::from_millis(110);
/// For what appears: pages, dialogs, the chart of a tunnel that just connected.
pub const SHORT: Duration = Duration::from_millis(170);
/// The one moment that may be seen: a tunnel is connected.
pub const PULSE: Duration = Duration::from_millis(900);
/// For what follows a hand. It can be turned around at any time, and it does not bounce.
pub const FOLLOW: Spring = Spring::new(Duration::from_millis(230)).with_epsilon(0.05);

/// The same for the components of the toolkit.
pub fn tokens() -> MotionTokens {
    let mut tokens = MotionTokens::default();
    tokens.duration_fast = QUICK;
    tokens.duration_normal = SHORT;
    tokens.spring_control = Spring::new(Duration::from_millis(180));
    tokens.spring_move = FOLLOW;
    tokens
}

/// The toolkit follows the desktop where that says how much movement it wants. Older ones only know whether anything
/// should move at all.
pub fn heed_desktop(cx: &App) {
    cx.spawn(async move |cx| {
        let bus = zbus::Connection::session().await.ok()?;
        let settings = Some("org.freedesktop.portal.Settings");
        let key = ("org.gnome.desktop.interface", "enable-animations");
        let portal = "org.freedesktop.portal.Desktop";
        let path = "/org/freedesktop/portal/desktop";
        let answer = bus.call_method(Some(portal), path, settings, "ReadOne", &key).await.ok()?;
        let animate = answer.body().deserialize::<zbus::zvariant::Value>().ok()?.downcast::<bool>().ok()?;
        if !animate {
            cx.update(|cx| set_reduce_motion_preference(ReduceMotionPreference::Reduce, cx));
        }
        Some(())
    })
    .detach();
}

/// Fast at first, so that it answers at once, and then a soft landing.
pub fn ease_out(delta: f32) -> f32 {
    1. - (1. - delta).powi(4)
}

/// How much of a colour or picture is there, on its way to `opacity`. A fade is not movement, so it stays when the
/// desktop wants less of that.
pub fn fade(id: impl Into<TransitionId>, opacity: f32, window: &mut Window, cx: &mut App) -> f32 {
    let policy = Transition::new(QUICK).ease(ease_out).reduced_motion(ReducedMotion::Continue);
    transition(id, opacity, policy, window, cx)
}

/// How far something is open that takes room, from 0 to 1. It can be turned around at any time, and what is there
/// from the beginning does not move.
pub fn open(id: impl Into<TransitionId>, is_open: bool, window: &mut Window, cx: &mut App) -> f32 {
    transition(id, if is_open { 1. } else { 0. }, Transition::new(SHORT).ease(ease_out), window, cx)
}

/// Fades in with a short step up. It plays once for each `id`.
pub fn arrive<E: Styled + IntoElement + 'static>(
    id: impl Into<ElementId>,
    element: E,
) -> AnimationElement<E> {
    let animation = Animation::new(SHORT).with_easing(ease_out);
    element.with_animation(id, animation, |element, delta| {
        element.relative().top(px(6.) * (1. - delta)).opacity(delta)
    })
}

/// Something is on its way. The only thing that repeats. It turns without rendering any view again.
pub fn ring(color: Hsla) -> Svg {
    let turning = TimedTransformation::rotation(Duration::from_millis(900), Transformation::default());
    svg()
        .path("wgrs/ring.svg")
        .flex_none()
        .size(px(12.))
        .text_color(color)
        .with_timed_transformation(turning.with_max_fps(30.))
}

/// The check mark that says that it worked. `id` has to be new for each time.
pub fn tick(id: impl Into<ElementId>, color: Hsla) -> impl IntoElement {
    let drop = Animation::new(SHORT).with_easing(ease_out);
    svg().path(IconName::Check.path()).size(px(14.)).text_color(color).with_animation(
        id,
        drop,
        |tick, delta| {
            let scale = 0.5 + 0.5 * delta;
            tick.with_transformation(Transformation::scale(size(scale, scale)).with_alpha(delta))
        },
    )
}

/// One wave that leaves the dot of a tunnel that just connected. `id` has to be new for each time.
pub fn pulse(id: impl Into<ElementId>, color: Hsla) -> impl IntoElement {
    let wave = Animation::new(PULSE).with_easing(ease_out);
    // Without a size of its own, so that nothing moves around it.
    div().absolute().inset_0().child(div().absolute().rounded_full().border_2().with_animation(
        id,
        wave,
        move |wave, delta| {
            let reach = px(7.) * delta;
            wave.inset(-reach).border_color(color.opacity(0.8 * (1. - delta)))
        },
    ))
}
