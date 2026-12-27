//! Covers and avatars from the web, decoded in the background and shrunk to
//! about the size they are shown at.

use crate::host::async_runtime::spawn_blocking;
use crate::state::refresh;
use crate::ui::assets::Files;
use crate::ui::paint;
use gpui::{AnyElement, App, IntoElement, ParentElement, RenderImage, Styled, Window, canvas, px};
use image::RgbaImage;
use image::imageops::{self, FilterType};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;

const MAX_BYTES: usize = 25 * 1024 * 1024;
const PARALLEL: usize = 8;
const KEEP: usize = 400;
const RETRY: Duration = Duration::from_secs(30);

/// How a picture is prepared before it is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Look {
    /// At most this many pixels along its shorter edge.
    Plain(u32),
    /// The dark, blurred copy behind a cover that does not fill its slot.
    Shade,
}

enum State {
    Loading,
    Ready(Arc<RenderImage>),
    Failed(Instant),
}

struct Entry {
    state: State,
    used: Instant,
}

type Entries = HashMap<(String, Look), Entry>;

static ENTRIES: LazyLock<Mutex<Entries>> = LazyLock::new(Default::default);
static SLOTS: Semaphore = Semaphore::const_new(PARALLEL);
static CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap_or_default()
});

fn entries() -> MutexGuard<'static, Entries> {
    ENTRIES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The bytes of a picture, however it is addressed.
async fn fetch(url: &str) -> Option<Vec<u8>> {
    let mut answer = CLIENT.get(url).send().await.ok()?.error_for_status().ok()?;
    let mut bytes = Vec::new();
    while let Some(chunk) = answer.chunk().await.ok()? {
        bytes.extend_from_slice(&chunk);
        if bytes.len() > MAX_BYTES {
            return None;
        }
    }
    Some(bytes)
}

/// Decodes and shrinks so that the shorter edge is at most `edge`.
pub fn decode(bytes: &[u8], edge: u32) -> Option<RgbaImage> {
    let image = image::load_from_memory(bytes).ok()?.into_rgba8();
    let short = image.width().min(image.height());
    if short <= edge {
        return Some(image);
    }
    let scale = |length: u32| (length as f32 * edge as f32 / short as f32).round() as u32;
    let (width, height) = (scale(image.width()), scale(image.height()));
    Some(imageops::resize(
        &image,
        width.max(1),
        height.max(1),
        FilterType::Triangle,
    ))
}

pub async fn pixels(url: &str, edge: u32) -> Option<RgbaImage> {
    let _slot = SLOTS.acquire().await.ok()?;
    let bytes = fetch(url).await?;
    spawn_blocking(move || decode(&bytes, edge)).await.ok()?
}

fn load(url: String, look: Look) {
    crate::host::spawn(async move {
        let edge = match look {
            Look::Plain(edge) => edge,
            Look::Shade => 96,
        };
        let state = match pixels(&url, edge).await {
            Some(mut image) => {
                if look == Look::Shade {
                    // 22px of blur on a cover about 340px wide.
                    image = imageops::blur(&image, 6.);
                    paint::tone(&mut image, 1., 0.55);
                }
                State::Ready(paint::to_render_image(image))
            }
            None => State::Failed(Instant::now()),
        };
        entries().insert(
            (url, look),
            Entry {
                state,
                used: Instant::now(),
            },
        );
        refresh();
    });
}

