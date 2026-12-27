//! What stays in sight while the content around it scrolls, like CSS's
//! `position: sticky`.
//!
//! The shift is worked out while the frame is laid out, never while it is
//! rendered: by then GPUI has not yet stopped a scroll that went past the end,
//! and whatever follows such an offset lands too low.

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, LayoutId,
    Pixels, ScrollHandle, Style, Window, point, px,
};

pub struct Sticky {
    child: AnyElement,
    scroll: ScrollHandle,
    inset: f32,
    bounded: bool,
}

/// Keeps `child` at least `inset` below the top edge of the box that `scroll`
/// moves. The child takes the same space as without this.
pub fn sticky(scroll: &ScrollHandle, inset: f32, child: impl IntoElement) -> Sticky {
    Sticky {
        child: child.into_any_element(),
        scroll: scroll.clone(),
        inset,
        bounded: false,
    }
}

impl Sticky {
    /// As tall as the row it is in, and never leaving it.
    pub fn within_row(mut self) -> Self {
        self.bounded = true;
        self
    }
}

/// How far down something at `top` has to go to be at `line`, with `room` to go.
fn shift(top: f32, line: f32, room: f32) -> f32 {
    (line - top).min(room).max(0.)
}

/// Where the content is, with a scroll past the end stopped there. For what
/// has to know while rendering; positions belong in [`sticky`].
pub fn offset(scroll: &ScrollHandle) -> f32 {
    f32::from(scroll.offset().y)
        .max(-f32::from(scroll.max_offset().y))
        .min(0.)
}

impl Element for Sticky {
    type RequestLayoutState = LayoutId;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, LayoutId) {
        let child = self.child.request_layout(window, cx);
        let mut style = Style {
            flex_shrink: 0.,
            ..Default::default()
        };
        if self.bounded {
            style.align_self = Some(gpui::AlignItems::Stretch);
        }
        (window.request_layout(style, [child], cx), child)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        child: &mut LayoutId,
        window: &mut Window,
        cx: &mut App,
    ) {
        let place = window.layout_bounds(*child);
        let room = if self.bounded {
            bounds.bottom() - place.bottom()
        } else {
            Pixels::MAX
        };
        let line = f32::from(self.scroll.bounds().top()) + self.inset;
        let down = shift(f32::from(place.top()), line, f32::from(room));
        window.with_element_offset(point(px(0.), px(down)), |window| {
            self.child.prepaint(window, cx);
        });
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut LayoutId,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::shift;

    #[test]
    fn it_moves_only_once_past_the_line_and_stays_in_its_row() {
        assert_eq!(shift(46., 30., f32::MAX), 0.);
        assert_eq!(shift(-500., 30., f32::MAX), 530.);
        assert_eq!(shift(-500., 30., 200.), 200.);
        assert_eq!(shift(-500., 30., -5.), 0.);
    }
}
