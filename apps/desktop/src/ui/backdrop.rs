//! What lies behind the panes of the main window under an advanced theme: its
//! scenery, or the user's own picture. The soft parts are computed small, off
//! the UI thread, and stretched; what has sharp edges is painted.

use crate::host::{async_runtime, spawn};
use crate::now::now;
use crate::settings::SETTINGS;
use crate::ui::images;
use crate::ui::paint::{self, Glow, blend, to_render_image};
use crate::ui::skins::{BACKGROUND, Picture};
use crate::ui::stage;
use crate::ui::theme::{Fill, Skin, color, css, white};
use gpui::prelude::*;
use gpui::{
    App, Bounds, BoxShadow, ContentMask, Corners, Hsla, Path, PathBuilder, Pixels, RenderImage,
    Rgba, Window, canvas, fill, point, px, size,
};
use image::RgbaImage;
use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

/// The soft pictures are this many times smaller than the window.
const SHRINK: f32 = 8.;
/// Where the neon sky ends.
const HORIZON: f32 = 0.62;

// Computing ---------------------------------------------------------------------------

#[derive(Clone)]
struct Key {
    skin: Skin,
    cover: Option<String>,
    picture: Option<Arc<Picture>>,
    dim: u32,
    size: (u32, u32),
}

impl PartialEq for Key {
    fn eq(&self, other: &Self) -> bool {
        let pointer = |key: &Self| key.picture.as_ref().map(Arc::as_ptr);
        self.skin == other.skin
            && self.cover == other.cover
            && pointer(self) == pointer(other)
            && self.dim == other.dim
            && self.size == other.size
    }
}

struct Scene {
    key: Key,
    pixels: RgbaImage,
    plain: Arc<RenderImage>,
    /// As it looks through a pane.
    frosted: Option<Arc<RenderImage>>,
}

store!(SCENE: Option<Arc<Scene>>);
static TURN: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static WANTED: RefCell<Option<Key>> = const { RefCell::new(None) };
    static SHOWN: RefCell<Option<Arc<Scene>>> = const { RefCell::new(None) };
    static NEON: RefCell<Option<Neon>> = const { RefCell::new(None) };
    static GRAIN: RefCell<Option<Arc<RenderImage>>> = const { RefCell::new(None) };
    static MAIN: Cell<Option<Bounds<Pixels>>> = const { Cell::new(None) };
}

/// Red, green, blue and alpha, the colours multiplied by alpha.
struct Soft {
    width: usize,
    height: usize,
    data: Vec<[f32; 4]>,
}

impl Soft {
    /// Three box blurs one after another come close to a Gaussian one.
    fn blur(&mut self, sigma: f32) {
        let radius = (((4. * sigma * sigma + 1.).sqrt() - 1.) / 2.).round() as usize;
        if radius == 0 {
            return;
        }
        for _ in 0..3 {
            self.pass(radius, 1, self.width, self.height, self.width);
            self.pass(radius, self.width, self.height, self.width, 1);
        }
    }

    /// Averages `lines` lines of `length` cells, `step` apart within a line.
    fn pass(&mut self, radius: usize, step: usize, length: usize, lines: usize, next: usize) {
        let share = 1. / (2 * radius + 1) as f32;
        let mut line = vec![[0f32; 4]; length];
        for at in 0..lines {
            let start = at * next;
            for (index, cell) in line.iter_mut().enumerate() {
                *cell = self.data[start + index * step];
            }
            let cell = |index: isize| line[index.clamp(0, length as isize - 1) as usize];
            let mut sum = [0f32; 4];
            for index in -(radius as isize)..=radius as isize {
                let value = cell(index);
                (0..4).for_each(|i| sum[i] += value[i]);
            }
            for index in 0..length {
                self.data[start + index * step] = sum.map(|value| value * share);
                let (new, old) = (
                    cell(index as isize + radius as isize + 1),
                    cell(index as isize - radius as isize),
                );
                (0..4).for_each(|i| sum[i] += new[i] - old[i]);
            }
        }
    }
}

