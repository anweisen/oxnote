//! Shape instances: line segments with round caps (ink, rules, dots) and filled rectangles, in page points.

use bytemuck::{Pod, Zeroable};
use oxnote_core::curve::{MAX_PIECES, Piece};
use oxnote_core::{Color, InkPoint, InkTool, Point, Rect, Stroke, StrokePoints};
use oxnote_ink::{HIGHLIGHTER_OPACITY, point_factor, radius, radius_at, segment_bounds};

pub const KIND_CAPSULE: u32 = 0;
pub const KIND_BOX: u32 = 1;
/// Flat-ended stroke segment with both ends flat (`Stroke::flat_ends`); axis-aligned ends snap to pixel edges.
pub const KIND_FLAT_BOX: u32 = 2;
/// Multi-segment flat-ended stroke: flat at `a`, round at `b`.
pub const KIND_FLAT_A: u32 = 3;
/// Multi-segment flat-ended stroke: round at `a`, flat at `b`.
pub const KIND_FLAT_B: u32 = 4;
/// In `Shape::kind` beside the kind, of a segment that continues the previous instance's stroke.
pub const CONTINUES: u32 = 128;

/// One GPU instance. A capsule runs from `a` (radius `ra`) to `b` (radius `rb`) with round ends, along a line or a bent
/// one ([`oxnote_core::curve::Piece`]); a box is the rectangle around the segment `a`..`b` with half-height `ra` and flat ends.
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
  /// [`oxnote_core::curve::Piece::bend`] of a capsule in its chord frame (`dot(bend, d)/|d|^2`, `cross(d, bend)/|d|^2`),
  /// as two normalized `i16` values (matching `Snorm16x2` / `unpack2x16snorm`); 0 for a straight one.
  pub bend: u32,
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
      bend: 0,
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
      bend: 0,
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

  /// Whether it goes on with the stroke of the instance before it, so that both are one coverage.
  pub fn continues(&self) -> bool {
    self.kind & CONTINUES != 0
  }

  /// Farthest it goes from its chord, in points, as shapes.wgsl reckons it (`bend_err`).
  pub fn off_chord(&self) -> f32 {
    if self.bend == 0 {
      return 0.0;
    }
    let len = (self.b[0] - self.a[0]).hypot(self.b[1] - self.a[1]);
    let [along, across] = unpack_bend([1.0, 0.0], self.bend).map(f32::abs);
    0.5 * (across * len + along * (self.ra - self.rb).abs())
  }

  /// Bounding box in points, for a bent capsule up to half its bend too large.
  pub fn bounds(&self) -> Rect {
    if self.bend == 0 {
      let kind = self.kind & 0x7f;
      let flat_a = matches!(kind, KIND_BOX | KIND_FLAT_BOX | KIND_FLAT_A);
      let flat_b = matches!(kind, KIND_BOX | KIND_FLAT_BOX | KIND_FLAT_B);
      let [x0, y0, x1, y1] = segment_bounds(self.a, self.b, self.ra, self.rb, flat_a, flat_b);
      return Rect::new(x0, y0, x1 - x0, y1 - y0);
    }
    let r = self.ra.max(self.rb);
    let d = [self.b[0] - self.a[0], self.b[1] - self.a[1]];
    let bend = unpack_bend(d, self.bend);
    let (mut lo, mut hi) = ([0.0; 2], [0.0; 2]);
    for k in 0..2 {
      // no place of the line is farther than half the bend from the chord
      lo[k] = self.a[k].min(self.b[k]) + (0.5 * bend[k]).min(0.0) - r;
      hi[k] = self.a[k].max(self.b[k]) + (0.5 * bend[k]).max(0.0) + r;
    }
    let ([x0, y0], [x1, y1]) = (lo, hi);
    Rect::new(x0, y0, x1 - x0, y1 - y0)
  }
}

/// The largest [`Shape::off_chord`] of `shapes`.
pub(crate) fn off_chord(shapes: &[Shape]) -> f32 {
  shapes.iter().map(Shape::off_chord).fold(0.0, f32::max)
}

/// Farthest the straight line for a span of a curve may lie from it on a software rasterizer, in points. The points of
/// written ink are chosen for the curve, so nearly all of its spans stay one line: fewer than before M18-8.
const CHORD_TOLERANCE_PT: f32 = 0.15;

/// `stroke` as the device draws it: software rasterizers get straight lines only, which take them much less time than
/// the curve shader.
pub(crate) fn for_device(stroke: &Stroke, straight: bool) -> std::borrow::Cow<'_, Stroke> {
  if straight && stroke.is_curved() && drawable(stroke) {
    std::borrow::Cow::Owned(Stroke {
      fit_to_curve: false,
      points: flattened(stroke),
      ..*stroke
    })
  } else {
    std::borrow::Cow::Borrowed(stroke)
  }
}

