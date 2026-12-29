//! From pointer samples to a stored stroke: smoothing with bounded lag, wet preview incl. predicted samples,
//! thinning of straight runs, canonical grid.

use oxnote_core::{InkPoint, Stroke, StrokeId, StrokePoints};

use crate::sample::{PointerKind, Sample};
use crate::style::InkStyle;

/// Largest distance in points between a sample dropped by [`thin`] and the stored polyline (0.035 mm).
pub const THIN_TOLERANCE: f32 = 0.1;
/// Largest pressure error of a dropped sample (0..=1 scale).
const PRESSURE_TOLERANCE: f32 = 0.01;
/// Same visual tolerance as the original pen response, in diameter multipliers.
const FACTOR_TOLERANCE: f32 = 0.015;
/// Largest tilt or azimuth error of a dropped sample, radians.
const ANGLE_TOLERANCE: f32 = 0.02;
/// Time step assumed for samples with equal or decreasing timestamps (coalesced samples from one event).
const MIN_DT_S: f32 = 0.001;

/// Position filter applied while the pen moves. Whatever it does, a smoothed point is never further from its raw
/// sample than that sample is from the previous one (at most one sample of lag; [`Smoothing::Pixels`] has its own
/// bound), and the stroke ends at the last raw sample.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Smoothing {
  None,
  /// Exponential moving average: `out += alpha * (raw - out)`.
  Ema {
    alpha: f32,
  },
  /// One-euro filter (Casiez et al. 2012): cutoff in Hz rises with speed, so slow strokes are smoothed and fast ones
  /// follow the pen.
  OneEuro {
    min_cutoff: f32,
    beta: f32,
    d_cutoff: f32,
  },
  /// For pens that report whole pixels only (browsers on Windows): slow strokes are staircases there. An EMA that is
  /// never further than 1.5 pixels from the raw sample; `pixel` is the size of one in page points. On strokes recorded
  /// in Edge (360 samples a second) it halves the kinks, and fast strokes stay as they are.
  Pixels {
    pixel: f32,
  },
}

const PIXELS_ALPHA: f32 = 0.15;
const PIXELS_MAX_LAG: f32 = 1.5;

impl Smoothing {
  /// Measured with `examples/smoothing.rs` (spec, "Smoothing"): pens are left alone (digitizers filter already, the
  /// remaining jitter is far below a pixel and any filter only adds lag); mouse and touch positions come in whole
  /// pixels, where an EMA of 0.5 cuts the staircase error 2-3x. A one-euro filter gained nothing over it under the
  /// one-sample lag bound.
  pub fn for_pointer(kind: PointerKind) -> Self {
    match kind {
      PointerKind::Pen | PointerKind::Eraser => Smoothing::None,
      PointerKind::Mouse | PointerKind::Touch => Smoothing::Ema { alpha: 0.5 },
    }
  }
}

/// What a host draws while the pen is down: committed (smoothed) points, then predicted ones.
#[derive(Clone, Debug, PartialEq)]
pub struct WetStroke {
  pub style: InkStyle,
  /// Page points; `t_ms` relative to the first sample.
  pub points: Vec<InkPoint>,
  /// `points[..committed]` will be stored, the rest are predictions.
  pub committed: usize,
}

/// Collects the samples of one pen contact.
#[derive(Clone, Debug)]
pub struct StrokeBuilder {
  smoothing: Smoothing,
  wet: WetStroke,
  t0: Option<u32>,
  last_raw: Option<Sample>,
  speed: f32,
}

impl StrokeBuilder {
  pub fn new(style: InkStyle, kind: PointerKind) -> Self {
    Self::with_smoothing(style, Smoothing::for_pointer(kind))
  }

  pub fn with_smoothing(style: InkStyle, smoothing: Smoothing) -> Self {
    Self {
      smoothing,
      wet: WetStroke {
        style,
        points: Vec::new(),
        committed: 0,
      },
      t0: None,
      last_raw: None,
      speed: 0.0,
    }
  }

  /// Add the samples of one input event: coalesced samples in order, predicted ones last. Predictions of earlier
  /// events are dropped.
  pub fn push(&mut self, samples: &[Sample]) {
    self.wet.points.truncate(self.wet.committed);
    let mut predicted = Vec::new();
    for s in samples {
      let s = s.sanitized();
      if s.predicted {
        predicted.push(s);
      } else {
        predicted.clear();
        self.commit(s);
      }
    }
    let response = self.wet.style.response;
    let t0 = self.t0.unwrap_or_else(|| predicted.first().map_or(0, |s| s.t_ms));
    self.wet.points.extend(predicted.iter().map(|s| s.point(t0, response)));
  }

