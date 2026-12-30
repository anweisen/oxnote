//! Hit testing against stroke capsules (round-capped segments whose radius follows point width, as drawn), flat-ended
//! strokes (M18-10), and lasso polygons.

use oxnote_core::curve::{self, MAX_PIECES, Piece};
use oxnote_core::{Point, Rect, Stroke};

use crate::style::{max_radius, radius, radius_at};

/// A lasso selects a stroke when at least this fraction of its points lies inside.
pub const LASSO_FRACTION: f32 = 0.6;

type P = (f32, f32);

fn sub(a: P, b: P) -> P {
  (a.0 - b.0, a.1 - b.1)
}

fn dot(a: P, b: P) -> f32 {
  a.0 * b.0 + a.1 * b.1
}

pub(crate) fn point_segment_distance_sq(p: P, a: P, b: P) -> f32 {
  let ab = sub(b, a);
  let len2 = dot(ab, ab);
  let t = if len2 > 0.0 {
    (dot(sub(p, a), ab) / len2).clamp(0.0, 1.0)
  } else {
    0.0
  };
  let d = sub(p, (a.0 + t * ab.0, a.1 + t * ab.1));
  dot(d, d)
}

pub fn point_segment_distance(p: P, a: P, b: P) -> f32 {
  point_segment_distance_sq(p, a, b).sqrt()
}

/// Closest points of segments `p0..p1` and `q0..q1`: (squared distance, parameter on p, parameter on q).
pub(crate) fn segment_segment_sq(p0: P, p1: P, q0: P, q1: P) -> (f32, f32, f32) {
  let d1 = sub(p1, p0);
  let d2 = sub(q1, q0);
  let r = sub(p0, q0);
  let (a, e, f) = (dot(d1, d1), dot(d2, d2), dot(d2, r));
  let eps = 1e-12;
  let (s, t) = if a <= eps && e <= eps {
    (0.0, 0.0)
  } else if a <= eps {
    (0.0, (f / e).clamp(0.0, 1.0))
  } else {
    let c = dot(d1, r);
    if e <= eps {
      ((-c / a).clamp(0.0, 1.0), 0.0)
    } else {
      let b = dot(d1, d2);
      let denom = a * e - b * b;
      let mut s = if denom > eps {
        ((b * f - c * e) / denom).clamp(0.0, 1.0)
      } else {
        0.0
      };
      let mut t = (b * s + f) / e;
      if t < 0.0 {
        t = 0.0;
        s = (-c / a).clamp(0.0, 1.0);
      } else if t > 1.0 {
        t = 1.0;
        s = ((b - c) / a).clamp(0.0, 1.0);
      }
      (s, t)
    }
  };
  let cp = (p0.0 + d1.0 * s, p0.1 + d1.1 * s);
  let cq = (q0.0 + d2.0 * t, q0.1 + d2.1 * t);
  let d = sub(cp, cq);
  (dot(d, d), s, t)
}

/// Closest points of segments `p0..p1` and `q0..q1`: (distance, parameter on p, parameter on q).
pub fn segment_segment(p0: P, p1: P, q0: P, q1: P) -> (f32, f32, f32) {
  let (d2, s, t) = segment_segment_sq(p0, p1, q0, q1);
  (d2.sqrt(), s, t)
}

/// When one end disc contains the other, the whole tapered capsule is that disc.
pub fn containing_disc(p: [f32; 2], q: [f32; 2], rp: f32, rq: f32) -> Option<([f32; 2], f32)> {
  let dx = p[0] - q[0];
  let dy = p[1] - q[1];
  (dx * dx + dy * dy <= (rp - rq).powi(2)).then_some(if rp >= rq { (p, rp) } else { (q, rq) })
}

