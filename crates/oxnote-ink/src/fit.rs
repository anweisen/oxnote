//! Which samples of a stroke are stored: few, chosen so that the curve drawn through them ([`oxnote_core::curve`])
//! stays with the one through all samples, which was drawn while the pen wrote. Choosing them for straight lines
//! between them instead makes ink angular at the same number of points, and a curve through those bulges beside the
//! pen's line (M18-8).

use oxnote_core::curve::{self, Look, MAX_PIECES, Piece};
use oxnote_core::{InkPoint, StrokePoints};

/// Largest distance in points between the ink and the samples (0.1 pt = 0.035 mm).
pub const FIT_TOLERANCE: f32 = 0.1;
/// Samples farther apart than this, in points, squared (a fast finger or mouse): the curve that was drawn between them is
/// checked too. Between closer ones it is never much farther from the ink than the samples are.
const WIDE_GAP2: f32 = 0.8 * 0.8;
/// Skip the detailed check of a straight span if its original bend is this small, in points.
const BULGE: f32 = 0.03;
/// Largest distance of the ink from the curve that was drawn there, squared: [`FIT_TOLERANCE`] less what lies between the
/// places that are checked.
const SHOWN_TOLERANCE2: f32 = 0.085 * 0.085;
/// The same at the corners of hatching: straight lines take a sixth of the instances of its curve.
const HATCHING_TOLERANCE2: f32 = 0.2 * 0.2;
/// Pressure tolerance away from pauses (0..=1 scale). Together with [`FACTOR_TOLERANCE`] an edge of normal ink moves
/// by at most 0.02 pt: a stricter one spends points on pressure where the shape needs none.
const PRESSURE_TOLERANCE: f32 = 0.02;
/// The same in diameter multipliers.
const FACTOR_TOLERANCE: f32 = 0.03;
/// The first guess looks at the middle sample only: farther from the line than this, or with half of the pressure
/// tolerance, ends a span. Stricter on the shape and looser on pressure means fewer corners with fewer pieces.
const GUESS_TOLERANCE: f32 = 0.115;
/// Largest tilt or azimuth error of a dropped sample, radians.
const ANGLE_TOLERANCE: f32 = 0.02;
/// Match `oxnote_core::curve::MIN_BEND`: collinear triples below this stay straight.
const MIN_BEND: f32 = 1.0 / 256.0;

const NONE: u32 = u32::MAX;

/// The points to store for the line through `samples`, first and last ones included.
pub fn fit(samples: &[InkPoint]) -> Vec<InkPoint> {
  if samples.len() < 3 {
    return samples.iter().map(|p| p.canonical()).collect();
  }
  let samples: Vec<_> = samples.iter().map(|p| p.canonical()).collect();
  let pts = collapse(&samples);
  if pts.len() < 3 {
    return pts;
  }
  let straight_idx = straight_indices(&pts);
  if straight_idx.len() < 3 || is_collinear(&pts, &straight_idx) {
    return straight_idx.into_iter().map(|i| pts[i]).collect();
  }
  let all = bulges(&pts);
  let mut fitter = Fit::from_seed(&pts, &straight_idx, usize::MAX, &all);
  fitter.insert();
  fitter.prune();
  fitter.collect()
}

/// Near-linear curve fit for `StrokeBuilder::finish`, returning `(stored_points, fit_to_curve)`.
/// Runs the near-linear straight fit first so straight lines, pauses, and hatching bail out early without quadratic
/// work on the UI thread.
pub(crate) fn fit_for_stroke(samples: &[InkPoint], max_curve_cost: f32) -> (StrokePoints, bool) {
  let collapsed;
  let mut wide = false;
  let pause = samples.windows(2).any(|p| {
    let d2 = (p[0].x - p[1].x).powi(2) + (p[0].y - p[1].y).powi(2);
    wide |= d2 > WIDE_GAP2;
    d2 <= 2. / (256. * 256.) && one_place(&p[0], &p[1])
  });
  let pts = if pause {
    collapsed = collapse(samples);
    &collapsed[..]
  } else {
    samples
  };
  if pts.len() < 3 {
    return (to_stroke_points(pts), false);
  }
  let bulges = if pause || wide { bulges(pts) } else { Vec::new() };
  // A midpoint seed is cheap for letters. On long strokes check every sample to bound repeated splits.
  let exact_seed = pts.len() > 1024 || pts[0].pressure.is_none();
  let seed = if exact_seed {
    straight_indices(pts)
  } else {
    seed_indices(pts, GUESS_TOLERANCE)
  };
  // Straight lines, unless they leave the curve that was drawn between samples far apart.
  let lines = |tolerance2: f32| {
    let exact;
    let idx = if exact_seed {
      &seed
    } else {
      exact = straight_indices(pts);
      &exact
    };
    if !bulges.is_empty() && !lines_hold(pts, &bulges, idx, tolerance2) {
      return None;
    }
    let out = StrokePoints::of_canonical(idx.len(), idx.iter().map(|&i| pts[i].canonical()));
    Some((out, false))
  };
  let prune = pts[0].pressure.is_none() && pts.len() <= 1024;
  let fitted = |max_pieces: usize| {
    let insert_limit = max_pieces.saturating_add(if prune { 32 } else { 1 });
    let mut fitter = Fit::from_seed(pts, &seed, insert_limit, &bulges);
    if !prune {
      fitter.max_pieces = max_pieces;
    }
    if !fitter.insert() {
      return None;
    }
    if prune {
      fitter.prune();
    }
    let mut out = fitter.collect_stroke_points();
    let exact = || {
      let mut m = Measure::default();
      curve::pieces(&out, |p| m.add(p));
      m
    };
    let mut measured = if prune { exact() } else { fitter.measure() };
    if measured.count > max_pieces {
      measured = exact();
    }
    #[cfg(debug_assertions)]
    {
      let mut actual = Measure::default();
      curve::pieces(&out, |p| actual.add(p));
      debug_assert!(actual.count <= measured.count && actual.bent == measured.bent);
    }
    if measured.count > max_pieces {
      return None;
    }
    if measured.bent {
      out.remember_curve_bounds(measured.bounds);
    }
    Some((out, measured.bent))
  };
  let shown = if seed.len() < 3 || is_collinear(pts, &seed) {
    lines(SHOWN_TOLERANCE2)
  } else if is_dense_sharp_corners(pts, &seed, max_curve_cost) {
    lines(HATCHING_TOLERANCE2)
  } else {
    let max_pieces = (max_curve_cost * (seed.len() - 1) as f32 + 2.0) as usize;
    fitted(max_pieces).filter(|c| c.1).or_else(|| lines(SHOWN_TOLERANCE2))
  };
  shown
    .or_else(|| fitted(usize::MAX))
    .unwrap_or_else(|| (to_stroke_points(pts), true))
}

