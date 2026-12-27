//! What an advanced theme changes about the parts of the main window: their
//! corners, rims, fonts and glows. Surfaces without a skin get the plain look.

use crate::ui::backdrop::rim;
use crate::ui::images;
use crate::ui::theme::{Skin, Surfaces, color, mix_premultiplied, shadow, white};
use crate::ui::widgets::Face;
use egpui::text::TrackedText;
use gpui::prelude::*;
use gpui::{
    AnyElement, Background, BoxShadow, Div, Hsla, Rgba, SharedString, Stateful, Styled, div,
    linear_color_stop, linear_gradient, px, relative,
};

pub const SERIF: &str = "Palatino Linotype";
pub const MONO: &str = "Cascadia Mono";
pub const GLASS: &str = "Segoe UI Variable Display";

pub fn ink() -> Hsla {
    color("#1c1915")
}

fn paper() -> Hsla {
    color("#f2ece1")
}

fn pink(alpha: f32) -> Hsla {
    color("#ff3fc8").opacity(alpha)
}

fn cyan(alpha: f32) -> Hsla {
    color("#22e4ff").opacity(alpha)
}

fn ring(color: Hsla) -> BoxShadow {
    BoxShadow::new(px(0.), px(0.), color).spread_radius(px(1.))
}

/// A hard shadow, like a second print.
fn block(offset: f32, color: Hsla) -> Vec<BoxShadow> {
    vec![shadow(offset, offset, 0., color)]
}

fn blend(angle: f32, from: Hsla, to: Hsla) -> Background {
    linear_gradient(
        angle,
        linear_color_stop(from, 0.),
        linear_color_stop(to, 1.),
    )
}

pub trait Dress: Sized {
    fn dress(self, on: &Surfaces, change: impl FnOnce(Self, Skin) -> Self) -> Self {
        match on.skin {
            Some(skin) => change(self, skin),
            None => self,
        }
    }
}

impl<T> Dress for T {}

// Text ----------------------------------------------------------------------------------

/// Text with a soft light behind it, `text-shadow: 0 0 blur tone`.
pub fn lit(text: impl Into<SharedString>, em: f32, blur: f32, tone: Hsla) -> Div {
    let text: SharedString = text.into();
    // A Gaussian by hand: a faint copy at every step, weighted by its distance.
    let step = (blur / 5.).max(1.5);
    let sigma = blur / 2.;
    let share = step * step / (std::f32::consts::TAU * sigma * sigma);
    let copies = (-5..=5)
        .flat_map(|x| (-5..=5).map(move |y| (x, y)))
        .filter_map(move |(x, y)| {
            let (x, y) = (x as f32 * step, y as f32 * step);
            let away = x * x + y * y;
            (away <= (2.1 * sigma).powi(2))
                .then(|| (x, y, share * (-away / (2. * sigma * sigma)).exp()))
        });
    div()
        .relative()
        .min_w_0()
        .children(copies.map(|(x, y, share)| {
            div()
                .absolute()
                .left(px(x))
                .right(px(-x))
                .top(px(y))
                .text_color(tone.opacity(share))
                .child(TrackedText::new(text.clone(), em).truncate())
        }))
        .child(
            div()
                .relative()
                .child(TrackedText::new(text.clone(), em).truncate()),
        )
}

/// Text painted with a gradient running over `width`, in strips.
fn painted(
    text: &str,
    em: f32,
    width: f32,
    reach: f32,
    stops: &[(&str, f32)],
    glow: Option<(f32, Hsla)>,
) -> Div {
    const STRIP: f32 = 6.;
    let text = SharedString::from(text.to_string());
    let stops: Vec<(Rgba, f32)> = stops
        .iter()
        .map(|&(tone, at)| (color(tone).into(), at))
        .collect();
    let at = |share: f32| -> Hsla {
        let after = stops
            .iter()
            .position(|stop| stop.1 >= share)
            .unwrap_or(stops.len() - 1);
        let (before, after) = (stops[after.saturating_sub(1)], stops[after]);
        let span = (after.1 - before.1).max(f32::EPSILON);
        mix_premultiplied(before.0, after.0, ((share - before.1) / span).clamp(0., 1.)).into()
    };
    let strips = (0..(width.min(reach) / STRIP).ceil() as usize).map(|index| {
        let left = index as f32 * STRIP;
        div()
            .absolute()
            .top_0()
            .bottom_0()
            .left(px(left))
            .w(px(STRIP))
            .overflow_hidden()
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left(px(-left))
                    .text_color(at((left + STRIP / 2.) / width))
                    .child(TrackedText::new(text.clone(), em)),
            )
    });
    let base = match glow {
        Some((blur, tone)) => lit(text.clone(), em, blur, tone),
        None => div().child(TrackedText::new(text.clone(), em)),
    };
    // The text underneath gives the strips their size.
    div()
        .relative()
        .child(base.text_color(gpui::transparent_black()))
        .children(strips)
}