fn blurred(image: &RgbaImage, sigma: f32) -> RgbaImage {
    let mut soft = Soft {
        width: image.width() as usize,
        height: image.height() as usize,
        data: image.pixels().map(|pixel| pixel.0.map(f32::from)).collect(),
    };
    soft.blur(sigma);
    let bytes = soft
        .data
        .iter()
        .flat_map(|cell| cell.map(|value| value.round() as u8))
        .collect();
    RgbaImage::from_raw(image.width(), image.height(), bytes).unwrap_or_else(|| image.clone())
}

/// The pixel `object-fit: cover` shows at `x`, `y` of a `width` × `height` box.
fn covering(image: &RgbaImage, width: f32, height: f32, x: f32, y: f32) -> [f32; 3] {
    let (w, h) = (image.width() as f32, image.height() as f32);
    let scale = (width / w).max(height / h);
    let at = |place: f32, length: f32, own: f32| {
        (((place - length / 2.) / scale + own / 2.) as i32).clamp(0, own as i32 - 1) as u32
    };
    let [r, g, b, _] = image.get_pixel(at(x, width, w), at(y, height, h)).0;
    [r, g, b].map(f32::from)
}

/// The song's cover, larger than the window by `margin` on each side, blurred
/// and laid over `image`.
fn wash(
    image: &mut RgbaImage,
    cover: &RgbaImage,
    margin: f32,
    sigma: f32,
    (saturation, brightness, opacity): (f32, f32, f32),
) {
    let (w, h) = (image.width() as f32, image.height() as f32);
    let (width, height) = (w * (1. + 2. * margin), h * (1. + 2. * margin));
    // Clear around it, so that it fades out at its edges.
    let pad = (sigma * 2.).ceil();
    let (columns, rows) = ((width + 2. * pad) as usize, (height + 2. * pad) as usize);
    let mut soft = Soft {
        width: columns,
        height: rows,
        data: vec![[0.; 4]; columns * rows],
    };
    for y in 0..rows {
        for x in 0..columns {
            let (cx, cy) = (x as f32 + 0.5 - pad, y as f32 + 0.5 - pad);
            if (0. ..width).contains(&cx) && (0. ..height).contains(&cy) {
                let [r, g, b] = covering(cover, width, height, cx, cy);
                soft.data[y * columns + x] = [r, g, b, 1.];
            }
        }
    }
    soft.blur(sigma);
    let (left, top) = ((w * margin + pad) as usize, (h * margin + pad) as usize);
    for (x, y, pixel) in image.enumerate_pixels_mut() {
        let [r, g, b, a] = soft.data[(y as usize + top) * columns + x as usize + left];
        if a <= 0. {
            continue;
        }
        let mut own = RgbaImage::from_pixel(
            1,
            1,
            image::Rgba([(r / a) as u8, (g / a) as u8, (b / a) as u8, 255]),
        );
        paint::tone(&mut own, saturation, brightness);
        let [r, g, b, _] = own.get_pixel(0, 0).0.map(|value| f32::from(value) / 255.);
        blend(pixel, Rgba { r, g, b, a }, opacity);
    }
}

fn gradient(image: &mut RgbaImage, text: &str) {
    if let Some(Fill::Gradient(gradient)) = Fill::parse(text) {
        paint::paint_gradient(image, &gradient);
    }
}

/// Glows as CSS lists them: the first lies on top.
pub fn glows(image: &mut RgbaImage, glows: &[(f32, f32, f32, f32, &str, f32)]) {
    for &(rx, ry, x, y, tone, end) in glows.iter().rev() {
        Glow {
            radius: (rx, ry),
            at: (x, y),
            color: color(tone),
            end,
        }
        .paint(image);
    }
}

