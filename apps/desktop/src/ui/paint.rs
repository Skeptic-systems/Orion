//! What GPUI cannot paint by itself: gradients of many colours, blurred
//! pictures and the scenes behind the skins. They are computed as images.

use crate::ui::theme::{Fill, Gradient};
use gpui::{
    AnyElement, App, Bounds, Corners, Hsla, IntoElement, Pixels, RenderImage, Rgba, Styled, Window,
    canvas, fill, point, px, size,
};
use image::{Frame, RgbaImage};
use smallvec::smallvec;
use std::cell::RefCell;
use std::sync::Arc;

/// GPUI takes images as blue, green, red, alpha.
pub fn to_render_image(mut image: RgbaImage) -> Arc<RenderImage> {
    for pixel in image.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Arc::new(RenderImage::new(smallvec![Frame::new(image)]))
}

fn bytes(color: Rgba) -> image::Rgba<u8> {
    image::Rgba([color.r, color.g, color.b, color.a].map(|value| (value * 255.).round() as u8))
}

/// How far along a CSS gradient a point lies, for a box of this size.
fn along(angle: f32, width: f32, height: f32, x: f32, y: f32) -> f32 {
    let (sin, cos) = angle.to_radians().sin_cos();
    let length = (width * sin).abs() + (height * cos).abs();
    ((x - width / 2.) * sin - (y - height / 2.) * cos) / length.max(0.001) + 0.5
}

fn gradient_image(gradient: &Gradient, width: u32, height: u32) -> Arc<RenderImage> {
    // Straight ones look the same at any size across them.
    let (columns, rows) = match gradient.angle {
        90. | 270. => (256, 1),
        0. | 180. => (1, 256),
        _ => (width.clamp(1, 512), height.clamp(1, 512)),
    };
    let (w, h) = (columns as f32, rows as f32);
    // The angle belongs to the box as shown, not to the shrunken image.
    let (sx, sy) = (width as f32 / w, height as f32 / h);
    to_render_image(RgbaImage::from_fn(columns, rows, |x, y| {
        let (x, y) = ((x as f32 + 0.5) * sx, (y as f32 + 0.5) * sy);
        bytes(gradient.at(along(gradient.angle, width as f32, height as f32, x, y)))
    }))
}

type Cached = (Arc<Gradient>, u32, u32, Arc<RenderImage>);

thread_local! {
    static GRADIENTS: RefCell<Vec<Cached>> = const { RefCell::new(Vec::new()) };
}

pub fn paint_fill(
    what: &Fill,
    bounds: Bounds<Pixels>,
    radius: f32,
    window: &mut Window,
    cx: &mut App,
) {
    if let Some(background) = what.background() {
        window.paint_quad(fill(bounds, background).corner_radii(px(radius)));
        return;
    }
    let Fill::Gradient(gradient) = what else {
        return;
    };
    // Quads are put on whole pixels, pictures are not and would look soft.
    let whole = |length: Pixels| {
        let scale = window.scale_factor();
        px((f32::from(length) * scale).round() / scale)
    };
    let bounds = Bounds::from_corners(
        point(whole(bounds.left()), whole(bounds.top())),
        point(whole(bounds.right()), whole(bounds.bottom())),
    );
    // In steps, so that a window being resized does not compute one per frame.
    let step = |length: Pixels| ((f32::from(length) / 16.).ceil() as u32 * 16).max(1);
    let (width, height) = match gradient.angle {
        angle if angle % 90. == 0. => (1, 1),
        _ => (step(bounds.size.width), step(bounds.size.height)),
    };
    let image = GRADIENTS.with_borrow_mut(|cache| {
        if let Some(found) = cache
            .iter()
            .find(|entry| entry.0 == *gradient && (entry.1, entry.2) == (width, height))
        {
            return found.3.clone();
        }
        if cache.len() >= 24 {
            let (.., old) = cache.remove(0);
            cx.drop_image(old, Some(window));
        }
        let image = gradient_image(gradient, width, height);
        cache.push((gradient.clone(), width, height, image.clone()));
        image
    });
    let _ = window.paint_image(bounds, bounds, Corners::all(px(radius)), image, 0, false);
}

