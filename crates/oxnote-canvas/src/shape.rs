//! Shape instances: line segments with round caps (ink, rules, dots) and filled rectangles, in page points.

use bytemuck::{Pod, Zeroable};
use oxnote_core::{Color, InkContent, InkTool, Point, Rect, Stroke};

pub const KIND_CAPSULE: u32 = 0;
pub const KIND_BOX: u32 = 1;

/// Opacity of highlighter ink (times the stroke colour's own alpha).
pub const HIGHLIGHTER_OPACITY: f32 = 0.45;
/// Width factor at pressure 0; pressure 1 draws the nominal width.
pub const MIN_PRESSURE_WIDTH: f32 = 0.2;

/// One GPU instance. A capsule runs from `a` (radius `ra`) to `b` (radius `rb`) with round ends; a box is the
/// rectangle around the segment `a`..`b` with half-height `ra` and flat ends.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Pod, Zeroable)]
pub struct Shape {
  pub a: [f32; 2],
  pub b: [f32; 2],
  pub ra: f32,
  pub rb: f32,
  pub kind: u32,
  pub _pad: u32,
  /// Straight-alpha sRGB, 0..1.
  pub color: [f32; 4],
}

pub fn rgba(c: Color) -> [f32; 4] {
  [c.r as f32 / 255.0, c.g as f32 / 255.0, c.b as f32 / 255.0, c.opacity()]
}

impl Shape {
  pub fn segment(a: Point, b: Point, width: f32, color: [f32; 4]) -> Self {
    Self::tapered(a, b, width * 0.5, width * 0.5, color)
  }

  pub fn tapered(a: Point, b: Point, ra: f32, rb: f32, color: [f32; 4]) -> Self {
    Self {
      a: [a.x, a.y],
      b: [b.x, b.y],
      ra,
      rb,
      kind: KIND_CAPSULE,
      _pad: 0,
      color,
    }
  }

  pub fn dot(c: Point, radius: f32, color: [f32; 4]) -> Self {
    Self::tapered(c, c, radius, radius, color)
  }

  pub fn rect(r: Rect, color: [f32; 4]) -> Self {
    let y = r.origin.y + r.size.height * 0.5;
    let h = r.size.height * 0.5;
    Self {
      a: [r.origin.x, y],
      b: [r.right(), y],
      ra: h,
      rb: h,
      kind: KIND_BOX,
      _pad: 0,
      color,
    }
  }

  /// Outline of `r` drawn with lines of `width`, centred on the edges.
  pub fn outline(r: Rect, width: f32, color: [f32; 4], out: &mut Vec<Shape>) {
    let (x0, y0, x1, y1) = (r.origin.x, r.origin.y, r.right(), r.bottom());
    let h = width * 0.5;
    out.push(Shape::rect(Rect::new(x0 - h, y0 - h, x1 - x0 + width, width), color));
    out.push(Shape::rect(Rect::new(x0 - h, y1 - h, x1 - x0 + width, width), color));
    out.push(Shape::rect(Rect::new(x0 - h, y0 + h, width, y1 - y0 - width), color));
    out.push(Shape::rect(Rect::new(x1 - h, y0 + h, width, y1 - y0 - width), color));
  }

  /// Bounding box in points.
  pub fn bounds(&self) -> Rect {
    if self.kind == KIND_BOX {
      let (dx, dy) = (self.b[0] - self.a[0], self.b[1] - self.a[1]);
      let len = (dx * dx + dy * dy).sqrt();
      let (nx, ny) = if len > 0.0 {
        (-dy / len * self.ra, dx / len * self.ra)
      } else {
        (0.0, self.ra)
      };
      let corners = [(self.a, 1.0), (self.a, -1.0), (self.b, 1.0), (self.b, -1.0)]
        .map(|(p, s)| Point::new(p[0] + s * nx, p[1] + s * ny));
      return Rect::bounding(corners).expect("four corners");
    }
    let r = self.ra.max(self.rb);
    let x0 = self.a[0].min(self.b[0]) - r;
    let y0 = self.a[1].min(self.b[1]) - r;
    let x1 = self.a[0].max(self.b[0]) + r;
    let y1 = self.a[1].max(self.b[1]) + r;
    Rect::new(x0, y0, x1 - x0, y1 - y0)
  }
}

/// Radius of a stroke at a point with the given pressure.
pub fn radius(stroke: &Stroke, pressure: Option<f32>) -> f32 {
  let factor = match pressure {
    Some(p) if p.is_finite() => MIN_PRESSURE_WIDTH + (1.0 - MIN_PRESSURE_WIDTH) * p.clamp(0.0, 1.0),
    _ => 1.0,
  };
  (stroke.width.max(0.0) * 0.5 * factor).max(0.01)
}

