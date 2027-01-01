//! Where the keyboard focus goes when something opens, closes or turns off. The web gets it as a table
//! (`web/pkg/values.js`), the cases for both are in `oxnote-editor/contracts/focus.json`.
//!
//! Who works with keys goes on where the keys brought them, who works with a pointer goes on on the page. What takes all
//! keys while it is open (a menu, the settings, a question) has the focus however it was opened.
//!
//! Tab comes to every control but those whose work a key does already: the arrow of a section (left and right on its
//! row), "+" on a row (its menu, the keys for a new page), the section that stays on top of the list (it repeats a row),
//! what a menu lies over (Escape closes the menu) and the buttons of the window (the system has keys for them).
//! Tab stays inside what covers the whole window or is a dialog, else it goes on.

/// What happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
  /// The page list opened by its button.
  ListOpens,
  /// A panel beside the page opened.
  PanelOpens,
  MenuOpens,
  SettingsOpen,
  /// Any of them closed that a control had opened. What came up at a place instead, as the menu of a row, gives the
  /// focus back to what had it.
  Closes,
  /// A row of the page list was pressed, or what repeats one, and the list stays.
  ListPressed,
  /// A page was chosen in the list that lies over the page, which goes for it. Without a choice it [`Closes`](Self::Closes).
  PageChosen,
  /// The control that has the focus turned off or went away.
  TurnsOff,
}

impl Event {
  pub const ALL: [Self; 8] = [
    Self::ListOpens,
    Self::PanelOpens,
    Self::MenuOpens,
    Self::SettingsOpen,
    Self::Closes,
    Self::ListPressed,
    Self::PageChosen,
    Self::TurnsOff,
  ];

  pub const fn name(self) -> &'static str {
    match self {
      Self::ListOpens => "listOpens",
      Self::PanelOpens => "panelOpens",
      Self::MenuOpens => "menuOpens",
      Self::SettingsOpen => "settingsOpen",
      Self::Closes => "closes",
      Self::ListPressed => "listPressed",
      Self::PageChosen => "pageChosen",
      Self::TurnsOff => "turnsOff",
    }
  }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Goes {
  /// To the page, and to its text box if one is open.
  Page,
  /// Into what opened or was pressed: the row of the open page or the pressed one, the first control of a panel, the
  /// first entry of a menu.
  Inside,
  /// Back to the control that opened it.
  Opener,
}

impl Goes {
  pub const fn name(self) -> &'static str {
    match self {
      Self::Page => "page",
      Self::Inside => "inside",
      Self::Opener => "opener",
    }
  }
}

/// `keys`: a key did it, not a pointer. A host whose target is not there (any more) takes the page.
pub const fn goes(event: Event, keys: bool) -> Goes {
  match (event, keys) {
    (Event::MenuOpens | Event::SettingsOpen | Event::ListPressed, _) => Goes::Inside,
    (Event::ListOpens | Event::PanelOpens, true) => Goes::Inside,
    (Event::Closes, true) => Goes::Opener,
    (Event::ListOpens | Event::PanelOpens | Event::Closes, false) | (Event::PageChosen | Event::TurnsOff, _) => {
      Goes::Page
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_focus_goes_where_the_cases_say() {
    let file = include_str!("../../oxnote-editor/contracts/focus.json");
    let file: serde_json::Value = serde_json::from_str(file).unwrap();
    let mut seen = Vec::new();
    for case in file["cases"].as_array().unwrap() {
      let event = Event::ALL.into_iter().find(|e| case["event"] == e.name());
      let event = event.unwrap_or_else(|| panic!("no such event: {case}"));
      let keys = case["by"] == "keys";
      assert!(keys || case["by"] == "pointer", "{case}");
      assert_eq!(case["goes"], goes(event, keys).name(), "{case}");
      assert!(!seen.contains(&(event, keys)), "twice: {case}");
      seen.push((event, keys));
    }
    assert_eq!(seen.len(), 2 * Event::ALL.len(), "a case is missing");
  }
}
