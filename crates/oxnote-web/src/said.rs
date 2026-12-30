//! What the viewer says to the user. It crosses to the page in every language at once, as one JSON object by tag, so
//! that what is on screen changes with the language without asking again. Libraries' own words stay as they are.

use oxnote_editor::menus::{SyncMenuCaps, TouchMenuEntry, sync_menu_actions, touch_menu_entries};
use oxnote_editor::{EditorError, TouchMode};
use oxnote_i18n::{LANGUAGES, Lang, format, msg};
use oxnote_import_one::ImportError;
use oxnote_store::{AssetProblem, SeenConflicts, StoreError, SyncHost, SyncState, SyncStatus, Unreadable};
use std::collections::BTreeMap;

/// Why something was not done.
#[derive(Debug)]
pub enum Why {
  Store(StoreError),
  Editor(EditorError),
  Import(ImportError),
  NotImage(String),
  TooLarge {
    name: String,
    width: u32,
    height: u32,
  },
  /// A diagnostic of a library or of a call the page should not have made.
  Other(String),
}

impl Why {
  pub fn text(&self, lang: Lang) -> String {
    match self {
      Self::Store(e) => format::store_error(lang, e),
      Self::Editor(e) => format::editor_error(lang, e),
      Self::Import(e) => format::import_error(lang, e),
      Self::NotImage(name) => msg::not_image_pdf(lang, name),
      Self::TooLarge { name, width, height } => msg::image_too_large(
        lang,
        msg::ImageTooLarge {
          name,
          width: (*width).into(),
          height: (*height).into(),
          max: oxnote_canvas::MAX_IMAGE_PIXELS >> 20,
        },
      ),
      Self::Other(detail) => detail.clone(),
    }
  }

  /// [`Why::text`] for the page, in every language.
  pub fn said(&self) -> String {
    said(|lang| self.text(lang))
  }
}

/// The English text, for logs and tests.
impl std::fmt::Display for Why {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(&self.text(Lang::En))
  }
}

impl From<StoreError> for Why {
  fn from(e: StoreError) -> Self {
    Self::Store(e)
  }
}

impl From<EditorError> for Why {
  fn from(e: EditorError) -> Self {
    Self::Editor(e)
  }
}

/// `{"en": text, "de": text, ...}`.
pub fn said(text: impl Fn(Lang) -> String) -> String {
  let mut all: serde_json::Map<String, serde_json::Value> = LANGUAGES
    .iter()
    .map(|&(lang, tag, _)| (tag.to_string(), text(lang).into()))
    .collect();
  #[cfg(feature = "pseudo")]
  all.insert("pseudo".to_string(), text(Lang::Pseudo).into());
  serde_json::Value::Object(std::mem::take(&mut all)).to_string()
}

/// The language of the page: its tag as the page resolved it.
pub fn language(tag: &str) -> Lang {
  #[cfg(feature = "pseudo")]
  if tag == "pseudo" {
    return Lang::Pseudo;
  }
  Lang::from_tag(tag).unwrap_or(Lang::En)
}

/// Why a file of the folder cannot be read. The store knows it as its English text; the sync status is said from
/// this.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reason {
  /// The page was not given it.
  NotInFolder,
  /// A cloud file that is only a placeholder.
  NotDownloaded,
  /// Our own words in every language, as [`said`] gives them.
  Said(String),
  /// The browser's or a library's own words.
  Other(String),
}

impl Reason {
  pub fn text(&self, lang: Lang) -> String {
    match self {
      Self::NotInFolder => msg::not_in_folder(lang).into(),
      Self::NotDownloaded => msg::not_downloaded_cloud(lang).into(),
      Self::Said(all) => {
        let tag = tag(lang);
        let all: serde_json::Value = serde_json::from_str(all).unwrap_or_default();
        all[tag].as_str().or(all["en"].as_str()).unwrap_or_default().into()
      }
      Self::Other(words) => words.clone(),
    }
  }
}

/// The English text, which the store keeps.
impl std::fmt::Display for Reason {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(&self.text(Lang::En))
  }
}

impl From<&str> for Reason {
  fn from(words: &str) -> Self {
    Self::Other(words.into())
  }
}

impl From<String> for Reason {
  fn from(words: String) -> Self {
    Self::Other(words)
  }
}

fn tag(lang: Lang) -> &'static str {
  LANGUAGES
    .iter()
    .find(|(l, ..)| *l == lang)
    .map_or("pseudo", |(_, tag, _)| tag)
}

