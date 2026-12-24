//! Hit testing against stroke capsules (round-capped segments whose radius follows point width, as drawn) and lasso
//! polygons.

use oxnote_core::{Point, Stroke};

use crate::style::{radius, radius_at};

/// A lasso selects a stroke when at least this fraction of its points lies inside.
pub const LASSO_FRACTION: f32 = 0.6;

type P = (f32, f32);

fn sub(a: P, b: P) -> P {
  (a.0 - b.0, a.1 - b.1)
}

fn dot(a: P, b: P) -> f32 {
  a.0 * b.0 + a.1 * b.1
}

pub fn point_segment_distance(p: P, a: P, b: P) -> f32 {
  let ab = sub(b, a);
  let len2 = dot(ab, ab);
  let t = if len2 > 0.0 {
    (dot(sub(p, a), ab) / len2).clamp(0.0, 1.0)
  } else {
    0.0
  };
  let d = sub(p, (a.0 + t * ab.0, a.1 + t * ab.1));
  dot(d, d).sqrt()
}

/// Closest points of segments `p0..p1` and `q0..q1`: (distance, parameter on p, parameter on q).
pub fn segment_segment(p0: P, p1: P, q0: P, q1: P) -> (f32, f32, f32) {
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
  (dot(d, d).sqrt(), s, t)
}

/// When one end disc contains the other, the whole tapered capsule is that disc.
pub fn containing_disc(p: [f32; 2], q: [f32; 2], rp: f32, rq: f32) -> Option<([f32; 2], f32)> {
  let dx = p[0] - q[0];
  let dy = p[1] - q[1];
  (dx * dx + dy * dy <= (rp - rq).powi(2)).then_some(if rp >= rq { (p, rp) } else { (q, rq) })
}

pub(crate) fn capsule_hits(p: [f32; 2], q: [f32; 2], rp: f32, rq: f32, a: P, b: P, radius: f32) -> bool {
  if let Some(([x, y], r)) = containing_disc(p, q, rp, rq) {
    return point_segment_distance((x, y), a, b) <= r + radius;
  }
  let (d, s, _) = segment_segment((p[0], p[1]), (q[0], q[1]), a, b);
  d <= rp + s * (rq - rp) + radius
}

/// `x0, y0, x1, y1` that the ink of `stroke` drawn at `origin` does not leave, none without points. Meant for looking
/// through all strokes of a page: it may be a little too large where the width changes.
pub fn ink_area(stroke: &Stroke, origin: Point) -> Option<[f32; 4]> {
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
  let r = radius(stroke.width, stroke.points.factor_at_most());
  (x0 <= x1).then_some([
    x0 + origin.x - r,
    y0 + origin.y - r,
    x1 + origin.x + r,
    y1 + origin.y + r,
  ])
}

/// Whether a capsule of `radius` around `a..b` (page points) touches `stroke` drawn at `origin`.
pub fn stroke_hits_segment(stroke: &Stroke, origin: Point, a: Point, b: Point, radius_pt: f32) -> bool {
  let pts = &stroke.points;
  let xy = pts.xy();
  let (a, b) = ((a.x - origin.x, a.y - origin.y), (b.x - origin.x, b.y - origin.y));
  let n = xy.len();
  (0..n.saturating_sub(1).max(usize::from(n > 0))).any(|i| {
    let j = (i + 1).min(n - 1);
    let (p, q) = (xy[i], xy[j]);
    let (rp, rq) = (radius_at(stroke.width, pts, i), radius_at(stroke.width, pts, j));
    capsule_hits(p, q, rp, rq, a, b, radius_pt)
  })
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
/// inside.
pub fn lasso_selects(polygon: &[Point], stroke: &Stroke, origin: Point) -> bool {
  if stroke.points.is_empty() || polygon.len() < 3 {
    return false;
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
      points: vec![InkPoint::with_pressure(0.0, 0.0, 0.75)].into(),
    };
    // OneNote draws it 4 pt x 1.375 = 5.5 pt wide
    assert!(stroke_hits_point(&dot, Point::ZERO, Point::new(2.7, 0.0), 0.0));
    assert!(!stroke_hits_point(&dot, Point::ZERO, Point::new(2.8, 0.0), 0.0));
  }
}
