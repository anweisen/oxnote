//! Pan and zoom state of the canvas, in page points.

use oxnote_core::{Point, Rect};

pub const MIN_ZOOM: f32 = 0.05;
pub const MAX_ZOOM: f32 = 16.0;
/// Margin around the content when fitting, in points.
const FIT_MARGIN: f32 = 24.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewState {
  pub zoom: f32,
  /// Page point shown at the top-left corner.
  pub origin: Point,
}

impl Default for ViewState {
  fn default() -> Self {
    Self {
      zoom: 1.0,
      origin: Point::new(-FIT_MARGIN, -FIT_MARGIN),
    }
  }
}

impl ViewState {
  /// Fits the content width into a viewport of `viewport_w` physical pixels at `scale` pixels per point (zoom 1),
  /// top-aligned. Narrow content stays at zoom 1 instead of being blown up.
  pub fn fit_width(bounds: Option<Rect>, viewport_w: f32, scale: f32) -> Self {
    let Some(b) = bounds else { return Self::default() };
    let content_w = b.size.width.max(1.0) + 2.0 * FIT_MARGIN;
    let zoom = (viewport_w / (content_w * scale)).clamp(MIN_ZOOM, 1.0);
    Self {
      zoom,
      origin: Point::new(b.origin.x - FIT_MARGIN, b.origin.y - FIT_MARGIN),
    }
  }

  /// How a page opens, like OneNote: zoom 1 with the page origin at the top-left corner.
  pub fn start(bounds: Option<Rect>) -> Self {
    Self {
      zoom: 1.0,
      origin: oxnote_canvas::start_origin(bounds),
    }
  }

  /// Moves the content by `(dx, dy)` physical pixels.
  pub fn pan(&mut self, dx: f32, dy: f32, scale: f32) {
    let k = scale * self.zoom;
    self.origin.x -= dx / k;
    self.origin.y -= dy / k;
  }

  /// Zooms by `factor` keeping the page point under `at` (physical pixels from the canvas corner) in place.
  pub fn zoom_at(&mut self, factor: f32, at: (f32, f32), scale: f32) {
    let new = (self.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
    let before = (at.0 / (scale * self.zoom), at.1 / (scale * self.zoom));
    let after = (at.0 / (scale * new), at.1 / (scale * new));
    self.origin.x += before.0 - after.0;
    self.origin.y += before.1 - after.1;
    self.zoom = new;
  }

  #[cfg(test)]
  pub fn to_page(self, at: (f32, f32), scale: f32) -> Point {
    Point::new(
      self.origin.x + at.0 / (scale * self.zoom),
      self.origin.y + at.1 / (scale * self.zoom),
    )
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn fit_width_fills_the_viewport() {
    let v = ViewState::fit_width(Some(Rect::new(100.0, 50.0, 952.0, 400.0)), 500.0, 1.0);
    assert!((v.zoom - 0.5).abs() < 1e-6);
    assert_eq!(v.origin, Point::new(76.0, 26.0));
    // narrow content is not enlarged
    assert_eq!(
      ViewState::fit_width(Some(Rect::new(0.0, 0.0, 10.0, 10.0)), 800.0, 1.0).zoom,
      1.0
    );
  }

  #[test]
  fn pages_open_at_100_percent() {
    // a page wider than the window still opens at zoom 1, not fitted to the width
    let v = ViewState::start(Some(Rect::new(26.0, 15.6, 1300.0, 900.0)));
    assert_eq!((v.zoom, v.origin), (1.0, Point::ZERO));
    assert_eq!(ViewState::start(None).zoom, 1.0);
  }

  #[test]
  fn zoom_keeps_the_point_under_the_cursor() {
    let mut v = ViewState::default();
    let at = (300.0, 200.0);
    let before = v.to_page(at, 4.0 / 3.0);
    v.zoom_at(2.5, at, 4.0 / 3.0);
    let after = v.to_page(at, 4.0 / 3.0);
    assert!((before.x - after.x).abs() < 1e-3 && (before.y - after.y).abs() < 1e-3);
    v.zoom_at(1e9, at, 1.0);
    assert_eq!(v.zoom, MAX_ZOOM);
  }

  #[test]
  fn pan_moves_by_screen_pixels() {
    let mut v = ViewState {
      zoom: 2.0,
      origin: Point::new(0.0, 0.0),
    };
    v.pan(40.0, -20.0, 1.0);
    assert_eq!(v.origin, Point::new(-20.0, 10.0));
  }
}
