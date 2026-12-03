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

  /// Move every point by (`dx`, `dy`).
  pub fn translate(&mut self, dx: f32, dy: f32) {
    for p in self.strokes.iter_mut().flat_map(|s| s.points.iter_mut()) {
      p.x += dx;
      p.y += dy;
    }
  }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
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
  pub points: Vec<InkPoint>,
}

impl Stroke {
  pub fn bounds(&self) -> Option<Rect> {
    Rect::bounding(self.points.iter().map(|p| Point::new(p.x, p.y)))
  }

  pub fn has_pressure(&self) -> bool {
    self.points.iter().any(|p| p.pressure.is_some())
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
}