/// Exact signed distance from point `p` to a tapered capsule `a..b` with radii `ra..rb` (matching `shapes.wgsl`).
fn sd_tapered_capsule(p: P, a: [f32; 2], b: [f32; 2], ra: f32, rb: f32) -> f32 {
  let (pbx, pby) = (b[0] - a[0], b[1] - a[1]);
  let (pax, pay) = (p.0 - a[0], p.1 - a[1]);
  let h = pbx * pbx + pby * pby;
  let bd = ra - rb;
  if h <= bd * bd + 1e-4 {
    return (pax.hypot(pay) - ra).min((p.0 - b[0]).hypot(p.1 - b[1]) - rb);
  }
  let qx = (pax * pby - pay * pbx).abs() / h;
  let qy = (pax * pbx + pay * pby) / h;
  let cx = (h - bd * bd).sqrt();
  let k = cx * qy - bd * qx;
  let n = qx * qx + qy * qy;
  if k < 0.0 {
    (h * n).sqrt() - ra
  } else if k > cx {
    (h * (n + 1.0 - 2.0 * qy)).sqrt() - rb
  } else {
    cx * qx + bd * qy - ra
  }
}

pub(crate) fn capsule_hits(p: [f32; 2], q: [f32; 2], rp: f32, rq: f32, a: P, b: P, radius: f32) -> bool {
  if a == b {
    if rp == rq {
      let lim = rp + radius;
      return lim >= 0.0 && point_segment_distance_sq(a, (p[0], p[1]), (q[0], q[1])) <= lim * lim;
    }
    return sd_tapered_capsule(a, p, q, rp, rq) <= radius;
  }
  if let Some(([x, y], r)) = containing_disc(p, q, rp, rq) {
    let lim = r + radius;
    return lim >= 0.0 && point_segment_distance_sq((x, y), a, b) <= lim * lim;
  }
  let (d2, s, _) = segment_segment_sq((p[0], p[1]), (q[0], q[1]), a, b);
  let lim = rp + s * (rq - rp) + radius;
  lim >= 0.0 && d2 <= lim * lim
}

/// Farthest the lines a bent piece is cut into for a hit test lie from it, in points.
const HIT_FLATNESS_PT: f32 = 0.02;

/// Whether a capsule of `radius` around `a..b` touches the ink from point `i` of `n` to the next one, drawn as a curve
/// or straight; `at` gives the place of a point and the radius of its ink.
pub(crate) fn span_hits(
  at: impl Fn(usize) -> [f32; 3],
  [i, n]: [usize; 2],
  curved: bool,
  [a, b]: [P; 2],
  radius: f32,
) -> bool {
  let ([px, py, rp], [qx, qy, rq]) = (at(i), at((i + 1).min(n - 1)));
  let (p, q) = ([px, py], [qx, qy]);
  if !curved || p == q || !px.is_finite() || !py.is_finite() || !qx.is_finite() || !qy.is_finite() {
    return capsule_hits(p, q, rp, rq, a, b, radius);
  }
  let is_point = a == b;
  // Squared chord distance rejects far spans and accepts guaranteed hits without `sqrt` or `curve::span`.
  let (d2, chord_s) = if is_point {
    (point_segment_distance_sq(a, (px, py), (qx, qy)), 0.0)
  } else {
    let (d2, s, _) = segment_segment_sq((px, py), (qx, qy), a, b);
    (d2, s)
  };
  let far = curve::chord_reach(qx - px, qy - py);
  let (wide, narrow) = (rp.max(rq), rp.min(rq));
  let hi = wide + radius + far;
  if hi < 0.0 || d2 > hi * hi {
    return false;
  }
  let lo = narrow + radius - far;
  if lo >= 0.0 && d2 <= lo * lo {
    return true;
  }
  span_hits_curved(at, [i, n], [p, q], [rp, rq], [a, b], radius, [d2, chord_s])
}