#[derive(Default)]
pub struct Access<'a> {
  pub host: SyncHost,
  pub compact: bool,
  pub failure: Option<&'a str>,
  pub mac: bool,
}

/// The sync status as the page shows it: resolved state, shared copy, actions and detail lines. `reasons`: why the
/// page's files cannot be read, by path.
pub fn sync_json(
  lang: Lang,
  mut status: SyncStatus,
  header_error: Option<&StoreError>,
  reasons: &BTreeMap<String, Reason>,
  seen: &SeenConflicts,
  access: Access<'_>,
) -> String {
  let has_unseen_lost = status.has_unseen_lost(seen);
  let host = SyncHost {
    lost_seen: !has_unseen_lost,
    ..access.host
  };
  let state = status.state(host);
  let copy = format::sync_copy(lang, state, host.write, access.failure, Some(access.mac));
  if access.compact {
    return serde_json::json!({
      "state": state.as_str(),
      "tooltip": copy.tooltip,
      "warns": !matches!(state, SyncState::InSync | SyncState::ReadOnly),
      "allow_confirm": state.allows_save_confirm() && host.write == oxnote_store::WriteState::Saved,
    })
    .to_string();
  }
  let said = |path: &str, error: &mut String| {
    if let Some(reason) = reasons.get(path) {
      *error = reason.text(lang);
    }
  };
  for Unreadable { path, error } in &mut status.unreadable {
    said(path, error);
  }
  for asset in &mut status.missing_assets {
    if let AssetProblem::Unreadable(error) = &mut asset.problem {
      said(&asset.path, error);
    }
  }
  let caps = SyncMenuCaps {
    can_mark_seen: has_unseen_lost,
    can_retry: !host.no_destination && (state != SyncState::Waiting || access.failure.is_some()),
    can_folder: false,
    can_export: false,
  };
  let actions: Vec<_> = sync_menu_actions(state, caps)
    .into_iter()
    .map(|action| {
      serde_json::json!({
        "id": action,
        "icon": action.icon_name(),
        "label": format::sync_action(lang, action),
      })
    })
    .collect();
  let json = serde_json::json!({
    "state": state.as_str(),
    "name": copy.name,
    "tooltip": copy.tooltip,
    "means": copy.means,
    "todo": copy.todo,
    "summary": if host.write.explains(state) || host.no_destination { copy.name.to_owned() } else { format::sync_summary(lang, &status) },
    "problems": status.problems(),
    "warns": !matches!(state, SyncState::InSync | SyncState::ReadOnly),
    "can_mark_seen": has_unseen_lost,
    "allow_confirm": state.allows_save_confirm() && host.write == oxnote_store::WriteState::Saved,
    "actions": actions,
    "lines": format::sync_detail_lines(lang, &status, header_error, host.write, access.failure),
  });
  json.to_string()
}

/// Sync status JSON for an explicit OneNote read-only import (no editable store).
pub fn read_only_sync_json(lang: Lang) -> String {
  let state = SyncState::ReadOnly;
  let actions: Vec<_> = sync_menu_actions(state, SyncMenuCaps::default())
    .into_iter()
    .map(|action| {
      serde_json::json!({
        "id": action,
        "icon": action.icon_name(),
        "label": format::sync_action(lang, action),
      })
    })
    .collect();
  serde_json::json!({
    "state": state.as_str(),
    "name": format::sync_state_name(lang, state),
    "tooltip": format::sync_tooltip(lang, state),
    "means": format::sync_state_means(lang, state),
    "todo": format::sync_state_todo(lang, state),
    "summary": msg::sync_import(lang),
    "problems": 0,
    "warns": false,
    "can_mark_seen": false,
    "allow_confirm": state.allows_save_confirm(),
    "actions": actions,
    "lines": [],
  })
  .to_string()
}

