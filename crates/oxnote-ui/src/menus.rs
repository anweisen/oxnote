//! Shared menu entries for controls that open a card or menu (sync icon, touch switch). Which entries exist is
//! decided once here, not per platform.

use oxnote_editor::TouchMode;
use oxnote_i18n::{Lang, msg};
use oxnote_store::SyncState;
use serde::{Deserialize, Serialize};

use crate::icons::Icon;

/// Which host actions are available for the open notebook's sync menu.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SyncMenuCaps {
  /// Active lost conflicts exist that can be marked as seen.
  pub can_mark_seen: bool,
  /// Host can retry refreshing or writing the folder now.
  pub can_retry: bool,
  /// Host can move a browser-only notebook into a folder (M24).
  pub can_folder: bool,
  /// Host can export a copy of a browser-only notebook (M24).
  pub can_export: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncAction {
  MarkSeen,
  Retry,
  KeepInFolder,
  ExportCopy,
  ShowDetails,
}

impl SyncAction {
  pub const fn icon(self) -> Icon {
    match self {
      Self::MarkSeen => Icon::Tick,
      Self::Retry => Icon::Sync,
      Self::KeepInFolder => Icon::Folder,
      Self::ExportCopy => Icon::Copy,
      Self::ShowDetails => Icon::Info,
    }
  }
}

pub fn sync_action(lang: Lang, action: SyncAction) -> &'static str {
  match action {
    SyncAction::MarkSeen => msg::sync_mark_seen(lang),
    SyncAction::Retry => msg::sync_retry_now(lang),
    SyncAction::KeepInFolder => msg::sync_keep_in_folder(lang),
    SyncAction::ExportCopy => msg::sync_export_copy(lang),
    SyncAction::ShowDetails => msg::sync_show_details(lang),
  }
}

/// Ordered action entries for the sync card / right-click menu.
pub fn sync_menu_actions(state: SyncState, caps: SyncMenuCaps) -> Vec<SyncAction> {
  let mut out = Vec::with_capacity(4);
  if state == SyncState::LostEdits && caps.can_mark_seen {
    out.push(SyncAction::MarkSeen);
  }
  if matches!(state, SyncState::OnDevice | SyncState::Paused | SyncState::Waiting) && caps.can_retry {
    out.push(SyncAction::Retry);
  }
  if state == SyncState::BrowserOnly {
    if caps.can_folder {
      out.push(SyncAction::KeepInFolder);
    }
    if caps.can_export {
      out.push(SyncAction::ExportCopy);
    }
  }
  out.push(SyncAction::ShowDetails);
  out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TouchMenuEntry {
  Mode {
    mode: TouchMode,
    selected: bool,
    has_description: bool,
  },
  OpenSettings,
}

/// Ordered entries for the touch switch right-click / long-press menu.
pub const fn touch_menu_entries(current: TouchMode) -> [TouchMenuEntry; 4] {
  [
    TouchMenuEntry::Mode {
      mode: TouchMode::Auto,
      selected: matches!(current, TouchMode::Auto),
      has_description: true,
    },
    TouchMenuEntry::Mode {
      mode: TouchMode::Draw,
      selected: matches!(current, TouchMode::Draw),
      has_description: false,
    },
    TouchMenuEntry::Mode {
      mode: TouchMode::Pan,
      selected: matches!(current, TouchMode::Pan),
      has_description: false,
    },
    TouchMenuEntry::OpenSettings,
  ]
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn sync_menu_actions_match_each_state() {
    let all = SyncMenuCaps {
      can_mark_seen: true,
      can_retry: true,
      can_folder: true,
      can_export: true,
    };
    assert_eq!(sync_menu_actions(SyncState::InSync, all), [SyncAction::ShowDetails]);
    assert_eq!(
      sync_menu_actions(SyncState::Waiting, all),
      [SyncAction::Retry, SyncAction::ShowDetails]
    );
    assert_eq!(sync_menu_actions(SyncState::ReadError, all), [SyncAction::ShowDetails]);
    assert_eq!(sync_menu_actions(SyncState::ReadOnly, all), [SyncAction::ShowDetails]);
    assert_eq!(
      sync_menu_actions(SyncState::LostEdits, all),
      [SyncAction::MarkSeen, SyncAction::ShowDetails]
    );
    assert_eq!(
      sync_menu_actions(SyncState::Paused, all),
      [SyncAction::Retry, SyncAction::ShowDetails]
    );
    assert_eq!(
      sync_menu_actions(SyncState::OnDevice, all),
      [SyncAction::Retry, SyncAction::ShowDetails]
    );
    assert_eq!(
      sync_menu_actions(SyncState::BrowserOnly, all),
      [
        SyncAction::KeepInFolder,
        SyncAction::ExportCopy,
        SyncAction::ShowDetails,
      ]
    );
    assert_eq!(
      sync_menu_actions(SyncState::LostEdits, SyncMenuCaps::default()),
      [SyncAction::ShowDetails]
    );
  }

  #[test]
  fn touch_menu_ticks_only_current_and_explains_only_auto() {
    for current in [TouchMode::Auto, TouchMode::Draw, TouchMode::Pan] {
      let entries = touch_menu_entries(current);
      let mut selected_count = 0;
      for entry in entries {
        if let TouchMenuEntry::Mode {
          mode,
          selected,
          has_description,
        } = entry
        {
          assert_eq!(selected, mode == current);
          assert_eq!(has_description, mode == TouchMode::Auto);
          if selected {
            selected_count += 1;
          }
        }
      }
      assert_eq!(selected_count, 1);
      assert_eq!(entries[3], TouchMenuEntry::OpenSettings);
    }
  }
}