  pub fn wet(&self) -> &WetStroke {
    &self.wet
  }

  pub fn is_empty(&self) -> bool {
    self.wet.committed == 0
  }

  fn commit(&mut self, s: Sample) {
    let t0 = *self.t0.get_or_insert(s.t_ms);
    let mut p = s.point(t0, self.wet.style.response);
    if let Some(last) = self.last_raw {
      if last.x == s.x && last.y == s.y && last.pressure == s.pressure && last.tilt == s.tilt {
        return;
      }
      let prev = self.wet.points[self.wet.committed - 1];
      let dt = (s.t_ms.wrapping_sub(last.t_ms) as i32 as f32 / 1000.0).max(MIN_DT_S);
      let step = ((s.x - last.x).powi(2) + (s.y - last.y).powi(2)).sqrt();
      let a = match self.smoothing {
        Smoothing::None => 1.0,
        Smoothing::Ema { alpha } => alpha.clamp(0.0, 1.0),
        Smoothing::Pixels { .. } => PIXELS_ALPHA,
        Smoothing::OneEuro {
          min_cutoff,
          beta,
          d_cutoff,
        } => {
          self.speed += alpha(d_cutoff, dt) * (step / dt - self.speed);
          alpha(min_cutoff + beta * self.speed, dt)
        }
      };
      let (mut fx, mut fy) = (prev.x + a * (s.x - prev.x), prev.y + a * (s.y - prev.y));
      let lag = ((fx - s.x).powi(2) + (fy - s.y).powi(2)).sqrt();
      let max_lag = match self.smoothing {
        Smoothing::Pixels { pixel } => pixel * PIXELS_MAX_LAG,
        _ => step,
      };
      if lag > max_lag {
        let k = max_lag / lag;
        fx = s.x + (fx - s.x) * k;
        fy = s.y + (fy - s.y) * k;
      }
      p.x = fx;
      p.y = fy;
    }
    self.last_raw = Some(s);
    self.wet.points.push(p);
    self.wet.committed = self.wet.points.len();
  }

  /// The stroke to store: smoothed points ending at the last raw sample, thinned, on the canonical grid. `None` if
  /// no sample was committed.
  pub fn finish(mut self, id: StrokeId) -> Option<Stroke> {
    let last = self.last_raw?;
    self.wet.points.truncate(self.wet.committed);
    let mut points = self.wet.points;
    if let Some(p) = points.last_mut() {
      p.x = last.x;
      p.y = last.y;
    }
    let mut out = StrokePoints::with_capacity(points.len());
    for p in thin(&points, THIN_TOLERANCE) {
      let p = p.canonical();
      match out.last() {
        Some(q)
          if q.x == p.x
            && q.y == p.y
            && q.pressure == p.pressure
            && q.width_factor == p.width_factor
            && q.tilt == p.tilt => {}
        _ => out.push(p),
      }
    }
    out.shrink_to_fit();
    Some(Stroke {
      id,
      tool: self.wet.style.tool,
      color: self.wet.style.color,
      width: self.wet.style.width,
      fit_to_curve: false,
      flat_ends: false,
      points: out,
    })
  }
}

fn alpha(cutoff_hz: f32, dt_s: f32) -> f32 {
  let tau = 1.0 / (std::f32::consts::TAU * cutoff_hz.max(1e-3));
  1.0 / (1.0 + tau / dt_s)
}

/// Douglas-Peucker on position, pressure, width and angles: drops points whose distance to the kept polyline is at most
/// `tolerance` and whose pressure, tilt and azimuth are within small bounds of the interpolated values. Endpoints
/// always stay.
pub fn thin(points: &[InkPoint], tolerance: f32) -> Vec<InkPoint> {
  if points.len() < 3 {
    return points.to_vec();
  }
  let mut keep = vec![false; points.len()];
  keep[0] = true;
  keep[points.len() - 1] = true;
  let mut stack = vec![(0, points.len() - 1)];
  while let Some((a, b)) = stack.pop() {
    let mut worst = (1.0, 0);
    for i in a + 1..b {
      let e = error(&points[a], &points[b], &points[i], tolerance);
      if e > worst.0 {
        worst = (e, i);
      }
    }
    if worst.1 != 0 {
      keep[worst.1] = true;
      stack.push((a, worst.1));
      stack.push((worst.1, b));
    }
  }
  points.iter().zip(keep).filter(|(_, k)| *k).map(|(p, _)| *p).collect()
}

