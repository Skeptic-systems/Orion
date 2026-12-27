//! The scenery behind the advanced themes, their thumbnails in the settings,
//! and the user's own picture in place of the scenery.

use crate::backend::theme_background;
use crate::host::{AppHandle, async_runtime};
use crate::settings::SETTINGS;
use crate::ui::backdrop::glows;
use crate::ui::images;
use crate::ui::paint::{self, blend, to_render_image};
use crate::ui::theme::{Fill, Skin, color, css, mix_premultiplied, shadow, white};
use gpui::prelude::*;
use gpui::{AnyElement, BoxShadow, Div, Hsla, RenderImage, Rgba, canvas, div, px, relative};
use image::RgbaImage;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

pub struct Picture {
    pub pixels: RgbaImage,
    pub shown: Arc<RenderImage>,
}

// The picture the user chose, once it is read.
store!(pub BACKGROUND: Option<Arc<Picture>>);

pub fn load_background() {
    if SETTINGS.read().theme_background.is_none() {
        return BACKGROUND.set(None);
    }
    async_runtime::spawn_blocking(|| {
        let picture = theme_background::load_theme_background(AppHandle)
            .ok()
            .and_then(|bytes| images::decode(&bytes, 1440))
            .map(|pixels| {
                Arc::new(Picture {
                    shown: to_render_image(pixels.clone()),
                    pixels,
                })
            });
        BACKGROUND.set(picture);
    });
}

fn ground(width: u32, height: u32, fill: &str) -> RgbaImage {
    let mut image = RgbaImage::new(width, height);
    match Fill::parse(fill) {
        Some(Fill::Gradient(gradient)) => paint::paint_gradient(&mut image, &gradient),
        Some(fill) => {
            let plain = Rgba::from(fill.color());
            image.pixels_mut().for_each(|pixel| blend(pixel, plain, 1.));
        }
        None => {}
    }
    image
}

// Thumbnails --------------------------------------------------------------------

fn thumbnail(skin: Skin) -> RgbaImage {
    const SIZE: (u32, u32) = (480, 300);
    let (w, h) = SIZE;
    match skin {
        Skin::LiquidGlass => {
            let mut image = ground(w, h, "linear-gradient(135deg, #1c2466, #3b1a6b)");
            glows(
                &mut image,
                &[
                    (0.55, 0.65, 0.08, 0.12, "#ff7a45", 0.62),
                    (0.5, 0.6, 0.92, 0.06, "#8a63ff", 0.64),
                    (0.65, 0.65, 0.82, 0.96, "#1ec8ff", 0.62),
                    (0.55, 0.55, 0.16, 0.98, "#ff4fa3", 0.6),
                ],
            );
            image
        }
        Skin::Ambient => {
            let mut image = ground(w, h, "#0b0b0d");
            glows(
                &mut image,
                &[
                    (0.6, 0.6, 0.7, 0.35, "rgba(190, 40, 110, 0.75)", 0.72),
                    (0.5, 0.6, 0.15, 0.85, "rgba(50, 70, 190, 0.45)", 0.7),
                ],
            );
            image
        }
        Skin::Editorial => ground(w, h, "#f2ece1"),
        Skin::Neon => {
            let mut image = ground(w, h, "linear-gradient(180deg, #06020e 0%, #3a0b56 58%)");
            let stop = |text| css(text).unwrap_or_default();
            let (core, rim, night) = (stop("#ff9f43"), stop("#ff3fc8"), stop("#06020e"));
            let (across, along) = (
                stop("rgba(255, 63, 200, 0.7)"),
                stop("rgba(34, 228, 255, 0.5)"),
            );
            let horizon = h as f32 * 0.58;
            // The thumbnail is drawn at about twice its size.
            for (x, y, pixel) in image.enumerate_pixels_mut() {
                let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                if fy < horizon {
                    let dx = (fx / w as f32 - 0.6) / 0.3;
                    let dy = (fy / h as f32 - 0.45) / 0.45;
                    let at = dx.hypot(dy);
                    if at < 0.55 {
                        blend(pixel, mix_premultiplied(core, rim, at / 0.55), 1.);
                    } else if at < 0.58 {
                        blend(pixel, rim, (0.58 - at) / 0.03);
                    }
                    continue;
                }
                blend(pixel, night, 1.);
                if fx % 24. < 2. {
                    blend(pixel, along, 1.);
                }
                if (fy - horizon) % 16. < 2. {
                    blend(pixel, across, 1.);
                }
            }
            image
        }
    }
}

static THUMBNAILS: LazyLock<HashMap<&'static str, Arc<RenderImage>>> = LazyLock::new(|| {
    crate::ui::theme::ADVANCED
        .iter()
        .map(|entry| (entry.id, to_render_image(thumbnail(entry.skin))))
        .collect()
});