pub fn heading(text: impl Into<SharedString>, on: &Surfaces) -> Div {
    let text: SharedString = text.into();
    let line = div().min_w_0();
    let plain = |em| TrackedText::new(text.clone(), em).truncate();
    match on.skin {
        Some(Skin::LiquidGlass) => line.face(22., 700).child(plain(-0.02)),
        Some(Skin::Editorial) => line
            .face(28., 600)
            .font_family(SERIF)
            .italic()
            .child(plain(-0.01)),
        Some(Skin::Neon) => line.face(15., 800).text_color(cyan(1.)).child(lit(
            text.to_uppercase(),
            0.2,
            12.,
            cyan(0.7),
        )),
        _ => line.face(22., 800).child(plain(-0.01)),
    }
}

/// The row a heading stands in.
pub fn headed(on: &Surfaces) -> Div {
    div().mb(px(16.)).dress(on, |row, skin| match skin {
        Skin::Editorial => row.pb(px(8.)).border_b_1().border_color(ink()),
        _ => row,
    })
}

/// The small capitals over the panel's parts.
pub fn caption(text: &str, size: f32, on: &Surfaces) -> Div {
    let text = text.to_uppercase();
    let line = div().text_color(on.muted);
    match on.skin {
        Some(Skin::Editorial) => line
            .face(10., 800)
            .font_family(MONO)
            .text_color(ink())
            .child(TrackedText::new(text, 0.22)),
        Some(Skin::Neon) => line
            .face(size, 800)
            .font_family(MONO)
            .text_color(cyan(1.))
            .child(TrackedText::new(text, 0.2)),
        _ => line.face(size, 800).child(TrackedText::new(text, 0.06)),
    }
}

// The sidebar ------------------------------------------------------------------------------

pub fn brand_mark(on: &Surfaces) -> Div {
    let (radius, grey, shadows) = match on.skin {
        Some(Skin::LiquidGlass) => (
            12.,
            false,
            vec![shadow(0., 6., 18., gpui::black().opacity(0.25))],
        ),
        // The browser greys the shadow along with the picture.
        Some(Skin::Editorial) => (0., true, block(3., color("#595959"))),
        Some(Skin::Neon) => (8., false, vec![shadow(0., 0., 18., pink(0.55))]),
        _ => (8., false, Vec::new()),
    };
    div()
        .relative()
        .flex_none()
        .size(px(44.))
        .rounded(px(radius))
        .shadow(shadows)
        .child(images::logo(radius, grey))
}

pub fn brand_name(on: &Surfaces) -> Div {
    let name = div().face(18., 800).line_height(px(18.));
    match on.skin {
        Some(Skin::Editorial) => div()
            .child(
                div()
                    .face(30., 700)
                    .line_height(px(30.))
                    .font_family(SERIF)
                    .italic()
                    .child(TrackedText::new("Orion", -0.02)),
            )
            .child(
                div()
                    .mt(px(6.))
                    .face(9., 600)
                    .line_height(relative(1.5))
                    .font_family(MONO)
                    .text_color(on.accent)
                    .child(TrackedText::new("THE LISTENING ISSUE", 0.18)),
            ),
        Some(Skin::Neon) => name.face(20., 900).child(painted(
            "ORION",
            0.08,
            78.,
            80.,
            &[("#22e4ff", 0.), ("#ff3fc8", 1.)],
            None,
        )),
        _ => name.child("Orion"),
    }
}

