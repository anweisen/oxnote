//! Every shortcut of the app, once: the hosts look keys up here ([`find`]), and tooltips, menus and the settings show
//! what stands here. Names are in `oxnote-i18n` (`format::shortcut`, `format::key`).
//!
//! Not in the table: keys that work a control that has the focus, as they do in every app (Tab, Enter, Escape, arrows,
//! typing and moving in a text box).

use crate::Tool;

/// Ctrl, or Cmd on a Mac.
pub const CTRL: u8 = 1;
pub const ALT: u8 = 2;
pub const SHIFT: u8 = 4;
/// What is held makes the key type another character, as AltGr does (`}` on a German, `ż` on a Polish keyboard).
pub const TYPES: u8 = 8;

/// What is held with a key. `types`: the system says that this chooses another character
/// (`getModifierState("AltGraph")` on the web, a character of its own for the combination on the desktop). Windows
/// reports AltGr as Ctrl and Alt, so those alone do not tell. With Cmd nothing is typed, though Firefox calls Option
/// AltGraph there.
pub fn mods(ctrl: bool, meta: bool, alt: bool, shift: bool, types: bool) -> u8 {
  let bits = [
    (ctrl || meta, CTRL),
    (alt, ALT),
    (shift, SHIFT),
    (types && !meta, TYPES),
  ];
  bits.iter().filter(|(on, _)| *on).map(|(_, bit)| bit).sum()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
  /// Lower case.
  Char(char),
  Space,
  Delete,
  Backspace,
  F2,
  F10,
  /// The key that opens context menus.
  ContextMenu,
  /// Of the mouse.
  Wheel,
  Drag,
  Middle,
}

impl Key {
  /// By the name that GPUI or a `KeyboardEvent.key` gives it; Shift and caps lock do not matter.
  pub fn named(name: &str) -> Option<Key> {
    let mut chars = name.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
      return Some(match c {
        ' ' => Key::Space,
        c => Key::Char(c.to_lowercase().next().unwrap_or(c)),
      });
    }
    [
      ("space", Key::Space),
      ("delete", Key::Delete),
      ("backspace", Key::Backspace),
      ("f2", Key::F2),
      ("f10", Key::F10),
      ("contextmenu", Key::ContextMenu),
    ]
    .into_iter()
    .find_map(|(n, key)| n.eq_ignore_ascii_case(name).then_some(key))
  }

  /// Like [`Key::named`], but the letter or digit on the key itself (`KeyboardEvent.code`) where Alt beside Ctrl made
  /// something else of it: Option does on a Mac (`˜` or `Dead` for N).
  pub fn pressed(name: &str, code: &str, mods: u8) -> Option<Key> {
    let printed = |code: &str| {
      let mut chars = code.strip_prefix("Key").or_else(|| code.strip_prefix("Digit"))?.chars();
      let c = chars.next().filter(char::is_ascii_alphanumeric)?;
      chars.next().is_none().then(|| Key::Char(c.to_ascii_lowercase()))
    };
    let named = Key::named(name);
    let plain = matches!(named, Some(Key::Char(c)) if c.is_ascii_alphanumeric());
    match mods & (CTRL | ALT | TYPES) == CTRL | ALT && !plain {
      true => printed(code).or(named),
      false => named,
    }
  }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Combo {
  pub mods: u8,
  pub key: Key,
}

/// One key cap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cap {
  Ctrl,
  Alt,
  Shift,
  Key(Key),
}

impl Combo {
  /// Its key caps from left to right.
  pub fn caps(self) -> impl Iterator<Item = Cap> {
    let held = [(CTRL, Cap::Ctrl), (ALT, Cap::Alt), (SHIFT, Cap::Shift)];
    let held = held.into_iter().filter(move |(bit, _)| self.mods & bit != 0);
    held.map(|(_, cap)| cap).chain([Cap::Key(self.key)])
  }

