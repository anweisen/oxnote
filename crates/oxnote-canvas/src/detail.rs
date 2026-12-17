//! Level of detail for whole-page views: coarse copies of the page's ink, simplified so far that the difference stays
//! below half a pixel, so a frame showing thousands of strokes draws a fraction of their segments.

use std::cell::RefCell;

use oxnote_core::InkPoint;

/// Simplification tolerance of levels 1 and 2 in page points; level 0 is the ink as stored.
pub const DETAIL_TOLERANCE_PT: [f32; 2] = [2.0, 8.0];
/// Levels including full detail.
pub const LEVELS: usize = DETAIL_TOLERANCE_PT.len() + 1;
/// Largest on-screen deviation of a coarse level, in pixels.
const MAX_ERROR_PX: f32 = 0.5;

/// The coarsest level whose tolerance shows as at most half a pixel at `px_per_pt`; 0 (full detail) when none does.
pub fn level_for(px_per_pt: f32) -> usize {
  DETAIL_TOLERANCE_PT
    .iter()
    .rposition(|t| t * px_per_pt <= MAX_ERROR_PX)
    .map_or(0, |i| i + 1)
}

thread_local! {
  static SPANS: RefCell<Vec<(usize, usize)>> = const { RefCell::new(Vec::new()) };
}

/// `points` simplified into `out` (cleared first). A stroke whose points all lie within `tolerance` of its first point
/// becomes that one point (drawn as a dot); otherwise Douglas-Peucker keeps the first and the last point and every
/// point needed so that no input point is farther than `tolerance` from the output polyline. Kept points keep their
/// pressure.
pub fn simplify(points: &[InkPoint], tolerance: f32, out: &mut Vec<InkPoint>) {
  coarsen(points, points, 0.0, tolerance, out);
}

/// [`simplify`] of `points` at `tolerance`, computed from `finer`, its output at a smaller `finer_tolerance`: every
/// span of `finer` that one output segment replaces lies within `tolerance - finer_tolerance` of it (distance to a
/// segment is convex), so every point of `points` stays within `tolerance`, and the pass runs over the few points of
/// `finer` only.
pub(crate) fn coarsen(
  points: &[InkPoint],
  finer: &[InkPoint],
  finer_tolerance: f32,
  tolerance: f32,
  out: &mut Vec<InkPoint>,
) {
  debug_assert!(finer_tolerance <= tolerance, "coarsen: the finer level is coarser");
  out.clear();
  let Some(&first) = points.first() else { return };
  out.push(first);
  if points.iter().all(|p| dist2(p, &first) <= tolerance * tolerance) {
    return;
  }
  debug_assert!(finer.len() >= 2, "coarsen: a line needs at least two finer points");
  let t2 = (tolerance - finer_tolerance).powi(2);
  SPANS.with_borrow_mut(|spans| {
    spans.clear();
    spans.push((0, finer.len() - 1));
    // depth first, left span before right, so points come out in order
    while let Some((i, j)) = spans.pop() {
      let (mut far, mut far_d) = (i, -1.0);
      let segment = Segment::new(&finer[i], &finer[j]);
      for (k, p) in finer.iter().enumerate().take(j).skip(i + 1) {
        let d = segment.dist2(p);
        if d > far_d {
          (far, far_d) = (k, d);
        }
      }
      if far_d > t2 {
        spans.push((far, j));
        spans.push((i, far));
      } else {
        out.push(finer[j]);
      }
    }
  });
}

fn dist2(a: &InkPoint, b: &InkPoint) -> f32 {
  (a.x - b.x).powi(2) + (a.y - b.y).powi(2)
}

/// A segment prepared for squared distances from many points.
struct Segment {
  a: (f32, f32),
  d: (f32, f32),
  inv_len2: f32,
}

impl Segment {
  fn new(a: &InkPoint, b: &InkPoint) -> Self {
    let d = (b.x - a.x, b.y - a.y);
    let len2 = d.0 * d.0 + d.1 * d.1;
    let inv_len2 = if len2 > 0.0 { 1.0 / len2 } else { 0.0 };
    Self {
      a: (a.x, a.y),
      d,
      inv_len2,
    }
  }

  fn dist2(&self, p: &InkPoint) -> f32 {
    let (px, py) = (p.x - self.a.0, p.y - self.a.1);
    let t = ((px * self.d.0 + py * self.d.1) * self.inv_len2).clamp(0.0, 1.0);
    (px - t * self.d.0).powi(2) + (py - t * self.d.1).powi(2)
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn level_for_picks_the_coarsest_level_under_half_a_pixel() {
    for (k, level) in [(1.333, 0), (0.333, 0), (0.25, 1), (0.2, 1), (0.054, 2), (0.01, 2)] {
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
      for (tolerance, chained) in DETAIL_TOLERANCE_PT.into_iter().flat_map(|t| [(t, false), (t, true)]) {
        if chained {
          coarsen(&points, &finer, DETAIL_TOLERANCE_PT[0], tolerance, &mut out);
        } else {
          simplify(&points, tolerance, &mut out);
        }
        let dot = points.iter().all(|p| dist2(p, &points[0]) <= tolerance * tolerance);
        assert_eq!(out[0], points[0], "case {case}: first point kept");
        if dot {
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
            .map(|w| Segment::new(&w[0], &w[1]).dist2(p))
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
}
