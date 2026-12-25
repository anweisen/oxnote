//! The tip of a hovering pointer as a picture, for hosts that hand it to the system as the cursor.

use oxnote_ink::Tip;

use crate::preview::{KIND_CROSSHAIR, KIND_ERASER, Mark};
use crate::view::View;

/// Largest side in pixels: the largest cursor Windows documents. How much a display draws without composing the screen
/// depends on its driver, and beyond that a cursor lags like a drawn tip.
const MAX_SIDE: u32 = 128;
const LIGHT: [f32; 3] = [1.0; 3];
const DARK: [f32; 3] = [0.2; 3];

/// What a tip looks like at a zoom, wherever it is: equal looks have equal pictures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TipLook {
  kind: u32,
  /// In quarters of a pixel, so that a pinch does not make a new picture with every step.
  radius: u32,
  line: u32,
  color: [u8; 4],
}

impl TipLook {
  /// `None` for a tip that is too large.
  pub fn new(tip: Tip, view: &View) -> Option<Self> {
    let mark = Mark::new(tip, view);
    let look = Self {
      kind: mark.kind,
      radius: (mark.radius * 4.0).round() as u32,
      line: mark.line as u32,
      color: mark.color.map(|c| (c * 255.0).round() as u8),
    };
    (look.side() <= MAX_SIDE).then_some(look)
  }

  /// Pixels from the pointer's place to each edge.
  pub fn hotspot(&self) -> u32 {
    self.radius.div_ceil(4) + 2 * self.line + 1
  }

  pub fn side(&self) -> u32 {
    2 * self.hotspot()
  }

  /// Rows from the top, straight (unpremultiplied) BGRA, as Windows `CreateIconIndirect` expects.
  pub fn bgra(&self) -> Vec<u8> {
    let (side, hot) = (self.side() as usize, self.hotspot() as usize);
    let mut out = vec![0; side * side * 4];
    if self.kind == KIND_CROSSHAIR {
      let line = self.line as f32;
      // it lies on whole pixels
      let at = Mark::crosshair_at(hot as f32, line);
      for (i, px) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        *px = self.pixel((i % side) as f32 + 0.5 - at, (i / side) as f32 + 0.5 - at);
      }
      return out;
    }
    // round: one quarter is all of it
    for y in 0..hot {
      for x in 0..hot {
        let px = self.pixel(x as f32 + 0.5 - hot as f32, y as f32 + 0.5 - hot as f32);
        for (x, y) in [
          (x, y),
          (side - 1 - x, y),
          (x, side - 1 - y),
          (side - 1 - x, side - 1 - y),
        ] {
          out[(y * side + x) * 4..][..4].copy_from_slice(&px);
        }
      }
    }
    out
  }

  /// The pixel this far from the pointer's place.
  fn pixel(&self, x: f32, y: f32) -> [u8; 4] {
    let (line, radius) = (self.line as f32, self.radius as f32 / 4.0);
    let clear = ([0.0; 3], 0.0);
    let (d, bands) = match self.kind {
      KIND_ERASER => (x.hypot(y) - radius + line * 0.5, [clear, (DARK, 1.0), (LIGHT, 1.0)]),
      KIND_CROSSHAIR => {
        let arm = |a: f32, b: f32| {
          let q = [a.abs() - radius, b.abs() - line * 0.5];
          q[0].max(0.0).hypot(q[1].max(0.0)) + q[0].max(q[1]).min(0.0)
        };
        (arm(x, y).min(arm(y, x)), [(DARK, 1.0), (LIGHT, 1.0), clear])
      }
      _ => {
        let [r, g, b, a] = self.color.map(|c| f32::from(c) / 255.0);
        (x.hypot(y) - radius, [([r, g, b], a), (LIGHT, 1.0), (DARK, 1.0)])
      }
    };
    let cover = [0.0, 1.0, 2.0].map(|n| (0.5 - d + n * line).clamp(0.0, 1.0));
    let shares = [cover[0], cover[1] - cover[0], cover[2] - cover[1]];
    let mut px = [0.0f32; 4];
    for ((rgb, a), share) in bands.into_iter().zip(shares) {
      for (to, c) in px.iter_mut().zip([rgb[2], rgb[1], rgb[0], 1.0]) {
        *to += c * a * share;
      }
    }
    let a = (px[3] * 255.0).round() as u8;
    if a == 0 {
      return [0; 4];
    }
    let straight = |c: f32| ((c / px[3]).clamp(0.0, 1.0) * 255.0).round() as u8;
    [straight(px[0]), straight(px[1]), straight(px[2]), a]
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use oxnote_core::{Color, InkTool};

  fn pen(width: f32) -> Tip {
    Tip::Ink {
      tool: InkTool::Pen,
      color: Color::BLACK,
      width,
    }
  }

  fn view(zoom: f32, display: f32) -> View {
    let mut view = View::new((800, 600), display);
    view.zoom = zoom;
    view
  }

  #[test]
  fn a_look_changes_with_tool_colour_width_and_zoom_only() {
    let look = |tip, v: &View| TipLook::new(tip, v).unwrap();
    let base = look(pen(3.0), &view(1.0, 1.0));
    let mut moved = view(1.0, 1.0);
    moved.origin = oxnote_core::Point::new(300.0, 900.0);
    assert_eq!(look(pen(3.0), &moved), base);
    assert_eq!(look(pen(3.0), &view(1.01, 1.0)), base, "not for a step of a pinch");
    let red = Tip::Ink {
      tool: InkTool::Pen,
      color: Color::rgb(255, 0, 0),
      width: 3.0,
    };
    for other in [
      look(red, &view(1.0, 1.0)),
      look(pen(4.0), &view(1.0, 1.0)),
      look(pen(3.0), &view(2.0, 1.0)),
      look(pen(3.0), &view(1.0, 1.5)),
      look(Tip::Eraser { radius: 1.5 }, &view(1.0, 1.0)),
    ] {
      assert_ne!(other, base);
    }
  }

  #[test]
  fn a_large_tip_has_no_picture() {
    let side = |zoom, display| TipLook::new(Tip::Eraser { radius: 9.0 }, &view(zoom, display)).map(|l| l.side());
    assert_eq!(side(1.0, 1.0), Some(30));
    assert!(side(4.0, 1.0).is_some_and(|s| s <= MAX_SIDE));
    assert_eq!((side(6.0, 1.0), side(3.0, 2.0)), (None, None));
  }

  #[test]
  fn translucent_highlighter_uses_straight_alpha() {
    let tip = Tip::Ink {
      tool: InkTool::Highlighter,
      color: Color::rgb(255, 235, 0),
      width: 11.25,
    };
    let look = TipLook::new(tip, &view(1.0, 2.0)).unwrap();
    let (side, hot, picture) = (look.side() as usize, look.hotspot() as usize, look.bgra());
    let center = &picture[(hot * side + hot) * 4..][..4];
    // Windows CreateIconIndirect expects straight BGRA; premultiplied would darken (255, 235, 0) to ~(115, 106, 0)
    assert_eq!(&center[..3], &[0, 235, 255], "straight BGRA: {center:?}");
    assert!((100..=130).contains(&center[3]), "translucent alpha: {center:?}");
  }
}
