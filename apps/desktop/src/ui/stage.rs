//! Where the music video shows. It plays in a window of its own behind the
//! main one, so the main window leaves a hole for it: what is painted there is
//! left out while the video has a frame to show.

use crate::ui::native;
use crate::ui::paint::paint_fill;
use crate::ui::theme::Fill;
use crate::video::{self, Stage, VISIBLE};
use crate::webhost::VideoPlacement;
use gpui::prelude::*;
use gpui::{Bounds, ContentMask, Pixels, Window, canvas, fill, point, px};
use std::cell::Cell;

thread_local! {
    static HOLE: Cell<Option<Bounds<Pixels>>> = const { Cell::new(None) };
    static STAGED: Cell<Option<Stage>> = const { Cell::new(None) };
    static SEEN: Cell<bool> = const { Cell::new(false) };
}

/// Fills its `relative` parent with the video.
pub fn slot(low: bool) -> impl IntoElement {
    canvas(
        move |bounds, window, _| {
            let scale = window.scale_factor();
            let pixel = |length: Pixels| (f32::from(length) * scale).round() as i32;
            let stage = Stage {
                placement: VideoPlacement {
                    window: native::handle(window),
                    x: pixel(bounds.left()),
                    y: pixel(bounds.top()),
                    width: pixel(bounds.size.width),
                    height: pixel(bounds.size.height),
                },
                low,
                seen: true,
            };
            SEEN.set(true);
            STAGED.set(Some(stage));
            video::set_stage(Some(stage));
            let shown = bounds.intersect(&window.content_mask().bounds);
            let open = *VISIBLE.read() && shown.size.width > px(0.) && shown.size.height > px(0.);
            HOLE.set(open.then_some(shown));
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// The first child of the main window's root.
pub fn begin() -> impl IntoElement {
    canvas(
        |_, _, _| {
            SEEN.set(false);
            HOLE.set(None);
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size(px(0.))
}

/// The last child of the main window's root: without a slot the video ends.
pub fn end() -> impl IntoElement {
    canvas(
        |_, _, _| {
            if !SEEN.get() && STAGED.take().is_some() {
                video::set_stage(None);
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size(px(0.))
}

/// Stops decoding while nobody can see the window.
pub fn set_seen(seen: bool) {
    if let Some(stage) = STAGED.get().filter(|stage| stage.seen != seen) {
        let stage = Stage { seen, ..stage };
        STAGED.set(Some(stage));
        video::set_stage(Some(stage));
    }
}

/// Runs `paint` for all of `bounds` but the hole.
pub fn around(bounds: Bounds<Pixels>, window: &mut Window, mut paint: impl FnMut(&mut Window)) {
    let Some(hole) = HOLE.get().map(|hole| hole.intersect(&bounds)) else {
        return paint(window);
    };
    if hole.size.width <= px(0.) || hole.size.height <= px(0.) {
        return paint(window);
    }
    let corners =
        |left, top, right, bottom| Bounds::from_corners(point(left, top), point(right, bottom));
    for part in [
        corners(bounds.left(), bounds.top(), bounds.right(), hole.top()),
        corners(
            bounds.left(),
            hole.bottom(),
            bounds.right(),
            bounds.bottom(),
        ),
        corners(bounds.left(), hole.top(), hole.left(), hole.bottom()),
        corners(hole.right(), hole.top(), bounds.right(), hole.bottom()),
    ] {
        if part.size.width > px(0.) && part.size.height > px(0.) {
            window.with_content_mask(
                Some(ContentMask {
                    bounds: part,
                    ..Default::default()
                }),
                &mut paint,
            );
        }
    }
}

/// A background that leaves the video's place open.
pub fn ground(what: Fill) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            around(bounds, window, |window| {
                paint_fill(&what, bounds, 0., window, cx)
            });
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// Rounds the hole's corners off with the colours around them, clockwise from
/// the top left.
pub fn round_off(radius: f32, colors: [gpui::Hsla; 4]) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            if HOLE.get().is_none() || radius <= 0. {
                return;
            }
            let (left, right) = (bounds.left(), bounds.right());
            let (top, bottom) = (bounds.top(), bounds.bottom());
            let edge = px(radius);
            let places = [
                point(left, top),
                point(right - edge, top),
                point(right - edge, bottom - edge),
                point(left, bottom - edge),
            ];
            for (at, color) in places.into_iter().zip(colors) {
                if color.a < 1. {
                    continue;
                }
                let ring = fill(bounds.dilate(edge), gpui::transparent_black())
                    .corner_radii(px(2. * radius))
                    .border_widths(edge)
                    .border_color(color);
                let corner = Bounds::new(at, gpui::size(edge, edge));
                let mask = ContentMask {
                    bounds: corner,
                    ..Default::default()
                };
                window.with_content_mask(Some(mask), |window| window.paint_quad(ring));
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}
