//! Shared 24-unit icon path manifest for the sync states and touch switch, from
//! `docs/superpowers/specs/2026-12-30-m20-motion-and-hints-design.md`.

use oxnote_editor::TouchMode;
use oxnote_store::SyncState;

use crate::menus::SyncAction;

pub const VIEWBOX: f32 = 24.0;
pub const DISPLAY_PX: f32 = 18.0;
pub const STROKE_WIDTH: f32 = 1.7;

/// Colour role of a sync state icon, mapped to the host palette.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
  Muted,
  Warn,
  Bad,
  Accent,
}

impl Tone {
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Muted => "dim",
      Self::Warn => "warn",
      Self::Bad => "bad",
      Self::Accent => "accent",
    }
  }
}

/// One sync state icon split into its frame (shared when identical) and inner sign.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SyncIcon {
  pub frame: &'static str,
  pub sign: &'static str,
  pub tone: Tone,
  /// Round signs (clock hands, arrow in a circle) turn 270 degrees instead of 90.
  pub round_sign: bool,
  /// No enclosing frame: turns away as a whole and draws in ordered steps (LostEdits).
  pub frameless: bool,
}

pub const CIRCLE_FRAME: &str = "M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0";
pub const FOLDER_FRAME: &str = "M11 19H2V5h7l3 3h9v2";

pub const fn sync_icon(state: SyncState) -> SyncIcon {
  match state {
    SyncState::InSync => SyncIcon {
      frame: CIRCLE_FRAME,
      sign: "M7.5 12.5l3 3 6-6.5",
      tone: Tone::Muted,
      round_sign: false,
      frameless: false,
    },
    SyncState::Waiting => SyncIcon {
      frame: CIRCLE_FRAME,
      sign: "M12 7v5l3.5 2.5",
      tone: Tone::Warn,
      round_sign: true,
      frameless: false,
    },
    SyncState::OnDevice => SyncIcon {
      frame: FOLDER_FRAME,
      sign: "M15 20.3a4 4 0 1 0-.7-3.8M14 13v3.5h3.5",
      tone: Tone::Warn,
      round_sign: true,
      frameless: false,
    },
    SyncState::BrowserOnly => SyncIcon {
      frame: "M3 4h18v16H3z",
      sign: "M3 9h18M9 14.5h6",
      tone: Tone::Accent,
      round_sign: false,
      frameless: false,
    },
    SyncState::LostEdits => SyncIcon {
      frame: "M12 21v-7",
      sign: "M12 14L4 4.5M12 14l8-9.5M4 4.5V10M4 4.5h5.5M20 4.5V10M20 4.5h-5.5",
      tone: Tone::Bad,
      round_sign: false,
      frameless: true,
    },
    SyncState::ReadError => SyncIcon {
      frame: "M12 4L2.5 20h19z",
      sign: "M12 10v5M12 17.5v.1",
      tone: Tone::Bad,
      round_sign: false,
      frameless: false,
    },
    SyncState::Paused => SyncIcon {
      frame: "M8.5 3h7L21 8.5v7L15.5 21h-7L3 15.5v-7z",
      sign: "M10 9v6M14 9v6",
      tone: Tone::Bad,
      round_sign: false,
      frameless: false,
    },
    SyncState::ReadOnly => SyncIcon {
      frame: "M4 10.5h16V21H4z",
      sign: "M7.5 10.5V7.5a4.5 4.5 0 0 1 9 0v3M12 14.5v2.5",
      tone: Tone::Muted,
      round_sign: false,
      frameless: false,
    },
  }
}

/// Shared finger body of the touch switch; stays still while the sign above it blends.
pub const FINGER: &str = "M10 16v-6a2 2 0 0 1 4 0v4l4 1q2 .6 1.4 3l-1 4h-7l-4.5-6q0-2.5 2.6-1z";
pub const TOUCH_DRAW_SIGN: &str = "M2.5 7C4 1.5 6.5 1.5 7 4s2.5 3 4 0 4-2 4.5 0 2.5 2 5.5-1.5";
pub const TOUCH_PAN_SIGN: &str = "M3 5h18M6 2L3 5l3 3M18 2l3 3-3 3";
pub const TOUCH_AUTO_SIGN: &str = "M6.2 12a6.5 6.5 0 1 1 11.6 0";