/// How far the curve drawn between each sample and the next one may stand out from the line between them: below 0 where
/// they are close together, empty if all are.
fn bulges(pts: &[InkPoint]) -> Vec<f32> {
  let way = |i: usize| [pts[i + 1].x - pts[i].x, pts[i + 1].y - pts[i].y];
  let len2 = |e: [f32; 2]| e[0] * e[0] + e[1] * e[1];
  let far = |i: &usize| len2(way(*i)) > WIDE_GAP2;
  let ways = pts.len() - 1;
  let Some(first) = (0..ways).find(far) else {
    return Vec::new();
  };
  let mut out = vec![-1.0; pts.len()];
  for i in (first..ways).filter(far) {
    let e = way(i);
    let d = len2(e).sqrt().sqrt();
    let u = [e[0] / d, e[1] / d];
    // How far the direction at the sample between both ways turns the curve off this one: the curve leaves its line by
    // no more than 4/27 of that at each end.
    let turn = |f: [f32; 2]| {
      let g = len2(f).sqrt().sqrt();
      let v = [0, 1].map(|c| f[c] / g - (f[c] + e[c]) / (g + d));
      4.0 / 27.0 * (v[0] * u[1] - v[1] * u[0]).abs()
    };
    let before = (0..i).rev().map(way).find(|f| len2(*f) > 0.0);
    let after = (i + 1..ways).map(way).find(|f| len2(*f) > 0.0);
    out[i] = before.map_or(0.0, turn) + after.map_or(0.0, turn);
  }
  out
}

/// The curve drawn from sample `i` to the next one, which is somewhere else, while the pen wrote.
fn drawn<'a>(pts: &[InkPoint], i: usize, buf: &'a mut [Piece; MAX_PIECES]) -> &'a [Piece] {
  let at = |p: &InkPoint| p.grid_position();
  let (from, to) = (at(&pts[i]), at(&pts[i + 1]));
  let before = pts[..i].iter().rev().map(at).find(|p| *p != from);
  let after = pts[i + 2..].iter().map(at).find(|p| *p != to);
  curve::span([before, after], [from, to], [0.0, 1.0], buf)
}

/// How far the curve drawn between samples `i` and `i + 1` gets from `ink`, squared.
fn beside(pts: &[InkPoint], i: usize, ink: &[Piece]) -> f32 {
  let mut buf = [Piece::default(); MAX_PIECES];
  let places = drawn(pts, i, &mut buf)
    .iter()
    .flat_map(|p| [0.25, 0.5, 0.75].map(|t| p.at(t)));
  let nearest = |p| ink.iter().map(|l| nearest_sq(l, p).1).fold(f32::INFINITY, f32::min);
  places.map(nearest).fold(0.0, f32::max)
}

/// Whether the straight lines between the samples `idx` stay with the curve that was drawn, where samples are far apart.
fn lines_hold(pts: &[InkPoint], bulges: &[f32], idx: &[usize], tolerance2: f32) -> bool {
  idx.windows(2).all(|w| {
    let (a, b) = (&pts[w[0]], &pts[w[1]]);
    let line = Piece {
      a: [a.x, a.y],
      b: [b.x, b.y],
      ..Piece::default()
    };
    let off = |i: usize| nearest_sq(&line, [pts[i].x, pts[i].y]).1;
    (w[0]..w[1]).filter(|&i| bulges[i] > BULGE).all(|i| {
      let near = off(i).max(off(i + 1)).sqrt() + bulges[i];
      near * near <= tolerance2 || beside(pts, i, &[line]) <= tolerance2
    })
  })
}

/// Whether two samples are stored at the same place.
#[inline]
fn one_place(p: &InkPoint, q: &InkPoint) -> bool {
  let near = (p.x - q.x).abs() < 1. / 256. && (p.y - q.y).abs() < 1. / 256.;
  near && p.grid_position() == q.grid_position()
}

/// Drops consecutive identical points of `samples` and collapses long pauses to the endpoints plus peak width (and any
/// angle changes), matching what `curve::pieces` draws. The points of a pause are canonical.
fn collapse(samples: &[InkPoint]) -> Vec<InkPoint> {
  let mut out = Vec::with_capacity(samples.len());
  let mut i = 0;
  while i < samples.len() {
    let mut j = i + 1;
    while j < samples.len() && one_place(&samples[j - 1], &samples[j]) {
      j += 1;
    }
    if j == i + 1 {
      out.push(samples[i]);
    } else {
      let (first, last) = (samples[i].canonical(), samples[j - 1].canonical());
      out.push(first);
      if j - i >= 3 {
        let mut widest: Option<(f32, usize, InkPoint)> = None;
        let threshold = first.factor().max(last.factor());
        let mut prev_angle = first;
        for s in &samples[i + 1..j - 1] {
          let c = s.canonical();
          let f = c.factor();
          if f > threshold && widest.is_none_or(|(best, _, _)| f > best) {
            widest = Some((f, out.len(), c));
          }
          if angle_diff(prev_angle.tilt, c.tilt) > ANGLE_TOLERANCE
            || angle_diff(prev_angle.azimuth, c.azimuth) > ANGLE_TOLERANCE
          {
            if !same_stored(out.last().unwrap(), &c) {
              out.push(c);
            }
            prev_angle = c;
          }
        }
        if let Some((_, pos, w)) = widest
          && !out.get(pos).is_some_and(|p| same_stored(p, &w))
          && !same_stored(&w, &last)
        {
          out.insert(pos, w);
        }
      }
      if !same_stored(out.last().unwrap(), &last) {
        out.push(last);
      }
    }
    i = j;
  }
  out
}

fn same_stored(a: &InkPoint, b: &InkPoint) -> bool {
  a.x == b.x
    && a.y == b.y
    && a.pressure == b.pressure
    && a.width_factor == b.width_factor
    && a.tilt == b.tilt
    && a.azimuth == b.azimuth
}

