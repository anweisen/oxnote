//! Level of detail for whole-page views: coarse copies of the page's ink, simplified so far that the difference stays
//! below half a pixel, so a frame showing thousands of strokes draws a fraction of their segments.

use std::cell::RefCell;

use oxnote_core::{InkPoint, StrokePoints};
#[cfg(test)]
use oxnote_ink::PRESSURE_PEAK;
use oxnote_ink::point_factor;

use crate::shape::StrokePolyline;

/// Simplification tolerance of levels 1 and 2 in page points; level 0 is the ink as stored.
pub const DETAIL_TOLERANCE_PT: [f32; 2] = [2.0, 8.0];
/// Tiled pages also keep a finer approximation between full detail and level 1. Keep the existing
/// level numbers and simplification chain for distant views and missing tiles.
pub const MOTION_LEVEL: usize = DETAIL_TOLERANCE_PT.len() + 1;
/// Try the finest approximation first. Only one buffer is resident per page.
pub(crate) const MOTION_TOLERANCES: [f32; 3] = [0.25, 0.4, 0.5];
pub const MOTION_TOLERANCE_PT: f32 = MOTION_TOLERANCES[0];
pub const LEVELS: usize = MOTION_LEVEL + 1;
/// Largest on-screen deviation of a coarse level, in pixels.
pub(crate) const MAX_ERROR_PX: f32 = 0.5;
/// Largest factor error of the motion level between kept points.
const MOTION_FACTOR_ERROR: f32 = 0.03;

/// The coarsest level whose tolerance shows as at most half a pixel at `px_per_pt`; 0 (full detail) when none does.
pub fn level_for(px_per_pt: f32) -> usize {
  DETAIL_TOLERANCE_PT
    .iter()
    .rposition(|t| t * px_per_pt <= MAX_ERROR_PX)
    .map_or_else(
      || {
        // At two pixels per point, thin stroke joins already lose contrast when simplified.
        if MOTION_TOLERANCE_PT * px_per_pt < MAX_ERROR_PX {
          MOTION_LEVEL
        } else {
          0
        }
      },
      |i| i + 1,
    )
}

thread_local! {
  static SPANS: RefCell<Vec<(usize, usize)>> = const { RefCell::new(Vec::new()) };
}

/// `points` simplified into `out` (cleared first). A stroke whose points all lie within `tolerance` of its first point
/// becomes that one point (drawn as a dot); otherwise Douglas-Peucker keeps the first and the last point and every
/// point needed so that no input point is farther than `tolerance` from the output polyline. Kept points keep their
/// factor.
pub fn simplify(points: &[InkPoint], tolerance: f32, out: &mut Vec<InkPoint>) {
  coarsen(points, points, 0.0, tolerance, None, false, out);
}

pub(crate) trait PointList {
  fn len(&self) -> usize;
  fn xy(&self, i: usize) -> [f32; 2];
  fn get_point(&self, i: usize) -> InkPoint;
  fn all_within(&self, origin: [f32; 2], tol2: f32) -> bool;
  fn farthest(&self, segment: &Segment, i: usize, j: usize) -> (usize, f32);
  /// Whether point `i` says something about the width that the points around it do not.
  fn has_width(&self, _i: usize) -> bool {
    true
  }
}

impl PointList for [InkPoint] {
  fn len(&self) -> usize {
    self.len()
  }

  fn xy(&self, i: usize) -> [f32; 2] {
    [self[i].x, self[i].y]
  }

  fn get_point(&self, i: usize) -> InkPoint {
    self[i]
  }

  fn all_within(&self, origin: [f32; 2], tol2: f32) -> bool {
    self.iter().all(|p| dist2_xy([p.x, p.y], origin) <= tol2)
  }

  fn farthest(&self, segment: &Segment, i: usize, j: usize) -> (usize, f32) {
    let (mut far, mut far_d) = (i, -1.0);
    for (k, p) in self.iter().enumerate().take(j).skip(i + 1) {
      let d = segment.dist2([p.x, p.y]);
      if d > far_d {
        (far, far_d) = (k, d);
      }
    }
    (far, far_d)
  }
}

impl PointList for StrokePoints {
  fn len(&self) -> usize {
    self.len()
  }