/// Shared touch switch state and right-click / long-press menu entries in `lang`.
pub fn touch_menu_json(lang: Lang, mode: TouchMode, draws: bool) -> String {
  let auto = matches!(mode, TouchMode::Auto);
  let entries: Vec<_> = touch_menu_entries(mode)
    .into_iter()
    .map(|entry| match entry {
      TouchMenuEntry::Mode {
        mode,
        selected,
        has_description,
      } => serde_json::json!({
        "kind": "mode",
        "mode": match mode {
          TouchMode::Auto => "auto",
          TouchMode::Draw => "draw",
          TouchMode::Pan => "pan",
        },
        "label": format::touch_mode_label(lang, mode),
        "why": has_description.then(|| format::touch_mode_why(lang, mode)).flatten(),
        "selected": selected,
      }),
      TouchMenuEntry::OpenSettings => serde_json::json!({
        "kind": "settings",
        "label": format::open_in_settings(lang),
      }),
    })
    .collect();
  serde_json::json!({
    "say": format::touch_menu_say(lang),
    "tooltip": format::touch_tooltip(lang, draws, auto),
    "draws": draws,
    "mode": match mode {
      TouchMode::Auto => "auto",
      TouchMode::Draw => "draw",
      TouchMode::Pan => "pan",
    },
    "entries": entries,
  })
  .to_string()
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn every_language_is_said() {
    let why = Why::from(EditorError::NoPage).said();
    let all: serde_json::Value = serde_json::from_str(&why).unwrap();
    assert_eq!(all["en"], "no page is open");
    assert_eq!(all["de"], "Keine Seite geöffnet");
    assert_eq!(language("de"), Lang::De);
    assert_eq!(language("xx"), Lang::En);
  }

  #[test]
  fn our_own_file_reasons_are_said_in_the_language() {
    let status = SyncStatus {
      unreadable: vec![
        Unreadable {
          path: "a".into(),
          error: Reason::NotDownloaded.to_string(),
        },
        Unreadable {
          path: "b".into(),
          error: "locked".into(),
        },
      ],
      devices: Vec::new(),
      missing_assets: Vec::new(),
      conflicts: Vec::new(),
      conflict_count: 0,
      merged_count: 0,
      lost_ids: Default::default(),
      warnings: Vec::new(),
      writable: true,
    };
    let reasons = BTreeMap::from([
      ("a".into(), Reason::NotDownloaded),
      (
        "b".into(),
        Reason::Said(said(|lang| format::store_error(lang, &StoreError::OwnLogUnreadable))),
      ),
    ]);
    let seen = SeenConflicts::default();
    let json = sync_json(Lang::De, status.clone(), None, &reasons, &seen, Access::default());
    let store = format::store_error(Lang::De, &StoreError::OwnLogUnreadable);
    assert!(json.contains("Cloud-Platzhalter") && json.contains(&store), "{json}");
    assert!(!json.contains("cannot be read right now"), "{json}");

    let mut status = SyncStatus {
      unreadable: Vec::new(),
      ..status
    };
    for (conflicts, merged, state, warns) in [
      (0, 0, "in_sync", false),
      (2, 2, "in_sync", false),
      (3, 2, "lost_edits", true),
    ] {
      (status.conflict_count, status.merged_count) = (conflicts, merged);
      let json: serde_json::Value = serde_json::from_str(&sync_json(
        Lang::De,
        status.clone(),
        None,
        &reasons,
        &seen,
        Access::default(),
      ))
      .unwrap();
      assert_eq!(json["state"], state);
      assert_eq!(json["warns"], warns, "{conflicts} conflicts, {merged} merged");
    }

    // When lost_edits wins over a failed write, details still name the failed write.
    status.conflict_count = 1;
    status.merged_count = 0;
    let access = Access {
      host: SyncHost {
        write: oxnote_store::WriteState::Failed,
        ..Default::default()
      },
      failure: Some("disk full"),
      ..Default::default()
    };
    let json: serde_json::Value =
      serde_json::from_str(&sync_json(Lang::En, status, None, &reasons, &seen, access)).unwrap();
    assert_eq!(json["state"], "lost_edits");
    assert!(
      json["lines"]
        .as_array()
        .unwrap()
        .iter()
        .any(|l| l["text"].as_str().unwrap_or_default().contains("disk full")),
      "{json}"
    );

    let ro: serde_json::Value = serde_json::from_str(&read_only_sync_json(Lang::En)).unwrap();
    assert_eq!(ro["state"], "read_only");
    assert_eq!(ro["allow_confirm"], false);
    assert_eq!(ro["actions"].as_array().unwrap().len(), 1);

    let touch: serde_json::Value = serde_json::from_str(&touch_menu_json(Lang::De, TouchMode::Auto, true)).unwrap();
    assert_eq!(touch["tooltip"], "Finger zeichnet (Auto)");
    assert_eq!(touch["entries"][0]["label"], "Auto");
    assert_eq!(touch["entries"][0]["selected"], true);
    assert!(touch["entries"][0]["why"].as_str().unwrap().contains("Stift"));
    assert!(touch["entries"][1]["why"].is_null());
  }
}
