use oxnote_editor::shortcuts::Action;
use oxnote_i18n::{Lang, format, msg, resolve};

pub fn system() -> Lang {
  #[cfg(gui_test)]
  if let Ok(tag) = std::env::var("OXNOTE_TEST_LANGUAGE") {
    #[cfg(debug_assertions)]
    if tag == "pseudo" {
      return Lang::Pseudo;
    }
    return resolve([tag]);
  }
  preferred()
}

#[cfg(any(windows, target_os = "macos"))]
fn preferred() -> Lang {
  resolve(sys_locale::get_locales())
}

#[cfg(not(any(windows, target_os = "macos")))]
fn preferred() -> Lang {
  let [languages, all, messages, lang] =
    ["LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"].map(|key| std::env::var(key).unwrap_or_default());
  environment(&languages, &all, &messages, &lang)
}

/// Like gettext: the first of `all`, `messages` and `lang` that is set names the locale, and `C` there means English,
/// whatever `languages` says.
#[cfg(any(test, not(any(windows, target_os = "macos"))))]
fn environment(languages: &str, all: &str, messages: &str, lang: &str) -> Lang {
  let set = || [all, messages, lang].into_iter().filter(|s| !s.is_empty());
  let locale = set().next().and_then(|s| s.split(['.', '@']).next());
  if matches!(locale, Some("C" | "POSIX")) {
    return Lang::En;
  }
  resolve(languages.split(':').filter(|s| !s.is_empty()).chain(set()))
}

/// The keys of `action`, for a sentence.
pub fn keys(lang: Lang, action: Action) -> String {
  let combo = action.combo();
  combo.map_or_else(String::new, |c| format::keys(lang, cfg!(target_os = "macos"), c))
}

pub fn title(lang: Lang, title: &str) -> &str {
  if title.trim().is_empty() {
    msg::untitled(lang)
  } else {
    title
  }
}

pub fn loaded(lang: Lang, pages: usize, warnings: usize, ms: u64) -> String {
  msg::loaded(
    lang,
    msg::Loaded {
      pages: &msg::page_count(lang, pages as u64),
      warnings: &msg::warning_count(lang, warnings as u64),
      ms,
    },
  )
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn locale_order() {
    assert_eq!(environment("fr:de_CH:en", "en", "", "en"), Lang::De);
    assert_eq!(environment("", "de_AT.UTF-8@euro", "en", "en"), Lang::De);
    assert_eq!(environment("", "", "de", "en"), Lang::De);
    assert_eq!(environment("", "", "", "de"), Lang::De);
    assert_eq!(environment("de", "C", "", ""), Lang::En);
    assert_eq!(environment("de", "", "", "POSIX"), Lang::En);
    assert_eq!(environment("de", "", "", "C.UTF-8"), Lang::En);
    assert_eq!(environment("", "C", "", "de_DE.UTF-8"), Lang::En);
    assert_eq!(environment("de", "", "C", "de_DE.UTF-8"), Lang::En);
    assert_eq!(environment("de", "", "de_DE.UTF-8", "C"), Lang::De);
    assert_eq!(environment("de", "", "", ""), Lang::De);
    assert_eq!(environment("", "", "", ""), Lang::En);
  }

  #[test]
  #[cfg(not(target_os = "macos"))]
  fn sentences_name_the_keys_of_the_table() {
    assert_eq!(keys(Lang::En, Action::OpenFile), "Ctrl+O");
    assert_eq!(keys(Lang::De, Action::OpenFolder), "Strg+Umschalt+O");
    assert_eq!(keys(Lang::De, Action::Trace), "Strg+Umschalt+T");
  }

  #[test]
  fn only_blank_titles_and_counts_change() {
    assert_eq!(title(Lang::De, "Untitled"), "Untitled");
    assert_eq!(title(Lang::De, " "), msg::untitled(Lang::De));
    assert_eq!(loaded(Lang::En, 1, 1, 2), "1 page, 1 warning, loaded in 2 ms");
    assert_eq!(loaded(Lang::De, 0, 2, 3), "0 Seiten, 2 Warnungen, in 3 ms geladen");
  }
}
