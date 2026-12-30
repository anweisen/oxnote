//! From pointer samples to a stored stroke: smoothing with bounded lag, wet preview incl. predicted samples,
//! the points that shape its curve ([`crate::fit`]), canonical grid.

use oxnote_core::{InkPoint, Stroke, StrokeId};

use crate::fit::fit_for_stroke;
use crate::sample::{PointerKind, Sample};
use crate::style::InkStyle;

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
  /// Drawn as the curve through the points ([`oxnote_core::curve`]), not as lines between them.
  pub curve: bool,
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
        curve: true,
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

  /// The stroke to store: a curve along the smoothed points ending at the last raw sample, on the canonical grid. `None` if
  /// no sample was committed.
  pub fn finish(mut self, id: StrokeId) -> Option<Stroke> {
    let last = self.last_raw?;
    self.wet.points.truncate(self.wet.committed);
    let mut points = self.wet.points;
    if let Some(p) = points.last_mut() {
      p.x = last.x;
      p.y = last.y;
    }
    let (mut out, bent) = fit_for_stroke(&points, MAX_CURVE_COST);
    // Mark the grid canonical before the editor shares these points with undo and the log.
    out.canonicalize();
    Some(Stroke {
      id,
      tool: self.wet.style.tool,
      color: self.wet.style.color,
      width: self.wet.style.width,
      fit_to_curve: bent,
      flat_ends: false,
      points: out,
    })
  }
}

/// How many times the pieces of the straight lines a curve may take to draw. Loops take fewer than those; hatching, whose
/// corners the curve has to be tied down at, takes several times as many and is all straight lines anyway.
const MAX_CURVE_COST: f32 = 1.5;

fn alpha(cutoff_hz: f32, dt_s: f32) -> f32 {
  let tau = 1.0 / (std::f32::consts::TAU * cutoff_hz.max(1e-3));
  1.0 / (1.0 + tau / dt_s)
}

#[cfg(test)]
mod tests {
  use super::*;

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