fn scenery(key: &Key, cover: Option<&RgbaImage>) -> RgbaImage {
    let (w, h) = key.size;
    let ground = |tone: &str| {
        let Rgba { r, g, b, .. } = css(tone).unwrap_or_default();
        let [r, g, b] = [r, g, b].map(|value| (value * 255.).round() as u8);
        RgbaImage::from_pixel(w, h, image::Rgba([r, g, b, 255]))
    };
    if let Some(picture) = &key.picture {
        let mut image = ground("#000000");
        let (width, height) = (w as f32, h as f32);
        let bg = Rgba::from(theme_ground(key.skin));
        for (x, y, pixel) in image.enumerate_pixels_mut() {
            let own = covering(
                &picture.pixels,
                width,
                height,
                x as f32 + 0.5,
                y as f32 + 0.5,
            );
            let [r, g, b] = own.map(|value| value / 255.);
            blend(pixel, Rgba { r, g, b, a: 1. }, 1.);
            blend(pixel, bg, key.dim as f32 / 100.);
        }
        return image;
    }
    match key.skin {
        Skin::LiquidGlass => {
            let mut image = ground("#151a4a");
            gradient(
                &mut image,
                "linear-gradient(135deg, #1c2466 0%, #3b1a6b 100%)",
            );
            glows(
                &mut image,
                &[
                    (0.55, 0.65, 0.08, 0.12, "#ff7a45", 0.62),
                    (0.5, 0.6, 0.92, 0.06, "#8a63ff", 0.64),
                    (0.65, 0.65, 0.82, 0.96, "#1ec8ff", 0.62),
                    (0.55, 0.55, 0.16, 0.98, "#ff4fa3", 0.6),
                    (0.4, 0.4, 0.5, 0.5, "#5a7bff", 0.7),
                ],
            );
            if let Some(cover) = cover {
                wash(&mut image, cover, 0.12, 90. / SHRINK, (1.8, 1., 0.5));
            }
            image
        }
        Skin::Ambient => {
            let mut image = ground("#0b0b0d");
            if let Some(cover) = cover {
                wash(&mut image, cover, 0.2, 110. / SHRINK, (1.7, 0.8, 0.85));
            }
            gradient(
                &mut image,
                "linear-gradient(180deg, rgba(11, 11, 13, 0.25) 0%, rgba(11, 11, 13, 0.72) 100%)",
            );
            glows(
                &mut image,
                &[
                    (0.45, 0.45, 0.72, 0.38, "rgba(170, 32, 96, 0.32)", 0.72),
                    (0.4, 0.5, 0.2, 0.8, "rgba(40, 60, 160, 0.22)", 0.7),
                ],
            );
            image
        }
        Skin::Editorial => {
            let mut image = ground("#ebe3d4");
            glows(&mut image, &[(1.2, 0.9, 0.5, 0.4, "#f6f1e7", 1.)]);
            image
        }
        Skin::Neon => {
            let mut image = ground("#06020e");
            gradient(
                &mut image,
                "linear-gradient(180deg, #06020e 0%, #150530 38%, #3a0b56 58%, #5c1066 62%, \
                 #06020e 62.2%)",
            );
            // Only over the sky.
            let sky = Glow {
                radius: (0.4, 0.5 * HORIZON),
                at: (0.5, 0.92 * HORIZON),
                color: color("rgba(255, 63, 200, 0.38)"),
                end: 0.72,
            };
            let mut above =
                image::imageops::crop_imm(&image, 0, 0, w, (h as f32 * HORIZON) as u32).to_image();
            let stretched = h as f32 / above.height().max(1) as f32;
            Glow {
                radius: (sky.radius.0, sky.radius.1 * stretched),
                at: (sky.at.0, sky.at.1 * stretched),
                ..sky
            }
            .paint(&mut above);
            image::imageops::replace(&mut image, &above, 0, 0);
            image
        }
    }
}

fn theme_ground(skin: Skin) -> Hsla {
    color(match skin {
        Skin::LiquidGlass => "#1d2150",
        Skin::Ambient => "#0b0b0d",
        Skin::Editorial => "#f2ece1",
        Skin::Neon => "#0c0519",
    })
}

fn compose(key: Key, cover: Option<RgbaImage>) -> Scene {
    let pixels = scenery(&key, cover.as_ref());
    let frost = |sigma: f32, saturation: f32| {
        let mut image = blurred(&pixels, sigma / SHRINK);
        paint::tone(&mut image, saturation, 1.);
        to_render_image(image)
    };
    let frosted = match key.skin {
        Skin::LiquidGlass => Some(frost(34., 1.8)),
        Skin::Ambient => Some(frost(28., 1.25)),
        _ => None,
    };
    Scene {
        plain: to_render_image(pixels.clone()),
        key,
        pixels,
        frosted,
    }
}

