//! The tip of a hovering pointer, drawn above the page.

use bytemuck::{Pod, Zeroable};
use oxnote_core::{InkTool, Point};
use oxnote_ink::Tip;

use crate::shape::{HIGHLIGHTER_OPACITY, rgba};
use crate::view::{PX_PER_PT, View};

/// Smallest diameter on screen, in pixels.
const MIN_DIAMETER_PX: f32 = 2.0;
/// Length of a crosshair arm, in line widths.
const ARM: f32 = 9.0;

const KIND_INK: u32 = 0;
const KIND_ERASER: u32 = 1;
const KIND_CROSSHAIR: u32 = 2;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Preview {
  pub tip: Tip,
  /// Centre in canvas pixels: it stays under the pointer while the view moves.
  pub at: Point,
}

/// One instance of `shaders/preview.wgsl`, in pixels.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub(crate) struct Mark {
  at: [f32; 2],
  /// Of the tip; arm length of the crosshair.
  radius: f32,
  /// Width of each of the two outline rings.
  line: f32,
  kind: u32,
  /// Straight-alpha sRGB.
  color: [f32; 4],
}

impl Preview {
  pub(crate) fn mark(&self, view: &View) -> Mark {
    let display = view.scale / PX_PER_PT;
    let line = display.round().max(1.0);
    let radius = |r: f32| (r * view.px_per_pt()).max(MIN_DIAMETER_PX / 2.0);
    let mut at = [self.at.x, self.at.y];
    let (kind, radius, color) = match self.tip {
      Tip::Ink { tool, color, width } => {
        let mut color = rgba(color);
        if tool == InkTool::Highlighter {
          color[3] *= HIGHLIGHTER_OPACITY;
        }
        (KIND_INK, radius(width / 2.0), color)
      }
      Tip::Eraser { radius: r } => (KIND_ERASER, radius(r), [0.0; 4]),
      Tip::Lasso => {
        // whole pixels, or its thin lines blur
        let half = line / 2.0;
        at = at.map(|v| (v - half).round() + half);
        (KIND_CROSSHAIR, ARM * line + line / 2.0, [0.0; 4])
      }
    };
    Mark {
      at,
      radius,
      line,
      kind,
      color,
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use oxnote_core::Color;

  fn mark(tip: Tip, zoom: f32, display: f32) -> Mark {
    let mut view = View::new((400, 300), display);
    view.zoom = zoom;
    view.origin = Point::new(50.0, 700.0);
    let at = Point::new(12.0, 34.0);
    Preview { tip, at }.mark(&view)
  }

  #[test]
  fn the_tip_has_the_size_of_the_stroke_at_every_zoom_and_scale() {
    let pen = Tip::Ink {
      tool: InkTool::Pen,
      color: Color::BLACK,
      width: 6.0,
    };
    for (zoom, display, diameter) in [(1.0, 1.0, 8.0), (2.0, 1.0, 16.0), (1.0, 1.5, 12.0), (0.5, 2.0, 8.0)] {
      let m = mark(pen, zoom, display);
      assert!((m.radius * 2.0 - diameter).abs() < 1e-3, "{zoom} at {display}: {m:?}");
      assert_eq!((m.at, m.line), ([12.0, 34.0], if display > 1.0 { 2.0 } else { 1.0 }));
      let eraser = mark(Tip::Eraser { radius: 3.0 }, zoom, display);
      assert_eq!(eraser.radius, m.radius);
      assert_eq!(mark(Tip::Lasso, zoom, display).radius, 9.5 * m.line, "not zoomed");
    }
    // never too small to see
    assert_eq!(mark(pen, 0.1, 1.0).radius * 2.0, 2.0);
  }
}