fn angle_diff(a: Option<f32>, b: Option<f32>) -> f32 {
  match (a, b) {
    (None, None) => 0.0,
    (Some(a), Some(b)) => (a - b).abs(),
    _ => f32::INFINITY,
  }
}

fn to_stroke_points(points: &[InkPoint]) -> StrokePoints {
  let mut out = StrokePoints::with_capacity(points.len());
  for p in points {
    let p = p.canonical();
    if out.last().is_some_and(|q| same_stored(&q, &p)) {
      continue;
    }
    out.push(p);
  }
  out.shrink_to_fit();
  out
}

/// Near-linear (`O(N log L)`) straight-line simplification via galloping + binary search.
fn straight_indices(samples: &[InkPoint]) -> Vec<usize> {
  seed_indices(samples, FIT_TOLERANCE)
}

fn seed_indices(samples: &[InkPoint], tol: f32) -> Vec<usize> {
  let n = samples.len();
  if n <= 2 {
    return (0..n).collect();
  }
  let mut out = Vec::with_capacity(n.min(64));
  out.push(0);
  let mut a = 0usize;
  while a + 1 < n {
    // Fast O(1) path for sharp corners / zigzags where `a..a+2` already fails.
    if a + 2 >= n {
      out.push(n - 1);
      break;
    }
    if !straight_span_ok(samples, tol, a, a + 2) {
      a += 1;
      out.push(a);
      continue;
    }
    let mut lo = a + 2;
    let mut step = 4usize;
    let mut hi = None;
    while lo < n - 1 {
      let cand = (a + step).min(n - 1);
      if straight_span_ok(samples, tol, a, cand) {
        lo = cand;
        if lo == n - 1 {
          break;
        }
        step *= 2;
      } else {
        hi = Some(cand);
        break;
      }
    }
    if let Some(mut hi) = hi {
      while lo + 1 < hi {
        let mid = lo + (hi - lo) / 2;
        if straight_span_ok(samples, tol, a, mid) {
          lo = mid;
        } else {
          hi = mid;
        }
      }
    }
    a = lo;
    out.push(a);
  }
  out
}

#[inline]
fn straight_span_ok(samples: &[InkPoint], tol: f32, a: usize, b: usize) -> bool {
  let (pa, pb) = (&samples[a], &samples[b]);
  // Only for the initial guess. The curve check tests every skipped sample and channel.
  if tol > FIT_TOLERANCE {
    let p = &samples[(a + b) / 2];
    let dx = pb.x - pa.x;
    let dy = pb.y - pa.y;
    let px = p.x - pa.x;
    let py = p.y - pa.y;
    let len2 = dx * dx + dy * dy;
    let t = (dx * px + dy * py) / len2;
    let cross = px * dy - py * dx;
    return cross * cross <= tol * tol * len2
      && (0.0..=1.0).contains(&t)
      && match (pa.pressure, pb.pressure, p.pressure) {
        (Some(a), Some(b), Some(c)) => (a + (b - a) * t - c).abs() <= 0.5 * PRESSURE_TOLERANCE,
        _ => pressure_ok(pa.pressure, pb.pressure, p.pressure, t),
      };
  }
  let [x, y] = pa.grid_position();
  let [bx, by] = pb.grid_position();
  let dx = bx - x;
  let dy = by - y;
  let len2 = dx * dx + dy * dy;
  let inv_len2 = if len2 > 0.0 { 1.0 / len2 } else { 0.0 };
  let tol2 = tol * tol;
  let tol2_len2 = tol2 * len2;
  let fa = pa.factor();
  let df = pb.factor() - fa;
  let no_angles = pa.tilt.is_none() && pb.tilt.is_none() && pa.azimuth.is_none() && pb.azimuth.is_none();
  let both_p = pa.pressure.zip(pb.pressure);
  let check_one = |p: &InkPoint| -> bool {
    let px = p.x - x;
    let py = p.y - y;
    let cross = px * dy - py * dx;
    if cross * cross > tol2_len2 {
      return false;
    }
    let proj = px * dx + py * dy;
    let t = if proj <= 0.0 {
      if px * px + py * py > tol2 {
        return false;
      }
      0.0
    } else if proj >= len2 {
      let ex = px - dx;
      let ey = py - dy;
      if ex * ex + ey * ey > tol2 {
        return false;
      }
      1.0
    } else {
      proj * inv_len2
    };
    if (fa + df * t - p.factor()).abs() > FACTOR_TOLERANCE {
      return false;
    }
    match (both_p, p.pressure) {
      (Some((va, vb)), Some(vp)) => {
        if (va + t * (vb - va) - vp).abs() > PRESSURE_TOLERANCE {
          return false;
        }
      }
      _ => {
        if !pressure_ok(pa.pressure, pb.pressure, p.pressure, t) {
          return false;
        }
      }
    }
    if no_angles {
      if p.tilt.is_some() || p.azimuth.is_some() {
        return false;
      }
    } else if channels_angles(pa, pb, p, t) > 1.0 {
      return false;
    }
    true
  };
  // the middle first: most spans that fail do there
  let mid = (a + b) / 2;
  if !check_one(&samples[mid]) {
    return false;
  }
  for p in &samples[a + 1..mid] {
    if !check_one(p) {
      return false;
    }
  }
  for p in &samples[mid + 1..b] {
    if !check_one(p) {
      return false;
    }
  }
  true
}

#[inline]
fn pressure_ok(va: Option<f32>, vb: Option<f32>, vp: Option<f32>, t: f32) -> bool {
  match (va, vb, vp) {
    (None, None, None) => true,
    (Some(va), Some(vb), Some(vp)) => (va + t * (vb - va) - vp).abs() <= PRESSURE_TOLERANCE,
    _ => false,
  }
}

/// Lower-bound check for hatching/zigzag/wild-spiral strokes: every reversal (> 90 deg) between legs longer than
/// `1.5 pt` forces at least 2 tie-down pieces on the spline, so when reversals alone exceed `max_curve_cost` there is
/// no need to run the curve fitter.
fn is_dense_sharp_corners(points: &[InkPoint], idx: &[usize], max_curve_cost: f32) -> bool {
  let segs = idx.len().saturating_sub(1);
  if segs < 8 {
    return false;
  }
  let mut sharp = 0usize;
  let mut p0: Option<[f32; 2]> = None;
  let mut p1: Option<[f32; 2]> = None;
  for &i in idx {
    let p = [points[i].x, points[i].y];
    if p1 == Some(p) {
      continue;
    }
    if let (Some(a), Some(b)) = (p0, p1) {
      let e0 = [b[0] - a[0], b[1] - a[1]];
      let e1 = [p[0] - b[0], p[1] - b[1]];
      if e0[0] * e1[0] + e0[1] * e1[1] < 0.0
        && (e0[0] * e0[0] + e0[1] * e0[1]) > 2.25
        && (e1[0] * e1[0] + e1[1] * e1[1]) > 2.25
      {
        sharp += 1;
      }
    }
    p0 = p1;
    p1 = Some(p);
  }
  (segs + 2 * sharp) as f32 > max_curve_cost * segs as f32 + 2.0
}