  fn xy(&self, i: usize) -> [f32; 2] {
    self.xy()[i]
  }

  fn get_point(&self, i: usize) -> InkPoint {
    self.get(i).expect("index in bounds")
  }

  fn all_within(&self, origin: [f32; 2], tol2: f32) -> bool {
    self.xy().iter().all(|&p| dist2_xy(p, origin) <= tol2)
  }

  fn farthest(&self, segment: &Segment, i: usize, j: usize) -> (usize, f32) {
    let (mut far, mut far_d) = (i, -1.0);
    for (offset, &p) in self.xy()[i + 1..j].iter().enumerate() {
      let d = segment.dist2(p);
      if d > far_d {
        (far, far_d) = (i + 1 + offset, d);
      }
    }
    (far, far_d)
  }
}

impl PointList for StrokePolyline<'_> {
  fn len(&self) -> usize {
    match self {
      StrokePolyline::Stored(pts) => pts.len(),
      StrokePolyline::Curve(c) => c.points.len(),
    }
  }

  fn xy(&self, i: usize) -> [f32; 2] {
    match self {
      StrokePolyline::Stored(pts) => PointList::xy(*pts, i),
      StrokePolyline::Curve(c) => PointList::xy(&c.points[..], i),
    }
  }

  fn get_point(&self, i: usize) -> InkPoint {
    match self {
      StrokePolyline::Stored(pts) => PointList::get_point(*pts, i),
      StrokePolyline::Curve(c) => PointList::get_point(&c.points[..], i),
    }
  }

  fn all_within(&self, origin: [f32; 2], tol2: f32) -> bool {
    match self {
      StrokePolyline::Stored(pts) => PointList::all_within(*pts, origin, tol2),
      StrokePolyline::Curve(c) => PointList::all_within(&c.points[..], origin, tol2),
    }
  }

  fn farthest(&self, segment: &Segment, i: usize, j: usize) -> (usize, f32) {
    match self {
      StrokePolyline::Stored(pts) => PointList::farthest(*pts, segment, i, j),
      StrokePolyline::Curve(c) => PointList::farthest(&c.points[..], segment, i, j),
    }
  }

  fn has_width(&self, i: usize) -> bool {
    match self {
      StrokePolyline::Stored(_) => true,
      StrokePolyline::Curve(c) => c.stored[i],
    }
  }
}

/// [`simplify`] of `points` at `tolerance`, computed from `finer`, its output at a smaller `finer_tolerance`: every
/// span of `finer` that one output segment replaces lies within `tolerance - finer_tolerance` of it (distance to a
/// segment is convex), so every point of `points` stays within `tolerance`, and the pass runs over the few points of
/// `finer` only.
pub(crate) fn coarsen<P: PointList + ?Sized, F: PointList + ?Sized>(
  points: &P,
  finer: &F,
  finer_tolerance: f32,
  tolerance: f32,
  width: Option<f32>,
  keep_ends: bool,
  out: &mut Vec<InkPoint>,
) {
  debug_assert!(finer_tolerance <= tolerance, "coarsen: the finer level is coarser");
  out.clear();
  if points.len() == 0 {
    return;
  }
  let first = points.get_point(0);
  if (!keep_ends || points.len() == 1) && points.all_within([first.x, first.y], tolerance * tolerance) {
    // a dot where the collapse was measured, as wide as the hardest point (which lies within the tolerance)
    if width.is_some() {
      let widest = (1..points.len()).map(|i| points.get_point(i)).fold(first, |best, p| {
        if point_factor(&p) > point_factor(&best) {
          p
        } else {
          best
        }
      });
      out.push(InkPoint {
        x: first.x,
        y: first.y,
        ..widest
      });
    } else {
      out.push(first);
    }
    return;
  }
  out.push(first);
  debug_assert!(finer.len() >= 2, "coarsen: a line needs at least two finer points");
  let budget = tolerance - finer_tolerance;
  SPANS.with_borrow_mut(|spans| {
    spans.clear();
    spans.push((0, finer.len() - 1));
    match width {
      Some(w) => simplify_outline(finer, spans, budget, w.max(0.0) * 0.5, out),
      None => simplify_spans(finer, spans, budget * budget, None, out),
    }
  });
}

