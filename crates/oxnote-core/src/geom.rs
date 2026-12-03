//! Geometry. All lengths in oxnote are typographic points (1/72 inch) stored as `f32`; the page origin is the
//! top-left corner, x grows to the right and y grows downwards. Pages are unbounded in both directions.

use serde::{Deserialize, Serialize};

/// Points per inch.
pub const PT_PER_INCH: f32 = 72.0;
/// Points per millimetre.
pub const PT_PER_MM: f32 = PT_PER_INCH / 25.4;

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Point {
  pub x: f32,
  pub y: f32,
}

impl Point {
  pub const ZERO: Point = Point { x: 0.0, y: 0.0 };

  pub fn new(x: f32, y: f32) -> Self {
    Self { x, y }
  }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Size {
  pub width: f32,
  pub height: f32,
}

impl Size {
  pub fn new(width: f32, height: f32) -> Self {
    Self { width, height }
  }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Rect {
  pub origin: Point,
  pub size: Size,
}

impl Rect {
  pub fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
    Self {
      origin: Point::new(x, y),
      size: Size::new(width, height),
    }
  }

  pub fn right(&self) -> f32 {
    self.origin.x + self.size.width
  }

  pub fn bottom(&self) -> f32 {
    self.origin.y + self.size.height
  }

  /// Smallest rectangle containing all `points`, `None` for an empty iterator.
  pub fn bounding(points: impl IntoIterator<Item = Point>) -> Option<Rect> {
    let mut it = points.into_iter();
    let first = it.next()?;
    let (mut x0, mut y0, mut x1, mut y1) = (first.x, first.y, first.x, first.y);
    for p in it {
      x0 = x0.min(p.x);
      y0 = y0.min(p.y);
      x1 = x1.max(p.x);
      y1 = y1.max(p.y);
    }
    Some(Rect::new(x0, y0, x1 - x0, y1 - y0))
  }

  pub fn union(&self, other: &Rect) -> Rect {
    let x0 = self.origin.x.min(other.origin.x);
    let y0 = self.origin.y.min(other.origin.y);
    Rect::new(
      x0,
      y0,
      self.right().max(other.right()) - x0,
      self.bottom().max(other.bottom()) - y0,
    )
  }
}

/// sRGB colour with straight alpha.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Color {
  pub r: u8,
  pub g: u8,
  pub b: u8,
  pub a: u8,
}

impl Color {
  pub const BLACK: Color = Color::rgb(0, 0, 0);

  pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
    Self { r, g, b, a: 255 }
  }

  pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
    Self { r, g, b, a }
  }

  /// `#rrggbb`, alpha ignored.
  pub fn hex_rgb(&self) -> String {
    format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
  }

  pub fn opacity(&self) -> f32 {
    self.a as f32 / 255.0
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn bounding_rect() {
    let r = Rect::bounding([Point::new(3.0, 4.0), Point::new(-1.0, 10.0), Point::new(2.0, 0.0)]).unwrap();
    assert_eq!(r, Rect::new(-1.0, 0.0, 4.0, 10.0));
    assert!(Rect::bounding([]).is_none());
  }

  #[test]
  fn color_hex() {
    assert_eq!(Color::rgb(255, 0, 16).hex_rgb(), "#ff0010");
  }
}