/// The picture, once it is there; asking starts loading it.
fn get(url: &str, look: Look, window: &mut Window, cx: &mut App) -> Option<Arc<RenderImage>> {
    if !url.starts_with("http") {
        return None;
    }
    let mut all = entries();
    if all.len() > KEEP {
        // Whatever was not drawn lately, far away from what is on screen.
        let mut ages: Vec<Instant> = all.values().map(|entry| entry.used).collect();
        ages.sort();
        let cut = ages[ages.len() / 3];
        let old =
            all.extract_if(|_, entry| entry.used <= cut && !matches!(entry.state, State::Loading));
        for (_, entry) in old {
            if let State::Ready(image) = entry.state {
                cx.drop_image(image, Some(window));
            }
        }
    }
    let key = (url.to_string(), look);
    if let Some(entry) = all.get_mut(&key) {
        entry.used = Instant::now();
        match &entry.state {
            State::Ready(image) => return Some(image.clone()),
            State::Failed(at) if at.elapsed() < RETRY => return None,
            State::Failed(_) => {}
            State::Loading => {
                // Another size of the same picture is better than none.
                return match look {
                    Look::Plain(_) => [64, 128, 256, 512, 1024].iter().rev().find_map(|&edge| {
                        match &all.get(&(url.to_string(), Look::Plain(edge)))?.state {
                            State::Ready(image) => Some(image.clone()),
                            _ => None,
                        }
                    }),
                    Look::Shade => None,
                };
            }
        }
    }
    all.insert(
        key,
        Entry {
            state: State::Loading,
            used: Instant::now(),
        },
    );
    drop(all);
    load(url.to_string(), look);
    None
}

fn element(url: &str, radius: f32, look: impl Fn(f32) -> Look + 'static) -> AnyElement {
    let url = url.to_string();
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            let edge = f32::from(bounds.size.width).max(f32::from(bounds.size.height));
            let look = look(edge * window.scale_factor());
            if let Some(image) = get(&url, look, window, cx) {
                paint::paint_cover(&image, bounds, radius, window);
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
    .into_any_element()
}

/// Fills its `relative` parent like `object-fit: cover`.
pub fn picture(url: &str, radius: f32) -> AnyElement {
    element(url, radius, |edge| {
        Look::Plain(
            [64, 128, 256, 512]
                .into_iter()
                .find(|&size| size as f32 >= edge)
                .unwrap_or(1024),
        )
    })
}

/// Orion's mark, shrunk to exactly the pixels it takes: GPUI would leave some out.
pub fn logo(radius: f32, grey: bool) -> AnyElement {
    thread_local! {
        static LOGOS: std::cell::RefCell<HashMap<(u32, bool), Arc<RenderImage>>> =
            std::cell::RefCell::default();
    }
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let edge = (f32::from(bounds.size.width) * window.scale_factor()).round() as u32;
            let logo = LOGOS.with_borrow_mut(|logos| {
                if let Some(logo) = logos.get(&(edge, grey)) {
                    return Some(logo.clone());
                }
                let mut image = decode(&Files::get("images/logo.png")?.data, edge)?;
                if grey {
                    paint::tone(&mut image, 0., 1.);
                }
                let logo = paint::to_render_image(image);
                logos.insert((edge, grey), logo.clone());
                Some(logo)
            });
            if let Some(logo) = logo {
                paint::paint_cover(&logo, bounds, radius, window);
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
    .into_any_element()
}

/// Like [`picture`], but keeps what is 30% down in view: `center 30% / cover`.
pub fn banner(url: &str, radius: f32) -> AnyElement {
    let url = url.to_string();
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            let Some(image) = get(&url, Look::Plain(1024), window, cx) else {
                return;
            };
            let own = image.size(0);
            let (w, h) = (own.width.0.max(1) as f32, own.height.0.max(1) as f32);
            let (width, height) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
            let scale = (width / w).max(height / h);
            let whole = gpui::Bounds::new(
                bounds.origin
                    + gpui::point(
                        px((width - w * scale) * 0.5),
                        px((height - h * scale) * 0.3),
                    ),
                gpui::size(px(w * scale), px(h * scale)),
            );
            let corners = gpui::Corners::all(px(radius));
            let _ = window.paint_image(bounds, whole, corners, image, 0, false);
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
    .into_any_element()
}

pub fn shade(url: &str) -> AnyElement {
    let inner = element(url, 0., |_| Look::Shade);
    gpui::div()
        .absolute()
        .inset(px(-24.))
        .child(inner)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_shrink_to_their_shorter_edge() {
        let mut bytes = std::io::Cursor::new(Vec::new());
        RgbaImage::new(400, 200)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        let small = decode(bytes.get_ref(), 50).unwrap();
        assert_eq!(small.dimensions(), (100, 50));
        assert_eq!(
            decode(bytes.get_ref(), 500).unwrap().dimensions(),
            (400, 200)
        );
        assert!(decode(b"no picture", 50).is_none());
    }
}