  /// For screen readers, as `aria-keyshortcuts` has it; `None` for the mouse.
  pub fn aria(self, mac: bool) -> Option<String> {
    let mut out = String::new();
    for cap in self.caps() {
      let name = match cap {
        Cap::Ctrl if mac => "Meta",
        Cap::Ctrl => "Control",
        Cap::Alt => "Alt",
        Cap::Shift => "Shift",
        Cap::Key(Key::Char(c)) => {
          out.extend(c.to_uppercase());
          continue;
        }
        Cap::Key(Key::Space) => "Space",
        Cap::Key(Key::Delete) => "Delete",
        Cap::Key(Key::Backspace) => "Backspace",
        Cap::Key(Key::F2) => "F2",
        Cap::Key(Key::F10) => "F10",
        Cap::Key(Key::ContextMenu) => "ContextMenu",
        Cap::Key(Key::Wheel | Key::Drag | Key::Middle) => return None,
      };
      out.push_str(name);
      if !matches!(cap, Cap::Key(_)) {
        out.push('+');
      }
    }
    Some(out)
  }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Action {
  Pen,
  Pencil,
  Highlighter,
  Eraser,
  Lasso,
  Text,
  /// Only while the key is held.
  Hand,
  OpenFile,
  OpenFolder,
  NewPage,
  NewSubpage,
  RenameEntry,
  DeleteEntry,
  Save,
  Undo,
  Redo,
  DeleteSelection,
  Bold,
  Italic,
  Cut,
  Copy,
  Paste,
  FitWidth,
  Zoom,
  Pan,
  ScrollSideways,
  ContextMenu,
  Settings,
  SearchSettings,
  Trace,
}

impl Action {
  /// The tool whose key it is: tapped it stays, held it is lent ([`crate::ToolKeys`]).
  pub fn tool(self) -> Option<Tool> {
    TOOLS.iter().find(|(action, _)| *action == self).map(|(_, tool)| *tool)
  }

  pub fn of_tool(tool: Tool) -> Self {
    match tool {
      Tool::Pen => Action::Pen,
      Tool::Pencil => Action::Pencil,
      Tool::Highlighter => Action::Highlighter,
      Tool::Eraser => Action::Eraser,
      Tool::Lasso => Action::Lasso,
      Tool::Text => Action::Text,
    }
  }

  /// The stable name used across hosts and JSON contracts.
  pub const fn name(self) -> &'static str {
    match self {
      Action::Pen => "Pen",
      Action::Pencil => "Pencil",
      Action::Highlighter => "Highlighter",
      Action::Eraser => "Eraser",
      Action::Lasso => "Lasso",
      Action::Text => "Text",
      Action::Hand => "Hand",
      Action::OpenFile => "OpenFile",
      Action::OpenFolder => "OpenFolder",
      Action::NewPage => "NewPage",
      Action::NewSubpage => "NewSubpage",
      Action::RenameEntry => "RenameEntry",
      Action::DeleteEntry => "DeleteEntry",
      Action::Save => "Save",
      Action::Undo => "Undo",
      Action::Redo => "Redo",
      Action::DeleteSelection => "DeleteSelection",
      Action::Bold => "Bold",
      Action::Italic => "Italic",
      Action::Cut => "Cut",
      Action::Copy => "Copy",
      Action::Paste => "Paste",
      Action::FitWidth => "FitWidth",
      Action::Zoom => "Zoom",
      Action::Pan => "Pan",
      Action::ScrollSideways => "ScrollSideways",
      Action::ContextMenu => "ContextMenu",
      Action::Settings => "Settings",
      Action::SearchSettings => "SearchSettings",
      Action::Trace => "Trace",
    }
  }

  /// The combination to show for it.
  pub fn combo(self) -> Option<Combo> {
    let mut all = SHORTCUTS.iter().flat_map(|s| s.keys);
    all.find(|k| k.action == self && k.shown).map(|k| k.combo)
  }
}

const TOOLS: [(Action, Tool); 6] = [
  (Action::Pen, Tool::Pen),
  (Action::Pencil, Tool::Pencil),
  (Action::Highlighter, Tool::Highlighter),
  (Action::Eraser, Tool::Eraser),
  (Action::Lasso, Tool::Lasso),
  (Action::Text, Tool::Text),
];

/// Where a shortcut works.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Place {
  /// Everywhere, also in dialogs and while text is typed.
  Window,
  /// Everywhere outside dialogs, also while text is typed.
  Notebook,
  /// On the canvas itself: tools and deleting a selection.
  Page,
  /// In a side panel (sync panel, or the page list after a click): tools, not deleting a selection.
  Panel,
  TextBox,
  PageList,
  Settings,
}