/// Whether all consecutive distinct triples of `idx` lie on a straight line within `MIN_BEND`.
fn is_collinear(points: &[InkPoint], idx: &[usize]) -> bool {
  let mut p0: Option<[f32; 2]> = None;
  let mut p1: Option<[f32; 2]> = None;
  for &i in idx {
    let p = [points[i].x, points[i].y];
    if p1 == Some(p) {
      continue;
    }
    if let (Some(a), Some(b)) = (p0, p1) {
      let e0 = [b[0] - a[0], b[1] - a[1]];
      let e1 = [p[0] - b[0], p[1] - b[1]];
      let e2 = [p[0] - a[0], p[1] - a[1]];
      let cross = e0[0] * e1[1] - e0[1] * e1[0];
      let chord2 = e2[0] * e2[0] + e2[1] * e2[1];
      if cross * cross > MIN_BEND * MIN_BEND * chord2 {
        return false;
      }
      // Reversal along the same line is not a straight run if the curve bends back.
      if e0[0] * e1[0] + e0[1] * e1[1] < 0.0 {
        return false;
      }
    }
    p0 = p1;
    p1 = Some(p);
  }
  true
}

#[derive(Clone, Copy)]
struct Node {
  point: InkPoint,
  sample: u32,
  prev: u32,
  next: u32,
  /// Of the span that starts here; no pieces if it is not known.
  look: Look,
  /// Its pieces, since it was checked.
  drawn: Measure,
}

impl Node {
  fn place(&self) -> [f32; 2] {
    [self.point.x, self.point.y]
  }
}

/// A sample to keep, between node `after` and the next one.
#[derive(Debug, PartialEq)]
struct Keep {
  after: u32,
  sample: u32,
}

#[derive(Clone, Copy, Default)]
struct Measure {
  bounds: [f32; 4],
  count: usize,
  bent: bool,
}

impl Measure {
  #[inline]
  fn add(&mut self, p: &Piece) {
    let b = p.bounds();
    self.bounds = if self.count == 0 {
      b
    } else {
      let [x, y, r, d] = self.bounds;
      [x.min(b[0]), y.min(b[1]), r.max(b[2]), d.max(b[3])]
    };
    self.count += 1;
    self.bent |= !p.is_straight();
  }

  fn join(&mut self, other: &Self) {
    let ([x0, y0, x1, y1], b) = (self.bounds, other.bounds);
    self.bounds = [x0.min(b[0]), y0.min(b[1]), x1.max(b[2]), y1.max(b[3])];
    self.count += other.count;
    self.bent |= other.bent;
  }
}

struct Fit<'a> {
  samples: &'a [InkPoint],
  nodes: Vec<Node>,
  alive: usize,
  limit: usize,
  /// Of the spans that are known.
  pieces: usize,
  /// Spans whose `look` is not known yet (each needs at least one piece).
  unknown: usize,
  /// No use to go on once there will be more.
  max_pieces: usize,
  /// [`bulges`] of the samples.
  bulges: &'a [f32],
}

impl<'a> Fit<'a> {
  fn from_seed(samples: &'a [InkPoint], seed: &[usize], limit: usize, bulges: &'a [f32]) -> Self {
    let m = seed.len();
    let mut nodes = Vec::with_capacity(m + m / 2 + 4);

    for (i, &s) in seed.iter().enumerate() {
      nodes.push(Node {
        point: samples[s].canonical(),
        sample: s as u32,
        prev: if i == 0 { NONE } else { (i - 1) as u32 },
        next: if i + 1 == m { NONE } else { (i + 1) as u32 },
        look: Look::default(),
        drawn: Measure::default(),
      });
    }
    Self {
      samples,
      nodes,
      alive: m,
      pieces: 0,
      unknown: m.saturating_sub(1),
      limit,
      max_pieces: usize::MAX,
      bulges,
    }
  }

  /// Walk backward from `u` to find the first node at a different `(x, y)` than `at`.
  fn prev_distinct(&self, mut u: u32, at: [f32; 2]) -> Option<u32> {
    while u != NONE {
      let n = &self.nodes[u as usize];
      if [n.point.x, n.point.y] != at {
        return Some(u);
      }
      u = n.prev;
    }
    None
  }

  /// Walk forward from `u` to find the first node at a different `(x, y)` than `at`.
  fn next_distinct(&self, mut u: u32, at: [f32; 2]) -> Option<u32> {
    while u != NONE {
      let n = &self.nodes[u as usize];
      if [n.point.x, n.point.y] != at {
        return Some(u);
      }
      u = n.next;
    }
    None
  }

  /// What span `u..next(u)` is drawn as; one piece if it is a pause.
  #[inline]
  fn look(&self, u: u32, spans: &mut curve::ReverseSpans) -> Look {
    let place = |k: u32| self.nodes[k as usize].place();
    let v = self.nodes[u as usize].next;
    let ends = [place(u), place(v)];
    if ends[0] == ends[1] {
      return Look::PAUSE;
    }
    let before = self.prev_distinct(self.nodes[u as usize].prev, ends[0]);
    let after = self.next_distinct(self.nodes[v as usize].next, ends[1]);
    spans.look([before.map(place), after.map(place)], ends)
  }

  /// The sample to keep in the middle of a span that needs more than two pieces: its pieces are then on samples, and
  /// nothing has to be measured to know that.
  #[inline]
  fn wide(&self, u: u32, look: &Look) -> Option<u32> {
    if look.count <= 2 {
      return None;
    }
    let node = &self.nodes[u as usize];
    let next = &self.nodes[node.next as usize];
    let middle = look.middle([node.place(), next.place()]);
    let far = |i: u32| {
      let p = &self.samples[i as usize];
      (p.x - middle[0]).powi(2) + (p.y - middle[1]).powi(2)
    };
    let mut best = (far(node.sample).min(far(next.sample)), None);
    for i in node.sample + 1..next.sample {
      let d = far(i);
      if d < best.0 {
        best = (d, Some(i));
      }
    }
    best.1
  }

