//! The paths of all icons, 24 units wide. Those of the sync states and the touch switch are in two parts, as they change
//! from one into the other: `docs/superpowers/specs/2026-12-30-m20-motion-and-hints-design.md`.

use oxnote_editor::TouchMode;
use oxnote_store::SyncState;

pub const VIEWBOX: f32 = 24.0;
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

/// Of the buttons that the app draws in its title bar; the third is [`Icon::Close`].
pub const WINDOW_MINIMIZE: &str = "M4 12h16";
pub const WINDOW_MAXIMIZE: &str = "M4 4h16v16H4z";

macro_rules! icons {
  ($($icon:ident $name:literal $path:literal;)+) => {
    /// The icons of controls and menus: one path each, drawn as a line.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    #[repr(usize)]
    pub enum Icon {
      $($icon),+
    }

    impl Icon {
      pub const ALL: &[Self] = &[$(Self::$icon),+];

      pub const fn name(self) -> &'static str {
        match self {
          $(Self::$icon => $name),+
        }
      }

      pub const fn path(self) -> &'static str {
        match self {
          $(Self::$icon => $path),+
        }
      }
    }
  };
}

icons! {
  Rail "rail" "M3 4h18v16H3zM9 4v16";
  Folder "folder" "M2 19V5h7l3 3h8v3M2 19l3-8h17l-3 8z";
  File "file" "M5 3h9l5 5v13H5zM14 3v6h5M9 13h6m-6 4h4";
  Insert "insert" "M11 4H3v16h18v-8M3 17l6-6 5 5 2-2 5 5M18 2v8m-4-4h8";
  Replace "replace" "M5 10V3h9l5 5v2M14 3v5h5M3 14h16l-3-3M21 19H5l3 3";
  Save "save" "M3 3h14l4 4v14H3zM8 3v6h8V3M7 21v-8h10v8";
  Undo "undo" "M9 5l-6 6 6 6M3 11h11q7 0 7 8";
  Redo "redo" "M15 5l6 6-6 6m6-6H10q-7 0-7 8";
  Fit "fit" "M3 4v16M21 4v16M6 12h12m-9-3-3 3 3 3m6-6 3 3-3 3";
  Sync "sync" "M21 5v6h-6M3 19v-6h6M4 8a9 9 0 0 1 17 3M3 13a9 9 0 0 0 17 3";
  Gear "gear" "M10 2h4l1 3 2 1 3-.5 2 3.5-2 2v2l2 2-2 3.5-3-.5-2 1-1 3h-4l-1-3-2-1-3 .5L2 15l2-2v-2L2 9l2-3.5L7 6l2-1zM15.5 12a3.5 3.5 0 1 1-7 0 3.5 3.5 0 1 1 7 0";
  Hand "hand" "M7 13V6a1.6 1.6 0 0 1 3.2 0v5-7a1.6 1.6 0 0 1 3.2 0v7-6a1.6 1.6 0 0 1 3.2 0v7-4a1.6 1.6 0 0 1 3.2 0v7a7 7 0 0 1-12 5l-5-7q-1-3 2-2z";
  Pen "pen" "M3 21l3-11 8-3 3-5 5 5-5 3-3 8zM3 21l7-7m0-1a1 1 0 1 0 2 0 1 1 0 1 0-2 0M14 7l3 3";
  Pencil "pencil" "M3 21l1-5L18 2l4 4L8 20zM4 16l4 4M15 5l4 4";
  Marker "marker" "M8 17l-2-2 1-4L16 2l6 6-9 9-4 1zM7 11l6 6M7 16l-4 4h5l2-2M3 22h15";
  Eraser "eraser" "M3 14L15 2l7 7-12 12H9zM8 9l7 7M9 21h12";
  Lasso "lasso" "M8 16C-3 13 3 3 12 3s15 12 0 14c-7 1-5-6-2-4s-1 9-6 8";
  Text "text" "M4 8V4h16v4M12 4v16m-4 0h8";
  Touch "touch" "M7 10a6 6 0 1 1 11-2M10 14V8a2 2 0 0 1 4 0v4l5 1q2 1 1 4l-2 5h-8l-5-7q0-3 3-1l2 2";
  Arrow "arrow" "M9 6l6 6-6 6";
  More "more" "M5.6 12a.6.6 0 1 1-1.2 0 .6.6 0 1 1 1.2 0M12.6 12a.6.6 0 1 1-1.2 0 .6.6 0 1 1 1.2 0M19.6 12a.6.6 0 1 1-1.2 0 .6.6 0 1 1 1.2 0";
  Close "close" "M5 5l14 14M19 5 5 19";
  Plus "plus" "M12 5v14M5 12h14";
  Subpage "subpage" "M5 4v11h9M18 9v12M12 15h12";
  Search "search" "M17 10.5a6.5 6.5 0 1 1-13 0 6.5 6.5 0 1 1 13 0M15.5 15.5L21 21";
  Rename "rename" "M4 20h16M5 16l1-4 9-9 3 3-9 9z";
  Indent "indent" "M4 5h16M11 12h9M4 19h16M4 9l3 3-3 3";
  Outdent "outdent" "M4 5h16M11 12h9M4 19h16M7 9l-3 3 3 3";
  Trash "trash" "M4 7h16M9 7V4h6v3M6 7l1 14h10l1-14M10 11v6M14 11v6";
  Book "book" "M5 19V5q0-2 2-2h12v18H7q-2 0-2-2t2-2h12";
  Group "group" "M2 19V5h7l3 3h10v11z";
  Section "section" "M4 3h11v2h5v7h-5v9H4z";
  Cut "cut" "M8 8l12 10M8 16L20 6M8.5 6.5a2.5 2.5 0 1 1-5 0 2.5 2.5 0 1 1 5 0M8.5 17.5a2.5 2.5 0 1 1-5 0 2.5 2.5 0 1 1 5 0";
  Copy "copy" "M9 9h12v12H9zM5 15H3V3h12v2";
  Paste "paste" "M9 5H5v16h14V5h-4M9 3h6v4H9z";
  All "all" "M4 4h4M4 4v4M20 4h-4M20 4v4M4 20h4M4 20v-4M20 20h-4M20 20v-4M9 9h6v6H9z";
  Tick "tick" "M5 12l5 5L19 7";
  Expand "expand" "M7 9l5 5 5-5M7 4l5 5 5-5M4 20h16";
  Collapse "collapse" "M7 14l5-5 5 5M7 19l5-5 5 5M4 4h16";
  Theme "theme" "M12 3a9 9 0 1 0 0 18zM12 3a9 9 0 0 1 0 18M12 8h6M12 12h8M12 16h6";
  Moon "moon" "M20 14A8.5 8.5 0 1 1 10 4a7 7 0 0 0 10 10z";
  Sun "sun" "M16 12a4 4 0 1 1-8 0 4 4 0 1 1 8 0M12 2v3M12 19v3M2 12h3M19 12h3M5 5l2 2M17 17l2 2M19 5l-2 2M7 17l-2 2";
  Keyboard "keyboard" "M2 6h20v12H2zM6 10h.1M10 10h.1M14 10h.1M18 10h.1M7 14h10";
  Info "info" "M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0M12 11v6M12 7.5v.1";
  Warning "warning" "M12 4L2.5 20h19zM12 10v5M12 17.5v.1";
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
  fn every_icon_has_a_name_and_a_path_of_its_own() {
    for (i, icon) in Icon::ALL.iter().enumerate() {
      assert!(icon.path().starts_with('M'), "{icon:?}");
      for other in &Icon::ALL[..i] {
        assert!(
          icon.name() != other.name() && icon.path() != other.path(),
          "{icon:?} and {other:?}"
        );
      }
    }
  }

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
