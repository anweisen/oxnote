//! Shared interface strings. Catalogs and the language picker are generated together.

pub mod format;
include!(concat!(env!("OUT_DIR"), "/messages.rs"));

use oxnote_editor::{Settings, settings::LanguageTag};

/// An absent or unsupported override follows the system.
pub fn choice(settings: &Settings) -> Option<Lang> {
  Lang::from_tag(settings.language?.as_str())
}

pub fn set_choice(settings: &mut Settings, choice: Option<Lang>) {
  settings.language = LANGUAGES
    .iter()
    .find(|(lang, ..)| Some(*lang) == choice)
    .and_then(|(_, tag, _)| LanguageTag::new(tag));
}

impl Lang {
  /// Only a supported, exact tag overrides the system preference.
  pub fn from_tag(tag: &str) -> Option<Self> {
    LANGUAGES
      .iter()
      .find(|(_, id, _)| id.eq_ignore_ascii_case(tag))
      .map(|&(lang, _, _)| lang)
  }
}

/// Try each preference from most to least specific, ignoring POSIX locale suffixes.
pub fn resolve(preferred: impl IntoIterator<Item = impl AsRef<str>>) -> Lang {
  for tag in preferred {
    let normalized = tag
      .as_ref()
      .split(['.', '@'])
      .next()
      .unwrap_or_default()
      .replace('_', "-");
    let mut candidate = normalized.as_str();
    loop {
      if let Some(lang) = Lang::from_tag(candidate) {
        return lang;
      }
      let Some((shorter, _)) = candidate.rsplit_once('-') else {
        break;
      };
      candidate = shorter;
    }
  }
  Lang::En
}

// English and German share this CLDR cardinal rule for integers.
fn one(n: u64) -> bool {
  n == 1
}

#[cfg(test)]
mod tests {
  use super::*;
  #[test]
  fn language_setting() {
    let mut settings = Settings::parse(r#"{"pen_seen":true}"#);
    assert!(settings.pen_seen);
    assert_eq!(choice(&settings), None);
    for value in [Some(Lang::De), Some(Lang::En), None] {
      set_choice(&mut settings, value);
      assert_eq!(choice(&Settings::parse(&settings.to_json())), value);
    }
    let unknown = Settings::parse(r#"{"language":"xx","pen_seen":true}"#);
    assert!(unknown.pen_seen);
    assert_eq!(choice(&unknown).unwrap_or_else(|| resolve(["de"])), Lang::De);
    for (_, tag, _) in LANGUAGES {
      assert!(LanguageTag::new(tag).is_some());
    }
  }

  #[test]
  fn preferences() {
    assert_eq!(resolve(["fr", "DE_AT.UTF-8@euro", "en"]), Lang::De);
    assert_eq!(resolve(["de-CH-x-private"]), Lang::De);
    assert_eq!(resolve(["en-GB", "de"]), Lang::En);
    assert_eq!(resolve(["xx"]), Lang::En);
    assert_eq!(Lang::from_tag("DE"), Some(Lang::De));
    assert_eq!(Lang::from_tag("de-AT"), None);
    assert_eq!(Lang::from_tag("fr").unwrap_or_else(|| resolve(["de"])), Lang::De);
  }

  #[test]
  fn plurals_and_layout() {
    for n in [0, 1, 2, 3, 10, 100, 1000, 1000000, u64::MAX] {
      assert_eq!(
        msg::sync_ok(Lang::De, n),
        format!(
          "Auf dem neuesten Stand ({n} {})",
          if n == 1 { "Gerät" } else { "Geräte" }
        )
      );
    }
    assert_eq!(msg::sync_earlier(Lang::De, 1), "und 1 früherer Konflikt");
    assert_eq!(msg::sync_earlier(Lang::De, 3), "und 3 frühere Konflikte");
    for (_, label) in msg::STATIC_STRINGS {
      let s = label(Lang::Pseudo);
      assert!(s.starts_with('[') && s.ends_with(']') && s.len() > label(Lang::En).len());
    }
    assert!(msg::sync_skipped_ops(Lang::Pseudo, msg::SyncSkippedOps { id: "File {A}", n: 55 }).contains("File {A}"));
  }
}
