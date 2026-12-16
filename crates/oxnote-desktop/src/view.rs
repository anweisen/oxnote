//! How the desktop fits a page into the canvas.

use oxnote_canvas::View;
use oxnote_canvas::nav::MIN_ZOOM;
use oxnote_core::{Point, Rect};

/// Margin around the content when fitting, in points.
const FIT_MARGIN: f32 = 24.0;

/// Fits the content width into the view's width, top-aligned. Narrow content stays at zoom 1 instead of being blown
/// up; no content shows the page origin at zoom 1.
pub fn fit_width(view: &mut View, bounds: Option<Rect>) {
  let Some(b) = bounds else {
    view.zoom = 1.0;
    view.origin = Point::new(-FIT_MARGIN, -FIT_MARGIN);
    return;
  };
  let content_w = b.size.width.max(1.0) + 2.0 * FIT_MARGIN;
  view.zoom = (view.size_px.0 as f32 / (content_w * view.scale)).clamp(MIN_ZOOM, 1.0);
  view.origin = Point::new(b.origin.x - FIT_MARGIN, b.origin.y - FIT_MARGIN);
}

#[cfg(test)]
mod tests {
  use super::*;

  fn view(width: u32) -> View {
    View {
      scale: 1.0,
      ..View::new((width, 400), 1.0)
    }
  }

  #[test]
  fn fit_width_fills_the_viewport() {
    let mut v = view(500);
    fit_width(&mut v, Some(Rect::new(100.0, 50.0, 952.0, 400.0)));
    assert!((v.zoom - 0.5).abs() < 1e-6);
    assert_eq!(v.origin, Point::new(76.0, 26.0));
    // narrow content is not enlarged
    let mut v = view(800);
    fit_width(&mut v, Some(Rect::new(0.0, 0.0, 10.0, 10.0)));
    assert_eq!(v.zoom, 1.0);
    let mut v = view(800);
    v.zoom = 3.0;
    fit_width(&mut v, None);
    assert_eq!((v.zoom, v.origin), (1.0, Point::new(-24.0, -24.0)));
  }
}