/// One entry of the navigation, `label` given unless there is no room for it.
pub fn nav_item(
    item: Stateful<Div>,
    mark: impl Styled + IntoElement,
    label: Option<&'static str>,
    active: bool,
    on: &Surfaces,
) -> Stateful<Div> {
    let on = *on;
    let item = item
        .text_color(if active { on.text } else { on.muted })
        .face(14., 700);
    let plain = |item: Stateful<Div>, radius: f32, strong: Hsla| {
        item.rounded(px(radius))
            .when(active, |item| item.bg(strong))
            .hover(move |item| item.bg(on.strong).text_color(on.text))
    };
    let lens = white(0.12);
    let (item, tone) = match on.skin {
        None => (plain(item, 6., on.strong), on.accent),
        Some(Skin::Ambient) => (
            item.rounded(px(8.))
                .when(active, |item| item.bg(white(0.09)))
                .hover(move |item| {
                    item.bg(if active { white(0.09) } else { on.strong })
                        .text_color(on.text)
                }),
            on.accent,
        ),
        Some(Skin::LiquidGlass) => (
            item.rounded_full().map(|item| match active {
                true => item.bg(blend(180., white(0.36), white(0.14))).shadow(vec![
                    BoxShadow::new(px(0.), px(1.), white(0.75)).inset(),
                    BoxShadow::new(px(0.), px(-1.), white(0.22)).inset(),
                ]),
                false => item.hover(move |item| item.bg(lens).text_color(on.text)),
            }),
            white(1.),
        ),
        Some(Skin::Editorial) => (
            item.min_h(px(48.))
                .border_b_1()
                .border_color(ink().opacity(0.18))
                .text_color(ink())
                .font_family(SERIF)
                .face(18., 500)
                .map(|item| match active {
                    true => item
                        .italic()
                        .shadow(vec![BoxShadow::new(px(4.), px(0.), on.accent).inset()]),
                    false => item.hover(move |item| item.bg(on.surface)),
                }),
            on.accent,
        ),
        Some(Skin::Neon) => (
            item.rounded(px(4.))
                .font_family(MONO)
                .text_size(px(12.))
                .map(|item| match active {
                    true => item
                        .text_color(white(1.))
                        .bg(blend(90., pink(0.3), pink(0.)))
                        .shadow(vec![BoxShadow::new(px(3.), px(0.), pink(1.)).inset()]),
                    false => item.hover(|item| item.bg(cyan(0.08)).text_color(white(1.))),
                }),
            cyan(1.),
        ),
    };
    let mark = match on.skin {
        Some(Skin::Editorial) => {
            mark.size(px(18.))
                .text_color(if active { on.accent } else { on.dim })
        }
        _ if active => mark.text_color(tone),
        _ => mark,
    };
    // A light behind the mark.
    let mark: AnyElement = match on.skin {
        Some(Skin::Neon) if active => div()
            .flex_none()
            .relative()
            .child(
                div()
                    .absolute()
                    .left(px(8.))
                    .top(px(8.))
                    .size(px(4.))
                    .rounded_full()
                    .shadow(vec![shadow(0., 0., 12., cyan(0.75)).spread_radius(px(4.))]),
            )
            .child(mark)
            .into_any_element(),
        _ => mark.into_any_element(),
    };
    item.child(mark).children(label.map(|label| match on.skin {
        Some(Skin::Neon) => {
            let label = label.to_uppercase();
            match active {
                true => lit(label, 0.16, 10., pink(0.9)),
                false => div().child(TrackedText::new(label, 0.16)),
            }
        }
        None => div().relative().top(px(1.)).child(label),
        _ => div().child(label),
    }))
}

// The home page --------------------------------------------------------------------------------