  /// Splits the wide spans from `u` back, looking at those that changed: all up to the first that did not, or up to
  /// the start of the stroke with `all`. Returns the last span that changed, `None` on early bailout.
  fn split_from(&mut self, mut u: u32, all: bool) -> Option<u32> {
    let mut last = u;
    let mut spans = curve::ReverseSpans::default();
    while u != NONE {
      let mut look = self.nodes[u as usize].look;
      let known = look.count > 0;
      if known && !all {
        break;
      }
      if !known {
        look = self.look(u, &mut spans);
      }
      if let Some(sample) = self.wide(u, &look) {
        u = self.keep(u, sample);
        last = self.later(last, u);
        if self.alive > self.limit || (all && self.pieces + self.unknown > self.max_pieces) {
          return None;
        }
        continue;
      }
      if !known {
        self.nodes[u as usize].look = look;
        self.pieces += look.count as usize;
        self.unknown -= 1;
        // On the initial backward scan every span to the left is still unknown; any later split there adds a span
        // (+1) and can lower at most one known neighbour from 2 to 1 (-1), so `pieces + unknown` never decreases.
        // On incremental re-splits at most two known neighbours can drop from 2 to 1 (+1 - 2 = -1).
        if self.pieces + self.unknown > self.max_pieces.saturating_add(usize::from(!all)) {
          return None;
        }
      }
      u = self.nodes[u as usize].prev;
    }
    (self.pieces <= self.max_pieces).then_some(last)
  }

  fn later(&self, u: u32, v: u32) -> u32 {
    let after = self.nodes[v as usize].sample > self.nodes[u as usize].sample;
    if after { v } else { u }
  }

  /// Keeps `sample` after node `at` and forgets what the spans around it looked like. Returns the last one of those.
  fn keep(&mut self, at: u32, sample: u32) -> u32 {
    let v = self.nodes[at as usize].next;
    let w = self.nodes.len() as u32;
    self.nodes.push(Node {
      point: self.samples[sample as usize].canonical(),
      sample,
      prev: at,
      next: v,
      look: Look::default(),
      drawn: Measure::default(),
    });
    self.nodes[at as usize].next = w;
    self.nodes[v as usize].prev = w;
    self.alive += 1;
    self.unknown += 1;
    self.forget(at);
    // the directions at both ends changed: at a pause that of the span on its other side
    let mut k = at;
    while self.nodes[k as usize].prev != NONE {
      k = self.nodes[k as usize].prev;
      self.forget(k);
      if self.nodes[k as usize].place() != self.nodes[at as usize].place() {
        break;
      }
    }
    let (mut k, mut last) = (v, w);
    while self.nodes[k as usize].next != NONE {
      self.forget(k);
      last = k;
      k = self.nodes[k as usize].next;
      if self.nodes[k as usize].place() != self.nodes[v as usize].place() {
        break;
      }
    }
    last
  }

  fn forget(&mut self, u: u32) {
    let look = std::mem::take(&mut self.nodes[u as usize].look);
    if look.count > 0 {
      self.pieces -= look.count as usize;
      self.unknown += 1;
    }
  }

  /// Keeps the worst sample of every failing span. Returns `false` on early bailout.
  fn insert(&mut self) -> bool {
    // First what costs little: most strokes that need too many pieces are found out before anything is measured.
    let end = self.nodes.len() - 1;
    if self.split_from(self.nodes[end].prev, true).is_none() {
      return false;
    }
    let mut u = self.nodes[end].prev;
    let mut buf = [Piece::default(); MAX_PIECES];
    while u != NONE {
      let node = &self.nodes[u as usize];
      let prev = node.prev;
      let Keep { after, sample } = match self.check(u, &node.look, &mut buf) {
        Ok(pieces) => {
          let mut drawn = Measure::default();
          buf[..pieces].iter().for_each(|p| drawn.add(p));
          self.nodes[u as usize].drawn = drawn;
          u = prev;
          continue;
        }
        Err(keep) => keep,
      };
      let changed = self.keep(after, sample);
      if self.alive > self.limit {
        return false;
      }
      let Some(changed) = self.split_from(changed, false) else {
        return false;
      };
      u = self.later(u, changed);
    }
    true
  }

  /// All pieces of the checked curve; a pause counts for as many as it can have.
  fn measure(&self) -> Measure {
    let mut all = self.nodes[0].drawn;
    let mut u = self.nodes[0].next;
    while u != NONE {
      let n = &self.nodes[u as usize];
      if n.next != NONE {
        all.join(&n.drawn);
      }
      u = n.next;
    }
    all
  }

  /// Drops knots whose surrounding spans still hold without them, in `O(1)` per remove/restore.
  fn prune(&mut self) {
    // Limit repeated scans when successive removals grow one span across most of a long stroke.
    let mut budget = self.samples.len().saturating_mul(16);
    let mut u = self.nodes[0].next;
    while u != NONE {
      let next = self.nodes[u as usize].next;
      if next == NONE {
        break;
      }
      let prev = self.nodes[u as usize].prev;
      let up = self.nodes[u as usize].point;
      let pp = self.nodes[prev as usize].point;
      let np = self.nodes[next as usize].point;
      // Fast reject: a Catmull-Rom piece bends at most ~0.32 * chord from its chord.
      let dx = np.x - pp.x;
      let dy = np.y - pp.y;
      let chord2 = dx * dx + dy * dy;
      let px = up.x - pp.x;
      let py = up.y - pp.y;
      let t_proj = if chord2 > 0.0 {
        ((px * dx + py * dy) / chord2).clamp(0.0, 1.0)
      } else {
        0.0
      };
      let ex = px - dx * t_proj;
      let ey = py - dy * t_proj;
      if ex * ex + ey * ey > 0.14 * chord2 + 0.04 {
        u = next;
        continue;
      }

      // Tentatively unlink `u` in O(1).
      self.nodes[prev as usize].next = next;
      self.nodes[next as usize].prev = prev;

      // Fast check: verify the dropped knot `u` itself against the merged span `prev..next` before scanning all
      // samples in `prev..next` and its neighbours (rejects ~75% of unprunable knots in 1 point check).
      let mut hold = self.knot_fits_span(prev, u);
      if hold {
        let prev_at = [pp.x, pp.y];
        let before_prev = self.prev_distinct(self.nodes[prev as usize].prev, prev_at);
        let start = self.nodes[before_prev.unwrap_or(prev) as usize].sample;
        let end = self.nodes[next as usize].next;
        let end = self.nodes[if end == NONE { next } else { end } as usize].sample;
        budget = budget.saturating_sub((end - start) as usize);
        hold = budget > 0
          && self.worst(prev).is_none()
          && before_prev.is_none_or(|bp| self.worst(bp).is_none())
          && self.worst(next).is_none();
        if hold {
          let next_at = [np.x, np.y];
          let mut cur = self.nodes[next as usize].next;
          while cur != NONE {
            let cn = &self.nodes[cur as usize];
            if [cn.point.x, cn.point.y] != next_at {
              break;
            }
            if self.worst(cur).is_some() {
              hold = false;
              break;
            }
            cur = cn.next;
          }
        }
      }

      if hold {
        self.alive -= 1;
      } else {
        // Restore `u` in O(1).
        self.nodes[prev as usize].next = u;
        self.nodes[next as usize].prev = u;
        if budget == 0 {
          break;
        }
      }
      u = next;
    }
  }

