//! The table of shortcuts (`oxnote_editor::shortcuts`) for the page, which knows no key and no combination itself: what
//! a key does, and what menus, tooltips and the settings show.

use oxnote_editor::shortcuts::{Action, Combo, Key, Place, SHORTCUTS, Shortcut, find, mods};
use oxnote_i18n::{Lang, format};
use serde_json::{Value, json};

/// `web/keys.js` packs what is held with a key into one number: 1 Ctrl, 2 Cmd, 4 Alt, 8 Shift, 16 AltGraph.
pub fn held(bits: u8) -> u8 {
  let on = |bit: u8| bits & bit != 0;
  mods(on(1), on(2), on(4), on(8), on(16))
}

/// The action of a key at `place`: `page`, `panel` (sync panel or clicked page list), `text` (a text box), `list`
/// (the page list with keyboard focus), `notebook` (anywhere outside dialogs), `settings`, or anything else for what
/// works everywhere. `mods`: [`held`].
pub fn action(place: &str, key: &str, code: &str, mods: u8) -> Option<Action> {
  let place = match place {
    "notebook" => Place::Notebook,
    "page" => Place::Page,
    "panel" => Place::Panel,
    "text" => Place::TextBox,
    "list" => Place::PageList,
    "settings" => Place::Settings,
    _ => Place::Window,
  };
  find(place, mods, Key::pressed(key, code, mods)?, false)
}

/// The action with that name, as [`list`] and [`action`] name them.
pub fn named(name: &str) -> Option<Action> {
  let mut all = SHORTCUTS.iter().flat_map(|s| s.keys);
  all.find(|k| k.action.name() == name).map(|k| k.action)
}

/// What the page shows, as `{groups: [{name, rows: [{action, name, words, combos}]}], keys: {action: {caps, aria,
/// text}}}`: the rows of the settings with every combination of theirs as a list of key caps, and for each action the
/// one to show.
pub fn list(lang: Lang, mac: bool) -> Value {
  let caps = |c: Combo| c.caps().map(|cap| format::key(lang, mac, cap)).collect::<Vec<_>>();
  let here = || SHORTCUTS.iter().filter(|s| s.on_web());
  let row = |s: &Shortcut| {
    let action = s.action();
    json!({
      "action": action.name(),
      "name": format::shortcut(lang, action),
      "words": format::shortcut_words(lang, action),
      "combos": s.shown().map(caps).collect::<Vec<_>>(),
    })
  };
  let mut groups: Vec<(_, Vec<Value>)> = Vec::new();
  for s in here() {
    let Some(group) = s.group else { continue };
    match groups.iter_mut().find(|(g, _)| *g == group) {
      Some((_, rows)) => rows.push(row(s)),
      None => groups.push((group, vec![row(s)])),
    }
  }
  let groups = groups.into_iter();
  let keys = here().flat_map(|s| s.keys).filter(|k| k.shown).map(|k| k.action);
  let keys = keys.filter_map(|action| {
    let combo = action.combo()?;
    let shown = json!({"caps": caps(combo), "aria": combo.aria(mac), "text": format::keys(lang, mac, combo)});
    Some((action.name().to_owned(), shown))
  });
  json!({
    "groups": groups
      .map(|(g, rows)| json!({"name": format::shortcut_group(lang, g), "rows": rows}))
      .collect::<Vec<_>>(),
    "keys": keys.collect::<serde_json::Map<_, _>>(),
  })
}

#[cfg(test)]
mod tests {
  use super::*;
  use oxnote_editor::shortcuts::{ALT, CTRL, SHIFT, TYPES};

  #[test]
  fn a_key_does_what_the_table_says_for_the_web() {
    assert_eq!(action("page", "p", "KeyP", 0), Some(Action::Pen));
    assert_eq!(action("page", " ", "Space", 0), Some(Action::Hand));
    assert_eq!(action("text", "p", "KeyP", 0), None);
    assert_eq!(action("list", "F2", "F2", 0), Some(Action::RenameEntry));
    assert_eq!(action("settings", "/", "Slash", 0), Some(Action::SearchSettings));
    assert_eq!(
      action("notebook", "Dead", "KeyN", CTRL | ALT),
      Some(Action::NewPage),
      "Option on a Mac"
    );
    assert_eq!(action("settings", "n", "KeyN", CTRL | ALT), None);
    assert_eq!(action("panel", "z", "KeyZ", CTRL), Some(Action::Undo));
    assert_eq!(action("panel", "p", "KeyP", 0), Some(Action::Pen));
    assert_eq!(action("panel", "Delete", "Delete", 0), None);
    assert_eq!(action("list", "z", "KeyZ", CTRL), Some(Action::Undo));
    assert_eq!(action("page", "ł", "KeyL", CTRL | ALT | TYPES), None);
    // what a browser has them for, and what only the desktop does
    for key in ["l", "t", "o", "n", "w"] {
      assert_eq!(action("page", key, "", CTRL), None, "{key}");
    }
  }

  #[test]
  fn altgr_is_told_apart() {
    assert_eq!([held(1), held(2), held(5), held(8)], [CTRL, CTRL, CTRL | ALT, SHIFT]);
    assert_eq!(held(21), CTRL | ALT | TYPES);
    // Firefox calls Option that
    assert_eq!(held(22), CTRL | ALT);
  }

  #[test]
  fn the_list_has_what_the_web_can_do() {
    let list = list(Lang::En, false);
    let groups = list["groups"].as_array().unwrap();
    let names: Vec<_> = groups.iter().map(|g| g["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Tools", "General"]);
    let rows = |i: usize| groups[i]["rows"].as_array().unwrap();
    assert_eq!(rows(0).len(), 7);
    assert_eq!(rows(0)[6]["combos"], json!([["Space"]]));
    let bold = rows(1).iter().find(|r| r["action"] == "Bold").unwrap();
    assert_eq!(bold["combos"], json!([["Ctrl", "B"], ["Ctrl", "I"]]));
    assert!(rows(1).iter().all(|r| r["action"] != "OpenFile"));
    let keys = &list["keys"];
    assert_eq!(
      keys["Redo"],
      json!({"caps": ["Ctrl", "Shift", "Z"], "aria": "Control+Shift+Z", "text": "Ctrl+Shift+Z"})
    );
    assert_eq!(keys["Paste"]["text"], "Ctrl+V");
    assert_eq!(keys["Trace"], Value::Null);
    for name in keys.as_object().unwrap().keys() {
      assert!(named(name).is_some(), "{name}");
    }
  }
}

#[cfg(target_arch = "wasm32")]
mod page {
  use super::*;
  use wasm_bindgen::prelude::*;

  /// The name of what a key does: [`action`].
  #[wasm_bindgen]
  pub fn shortcut(place: &str, key: &str, code: &str, held: u8) -> Option<String> {
    let action = action(place, key, code, super::held(held))?;
    Some(action.name().to_owned())
  }

  /// [`list`] as JSON; `lang`: a language of the page's texts.
  #[wasm_bindgen]
  pub fn shortcuts(lang: &str, mac: bool) -> String {
    list(Lang::from_tag(lang).unwrap_or(Lang::En), mac).to_string()
  }
}