impl Place {
  #[cfg(test)]
  const ALL: [Place; 7] = [
    Place::Window,
    Place::Notebook,
    Place::Page,
    Place::Panel,
    Place::TextBox,
    Place::PageList,
    Place::Settings,
  ];

  /// Whether a shortcut declared for `self` applies when the focus is at `at`.
  pub fn applies_in(self, at: Place) -> bool {
    self == at
      || self == Place::Window
      || (self == Place::Notebook && !matches!(at, Place::Window | Place::Settings))
      || (self == Place::Panel && at == Place::Page)
  }
}

/// Which hosts have it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hosts {
  Every,
  /// Why not the web.
  Desktop(&'static str),
  /// Why not the desktop.
  Web(&'static str),
}

/// How the settings group them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Group {
  Tools,
  General,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Keys {
  pub action: Action,
  pub combo: Combo,
  /// `false` for a second way that lists leave out.
  pub shown: bool,
}

/// One row of the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shortcut {
  /// `None`: not listed in the settings.
  pub group: Option<Group>,
  pub place: Place,
  pub hosts: Hosts,
  /// Several that are shown stand in one row, joined by "or".
  pub keys: &'static [Keys],
}

impl Shortcut {
  /// Names the row.
  pub fn action(&self) -> Action {
    self.keys[0].action
  }

  pub fn shown(&self) -> impl Iterator<Item = Combo> {
    self.keys.iter().filter(|k| k.shown).map(|k| k.combo)
  }

  pub fn on_desktop(&self) -> bool {
    !matches!(self.hosts, Hosts::Web(_))
  }

  pub fn on_web(&self) -> bool {
    !matches!(self.hosts, Hosts::Desktop(_))
  }
}

const fn on(action: Action, mods: u8, key: Key) -> Keys {
  Keys {
    action,
    combo: Combo { mods, key },
    shown: true,
  }
}

const fn also(action: Action, mods: u8, key: Key) -> Keys {
  Keys {
    shown: false,
    ..on(action, mods, key)
  }
}

const fn row(place: Place, hosts: Hosts, keys: &'static [Keys]) -> Shortcut {
  Shortcut {
    group: Some(Group::General),
    place,
    hosts,
    keys,
  }
}

const fn tool(keys: &'static [Keys]) -> Shortcut {
  Shortcut {
    group: Some(Group::Tools),
    ..row(Place::Panel, Hosts::Every, keys)
  }
}

const fn unlisted(place: Place, hosts: Hosts, keys: &'static [Keys]) -> Shortcut {
  Shortcut {
    group: None,
    ..row(place, hosts, keys)
  }
}

const NO_PAGE_EDITS: Hosts = Hosts::Web("the page list of the desktop only shows pages so far");