/// Shared 24-unit menu action icon paths (used by desktop cards and verified against `web/icons.js`).
pub const TICK: &str = "M5 12l5 5L19 7";
pub const INFO: &str = "M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0M12 11v6M12 7.5v.1";
pub const RETRY: &str = "M21 5v6h-6M3 19v-6h6M4 8a9 9 0 0 1 17 3M3 13a9 9 0 0 0 17 3";
pub const FOLDER: &str = "M2 19V5h7l3 3h8v3M2 19l3-8h17l-3 8z";
pub const COPY: &str = "M9 9h12v12H9zM5 15H3V3h12v2";
pub const GEAR: &str = "M10 2h4l1 3 2 1 3-.5 2 3.5-2 2v2l2 2-2 3.5-3-.5-2 1-1 3h-4l-1-3-2-1-3 .5L2 15l2-2v-2L2 9l2-3.5L7 6l2-1zM15.5 12a3.5 3.5 0 1 1-7 0 3.5 3.5 0 1 1 7 0";

pub const fn sync_action_path(action: SyncAction) -> &'static str {
  match action {
    SyncAction::MarkSeen => TICK,
    SyncAction::Retry => RETRY,
    SyncAction::KeepInFolder => FOLDER,
    SyncAction::ExportCopy => COPY,
    SyncAction::ShowDetails => INFO,
  }
}

pub const fn touch_sign(draws: bool) -> &'static str {
  if draws { TOUCH_DRAW_SIGN } else { TOUCH_PAN_SIGN }
}

pub const fn touch_mode_sign(mode: TouchMode) -> &'static str {
  match mode {
    TouchMode::Auto => TOUCH_AUTO_SIGN,
    TouchMode::Draw => TOUCH_DRAW_SIGN,
    TouchMode::Pan => TOUCH_PAN_SIGN,
  }
}

/// Splits an SVG path data string into its `M...` subpaths (used for ordered drawing of `LostEdits`).
pub fn split_subpaths(d: &str) -> Vec<&str> {
  let mut starts: Vec<usize> = d.char_indices().filter_map(|(i, c)| (c == 'M').then_some(i)).collect();
  if starts.is_empty() {
    return Vec::new();
  }
  starts.push(d.len());
  starts.windows(2).map(|w| &d[w[0]..w[1]]).collect()
}

/// Wraps one or more SVG paths in a 24x24 document with the shared stroke settings.
pub fn svg_doc(paths: &[&str]) -> String {
  let mut out = format!(
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="black" stroke-width="{STROKE_WIDTH}" stroke-linecap="round" stroke-linejoin="round">"#,
  );
  for d in paths {
    out.push_str(r#"<path d=""#);
    out.push_str(d);
    out.push_str(r#""/>"#);
  }
  out.push_str("</svg>");
  out
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn every_sync_state_and_touch_mode_has_valid_paths() {
    assert_eq!(sync_icon(SyncState::InSync).frame, sync_icon(SyncState::Waiting).frame);
    for state in SyncState::ALL {
      let icon = sync_icon(state);
      assert!(icon.frame.starts_with('M'), "{state:?} frame");
      assert!(icon.sign.starts_with('M'), "{state:?} sign");
      let doc = svg_doc(&[icon.frame, icon.sign]);
      assert!(doc.contains("viewBox=\"0 0 24 24\"") && doc.contains("stroke-width=\"1.7\""));
    }
    assert!(sync_icon(SyncState::Waiting).round_sign);
    assert!(sync_icon(SyncState::OnDevice).round_sign);
    assert!(sync_icon(SyncState::LostEdits).frameless);
    assert_eq!(split_subpaths(sync_icon(SyncState::LostEdits).frame).len(), 1);
    assert_eq!(split_subpaths(sync_icon(SyncState::LostEdits).sign).len(), 6);
    for mode in [TouchMode::Auto, TouchMode::Draw, TouchMode::Pan] {
      assert!(touch_mode_sign(mode).starts_with('M'));
    }
    assert!(FINGER.starts_with('M'));
    assert_eq!(touch_sign(true), TOUCH_DRAW_SIGN);
    assert_eq!(touch_sign(false), TOUCH_PAN_SIGN);
  }
}
