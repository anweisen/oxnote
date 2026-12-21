use oxnote_core::InkPoint;
use serde::{Deserialize, Serialize};

/// What produced a pointer event. The eraser end of a pen erases whatever tool is selected.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PointerKind {
  #[default]
  Pen,
  Eraser,
  Mouse,
  Touch,
}

/// One input sample in page points.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Sample {
  pub x: f32,
  pub y: f32,
  /// 0..=1; `None` for devices without pressure (mouse, most touch screens).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub pressure: Option<f32>,
  /// Radians from upright, see [`InkPoint::tilt`].
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub tilt: Option<f32>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub azimuth: Option<f32>,
  /// Event time in ms on any monotonic clock; only differences are used.
  #[serde(default)]
  pub t_ms: u32,
  /// A platform prediction of where the pen will be: drawn wet, never stored.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub predicted: bool,
}

impl Sample {
  pub fn new(x: f32, y: f32, t_ms: u32) -> Self {
    Self {
      x,
      y,
      t_ms,
      ..Default::default()
    }
  }

  pub fn with_pressure(x: f32, y: f32, pressure: f32, t_ms: u32) -> Self {
    Self {
      pressure: Some(pressure),
      ..Self::new(x, y, t_ms)
    }
  }

  /// Non-finite coordinates (broken drivers, fuzzers) become 0 so no NaN reaches the geometry.
  pub(crate) fn sanitized(mut self) -> Self {
    let max = oxnote_core::ink::quant::COORD_MAX;
    let fix = |v: f32| if v.is_finite() { v.clamp(-max, max) } else { 0.0 };
    self.x = fix(self.x);
    self.y = fix(self.y);
    let opt = |v: Option<f32>| v.filter(|v| v.is_finite());
    self.pressure = opt(self.pressure).map(|p| p.clamp(0.0, 1.0));
    self.tilt = opt(self.tilt);
    self.azimuth = opt(self.azimuth);
    self
  }

  /// Resolve the pen response and record time relative to the stroke start.
  pub fn point(&self, t0: u32) -> InkPoint {
    InkPoint {
      x: self.x,
      y: self.y,
      pressure: self.pressure,
      width_factor: self.pressure.map(|p| {
        use oxnote_core::ink::quant;
        crate::pressure_width(quant::pressure_value(quant::pressure(p)))
      }),
      tilt: self.tilt,
      azimuth: self.azimuth,
      t_ms: Some(self.t_ms.wrapping_sub(t0)),
    }
  }
}
