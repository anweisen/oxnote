//! Fit-to-curve strokes: the stored points are the corners of a polyline that OneNote draws as a smooth curve. This
//! expands them into a centripetal Catmull-Rom spline (no cusps or loops inside a span, unlike the uniform one)
//! through every point, flattened to line segments in page space.

use oxnote_core::{InkPoint, StrokePoints};

/// Flatness in page points: a span whose Bezier controls lie `dev` off its chord gets `sqrt(dev / tolerance)`
/// segments. 0.05 rather than 0.02: the finer value drew twice the segments of the synthetic bench page (M15-1).
pub const CURVE_TOLERANCE_PT: f32 = 0.05;
/// Most line segments per span between two input points.
pub const MAX_SUBDIVISIONS: usize = 16;

/// Consecutive samples at one position: one knot of the spline, drawn as wide as its widest sample, while the spans
/// before and after it ramp to its first and last one.
struct Knot {
  first: InkPoint,
  widest: InkPoint,
  last: InkPoint,
}

impl Knot {
  fn emit(&self, out: &mut Vec<InkPoint>) {
    let [first, widest, last] = [&self.first, &self.widest, &self.last].map(crate::point_factor);
    out.push(self.first);
    let peak = widest > first && widest > last;
    if peak {
      out.push(self.widest);
    }
    if peak || last != first {
      out.push(self.last);
    }
  }
}

/// Appends the curve through `points` to `out`: every input position (consecutive repeats as at most three samples that
/// cover all of them) and up to [`MAX_SUBDIVISIONS`]` - 1` points between each pair. With fewer than three distinct
/// points, or a non-finite coordinate, the points are copied unchanged.
pub fn catmull_rom(points: &StrokePoints, tolerance: f32, out: &mut Vec<InkPoint>) {
  let mut p: Vec<Knot> = Vec::with_capacity(points.len());
  let mut finite = true;
  for q in points.iter() {
    if !q.x.is_finite() || !q.y.is_finite() {
      finite = false;
    }
    if let Some(knot) = p.last_mut().filter(|k| k.first.x == q.x && k.first.y == q.y) {
      if crate::point_factor(&q) > crate::point_factor(&knot.widest) {
        knot.widest = q;
      }
      knot.last = q;
    } else {
      p.push(Knot {
        first: q,
        widest: q,
        last: q,
      });
    }
  }
  if p.len() < 3 || !finite {
    out.extend(points.iter());
    return;
  }
  let v = |k: &Knot| [f64::from(k.first.x), f64::from(k.first.y)];
  let n = p.len();
  let at = |i: isize| -> [f64; 2] {
    if i < 0 {
      let (a, b) = (v(&p[0]), v(&p[1]));
      [2.0 * a[0] - b[0], 2.0 * a[1] - b[1]]
    } else if i as usize >= n {
      let (a, b) = (v(&p[n - 1]), v(&p[n - 2]));
      [2.0 * a[0] - b[0], 2.0 * a[1] - b[1]]
    } else {
      v(&p[i as usize])
    }
  };
  let tolerance = f64::from(tolerance);
  out.reserve(n);
  for i in 0..n - 1 {
    let ii = i as isize;
    let (p0, p1, p2, p3) = (at(ii - 1), at(ii), at(ii + 1), at(ii + 2));
    let (d0, d1, d2) = (knot(p0, p1), knot(p1, p2), knot(p2, p3));
    // Barry-Goldman tangents at p1 and p2, scaled to this span's parameter interval d1
    let mut b1 = [0.0; 2];
    let mut b2 = [0.0; 2];
    for k in 0..2 {
      let m1 = d1 * ((p1[k] - p0[k]) / d0 - (p2[k] - p0[k]) / (d0 + d1) + (p2[k] - p1[k]) / d1);
      let m2 = d1 * ((p2[k] - p1[k]) / d1 - (p3[k] - p1[k]) / (d1 + d2) + (p3[k] - p2[k]) / d2);
      b1[k] = p1[k] + m1 / 3.0;
      b2[k] = p2[k] - m2 / 3.0;
    }
    let dev = segment_distance(b1, p1, p2).max(segment_distance(b2, p1, p2));
    let steps = ((dev / tolerance).sqrt().ceil() as usize).clamp(1, MAX_SUBDIVISIONS);
    p[i].emit(out);
    let (s, e) = (p[i].last, p[i + 1].first);
    let start = crate::point_factor(&s);
    let delta = crate::point_factor(&e) - start;
    for j in 1..steps {
      let t = j as f64 / steps as f64;
      let u = 1.0 - t;
      let (w0, w1, w2, w3) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
      let c = |k: usize| (w0 * p1[k] + w1 * b1[k] + w2 * b2[k] + w3 * p2[k]) as f32;
      out.push(InkPoint {
        x: c(0),
        y: c(1),
        width_factor: Some(start + delta * t as f32),
        pressure: lerp_pressure(s.pressure, e.pressure, t as f32),
        tilt: None,
        azimuth: None,
        t_ms: match (s.t_ms, e.t_ms) {
          (Some(a), Some(b)) => Some((f64::from(a) + (f64::from(b) - f64::from(a)) * t).round() as u32),
          _ => None,
        },
      });
    }
  }
  p[n - 1].emit(out);
}

