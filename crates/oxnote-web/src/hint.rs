//! The rules for tooltips (`oxnote_ui::hint`) for `web/hints.js`. The measures are in `web/pkg/values.css`.

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn glyph_manifest() -> String {
  use oxnote_editor::TouchMode;
  use oxnote_store::SyncState;
  use oxnote_ui::icons;
  let mut sync = serde_json::Map::new();
  for state in SyncState::ALL {
    let i = icons::sync_icon(state);
    sync.insert(
      state.as_str().into(),
      serde_json::json!([i.frame, i.sign, i.tone.as_str(), i.round_sign, i.frameless]),
    );
  }
  let mut touch = serde_json::Map::new();
  for mode in [TouchMode::Auto, TouchMode::Draw, TouchMode::Pan] {
    touch.insert(
      mode.name().into(),
      serde_json::json!([icons::FINGER, icons::touch_mode_sign(mode), "", false, false]),
    );
  }
  serde_json::json!({"sync":sync,"touch":touch}).to_string()
}

#[cfg(target_arch = "wasm32")]
mod page {
  use oxnote_ui::hint::{By, Hints, Side, place};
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
