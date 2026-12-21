//! Level of detail for whole-page views: coarse copies of the page's ink, simplified so far that the difference stays
//! below half a pixel, so a frame showing thousands of strokes draws a fraction of their segments.

use std::cell::RefCell;

use oxnote_core::{InkPoint, StrokePoints};
use oxnote_ink::{PRESSURE_FLOOR, PRESSURE_PEAK, drawn_pressure};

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
/// Largest pressure error of the motion level between kept points.
const MOTION_PRESSURE_ERROR: f32 = 0.02;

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
/// pressure.
pub fn simplify(points: &[InkPoint], tolerance: f32, out: &mut Vec<InkPoint>) {
  coarsen(points, points, 0.0, tolerance, None, out);
}

pub(crate) trait PointList {
  fn len(&self) -> usize;
  fn xy(&self, i: usize) -> [f32; 2];
  fn get_point(&self, i: usize) -> InkPoint;
  fn all_within(&self, origin: [f32; 2], tol2: f32) -> bool;
  fn farthest(&self, segment: &Segment, i: usize, j: usize) -> (usize, f32);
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
      StrokePolyline::Slice(pts) => pts.len(),
    }
  }

  fn xy(&self, i: usize) -> [f32; 2] {
    match self {
      StrokePolyline::Stored(pts) => PointList::xy(*pts, i),
      StrokePolyline::Slice(pts) => PointList::xy(*pts, i),
    }
  }

  fn get_point(&self, i: usize) -> InkPoint {
    match self {
      StrokePolyline::Stored(pts) => PointList::get_point(*pts, i),
      StrokePolyline::Slice(pts) => PointList::get_point(*pts, i),
    }
  }

  fn all_within(&self, origin: [f32; 2], tol2: f32) -> bool {
    match self {
      StrokePolyline::Stored(pts) => PointList::all_within(*pts, origin, tol2),
      StrokePolyline::Slice(pts) => PointList::all_within(*pts, origin, tol2),
    }
  }

  fn farthest(&self, segment: &Segment, i: usize, j: usize) -> (usize, f32) {
    match self {
      StrokePolyline::Stored(pts) => PointList::farthest(*pts, segment, i, j),
      StrokePolyline::Slice(pts) => PointList::farthest(*pts, segment, i, j),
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
  out: &mut Vec<InkPoint>,
) {
  debug_assert!(finer_tolerance <= tolerance, "coarsen: the finer level is coarser");
  out.clear();
  if points.len() == 0 {
    return;
  }
  let first = points.get_point(0);
  if points.all_within([first.x, first.y], tolerance * tolerance) {
    // a dot as wide as the hardest point, which lies within the tolerance too
    let hardest = |best: InkPoint, p: InkPoint| {
      if drawn_pressure(p.pressure) > drawn_pressure(best.pressure) {
        p
      } else {
        best
      }
    };
    let dot = match width {
      Some(_) => (1..points.len()).map(|i| points.get_point(i)).fold(first, hardest),
      None => first,
    };
    out.push(dot);
    return;
  }
  out.push(first);
  debug_assert!(finer.len() >= 2, "coarsen: a line needs at least two finer points");
  let budget = tolerance - finer_tolerance;
  // the drawn radius may move as far as the centre line: a pressure error times the radius range it spans
  let pressure_error = width.map(|w| budget / (w.max(0.0) * 0.5 * (PRESSURE_PEAK - PRESSURE_FLOOR)));
  SPANS.with_borrow_mut(|spans| {
    spans.clear();
    spans.push((0, finer.len() - 1));
    simplify_spans(finer, spans, budget * budget, pressure_error, out);
  });
}

/// Keep both endpoints even for short marks, splitting at pressure extrema before simplifying geometry.
pub(crate) fn motion(points: &StrokePolyline<'_>, pressure: bool, tolerance: f32, out: &mut Vec<InkPoint>) {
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
    if pressure {
      let value = |i| drawn_pressure(points.get_point(i).pressure);
      let mut next = value(end);
      let mut endpoint = next;
      let mut direction = 0.0;
      for i in (0..end).rev() {
        let p = value(i);
        let delta = next - p;
        // Hairline opacity depends on the larger endpoint radius. Even a perfectly linear
        // pressure ramp would darken at the thin end if replaced with one long segment.
        if delta * direction < 0.0 || (i + 1 < end && (p - endpoint).abs() > 0.04) {
          endpoint = next;
          spans.push((i + 1, end));
          end = i + 1;
        }
        if delta != 0.0 {
          direction = delta;
        }
        next = p;
      }
    }
    spans.push((0, end));
    simplify_spans(
      points,
      spans,
      tolerance.powi(2),
      pressure.then_some(MOTION_PRESSURE_ERROR),
      out,
    );
  });
}