/// Centripetal knot interval: the square root of the distance.
fn knot(a: [f64; 2], b: [f64; 2]) -> f64 {
  (b[0] - a[0]).hypot(b[1] - a[1]).sqrt()
}

fn segment_distance(q: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
  let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
  let len2 = dx * dx + dy * dy;
  let t = if len2 > 0.0 {
    (((q[0] - a[0]) * dx + (q[1] - a[1]) * dy) / len2).clamp(0.0, 1.0)
  } else {
    0.0
  };
  (q[0] - a[0] - t * dx).hypot(q[1] - a[1] - t * dy)
}

/// A missing pressure next to a present one counts as [`crate::NOMINAL_PRESSURE`], as it draws.
fn lerp_pressure(a: Option<f32>, b: Option<f32>, t: f32) -> Option<f32> {
  if a.is_none() && b.is_none() {
    return None;
  }
  let (a, b) = (crate::drawn_pressure(a), crate::drawn_pressure(b));
  Some(a + (b - a) * t)
}

#[cfg(test)]
mod tests {
  use super::*;
  use oxnote_core::ink::quant::COORD_MAX;

  struct Lcg(u64);

  impl Lcg {
    fn next(&mut self) -> u32 {
      self.0 = self
        .0
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
      (self.0 >> 33) as u32
    }

    fn unit(&mut self) -> f32 {
      self.next() as f32 / (1u64 << 31) as f32
    }

    fn range(&mut self, lo: f32, hi: f32) -> f32 {
      lo + (hi - lo) * self.unit()
    }
  }

  /// Random strokes of 1-40 points: random walks at scales from a hundredth of a point to a page, sometimes with
  /// repeated points or sharp reversals, some near the coordinate limit, some with pressure and time.
  fn random_strokes(seed: u64, count: usize) -> Vec<Vec<InkPoint>> {
    let mut rng = Lcg(seed);
    (0..count)
      .map(|_| {
        let len = 1 + (rng.next() % 40) as usize;
        let scale = [0.01, 0.5, 3.0, 40.0, 600.0][(rng.next() % 5) as usize];
        let far = rng.next().is_multiple_of(8);
        let (mut x, mut y) = if far {
          (COORD_MAX - 1000.0, -COORD_MAX + 1000.0)
        } else {
          (rng.range(0.0, 1000.0), rng.range(0.0, 1000.0))
        };
        let pressure = rng.next().is_multiple_of(2);
        let mut out: Vec<InkPoint> = Vec::with_capacity(len);
        for i in 0..len {
          match rng.next() % 10 {
            0 => {}
            1 if i > 1 => {
              let back = out[i - 2];
              (x, y) = (back.x, back.y);
            }
            _ => {
              x += rng.range(-scale, scale);
              y += rng.range(-scale, scale);
            }
          }
          out.push(InkPoint {
            x,
            y,
            pressure: pressure.then(|| rng.unit()),
            t_ms: Some(i as u32 * 7),
            ..Default::default()
          });
        }
        out
      })
      .collect()
  }

  fn dedup(points: &[InkPoint]) -> Vec<InkPoint> {
    let mut out: Vec<InkPoint> = Vec::new();
    for p in points {
      if out.last().is_none_or(|l| l.x != p.x || l.y != p.y) {
        out.push(*p);
      }
    }
    out
  }

  fn same(a: &InkPoint, b: &InkPoint) -> bool {
    a.x.to_bits() == b.x.to_bits() && a.y.to_bits() == b.y.to_bits()
  }

  fn curve(points: &[InkPoint]) -> Vec<InkPoint> {
    let mut out = Vec::new();
    catmull_rom(&StrokePoints::from(points), CURVE_TOLERANCE_PT, &mut out);
    out
  }

  fn assert_finite(out: &[InkPoint]) {
    for p in out {
      assert!(p.x.is_finite() && p.y.is_finite(), "{p:?}");
      assert!(
        p.pressure.is_none_or(|v| v.is_finite() && (0.0..=1.0).contains(&v)),
        "{p:?}"
      );
    }
  }

