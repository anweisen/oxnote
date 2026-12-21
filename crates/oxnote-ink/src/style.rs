use oxnote_core::{Color, InkPoint, InkTool, Stroke};
use serde::{Deserialize, Serialize};

/// Width factor at pressure 0. With [`PRESSURE_PEAK`] measured from OneNote (M15-3): OneNote draws a point
/// `width * (0.25 + 1.5 p)` wide, linear in pressure, so p 0.5 is the nominal width.
pub const PRESSURE_FLOOR: f32 = 0.25;
/// Width factor at pressure 1.
pub const PRESSURE_PEAK: f32 = 1.75;
/// The pressure drawn at the nominal width: what a point without pressure counts as wherever pressure is interpolated.
pub const NOMINAL_PRESSURE: f32 = 0.5;

/// The pressure `pressure` is drawn with: clamped to 0..1, [`NOMINAL_PRESSURE`] when missing or not finite.
pub fn drawn_pressure(pressure: Option<f32>) -> f32 {
  match pressure {
    Some(p) if p.is_finite() => p.clamp(0.0, 1.0),
    _ => NOMINAL_PRESSURE,
  }
}

/// Default response for new pen input.
pub fn pressure_width(p: f32) -> f32 {
  PRESSURE_FLOOR + (PRESSURE_PEAK - PRESSURE_FLOOR) * p
}

// Frozen for unresolved points in older notebooks, independent of future pen presets.
const LEGACY_FLOOR: f32 = 0.25;
const LEGACY_PEAK: f32 = 1.75;

/// Stored diameter multiplier, falling back to the original response only for unresolved points.
pub fn point_factor(point: &InkPoint) -> f32 {
  point.width_factor.unwrap_or_else(|| match point.pressure {
    Some(p) if p.is_finite() => LEGACY_FLOOR + (LEGACY_PEAK - LEGACY_FLOOR) * p.clamp(0., 1.),
    _ => 1.,
  })
}

/// Shared by rendering and hit testing, including single-point dots.
pub fn radius(width: f32, factor: f32) -> f32 {
  (width.max(0.) * 0.5 * factor).max(0.01)
}

/// Radius at a stored point, indexed alongside its coordinates.
pub fn radius_at(width: f32, points: &oxnote_core::StrokePoints, i: usize) -> f32 {
  radius(width, point_factor(&points.get(i).unwrap_or_default()))
}

pub fn max_radius(stroke: &Stroke) -> f32 {
  stroke
    .points
    .iter()
    .map(|p| radius(stroke.width, point_factor(&p)))
    .fold(0., f32::max)
}

/// Tool, colour and nominal width of new strokes.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct InkStyle {
  pub tool: InkTool,
  pub color: Color,
  /// Nominal width in points: drawn without pressure and at pressure 0.5.
  pub width: f32,
}

impl InkStyle {
  pub const fn pen() -> Self {
    Self {
      tool: InkTool::Pen,
      color: Color::BLACK,
      width: 1.5,
    }
  }

  pub const fn pencil() -> Self {
    Self {
      tool: InkTool::Pencil,
      color: Color::rgb(64, 64, 64),
      width: 1.0,
    }
  }

  /// Yellow; the canvas draws highlighters translucent and below other ink.
  pub const fn highlighter() -> Self {
    Self {
      tool: InkTool::Highlighter,
      color: Color::rgb(255, 235, 0),
      width: 12.0,
    }
  }

  pub fn for_tool(tool: InkTool) -> Self {
    match tool {
      InkTool::Pen => Self::pen(),
      InkTool::Pencil => Self::pencil(),
      InkTool::Highlighter => Self::highlighter(),
    }
  }
}

impl Default for InkStyle {
  fn default() -> Self {
    Self::pen()
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn captured_response_is_independent_of_the_default() {
    let alternate = |p: f32| 1. + 2. * p;
    let mut point = InkPoint::with_pressure(0., 0., 0.75);
    assert_eq!(point_factor(&point), 1.375);
    point.width_factor = point.pressure.map(alternate);
    assert_ne!(pressure_width(0.75), point_factor(&point));
    assert_eq!(point_factor(&point), 2.5);
    point.pressure = None;
    assert_eq!(
      max_radius(&Stroke {
        id: oxnote_core::StrokeId::new(),
        tool: InkTool::Pen,
        color: Color::BLACK,
        width: 4.,
        fit_to_curve: false,
        points: vec![point].into()
      }),
      5.
    );
  }

  #[test]
  fn radius_monotone_and_finite() {
    let radii: Vec<f32> = [0.0, 0.1, 0.25, 0.5, 0.75, 1.0]
      .iter()
      .map(|&p| radius(4.0, pressure_width(p)))
      .collect();
    assert!(radii.iter().all(|r| r.is_finite() && *r > 0.0), "{radii:?}");
    assert!(radii.windows(2).all(|w| w[0] < w[1]), "not increasing: {radii:?}");
    assert!((radii[0] - 2.0 * PRESSURE_FLOOR).abs() < 1e-6);
    assert!((radii[5] - 2.0 * PRESSURE_PEAK).abs() < 1e-6);
    assert_eq!(
      radius(4.0, point_factor(&InkPoint::default())),
      2.0,
      "no pressure draws the nominal width"
    );
    assert_eq!(radius(4.0, pressure_width(NOMINAL_PRESSURE)), 2.0);
  }

  /// Median OneNote width / nominal width per pressure, measured at 400 % with a 9.92 pt pen (M15-3, oracle W1).
  #[test]
  fn radius_matches_oracle() {
    let measured = [
      (0.130, 0.440),
      (0.227, 0.586),
      (0.317, 0.721),
      (0.424, 0.882),
      (0.544, 1.061),
      (0.656, 1.228),
      (0.750, 1.371),
    ];
    let width = 9.921258;
    for (p, ratio) in measured {
      let got = radius(width, pressure_width(p)) * 2.0 / width;
      assert!((got / ratio - 1.0).abs() < 0.02, "p {p}: {got} vs OneNote {ratio}");
    }
    // pressure-free ink is drawn at the nominal width (4.008 pt for a 4 pt pen in OneNote's PDF export)
    assert_eq!(radius(4.0, point_factor(&InkPoint::default())) * 2.0, 4.0);
  }
}