/// Exact curved hit test for a span already known to lie in the grazing band around `a..b`, with precomputed squared
/// chord distance `d2` (and chord parameter `chord_s` when `a != b`).
pub(crate) fn span_hits_curved(
  at: impl Fn(usize) -> [f32; 3],
  [i, n]: [usize; 2],
  [p, q]: [[f32; 2]; 2],
  [rp, rq]: [f32; 2],
  [a, b]: [P; 2],
  radius: f32,
  [d2, chord_s]: [f32; 2],
) -> bool {
  let is_point = a == b;
  let place = |k: usize| {
    let [x, y, _] = at(k);
    (x.is_finite() && y.is_finite()).then_some([x, y])
  };
  let before = if i > 0 {
    let prev = at(i - 1);
    if [prev[0], prev[1]] != p && prev[0].is_finite() && prev[1].is_finite() {
      Some([prev[0], prev[1]])
    } else {
      (0..i).rev().filter_map(place).find(|k| *k != p)
    }
  } else {
    None
  };
  let after = if i + 2 < n {
    let next = at(i + 2);
    if [next[0], next[1]] != q && next[0].is_finite() && next[1].is_finite() {
      Some([next[0], next[1]])
    } else {
      (i + 2..n).filter_map(place).find(|k| *k != q)
    }
  } else {
    None
  };
  let mut buf = [Piece::default(); MAX_PIECES];
  let pieces = curve::span([before, after], [p, q], [rp, rq], &mut buf);
  let single = pieces.len() == 1;
  pieces.iter().any(|piece| {
    let [ra, rb] = piece.factors;
    if piece.is_straight() {
      if single && !is_point && containing_disc(piece.a, piece.b, ra, rb).is_none() {
        let lim = ra + chord_s * (rb - ra) + radius;
        return lim >= 0.0 && d2 <= lim * lim;
      }
      return capsule_hits(piece.a, piece.b, ra, rb, a, b, radius);
    }
    let (bx, by) = (piece.bend[0].abs(), piece.bend[1].abs());
    let half_bend_hi = 0.5 * (bx.max(by) + 0.42 * bx.min(by));
    let max_r = ra.max(rb);
    let min_r = ra.min(rb);
    let piece_d2 = if single {
      d2
    } else if is_point {
      point_segment_distance_sq(a, (piece.a[0], piece.a[1]), (piece.b[0], piece.b[1]))
    } else {
      segment_segment_sq((piece.a[0], piece.a[1]), (piece.b[0], piece.b[1]), a, b).0
    };
    let hi = max_r + radius + half_bend_hi;
    if hi < 0.0 || piece_d2 > hi * hi {
      return false;
    }
    let lo = min_r + radius - half_bend_hi;
    if lo >= 0.0 && piece_d2 <= lo * lo {
      return true;
    }
    if is_point && ra == rb {
      let (t, d) = piece.nearest([a.0, a.1]);
      return d <= piece.factor_at(t) + radius;
    }
    let half_bend = 0.5 * (piece.bend[0] * piece.bend[0] + piece.bend[1] * piece.bend[1]).sqrt();
    if half_bend <= HIT_FLATNESS_PT {
      return capsule_hits(piece.a, piece.b, ra, rb, a, b, radius);
    }
    // Check the two halves `a..mid` and `mid..b` first: their deviation from the curve is `0.25 * half_bend`.
    let mid = piece.at(0.5);
    let rm = 0.5 * (ra + rb);
    let q_bend = 0.25 * half_bend;
    let half_check = |u: [f32; 2], v: [f32; 2], ru: f32, rv: f32| -> Option<bool> {
      let hd2 = if is_point {
        point_segment_distance_sq(a, (u[0], u[1]), (v[0], v[1]))
      } else {
        segment_segment_sq((u[0], u[1]), (v[0], v[1]), a, b).0
      };
      let h_hi = ru.max(rv) + radius + q_bend;
      if h_hi < 0.0 || hd2 > h_hi * h_hi {
        return Some(false);
      }
      let h_lo = ru.min(rv) + radius - q_bend;
      if h_lo >= 0.0 && hd2 <= h_lo * h_lo {
        return Some(true);
      }
      None
    };
    let h1 = half_check(piece.a, mid, ra, rm);
    if h1 == Some(true) {
      return true;
    }
    let h2 = half_check(mid, piece.b, rm, rb);
    if h2 == Some(true) {
      return true;
    }
    if h1 == Some(false) && h2 == Some(false) {
      return false;
    }
    let steps = (half_bend / HIT_FLATNESS_PT).sqrt().ceil().clamp(1.0, 64.0) as usize;
    let inv = 1.0 / steps as f32;
    let (mut prev_p, mut prev_r) = (piece.a, ra);
    for step in 1..=steps {
      let t = step as f32 * inv;
      let (next_p, next_r) = if step == steps {
        (piece.b, rb)
      } else {
        (piece.at(t), piece.factor_at(t))
      };
      if capsule_hits(prev_p, next_p, prev_r, next_r, a, b, radius) {
        return true;
      }
      (prev_p, prev_r) = (next_p, next_r);
    }
    false
  })
}

