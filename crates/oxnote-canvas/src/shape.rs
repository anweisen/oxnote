//! Shape instances: line segments with round caps (ink, rules, dots) and filled rectangles, in page points.

use bytemuck::{Pod, Zeroable};
use oxnote_core::{Color, InkPoint, InkTool, Point, Rect, Stroke, StrokePoints};
use oxnote_ink::{
  CURVE_TOLERANCE_PT, HIGHLIGHTER_OPACITY, catmull_rom, point_factor, radius, radius_at, segment_bounds,
};

pub const KIND_CAPSULE: u32 = 0;
pub const KIND_BOX: u32 = 1;
/// Flat-ended stroke segment with both ends flat (`Stroke::flat_ends`); axis-aligned ends snap to pixel edges.
pub const KIND_FLAT_BOX: u32 = 2;
/// Multi-segment flat-ended stroke: flat at `a`, round at `b`.
pub const KIND_FLAT_A: u32 = 3;
/// Multi-segment flat-ended stroke: round at `a`, flat at `b`.
pub const KIND_FLAT_B: u32 = 4;

/// `Shape::group` of a segment that continues the previous instance's stroke.
pub const SAME_GROUP: u32 = 0;
/// `Shape::group` of an instance that starts a stroke or stands alone.
pub const NEW_GROUP: u32 = 1;

/// One GPU instance. A capsule runs from `a` (radius `ra`) to `b` (radius `rb`) with round ends; a box is the
/// rectangle around the segment `a`..`b` with half-height `ra` and flat ends.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Pod, Zeroable)]
pub struct Shape {
  pub a: [f32; 2],
  pub b: [f32; 2],
  pub ra: f32,
  pub rb: f32,
  /// [`KIND_CAPSULE`], [`KIND_BOX`], [`KIND_FLAT_BOX`], [`KIND_FLAT_A`] or [`KIND_FLAT_B`]; stroke links go above the
  /// low byte ([`crate::owners::link_strokes`]), stored by `Scene::build` while the page is prepared and by the
  /// renderer when it uploads an overlay.
  pub kind: u32,
  /// [`NEW_GROUP`] or [`SAME_GROUP`]: the instances of one stroke are drawn as one coverage, so pixels where its
  /// segments overlap are not blended twice.
  pub group: u32,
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
      group: NEW_GROUP,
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
      group: NEW_GROUP,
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
    let kind = self.kind & 0xff;
    let flat_a = matches!(kind, KIND_BOX | KIND_FLAT_BOX | KIND_FLAT_A);
    let flat_b = matches!(kind, KIND_BOX | KIND_FLAT_BOX | KIND_FLAT_B);
    let [x0, y0, x1, y1] = segment_bounds(self.a, self.b, self.ra, self.rb, flat_a, flat_b);
    Rect::new(x0, y0, x1 - x0, y1 - y0)
  }
}

/// Stroke colour as drawn: highlighters keep their colour but get translucent in the highlighter layer.
pub fn stroke_color(stroke: &Stroke) -> [f32; 4] {
  let mut c = rgba(stroke.color);
  if stroke.tool == InkTool::Highlighter {
    c[3] *= HIGHLIGHTER_OPACITY;
  }
  c
}

