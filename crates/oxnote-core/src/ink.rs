use serde::{Deserialize, Serialize};

use crate::geom::{Color, Point, Rect};
use crate::id::StrokeId;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct InkContent {
  pub strokes: Vec<Stroke>,
}

impl InkContent {
  pub fn bounds(&self) -> Option<Rect> {
    self
      .strokes
      .iter()
      .filter_map(Stroke::bounds)
      .reduce(|a, b| a.union(&b))
  }

  /// Snaps every point onto the stored grid, see [`InkPoint::canonical`].
  pub fn canonicalize(&mut self) {
    self.strokes.iter_mut().for_each(Stroke::canonicalize);
  }

  /// Move every point by (`dx`, `dy`).
  pub fn translate(&mut self, dx: f32, dy: f32) {
    for p in self.strokes.iter_mut().flat_map(|s| s.points.iter_mut()) {
      p.x += dx;
      p.y += dy;
    }
  }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InkTool {
  #[default]
  Pen,
  Pencil,
  /// Drawn translucent and below other ink.
  Highlighter,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stroke {
  pub id: StrokeId,
  pub tool: InkTool,
  pub color: Color,
  /// Nominal width in points at pressure 1.0.
  pub width: f32,
  /// OneNote's fit-to-curve: drawn as a smooth curve through the points.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub fit_to_curve: bool,
  pub points: Vec<InkPoint>,
}

impl Stroke {
  pub fn bounds(&self) -> Option<Rect> {
    Rect::bounding(self.points.iter().map(|p| Point::new(p.x, p.y)))
  }

  pub fn has_pressure(&self) -> bool {
    self.points.iter().any(|p| p.pressure.is_some())
  }

  /// Snaps every point onto the stored grid, see [`InkPoint::canonical`].
  pub fn canonicalize(&mut self) {
    for p in &mut self.points {
      *p = p.canonical();
    }
  }
}

/// One sample of a stroke. Coordinates are points relative to the owning block's origin.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct InkPoint {
  pub x: f32,
  pub y: f32,
  /// Normalized 0.0..=1.0. `None` when the input device or source format had none; render as 1.0.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub pressure: Option<f32>,
  /// Angle between pen and the surface normal, radians (0 = upright).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub tilt: Option<f32>,
  /// Pen direction projected on the surface, radians clockwise from the +x axis.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub azimuth: Option<f32>,
  /// Milliseconds since the first point of the stroke.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub t_ms: Option<u32>,
}

impl InkPoint {
  pub fn new(x: f32, y: f32) -> Self {
    Self {
      x,
      y,
      ..Default::default()
    }
  }

  pub fn with_pressure(x: f32, y: f32, pressure: f32) -> Self {
    Self {
      x,
      y,
      pressure: Some(pressure),
      ..Default::default()
    }
  }

  /// This point on the fixed-point grid of [`quant`]: coordinates in steps of 1/256 pt, pressure in 1/16384,
  /// angles in 1/4096 rad, each clamped to its range, NaN as 0. Idempotent. Ink entering the model (importers, the
  /// store) is canonical, so it survives the store's compact encoding exactly.
  pub fn canonical(self) -> Self {
    Self {
      x: quant::coord_value(quant::coord(self.x)),
      y: quant::coord_value(quant::coord(self.y)),
      pressure: self.pressure.map(|v| quant::pressure_value(quant::pressure(v))),
      tilt: self.tilt.map(|v| quant::angle_value(quant::tilt(v))),
      azimuth: self.azimuth.map(|v| quant::angle_value(quant::azimuth(v))),
      t_ms: self.t_ms,
    }
  }
}

/// Fixed-point grid of ink points. Every channel is stored as an integer number of steps (see the store's compact
/// stroke encoding); [`InkPoint::canonical`] snaps a point onto this grid so that what is stored reads back exactly.
///
/// Steps are powers of two, so a canonical `f32` times its step count is an exact integer and canonicalizing twice
/// changes nothing. Resolutions sit well below what input hardware delivers: OneNote stores 0.01 mm (0.028 pt),
/// pen digitizers report about 0.005 mm (0.014 pt) at best, 8192 pressure levels and tilt in whole degrees.
pub mod quant {
  use std::f32::consts::{FRAC_PI_2, TAU};

  /// Coordinate steps per point: 1/256 pt = 0.0014 mm.
  pub const COORD_STEPS: f64 = 256.0;
  /// Coordinates are clamped to +-2^23 pt (about 3 km), so steps fit in 32 bits.
  pub const COORD_MAX: f32 = 8_388_608.0;
  /// Pressure steps for 0.0..=1.0 (16384 levels).
  pub const PRESSURE_STEPS: f64 = 16384.0;
  /// Angle steps per radian: 1/4096 rad = 0.014 degrees.
  pub const ANGLE_STEPS: f64 = 4096.0;
  /// Tilt is clamped to 0..=pi/2, azimuth to -2pi..=2pi (both common conventions fit).
  pub const TILT_MAX: f32 = FRAC_PI_2;
  pub const AZIMUTH_MAX: f32 = TAU;

  fn steps(v: f32, lo: f32, hi: f32, per_unit: f64) -> i64 {
    if v.is_nan() {
      return 0;
    }
    (f64::from(v.clamp(lo, hi)) * per_unit).round() as i64
  }