  /// Fast single-point pre-check: whether dropped knot `dropped` stays within tolerance of span `u..next(u)`.
  fn knot_fits_span(&self, u: u32, dropped: u32) -> bool {
    let nu = &self.nodes[u as usize];
    let v = nu.next;
    let nv = &self.nodes[v as usize];
    let from = [nu.point.x, nu.point.y];
    let to = [nv.point.x, nv.point.y];
    let mut buf = [Piece::default(); MAX_PIECES];
    let line: &[Piece] = if from == to {
      buf[0] = Piece {
        a: from,
        b: to,
        ..Piece::default()
      };
      &buf[..1]
    } else {
      let before = self
        .prev_distinct(nu.prev, from)
        .map(|k| [self.nodes[k as usize].point.x, self.nodes[k as usize].point.y]);
      let after = self
        .next_distinct(nv.next, to)
        .map(|k| [self.nodes[k as usize].point.x, self.nodes[k as usize].point.y]);
      curve::span([before, after], [from, to], [0.0, 1.0], &mut buf)
    };
    let dn = &self.nodes[dropped as usize];
    let p = &dn.point;
    let mut best = (0.0f32, f32::INFINITY, 0usize);
    for (idx, piece) in line.iter().enumerate() {
      let (t, d2) = nearest_sq(piece, [p.x, p.y]);
      if d2 < best.1 {
        best = (t, d2, idx);
      }
    }
    let along = line[best.2].factor_at(best.0);
    best.1 <= FIT_TOLERANCE * FIT_TOLERANCE && channels(&nu.point, &nv.point, p, along) <= 1.0
  }

  /// The sample to keep because of span `u..next(u)`, or `None` if it holds.
  fn worst(&self, u: u32) -> Option<Keep> {
    if self.nodes[u as usize].next == NONE {
      return None;
    }
    let look = self.look(u, &mut Default::default());
    let middle = self.wide(u, &look).map(|sample| Keep { after: u, sample });
    middle.or_else(|| self.check(u, &look, &mut [Piece::default(); MAX_PIECES]).err())
  }

