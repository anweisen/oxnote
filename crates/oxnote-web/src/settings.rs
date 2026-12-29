//! The settings every tab of this browser shares: each stores only what was changed in it, so that tabs do not undo
//! each other's choices.

use oxnote_editor::{Settings, settings::SettingsChanges};
use serde_json::Value;

fn value(settings: &Settings) -> Value {
  serde_json::to_value(settings).expect("plain settings")
}

/// `stored`: what is in the browser's storage now, `None` if it has no document. `base`: what this tab last saw there,
/// `current`: what it has now. Returns the document to store, `stored` with this tab's changes, and the settings as they
/// are in storage until that is done.
pub fn merge(base: &Settings, current: &Settings, stored: Option<Value>) -> (Value, Settings) {
  let Some(mut document) = stored else {
    return (value(current), *base);
  };
  let theirs = Settings::from_value(&document);
  let mut changes = SettingsChanges::default();
  changes.record(&value(base), &value(current));
  changes.apply(&mut document);
  (document, theirs)
}

#[cfg(test)]
mod tests {
  use super::*;
  use oxnote_editor::route::TouchMode;

  #[test]
  fn two_tabs_keep_each_others_choices() {
    let base = Settings::default();
    let mut theirs = base;
    theirs.touch = TouchMode::Pan;
    let mut stored = value(&theirs);
    stored["another"] = 7.into();
    let mut mine = base;
    mine.pen_seen = true;
    let (document, seen) = merge(&base, &mine, Some(stored));
    let merged = Settings::from_value(&document);
    assert!(merged.pen_seen);
    assert_eq!(merged.touch, TouchMode::Pan);
    assert_eq!(document["another"], 7, "a field this version does not know stays");
    assert_eq!(seen, theirs);
    // what could not be written is still this tab's own change
    let (again, _) = merge(&seen, &merged, Some(value(&theirs)));
    assert!(Settings::from_value(&again).pen_seen);
  }

  #[test]
  fn without_a_document_all_is_stored() {
    let mine = Settings {
      pen_seen: true,
      ..Settings::default()
    };
    let (document, seen) = merge(&Settings::default(), &mine, None);
    assert_eq!(Settings::from_value(&document), mine);
    assert_eq!(seen, Settings::default());
  }
}
