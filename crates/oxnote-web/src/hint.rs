//! The rules for tooltips (`oxnote_editor::hint`) for `web/hints.js`. The measures are in `web/shell.css`.

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn glyph_manifest() -> String {
  use oxnote_editor::{icons, route::TouchMode};
  use oxnote_store::SyncState;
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
  use oxnote_editor::icons::{self, sync_icon};
  use oxnote_editor::motion;
  use oxnote_store::SyncState;

  /// The page draws tooltips, key caps and motion with the measures of the desktop.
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
    for (name, ms) in [
      ("press", motion::PRESS_MS),
      ("click", motion::CLICK_MS),
      ("menu-open", motion::MENU_OPEN_MS),
      ("hint-show", motion::TOOLTIP_SHOW_MS),
    ] {
      assert!(css.contains(&format!("--{name}: {ms}ms;")), "{name}: {ms}ms");
    }
    assert!(css.contains(&format!("--press-scale: {};", motion::PRESS_SCALE)));
    assert!(css.contains(&format!("--menu-scale: {};", motion::MENU_START_SCALE)));
    assert!(css.contains(&format!("--ease-out: {};", motion::EASE_OUT_CSS)));
  }

  /// Web icon paths and motion timings match the shared Rust manifest verbatim.
  #[test]
  fn web_icons_and_motion_match_shared_rust() {
    let js = include_str!("../../../web/icons.js");
    let menu_js = include_str!("../../../web/menu.js");
    assert!(menu_js.contains(&format!("const LONG_PRESS_MS = {};", motion::LONG_PRESS_MS)));
    let manifest: serde_json::Value = serde_json::from_str(&super::glyph_manifest()).unwrap();
    assert_eq!(manifest["sync"].as_object().unwrap().len(), SyncState::ALL.len());
    for state in SyncState::ALL {
      let i = sync_icon(state);
      assert_eq!(
        manifest["sync"][state.as_str()],
        serde_json::json!([i.frame, i.sign, i.tone.as_str(), i.round_sign, i.frameless])
      );
    }
    assert_eq!(
      manifest["touch"],
      serde_json::json!({
        "auto":[icons::FINGER,icons::TOUCH_AUTO_SIGN,"",false,false],
        "draw":[icons::FINGER,icons::TOUCH_DRAW_SIGN,"",false,false],
        "pan":[icons::FINGER,icons::TOUCH_PAN_SIGN,"",false,false],
      })
    );
    for (name, path) in [
      ("tick", icons::TICK),
      ("info", icons::INFO),
      ("sync", icons::RETRY),
      ("folder", icons::FOLDER),
      ("copy", icons::COPY),
    ] {
      assert!(
        js.contains(&format!("{name}: \"{path}\",")),
        "action icon mismatch in web/icons.js: {name}"
      );
    }
    let gear_joined = js.replace("\" +\n    \"", "");
    assert!(
      gear_joined.contains(&format!("gear: \"{}\",", icons::GEAR)),
      "gear icon mismatch in web/icons.js"
    );
    for line in [
      format!("pressMs: {},", motion::PRESS_MS),
      format!("pressScale: {},", motion::PRESS_SCALE),
      format!("clickMs: {},", motion::CLICK_MS),
      format!("menuOpenMs: {},", motion::MENU_OPEN_MS),
      format!("menuStartScale: {},", motion::MENU_START_SCALE),
      format!("tooltipShowMs: {},", motion::TOOLTIP_SHOW_MS),
      format!("confirmMs: {},", motion::CONFIRM_MS),
      format!("confirmScale: {},", motion::CONFIRM_SCALE),
      format!("stateChangeMs: {},", motion::STATE_CHANGE_MS),
      format!("easeOut: \"{}\",", motion::EASE_OUT_CSS),
      format!("stepCurve: \"{}\",", motion::STEP_CURVE_CSS),
      format!("goneScale: {},", motion::morph::GONE_SCALE),
      format!("goneBlurPx: {},", motion::morph::GONE_BLUR_PX),
      format!("turnEndMs: {},", motion::morph::TURN_END_MS),
      format!("turnScale: {},", motion::morph::TURN_SCALE),
      format!("turnBlurPx: {},", motion::morph::TURN_BLUR_PX),
      format!("turnDeg: {},", motion::morph::TURN_DEG),
      format!("turnRoundDeg: {},", motion::morph::TURN_ROUND_DEG),
      format!("frameOutFrac: {},", motion::morph::FRAME_OUT_FRAC),
      format!("frameInDelayFrac: {},", motion::morph::FRAME_IN_DELAY_FRAC),
      format!("markBlendDelayFrac: {},", motion::morph::MARK_BLEND_DELAY_FRAC),
      format!("signDrawStartMs: {},", motion::morph::SIGN_DRAW_START_MS),
      format!("signDrawDurationMs: {},", motion::morph::SIGN_DRAW_DURATION_MS),
      format!(
        "lostStem: [{}, {}],",
        motion::morph::LOST_STEM.0,
        motion::morph::LOST_STEM.1
      ),
      format!(
        "lostArms: [{}, {}],",
        motion::morph::LOST_ARMS.0,
        motion::morph::LOST_ARMS.1
      ),
      format!(
        "lostHeads: [{}, {}],",
        motion::morph::LOST_HEADS.0,
        motion::morph::LOST_HEADS.1
      ),
    ] {
      assert!(js.contains(&line), "motion mismatch in web/icons.js: {line}");
    }
  }
}