  /// The same for a span that is drawn as `look`, by the samples between its knots. How many pieces of `buf` it is if it
  /// holds.
  fn check(&self, u: u32, look: &Look, buf: &mut [Piece; MAX_PIECES]) -> Result<usize, Keep> {
    let nu = &self.nodes[u as usize];
    let v = nu.next;
    let nv = &self.nodes[v as usize];
    let from = [nu.point.x, nu.point.y];
    let to = [nv.point.x, nv.point.y];
    let line: &[Piece] = if from == to {
      buf[0] = Piece {
        a: from,
        b: to,
        ..Piece::default()
      };
      &buf[..1]
    } else {
      look.pieces([from, to], buf)
    };
    let first_real = nu.sample as usize + 1;
    let last_real_excl = nv.sample as usize;
    let keep = |k: usize| {
      Err(Keep {
        after: u,
        sample: k as u32,
      })
    };

    // Case A: no samples between `u` and `v`. The curve that was drawn there may have come from other places than the
    // knots around it.
    if first_real >= last_real_excl {
      let i = nu.sample as usize;
      let bent = |p: &Piece| p.bend[0].powi(2) + p.bend[1].powi(2) > 4.0 * BULGE * BULGE;
      if self.bulges.is_empty()
        || from == to
        || self.bulges[i] < 0.0
        || (self.bulges[i] <= BULGE && !line.iter().any(bent))
      {
        return Ok(line.len());
      }
      let off = beside(self.samples, i, line) > SHOWN_TOLERANCE2;
      let keep = if off { self.neighbour(u, v) } else { None };
      return keep.map_or(Ok(line.len()), Err);
    }

    // A close point on a shallow single piece suffices, without solving for the nearest point.
    if from != to
      && let [piece] = line
      && piece.bend[0] * piece.bend[0] + piece.bend[1] * piece.bend[1] <= 4. * 0.12 * 0.12
    {
      let a = &nu.point;
      let b = &nv.point;
      let fa = a.factor();
      let df = b.factor() - fa;
      let dx = b.x - a.x;
      let dy = b.y - a.y;
      let inv = (dx * dx + dy * dy).recip();
      let [bx, by] = piece.bend;
      let bend = 2. * (dx * bx + dy * by) * inv;
      for (k, p) in self.samples[first_real..last_real_excl].iter().enumerate() {
        let px = p.x - a.x;
        let py = p.y - a.y;
        let s = ((dx * px + dy * py) * inv).clamp(0., 1.);
        let t = s - bend * s * (1. - s);
        let off = 2. * t * (1. - t);
        let ex = px - dx * t - bx * off;
        let ey = py - dy * t - by * off;
        let d2 = ex * ex + ey * ey;
        if d2 > FIT_TOLERANCE * FIT_TOLERANCE
          || !pressure_ok(a.pressure, b.pressure, p.pressure, t)
          || (fa + df * t - p.factor()).abs() > FACTOR_TOLERANCE
          || channels_angles(a, b, p, t) > 1.
        {
          return keep(first_real + k);
        }
      }
      return self.gap(u, line).map_or(Ok(line.len()), Err);
    }
    // Case B: real samples `first_real..last_real_excl` lie between `u` and `v`.
    let a = &nu.point;
    let b = &nv.point;
    let fa = a.factor();
    let df = b.factor() - fa;
    let no_angles = a.tilt.is_none() && b.tilt.is_none() && a.azimuth.is_none() && b.azimuth.is_none();
    let chan = |p: &InkPoint, t: f32| -> f32 {
      let mut e = (fa + t * df - p.factor()).abs() * (1.0 / FACTOR_TOLERANCE);
      e = e.max(match (a.pressure, b.pressure, p.pressure) {
        (None, None, None) => 0.0,
        (Some(va), Some(vb), Some(vp)) => (va + t * (vb - va) - vp).abs() * (1.0 / PRESSURE_TOLERANCE),
        _ => f32::INFINITY,
      });
      if no_angles {
        if p.tilt.is_some() || p.azimuth.is_some() {
          return f32::INFINITY;
        }
        e
      } else {
        e.max(channels_angles(a, b, p, t))
      }
    };
    let (mut worst, mut found) = (1.0f32, None);
    let inv_tol2 = 1.0 / (FIT_TOLERANCE * FIT_TOLERANCE);
    let both_p = a.pressure.zip(b.pressure);
    let pass_fast = |p: &InkPoint, d2: f32, along: f32| -> bool {
      d2 <= 0.01
        && (fa + along * df - p.factor()).abs() <= FACTOR_TOLERANCE
        && match (both_p, p.pressure) {
          (Some((va, vb)), Some(vp)) => (va + along * (vb - va) - vp).abs() <= PRESSURE_TOLERANCE,
          _ => pressure_ok(a.pressure, b.pressure, p.pressure, along),
        }
        && no_angles
        && p.tilt.is_none()
        && p.azimuth.is_none()
    };
    if let [piece] = line
      && from != to
    {
      let pc = PieceCheck::new(piece);
      for (offset, p) in self.samples[first_real..last_real_excl].iter().enumerate() {
        let (t, d2) = pc.nearest_sq([p.x, p.y]);
        if pass_fast(p, d2, t) {
          continue;
        }
        let d_err = if d2 * inv_tol2 > worst * worst {
          d2.sqrt() * (1.0 / FIT_TOLERANCE)
        } else {
          0.0
        };
        let error = d_err.max(chan(p, t));
        if error > worst {
          (worst, found) = (error, Some(first_real + offset));
        }
      }
    } else {
      let mut checks = [PieceCheck::EMPTY; MAX_PIECES];
      for (dst, src) in checks.iter_mut().zip(line.iter()) {
        *dst = PieceCheck::new(src);
      }
      let checks = &checks[..line.len()];
      let mut on = 0usize;
      for (offset, p) in self.samples[first_real..last_real_excl].iter().enumerate() {
        let mut near = checks[on].nearest_sq([p.x, p.y]);
        while let Some(next) = checks.get(on + 1).map(|c| c.nearest_sq([p.x, p.y])) {
          if next.1 > near.1 {
            break;
          }
          near = next;
          on += 1;
        }
        let (t, d2) = near;
        let along = checks[on].factor_at(t);
        if pass_fast(p, d2, along) {
          continue;
        }
        let d_err = if d2 * inv_tol2 > worst * worst {
          d2.sqrt() * (1.0 / FIT_TOLERANCE)
        } else {
          0.0
        };
        let error = d_err.max(chan(p, along));
        if error > worst {
          (worst, found) = (error, Some(first_real + offset));
        }
      }
    }
    if let Some(k) = found {
      return keep(k);
    }
    self.gap(u, line).map_or(Ok(line.len()), Err)
  }

  /// The sample beside the gap of span `u..next(u)` where the curve that was drawn leaves `line` farthest, if too far.
  fn gap(&self, u: u32, line: &[Piece]) -> Option<Keep> {
    if self.bulges.is_empty() {
      return None;
    }
    let from = self.nodes[u as usize].sample as usize;
    let to = self.nodes[self.nodes[u as usize].next as usize].sample as usize;
    let mut worst = (SHOWN_TOLERANCE2, None);
    for i in (from..to).filter(|&i| self.bulges[i] >= 0.) {
      let off = beside(self.samples, i, line);
      if off > worst.0 {
        worst = (off, Some(if i > from { i } else { i + 1 }));
      }
    }
    worst.1.map(|k| Keep {
      after: u,
      sample: k as u32,
    })
  }

  /// The sample next to `u` or `v`, two knots without samples between them, that the direction there came from while the
  /// pen wrote, if it is no knot.
  fn neighbour(&self, u: u32, v: u32) -> Option<Keep> {
    let [nu, nv] = [u, v].map(|k| &self.nodes[k as usize]);
    let place = |n: &Node| [n.point.x, n.point.y];
    let (a, b) = (&self.samples[nu.sample as usize], &self.samples[nv.sample as usize]);
    let before = (0..nu.sample).rev().find(|&k| !one_place(&self.samples[k as usize], a));
    let after = (nv.sample + 1..self.samples.len() as u32).find(|&k| !one_place(&self.samples[k as usize], b));
    if let Some(k) = before
      && let Some(mut at) = self.prev_distinct(nu.prev, place(nu))
      && self.nodes[at as usize].sample < k
    {
      while self.nodes[self.nodes[at as usize].next as usize].sample < k {
        at = self.nodes[at as usize].next;
      }
      return Some(Keep { after: at, sample: k });
    }
    if let Some(k) = after
      && let Some(at) = self.next_distinct(nv.next, place(nv))
      && self.nodes[at as usize].sample > k
    {
      let mut at = self.nodes[at as usize].prev;
      while self.nodes[at as usize].sample > k {
        at = self.nodes[at as usize].prev;
      }
      return Some(Keep { after: at, sample: k });
    }
    None
  }

  fn collect(&self) -> Vec<InkPoint> {
    let mut out = Vec::with_capacity(self.alive);
    let mut u = 0u32;
    while u != NONE {
      let n = &self.nodes[u as usize];
      out.push(n.point);
      u = n.next;
    }
    out
  }

  fn collect_stroke_points(&self) -> StrokePoints {
    let mut u = 0u32;
    let next = |_| {
      let n = &self.nodes[u as usize];
      u = n.next;
      n.point
    };
    StrokePoints::of_canonical(self.alive, (0..self.alive).map(next))
  }
}