pub fn hero(
    source: &str,
    greeting: &'static str,
    about: String,
    (window, width): (f32, f32),
    on: &Surfaces,
) -> Div {
    let source = source.to_uppercase();
    let kicker = div().mb(px(6.)).face(11., 700).text_color(on.muted);
    let kicker = match on.skin {
        Some(Skin::Editorial) => kicker
            .pt(px(10.))
            .child(rule(true))
            .relative()
            .text_color(on.accent)
            .font_family(MONO)
            .pt(px(14.))
            .child(TrackedText::new(source, 0.22)),
        Some(Skin::Neon) => {
            let blink = chrono::Utc::now().timestamp_subsec_millis() < 550;
            kicker
                .flex()
                .font_family(MONO)
                .text_color(cyan(1.))
                .child(
                    div()
                        .text_color(pink(1.))
                        .child(TrackedText::new("> ", 0.2)),
                )
                .child(TrackedText::new(source, 0.2))
                .when(blink, |line| line.child("_"))
        }
        _ => kicker
            .dress(on, |line, skin| match skin {
                Skin::Ambient => line.text_color(on.accent),
                _ => line,
            })
            .child(TrackedText::new(source, 0.08)),
    };
    let sized = |share: f32, least: f32, most: f32| (window * share).clamp(least, most);
    let title = div().max_w(px(900.)).line_height(relative(1.15));
    let words = |em| TrackedText::new(greeting, em).truncate();
    let title = match on.skin {
        Some(Skin::LiquidGlass) => title.face(sized(0.032, 30., 44.), 700).child(words(-0.03)),
        Some(Skin::Ambient) => title.face(sized(0.03, 28., 40.), 800).child(words(-0.02)),
        Some(Skin::Editorial) => title
            .face(sized(0.046, 40., 64.), 600)
            .line_height(relative(1.05))
            .font_family(SERIF)
            .italic()
            .child(words(-0.025)),
        Some(Skin::Neon) => title
            .pb(px(4.))
            .face(sized(0.034, 30., 46.), 900)
            .child(painted(
                &greeting.to_uppercase(),
                0.04,
                width.min(900.),
                620.,
                &[("#22e4ff", 0.), ("#ff3fc8", 0.55), ("#ff9f43", 1.)],
                Some((20., pink(0.45))),
            )),
        None => title.face(sized(0.026, 24., 34.), 800).child(words(-0.02)),
    };
    let about = div()
        .mt(px(6.))
        .max_w(px(760.))
        .truncate()
        .face(14., 600)
        .text_color(on.muted)
        .dress(on, |line, skin| match skin {
            Skin::Editorial => line.font_family(SERIF).face(17., 400),
            _ => line,
        })
        .child(about);
    div()
        .mb(px(28.))
        .child(kicker)
        .child(title)
        .child(about)
        .dress(on, |hero, skin| match skin {
            Skin::Editorial => hero.pb(px(22.)).border_b_1().border_color(ink()),
            _ => hero,
        })
}

/// `border-top: 4px double`, or the plain line below a page's part.
pub fn rule(top: bool) -> Div {
    div()
        .absolute()
        .left_0()
        .right_0()
        .h(px(4.))
        .map(|rule| if top { rule.top_0() } else { rule.bottom_0() })
        .border_t_1()
        .border_b_1()
        .border_color(ink())
}

// Cards, chips and rows ----------------------------------------------------------------------------

/// The box around a cover and its title.
pub fn card(card: Stateful<Div>, on: &Surfaces) -> Stateful<Div> {
    let on = *on;
    match on.skin {
        None => card.rounded(px(8.)).hover(move |card| card.bg(on.strong)),
        Some(Skin::LiquidGlass) => card
            .rounded(px(22.))
            .hover(|card| card.bg(white(0.14)).shadow(rim())),
        Some(Skin::Ambient) => card
            .p(px(12.))
            .rounded(px(12.))
            .border_1()
            .border_color(white(0.075))
            .bg(white(0.045))
            .hover(|card| card.bg(white(0.09))),
        Some(Skin::Editorial) => card,
        Some(Skin::Neon) => card.rounded(px(10.)).hover(|card| {
            card.bg(pink(0.08)).shadow(vec![
                ring(pink(0.5)).inset(),
                shadow(0., 0., 22., pink(0.14)),
            ])
        }),
    }
}

pub fn cover_radius(on: &Surfaces) -> f32 {
    match on.skin {
        None | Some(Skin::Neon) => 6.,
        Some(Skin::LiquidGlass) => 16.,
        Some(Skin::Ambient) => 8.,
        Some(Skin::Editorial) => 0.,
    }
}

/// The cover in a [`card`] whose hover group is `group`.
pub fn cover(cover: Div, group: SharedString, on: &Surfaces) -> Div {
    let cover = cover.rounded(px(cover_radius(on)));
    match on.skin {
        Some(Skin::LiquidGlass) => {
            cover.shadow(vec![shadow(0., 10., 26., color("rgba(8, 10, 40, 0.3)"))])
        }
        Some(Skin::Editorial) => cover
            .border_1()
            .border_color(ink())
            .group_hover(group, |cover| {
                cover.top(px(-4.)).left(px(-4.)).shadow(block(6., ink()))
            }),
        _ => cover,
    }
}