/// Error of dropping `p` between `a` and `b`, scaled so that 1 is the largest allowed in every channel.
fn error(a: &InkPoint, b: &InkPoint, p: &InkPoint, tolerance: f32) -> f32 {
  let (dx, dy) = (b.x - a.x, b.y - a.y);
  let len2 = dx * dx + dy * dy;
  let t = if len2 > 0.0 {
    (((p.x - a.x) * dx + (p.y - a.y) * dy) / len2).clamp(0.0, 1.0)
  } else {
    0.0
  };
  let (qx, qy) = (a.x + t * dx, a.y + t * dy);
  let mut e = ((p.x - qx).powi(2) + (p.y - qy).powi(2)).sqrt() / tolerance.max(1e-6);
  let channel = |va: Option<f32>, vb: Option<f32>, vp: Option<f32>, tol: f32| match (va, vb, vp) {
    (None, None, None) => 0.0,
    (Some(va), Some(vb), Some(vp)) => (va + t * (vb - va) - vp).abs() / tol,
    _ => f32::INFINITY,
  };
  e = e.max(channel(a.pressure, b.pressure, p.pressure, PRESSURE_TOLERANCE));
  let start = crate::point_factor(a);
  let predicted = start + t * (crate::point_factor(b) - start);
  e = e.max((predicted - crate::point_factor(p)).abs() / FACTOR_TOLERANCE);
  e = e.max(channel(a.tilt, b.tilt, p.tilt, ANGLE_TOLERANCE));
  e.max(channel(a.azimuth, b.azimuth, p.azimuth, ANGLE_TOLERANCE))
}

#[cfg(test)]
mod tests {
  use super::*;

  fn seg_dist(p: &InkPoint, a: &InkPoint, b: &InkPoint) -> f32 {
    crate::hit::point_segment_distance((p.x, p.y), (a.x, a.y), (b.x, b.y))
  }

  #[test]
  fn thinning_keeps_corners_and_bounds_the_error() {
    let mut pts: Vec<InkPoint> = (0..=100).map(|i| InkPoint::new(i as f32, 0.0)).collect();
    pts.extend((1..=100).map(|i| InkPoint::new(100.0, i as f32 * 0.5)));
    let thinned = thin(&pts, THIN_TOLERANCE);
    assert_eq!(thinned.len(), 3, "{thinned:?}");
    let mut state = 1u64;
    let mut rnd = || {
      state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
      ((state >> 40) as f32 / (1u64 << 24) as f32) - 0.5
    };
    let wobbly: Vec<InkPoint> = (0..2000)
      .map(|i| InkPoint::new(i as f32 * 0.3, (i as f32 * 0.01).sin() * 20.0 + rnd() * 0.15))
      .collect();
    let thinned = thin(&wobbly, THIN_TOLERANCE);
    assert!(thinned.len() < wobbly.len() / 2, "{}", thinned.len());
    for p in &wobbly {
      let d = thinned
        .windows(2)
        .map(|w| seg_dist(p, &w[0], &w[1]))
        .fold(f32::INFINITY, f32::min);
      assert!(d <= THIN_TOLERANCE + 1e-4, "{d}");
    }
  }

  #[test]
  fn thinning_keeps_factor_changes() {
    let mut points = [0., 1., 2.].map(|x| InkPoint::new(x, 0.));
    points[1].width_factor = Some(3.);
    assert_eq!(thin(&points, THIN_TOLERANCE), points);
  }

  #[test]
  fn thinning_keeps_pressure_changes() {
    let pts: Vec<InkPoint> = (0..=10)
      .map(|i| InkPoint::with_pressure(i as f32, 0.0, if i == 5 { 0.9 } else { 0.5 }))
      .collect();
    assert_eq!(thin(&pts, THIN_TOLERANCE).len(), 5);
  }

  #[test]
  fn lag_is_at_most_one_sample() {
    for smoothing in [
      Smoothing::Ema { alpha: 0.5 },
      Smoothing::Ema { alpha: 0.05 },
      Smoothing::OneEuro {
        min_cutoff: 0.01,
        beta: 0.0,
        d_cutoff: 1.0,
      },
    ] {
      let mut b = StrokeBuilder::with_smoothing(InkStyle::pen(), smoothing);
      let samples: Vec<Sample> = (0..300)
        .map(|i| {
          let t = i as f32 * 0.02;
          Sample::new(t.cos() * 50.0 + t * 3.0, t.sin() * 30.0, i * 4)
        })
        .collect();
      for (i, s) in samples.iter().enumerate() {
        b.push(std::slice::from_ref(s));
        let w = b.wet();
        let p = w.points[w.committed - 1];
        if i > 0 {
          let prev = samples[i - 1];
          let step = ((s.x - prev.x).powi(2) + (s.y - prev.y).powi(2)).sqrt();
          let lag = ((p.x - s.x).powi(2) + (p.y - s.y).powi(2)).sqrt();
          assert!(
            lag <= step * 1.0001 + 1e-5,
            "{smoothing:?} {i}: lag {lag} > step {step}"
          );
        }
      }
      let stroke = b.finish(StrokeId::new()).unwrap();
      let last = stroke.points.last().unwrap();
      let end = samples.last().unwrap();
      assert!((last.x - end.x).abs() < 0.01 && (last.y - end.y).abs() < 0.01);
    }
  }