/// Loop-invariant piece geometry for checking many samples against one piece.
#[derive(Clone, Copy)]
struct PieceCheck {
  ax: f32,
  ay: f32,
  dx: f32,
  dy: f32,
  h: f32,
  inv_h: f32,
  bx: f32,
  by: f32,
  k_bend: f32,
  min_den: f32,
  f0: f32,
  df: f32,
  straight: bool,
}

impl PieceCheck {
  const EMPTY: Self = Self {
    ax: 0.0,
    ay: 0.0,
    dx: 0.0,
    dy: 0.0,
    h: 0.0,
    inv_h: 0.0,
    bx: 0.0,
    by: 0.0,
    k_bend: 0.0,
    min_den: 0.0,
    f0: 0.0,
    df: 0.0,
    straight: true,
  };

  #[inline(always)]
  fn new(piece: &Piece) -> Self {
    let dx = piece.b[0] - piece.a[0];
    let dy = piece.b[1] - piece.a[1];
    let h = dx * dx + dy * dy;
    let inv_h = if h > 0.0 { 1.0 / h } else { 0.0 };
    let (bx, by) = (piece.bend[0], piece.bend[1]);
    Self {
      ax: piece.a[0],
      ay: piece.a[1],
      dx,
      dy,
      h,
      inv_h,
      bx,
      by,
      k_bend: (bx * dx + by * dy) * inv_h,
      min_den: 0.25 * h,
      f0: piece.factors[0],
      df: piece.factors[1] - piece.factors[0],
      straight: piece.is_straight(),
    }
  }

  #[inline(always)]
  fn factor_at(&self, t: f32) -> f32 {
    self.f0 + self.df * t
  }

  #[inline(always)]
  fn nearest_sq(&self, p: [f32; 2]) -> (f32, f32) {
    let qx = p[0] - self.ax;
    let qy = p[1] - self.ay;
    if self.h == 0.0 {
      return (0.0, qx * qx + qy * qy);
    }
    let s = ((qx * self.dx + qy * self.dy) * self.inv_h).clamp(0.0, 1.0);
    if self.straight {
      let ox = qx - self.dx * s;
      let oy = qy - self.dy * s;
      return (s, ox * ox + oy * oy);
    }
    let mut t = (s - 2.0 * self.k_bend * s * (1.0 - s) * (1.0 - 2.0 * self.k_bend * (1.0 - 2.0 * s))).clamp(0.0, 1.0);
    let w1 = 2.0 - 2.0 * t;
    let ox = qx - (self.dx + self.bx * w1) * t;
    let oy = qy - (self.dy + self.by * w1) * t;
    let d2 = ox * ox + oy * oy;
    if d2 < 0.01 {
      return (t, d2);
    }
    let w2 = 2.0 - 4.0 * t;
    let tx = self.dx + self.bx * w2;
    let ty = self.dy + self.by * w2;
    let den = (tx * tx + ty * ty + 4.0 * (ox * self.bx + oy * self.by)).max(self.min_den);
    t = (t + (ox * tx + oy * ty) / den).clamp(0.0, 1.0);
    let w3 = 2.0 - 2.0 * t;
    let fx = qx - (self.dx + self.bx * w3) * t;
    let fy = qy - (self.dy + self.by * w3) * t;
    (t, fx * fx + fy * fy)
  }
}

/// Fast nearest `(t, dist_sq)` to `piece` without `sqrt` (uses polynomial init + 1 Newton step for bent pieces).
#[inline(always)]
fn nearest_sq(piece: &Piece, p: [f32; 2]) -> (f32, f32) {
  PieceCheck::new(piece).nearest_sq(p)
}

/// Error of what `p` has besides its place when it is dropped `t` of the way from `a` to `b`, scaled so that 1 is the
/// largest allowed.
#[inline]
fn channels(a: &InkPoint, b: &InkPoint, p: &InkPoint, t: f32) -> f32 {
  let channel = |va: Option<f32>, vb: Option<f32>, vp: Option<f32>, tolerance: f32| match (va, vb, vp) {
    (None, None, None) => 0.0,
    (Some(va), Some(vb), Some(vp)) => (va + t * (vb - va) - vp).abs() / tolerance,
    _ => f32::INFINITY,
  };
  let df = (a.factor() + t * (b.factor() - a.factor()) - p.factor()).abs() / FACTOR_TOLERANCE;
  df.max(channel(a.pressure, b.pressure, p.pressure, PRESSURE_TOLERANCE))
    .max(channels_angles(a, b, p, t))
}

#[inline]
fn channels_angles(a: &InkPoint, b: &InkPoint, p: &InkPoint, t: f32) -> f32 {
  let channel = |va: Option<f32>, vb: Option<f32>, vp: Option<f32>, tolerance: f32| match (va, vb, vp) {
    (None, None, None) => 0.0,
    (Some(va), Some(vb), Some(vp)) => (va + t * (vb - va) - vp).abs() / tolerance,
    _ => f32::INFINITY,
  };
  channel(a.tilt, b.tilt, p.tilt, ANGLE_TOLERANCE).max(channel(a.azimuth, b.azimuth, p.azimuth, ANGLE_TOLERANCE))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn excursion_between_equal_endpoints_is_not_a_pause() {
    let points = [InkPoint::new(0., 0.), InkPoint::new(1., 1.), InkPoint::new(0., 0.)];
    let fitter = Fit::from_seed(&points, &[0, 2], 8, &[]);
    assert_eq!(fitter.worst(0), Some(Keep { after: 0, sample: 1 }));
  }

  #[test]
  fn long_gentle_arch_is_not_collinear() {
    let points = [InkPoint::new(0., 0.), InkPoint::new(50., 0.18), InkPoint::new(100., 0.)];
    assert!(!is_collinear(&points, &[0, 1, 2]));
  }

  #[test]
  fn pause_keeps_peak_and_angle_in_time_order() {
    let points = [0, 1, 2, 3].map(|i| InkPoint {
      pressure: Some(if i == 1 { 1. } else { 0.1 }),
      tilt: Some(if i >= 2 { 0.6 } else { 0. }),
      t_ms: Some(i),
      ..InkPoint::new(0., 0.)
    });
    let pause = collapse(&points);
    assert_eq!(pause.iter().map(|p| p.t_ms.unwrap()).collect::<Vec<_>>(), [0, 1, 2]);
  }
}