pub const SHORTCUTS: &[Shortcut] = &[
  tool(&[on(Action::Pen, 0, Key::Char('p'))]),
  tool(&[on(Action::Pencil, 0, Key::Char('n'))]),
  tool(&[on(Action::Highlighter, 0, Key::Char('h'))]),
  tool(&[on(Action::Eraser, 0, Key::Char('e'))]),
  tool(&[on(Action::Lasso, 0, Key::Char('l'))]),
  tool(&[on(Action::Text, 0, Key::Char('t'))]),
  tool(&[on(Action::Hand, 0, Key::Space)]),
  row(
    Place::Window,
    Hosts::Desktop("the web app has no key for its file picker"),
    &[on(Action::OpenFile, CTRL, Key::Char('o'))],
  ),
  row(
    Place::Window,
    Hosts::Desktop("the web app has no key for its file picker"),
    &[on(Action::OpenFolder, CTRL | SHIFT, Key::Char('o'))],
  ),
  row(
    Place::Notebook,
    NO_PAGE_EDITS,
    &[on(Action::NewPage, CTRL | ALT, Key::Char('n'))],
  ),
  row(
    Place::Notebook,
    NO_PAGE_EDITS,
    &[on(Action::NewSubpage, CTRL | ALT | SHIFT, Key::Char('n'))],
  ),
  row(Place::PageList, NO_PAGE_EDITS, &[on(Action::RenameEntry, 0, Key::F2)]),
  row(
    Place::PageList,
    NO_PAGE_EDITS,
    &[on(Action::DeleteEntry, 0, Key::Delete)],
  ),
  row(
    Place::Window,
    Hosts::Web("the desktop stores every edit by itself"),
    &[on(Action::Save, CTRL, Key::Char('s'))],
  ),
  row(Place::Window, Hosts::Every, &[on(Action::Undo, CTRL, Key::Char('z'))]),
  row(
    Place::Window,
    Hosts::Every,
    &[
      on(Action::Redo, CTRL | SHIFT, Key::Char('z')),
      also(Action::Redo, CTRL, Key::Char('y')),
    ],
  ),
  row(
    Place::Page,
    Hosts::Every,
    &[
      on(Action::DeleteSelection, 0, Key::Delete),
      also(Action::DeleteSelection, 0, Key::Backspace),
    ],
  ),
  row(
    Place::TextBox,
    Hosts::Every,
    &[
      on(Action::Bold, CTRL, Key::Char('b')),
      on(Action::Italic, CTRL, Key::Char('i')),
    ],
  ),
  unlisted(
    Place::TextBox,
    Hosts::Every,
    &[
      on(Action::Cut, CTRL, Key::Char('x')),
      on(Action::Copy, CTRL, Key::Char('c')),
      on(Action::Paste, CTRL, Key::Char('v')),
    ],
  ),
  row(
    Place::Window,
    Hosts::Every,
    &[on(Action::FitWidth, CTRL, Key::Char('0'))],
  ),
  row(Place::Page, Hosts::Every, &[on(Action::Zoom, CTRL, Key::Wheel)]),
  row(
    Place::Page,
    Hosts::Every,
    &[on(Action::Pan, CTRL, Key::Drag), on(Action::Pan, 0, Key::Middle)],
  ),
  row(
    Place::Page,
    Hosts::Every,
    &[on(Action::ScrollSideways, SHIFT, Key::Wheel)],
  ),
  row(
    Place::Window,
    Hosts::Web("the desktop has no context menus so far"),
    &[
      on(Action::ContextMenu, SHIFT, Key::F10),
      also(Action::ContextMenu, 0, Key::ContextMenu),
    ],
  ),
  row(
    Place::Window,
    Hosts::Every,
    &[on(Action::Settings, CTRL, Key::Char(','))],
  ),
  row(
    Place::Settings,
    Hosts::Web("the settings of the desktop have no search so far"),
    &[on(Action::SearchSettings, 0, Key::Char('/'))],
  ),
  unlisted(
    Place::Window,
    Hosts::Desktop("frame traces are written to a file by the desktop only"),
    &[on(Action::Trace, CTRL | SHIFT, Key::Char('t'))],
  ),
];

/// What `key` with `mods` ([`mods`]) does at `place`, on the desktop or on the web. Shift that nothing asks for does not
/// matter. A key that types with what is held does nothing, wherever that is.
pub fn find(place: Place, mods: u8, key: Key, desktop: bool) -> Option<Action> {
  let here = |s: &&Shortcut| s.place.applies_in(place) && if desktop { s.on_desktop() } else { s.on_web() };
  let with = |mods: u8| {
    let mut keys = SHORTCUTS.iter().filter(here).flat_map(|s| s.keys);
    let found = keys.find(|k| k.combo == Combo { mods, key });
    found.map(|k| k.action)
  };
  if mods & TYPES != 0 {
    return None;
  }
  with(mods).or_else(|| with(mods & !SHIFT))
}

