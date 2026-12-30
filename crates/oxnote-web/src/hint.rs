//! The rules for tooltips (`oxnote_editor::hint`) for `web/hints.js`. The measures are in `web/shell.css`.

#[cfg(target_arch = "wasm32")]
mod page {
  use oxnote_editor::hint::{By, Hints, Side, place};
  use wasm_bindgen::prelude::*;

  /// Which tooltip shows: [`Hints`], with a number for each control. Times are those of the events.
  #[wasm_bindgen]
  #[derive(Default)]
  pub struct Tooltips(Hints<u32>);

  #[wasm_bindgen]
  impl Tooltips {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
      Self::default()
    }

    /// `by`: 0 mouse, 1 pen, 2 finger. How long until [`Tooltips::due`] is to be asked, 0: it shows now, -1: never.
    pub fn over(&mut self, control: u32, by: u8, busy: bool, moves: u32, t_ms: f64) -> i32 {
      let by = match by {
        1 => By::Pen,
        2 => By::Finger,
        _ => By::Mouse,
      };
      let wait = self.0.over(control, by, busy, moves, t_ms as u32);
      wait.map_or(-1, |ms| ms as i32)
    }

    pub fn left(&mut self, control: u32, t_ms: f64) -> bool {
      self.0.left(control, t_ms as u32)
    }

    pub fn due(&mut self, t_ms: f64) -> bool {
      self.0.due(t_ms as u32)
    }

    pub fn dismiss(&mut self, moves: u32) -> bool {
      self.0.dismiss(moves)
    }
  }

  /// Where a tooltip of `tw` by `th` goes for the control at `x`, `y`; `side`: 0 below, 1 above, 2 right, 3 left.
  #[wasm_bindgen]
  #[allow(clippy::too_many_arguments)]
  pub fn tooltip_place(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    tw: f32,
    th: f32,
    window_w: f32,
    window_h: f32,
    side: u8,
  ) -> Option<Vec<f32>> {
    let side = match side {
      1 => Side::Above,
      2 => Side::Right,
      3 => Side::Left,
      _ => Side::Below,
    };
    place([x, y, w, h], [tw, th], [window_w, window_h], side).map(Vec::from)
  }
}

#[cfg(test)]
mod tests {
  use oxnote_editor::hint::look::*;

  /// The page draws tooltips and key caps with the measures of the desktop.
  #[test]
  fn the_style_sheet_has_the_shared_measures() {
    let css = include_str!("../../../web/shell.css");
    for (name, px) in [
      ("hint-text", TEXT),
      ("hint-width", MAX_WIDTH),
      ("hint-margin", MARGIN),
      ("hint-pad-x", PAD_X),
      ("hint-pad-y", PAD_Y),
      ("hint-radius", RADIUS),
      ("hint-gap", NAME_GAP),
      ("cap-text", CAP_TEXT),
      ("cap-height", CAP_HEIGHT),
      ("cap-width", CAP_MIN_WIDTH),
      ("cap-pad", CAP_PAD_X),
      ("cap-radius", CAP_RADIUS),
      ("cap-gap", CAP_GAP),
    ] {
      assert!(css.contains(&format!("--{name}: {px}px;")), "{name}: {px}");
      assert!(css.contains(&format!("var(--{name})")), "{name} is not used");
    }
  }
}