  #[test]
  fn curve_passes_through_every_point() {
    for points in random_strokes(1, 10_000) {
      let out = curve(&points);
      assert_finite(&out);
      let mut it = out.iter();
      for p in dedup(&points) {
        assert!(it.any(|q| same(q, &p)), "{p:?} missing in order from {out:?}");
      }
      assert!(same(out.first().unwrap(), &points[0]));
      assert!(same(out.last().unwrap(), points.last().unwrap()));
    }
  }

  fn segment_distance_f32(q: &InkPoint, a: &InkPoint, b: &InkPoint) -> f64 {
    let v = |p: &InkPoint| [f64::from(p.x), f64::from(p.y)];
    super::segment_distance(v(q), v(a), v(b))
  }

  #[test]
  fn curve_stays_near_polyline() {
    let mut worst = 0.0f64;
    for points in random_strokes(2, 10_000) {
      let d = dedup(&points);
      if d.len() < 3 {
        continue;
      }
      let out = curve(&points);
      let mut k = 0;
      for span in d.windows(2) {
        let (a, b) = (&span[0], &span[1]);
        assert!(same(&out[k], a));
        let chord = segment_distance_f32(a, b, b);
        // f32 rounding of the interior points, which matters near the coordinate limit
        let slack = 2.0 * f64::from(f32::EPSILON) * f64::from(a.x.abs().max(a.y.abs()).max(b.x.abs()).max(b.y.abs()));
        k += 1;
        while !same(&out[k], b) {
          let dist = segment_distance_f32(&out[k], a, b);
          assert!(
            dist <= 0.5 * chord + slack,
            "{:?} is {dist} from chord {a:?}..{b:?}",
            out[k]
          );
          if slack < 1e-3 * chord {
            worst = worst.max(dist / chord);
          }
          k += 1;
        }
      }
    }
    eprintln!("curve_stays_near_polyline: max distance / chord {worst:.4}");
  }

  #[test]
  fn curve_is_bounded() {
    for points in random_strokes(3, 10_000) {
      let d = dedup(&points);
      let out = curve(&points);
      if d.len() < 3 {
        assert_eq!(out, points);
      } else {
        assert!(
          out.len() <= MAX_SUBDIVISIONS * (d.len() - 1) + 1 + (points.len() - d.len()),
          "{} points",
          out.len()
        );
      }
    }
  }

  type OnLine = fn(&InkPoint, f32) -> bool;

  #[test]
  fn collinear_stays_collinear() {
    let mut rng = Lcg(4);
    for _ in 0..2_000 {
      let ts: Vec<f32> = (0..3 + rng.next() % 20).map(|_| rng.range(-500.0, 500.0)).collect();
      let c = rng.range(-500.0, 500.0);
      let line = |f: fn(f32, f32) -> InkPoint| ts.iter().map(|&t| f(t, c)).collect::<Vec<_>>();
      let on: [(_, OnLine); 3] = [
        (line(InkPoint::new), |p, c| p.y == c),
        (line(|t, c| InkPoint::new(c, t)), |p, c| p.x == c),
        (line(|t, _| InkPoint::new(t, t)), |p, _| p.x == p.y),
      ];
      for (line, on) in on {
        let out = curve(&line);
        assert!(out.iter().all(|p| on(p, c)), "{line:?} -> {out:?}");
      }
    }
  }

  #[test]
  fn curve_degenerate_inputs() {
    let one = vec![InkPoint::with_pressure(3.0, 4.0, 0.5)];
    assert_eq!(curve(&one), one);
    let two = vec![InkPoint::new(0.0, 0.0), InkPoint::new(5.0, 1.0)];
    assert_eq!(curve(&two), two);
    let equal = vec![InkPoint::new(2.0, 2.0); 5];
    assert_eq!(curve(&equal), equal);
    let reversal = curve(&[
      InkPoint::new(0.0, 0.0),
      InkPoint::new(10.0, 0.0),
      InkPoint::new(0.0, 0.0),
    ]);
    assert_finite(&reversal);
    assert!(
      reversal.iter().all(|p| p.y == 0.0 && (0.0..=10.0).contains(&p.x)),
      "{reversal:?}"
    );
    let m = COORD_MAX;
    for far in [
      vec![
        InkPoint::new(m, m),
        InkPoint::new(-m, m),
        InkPoint::new(m, -m),
        InkPoint::new(-m, -m),
      ],
      vec![
        InkPoint::new(m, m),
        InkPoint::new(m - 1.0, m),
        InkPoint::new(m, m - 1.0),
      ],
      vec![InkPoint::new(m, 0.0), InkPoint::new(-m, 0.0), InkPoint::new(m, 0.0)],
    ] {
      let out = curve(&far);
      assert_finite(&out);
      assert!(out.len() >= far.len());
    }
  }