/// A layer filling its parent, which has to be `relative`.
pub fn layer(what: &Fill, radius: f32) -> AnyElement {
    let what = what.clone();
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| paint_fill(&what, bounds, radius, window, cx),
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
    .into_any_element()
}

/// Paints `image` over `bounds` like `object-fit: cover`.
pub fn paint_cover(
    image: &Arc<RenderImage>,
    bounds: Bounds<Pixels>,
    radius: f32,
    window: &mut Window,
) {
    let own = image.size(0);
    let (w, h) = (own.width.0.max(1) as f32, own.height.0.max(1) as f32);
    let scale = (f32::from(bounds.size.width) / w).max(f32::from(bounds.size.height) / h);
    let whole = Bounds::centered_at(bounds.center(), size(px(w * scale), px(h * scale)));
    let _ = window.paint_image(
        bounds,
        whole,
        Corners::all(px(radius)),
        image.clone(),
        0,
        false,
    );
}

// Working on pixels -------------------------------------------------------------

/// CSS's `saturate()` and `brightness()`.
pub fn tone(image: &mut RgbaImage, saturation: f32, brightness: f32) {
    for pixel in image.pixels_mut() {
        let [r, g, b] = [0, 1, 2].map(|i| f32::from(pixel.0[i]));
        let grey = 0.213 * r + 0.715 * g + 0.072 * b;
        for (i, value) in [r, g, b].into_iter().enumerate() {
            pixel.0[i] = ((grey + (value - grey) * saturation) * brightness)
                .round()
                .clamp(0., 255.) as u8;
        }
    }
}

/// Lays `over`, with its alpha times `opacity`, on what is there.
pub fn blend(under: &mut image::Rgba<u8>, over: Rgba, opacity: f32) {
    let alpha = over.a * opacity;
    if alpha <= 0. {
        return;
    }
    for (channel, value) in under.0[..3].iter_mut().zip([over.r, over.g, over.b]) {
        *channel = (value * 255. * alpha + f32::from(*channel) * (1. - alpha)).round() as u8;
    }
    under.0[3] = (255. * alpha + f32::from(under.0[3]) * (1. - alpha)).round() as u8;
}

/// `radial-gradient(rx ry at x y, color, transparent end)`, all in shares of
/// the image.
pub struct Glow {
    pub radius: (f32, f32),
    pub at: (f32, f32),
    pub color: Hsla,
    pub end: f32,
}

impl Glow {
    pub fn paint(&self, image: &mut RgbaImage) {
        let (w, h) = (image.width() as f32, image.height() as f32);
        let color = Rgba::from(self.color);
        for (x, y, pixel) in image.enumerate_pixels_mut() {
            let dx = ((x as f32 + 0.5) / w - self.at.0) / self.radius.0;
            let dy = ((y as f32 + 0.5) / h - self.at.1) / self.radius.1;
            let share = 1. - dx.hypot(dy) / self.end;
            blend(pixel, color, share.clamp(0., 1.));
        }
    }
}

pub fn paint_gradient(image: &mut RgbaImage, gradient: &Gradient) {
    let (w, h) = (image.width() as f32, image.height() as f32);
    for (x, y, pixel) in image.enumerate_pixels_mut() {
        let at = along(gradient.angle, w, h, x as f32 + 0.5, y as f32 + 0.5);
        blend(pixel, gradient.at(at), 1.);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme::black;

    #[test]
    fn gradients_run_in_their_direction() {
        assert!((along(90., 100., 20., 100., 10.) - 1.).abs() < 0.001);
        assert!((along(180., 100., 20., 50., 0.)).abs() < 0.001);
        assert!((along(0., 100., 20., 50., 0.) - 1.).abs() < 0.001);
    }

    #[test]
    fn a_glow_fades_out() {
        let mut image = RgbaImage::from_pixel(11, 11, image::Rgba([255; 4]));
        Glow {
            radius: (0.4, 0.4),
            at: (0.5, 0.5),
            color: black(1.),
            end: 1.,
        }
        .paint(&mut image);
        assert!(image.get_pixel(5, 5).0[0] < 10);
        assert_eq!(image.get_pixel(0, 0).0[0], 255);
    }
}