/// The curve of `stroke` as points with straight lines between them. A pause is always its widest place, also where no span
/// is cut, so that the ink in progress ([`crate::wet`]) and the whole stroke have the same lines.
fn flattened(stroke: &Stroke) -> StrokePoints {
  let places = stroke.points.xy();
  let mut out: Vec<InkPoint> = Vec::new();
  let mut span = [Piece::default(); MAX_PIECES];
  let (mut n, mut next) = (0, 0);
  let point = |[x, y]: [f32; 2], factor| InkPoint {
    width_factor: Some(factor),
    ..InkPoint::new(x, y)
  };
  stroke.pieces(|p| {
    if out.is_empty() {
      out.push(point(p.a, p.factors[0]));
    }
    if p.a == p.b {
      out.push(point(p.b, p.factors[1]));
      return;
    }
    if n == 0 {
      while next < places.len() && places[next] == p.a {
        next += 1;
      }
    }
    span[n] = *p;
    n += 1;
    if places.get(next) != Some(&p.b) && n < MAX_PIECES {
      return;
    }
    let line = &span[..n];
    if beside(line) > CHORD_TOLERANCE_PT {
      for p in line {
        let steps = p.steps(POLYLINE_TOLERANCE_PT);
        out.extend((1..steps).map(|i| {
          let t = i as f32 / steps as f32;
          point(p.at(t), p.factor_at(t))
        }));
        out.push(point(p.b, p.factors[1]));
      }
    } else {
      out.push(point(p.b, p.factors[1]));
    }
    n = 0;
  });
  out.into()
}

/// How far the pieces of a span leave the straight line between its ends.
fn beside(span: &[Piece]) -> f32 {
  let (from, to) = (span[0].a, span[span.len() - 1].b);
  let d = [to[0] - from[0], to[1] - from[1]];
  let cross = |v: [f32; 2]| v[0] * d[1] - v[1] * d[0];
  let height = |p: [f32; 2]| cross([p[0] - from[0], p[1] - from[1]]);
  let mut far = 0.0f32;
  let mut a = 0.;
  for p in span {
    let b = height(p.b);
    far = far.max(b.abs());
    let bend = cross(p.bend);
    if (b - a).abs() < 2. * bend.abs() {
      let t = 0.5 + (b - a) / (4. * bend);
      far = far.max((a + 2. * bend * t * t).abs());
    }
    a = b;
  }
  far / d[0].hypot(d[1])
}

/// Stroke colour as drawn: highlighters keep their colour but get translucent in the highlighter layer.
pub fn stroke_color(stroke: &Stroke) -> [f32; 4] {
  let mut c = rgba(stroke.color);
  if stroke.tool == InkTool::Highlighter {
    c[3] *= HIGHLIGHTER_OPACITY;
  }
  c
}

/// Packs `bend` in the chord frame of `d = b - a` as two normalized `i16` values (`ka`, `kp`), matching
/// `wgpu::VertexFormat::Snorm16x2` and `unpack2x16snorm`. Since `|bend| <= 0.64 * |d|`, this never overflows at any
/// coordinate scale or zoom.
pub(crate) fn pack_bend(d: [f32; 2], bend: [f32; 2]) -> u32 {
  if bend == [0.0; 2] {
    return 0;
  }
  let len2 = d[0] * d[0] + d[1] * d[1];
  if len2 <= 0.0 || !len2.is_finite() {
    return 0;
  }
  let inv = 1.0 / len2;
  let ka = (bend[0] * d[0] + bend[1] * d[1]) * inv;
  let kp = (d[0] * bend[1] - d[1] * bend[0]) * inv;
  snorm16(ka) | (snorm16(kp) << 16)
}

fn snorm16(v: f32) -> u32 {
  (v.clamp(-1.0, 1.0) * 32767.0).round() as i16 as u16 as u32
}

fn unpack_bend(d: [f32; 2], packed: u32) -> [f32; 2] {
  let ka = (packed as i16) as f32 / 32767.0;
  let kp = ((packed >> 16) as i16) as f32 / 32767.0;
  [ka * d[0] - kp * d[1], ka * d[1] + kp * d[0]]
}