/// Exact distance from segment `u0..u1` to axis-aligned box `[-hx, hx] x [-hy, hy]`.
fn segment_aabb_distance(u0: P, u1: P, hx: f32, hy: f32) -> f32 {
  // Liang-Barsky slab intersection test
  let (mut t0, mut t1) = (0.0f32, 1.0f32);
  let (dx, dy) = (u1.0 - u0.0, u1.1 - u0.1);
  let mut clip = |p: f32, q: f32| -> bool {
    if p.abs() <= 1e-12 {
      return q >= 0.0;
    }
    let t = q / p;
    if p < 0.0 {
      if t > t1 {
        return false;
      }
      t0 = t0.max(t);
    } else {
      if t < t0 {
        return false;
      }
      t1 = t1.min(t);
    }
    true
  };
  if clip(-dx, u0.0 + hx) && clip(dx, hx - u0.0) && clip(-dy, u0.1 + hy) && clip(dy, hy - u0.1) && t0 <= t1 {
    return 0.0;
  }
  let pt_box = |u: P| (u.0.abs() - hx).max(0.0).hypot((u.1.abs() - hy).max(0.0));
  let mut d = pt_box(u0).min(pt_box(u1));
  for c in [(-hx, -hy), (hx, -hy), (hx, hy), (-hx, hy)] {
    d = d.min(point_segment_distance(c, u0, u1));
  }
  d
}

/// Exact distance from segment `u0..u1` to a convex CCW polygon `poly`.
fn segment_convex_distance(u0: P, u1: P, poly: &[P]) -> f32 {
  let inside = |p: P| {
    poly.iter().enumerate().all(|(i, &a)| {
      let b = poly[(i + 1) % poly.len()];
      (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0) >= -1e-6
    })
  };
  if inside(u0) || inside(u1) {
    return 0.0;
  }
  let mut d = f32::INFINITY;
  for (i, &a) in poly.iter().enumerate() {
    let b = poly[(i + 1) % poly.len()];
    d = d.min(segment_segment(u0, u1, a, b).0);
  }
  d
}

/// Whether a capsule of `radius` around `a..b` touches segment `p..q` (radii `rp`, `rq`) with optional flat ends.
#[allow(clippy::too_many_arguments)]
pub(crate) fn segment_hits(
  p: [f32; 2],
  q: [f32; 2],
  rp: f32,
  rq: f32,
  flat_p: bool,
  flat_q: bool,
  a: P,
  b: P,
  radius: f32,
) -> bool {
  if !flat_p && !flat_q {
    return capsule_hits(p, q, rp, rq, a, b, radius);
  }
  if !flat_p && point_segment_distance((p[0], p[1]), a, b) <= rp + radius {
    return true;
  }
  if !flat_q && point_segment_distance((q[0], q[1]), a, b) <= rq + radius {
    return true;
  }
  let (dx, dy) = (q[0] - p[0], q[1] - p[1]);
  let len = dx.hypot(dy);
  let (dir_x, dir_y) = if len > 0.0 { (dx / len, dy / len) } else { (1.0, 0.0) };
  let (nx, ny) = (-dir_y, dir_x);
  let (mx, my) = (0.5 * (p[0] + q[0]), 0.5 * (p[1] + q[1]));
  let to_local = |v: P| {
    let (vx, vy) = (v.0 - mx, v.1 - my);
    (vx * dir_x + vy * dir_y, vx * nx + vy * ny)
  };
  let (u0, u1) = (to_local(a), to_local(b));
  let hx = 0.5 * len;
  let d = if (rp - rq).abs() <= 1e-6 {
    segment_aabb_distance(u0, u1, hx, rp)
  } else {
    segment_convex_distance(u0, u1, &[(-hx, -rp), (hx, -rq), (hx, rq), (-hx, rp)])
  };
  d <= radius
}

