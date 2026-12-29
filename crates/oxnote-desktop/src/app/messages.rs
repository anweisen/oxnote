use gpui::SharedString;
use oxnote_i18n::{LANGUAGES, Lang, msg};

/// Rare, retained notices can outlive the borrowed error or file that caused them.
#[derive(Clone, PartialEq)]
pub struct Text(Vec<(Lang, SharedString)>);

impl Text {
  pub fn new(render: impl Fn(Lang) -> String) -> Self {
    let languages = LANGUAGES.iter().map(|&(lang, ..)| lang);
    #[cfg(debug_assertions)]
    let languages = languages.chain([Lang::Pseudo]);
    Self(languages.map(|lang| (lang, render(lang).into())).collect())
  }

  pub fn get(&self, lang: Lang) -> SharedString {
    self.at(lang).clone()
  }

  pub fn at(&self, lang: Lang) -> &SharedString {
    &self.0.iter().find(|(l, _)| *l == lang).expect("catalog language").1
  }
}

impl From<String> for Text {
  fn from(text: String) -> Self {
    Self::new(|_| text.clone())
  }
}

#[cfg(test)]
impl From<&str> for Text {
  fn from(text: &str) -> Self {
    text.to_owned().into()
  }
}

/// More than this are not kept, except for lost work: the oldest goes.
const KEPT: usize = 5;

/// One message as it is on screen, and how many wait behind it.
#[derive(Clone, Debug, PartialEq)]
pub struct Message {
  pub text: SharedString,
  /// "2 more", or empty.
  pub more: SharedString,
}

struct Entry {
  source: Text,
  text: SharedString,
  /// The user's work was not stored: stays until it is dismissed.
  lost: bool,
}

/// What happened, each text once, the newest last. The newest is shown; the next one follows when it is dismissed.
pub struct Messages {
  lang: Lang,
  entries: Vec<Entry>,
  shown: Option<Message>,
}

impl Messages {
  pub fn new(lang: Lang) -> Self {
    Self {
      lang,
      entries: Vec::new(),
      shown: None,
    }
  }

  pub fn translate(&mut self, lang: Lang) {
    self.lang = lang;
    for entry in &mut self.entries {
      entry.text = entry.source.get(lang);
    }
    self.update();
  }

  /// Returns what had to go for it.
  pub fn push(&mut self, text: impl Into<Text>) -> Option<SharedString> {
    self.add(text.into(), false)
  }

  pub fn push_lost(&mut self, text: impl Into<Text>) {
    self.add(text.into(), true);
  }

  fn add(&mut self, source: Text, lost: bool) -> Option<SharedString> {
    let text = source.get(self.lang);
    let old = self.entries.iter().position(|e| e.text == text);
    let lost = lost | old.is_some_and(|i| self.entries.remove(i).lost);
    self.entries.push(Entry { source, text, lost });
    let others = self.entries.iter().filter(|e| !e.lost).count();
    let oldest = self.entries.iter().position(|e| !e.lost);
    let gone = oldest.filter(|_| others > KEPT).map(|i| self.entries.remove(i).text);
    self.update();
    gone
  }

  pub fn remove(&mut self, text: &str) {
    self.entries.retain(|e| e.text != text);
    self.update();
  }

  /// All but lost work.
  pub fn clear(&mut self) {
    self.entries.retain(|e| e.lost);
    self.update();
  }

  /// Built when something changes, not with every frame.
  fn update(&mut self) {
    self.shown = self.entries.last().map(|e| Message {
      text: e.text.clone(),
      more: match self.entries.len() - 1 {
        0 => SharedString::default(),
        n => msg::more_count(self.lang, n as u64).into(),
      },
    });
  }

  pub fn newest(&self) -> Option<&Message> {
    self.shown.as_ref()
  }

  #[cfg(any(test, gui_test))]
  pub fn texts(&self) -> Vec<&str> {
    self.entries.iter().map(|e| e.text.as_ref()).collect()
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn shown(m: &Messages) -> Option<(&str, &str)> {
    m.newest().map(|m| (m.text.as_ref(), m.more.as_ref()))
  }

  #[test]
  fn the_newest_is_shown_and_the_others_follow() {
    let mut m = Messages::new(Lang::En);
    for text in ["disk full (code 28)", "disk full", "share gone"] {
      m.push(text);
    }
    assert_eq!(shown(&m), Some(("share gone", "2 more")));
    m.push("disk full");
    assert_eq!(shown(&m), Some(("disk full", "2 more")), "again: the same entry");
    m.remove("disk full");
    m.remove("never there");
    assert_eq!(shown(&m), Some(("share gone", "1 more")));
    m.remove("share gone");
    assert_eq!(shown(&m), Some(("disk full (code 28)", "")));
    m.remove("disk full (code 28)");
    assert_eq!(shown(&m), None);
  }

  #[test]
  fn retained_notices_switch_without_losing_their_order() {
    let mut messages = Messages::new(Lang::En);
    messages.push_lost(Text::new(|l| msg::not_deleted(l, "x")));
    messages.push(Text::new(|l| msg::page_not_opened(l, "y")));
    messages.translate(Lang::De);
    assert_eq!(shown(&messages), Some(("Seite nicht geöffnet. y", "1 weitere")));
    messages.clear();
    assert_eq!(shown(&messages), Some(("Nicht gelöscht. x", "")));
  }

  #[test]
  fn only_the_latest_are_kept() {
    let mut m = Messages::new(Lang::En);
    for i in 0..100 {
      m.push(format!("error {i}"));
    }
    assert_eq!(m.texts(), ["error 95", "error 96", "error 97", "error 98", "error 99"]);
    assert_eq!(m.push("error 100").as_deref(), Some("error 95"));
    assert_eq!(m.push("error 98"), None, "the same entry");
  }

  #[test]
  fn lost_work_stays_until_it_is_dismissed() {
    let mut m = Messages::new(Lang::En);
    for i in 0..7 {
      m.push_lost(format!("lost {i}"));
    }
    for i in 0..20 {
      m.push(format!("error {i}"));
    }
    m.push("lost 0");
    for i in 20..40 {
      m.push(format!("error {i}"));
    }
    let lost = |m: &Messages| m.texts().iter().filter(|t| t.starts_with("lost")).count();
    assert_eq!((lost(&m), m.texts().len()), (7, 12));
    m.remove("lost 3");
    m.clear();
    assert_eq!((lost(&m), m.texts().len()), (6, 6));
  }
}