  fn value(q: i64, per_unit: f64) -> f32 {
    (q as f64 / per_unit) as f32
  }

  pub fn coord(v: f32) -> i64 {
    steps(v, -COORD_MAX, COORD_MAX, COORD_STEPS)
  }

  pub fn coord_value(q: i64) -> f32 {
    value(q, COORD_STEPS)
  }

  pub fn pressure(v: f32) -> i64 {
    steps(v, 0.0, 1.0, PRESSURE_STEPS)
  }

  pub fn pressure_value(q: i64) -> f32 {
    value(q, PRESSURE_STEPS)
  }

  pub fn tilt(v: f32) -> i64 {
    steps(v, 0.0, TILT_MAX, ANGLE_STEPS)
  }

  pub fn azimuth(v: f32) -> i64 {
    steps(v, -AZIMUTH_MAX, AZIMUTH_MAX, ANGLE_STEPS)
  }

  pub fn angle_value(q: i64) -> f32 {
    value(q, ANGLE_STEPS)
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn bounds_and_translate() {
    let stroke = |pts: &[(f32, f32)]| Stroke {
      id: StrokeId::new(),
      tool: InkTool::Pen,
      color: Color::BLACK,
      width: 1.0,
      fit_to_curve: false,
      points: pts.iter().map(|&(x, y)| InkPoint::new(x, y)).collect(),
    };
    let mut ink = InkContent {
      strokes: vec![stroke(&[(1.0, 1.0), (3.0, 2.0)]), stroke(&[(-1.0, 5.0)])],
    };
    assert_eq!(ink.bounds(), Some(Rect::new(-1.0, 1.0, 4.0, 4.0)));
    ink.translate(1.0, -1.0);
    assert_eq!(ink.bounds(), Some(Rect::new(0.0, 0.0, 4.0, 4.0)));
    assert!(!ink.strokes[0].has_pressure());
  }

  #[test]
  fn optional_fields_are_omitted() {
    let json = serde_json::to_string(&InkPoint::new(1.0, 2.0)).unwrap();
    assert_eq!(json, r#"{"x":1.0,"y":2.0}"#);
    let p: InkPoint = serde_json::from_str(r#"{"x":1,"y":2,"pressure":0.5,"t_ms":12}"#).unwrap();
    assert_eq!(p.pressure, Some(0.5));
    assert_eq!(p.t_ms, Some(12));
  }

  fn interesting_f32(state: &mut u64) -> f32 {
    *state = state
      .wrapping_mul(6364136223846793005)
      .wrapping_add(1442695040888963407);
    let r = (*state >> 33) as u32;
    match r % 8 {
      0 => f32::from_bits(r.rotate_left(7)),
      1 => [
        0.0,
        -0.0,
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::MAX,
        f32::MIN,
        f32::EPSILON,
      ][r as usize % 8],
      2 => (r % 2000) as f32 / 1000.0,
      3 => quant::COORD_MAX + (r % 5) as f32 - 2.0,
      _ => (r as i32) as f32 / 977.0,
    }
  }

  #[test]
  fn canonical_is_idempotent_and_on_the_grid() {
    let mut state = 7;
    for _ in 0..200_000 {
      let mut f = || interesting_f32(&mut state);
      let p = InkPoint {
        x: f(),
        y: f(),
        pressure: Some(f()),
        tilt: Some(f()),
        azimuth: Some(f()),
        t_ms: Some(f().to_bits()),
      };
      let c = p.canonical();
      assert_eq!(c.canonical(), c, "{p:?}");
      for v in [c.x, c.y, c.pressure.unwrap(), c.tilt.unwrap(), c.azimuth.unwrap()] {
        assert!(v.is_finite() && v.to_bits() != (-0.0f32).to_bits(), "{p:?} -> {c:?}");
      }
      assert_eq!(quant::coord_value(quant::coord(c.x)), c.x);
      assert!((0.0..=1.0).contains(&c.pressure.unwrap()));
      assert_eq!(c.t_ms, p.t_ms);
      if p.x.is_finite() && p.x.abs() < 1e6 {
        assert!(
          (c.x - p.x).abs() <= 1.0 / 512.0 + p.x.abs() * f32::EPSILON,
          "{} -> {}",
          p.x,
          c.x
        );
      }
    }
  }

  #[test]
  fn canonical_values() {
    let p = InkPoint::with_pressure(1.0 / 3.0, -2.5, 0.5).canonical();
    assert_eq!((p.x, p.y, p.pressure), (85.0 / 256.0, -2.5, Some(0.5)));
    let p = InkPoint {
      x: f32::NAN,
      y: f32::INFINITY,
      tilt: Some(9.0),
      azimuth: Some(-9.0),
      ..Default::default()
    }
    .canonical();
    assert_eq!((p.x, p.y), (0.0, quant::COORD_MAX));
    assert_eq!(p.tilt, Some(quant::angle_value(quant::tilt(quant::TILT_MAX))));
    assert_eq!(p.azimuth, Some(quant::angle_value(quant::azimuth(-quant::AZIMUTH_MAX))));
    assert_eq!(p.pressure, None);
  }
}