/// Keep both endpoints even for short marks, splitting at factor extrema before simplifying geometry.
pub(crate) fn motion(points: &StrokePolyline<'_>, variable_width: bool, tolerance: f32, out: &mut Vec<InkPoint>) {
  out.clear();
  if points.len() == 0 {
    return;
  }
  out.push(points.get_point(0));
  if points.len() == 1 {
    return;
  }
  SPANS.with_borrow_mut(|spans| {
    spans.clear();
    let mut end = points.len() - 1;
    if variable_width {
      let value = |i| point_factor(&points.get_point(i));
      let mut next = value(end);
      let mut endpoint = next;
      let mut direction = 0.0;
      // the place after `i` that has a width of its own
      let mut after = end;
      for i in (0..end).rev().filter(|i| points.has_width(*i)) {
        let p = value(i);
        let delta = next - p;
        // Hairline opacity depends on the larger endpoint radius. Even a perfectly linear
        // factor ramp would darken at the thin end if replaced with one long segment.
        if delta * direction < 0.0 || (after < end && (p - endpoint).abs() > 0.06) {
          endpoint = next;
          spans.push((after, end));
          end = after;
        }
        if delta != 0.0 {
          direction = delta;
        }
        next = p;
        after = i;
      }
    }
    spans.push((0, end));
    simplify_spans(
      points,
      spans,
      tolerance.powi(2),
      variable_width.then_some(MOTION_FACTOR_ERROR),
      out,
    );
  });
}

fn simplify_spans<F: PointList + ?Sized>(
  finer: &F,
  spans: &mut Vec<(usize, usize)>,
  t2: f32,
  factor_error: Option<f32>,
  out: &mut Vec<InkPoint>,
) {
  // depth first, left span before right, so points come out in order
  while let Some((i, j)) = spans.pop() {
    let segment = Segment::new(finer.xy(i), finer.xy(j));
    let (far, far_d) = finer.farthest(&segment, i, j);
    let split = if far_d > t2 {
      Some(far)
    } else if let Some(max_error) = factor_error.filter(|_| j > i + 1) {
      // Preserve ramps and flat peaks too. The shader interpolates width at the projected position.
      let value = |k| point_factor(&finer.get_point(k));
      let a = value(i);
      let delta = value(j) - a;
      let mut error = max_error;
      let mut index = None;
      for k in i + 1..j {
        let deviation = (value(k) - (a + delta * segment.project(finer.xy(k)))).abs();
        if deviation > error {
          error = deviation;
          index = Some(k);
        }
      }
      index
    } else {
      None
    };
    if let Some(k) = split {
      spans.push((k, j));
      spans.push((i, k));
    } else {
      out.push(finer.get_point(j));
    }
  }
}

/// Like [`simplify_spans`] for variable-width ink: a span becomes one segment only while the drawn
/// outline stays within `budget` of it, measured as centre-line distance plus radius error (`radius_per_factor` pt
/// per unit of factor) at the position the shader projects to. Checked along every replaced segment, not only at
/// its points: both terms are convex between the points where the projection starts or stops clamping, so those
/// and the segment ends bound them.
fn simplify_outline<F: PointList + ?Sized>(
  finer: &F,
  spans: &mut Vec<(usize, usize)>,
  budget: f32,
  radius_per_factor: f32,
  out: &mut Vec<InkPoint>,
) {
  let value = |k| point_factor(&finer.get_point(k));
  while let Some((i, j)) = spans.pop() {
    let split = if j == i + 1 {
      None
    } else {
      let segment = Segment::new(finer.xy(i), finer.xy(j));
      let (far, far_d) = finer.farthest(&segment, i, j);
      // cheap bound first: the centre lines are farthest apart at a point, and both widths lie in the span's range
      let (lo, hi) = (i..=j).fold((f32::MAX, f32::MIN), |(lo, hi), k| (lo.min(value(k)), hi.max(value(k))));
      if far_d > budget * budget {
        Some(far)
      } else if far_d.sqrt() + radius_per_factor * (hi - lo) <= budget {
        None
      } else {
        worst_outline_point(&segment, i, j, |k| (finer.xy(k), value(k)), budget, radius_per_factor)
      }
    };
    if let Some(k) = split {
      spans.push((k, j));
      spans.push((i, k));
    } else {
      out.push(finer.get_point(j));
    }
  }
}