/// The round play mark on a cover, and the large play button.
pub fn play_mark<T: Styled>(mark: T, square: bool, on: &Surfaces) -> T {
    match on.skin {
        Some(Skin::LiquidGlass) => mark
            .rounded_full()
            .bg(blend(180., white(0.95), color("rgba(235, 240, 255, 0.82)")))
            .text_color(color("#141833"))
            .shadow(vec![shadow(0., 10., 26., color("rgba(8, 10, 40, 0.35)"))]),
        Some(Skin::Editorial) if square => mark
            .bg(on.accent)
            .text_color(on.contrast)
            .shadow(block(3., ink())),
        Some(Skin::Editorial) => mark
            .rounded_full()
            .bg(ink())
            .text_color(paper())
            .shadow(block(3., on.accent)),
        Some(Skin::Neon) => mark
            .rounded_full()
            .bg(blend(135., pink(1.), color("#ff9f43")))
            .text_color(color("#1a0633"))
            .shadow(vec![shadow(0., 0., 22., pink(0.7))]),
        _ if square => mark
            .rounded_full()
            .bg(on.accent)
            .text_color(on.contrast)
            .shadow(vec![shadow(0., 8., 20., gpui::black().opacity(0.45))]),
        _ => mark.rounded_full().bg(on.accent).text_color(gpui::black()),
    }
}

/// The title under a cover.
pub fn title(text: String, on: &Surfaces) -> Div {
    div()
        .mb(px(5.))
        .truncate()
        .face(14., 700)
        .dress(on, |line, skin| match skin {
            Skin::Editorial => line.font_family(SERIF).face(16., 600),
            _ => line,
        })
        .child(text)
}

pub fn chip(chip: Stateful<Div>, text: String, on: &Surfaces) -> Stateful<Div> {
    let on = *on;
    let chip = chip.min_h(px(34.)).px(px(16.)).face(13., 600);
    match on.skin {
        None => chip
            .rounded_full()
            .bg(on.strong)
            .hover(move |chip| chip.bg(on.hover))
            .child(text),
        Some(Skin::LiquidGlass) => chip
            .rounded_full()
            .bg(white(0.13))
            .shadow(rim())
            .hover(|chip| chip.bg(white(0.24)))
            .child(text),
        Some(Skin::Ambient) => chip
            .rounded(px(6.))
            .bg(white(0.08))
            .hover(move |chip| chip.bg(on.hover))
            .child(text),
        Some(Skin::Editorial) => chip
            .border_1()
            .border_color(ink())
            .font_family(SERIF)
            .italic()
            .face(15., 500)
            .hover(|chip| chip.bg(ink()).text_color(paper()))
            .child(text),
        Some(Skin::Neon) => chip
            .border_1()
            .border_color(cyan(0.45))
            .rounded(px(4.))
            .text_color(color("#9df5ff"))
            .font_family(MONO)
            .text_size(px(12.))
            .hover(|chip| chip.bg(cyan(0.12)))
            .child(TrackedText::new(text.to_uppercase(), 0.08)),
    }
}

/// A row of the short list of playlists.
pub fn list_row(row: Stateful<Div>, on: &Surfaces) -> Stateful<Div> {
    let on = *on;
    match on.skin {
        Some(Skin::LiquidGlass) => row
            .rounded(px(6.))
            .hover(|row| row.bg(white(0.14)).shadow(rim())),
        Some(Skin::Ambient) => row.rounded(px(8.)).hover(move |row| row.bg(on.strong)),
        Some(Skin::Editorial) => row.hover(move |row| row.bg(on.strong)),
        _ => row.rounded(px(6.)).hover(move |row| row.bg(on.strong)),
    }
}

/// A small cover in a row, `radius` round without a skin.
pub fn thumb_radius(radius: f32, on: &Surfaces) -> f32 {
    if on.skin == Some(Skin::Editorial) {
        0.
    } else {
        radius
    }
}

/// The line the paper theme draws around pictures, over them.
pub fn framed(frame: Div, on: &Surfaces) -> Div {
    match on.skin {
        Some(Skin::Editorial) => frame.child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .border_1()
                .border_color(ink()),
        ),
        _ => frame,
    }
}

