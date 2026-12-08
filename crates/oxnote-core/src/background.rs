//! Page background: page colour and rule lines, shaped after OneNote's `PageSettings` (oracle XML in
//! `testdata/onenote-oracle/page-backgrounds.xml`).
//!
//! Where the lines lie is not stored: OneNote draws every rule, grid and margin line through one fixed point of the
//! page and repeats them from there in both directions, so the origin is a renderer constant.

use serde::{Deserialize, Serialize};

use crate::geom::Color;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PageBackground {
  /// `None` is OneNote's "automatic" (the renderer's page colour).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub color: Option<Color>,
  /// `None` when rule lines are hidden.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub lines: Option<RuleLines>,
}

/// Horizontal lines alone are ruled paper, horizontal and vertical together a grid.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RuleLines {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub horizontal: Option<LineSet>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub vertical: Option<LineSet>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub margin: Option<MarginLine>,
}

/// Parallel lines `spacing` points apart.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct LineSet {
  pub spacing: f32,
  pub color: Color,
}

/// The vertical margin line of ruled paper; its position is a renderer constant like the line origin.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct MarginLine {
  pub color: Color,
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  fn ruled() -> PageBackground {
    PageBackground {
      color: Some(Color::rgb(0xde, 0xeb, 0xf7)),
      lines: Some(RuleLines {
        horizontal: Some(LineSet {
          spacing: 23.76,
          color: Color::rgb(0xca, 0xeb, 0xfd),
        }),
        vertical: None,
        margin: Some(MarginLine {
          color: Color::rgb(0xff, 0x50, 0x50),
        }),
      }),
    }
  }

  #[test]
  fn wire_format() {
    let bg = ruled();
    let v = serde_json::to_value(&bg).unwrap();
    assert_eq!(
      v,
      json!({
        "color": {"r": 222, "g": 235, "b": 247, "a": 255},
        "lines": {
          "horizontal": {"spacing": 23.760000228881836, "color": {"r": 202, "g": 235, "b": 253, "a": 255}},
          "margin": {"color": {"r": 255, "g": 80, "b": 80, "a": 255}}
        }
      })
    );
    assert_eq!(serde_json::from_value::<PageBackground>(v).unwrap(), bg);
  }

  #[test]
  fn round_trip() {
    let grid = PageBackground {
      color: None,
      lines: Some(RuleLines {
        horizontal: Some(LineSet {
          spacing: 28.3464,
          color: Color::rgb(255, 0, 0),
        }),
        vertical: Some(LineSet {
          spacing: 28.3464,
          color: Color::rgb(255, 0, 0),
        }),
        margin: None,
      }),
    };
    for bg in [ruled(), grid, PageBackground::default()] {
      let json = serde_json::to_string(&bg).unwrap();
      assert_eq!(serde_json::from_str::<PageBackground>(&json).unwrap(), bg, "{json}");
    }
    assert_eq!(serde_json::to_string(&PageBackground::default()).unwrap(), "{}");
  }
}