/// Has the scene made anew when something it shows has changed.
fn follow(skin: Skin, window: &Window) {
    let picture = BACKGROUND.get();
    let coloured = matches!(skin, Skin::LiquidGlass | Skin::Ambient) && picture.is_none();
    let cover = now().track.filter(|_| coloured);
    let view = window.viewport_size();
    let cells = |length: Pixels| ((f32::from(length) / SHRINK).round() as u32).clamp(8, 640);
    let key = Key {
        skin,
        cover: cover.and_then(|track| track.cover(300).map(str::to_string)),
        dim: if picture.is_some() {
            SETTINGS.read().theme_background_dim.into()
        } else {
            0
        },
        picture,
        size: (cells(view.width), cells(view.height)),
    };
    let known = WANTED.with_borrow_mut(|wanted| {
        let known = wanted.as_ref() == Some(&key);
        *wanted = Some(key.clone());
        known
    });
    if known {
        return;
    }
    let turn = TURN.fetch_add(1, Ordering::AcqRel) + 1;
    spawn(async move {
        let cover = match &key.cover {
            Some(url) => images::pixels(url, 128).await,
            None => None,
        };
        if let Ok(scene) = async_runtime::spawn_blocking(move || compose(key, cover)).await {
            // One that took longer must not replace a newer one.
            if TURN.load(Ordering::Acquire) == turn {
                SCENE.set(Some(Arc::new(scene)));
            }
        }
    });
}

/// The finished scene for the skin, an older one while the next is made.
fn scene(skin: Skin, window: &mut Window, cx: &mut App) -> Option<Arc<Scene>> {
    let latest = SCENE.get()?;
    SHOWN.with_borrow_mut(|shown| {
        let changed = shown
            .as_ref()
            .is_none_or(|shown| !Arc::ptr_eq(shown, &latest));
        if changed && let Some(old) = shown.replace(latest.clone()) {
            cx.drop_image(old.plain.clone(), Some(window));
            if let Some(frosted) = &old.frosted {
                cx.drop_image(frosted.clone(), Some(window));
            }
        }
    });
    (latest.key.skin == skin).then_some(latest)
}

// Painting ------------------------------------------------------------------------------

fn stretch(
    image: &Arc<RenderImage>,
    shown: Bounds<Pixels>,
    whole: Bounds<Pixels>,
    corners: Corners<Pixels>,
    window: &mut Window,
) {
    let _ = window.paint_image(shown, whole, corners, image.clone(), 0, false);
}

fn view(window: &Window) -> Bounds<Pixels> {
    Bounds::new(point(px(0.), px(0.)), window.viewport_size())
}