// Fields and filters --------------------------------------------------------------------------------

/// A search field; `rest` paints its line when no skin does.
pub fn field(
    field: Stateful<Div>,
    focused: bool,
    rest: impl FnOnce(Stateful<Div>) -> Stateful<Div>,
    on: &Surfaces,
) -> Stateful<Div> {
    let field = field.face(14., 600).line_height(px(21.));
    match on.skin {
        Some(Skin::LiquidGlass) => rest(field.rounded_full()).bg(white(0.13)).shadow(rim()),
        Some(Skin::Editorial) => field
            .border_b_2()
            .border_color(ink())
            .font_family(SERIF)
            .italic()
            .face(18., 400)
            .line_height(px(27.)),
        Some(Skin::Neon) => field
            .border_1()
            .border_color(pink(0.45))
            .rounded(px(6.))
            .bg(color("rgba(6, 2, 14, 0.7)"))
            .when(focused, |field| {
                field.shadow(vec![shadow(0., 0., 18., pink(0.25))])
            }),
        _ => rest(field.rounded_full().bg(on.strong)),
    }
}

/// The pill of buttons that switch between a few choices.
pub fn tabs(on: &Surfaces) -> Div {
    let tabs = div().flex().flex_none().gap(px(2.)).p(px(3.));
    match on.skin {
        Some(Skin::LiquidGlass) => tabs.rounded_full().bg(white(0.13)).shadow(rim()),
        Some(Skin::Editorial) => tabs.border_1().border_color(ink()),
        Some(Skin::Neon) => tabs.border_1().border_color(cyan(0.4)).rounded(px(6.)),
        _ => tabs.rounded_full().bg(on.strong),
    }
}

pub fn tab(tab: Stateful<Div>, on: &Surfaces) -> Stateful<Div> {
    match on.skin {
        Some(Skin::Editorial) => tab,
        Some(Skin::Neon) => tab.rounded(px(4.)),
        _ => tab.rounded_full(),
    }
}

pub fn filter(chip: Stateful<Div>, chosen: bool, on: &Surfaces) -> Stateful<Div> {
    let on = *on;
    let set = |chip: Stateful<Div>, back: Hsla, text: Hsla| match chosen {
        true => chip.bg(back).text_color(text),
        false => chip,
    };
    match on.skin {
        None => set(chip.rounded_full(), on.text, on.bg).when(!chosen, |chip| {
            chip.bg(on.strong).hover(move |chip| chip.bg(on.surface))
        }),
        Some(Skin::Ambient) => set(chip.rounded_full(), on.accent, gpui::black())
            .when(!chosen, |chip| {
                chip.bg(on.strong).hover(move |chip| chip.bg(on.surface))
            }),
        Some(Skin::LiquidGlass) => set(
            chip.rounded_full().shadow(rim()),
            white(0.92),
            color("#141833"),
        )
        .when(!chosen, |chip| {
            chip.bg(white(0.13)).hover(|chip| chip.bg(white(0.24)))
        }),
        Some(Skin::Editorial) => set(chip.border_1().border_color(ink()), ink(), paper()),
        Some(Skin::Neon) => set(
            chip.border_1().border_color(cyan(0.4)).rounded(px(6.)),
            cyan(1.),
            color("#0c0519"),
        )
        .when(chosen, |chip| {
            chip.shadow(vec![shadow(0., 0., 16., cyan(0.55))])
        }),
    }
}

pub fn back_button(button: Stateful<Div>, on: &Surfaces) -> Stateful<Div> {
    match on.skin {
        Some(Skin::LiquidGlass) => button.bg(white(0.13)).shadow(rim()),
        Some(Skin::Editorial) => button.border_1().border_color(ink()),
        _ => button.bg(on.strong),
    }
}

// What is playing -------------------------------------------------------------------------------------

/// The cover in the player bar.
pub fn playing_cover(cover: Div, on: &Surfaces) -> Div {
    match on.skin {
        Some(Skin::LiquidGlass) => {
            cover.shadow(vec![shadow(0., 6., 16., color("rgba(8, 10, 40, 0.3)"))])
        }
        Some(Skin::Neon) => cover.shadow(vec![ring(pink(0.5)), shadow(0., 0., 16., pink(0.35))]),
        _ => framed(cover, on),
    }
}