/// A stroke's drawn polyline without copying plain strokes into `Vec<InkPoint>`.
#[derive(Clone, Copy)]
pub(crate) enum StrokePolyline<'a> {
  Stored(&'a StrokePoints),
  Curve(&'a CurveLine),
}

/// Places on the curve of a stroke.
#[derive(Default)]
pub(crate) struct CurveLine {
  pub points: Vec<InkPoint>,
  /// Whether the place is at a stored point. Between those, widths go evenly from one to the next.
  pub stored: Vec<bool>,
}

impl CurveLine {
  fn push(&mut self, [x, y]: [f32; 2], factor: f32, stored: bool) {
    self.points.push(InkPoint {
      width_factor: Some(factor),
      ..InkPoint::new(x, y)
    });
    self.stored.push(stored);
  }
}

/// Farthest the coarse levels start from the curve of a stroke, in points.
const POLYLINE_TOLERANCE_PT: f32 = 0.05;

/// The polyline that the coarse levels of `stroke` are made from: its stored points directly, or for fit-to-curve
/// strokes places on their curve (put in `buf`); empty when a coordinate is not finite.
pub(crate) fn stroke_polyline<'a>(stroke: &'a Stroke, buf: &'a mut CurveLine) -> StrokePolyline<'a> {
  buf.points.clear();
  buf.stored.clear();
  if !drawable(stroke) {
    return StrokePolyline::Curve(buf);
  }
  if !stroke.is_curved() {
    return StrokePolyline::Stored(&stroke.points);
  }
  polyline(stroke, buf, |_| {});
  StrokePolyline::Curve(buf)
}

fn polyline(stroke: &Stroke, buf: &mut CurveLine, mut emit: impl FnMut(&Piece)) {
  let places = stroke.points.xy();
  let mut next = 0;
  stroke.pieces(|p| {
    emit(p);
    if buf.points.is_empty() {
      buf.push(p.a, p.factors[0], true);
    }
    let steps = p.steps(POLYLINE_TOLERANCE_PT);
    for i in 1..steps {
      let t = i as f32 / steps as f32;
      buf.push(p.at(t), p.factor_at(t), false);
    }
    if p.a != p.b || p.factors[0] != p.factors[1] {
      while next < places.len() && places[next] == p.a {
        next += 1;
      }
      buf.push(p.b, p.factors[1], p.a == p.b || places.get(next) == Some(&p.b));
    }
  });
}

pub(crate) fn drawable(stroke: &Stroke) -> bool {
  stroke.points.xy().iter().all(|&[x, y]| x.is_finite() && y.is_finite())
}

/// Appends the capsules of `stroke` moved by `offset` and, when `stroke` is a curve, fills `buf` with its coarse-level
/// polyline in one `stroke.pieces()` pass instead of evaluating the spline twice.
pub(crate) fn expand_stroke_and_polyline<'a>(
  stroke: &'a Stroke,
  offset: Point,
  out: &mut Vec<Shape>,
  buf: &'a mut CurveLine,
) -> StrokePolyline<'a> {
  buf.points.clear();
  buf.stored.clear();
  if !drawable(stroke) {
    return StrokePolyline::Curve(buf);
  }
  if !stroke.is_curved() {
    expand_stored(stroke, &stroke.points, offset, out);
    return StrokePolyline::Stored(&stroke.points);
  }
  polyline(stroke, buf, emit_piece(stroke, offset, out));
  StrokePolyline::Curve(buf)
}

/// Appends the capsules of `stroke` moved by `offset`: one dot for a single point.
pub fn expand_stroke(stroke: &Stroke, offset: Point, out: &mut Vec<Shape>) {
  if !drawable(stroke) {
    return;
  }
  if stroke.is_curved() {
    stroke.pieces(emit_piece(stroke, offset, out));
  } else {
    expand_stored(stroke, &stroke.points, offset, out);
  }
}