/// Everything `key` does, whatever is held with it: letting it go ends the repeats of all of them.
pub fn all_of(key: Key) -> impl Iterator<Item = Action> {
  let keys = SHORTCUTS.iter().flat_map(|s| s.keys);
  keys.filter(move |k| k.combo.key == key).map(|k| k.action)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn no_combination_means_two_things_at_one_place() {
    let all: Vec<_> = SHORTCUTS
      .iter()
      .flat_map(|s| s.keys.iter().map(move |k| (s, k)))
      .collect();
    for (i, (s, k)) in all.iter().enumerate() {
      for (other, o) in &all[i + 1..] {
        let meet = Place::ALL
          .into_iter()
          .any(|at| s.place.applies_in(at) && other.place.applies_in(at));
        let both = (s.on_desktop() && other.on_desktop()) || (s.on_web() && other.on_web());
        assert!(!(meet && both && k.combo == o.combo), "{k:?} {o:?}");
      }
    }
  }

  #[test]
  fn the_tools_have_the_letters_the_user_chose() {
    for (letter, tool) in [
      ("p", Tool::Pen),
      ("n", Tool::Pencil),
      ("h", Tool::Highlighter),
      ("e", Tool::Eraser),
      ("l", Tool::Lasso),
      ("t", Tool::Text),
    ] {
      for name in [letter.to_owned(), letter.to_uppercase()] {
        let key = Key::named(&name).unwrap();
        for mods in [0, SHIFT] {
          let action = find(Place::Page, mods, key, true).unwrap();
          assert_eq!(action.tool(), Some(tool));
          assert_eq!(find(Place::Page, mods, key, false), Some(action), "the same on the web");
          assert_eq!(Action::of_tool(tool), action);
        }
        for mods in [CTRL, ALT, CTRL | ALT, CTRL | SHIFT] {
          let action = find(Place::Page, mods, key, true);
          assert_eq!(action.and_then(Action::tool), None, "{name} with {mods}");
        }
        assert_eq!(find(Place::TextBox, 0, key, true), None, "typed");
      }
    }
  }

  #[test]
  fn keys_find_their_action() {
    let at = |place, mods, name: &str| find(place, mods, Key::named(name).unwrap(), true);
    let page = |mods, name: &str| at(Place::Page, mods, name);
    assert_eq!(page(CTRL, "z"), Some(Action::Undo));
    assert_eq!(page(CTRL | SHIFT, "Z"), Some(Action::Redo));
    assert_eq!(page(CTRL | SHIFT, "y"), Some(Action::Redo));
    assert_eq!(page(CTRL | ALT, "z"), None);
    assert_eq!(page(CTRL | SHIFT, "0"), Some(Action::FitWidth));
    assert_eq!(page(CTRL | SHIFT, "o"), Some(Action::OpenFolder));
    assert_eq!(page(0, " "), Some(Action::Hand));
    assert_eq!(page(0, "backspace"), Some(Action::DeleteSelection));
    assert_eq!(page(0, "z"), None);
    assert_eq!(page(ALT, "p"), None);
    assert_eq!(page(CTRL, "s"), None, "nothing to save on the desktop");
    assert_eq!(at(Place::TextBox, CTRL, "z"), Some(Action::Undo));
    assert_eq!(at(Place::TextBox, CTRL, "b"), Some(Action::Bold));
    assert_eq!(page(CTRL, "b"), None);
    let web = |place, mods, name| find(place, mods, Key::named(name).unwrap(), false);
    assert_eq!(web(Place::PageList, 0, "Delete"), Some(Action::DeleteEntry));
    assert_eq!(web(Place::Page, 0, "Delete"), Some(Action::DeleteSelection));
    assert_eq!(web(Place::Page, CTRL | ALT | SHIFT, "N"), Some(Action::NewSubpage));
    assert_eq!(web(Place::Window, 0, "ContextMenu"), Some(Action::ContextMenu));
    assert_eq!(Key::named("Escape"), None);
    let of = |name| all_of(Key::named(name).unwrap()).collect::<Vec<_>>();
    assert_eq!(of("z"), [Action::Undo, Action::Redo]);
    assert_eq!(of("backspace"), [Action::DeleteSelection]);
  }

  #[test]
  fn screen_readers_get_the_keys() {
    let aria = |a: Action, mac| a.combo().unwrap().aria(mac);
    assert_eq!(aria(Action::Redo, false).as_deref(), Some("Control+Shift+Z"));
    assert_eq!(aria(Action::Redo, true).as_deref(), Some("Meta+Shift+Z"));
    assert_eq!(aria(Action::Pen, false).as_deref(), Some("P"));
    assert_eq!(aria(Action::Zoom, false), None);
    for k in SHORTCUTS.iter().flat_map(|s| s.keys) {
      assert_eq!(k.action.name(), format!("{:?}", k.action));
    }
  }
}