/// A stroke's drawn polyline without copying plain strokes into `Vec<InkPoint>`.
#[derive(Clone, Copy)]
pub(crate) enum StrokePolyline<'a> {
  Stored(&'a StrokePoints),
  Slice(&'a [InkPoint]),
}

/// The polyline `stroke` draws: its stored points directly, or for fit-to-curve strokes the curve through them
/// (built in `buf`); empty when a coordinate is not finite.
pub(crate) fn stroke_polyline<'a>(stroke: &'a Stroke, buf: &'a mut Vec<InkPoint>) -> StrokePolyline<'a> {
  buf.clear();
  if !stroke.points.xy().iter().all(|&[x, y]| x.is_finite() && y.is_finite()) {
    return StrokePolyline::Slice(&[]);
  }
  if stroke.fit_to_curve {
    catmull_rom(&stroke.points, CURVE_TOLERANCE_PT, buf);
    StrokePolyline::Slice(buf)
  } else {
    StrokePolyline::Stored(&stroke.points)
  }
}

/// Appends the capsules of `stroke` moved by `offset`; fit-to-curve strokes follow their curve.
pub fn expand_stroke(stroke: &Stroke, offset: Point, out: &mut Vec<Shape>) {
  let mut curve = Vec::new();
  let poly = stroke_polyline(stroke, &mut curve);
  expand_polyline(stroke, poly, offset, out);
}

/// Appends the capsules along `points` moved by `offset`: one dot for a single point.
pub(crate) fn expand_polyline(stroke: &Stroke, points: StrokePolyline<'_>, offset: Point, out: &mut Vec<Shape>) {
  match points {
    StrokePolyline::Stored(pts) => expand_stored(stroke, pts, offset, out),
    StrokePolyline::Slice(pts) => expand_points(stroke, pts, offset, out),
  }
}

fn segment_kind(flat_ends: bool, i: usize, n: usize) -> u32 {
  if !flat_ends {
    KIND_CAPSULE
  } else if n <= 2 {
    KIND_FLAT_BOX
  } else if i == 1 {
    KIND_FLAT_A
  } else if i == n - 1 {
    KIND_FLAT_B
  } else {
    KIND_CAPSULE
  }
}

fn expand_stored(stroke: &Stroke, points: &StrokePoints, offset: Point, out: &mut Vec<Shape>) {
  let color = stroke_color(stroke);
  let xy = points.xy();
  let pt = |i: usize| Point::new(xy[i][0] + offset.x, xy[i][1] + offset.y);
  match xy.len() {
    0 => {}
    1 => {
      let mut s = Shape::dot(pt(0), radius_at(stroke.width, points, 0), color);
      if stroke.flat_ends {
        s.kind = KIND_FLAT_BOX;
      }
      out.push(s);
    }
    n => {
      for i in 1..n {
        let mut s = Shape::tapered(
          pt(i - 1),
          pt(i),
          radius_at(stroke.width, points, i - 1),
          radius_at(stroke.width, points, i),
          color,
        );
        s.kind = segment_kind(stroke.flat_ends, i, n);
        if i > 1 {
          s.group = SAME_GROUP;
        }
        out.push(s);
      }
    }
  }
}

/// Appends the capsules along `points` (a polyline of `stroke`) moved by `offset`: one dot for a single point.
pub fn expand_points(stroke: &Stroke, points: &[InkPoint], offset: Point, out: &mut Vec<Shape>) {
  let color = stroke_color(stroke);
  let pt = |i: usize| {
    let p = points[i];
    Point::new(p.x + offset.x, p.y + offset.y)
  };
  match points.len() {
    0 => {}
    1 => {
      let mut s = Shape::dot(pt(0), radius(stroke.width, point_factor(&points[0])), color);
      if stroke.flat_ends {
        s.kind = KIND_FLAT_BOX;
      }
      out.push(s);
    }
    n => {
      for i in 1..n {
        let mut s = Shape::tapered(
          pt(i - 1),
          pt(i),
          radius(stroke.width, point_factor(&points[i - 1])),
          radius(stroke.width, point_factor(&points[i])),
          color,
        );
        s.kind = segment_kind(stroke.flat_ends, i, n);
        if i > 1 {
          s.group = SAME_GROUP;
        }
        out.push(s);
      }
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use oxnote_core::StrokeId;
  use oxnote_ink::{PRESSURE_FLOOR, PRESSURE_PEAK};

  fn stroke(tool: InkTool, points: Vec<InkPoint>) -> Stroke {
    Stroke {
      id: StrokeId::new(),
      tool,
      color: Color::rgb(255, 0, 0),
      width: 4.0,
      fit_to_curve: false,
      flat_ends: false,
      points: points.into(),
    }
  }

  #[test]
  fn wide_dot_extent_at_every_level() {
    let samples = [(0., 0.125), (0.125, 0.25), (0., 0.3125), (0., 0.34375), (0.0625, 0.125)];
    let mut s = stroke(
      InkTool::Pen,
      samples
        .map(|(x, p)| InkPoint {
          width_factor: Some(oxnote_ink::pressure_width(p)),
          ..InkPoint::with_pressure(x, 0., p)
        })
        .into(),
    );
    s.width = 9.921;
    s.canonicalize();
    assert!(s.points.iter().all(|p| p.width_factor.is_none()));
    let extent = |discs: Vec<([f32; 2], f32)>| {
      discs
        .into_iter()
        .fold([f32::NEG_INFINITY; 4], |[l, r, t, b], ([x, y], radius)| {
          [
            l.max(radius - x),
            r.max(radius + x),
            t.max(radius - y),
            b.max(radius + y),
          ]
        })
    };
    let raw = extent(samples.map(|(x, p)| ([x, 0.], s.width * (0.25 + 1.5 * p) / 2.)).into());
    let mut levels = crate::scene::StrokeLevels::default();
    levels.motion_tolerance = Some(crate::detail::MOTION_TOLERANCE_PT);
    for fit in [false, true] {
      s.fit_to_curve = fit;
      levels.expand(&s, Point::ZERO, true);
      for (level, shapes) in levels.out.iter().enumerate() {
        let drawn = extent(shapes.iter().flat_map(|s| [(s.a, s.ra), (s.b, s.rb)]).collect());
        assert_eq!(drawn, raw, "fit={fit} level={level}");
      }
    }
  }

  #[test]
  fn wide_dot_hits_match_outer_disc() {
    for x in [0., 0.125] {
      let s = stroke(
        InkTool::Pen,
        vec![InkPoint::new(x, 0.), InkPoint::with_pressure(0., 0., 1.)],
      );
      let mut index = oxnote_ink::StrokeIndex::default();
      index.insert(1, &s, Point::ZERO);
      for (x, expected) in [(3.49, true), (3.51, false)] {
        let p = Point::new(x, 0.);
        let direct = oxnote_ink::stroke_hits_point(&s, Point::ZERO, p, 0.);
        let indexed = !index.hit_point(p, 0.).is_empty();
        assert_eq!((direct, indexed), (expected, expected));
      }
    }
  }

  #[test]
  fn stored_width_matches_canvas_and_both_hit_paths() {
    let point = InkPoint {
      width_factor: Some(3.),
      ..InkPoint::with_pressure(0., 0., 0.)
    };
    let s = stroke(InkTool::Pen, vec![point]);
    let mut out = Vec::new();
    expand_stroke(&s, Point::ZERO, &mut out);
    assert_eq!(out[0].ra, 6.);
    let mut index = oxnote_ink::StrokeIndex::default();
    index.insert(1, &s, Point::ZERO);
    for (x, expected) in [(5.9, true), (6.1, false)] {
      let p = Point::new(x, 0.);
      assert_eq!(oxnote_ink::stroke_hits_point(&s, Point::ZERO, p, 0.), expected);
      assert_eq!(!index.hit_point(p, 0.).is_empty(), expected);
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
    assert!((out[0].ra - 2.0 * PRESSURE_FLOOR).abs() < 1e-6);
    assert!((out[0].rb - 2.0 * PRESSURE_PEAK).abs() < 1e-6);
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

  /// Oracle W2: OneNote's dots follow the stroke curve, diameter = width x (0.25 + 1.5 p), here at the median peak
  /// pressures of light and heavy dots with a thin and a wide pen.
  #[test]
  fn dot_matches_oracle() {
    for (width, p) in [(0.709, 0.167), (0.709, 0.549), (9.921, 0.124), (9.921, 0.327)] {
      let mut s = stroke(InkTool::Pen, vec![InkPoint::with_pressure(1.0, 1.0, p)]);
      s.width = width;
      let mut out = Vec::new();
      expand_stroke(&s, Point::ZERO, &mut out);
      let want = width * (0.25 + 1.5 * p);
      assert!(
        (out[0].ra * 2.0 / want - 1.0).abs() < 0.02,
        "{width} pt, p {p}: {}",
        out[0].ra * 2.0
      );
    }
  }

  #[test]
  fn fit_to_curve_adds_segments_only_with_flag() {
    let points = vec![
      InkPoint::new(0.0, 0.0),
      InkPoint::new(10.0, 10.0),
      InkPoint::new(20.0, 0.0),
      InkPoint::new(30.0, 10.0),
    ];
    let mut plain = Vec::new();
    expand_stroke(&stroke(InkTool::Pen, points.clone()), Point::ZERO, &mut plain);
    assert_eq!(plain.len(), 3);
    let mut curved = Vec::new();
    let mut s = stroke(InkTool::Pen, points.clone());
    s.fit_to_curve = true;
    expand_stroke(&s, Point::new(1.0, 2.0), &mut curved);
    assert!(curved.len() > 3, "{} segments", curved.len());
    assert_eq!(curved[0].a, [1.0, 2.0]);
    assert_eq!(curved.last().unwrap().b, [31.0, 12.0]);
    assert!(curved[1..].iter().all(|s| s.group == SAME_GROUP));
    for w in curved.windows(2) {
      assert_eq!(w[0].b, w[1].a, "segments join");
    }
    let mut two = Vec::new();
    s.points.truncate(2);
    expand_stroke(&s, Point::ZERO, &mut two);
    assert_eq!(two.len(), 1, "two points stay one segment");
  }

  #[test]
  fn highlighter_is_translucent() {
    let points = vec![InkPoint::new(0.0, 0.0), InkPoint::new(5.0, 0.0)];
    let hl = stroke(InkTool::Highlighter, points.clone());
    let pen = stroke(InkTool::Pen, points);
    assert!((stroke_color(&hl)[3] - HIGHLIGHTER_OPACITY).abs() < 1e-6);
    assert_eq!(stroke_color(&pen)[3], 1.0);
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