  #[test]
  fn predicted_samples_are_shown_but_not_stored() {
    let mut b = StrokeBuilder::with_smoothing(InkStyle::pen(), Smoothing::None);
    let mut pred = Sample::new(100.0, 100.0, 10);
    pred.predicted = true;
    b.push(&[Sample::new(0.0, 0.0, 0), Sample::new(10.0, 0.0, 5), pred]);
    assert_eq!(b.wet().points.len(), 3);
    assert_eq!(b.wet().committed, 2);
    b.push(&[Sample::new(20.0, 0.0, 10)]);
    assert_eq!(b.wet().points.len(), 3, "old prediction dropped");
    b.push(&[pred]);
    let s = b.finish(StrokeId::new()).unwrap();
    assert!(s.points.iter().all(|p| p.x <= 20.0));
    assert_eq!(s.points.len(), 2, "straight run thinned");
  }

  #[test]
  fn output_is_canonical_and_robust() {
    let mut b = StrokeBuilder::new(InkStyle::highlighter(), PointerKind::Mouse);
    assert!(b.clone().finish(StrokeId::new()).is_none());
    b.push(&[
      Sample::with_pressure(f32::NAN, 1.0 / 3.0, 2.0, 7),
      Sample::with_pressure(f32::INFINITY, 0.1, -1.0, 3),
      Sample::new(1e30, -1e30, 9),
    ]);
    let s = b.finish(StrokeId::new()).unwrap();
    for p in &s.points {
      assert_eq!(p.canonical(), p);
    }
    let mut dot = StrokeBuilder::new(InkStyle::pen(), PointerKind::Pen);
    dot.push(&[Sample::new(5.0, 5.0, 0), Sample::new(5.0, 5.0, 8)]);
    assert_eq!(dot.finish(StrokeId::new()).unwrap().points.len(), 1);
  }

  #[test]
  fn whole_pixel_pen_positions_draw_a_smooth_curve() {
    // a slow circle of 40 px at 60 px/s, 360 samples a second, as Edge reports it
    let (r, pixel) = (40.0f32, 0.75f32);
    let at = |i: usize| (i as f32 / 360.0 * 60.0 / r).sin_cos();
    let kinks = |smoothing| {
      let mut b = StrokeBuilder::with_smoothing(InkStyle::pen(), smoothing);
      let (mut worst, mut turns) = (0.0f32, Vec::new());
      for i in 0..1000 {
        let (y, x) = at(i);
        let (x, y) = ((x * r).round() * pixel, (y * r).round() * pixel);
        // pressure changes with every sample, also where the position does not
        let s = Sample {
          pressure: Some(0.3 + (i % 7) as f32 * 0.01),
          ..Sample::new(x, y, (i as f32 * 2.8) as u32)
        };
        b.push(&[s]);
        let p = b.wet().points.last().copied().expect("a point");
        worst = worst.max((p.x - x).hypot(p.y - y));
      }
      let mut far = vec![b.wet().points[0]];
      for p in &b.wet().points {
        let q = far[far.len() - 1];
        if (p.x - q.x).hypot(p.y - q.y) >= 3.0 * pixel {
          far.push(*p);
        }
      }
      for w in far.windows(3) {
        let (u, v) = ((w[1].x - w[0].x, w[1].y - w[0].y), (w[2].x - w[1].x, w[2].y - w[1].y));
        turns.push((u.0 * v.1 - u.1 * v.0).atan2(u.0 * v.0 + u.1 * v.1).abs().to_degrees());
      }
      turns.sort_by(f32::total_cmp);
      (turns[turns.len() / 2], worst)
    };
    let (raw, _) = kinks(Smoothing::None);
    let (smooth, lag) = kinks(Smoothing::Pixels { pixel });
    assert!(smooth < 0.6 * raw, "{raw} -> {smooth} degrees");
    assert!(lag <= 1.5 * pixel + 1e-3, "{lag} pt behind the pen");
  }
}