/// Exact painted bounding box `[x0, y0, x1, y1]` of one segment `a..b` with radii `ra`, `rb` and optional flat ends.
#[inline]
pub fn segment_bounds(a: [f32; 2], b: [f32; 2], ra: f32, rb: f32, flat_a: bool, flat_b: bool) -> [f32; 4] {
  if !flat_a && !flat_b {
    return [
      (a[0] - ra).min(b[0] - rb),
      (a[1] - ra).min(b[1] - rb),
      (a[0] + ra).max(b[0] + rb),
      (a[1] + ra).max(b[1] + rb),
    ];
  }
  let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
  let (anx, any) = if dy == 0.0 {
    (0.0, 1.0)
  } else if dx == 0.0 {
    (1.0, 0.0)
  } else {
    let inv = 1.0 / (dx * dx + dy * dy).sqrt();
    (dy.abs() * inv, dx.abs() * inv)
  };
  let (eax, eay) = if flat_a { (ra * anx, ra * any) } else { (ra, ra) };
  let (ebx, eby) = if flat_b { (rb * anx, rb * any) } else { (rb, rb) };
  [
    (a[0] - eax).min(b[0] - ebx),
    (a[1] - eay).min(b[1] - eby),
    (a[0] + eax).max(b[0] + ebx),
    (a[1] + eay).max(b[1] + eby),
  ]
}

/// Painted bounds of `stroke` drawn at `origin`: flat-ended strokes have no round-cap overhang past their ends.
pub fn stroke_bounds(stroke: &Stroke, origin: Point) -> Option<Rect> {
  if !stroke.flat_ends {
    let r = stroke.bounds()?;
    let m = max_radius(stroke);
    return Some(Rect::new(
      r.origin.x + origin.x - m,
      r.origin.y + origin.y - m,
      r.size.width + 2.0 * m,
      r.size.height + 2.0 * m,
    ));
  }
  let pts = &stroke.points;
  let xy = pts.xy();
  let n = xy.len();
  if n == 0 {
    return None;
  }
  let segs = n.saturating_sub(1).max(1);
  let mut acc = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
  for i in 0..segs {
    let j = (i + 1).min(n - 1);
    let b = segment_bounds(
      xy[i],
      xy[j],
      radius_at(stroke.width, pts, i),
      radius_at(stroke.width, pts, j),
      i == 0,
      j == n - 1,
    );
    acc = [acc[0].min(b[0]), acc[1].min(b[1]), acc[2].max(b[2]), acc[3].max(b[3])];
  }
  Some(Rect::new(
    acc[0] + origin.x,
    acc[1] + origin.y,
    acc[2] - acc[0],
    acc[3] - acc[1],
  ))
}

/// `x0, y0, x1, y1` that the ink of `stroke` drawn at `origin` does not leave, none without points. Meant for looking
/// through all strokes of a page: it may be a little too large where the width changes, and for
/// curves.
pub fn ink_area(stroke: &Stroke, origin: Point) -> Option<[f32; 4]> {
  if stroke.flat_ends {
    let r = stroke_bounds(stroke, origin)?;
    return Some([r.origin.x, r.origin.y, r.right(), r.bottom()]);
  }
  let r = radius(stroke.width, stroke.points.factor_at_most());
  let around = |[x0, y0, x1, y1]: [f32; 4]| {
    [
      x0 + origin.x - r,
      y0 + origin.y - r,
      x1 + origin.x + r,
      y1 + origin.y + r,
    ]
  };
  if stroke.is_curved() {
    return curve::area(&stroke.points).map(around);
  }
  let (mut lo, mut hi) = ([[f32::INFINITY; 2]; 4], [[f32::NEG_INFINITY; 2]; 4]);
  let mut take = |i: usize, p: [f32; 2]| {
    for k in 0..2 {
      lo[i][k] = if p[k] < lo[i][k] { p[k] } else { lo[i][k] };
      hi[i][k] = if p[k] > hi[i][k] { p[k] } else { hi[i][k] };
    }
  };
  let (fours, rest) = stroke.points.xy().as_chunks::<4>();
  for four in fours {
    for (i, p) in four.iter().enumerate() {
      take(i, *p);
    }
  }
  rest.iter().for_each(|p| take(0, *p));
  let [x0, y0] = [0, 1].map(|k| lo.iter().map(|p| p[k]).fold(f32::INFINITY, f32::min));
  let [x1, y1] = [0, 1].map(|k| hi.iter().map(|p| p[k]).fold(f32::NEG_INFINITY, f32::max));
  (x0 <= x1).then(|| around([x0, y0, x1, y1]))
}

