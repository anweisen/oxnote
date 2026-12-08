use oxnote_core::{Color, Point, Rect};

/// Physical pixels per point at display scale 1 (96 dpi screens, 72 points per inch).
pub const PX_PER_PT: f32 = 96.0 / 72.0;

/// What part of a page is shown and how large: a target of `size_px` physical pixels showing the page from
/// `origin` at `scale * zoom` pixels per point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
  pub size_px: (u32, u32),
  /// Physical pixels per point at zoom 1 (display scale * 96/72).
  pub scale: f32,
  pub zoom: f32,
  /// Page point shown at the top-left corner.
  pub origin: Point,
  pub background: Color,
}

impl View {
  /// A view of `size_px` pixels at zoom 1 with the page origin at the top-left corner, on white.
  pub fn new(size_px: (u32, u32), display_scale: f32) -> Self {
    Self {
      size_px,
      scale: display_scale * PX_PER_PT,
      zoom: 1.0,
      origin: Point::ZERO,
      background: Color::rgb(255, 255, 255),
    }
  }

  /// Pixels per page point.
  pub fn px_per_pt(&self) -> f32 {
    self.scale * self.zoom
  }

  /// Page point to target pixel.
  pub fn to_px(&self, p: Point) -> Point {
    let k = self.px_per_pt();
    Point::new((p.x - self.origin.x) * k, (p.y - self.origin.y) * k)
  }

  /// Target pixel to page point.
  pub fn to_page(&self, px: Point) -> Point {
    let k = self.px_per_pt();
    Point::new(px.x / k + self.origin.x, px.y / k + self.origin.y)
  }

  /// The page area that is visible, in points.
  pub fn visible(&self) -> Rect {
    let k = self.px_per_pt();
    Rect {
      origin: self.origin,
      size: oxnote_core::Size::new(self.size_px.0 as f32 / k, self.size_px.1 as f32 / k),
    }
  }

  /// Zoom by `factor` keeping the page point under pixel `anchor_px` in place.
  pub fn zoom_at(&mut self, factor: f32, anchor_px: Point) {
    let fixed = self.to_page(anchor_px);
    self.zoom *= factor;
    let k = self.px_per_pt();
    self.origin = Point::new(fixed.x - anchor_px.x / k, fixed.y - anchor_px.y / k);
  }

  /// Move the content by `dx_px`, `dy_px` pixels (a drag to the right shows content further left).
  pub fn pan_px(&mut self, dx_px: f32, dy_px: f32) {
    let k = self.px_per_pt();
    self.origin.x -= dx_px / k;
    self.origin.y -= dy_px / k;
  }

  /// Zoom and origin so that `bounds` fills the width with `margin_pt` on each side, top aligned.
  pub fn fit_width(&mut self, bounds: Rect, margin_pt: f32) {
    let width = bounds.size.width + 2.0 * margin_pt;
    if width > 0.0 && self.size_px.0 > 0 {
      self.zoom = self.size_px.0 as f32 / (width * self.scale);
    }
    self.origin = Point::new(bounds.origin.x - margin_pt, bounds.origin.y - margin_pt);
  }

  /// How a page opens, like OneNote: zoom 1 with the page origin at the top-left corner (see [`start_origin`]).
  pub fn show_start(&mut self, bounds: Option<Rect>) {
    self.zoom = 1.0;
    self.origin = start_origin(bounds);
  }
}

/// The page point a page opens with at its top-left corner: the page origin, moved up or left to content that lies
/// above or left of it.
pub fn start_origin(bounds: Option<Rect>) -> Point {
  bounds.map_or(Point::ZERO, |b| Point::new(b.origin.x.min(0.0), b.origin.y.min(0.0)))
}

#[cfg(test)]
mod tests {
  use super::*;

  fn close(a: Point, b: Point) -> bool {
    (a.x - b.x).abs() < 1e-3 && (a.y - b.y).abs() < 1e-3
  }

  #[test]
  fn transform_round_trip() {
    let mut v = View::new((800, 600), 1.5);
    v.zoom = 2.0;
    v.origin = Point::new(-10.0, 40.0);
    assert!((v.px_per_pt() - 4.0).abs() < 1e-6);
    let p = Point::new(15.0, 50.0);
    assert!(close(v.to_px(p), Point::new(100.0, 40.0)));
    assert!(close(v.to_page(v.to_px(p)), p));
    let vis = v.visible();
    assert!(close(vis.origin, v.origin));
    assert!((vis.size.width - 200.0).abs() < 1e-3);
  }

  #[test]
  fn zoom_keeps_anchor() {
    let mut v = View::new((400, 400), 1.0);
    let anchor = Point::new(120.0, 80.0);
    let before = v.to_page(anchor);
    v.zoom_at(2.5, anchor);
    assert!(close(v.to_page(anchor), before));
    v.pan_px(30.0, -10.0);
    assert!(close(v.to_px(before), Point::new(150.0, 70.0)));
  }

  #[test]
  fn fit_width_fills_target() {
    let mut v = View::new((1000, 500), 1.0);
    v.fit_width(Rect::new(100.0, 50.0, 480.0, 900.0), 10.0);
    assert!(close(v.to_px(Point::new(90.0, 40.0)), Point::ZERO));
    assert!((v.to_px(Point::new(590.0, 0.0)).x - 1000.0).abs() < 1e-2);
  }

  #[test]
  fn pages_open_at_100_percent_from_the_page_origin() {
    let mut v = View::new((1000, 500), 1.25);
    v.zoom = 0.4;
    v.origin = Point::new(80.0, 30.0);
    v.show_start(Some(Rect::new(26.0, 15.6, 1300.0, 900.0)));
    assert_eq!((v.zoom, v.origin), (1.0, Point::ZERO));
    // content above or left of the origin stays in view
    v.show_start(Some(Rect::new(-50.0, 10.0, 100.0, 100.0)));
    assert_eq!(v.origin, Point::new(-50.0, 0.0));
    v.show_start(None);
    assert_eq!((v.zoom, v.origin), (1.0, Point::ZERO));
  }
}
