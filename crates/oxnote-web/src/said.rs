//! What the viewer says to the user. It crosses to the page in every language at once, as one JSON object by tag, so
//! that what is on screen changes with the language without asking again. Libraries' own words stay as they are.

use oxnote_editor::EditorError;
use oxnote_i18n::{LANGUAGES, Lang, format, msg};
use oxnote_import_one::ImportError;
use oxnote_store::{AssetProblem, StoreError, SyncStatus, Unreadable};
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

/// The sync status as the page shows it: `{summary, problems, lines: [{level, text}]}`. `reasons`: why the page's
/// files cannot be read, by path.
pub fn sync_json(
  lang: Lang,
  mut status: SyncStatus,
  header_error: Option<&StoreError>,
  reasons: &BTreeMap<String, Reason>,
) -> String {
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
  let json = serde_json::json!({
    "summary": format::sync_summary(lang, &status),
    "problems": status.problems(),
    "warns": status.problems() > 0 || status.lost_edits() > 0,
    "lines": format::sync_lines(lang, &status, header_error),
  });
  json.to_string()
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
      lost_ids: Vec::new(),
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
    let json = sync_json(Lang::De, status.clone(), None, &reasons);
    let store = format::store_error(Lang::De, &StoreError::OwnLogUnreadable);
    assert!(json.contains("Cloud-Platzhalter") && json.contains(&store), "{json}");
    assert!(!json.contains("cannot be read right now"), "{json}");

    let mut status = SyncStatus {
      unreadable: Vec::new(),
      ..status
    };
    for (conflicts, merged, warns) in [(0, 0, false), (2, 2, false), (3, 2, true)] {
      (status.conflict_count, status.merged_count) = (conflicts, merged);
      let json: serde_json::Value = serde_json::from_str(&sync_json(Lang::De, status.clone(), None, &reasons)).unwrap();
      assert_eq!(json["warns"], warns, "{conflicts} conflicts, {merged} merged");
    }
  }
}
