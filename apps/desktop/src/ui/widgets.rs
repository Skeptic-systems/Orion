//! The small parts every view is made of.

use crate::host::async_runtime;
use crate::ui::assets::{Glyph, Icon, Weight, icon};
use crate::ui::dress;
use crate::ui::paint::paint_fill;
use crate::ui::theme::{Fill, Surfaces, theme, white};
use egpui::scrollbar::{self, Scrollbar};
use gpui::prelude::*;
use gpui::{
    AnyView, App, Bounds, BoxShadow, Context, CursorStyle, DispatchPhase, Div, ElementId,
    FontWeight, HitboxBehavior, Hsla, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Point, ScrollHandle, SharedString, Stateful, Styled, TimedTransformation,
    Transformation, Window, WindowId, canvas, div, point, px,
};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

/// Text size in pixels and weight, as in CSS.
pub trait Face: Styled + Sized {
    fn face(self, size: f32, weight: u16) -> Self {
        self.text_size(px(size))
            .font_weight(FontWeight(weight as f32))
    }
}

impl<T: Styled> Face for T {}

/// Digits of one width, so that a running time does not jitter.
pub fn tabular<T: Styled>(element: T) -> T {
    let digits = vec![("tnum".to_string(), 1)];
    element.font_features(gpui::FontFeatures(std::sync::Arc::new(digits)))
}

/// Runs `work` in the background and hands its result to the view, unless it is gone by then.
pub fn fetch<V: 'static, T: Send + 'static>(
    cx: &mut Context<V>,
    work: impl Future<Output = T> + Send + 'static,
    then: impl FnOnce(&mut V, T, &mut Context<V>) + 'static,
) {
    let work = async_runtime::spawn(work);
    cx.spawn(async move |view, cx| {
        if let Ok(result) = work.await {
            let _ = view.update(cx, |view, cx| {
                then(view, result, cx);
                cx.notify();
            });
        }
    })
    .detach();
}

/// Calls `then` on the view after `wait`, unless it is gone by then.
pub fn later<V: 'static>(
    cx: &mut Context<V>,
    wait: Duration,
    then: impl FnOnce(&mut V, &mut Context<V>) + 'static,
) -> gpui::Task<()> {
    cx.spawn(async move |view, cx| {
        cx.background_executor().timer(wait).await;
        let _ = view.update(cx, |view, cx| {
            then(view, cx);
            cx.notify();
        });
    })
}

/// A button without a look of its own: its content is centred, Tab reaches it.
pub fn button(id: impl Into<ElementId>, ring: Hsla) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .flex_none()
        .cursor_pointer()
        .tab_index(0)
        .focus_visible(|style| style.shadow(vec![outline(ring)]))
}

fn outline(color: Hsla) -> BoxShadow {
    BoxShadow::new(px(0.), px(0.), color).spread_radius(px(2.))
}

pub fn tip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView {
    struct Tip(SharedString);
    impl Render for Tip {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .max_w(px(320.))
                .px(px(8.))
                .py(px(4.))
                .rounded(px(4.))
                .bg(gpui::rgb(0x2b2b2b))
                .border_1()
                .border_color(white(0.16))
                .text_color(white(0.95))
                .font_family(super::assets::FONT)
                .face(12., 400)
                .child(self.0.clone())
        }
    }
    let text = text.into();
    move |_, cx| cx.new(|_| Tip(text.clone())).into()
}

pub fn spinner(size: f32, weight: Weight) -> Glyph {
    icon(Icon::SpinnerGap, size, weight).with_timed_transformation(TimedTransformation::rotation(
        Duration::from_secs(1),
        Transformation::default(),
    ))
}