/// Whether a capsule of `radius` around `a..b` (page points) touches `stroke` drawn at `origin`.
pub fn stroke_hits_segment(stroke: &Stroke, origin: Point, a: Point, b: Point, radius_pt: f32) -> bool {
  let pts = &stroke.points;
  let xy = pts.xy();
  let curved = stroke.is_curved() && xy.iter().all(|&[x, y]| x.is_finite() && y.is_finite());
  let (a, b) = ((a.x - origin.x, a.y - origin.y), (b.x - origin.x, b.y - origin.y));
  let n = xy.len();
  if stroke.flat_ends {
    let segs = n.saturating_sub(1).max(usize::from(n > 0));
    return (0..segs).any(|i| {
      let j = (i + 1).min(n - 1);
      let (p, q) = (xy[i], xy[j]);
      let (rp, rq) = (radius_at(stroke.width, pts, i), radius_at(stroke.width, pts, j));
      segment_hits(
        p,
        q,
        rp,
        rq,
        stroke.flat_ends && i == 0,
        stroke.flat_ends && j == n - 1,
        a,
        b,
        radius_pt,
      )
    });
  }
  let at = |i: usize| [xy[i][0], xy[i][1], radius_at(stroke.width, pts, i)];
  (0..n.saturating_sub(1).max(usize::from(n > 0))).any(|i| span_hits(at, [i, n], curved, [a, b], radius_pt))
}

pub fn stroke_hits_point(stroke: &Stroke, origin: Point, p: Point, radius_pt: f32) -> bool {
  stroke_hits_segment(stroke, origin, p, p, radius_pt)
}

/// Even-odd rule; the polygon closes itself.
pub fn point_in_polygon(polygon: &[Point], p: Point) -> bool {
  let mut inside = false;
  let n = polygon.len();
  let mut j = n.wrapping_sub(1);
  for i in 0..n {
    let (a, b) = (polygon[i], polygon[j]);
    if (a.y > p.y) != (b.y > p.y) && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x {
      inside = !inside;
    }
    j = i;
  }
  inside
}

/// Whether the lasso `polygon` (page points) selects `stroke` drawn at `origin`: [`LASSO_FRACTION`] of its points
/// inside (for flat-ended strokes, sampled across their painted width including the flat corners).
pub fn lasso_selects(polygon: &[Point], stroke: &Stroke, origin: Point) -> bool {
  if stroke.points.is_empty() || polygon.len() < 3 {
    return false;
  }
  if stroke.flat_ends {
    let pts = &stroke.points;
    let xy = pts.xy();
    let n = xy.len();
    let segs = n.saturating_sub(1).max(1);
    let (mut inside, mut total) = (0usize, 0usize);
    for i in 0..segs {
      let j = (i + 1).min(n - 1);
      let (p, q) = (xy[i], xy[j]);
      let (rp, rq) = (radius_at(stroke.width, pts, i), radius_at(stroke.width, pts, j));
      let (dx, dy) = (q[0] - p[0], q[1] - p[1]);
      let len = dx.hypot(dy);
      let (nx, ny) = if len > 0.0 { (-dy / len, dx / len) } else { (0.0, 1.0) };
      let ts: &[f32] = if n == 1 { &[0.0] } else { &[0.0, 0.5, 1.0] };
      for &t in ts {
        let cx = p[0] + t * dx + origin.x;
        let cy = p[1] + t * dy + origin.y;
        let r = rp + t * (rq - rp);
        for s in [-1.0f32, 0.0, 1.0] {
          total += 1;
          if point_in_polygon(polygon, Point::new(cx + s * r * nx, cy + s * r * ny)) {
            inside += 1;
          }
        }
      }
    }
    return total > 0 && inside as f32 >= LASSO_FRACTION * total as f32;
  }
  let inside = stroke
    .points
    .xy()
    .iter()
    .filter(|&&[x, y]| point_in_polygon(polygon, Point::new(x + origin.x, y + origin.y)))
    .count();
  inside as f32 >= LASSO_FRACTION * stroke.points.len() as f32
}