/// The first layer of the main window under a skin.
pub fn backdrop(skin: Skin) -> impl IntoElement {
    canvas(
        move |_, window, _| {
            follow(skin, window);
            // The grid rolls toward the viewer.
            if skin == Skin::Neon && BACKGROUND.read().is_none() && window.is_window_active() {
                window.request_animation_frame();
            }
        },
        move |bounds, _, window, cx| {
            let scene = scene(skin, window, cx);
            stage::around(bounds, window, |window| {
                window.paint_quad(fill(bounds, theme_ground(skin)));
                let Some(scene) = &scene else { return };
                match &scene.key.picture {
                    Some(picture) => {
                        paint::paint_cover(&picture.shown, bounds, 0., window);
                        let dim = scene.key.dim as f32 / 100.;
                        window.paint_quad(fill(bounds, theme_ground(skin).opacity(dim)));
                    }
                    None => stretch(&scene.plain, bounds, bounds, Corners::default(), window),
                }
                match skin {
                    Skin::Editorial if scene.key.picture.is_none() => grain(bounds, window),
                    Skin::Neon => neon(bounds, scene.key.picture.is_some(), window),
                    _ => {}
                }
            });
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// Paper: `feTurbulence`'s fine noise as a faint shadow, in tiles.
fn grain(bounds: Bounds<Pixels>, window: &mut Window) {
    const EDGE: u32 = 240;
    let tile = GRAIN.with_borrow_mut(|grain| {
        grain
            .get_or_insert_with(|| {
                to_render_image(RgbaImage::from_fn(EDGE, EDGE, |_, _| {
                    let noise = (0..4).map(|_| rand::random::<f32>()).sum::<f32>() / 4.;
                    image::Rgba([
                        93,
                        89,
                        80,
                        (0.11 * (0.2 + 0.6 * noise) * 255.).round() as u8,
                    ])
                }))
            })
            .clone()
    });
    let step = px(EDGE as f32);
    let mut y = bounds.top();
    while y < bounds.bottom() {
        let mut x = bounds.left();
        while x < bounds.right() {
            let place = Bounds::new(point(x, y), size(step, step));
            stretch(&tile, place, place, Corners::default(), window);
            x += step;
        }
        y += step;
    }
}

struct Neon {
    size: (u32, u32),
    sun: Arc<RenderImage>,
    haze: Arc<RenderImage>,
    lines: Arc<RenderImage>,
    since: Instant,
}

fn sun(edge: u32) -> RgbaImage {
    let Some(Fill::Gradient(tones)) =
        Fill::parse("linear-gradient(180deg, #ffe66d 0%, #ff9f43 32%, #ff3fc8 68%, #8a2be2 100%)")
    else {
        return RgbaImage::new(1, 1);
    };
    const GAPS: [(f32, f32); 4] = [(0.44, 0.47), (0.54, 0.58), (0.63, 0.68), (0.72, 0.78)];
    let radius = edge as f32 / 2.;
    RgbaImage::from_fn(edge, edge, |x, y| {
        let (x, y) = (x as f32 + 0.5, y as f32 + 0.5);
        let inside = (radius - (x - radius).hypot(y - radius) + 0.5).clamp(0., 1.);
        let along = y / edge as f32;
        let cut = GAPS.iter().any(|&(from, to)| (from..to).contains(&along));
        let Rgba { r, g, b, .. } = tones.at(along);
        let alpha = if cut { 0. } else { inside };
        image::Rgba([r, g, b, alpha].map(|value| (value * 255.).round() as u8))
    })
}

fn neon(bounds: Bounds<Pixels>, pictured: bool, window: &mut Window) {
    let (width, height) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let edge = (width * 0.44).min(540.).max(1.);
    let wanted = (edge as u32, height as u32);
    let mut old = Vec::new();
    let (sun, haze, lines, since) = NEON.with_borrow_mut(|neon| {
        let since = neon.as_ref().map_or_else(Instant::now, |neon| neon.since);
        if neon.as_ref().is_none_or(|neon| neon.size != wanted) {
            if let Some(neon) = neon.take() {
                old.extend([neon.sun, neon.haze, neon.lines]);
            }
            let mut haze = RgbaImage::new(1, 64);
            let stops = "linear-gradient(180deg, rgba(255, 63, 200, 0) 0%, #ff3fc8 10.94%, \
                         #ffd6f4 12.5%, #ff3fc8 15.63%, rgba(70, 12, 92, 0.95) 28.13%, \
                         rgba(6, 2, 14, 0) 100%)";
            if let Some(Fill::Gradient(tones)) = Fill::parse(stops) {
                for (_, y, pixel) in haze.enumerate_pixels_mut() {
                    let Rgba { r, g, b, a } = tones.at((y as f32 + 0.5) / 64.);
                    *pixel = image::Rgba([r, g, b, a].map(|value| (value * 255.).round() as u8));
                }
            }
            let rows = wanted.1.max(1);
            let lines = RgbaImage::from_fn(1, rows, |_, y| {
                let dark = (rows - 1 - y) % 3 == 0;
                image::Rgba([0, 0, 0, if dark { 56 } else { 0 }])
            });
            *neon = Some(Neon {
                size: wanted,
                sun: to_render_image(self::sun(wanted.0.max(1))),
                haze: to_render_image(haze),
                lines: to_render_image(lines),
                since,
            });
        }
        let neon = neon.as_ref().expect("made above");
        (
            neon.sun.clone(),
            neon.haze.clone(),
            neon.lines.clone(),
            since,
        )
    });
    for image in old {
        let _ = window.drop_image(image);
    }
    let horizon = bounds.top() + px(height * HORIZON);
    if !pictured {
        let sky = Bounds::from_corners(bounds.origin, point(bounds.right(), horizon));
        let place = Bounds::new(
            point(
                bounds.center().x - px(edge / 2.),
                horizon + px(edge * 0.3 - edge),
            ),
            size(px(edge), px(edge)),
        );
        window.with_content_mask(
            Some(ContentMask {
                bounds: sky,
                ..Default::default()
            }),
            |window| {
                stretch(&sun, place, place, Corners::default(), window);
            },
        );
        let roll = (since.elapsed().as_secs_f32() / 2.2).fract() * 60.;
        let (across, along) = grid(bounds, horizon, roll);
        if let Some(along) = along {
            window.paint_path(along, color("rgba(34, 228, 255, 0.55)"));
        }
        if let Some(across) = across {
            window.paint_path(across, color("rgba(255, 63, 200, 0.8)"));
        }
        let line = Bounds::new(
            point(bounds.left(), horizon - px(8.)),
            size(bounds.size.width, px(64.)),
        );
        stretch(&haze, line, line, Corners::default(), window);
    }
    stretch(&lines, bounds, bounds, Corners::default(), window);
}

/// The floor's lines across and along: a plane of 60px cells tilted by 60°,
/// seen from 400px away, `roll` px into its way toward the viewer.
fn grid(bounds: Bounds<Pixels>, horizon: Pixels, roll: f32) -> (Option<Path>, Option<Path>) {
    let (width, below) = (
        f32::from(bounds.size.width),
        f32::from(bounds.bottom() - horizon),
    );
    let (sin, cos) = 60f32.to_radians().sin_cos();
    // How far down the screen a line lies that is `away` px along the plane.
    let down = |away: f32| away * cos * 400. / (400. - away * sin);
    // How much wider the plane looks there.
    let wider = |down: f32| 1. + down * sin / cos / 400.;
    let mut across = PathBuilder::fill();
    let mut along = PathBuilder::fill();
    let quad = |path: &mut PathBuilder, corners: [(Pixels, Pixels); 4]| {
        path.add_polygon(&corners.map(|(x, y)| point(x, y)), true);
    };
    // The plane is 400px deep; its first cell is still hidden.
    for line in 1..7 {
        let from = line as f32 * 60. + roll - 60.;
        let (top, bottom) = (down(from), down(from + 2.));
        if top < below {
            let (top, bottom) = (horizon + px(top), horizon + px(bottom));
            let (left, right) = (bounds.left(), bounds.right());
            quad(
                &mut across,
                [(left, top), (right, top), (right, bottom), (left, bottom)],
            );
        }
    }
    let (near, far) = (down(roll), below.min(down(400. + roll - 60.)));
    let middle = bounds.center().x;
    let mut x = -1.1 * width;
    while x < 1.1 * width {
        let at = |x: f32, down: f32| (middle + px(x * wider(down)), horizon + px(down));
        // Lines that never come into view are left out.
        if (x * wider(near)).abs() < width / 2. + 4. {
            quad(
                &mut along,
                [at(x, near), at(x + 2., near), at(x + 2., far), at(x, far)],
            );
        }
        x += 60.;
    }
    (across.build().ok(), along.build().ok())
}

// Panes -------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pane {
    Side,
    Main,
    Panel,
    Player,
}

/// The room between the panes of a skin that lifts them off its backdrop.
pub fn gap(skin: Option<Skin>) -> f32 {
    match skin {
        Some(Skin::LiquidGlass) => 12.,
        Some(Skin::Ambient | Skin::Neon) => 8.,
        _ => 0.,
    }
}

pub fn pane_radius(skin: Option<Skin>, pane: Pane) -> f32 {
    match skin {
        Some(Skin::LiquidGlass) if pane == Pane::Player => 34.,
        Some(Skin::LiquidGlass) => 28.,
        Some(Skin::Ambient | Skin::Neon) => 14.,
        _ => 0.,
    }
}

pub fn rim() -> Vec<BoxShadow> {
    [
        (0., 1., 0.55),
        (1., 0., 0.2),
        (0., -1., 0.14),
        (-1., 0., 0.1),
    ]
    .map(|(x, y, alpha)| BoxShadow::new(px(x), px(y), white(alpha)).inset())
    .into()
}

/// A shadow around `bounds` that does not show through them.
fn halo(bounds: Bounds<Pixels>, radius: f32, shadow: BoxShadow, window: &mut Window) {
    let far = view(window);
    let strips = [
        (far.left(), far.top(), far.right(), bounds.top()),
        (far.left(), bounds.bottom(), far.right(), far.bottom()),
        (far.left(), bounds.top(), bounds.left(), bounds.bottom()),
        (bounds.right(), bounds.top(), far.right(), bounds.bottom()),
    ];
    for (left, top, right, bottom) in strips {
        let part = Bounds::from_corners(point(left, top), point(right, bottom));
        if part.size.width > px(0.) && part.size.height > px(0.) {
            window.with_content_mask(
                Some(ContentMask {
                    bounds: part,
                    ..Default::default()
                }),
                |window| {
                    window.paint_drop_shadows(
                        bounds,
                        Corners::all(px(radius)),
                        std::slice::from_ref(&shadow),
                    );
                },
            );
        }
    }
}

fn paint_pane(skin: Skin, pane: Pane, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
    let radius = pane_radius(Some(skin), pane);
    let corners = Corners::all(px(radius));
    let whole = view(window);
    let frosted = scene(skin, window, cx).and_then(|scene| scene.frosted.clone());
    // The main pane keeps its last 10px clear, for the scrollbar's sake.
    let (inner, inner_corners) = match pane {
        Pane::Main => (
            Bounds::from_corners(
                bounds.origin,
                bounds.bottom_right() - point(px(10.), px(0.)),
            ),
            Corners {
                top_right: px((radius - 10.).max(0.)),
                bottom_right: px((radius - 10.).max(0.)),
                ..corners
            },
        ),
        _ => (bounds, corners),
    };
    let frost = |window: &mut Window| {
        if let Some(frosted) = &frosted {
            stage::around(bounds, window, |window| {
                stretch(frosted, bounds, whole, corners, window);
            });
        }
    };
    match skin {
        Skin::LiquidGlass => {
            let below = BoxShadow::new(px(0.), px(24.), color("rgba(8, 10, 40, 0.32)"))
                .blur_radius(px(60.));
            halo(bounds, radius, below, window);
            frost(window);
            if let Some(sheen) = Fill::parse(
                "linear-gradient(150deg, rgba(255, 255, 255, 0.2) 0%, rgba(255, 255, 255, 0.07) \
                 42%, rgba(255, 255, 255, 0.12) 100%)",
            ) {
                paint::paint_fill(&sheen, bounds, radius, window, cx);
            }
            window.paint_inset_shadows(inner, inner_corners, &rim());
        }
        Skin::Ambient => {
            frost(window);
            let tone = match pane {
                Pane::Player => "rgba(8, 8, 10, 0.55)",
                _ => "rgba(14, 14, 16, 0.6)",
            };
            window.paint_quad(fill(bounds, color(tone)).corner_radii(corners));
            if pane != Pane::Player {
                let line = gpui::outline(bounds, white(0.075), gpui::BorderStyle::Solid);
                window.paint_quad(line.corner_radii(corners));
            }
        }
        Skin::Editorial => {
            if pane == Pane::Player {
                window.paint_quad(fill(bounds, color("rgba(242, 236, 225, 0.72)")));
            }
        }
        Skin::Neon => {
            let tone = match pane {
                Pane::Player => color("#22e4ff"),
                _ => color("#ff3fc8"),
            };
            let line = if pane == Pane::Player { 0.42 } else { 0.38 };
            let none = |tone: Hsla| BoxShadow::new(px(0.), px(0.), tone);
            halo(
                bounds,
                radius,
                none(tone.opacity(0.2)).blur_radius(px(28.)),
                window,
            );
            window.paint_quad(fill(bounds, color("rgba(12, 5, 26, 0.82)")).corner_radii(corners));
            window.paint_inset_shadows(
                inner,
                inner_corners,
                &[
                    none(tone.opacity(0.06)).blur_radius(px(48.)).inset(),
                    none(tone.opacity(line)).spread_radius(px(1.)).inset(),
                ],
            );
        }
    }
}

/// Fills its `relative` parent with one of the skin's panes.
pub fn pane(skin: Skin, pane: Pane) -> impl IntoElement {
    canvas(
        move |bounds, _, _| {
            if pane == Pane::Main {
                MAIN.set(Some(bounds));
            }
        },
        move |bounds, _, window, cx| paint_pane(skin, pane, bounds, window, cx),
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// The ground of a title that stays while the main pane scrolls under it: that
/// pane as it looks there, and the skin's own tint.
pub fn sticky(skin: Skin) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            let Some(main) = MAIN.get() else { return };
            let scene = scene(skin, window, cx);
            window.with_content_mask(
                Some(ContentMask {
                    bounds,
                    ..Default::default()
                }),
                |window| {
                    if let (Some(scene), Skin::Editorial | Skin::Neon) = (&scene, skin) {
                        stretch(
                            &scene.plain,
                            bounds,
                            view(window),
                            Corners::default(),
                            window,
                        );
                    }
                    if skin != Skin::Neon {
                        paint_pane(skin, Pane::Main, main, window, cx);
                    }
                    let tint = match skin {
                        Skin::LiquidGlass => "rgba(255, 255, 255, 0.08)",
                        Skin::Ambient => "rgba(14, 14, 16, 0.72)",
                        Skin::Editorial => "rgba(242, 236, 225, 0.92)",
                        Skin::Neon => "rgba(12, 5, 26, 0.94)",
                    };
                    window.paint_quad(fill(bounds, color(tint)));
                    let line = match skin {
                        Skin::LiquidGlass => white(0.16),
                        Skin::Ambient => return,
                        Skin::Editorial => color("#1c1915"),
                        Skin::Neon => color("rgba(255, 63, 200, 0.35)"),
                    };
                    let edge = Bounds::from_corners(
                        point(bounds.left(), bounds.bottom() - px(1.)),
                        bounds.bottom_right(),
                    );
                    window.paint_quad(fill(edge, line));
                },
            );
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// The backdrop's colour in the middle of the window's `at`, for covering up
/// the square corners of a video.
pub fn tone_at(skin: Skin, at: (f32, f32)) -> Hsla {
    let scene = SCENE.read();
    let Some(scene) = scene.as_ref().filter(|scene| scene.key.skin == skin) else {
        return theme_ground(skin);
    };
    let (w, h) = scene.pixels.dimensions();
    let cell = |share: f32, count: u32| ((share * count as f32) as u32).min(count - 1);
    let [r, g, b, _] = scene
        .pixels
        .get_pixel(cell(at.0, w), cell(at.1, h))
        .0
        .map(|value| f32::from(value) / 255.);
    Rgba { r, g, b, a: 1. }.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blurring_keeps_an_even_picture_and_spreads_a_dot() {
        let even = RgbaImage::from_pixel(20, 10, image::Rgba([10, 20, 30, 255]));
        assert_eq!(blurred(&even, 4.), even);
        let mut dot = RgbaImage::from_pixel(21, 21, image::Rgba([0, 0, 0, 255]));
        dot.put_pixel(10, 10, image::Rgba([255, 0, 0, 255]));
        let soft = blurred(&dot, 1.5);
        let at = |x, y| soft.get_pixel(x, y).0[0];
        assert!(at(10, 10) < 60 && at(10, 10) > at(12, 10) && at(12, 10) > 0);
        assert_eq!(at(7, 10), at(13, 10));
        assert_eq!(at(10, 7), at(10, 13));
    }

    #[test]
    fn every_skin_has_a_scene() {
        for skin in [
            Skin::LiquidGlass,
            Skin::Ambient,
            Skin::Editorial,
            Skin::Neon,
        ] {
            let key = Key {
                skin,
                cover: None,
                picture: None,
                dim: 0,
                size: (64, 40),
            };
            let cover = RgbaImage::from_pixel(8, 8, image::Rgba([200, 40, 40, 255]));
            let scene = compose(key, Some(cover));
            assert_eq!(scene.pixels.dimensions(), (64, 40));
            assert!(
                scene.pixels.pixels().all(|pixel| pixel.0[3] == 255),
                "{skin:?}"
            );
        }
    }

    #[test]
    fn the_suns_stripes_are_open() {
        let sun = sun(200);
        assert_eq!(sun.get_pixel(100, 91).0[3], 0);
        assert_eq!(sun.get_pixel(100, 40).0[3], 255);
        assert_eq!(sun.get_pixel(0, 0).0[3], 0);
    }
}