/// A box scrolling its content up and down, with the thin scrollbar beside it.
/// `inner` gives the scrolling box its padding and content.
pub fn scroll_area(
    id: impl Into<SharedString>,
    scroll: &ScrollHandle,
    window: &mut Window,
    cx: &mut App,
    inner: impl FnOnce(Stateful<Div>) -> Stateful<Div>,
) -> Div {
    let id: SharedString = id.into();
    // Only the main window's own areas wear the skin.
    let skin = matches!(id.as_ref(), "main" | "now-panel" | "lyrics")
        .then(|| theme().skin)
        .flatten();
    let tone = dress::scrollbar(skin);
    let shown = Scrollbar::shown(scroll, true);
    let bar = ElementId::from(SharedString::from(format!("{id}-bar")));
    let watch = scrollbar::watch_overflow(bar.clone(), scroll, true, shown, window, cx);
    div()
        .relative()
        .min_h_0()
        .child(
            inner(div().id(ElementId::from(id)))
                .size_full()
                .overflow_y_scroll()
                .track_scroll(scroll),
        )
        .when(shown, |area| {
            area.child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right(px(2.))
                    .w(px(scrollbar::WIDTH))
                    .child(
                        Scrollbar::new(bar, scroll, true)
                            .colors(white(0.), tone, tone.opacity(1.29))
                            .min_thumb(28.),
                    ),
            )
        })
        .child(watch)
}

// Dragging --------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Start,
    Move,
    End,
}

/// Where the pointer is while it holds a [`drag_area`].
#[derive(Clone, Copy, Debug)]
pub struct Grab {
    pub phase: Phase,
    pub pointer: Point<Pixels>,
    pub bounds: Bounds<Pixels>,
    pub clicks: usize,
}

impl Grab {
    /// How far along the area the pointer is, from 0 to 1, `margin` in from its ends.
    pub fn along(&self, margin: f32) -> f32 {
        let from = f32::from(self.pointer.x - self.bounds.left()) - margin;
        (from / (f32::from(self.bounds.size.width) - 2. * margin).max(1.)).clamp(0., 1.)
    }

    pub fn up(&self, margin: f32) -> f32 {
        let from = f32::from(self.bounds.bottom() - self.pointer.y) - margin;
        (from / (f32::from(self.bounds.size.height) - 2. * margin).max(1.)).clamp(0., 1.)
    }
}

thread_local! {
    static HELD: RefCell<Option<(WindowId, SharedString)>> = const { RefCell::new(None) };
}

fn is_held(window: &Window, id: &SharedString) -> bool {
    HELD.with_borrow(|held| {
        held.as_ref()
            .is_some_and(|held| held.0 == window.window_handle().window_id() && held.1 == *id)
    })
}

pub fn holds(window: &Window, id: impl Into<SharedString>) -> bool {
    is_held(window, &id.into())
}

