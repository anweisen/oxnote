use oxnote_core::{Color, InkTool};
use serde::{Deserialize, Serialize};

/// Width factor at pressure 0; pressure 1 draws the nominal width.
pub const MIN_PRESSURE_WIDTH: f32 = 0.2;

/// Radius of a stroke of nominal `width` at a point with `pressure`. The canvas draws with it and hit testing uses it,
/// so hits match what is drawn.
pub fn radius(width: f32, pressure: Option<f32>) -> f32 {
  let factor = match pressure {
    Some(p) if p.is_finite() => MIN_PRESSURE_WIDTH + (1.0 - MIN_PRESSURE_WIDTH) * p.clamp(0.0, 1.0),
    _ => 1.0,
  };
  (width.max(0.0) * 0.5 * factor).max(0.01)
}

/// Tool, colour and nominal width of new strokes.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct InkStyle {
  pub tool: InkTool,
  pub color: Color,
  /// Points at pressure 1.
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
  fn radius_is_finite_and_increasing_in_pressure() {
    let radii: Vec<f32> = [0.0, 0.1, 0.25, 0.5, 0.75, 1.0]
      .iter()
      .map(|&p| radius(4.0, Some(p)))
      .collect();
    assert!(radii.iter().all(|r| r.is_finite() && *r > 0.0), "{radii:?}");
    assert!(radii.windows(2).all(|w| w[0] < w[1]), "not increasing: {radii:?}");
    assert!((radii[0] - 2.0 * MIN_PRESSURE_WIDTH).abs() < 1e-6);
    assert!((radii[5] - 2.0).abs() < 1e-6);
    assert_eq!(radius(4.0, None), 2.0, "no pressure draws the nominal width");
  }
}