/// The point inside `i..j` to split at, nearest to where the outline is off by most, if more than `budget`.
fn worst_outline_point(
  segment: &Segment,
  i: usize,
  j: usize,
  point: impl Fn(usize) -> ([f32; 2], f32),
  budget: f32,
  radius_per_factor: f32,
) -> Option<usize> {
  let (va, vb) = (point(i).1, point(j).1);
  let error = |x: [f32; 2], v: f32| {
    let t = segment.project(x);
    let c = [segment.a[0] + t * segment.d[0], segment.a[1] + t * segment.d[1]];
    dist2_xy(x, c).sqrt() + radius_per_factor * (v - (va + (vb - va) * t)).abs()
  };
  let (mut worst, mut split) = (budget, None);
  for k in i..j {
    let ((p, vp), (q, vq)) = (point(k), point(k + 1));
    let (tp, tq) = (segment.unclamped(p), segment.unclamped(q));
    let clamp_edges = [0.0, 1.0].map(|edge| (edge - tp) / (tq - tp));
    for s in [0.0, 1.0]
      .into_iter()
      .chain(clamp_edges.into_iter().filter(|s| *s > 0.0 && *s < 1.0))
    {
      let e = error([p[0] + s * (q[0] - p[0]), p[1] + s * (q[1] - p[1])], vp + s * (vq - vp));
      if e > worst {
        worst = e;
        split = Some(if s < 0.5 { k } else { k + 1 }.clamp(i + 1, j - 1));
      }
    }
  }
  split
}

fn dist2_xy(a: [f32; 2], b: [f32; 2]) -> f32 {
  (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)
}

/// A segment prepared for squared distances from many points.
pub(crate) struct Segment {
  a: [f32; 2],
  d: [f32; 2],
  inv_len2: f32,
}

impl Segment {
  fn new(a: [f32; 2], b: [f32; 2]) -> Self {
    let d = [b[0] - a[0], b[1] - a[1]];
    let len2 = d[0] * d[0] + d[1] * d[1];
    let inv_len2 = if len2 > 0.0 { 1.0 / len2 } else { 0.0 };
    Self { a, d, inv_len2 }
  }

  fn unclamped(&self, p: [f32; 2]) -> f32 {
    ((p[0] - self.a[0]) * self.d[0] + (p[1] - self.a[1]) * self.d[1]) * self.inv_len2
  }

  fn project(&self, p: [f32; 2]) -> f32 {
    self.unclamped(p).clamp(0.0, 1.0)
  }