/// Stroke colour as drawn: highlighters keep their colour but get translucent in the highlighter layer.
pub fn stroke_color(stroke: &Stroke) -> [f32; 4] {
  let mut c = rgba(stroke.color);
  if stroke.tool == InkTool::Highlighter {
    c[3] *= HIGHLIGHTER_OPACITY;
  }
  c
}

/// Expand ink placed at `offset` into segments: highlighter strokes go to `highlighter`, everything else to `ink`.
pub fn expand_ink(content: &InkContent, offset: Point, ink: &mut Vec<Shape>, highlighter: &mut Vec<Shape>) {
  for stroke in &content.strokes {
    let out = if stroke.tool == InkTool::Highlighter {
      &mut *highlighter
    } else {
      &mut *ink
    };
    expand_stroke(stroke, offset, out);
  }
}

pub fn expand_stroke(stroke: &Stroke, offset: Point, out: &mut Vec<Shape>) {
  let color = stroke_color(stroke);
  let pt = |i: usize| {
    let p = stroke.points[i];
    Point::new(p.x + offset.x, p.y + offset.y)
  };
  let finite = stroke.points.iter().all(|p| p.x.is_finite() && p.y.is_finite());
  if !finite {
    return;
  }
  match stroke.points.len() {
    0 => {}
    1 => out.push(Shape::dot(pt(0), radius(stroke, stroke.points[0].pressure), color)),
    n => {
      for i in 1..n {
        out.push(Shape::tapered(
          pt(i - 1),
          pt(i),
          radius(stroke, stroke.points[i - 1].pressure),
          radius(stroke, stroke.points[i].pressure),
          color,
        ));
      }
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use oxnote_core::{InkPoint, StrokeId};

  fn stroke(tool: InkTool, points: Vec<InkPoint>) -> Stroke {
    Stroke {
      id: StrokeId::new(),
      tool,
      color: Color::rgb(255, 0, 0),
      width: 4.0,
      points,
    }
  }

  #[test]
  fn segments_with_pressure() {
    let s = stroke(
      InkTool::Pen,
      vec![
        InkPoint::with_pressure(0.0, 0.0, 0.0),
        InkPoint::with_pressure(10.0, 0.0, 1.0),
        InkPoint::new(20.0, 5.0),
      ],
    );
    let mut out = Vec::new();
    expand_stroke(&s, Point::new(100.0, 200.0), &mut out);
    assert_eq!(out.len(), 2);
    assert_eq!(out[0].a, [100.0, 200.0]);
    assert_eq!(out[0].b, [110.0, 200.0]);
    assert!((out[0].ra - 2.0 * MIN_PRESSURE_WIDTH).abs() < 1e-6);
    assert!((out[0].rb - 2.0).abs() < 1e-6);
    assert!((out[1].rb - 2.0).abs() < 1e-6, "no pressure draws the nominal width");
    assert_eq!(out[0].color, [1.0, 0.0, 0.0, 1.0]);
  }

  #[test]
  fn single_point_is_a_dot_and_nan_is_skipped() {
    let mut out = Vec::new();
    expand_stroke(
      &stroke(InkTool::Pen, vec![InkPoint::new(3.0, 4.0)]),
      Point::ZERO,
      &mut out,
    );
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].a, out[0].b);
    expand_stroke(
      &stroke(
        InkTool::Pen,
        vec![InkPoint::new(f32::NAN, 4.0), InkPoint::new(1.0, 1.0)],
      ),
      Point::ZERO,
      &mut out,
    );
    assert_eq!(out.len(), 1);
  }

  #[test]
  fn highlighter_is_separate_and_translucent() {
    let ink = InkContent {
      strokes: vec![
        stroke(
          InkTool::Highlighter,
          vec![InkPoint::new(0.0, 0.0), InkPoint::new(5.0, 0.0)],
        ),
        stroke(InkTool::Pen, vec![InkPoint::new(0.0, 0.0), InkPoint::new(5.0, 0.0)]),
      ],
    };
    let (mut pen, mut hl) = (Vec::new(), Vec::new());
    expand_ink(&ink, Point::ZERO, &mut pen, &mut hl);
    assert_eq!((pen.len(), hl.len()), (1, 1));
    assert!((hl[0].color[3] - HIGHLIGHTER_OPACITY).abs() < 1e-6);
  }

  #[test]
  fn rect_and_bounds() {
    let r = Shape::rect(Rect::new(10.0, 20.0, 30.0, 4.0), [0.0; 4]);
    assert_eq!((r.a, r.b, r.ra), ([10.0, 22.0], [40.0, 22.0], 2.0));
    assert_eq!(r.bounds(), Rect::new(10.0, 20.0, 30.0, 4.0));
    let b = Shape::segment(Point::new(0.0, 0.0), Point::new(10.0, 0.0), 2.0, [0.0; 4]).bounds();
    assert_eq!(b, Rect::new(-1.0, -1.0, 12.0, 2.0));
  }
}