fn simplify_spans<F: PointList + ?Sized>(
  finer: &F,
  spans: &mut Vec<(usize, usize)>,
  t2: f32,
  pressure_error: Option<f32>,
  out: &mut Vec<InkPoint>,
) {
  // depth first, left span before right, so points come out in order
  while let Some((i, j)) = spans.pop() {
    let segment = Segment::new(finer.xy(i), finer.xy(j));
    let (far, far_d) = finer.farthest(&segment, i, j);
    let split = if far_d > t2 {
      Some(far)
    } else if let Some(max_error) = pressure_error.filter(|_| j > i + 1) {
      // Preserve ramps and flat peaks too. The shader interpolates width at the projected position.
      let value = |k| drawn_pressure(finer.get_point(k).pressure);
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

  fn project(&self, p: [f32; 2]) -> f32 {
    (((p[0] - self.a[0]) * self.d[0] + (p[1] - self.a[1]) * self.d[1]) * self.inv_len2).clamp(0.0, 1.0)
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
          &StrokePolyline::Slice(&points[..n]),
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
      &StrokePolyline::Slice(&points[..1]),
      true,
      MOTION_TOLERANCE_PT,
      &mut out,
    );
    assert_eq!(out, points[..1]);
    motion(&StrokePolyline::Slice(&points), true, MOTION_TOLERANCE_PT, &mut out);
    assert_eq!(out, [points[0], points[2], points[4], points[5]]);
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
    motion(&StrokePolyline::Slice(&points), true, MOTION_TOLERANCE_PT, &mut out);
    assert_eq!(out, points);
  }

  /// Radius drawn at `x` along a straight stroke on y = 0: the shader interpolates between the kept points.
  fn drawn_radius(width: f32, pts: &[InkPoint], x: f32) -> f32 {
    if pts.len() == 1 {
      return oxnote_ink::radius(width, pts[0].pressure);
    }
    let w = pts.windows(2).find(|w| x <= w[1].x).unwrap_or(&pts[pts.len() - 2..]);
    let t = ((x - w[0].x) / (w[1].x - w[0].x)).clamp(0.0, 1.0);
    let (a, b) = (
      oxnote_ink::radius(width, w[0].pressure),
      oxnote_ink::radius(width, w[1].pressure),
    );
    a + (b - a) * t
  }

  /// Both coarse levels, the second from the first as the scene builds them.
  fn coarse_levels(points: &[InkPoint], width: f32) -> [Vec<InkPoint>; 2] {
    let (mut one, mut two) = (Vec::new(), Vec::new());
    coarsen(points, points, 0.0, DETAIL_TOLERANCE_PT[0], Some(width), &mut one);
    coarsen(
      points,
      &one[..],
      DETAIL_TOLERANCE_PT[0],
      DETAIL_TOLERANCE_PT[1],
      Some(width),
      &mut two,
    );
    [one, two]
  }

  /// A straight stroke whose width peaks in the middle: the coarse levels keep the peak within their budget (the
  /// level's tolerance in points is half a pixel where it is used), though the centre line needs no middle point.
  #[test]
  fn coarse_levels_keep_width_peaks() {
    let points = [(0.0, 0.13), (40.0, 0.75), (80.0, 0.13)].map(|(x, p)| InkPoint::with_pressure(x, 0.0, p));
    for width in [10.0, 40.0] {
      for (out, budget) in coarse_levels(&points, width).iter().zip(DETAIL_TOLERANCE_PT) {
        for x in 0..=80 {
          let x = x as f32;
          let err = (drawn_radius(width, out, x) - drawn_radius(width, &points, x)).abs();
          assert!(
            err <= budget,
            "{width} pt pen, level {budget} pt: radius off by {err} pt at x {x}: {out:?}"
          );
        }
      }
    }
  }

  /// A short rising mark collapses to a dot, drawn at its hardest point's width.
  #[test]
  fn coarse_dot_keeps_peak_width() {
    let points = [(0.0, 0.1), (0.5, 0.4), (1.0, 0.9)].map(|(x, p)| InkPoint::with_pressure(x, 0.0, p));
    for width in [1.0, 30.0] {
      for out in coarse_levels(&points, width) {
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(
          oxnote_ink::radius(width, out[0].pressure),
          oxnote_ink::radius(width, Some(0.9))
        );
      }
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
          motion(&StrokePolyline::Slice(&points), true, tolerance, &mut out);
        } else if chained {
          coarsen(
            &points[..],
            &finer[..],
            DETAIL_TOLERANCE_PT[0],
            tolerance,
            None,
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
        let a = i as f32 * 0.4;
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
        coarsen(&vec_pts[..], &vec_pts[..], 0.0, tol, Some(3.0), &mut from_slice);
        coarsen(&stored, &stored, 0.0, tol, Some(3.0), &mut from_stored);
        assert_eq!(from_stored, from_slice);
      }
    }
  }
}