pub(crate) fn emit_piece<'a>(stroke: &'a Stroke, offset: Point, out: &'a mut Vec<Shape>) -> impl FnMut(&Piece) + 'a {
  let color = stroke_color(stroke);
  let first = out.len();
  let at = move |p: [f32; 2]| [p[0] + offset.x, p[1] + offset.y];
  move |p| {
    let [ra, rb] = p.factors.map(|f| radius(stroke.width, f));
    out.push(Shape {
      a: at(p.a),
      b: at(p.b),
      ra,
      rb,
      kind: KIND_CAPSULE | if out.len() > first { CONTINUES } else { 0 },
      bend: pack_bend([p.b[0] - p.a[0], p.b[1] - p.a[1]], p.bend),
      color,
    });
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
          s.kind |= CONTINUES;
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
          s.kind |= CONTINUES;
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
    assert!(curved[1..].iter().all(|s| s.continues()));
    for w in curved.windows(2) {
      assert_eq!(w[0].b, w[1].a, "segments join");
    }
    let mut two = Vec::new();
    s.points.truncate(2);
    expand_stroke(&s, Point::ZERO, &mut two);
    assert_eq!(two.len(), 1, "two points stay one segment");
  }

  #[test]
  fn software_checks_between_quarter_points() {
    let mut buf = [Piece::default(); MAX_PIECES];
    let pieces = oxnote_core::curve::span(
      [Some([-3.9, -1.1]), Some([2.5, 3.2])],
      [[0., 0.], [2.3, 0.]],
      [1.; 2],
      &mut buf,
    );
    assert!(beside(pieces) > CHORD_TOLERANCE_PT);
  }

  #[test]
  fn software_rasterizers_get_lines_along_the_curve() {
    let imported = [(0.0, 0.0), (10.0, 10.0), (20.0, 0.0), (20.0, 0.0), (30.0, 10.0)].map(|(x, y)| InkPoint::new(x, y));
    let mut strokes = vec![stroke(InkTool::Pen, imported.to_vec())];
    strokes[0].fit_to_curve = true;
    strokes.extend((0..200).map(|n| {
      let mut pen = oxnote_ink::StrokeBuilder::new(oxnote_ink::InkStyle::pen(), oxnote_ink::PointerKind::Pen);
      pen.push(&oxnote_ink::synthetic::handwriting(n, (20.0, 20.0), 8.0, 1.0));
      pen.finish(StrokeId::new()).unwrap()
    }));
    let (mut lines, mut knots) = (0, 0);
    for (i, s) in strokes.iter().enumerate() {
      let flat = for_device(s, true);
      assert!(!flat.is_curved());
      let xy = flat.points.xy();
      s.pieces(|p| {
        for t in [0.0, 0.25, 0.5, 0.75, 1.0] {
          let [x, y] = p.at(t);
          let near =
            |w: &[[f32; 2]]| oxnote_ink::hit::point_segment_distance((x, y), (w[0][0], w[0][1]), (w[1][0], w[1][1]));
          let d = xy.windows(2).map(near).fold(f32::INFINITY, f32::min);
          assert!(d <= CHORD_TOLERANCE_PT + 1e-3, "stroke {i}: {d} pt beside the curve");
        }
      });
      if i > 0 {
        lines += xy.len();
        knots += s.points.len();
      }
    }
    assert!(for_device(&strokes[0], true).points.len() > 8);
    assert!(lines * 100 <= knots * 102, "{lines} points of {knots}");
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
  fn snorm_bend_round_trip() {
    assert_eq!(pack_bend([10.0, 0.0], [0.0, 0.0]), 0);
    for (d, bend) in [
      ([10.0f32, 0.0], [1.5f32, -2.5]),
      ([3.0, 4.0], [-1.2, 0.9]),
      ([200_000.0, -150_000.0], [30_000.0, 45_000.0]),
    ] {
      let len = d[0].hypot(d[1]);
      let packed = pack_bend(d, bend);
      let got = unpack_bend(d, packed);
      assert!(
        (got[0] - bend[0]).abs() <= len / 16384.0 && (got[1] - bend[1]).abs() <= len / 16384.0,
        "d={d:?} bend={bend:?} got={got:?}"
      );
    }
  }

  #[test]
  fn bounds_hold_the_bent_ink() {
    let mut s = stroke(
      InkTool::Pen,
      [(0.0, 0.0), (10.0, 14.0), (22.0, 1.0), (15.0, -9.0), (3.0, 2.0)]
        .map(|(x, y)| InkPoint::new(x, y))
        .into(),
    );
    s.fit_to_curve = true;
    let mut out = Vec::new();
    expand_stroke(&s, Point::new(5.0, 7.0), &mut out);
    let mut pieces = Vec::new();
    s.pieces(|p| pieces.push(*p));
    assert_eq!(out.len(), pieces.len());
    assert!(out.iter().any(|s| s.bend != 0));
    for (shape, piece) in out.iter().zip(&pieces) {
      let b = shape.bounds();
      let [x0, y0, x1, y1] = piece.bounds();
      let of = Rect::new(x0 + 5.0 - 2.0, y0 + 7.0 - 2.0, x1 - x0 + 4.0, y1 - y0 + 4.0);
      let slack = |v: f32| (-1e-2..=0.5 * length(piece.bend) + 1e-2).contains(&v);
      assert!(
        slack(of.origin.x - b.origin.x) && slack(of.origin.y - b.origin.y),
        "{b:?} {of:?}"
      );
      assert!(
        slack(b.right() - of.right()) && slack(b.bottom() - of.bottom()),
        "{b:?} {of:?}"
      );
    }
  }

  fn length(v: [f32; 2]) -> f32 {
    v[0].hypot(v[1])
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