pub fn playing_radius(on: &Surfaces) -> f32 {
    match on.skin {
        Some(Skin::LiquidGlass) => 14.,
        Some(Skin::Editorial) => 0.,
        _ => 6.,
    }
}

pub fn playing_copy(name: String, artist: String, on: &Surfaces) -> [Div; 2] {
    let title = div().truncate().face(14., 700);
    let line = div()
        .mt(px(3.))
        .truncate()
        .face(12., 600)
        .text_color(on.muted);
    match on.skin {
        Some(Skin::Editorial) => [
            title.font_family(SERIF).text_size(px(17.)).child(name),
            line.font_family(SERIF)
                .italic()
                .text_size(px(13.))
                .text_color(on.accent)
                .child(artist),
        ],
        Some(Skin::Neon) => [
            title.child(lit(name, 0., 10., white(0.35))),
            line.text_color(color("#ff7ad9")).child(artist),
        ],
        // The font sits a pixel higher here than in the old app.
        _ => [
            title.relative().top(px(1.)).child(name),
            line.relative().top(px(1.)).child(artist),
        ],
    }
}

pub fn panel_radius(on: &Surfaces) -> f32 {
    match on.skin {
        Some(Skin::LiquidGlass) => 22.,
        Some(Skin::Ambient) => 12.,
        Some(Skin::Editorial) => 0.,
        _ => 10.,
    }
}

/// The large cover or video in the panel.
pub fn panel_cover(cover: Div, on: &Surfaces) -> Div {
    match on.skin {
        Some(Skin::LiquidGlass) => {
            cover.shadow(vec![shadow(0., 18., 40., color("rgba(8, 10, 40, 0.35)"))])
        }
        Some(Skin::Ambient) => cover.shadow(vec![shadow(0., 20., 44., gpui::black().opacity(0.5))]),
        Some(Skin::Editorial) => cover.shadow(block(8., ink())),
        Some(Skin::Neon) => cover.shadow(vec![ring(pink(0.5)), shadow(0., 0., 30., pink(0.35))]),
        None => cover,
    }
}

pub fn panel_facts(facts: Div, on: &Surfaces) -> Div {
    match on.skin {
        Some(Skin::Ambient) => facts
            .px(px(16.))
            .py(px(14.))
            .border_1()
            .border_color(white(0.075))
            .rounded(px(12.))
            .bg(white(0.045)),
        _ => facts,
    }
}

pub fn panel_title(text: String, on: &Surfaces) -> Div {
    let line = div().face(18., 800).line_height(relative(1.25));
    match on.skin {
        Some(Skin::Ambient) => line.text_size(px(22.)),
        Some(Skin::Editorial) => line.face(26., 600).font_family(SERIF).italic(),
        _ => line,
    }
    .child(text)
}

pub fn lyrics_box(area: Div, on: &Surfaces) -> Div {
    let area = area.rounded(px(panel_radius(on)));
    match on.skin {
        Some(Skin::LiquidGlass) => area.bg(white(0.08)).shadow(rim()),
        Some(Skin::Ambient) => area.border_1().border_color(white(0.075)).bg(white(0.045)),
        Some(Skin::Editorial) => area.border_t_1().border_color(ink()),
        Some(Skin::Neon) => area
            .bg(color("rgba(6, 2, 14, 0.55)"))
            .shadow(vec![ring(cyan(0.2)).inset()]),
        None => area.bg(on.surface),
    }
}

/// A line of lyrics that light up as they are sung.
pub fn lyric(line: Div, text: SharedString, active: bool, on: &Surfaces) -> Div {
    match on.skin {
        Some(Skin::Editorial) => line
            .font_family(SERIF)
            .face(18., 500)
            .line_height(relative(1.4))
            .when(active, |line| line.italic())
            .child(text),
        Some(Skin::LiquidGlass | Skin::Ambient | Skin::Neon) if active => {
            line.text_color(white(1.)).child(text)
        }
        _ => line.child(text),
    }
}

/// The colours of the scrollbars, resting, hovered and held.
pub fn scrollbar(skin: Option<Skin>) -> Hsla {
    match skin {
        Some(Skin::Editorial) => ink().opacity(0.4),
        Some(Skin::Neon) => pink(0.5),
        _ => white(0.35),
    }
}