fn picture(image: Arc<RenderImage>, radius: f32) -> AnyElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| paint::paint_cover(&image, bounds, radius, window),
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
    .into_any_element()
}

fn ring(tone: &str, glow: &str) -> Vec<BoxShadow> {
    vec![
        BoxShadow::new(px(0.), px(0.), color(tone))
            .spread_radius(px(1.))
            .inset(),
        shadow(0., 0., 8., color(glow)),
    ]
}

/// A thumbnail of the skin: sidebar, a few cards and the player bar.
pub fn preview(skin: Skin) -> impl IntoElement {
    let id = crate::ui::theme::ADVANCED
        .iter()
        .find(|entry| entry.skin == skin)
        .map(|e| e.id);
    let image = id.and_then(|id| THUMBNAILS.get(id)).cloned();
    let editorial = skin == Skin::Editorial;
    let ink: Hsla = color("#1c1915");
    let (radius, gap, pad) = if editorial {
        (4., 0., 0.)
    } else {
        (10., 5., 6.)
    };
    let pane = |round: f32| -> Div {
        let pane = div().min_w_0().min_h_0();
        match skin {
            Skin::LiquidGlass => pane.rounded(px(round)).bg(white(0.18)).shadow(vec![
                BoxShadow::new(px(0.), px(1.), white(0.6)).inset(),
                BoxShadow::new(px(1.), px(0.), white(0.2)).inset(),
            ]),
            Skin::Ambient => pane
                .rounded(px(5.))
                .border_1()
                .border_color(white(0.08))
                .bg(color("rgba(14, 14, 16, 0.62)")),
            Skin::Editorial => pane,
            Skin::Neon => pane
                .rounded(px(4.))
                .bg(color("rgba(12, 5, 26, 0.8)"))
                .shadow(ring("rgba(255, 63, 200, 0.55)", "rgba(255, 63, 200, 0.35)")),
        }
    };
    let cards = (0..3).map(|at| {
        let card = div().relative().flex_1().aspect_square();
        let filled = |card: Div, fill: &str, radius| {
            card.children(Fill::parse(fill).map(|fill| paint::layer(&fill, radius)))
        };
        match skin {
            Skin::LiquidGlass => filled(card, "rgba(255, 255, 255, 0.45)", 6.),
            Skin::Ambient if at == 0 => card.rounded(px(3.)).bg(color("#1ed760")),
            Skin::Ambient => filled(
                card,
                "linear-gradient(160deg, rgba(255, 255, 255, 0.28), rgba(255, 255, 255, 0.08))",
                3.,
            ),
            Skin::Editorial => card
                .border_1()
                .border_color(ink)
                .bg(color(if at == 1 { "#d2412a" } else { "#f2ece1" }))
                .shadow(vec![shadow(3., 3., 0., ink)]),
            Skin::Neon => {
                filled(card, "linear-gradient(135deg, #ff3fc8, #ff9f43)", 2.).opacity(0.8)
            }
        }
    });
    let side = pane(9.)
        .w(relative(0.26))
        .h_full()
        .flex_none()
        .when(editorial, |side| {
            side.border_r_1()
                .border_color(ink)
                .overflow_hidden()
                .children(
                    (0..12).map(|_| div().h(px(1.)).mt(px(12.)).flex_none().bg(ink.opacity(0.3))),
                )
        });
    let main = pane(9.)
        .flex_1()
        .flex()
        .flex_col()
        .justify_end()
        .p(px(if editorial { 9. } else { 7. }))
        .when(editorial, |main| {
            main.child(
                div()
                    .h(px(9.))
                    .w(relative(0.7))
                    .mb(px(10.))
                    .flex_none()
                    .bg(ink),
            )
        })
        .child(
            div()
                .flex()
                .gap(px(if editorial { 6. } else { 5. }))
                .children(cards),
        );
    let bar = pane(999.)
        .h(relative(0.18))
        .flex_none()
        .map(|bar| match skin {
            Skin::Neon => bar.shadow(ring("rgba(34, 228, 255, 0.6)", "rgba(34, 228, 255, 0.35)")),
            Skin::Editorial => bar
                .border_t_1()
                .border_color(ink)
                .child(div().h(px(1.)).mt(px(1.)).bg(ink)),
            _ => bar,
        });
    div()
        .relative()
        .w_full()
        .aspect_ratio(1.6)
        .overflow_hidden()
        .rounded(px(radius))
        .children(image.map(|image| picture(image, radius)))
        .child(
            div()
                .absolute()
                .inset_0()
                .p(px(pad))
                .flex()
                .gap(px(gap))
                .child(side)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .flex()
                        .flex_col()
                        .gap(px(gap))
                        .child(main)
                        .child(bar),
                ),
        )
}