#[cfg(test)]
mod tests {
  use super::*;
  use oxnote_core::{Color, InkPoint, InkTool, StrokeId};

  #[test]
  fn segment_distances() {
    assert_eq!(point_segment_distance((0.0, 1.0), (-1.0, 0.0), (1.0, 0.0)), 1.0);
    assert_eq!(point_segment_distance((3.0, 4.0), (0.0, 0.0), (0.0, 0.0)), 5.0);
    let (d, s, t) = segment_segment((0.0, 0.0), (2.0, 0.0), (1.0, 1.0), (1.0, 3.0));
    assert_eq!((d, s, t), (1.0, 0.5, 0.0));
    assert_eq!(segment_segment((0.0, 0.0), (2.0, 2.0), (0.0, 2.0), (2.0, 0.0)).0, 0.0);
  }

  #[test]
  fn polygon() {
    let sq = [
      Point::new(0.0, 0.0),
      Point::new(10.0, 0.0),
      Point::new(10.0, 10.0),
      Point::new(0.0, 10.0),
    ];
    assert!(point_in_polygon(&sq, Point::new(5.0, 5.0)));
    assert!(!point_in_polygon(&sq, Point::new(15.0, 5.0)));
    assert!(!point_in_polygon(&[], Point::new(0.0, 0.0)));
  }

  /// A dot is hit where it is drawn: its radius follows the pressure curve like a segment's (M15-3).
  #[test]
  fn dot_hit_follows_the_pressure_curve() {
    let dot = Stroke {
      id: StrokeId::new(),
      tool: InkTool::Pen,
      color: Color::BLACK,
      width: 4.0,
      fit_to_curve: false,
      flat_ends: false,
      points: vec![InkPoint::with_pressure(0.0, 0.0, 0.75)].into(),
    };
    // OneNote draws it 4 pt x 1.375 = 5.5 pt wide
    assert!(stroke_hits_point(&dot, Point::ZERO, Point::new(2.7, 0.0), 0.0));
    assert!(!stroke_hits_point(&dot, Point::ZERO, Point::new(2.8, 0.0), 0.0));
  }