/// Fills its `relative` parent and reports the pointer from the press until it
/// is let go, wherever it moves in between.
pub fn drag_area(
    id: impl Into<SharedString>,
    cursor: CursorStyle,
    on: impl Fn(Grab, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let id = id.into();
    let on = Rc::new(on);
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |bounds, hitbox, window, _| {
            if is_held(window, &id) {
                window.set_window_cursor_style(cursor);
            } else {
                window.set_cursor_style(cursor, &hitbox);
            }
            window.on_mouse_event({
                let (id, on) = (id.clone(), on.clone());
                move |event: &MouseDownEvent, phase, window, cx| {
                    if phase == DispatchPhase::Bubble
                        && event.button == MouseButton::Left
                        && hitbox.is_hovered(window)
                    {
                        let held = (window.window_handle().window_id(), id.clone());
                        HELD.set(Some(held));
                        let (pointer, clicks) = (event.position, event.click_count);
                        on(
                            Grab {
                                phase: Phase::Start,
                                pointer,
                                bounds,
                                clicks,
                            },
                            window,
                            cx,
                        );
                        cx.stop_propagation();
                        window.refresh();
                    }
                }
            });
            window.on_mouse_event({
                let (id, on) = (id.clone(), on.clone());
                move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture && is_held(window, &id) {
                        // The button may have been let go where no window saw it.
                        let held = event.pressed_button == Some(MouseButton::Left);
                        let phase = if held { Phase::Move } else { Phase::End };
                        if !held {
                            HELD.set(None);
                        }
                        on(
                            Grab {
                                phase,
                                pointer: event.position,
                                bounds,
                                clicks: 0,
                            },
                            window,
                            cx,
                        );
                        window.refresh();
                    }
                }
            });
            window.on_mouse_event({
                let (id, on) = (id.clone(), on.clone());
                move |event: &MouseUpEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture
                        && event.button == MouseButton::Left
                        && is_held(window, &id)
                    {
                        HELD.set(None);
                        let grab = Grab {
                            phase: Phase::End,
                            pointer: event.position,
                            bounds,
                            clicks: 0,
                        };
                        on(grab, window, cx);
                        window.refresh();
                    }
                }
            });
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// +1 for the arrows that raise a value, -1 for those that lower it.
pub fn arrow(event: &KeyDownEvent) -> Option<f32> {
    match event.keystroke.key.as_str() {
        "right" | "up" => Some(1.),
        "left" | "down" => Some(-1.),
        _ => None,
    }
}

// Sliders ------------------------------------------------------------------------------

type OnSlide = Rc<dyn Fn(f32, bool, &mut Window, &mut App)>;

/// A slider lying flat, or with `upright` standing.
#[derive(IntoElement)]
pub struct Slider {
    id: SharedString,
    value: f32,
    range: (f32, f32),
    step: f32,
    track: Fill,
    fill: Fill,
    thumb: Hsla,
    border: Option<Hsla>,
    rim: Option<Hsla>,
    thickness: f32,
    thumb_size: f32,
    quiet: Option<SharedString>,
    disabled: bool,
    solid: bool,
    upright: bool,
    on_change: OnSlide,
}

impl Slider {
    /// `on_change` gets the new value, and whether the pointer let go of it.
    pub fn new(
        id: impl Into<SharedString>,
        value: f32,
        range: (f32, f32),
        colors: (Hsla, Hsla, Hsla),
        on_change: impl Fn(f32, bool, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            value,
            range,
            step: 1.,
            track: colors.0.into(),
            fill: colors.1.into(),
            thumb: colors.2,
            border: None,
            rim: None,
            thickness: 8.,
            thumb_size: 16.,
            quiet: None,
            disabled: false,
            solid: false,
            upright: false,
            on_change: Rc::new(on_change),
        }
    }

    pub fn sizes(mut self, thickness: f32, thumb: f32) -> Self {
        (self.thickness, self.thumb_size) = (thickness, thumb);
        self
    }

    pub fn step(mut self, step: f32) -> Self {
        self.step = step;
        self
    }

    pub fn thumb_border(mut self, color: Hsla) -> Self {
        self.border = Some(color);
        self
    }

    /// A line around the track.
    pub fn rim(mut self, color: Hsla) -> Self {
        self.rim = Some(color);
        self
    }

    /// Shows the thumb only while the pointer is over `group`.
    pub fn quiet(mut self, group: impl Into<SharedString>) -> Self {
        self.quiet = Some(group.into());
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Its colours already say that it is disabled.
    pub fn solid(mut self) -> Self {
        self.solid = true;
        self
    }

    pub fn upright(mut self) -> Self {
        self.upright = true;
        self
    }
}

impl RenderOnce for Slider {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        let (min, max) = self.range;
        let (step, thumb, upright) = (self.step, self.thumb_size, self.upright);
        let share = ((self.value - min) / (max - min).max(f32::EPSILON)).clamp(0., 1.);
        let snap = move |value: f32| (((value - min) / step).round() * step + min).clamp(min, max);
        let held = holds(window, self.id.clone());
        let ring = self.thumb;
        let on_change = self.on_change;
        let on_key = on_change.clone();
        let value = self.value;
        let (track, fill, thickness, rim) = (self.track, self.fill, self.thickness, self.rim);
        // The thumb stays inside the track's ends, as a browser's does.
        let place = canvas(
            |_, _, _| (),
            move |bounds, _, window, cx| {
                let length = if upright {
                    bounds.size.height
                } else {
                    bounds.size.width
                };
                let at = px(thumb / 2.) + (length - px(thumb)) * share;
                let line = |from: Pixels, to: Pixels| {
                    let middle = bounds.center();
                    if upright {
                        Bounds::from_corners(
                            point(middle.x - px(thickness / 2.), bounds.bottom() - to),
                            point(middle.x + px(thickness / 2.), bounds.bottom() - from),
                        )
                    } else {
                        Bounds::from_corners(
                            point(bounds.left() + from, middle.y - px(thickness / 2.)),
                            point(bounds.left() + to, middle.y + px(thickness / 2.)),
                        )
                    }
                };
                paint_fill(&track, line(px(0.), length), thickness / 2., window, cx);
                if share > 0. {
                    paint_fill(&fill, line(px(0.), at), thickness / 2., window, cx);
                }
                if let Some(rim) = rim {
                    window.paint_quad(
                        gpui::outline(line(px(0.), length), rim, gpui::BorderStyle::Solid)
                            .corner_radii(px(thickness / 2.)),
                    );
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        // A lane as long as the thumb's way holds the thumb at its share of it.
        let knob = div()
            .absolute()
            .size(px(thumb))
            .rounded_full()
            .bg(self.thumb)
            .when_some(self.border, |knob, color| {
                knob.border_2().border_color(color)
            })
            .map(|knob| match &self.quiet {
                Some(group) if !held => knob
                    .opacity(0.)
                    .group_hover(group.clone(), |style| style.opacity(1.)),
                _ => knob,
            });
        let lane = if upright {
            div()
                .absolute()
                .top_0()
                .bottom(px(thumb))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(knob.top(gpui::relative(1. - share)))
        } else {
            div()
                .absolute()
                .left_0()
                .right(px(thumb))
                .top_0()
                .bottom_0()
                .flex()
                .items_center()
                .child(knob.left(gpui::relative(share)))
        };
        div()
            .id(ElementId::from(self.id.clone()))
            .relative()
            .flex_none()
            .rounded_full()
            .map(|slider| match upright {
                true => slider.w(px(thumb.max(20.))).h_full(),
                false => slider.h(px(thumb.max(thickness))).w_full(),
            })
            .child(place)
            .child(lane)
            .map(|slider| {
                if self.disabled {
                    return match self.solid {
                        true => slider,
                        false => slider.opacity(0.4).cursor_not_allowed(),
                    };
                }
                slider
                    .tab_index(0)
                    .focus_visible(|style| style.shadow(vec![outline(ring.opacity(0.5))]))
                    .on_key_down(move |event, window, cx| {
                        if let Some(sign) = arrow(event) {
                            on_key(snap(value + sign * step), true, window, cx);
                            cx.stop_propagation();
                        }
                    })
                    .child(drag_area(
                        self.id,
                        CursorStyle::PointingHand,
                        move |grab, window, cx| {
                            let share = if upright {
                                grab.up(thumb / 2.)
                            } else {
                                grab.along(thumb / 2.)
                            };
                            let next = snap(min + (max - min) * share);
                            on_change(next, grab.phase == Phase::End, window, cx);
                        },
                    ))
            })
    }
}

/// Whether a browser would draw its own controls light under this theme.
fn light() -> bool {
    super::theme::theme().desktop.bg.l > 0.5
}

/// Track, fill and rim of a slider as the browser drew it, grey while disabled.
pub fn native_slider(accent: Hsla, disabled: bool) -> (Hsla, Hsla, Hsla) {
    let grey =
        |light_one: u32, dark_one: u32| gpui::rgb(if light() { light_one } else { dark_one });
    match disabled {
        true => (
            grey(0xf7f7f7, 0x363636).into(),
            grey(0xcbcbcb, 0x757575).into(),
            grey(0xd1d1d1, 0x616161).into(),
        ),
        false => (
            grey(0xefefef, 0x3b3b3b).into(),
            accent,
            grey(0xb2b2b2, 0x858585).into(),
        ),
    }
}

/// A checkbox as the browser drew it.
pub fn checkbox(checked: bool) -> Div {
    let (fill, rim, set, mark) = match light() {
        true => (0xffffff, 0x767676, 0x0075ff, 0xffffff),
        false => (0x3b3b3b, 0x858585, 0x99c8ff, 0x3b3b3b),
    };
    div()
        .flex()
        .flex_none()
        .size(px(13.))
        .items_center()
        .justify_center()
        .rounded(px(2.5))
        .map(|field| match checked {
            true => field
                .bg(gpui::rgb(set))
                .text_color(gpui::rgb(mark))
                .child(icon(Icon::Check, 11., Weight::Bold)),
            false => field
                .bg(gpui::rgb(fill))
                .border_1()
                .border_color(gpui::rgb(rim)),
        })
}

// Edges to drag -----------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    /// Between columns: the handle moves sideways.
    Column,
    /// Between rows.
    Row,
}

pub struct Resize {
    pub value: f32,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    /// -1 when moving left or up makes it larger.
    pub direction: f32,
    pub edge: Edge,
}

/// A seam that lights up under the pointer; its parent gives it its place and
/// size. `on_change` gets the new length and whether to keep it.
pub fn resize_handle(
    id: &'static str,
    resize: Resize,
    accent: Hsla,
    window: &Window,
    on_change: impl Fn(f32, bool, &mut App) + 'static,
) -> Stateful<Div> {
    thread_local! {
        /// The pointer and the length when the edge was taken hold of.
        static ORIGIN: std::cell::Cell<(f32, f32)> = const { std::cell::Cell::new((0., 0.)) };
    }
    let Resize {
        value,
        min,
        max,
        default,
        direction,
        edge,
    } = resize;
    let on_change = Rc::new(on_change);
    let on_key = on_change.clone();
    let clamp = move |length: f32| length.clamp(min, max).round();
    let lit = holds(window, id);
    let glow = BoxShadow::new(px(0.), px(0.), accent.opacity(0.55)).blur_radius(px(14.));
    let line = div()
        .absolute()
        .rounded_full()
        .bg(accent)
        .shadow(vec![glow])
        .map(|line| match edge {
            Edge::Column => line.top_0().bottom_0().left(px(6.)).w(px(2.)),
            Edge::Row => line.left_0().right_0().top(px(5.)).h(px(2.)),
        })
        .opacity(if lit { 0.9 } else { 0. })
        .group_hover(id, |line| line.opacity(0.9));
    let cursor = match edge {
        Edge::Column => CursorStyle::ResizeColumn,
        Edge::Row => CursorStyle::ResizeRow,
    };
    div()
        .id(id)
        .group(id)
        .absolute()
        .tab_index(0)
        .on_key_down(move |event, _, cx| {
            let sign = match (edge, event.keystroke.key.as_str()) {
                (Edge::Column, "right") | (Edge::Row, "down") => 1.,
                (Edge::Column, "left") | (Edge::Row, "up") => -1.,
                _ => return,
            };
            on_key(clamp(value + sign * direction * 16.), true, cx);
            cx.stop_propagation();
        })
        .child(line)
        .child(drag_area(id, cursor, move |grab, _, cx| {
            let pointer = f32::from(match edge {
                Edge::Column => grab.pointer.x,
                Edge::Row => grab.pointer.y,
            });
            match grab.phase {
                Phase::Start if grab.clicks == 2 => {
                    ORIGIN.set((pointer, default));
                    on_change(clamp(default), true, cx);
                }
                Phase::Start => ORIGIN.set((pointer, value)),
                phase => {
                    let (from, length) = ORIGIN.get();
                    on_change(
                        clamp(length + (pointer - from) * direction),
                        phase == Phase::End,
                        cx,
                    );
                }
            }
        }))
}

// Shared bits -------------------------------------------------------------------------------

/// The red-edged box errors are shown in.
pub fn error_box(text: impl Into<SharedString>, on: &Surfaces) -> Div {
    div()
        .my(px(12.))
        .px(px(12.))
        .py(px(10.))
        .border_l_2()
        .border_color(gpui::rgb(0xde685d))
        .bg(gpui::rgba(0xde685d14))
        .text_color(on.text)
        .text_size(px(13.))
        .child(text.into())
}

pub fn empty(text: impl Into<SharedString>, on: &Surfaces) -> Div {
    div()
        .w_full()
        .py(px(36.))
        .text_center()
        .text_color(on.muted)
        .text_size(px(14.))
        .child(text.into())
}

/// A picture, or `otherwise` while there is none, in a rounded box.
pub fn art(
    url: Option<&str>,
    edge: f32,
    radius: f32,
    background: Hsla,
    otherwise: impl IntoElement,
) -> Div {
    div()
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(edge))
        .rounded(px(radius))
        .overflow_hidden()
        .bg(background)
        .map(|frame| match url {
            Some(url) => frame.child(super::images::picture(url, radius)),
            None => frame.child(otherwise),
        })
}

/// How many columns of at least `least` fit, as `repeat(auto-fill, minmax())`.
pub fn columns(width: f32, least: f32, gap: f32) -> u16 {
    (((width + gap) / (least + gap)).floor() as u16).max(1)
}