  #[test]
  fn stored_factor_blends_with_legacy_and_nominal_endpoints() {
    let mut middle = InkPoint::with_pressure(10., 10., 0.);
    middle.width_factor = Some(3.);
    let pts = [InkPoint::with_pressure(0., 0., 1.), middle, InkPoint::new(20., 0.)];
    let out = curve(&pts);
    let mid = out.iter().position(|p| *p == middle).unwrap();
    assert!(mid > 1 && mid + 2 < out.len());
    for (i, p) in out[..mid].iter().enumerate() {
      let expected = 1.75 + 1.25 * (i as f32 / mid as f32);
      assert!((crate::point_factor(p) - expected).abs() < 1e-5);
    }
    for (i, p) in out[mid..].iter().enumerate() {
      let expected = 3. - 2. * (i as f32 / (out.len() - mid - 1) as f32);
      assert!((crate::point_factor(p) - expected).abs() < 1e-5);
    }
  }

  #[test]
  fn interior_points_interpolate_pressure_and_time() {
    let pts = [
      InkPoint {
        pressure: Some(0.0),
        t_ms: Some(0),
        tilt: Some(0.5),
        ..InkPoint::new(0.0, 0.0)
      },
      InkPoint {
        pressure: Some(1.0),
        t_ms: Some(100),
        ..InkPoint::new(10.0, 10.0)
      },
      InkPoint::new(20.0, 0.0),
    ];
    let out = curve(&pts);
    assert!(out.len() > 3);
    assert_eq!(out[0], pts[0], "input points keep every channel");
    let first: Vec<&InkPoint> = out.iter().take_while(|p| !same(p, &pts[1])).skip(1).collect();
    assert!(!first.is_empty());
    let mut last = (0.0, 0);
    for p in first {
      let (pr, t) = (p.pressure.unwrap(), p.t_ms.unwrap());
      assert!(pr > last.0 && pr < 1.0 && t >= last.1 && t <= 100, "{p:?}");
      assert_eq!((p.tilt, p.azimuth), (None, None));
      last = (pr, t);
    }
    // after pts[1] (p 1.0) towards pts[2] (no pressure, drawn at the nominal width, p 0.5)
    let tail = out.iter().skip_while(|p| !same(p, &pts[1])).nth(1).unwrap();
    let pr = tail.pressure.unwrap();
    assert!(pr > 0.5 && pr < 1.0 && tail.t_ms.is_none(), "{tail:?}");
  }

  /// A pause mid-stroke: the peak shows as its own disc, and the spans next to it ramp to the samples beside them.
  #[test]
  fn a_pressure_peak_at_a_pause_does_not_widen_the_spans() {
    let at = |x: f32, y: f32, factor: f32| InkPoint {
      width_factor: Some(factor),
      ..InkPoint::new(x, y)
    };
    let pts = [
      at(0., 0., 0.5),
      at(8., 4., 0.5),
      at(8., 4., 1.5),
      at(8., 4., 0.7),
      at(16., 0., 0.7),
    ];
    let out = curve(&pts);
    for sample in &pts {
      assert!(out.contains(sample), "{sample:?} missing from {out:?}");
    }
    for p in out.iter().filter(|p| !same(p, &pts[1])) {
      let expected = if p.x < 8. { 0.5 } else { 0.7 };
      assert!((crate::point_factor(p) - expected).abs() < 1e-5, "{p:?}");
    }
    let mut level = pts;
    level[3].width_factor = Some(0.5);
    let out = curve(&level);
    let peak = out.iter().position(|p| *p == level[2]).unwrap();
    assert_eq!((out[peak - 1], out[peak + 1]), (level[1], level[3]));
  }

  /// A missing pressure draws the nominal width, so between it and p 0.5 (also nominal) the curve stays nominal.
  #[test]
  fn missing_pressure_interpolates_as_nominal() {
    let pts = [
      InkPoint::new(0.0, 0.0),
      InkPoint::with_pressure(10.0, 10.0, 0.5),
      InkPoint::new(20.0, 0.0),
      InkPoint::new(30.0, 10.0),
    ];
    let out = curve(&pts);
    assert!(out.len() > pts.len());
    for p in &out {
      assert_eq!(
        crate::radius(4.0, crate::point_factor(p)),
        crate::radius(4.0, 1.),
        "{p:?}"
      );
    }
  }
}