  fn dist2(&self, p: [f32; 2]) -> f32 {
    let (px, py) = (p[0] - self.a[0], p[1] - self.a[1]);
    let t = self.project(p);
    (px - t * self.d[0]).powi(2) + (py - t * self.d[1]).powi(2)
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn dense_motion_uses_bounded_simplification_at_both_display_scales() {
    for scale in [1.0, 2.0] {
      for zoom in [0.25, 0.30, 0.35] {
        let k = crate::view::PX_PER_PT * scale * zoom;
        let level = level_for(k);
        assert_eq!(level, MOTION_LEVEL);
        assert!(MOTION_TOLERANCE_PT * k <= MAX_ERROR_PX);
      }
      assert_eq!(
        level_for(crate::view::PX_PER_PT * scale),
        if scale == 1.0 { MOTION_LEVEL } else { 0 }
      );
    }
  }

  #[test]
  fn motion_at_70_percent_on_fractional_displays_stays_within_half_a_pixel() {
    let k = crate::view::PX_PER_PT * 1.25 * 0.70;
    assert_eq!(level_for(k), MOTION_LEVEL);
    assert!(MOTION_TOLERANCE_PT * k <= MAX_ERROR_PX);
  }

  #[test]
  fn motion_keeps_pressure_plateaus() {
    for peak in [1.0, 0.04] {
      let points = [(0., 0.), (1., peak), (99., peak), (100., 0.)].map(|(x, p)| InkPoint::with_pressure(x, 0., p));
      for n in [3, 4] {
        let mut out = Vec::new();
        motion(
          &StrokePolyline::Stored(&points[..n].into()),
          true,
          MOTION_TOLERANCE_PT,
          &mut out,
        );
        assert_eq!(out, points[..n]);
      }
    }
  }

  #[test]
  fn motion_keeps_dots_short_marks_and_pressure_extrema() {
    let points: Vec<_> = [0.20, 0.21, 0.22, 0.21, 0.20, 0.21]
      .into_iter()
      .enumerate()
      .map(|(i, p)| InkPoint::with_pressure(i as f32 * 0.05, 0.0, p))
      .collect();
    let mut out = Vec::new();
    motion(
      &StrokePolyline::Stored(&points[..1].into()),
      true,
      MOTION_TOLERANCE_PT,
      &mut out,
    );
    assert_eq!(out, points[..1]);
    motion(
      &StrokePolyline::Stored(&points[..].into()),
      true,
      MOTION_TOLERANCE_PT,
      &mut out,
    );
    assert_eq!(out, [points[0], points[2], points[4], points[5]]);
  }

  /// The motion level is dropped when it does not fit: places between stored points must not add to it for their width.
  #[test]
  fn motion_of_a_curve_is_no_larger_than_that_of_its_points() {
    let points: Vec<_> = (0..200)
      .map(|i| {
        let a = i as f32 * 0.15;
        InkPoint::with_pressure(6.0 * a + 12.0 * a.sin(), 20.0 * a.cos(), 0.5 + 0.45 * (a * 2.1).sin())
      })
      .collect();
    let mut stroke = oxnote_core::Stroke {
      id: oxnote_core::StrokeId::new(),
      tool: oxnote_core::InkTool::Pen,
      color: oxnote_core::Color::BLACK,
      width: 1.5,
      fit_to_curve: true,
      flat_ends: false,
      points: points.into(),
    };
    let (mut curved, mut straight) = (Vec::new(), Vec::new());
    let mut buf = Default::default();
    motion(
      &crate::shape::stroke_polyline(&stroke, &mut buf),
      true,
      MOTION_TOLERANCE_PT,
      &mut curved,
    );
    stroke.fit_to_curve = false;
    motion(
      &crate::shape::stroke_polyline(&stroke, &mut buf),
      true,
      MOTION_TOLERANCE_PT,
      &mut straight,
    );
    assert!(
      curved.len() <= straight.len() * 11 / 10,
      "{} of {}",
      curved.len(),
      straight.len()
    );
  }

  /// A point without pressure is drawn at the nominal width, not at p 1: on a straight line between two hard points it
  /// is a dip the motion level keeps.
  #[test]
  fn motion_keeps_a_nominal_point_between_hard_ones() {
    let points = [
      InkPoint::with_pressure(0.0, 0.0, 1.0),
      InkPoint::new(50.0, 0.0),
      InkPoint::with_pressure(100.0, 0.0, 1.0),
    ];
    let mut out = Vec::new();
    motion(
      &StrokePolyline::Stored(&points[..].into()),
      true,
      MOTION_TOLERANCE_PT,
      &mut out,
    );
    assert_eq!(out, points);
  }

  /// Signed distance to a capsule whose radius goes from `ra` at `a` to `rb` at `b`: `sd_capsule` in `shapes.wgsl`.
  fn sd_capsule(p: [f32; 2], a: [f32; 2], b: [f32; 2], ra: f32, rb: f32) -> f32 {
    let len = |v: [f32; 2]| v[0].hypot(v[1]);
    let sub = |u: [f32; 2], v: [f32; 2]| [u[0] - v[0], u[1] - v[1]];
    let dot = |u: [f32; 2], v: [f32; 2]| u[0] * v[0] + u[1] * v[1];
    let (pb, pa) = (sub(b, a), sub(p, a));
    let h = dot(pb, pb);
    let bd = ra - rb;
    if h <= bd * bd + 1e-4 {
      return (len(sub(p, a)) - ra).min(len(sub(p, b)) - rb);
    }
    let q = [dot(pa, [pb[1], -pb[0]]).abs() / h, dot(pa, pb) / h];
    let c = [(h - bd * bd).sqrt(), bd];
    let k = c[0] * q[1] - c[1] * q[0];
    let n = dot(q, q);
    if k < 0.0 {
      (h * n).sqrt() - ra
    } else if k > c[0] {
      (h * (n + 1.0 - 2.0 * q[1])).sqrt() - rb
    } else {
      dot(c, q) - ra
    }
  }

  /// Signed distance to the shapes the canvas draws for `points` of a `width` pen.
  fn drawn(width: f32, points: &[InkPoint]) -> impl Fn([f32; 2]) -> f32 {
    let stroke = oxnote_core::Stroke {
      id: oxnote_core::StrokeId::new(),
      tool: oxnote_core::InkTool::Pen,
      color: oxnote_core::Color::BLACK,
      width,
      fit_to_curve: false,
      flat_ends: false,
      points: points.to_vec().into(),
    };
    let mut shapes = Vec::new();
    crate::shape::expand_points(&stroke, points, oxnote_core::Point::ZERO, &mut shapes);
    move |p| {
      shapes
        .iter()
        .map(|s| sd_capsule(p, s.a, s.b, s.ra, s.rb))
        .fold(f32::INFINITY, f32::min)
    }
  }

  /// Both coarse levels, the second from the first as the scene builds them, with their tolerances.
  fn coarse_levels(points: &[InkPoint], width: f32) -> [(Vec<InkPoint>, f32); 2] {
    let (mut one, mut two) = (Vec::new(), Vec::new());
    coarsen(
      points,
      points,
      0.0,
      DETAIL_TOLERANCE_PT[0],
      Some(width),
      false,
      &mut one,
    );
    coarsen(
      points,
      &one[..],
      DETAIL_TOLERANCE_PT[0],
      DETAIL_TOLERANCE_PT[1],
      Some(width),
      false,
      &mut two,
    );
    [(one, DETAIL_TOLERANCE_PT[0]), (two, DETAIL_TOLERANCE_PT[1])]
  }

  /// The drawn coarse ink and the drawn full-detail ink lie within the level's tolerance of each other (sampled on a
  /// grid of a twentieth of it): what is covered by one is at most `tolerance` from the other, the half pixel where the level is used.
  fn assert_outline_within_tolerance(width: f32, points: &[InkPoint]) {
    let full = drawn(width, points);
    let reach = width * 0.5 * PRESSURE_PEAK + 0.5;
    let (x0, x1) = points
      .iter()
      .fold((f32::MAX, f32::MIN), |(a, b), p| (a.min(p.x), b.max(p.x)));
    let (y0, y1) = points
      .iter()
      .fold((f32::MAX, f32::MIN), |(a, b), p| (a.min(p.y), b.max(p.y)));
    for (out, tolerance) in coarse_levels(points, width) {
      let coarse = drawn(width, &out);
      let step = tolerance / 20.0;
      let (nx, ny) = (
        ((x1 - x0 + 2.0 * reach) / step) as i32,
        ((y1 - y0 + 2.0 * reach) / step) as i32,
      );
      for iy in 0..=ny {
        for ix in 0..=nx {
          let p = [x0 - reach + ix as f32 * step, y0 - reach + iy as f32 * step];
          let (f, c) = (full(p), coarse(p));
          let off = if f <= 0.0 {
            c
          } else if c <= 0.0 {
            f
          } else {
            0.0
          };
          assert!(
            off <= tolerance * 1.001,
            "{width} pt pen, level {tolerance} pt: {p:?} drawn in one, {off} pt from the other: {out:?}"
          );
        }
      }
    }
  }

  /// A straight stroke whose width peaks in the middle: the centre line needs no middle point, the width does.
  #[test]
  fn coarse_levels_keep_stored_peaks_without_pressure() {
    let mut points = [0., 40., 80.].map(|x| InkPoint::new(x, 0.));
    points[1].width_factor = Some(3.);
    for (level, _) in coarse_levels(&points, 20.) {
      assert_eq!(level, points);
    }
  }

  #[test]
  fn coarse_levels_keep_width_peaks() {
    let points = [(0.0, 0.13), (40.0, 0.75), (80.0, 0.13)].map(|(x, p)| InkPoint::with_pressure(x, 0.0, p));
    for width in [10.0, 40.0] {
      assert_outline_within_tolerance(width, &points);
    }
  }

  /// The stroke turns back past its start: between the samples the returning segment is wider than the coarse one.
  #[test]
  fn coarse_levels_keep_width_between_samples() {
    let points = [(0.0, 0.0), (-2.0, 0.10), (20.0, 1.0)].map(|(x, p)| InkPoint::with_pressure(x, 0.0, p));
    assert_outline_within_tolerance(20.0, &points);
  }

  /// Short marks collapse to a dot, drawn where the collapse was measured and as wide as the hardest point.
  #[test]
  fn coarse_dot_keeps_peak_width_and_place() {
    let rising = [(0.0, 0.1), (0.5, 0.4), (1.0, 0.9)].map(|(x, p)| InkPoint::with_pressure(x, 0.0, p));
    let back_and_forth = [(0.0, 0.80), (-2.0, 0.75), (2.0, 0.90)].map(|(x, p)| InkPoint::with_pressure(x, 0.0, p));
    for (points, width) in [(&rising, 1.0), (&rising, 30.0), (&back_and_forth, 4.0)] {
      for (out, _) in coarse_levels(points, width) {
        assert_eq!(out.len(), 1, "{out:?}");
      }
      assert_outline_within_tolerance(width, points);
    }
  }

  /// Random pressure strokes of wide pens, the case where width errors matter most.
  #[test]
  fn coarse_outline_within_tolerance_on_random_strokes() {
    let mut rng = Rng(0x0D7E);
    for _ in 0..6 {
      let n = 2 + (rng.unit() * 16.0) as usize;
      let width = 2.0 + rng.unit() * 30.0;
      let (mut x, mut y, mut heading) = (0.0f32, 0.0f32, rng.unit() * std::f32::consts::TAU);
      let points: Vec<InkPoint> = (0..n)
        .map(|_| {
          heading += (rng.unit() - 0.5) * 2.5;
          let step = rng.unit() * 4.0;
          (x, y) = (x + heading.cos() * step, y + heading.sin() * step);
          InkPoint::with_pressure(x, y, rng.unit())
        })
        .collect();
      assert_outline_within_tolerance(width, &points);
    }
  }

  #[test]
  fn level_for_picks_the_coarsest_level_under_half_a_pixel() {
    for (k, level) in [
      (2.001, 0),
      (2.0, 0),
      (1.999, MOTION_LEVEL),
      (1.333, MOTION_LEVEL),
      (1.25, MOTION_LEVEL),
      (1.0, MOTION_LEVEL),
      (0.333, MOTION_LEVEL),
      (0.25, 1),
      (0.2, 1),
      (0.054, 2),
      (0.01, 2),
    ] {
      assert_eq!(level_for(k), level, "{k} px/pt");
    }
    assert_eq!(level_for(f32::NAN), 0);
  }

  /// SplitMix64, as in `oxnote_core::synthetic`.
  struct Rng(u64);

  impl Rng {
    fn unit(&mut self) -> f32 {
      self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
      let mut z = self.0;
      z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
      z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
      ((z ^ (z >> 31)) >> 40) as f32 / (1u64 << 24) as f32
    }
  }

  #[test]
  fn simplify_keeps_endpoints_and_within_tolerance() {
    let mut rng = Rng(0x5EED);
    let mut out = Vec::new();
    for case in 0..200 {
      let n = 2 + (rng.unit() * 300.0) as usize;
      let step = 0.2 + rng.unit() * 4.0;
      let (mut x, mut y, mut heading) = (0.0f32, 0.0f32, rng.unit() * std::f32::consts::TAU);
      let points: Vec<InkPoint> = (0..n)
        .map(|i| {
          heading += (rng.unit() - 0.5) * 1.2;
          (x, y) = (x + heading.cos() * step, y + heading.sin() * step);
          InkPoint::with_pressure(x, y, i as f32 / n as f32)
        })
        .collect();
      let mut finer = Vec::new();
      simplify(&points, DETAIL_TOLERANCE_PT[0], &mut finer);
      for (tolerance, chained) in DETAIL_TOLERANCE_PT
        .into_iter()
        .flat_map(|t| [(t, false), (t, true)])
        .chain(MOTION_TOLERANCES.map(|t| (t, false)))
      {
        if MOTION_TOLERANCES.contains(&tolerance) {
          motion(&StrokePolyline::Stored(&points[..].into()), true, tolerance, &mut out);
        } else if chained {
          coarsen(
            &points[..],
            &finer[..],
            DETAIL_TOLERANCE_PT[0],
            tolerance,
            None,
            false,
            &mut out,
          );
        } else {
          simplify(&points, tolerance, &mut out);
        }
        let dot = points
          .iter()
          .all(|p| dist2_xy([p.x, p.y], [points[0].x, points[0].y]) <= tolerance * tolerance);
        assert_eq!(out[0], points[0], "case {case}: first point kept");
        if dot && !MOTION_TOLERANCES.contains(&tolerance) {
          assert_eq!(out.len(), 1, "case {case}: a dot");
          continue;
        }
        assert_eq!(out.last(), points.last(), "case {case}: last point kept");
        assert!(out.len() >= 2 && out.len() <= points.len());
        // a subsequence of the input, pressure included
        let mut it = points.iter();
        assert!(out.iter().all(|o| it.any(|p| p == o)), "case {case}: not a subsequence");
        for p in &points {
          let d = out
            .windows(2)
            .map(|w| Segment::new([w[0].x, w[0].y], [w[1].x, w[1].y]).dist2([p.x, p.y]))
            .fold(f32::INFINITY, f32::min);
          assert!(
            d.sqrt() <= tolerance * 1.0001,
            "case {case}: point {p:?} {} pt from the output",
            d.sqrt()
          );
        }
      }
    }
  }

  #[test]
  fn tiny_stroke_becomes_a_dot() {
    let mut out = vec![InkPoint::new(9.0, 9.0)];
    let points: Vec<InkPoint> = (0..40)
      .map(|i| {
        let a = i as f32 * 0.15;
        InkPoint::with_pressure(10.0 + 1.9 * a.cos(), 20.0 + 1.9 * a.sin(), 0.5)
      })
      .collect();
    let mut wiggle = points.clone();
    wiggle.insert(0, InkPoint::with_pressure(10.0, 20.0, 0.7));
    simplify(&wiggle, 2.0, &mut out);
    assert_eq!(out, vec![wiggle[0]], "every point within 2 pt of the first: one point");
    // one point just outside the tolerance keeps it a line
    wiggle.push(InkPoint::new(12.01, 20.0));
    simplify(&wiggle, 2.0, &mut out);
    assert!(out.len() >= 2, "{out:?}");
    simplify(&[], 2.0, &mut out);
    assert!(out.is_empty());
    simplify(&[InkPoint::new(1.0, 1.0)], 2.0, &mut out);
    assert_eq!(out.len(), 1);
  }

  #[test]
  fn coarsen_stored_stroke_points_matches_slice() {
    let mut rng = Rng(0xC0A2);
    let mut from_slice = Vec::new();
    let mut from_stored = Vec::new();
    for _ in 0..50 {
      let n = 2 + (rng.unit() * 120.0) as usize;
      let (mut x, mut y, mut heading) = (0.0f32, 0.0f32, rng.unit() * std::f32::consts::TAU);
      let vec_pts: Vec<InkPoint> = (0..n)
        .map(|i| {
          heading += (rng.unit() - 0.5) * 1.1;
          (x, y) = (x + heading.cos() * 2.0, y + heading.sin() * 2.0);
          InkPoint::with_pressure(x, y, i as f32 / n as f32)
        })
        .collect();
      let stored = StrokePoints::from(vec_pts.clone());
      for tol in DETAIL_TOLERANCE_PT {
        coarsen(&vec_pts[..], &vec_pts[..], 0.0, tol, Some(3.0), false, &mut from_slice);
        coarsen(&stored, &stored, 0.0, tol, Some(3.0), false, &mut from_stored);
        assert_eq!(from_stored, from_slice);
      }
    }
  }
}