  #[test]
  fn flat_ends_bounds_hit_eraser_and_lasso_at_corners() {
    let flat = Stroke {
      id: StrokeId::new(),
      tool: InkTool::Highlighter,
      color: Color::rgb(255, 235, 0),
      width: 14.0,
      fit_to_curve: false,
      flat_ends: true,
      points: vec![InkPoint::new(10.0, 27.0), InkPoint::new(50.0, 27.0)].into(),
    };
    // bounds: exact [10, 20, 50, 34] with no round-cap overhang on the ends
    assert_eq!(ink_area(&flat, Point::ZERO), Some([10.0, 20.0, 50.0, 34.0]));
    // hit test at flat corners and just past the flat end
    assert!(stroke_hits_point(&flat, Point::ZERO, Point::new(10.2, 20.2), 0.0));
    assert!(stroke_hits_point(&flat, Point::ZERO, Point::new(49.8, 33.8), 0.0));
    assert!(!stroke_hits_point(&flat, Point::ZERO, Point::new(9.5, 27.0), 0.0));
    assert!(!stroke_hits_point(&flat, Point::ZERO, Point::new(50.5, 27.0), 0.0));
    // eraser near the flat corner vs past the flat end
    assert!(stroke_hits_segment(
      &flat,
      Point::ZERO,
      Point::new(9.2, 19.2),
      Point::new(9.2, 19.2),
      1.2,
    ));
    assert!(!stroke_hits_segment(
      &flat,
      Point::ZERO,
      Point::new(8.0, 20.0),
      Point::new(8.0, 34.0),
      1.0,
    ));
    // diagonal flat stroke: corners are rotated, points past the flat end miss
    let diag = Stroke {
      id: StrokeId::new(),
      tool: InkTool::Highlighter,
      color: Color::rgb(255, 235, 0),
      width: 10.0,
      fit_to_curve: false,
      flat_ends: true,
      points: vec![InkPoint::new(0.0, 0.0), InkPoint::new(20.0, 20.0)].into(),
    };
    // normal is (-0.707, 0.707), corner is (-3.535, 3.535)
    assert!(stroke_hits_point(&diag, Point::ZERO, Point::new(-3.2, 3.2), 0.0));
    assert!(!stroke_hits_point(&diag, Point::ZERO, Point::new(-0.5, -0.5), 0.0));
    // lasso: enclosing flat corners selects; octagon cutting off all 4 flat corners does not; thin strip does not
    let enclosing = [
      Point::new(9.0, 19.0),
      Point::new(51.0, 19.0),
      Point::new(51.0, 35.0),
      Point::new(9.0, 35.0),
    ];
    assert!(lasso_selects(&enclosing, &flat, Point::ZERO));
    let three_quarters = [
      Point::new(9.0, 19.0),
      Point::new(40.0, 19.0),
      Point::new(40.0, 35.0),
      Point::new(9.0, 35.0),
    ];
    assert!(lasso_selects(&three_quarters, &flat, Point::ZERO));
    let thin_middle = [
      Point::new(9.0, 26.0),
      Point::new(51.0, 26.0),
      Point::new(51.0, 28.0),
      Point::new(9.0, 28.0),
    ];
    assert!(!lasso_selects(&thin_middle, &flat, Point::ZERO));
    // clipped corners: excludes (10,20), (50,20), (50,34), (10,34) while keeping midpoints and center
    let no_corners = [
      Point::new(15.0, 19.0),
      Point::new(45.0, 19.0),
      Point::new(51.0, 24.0),
      Point::new(51.0, 30.0),
      Point::new(45.0, 35.0),
      Point::new(15.0, 35.0),
      Point::new(9.0, 30.0),
      Point::new(9.0, 24.0),
    ];
    assert!(!lasso_selects(&no_corners, &flat, Point::ZERO));
  }

  /// A curve is hit where it is drawn, not on the lines between its points.
  #[test]
  fn hits_follow_the_curve() {
    let arc = [(0.0, 0.0), (20.0, 0.0), (34.0, 14.0), (34.0, 34.0)];
    let mut s = Stroke {
      id: StrokeId::new(),
      tool: InkTool::Pen,
      color: Color::BLACK,
      width: 0.2,
      fit_to_curve: true,
      flat_ends: false,
      points: arc.map(|(x, y)| InkPoint::new(x, y)).into_iter().collect(),
    };
    let (mut farthest, mut middle) = (0.0, [0.0; 2]);
    s.pieces(|p| {
      let off = p.bend[0].hypot(p.bend[1]);
      if off > farthest {
        (farthest, middle) = (off, p.at(0.5));
      }
    });
    assert!(farthest > 1.0, "{farthest}");
    let hit = |s: &Stroke| {
      let origin = Point::new(100.0, 50.0);
      let p = Point::new(middle[0] + 100.0, middle[1] + 50.0);
      let mut index = crate::StrokeIndex::new();
      index.insert(1, s, origin);
      let area = ink_area(s, origin).unwrap();
      let inside = p.x >= area[0] && p.y >= area[1] && p.x <= area[2] && p.y <= area[3];
      [
        stroke_hits_point(s, origin, p, 0.0),
        !index.hit_point(p, 0.0).is_empty(),
        inside,
      ]
    };
    assert_eq!(hit(&s), [true; 3]);
    s.fit_to_curve = false;
    assert_eq!(hit(&s)[..2], [false; 2]);
  }
}
