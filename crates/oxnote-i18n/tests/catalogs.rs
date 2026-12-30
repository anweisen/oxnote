//! Rules for the wording that neither the compiler nor the spelling check knows.

const GERMAN: &str = include_str!("../locales/de/main.ftl");
const ENGLISH: &str = include_str!("../locales/en/main.ftl");

/// A formal address: "Ihr" and its forms, or "Sie" where a sentence does not begin.
fn formal(line: &str) -> bool {
  let words: Vec<&str> = line.split_whitespace().collect();
  words.iter().enumerate().any(|(i, word)| {
    let bare = word.trim_matches(|c: char| !c.is_alphabetic());
    let begins = i == 0 || words[i - 1].ends_with(['.', ':', '=', '?', '!', ']']);
    ["Ihr", "Ihre", "Ihrer", "Ihrem", "Ihren", "Ihres", "Ihnen"].contains(&bare) || bare == "Sie" && !begins
  })
}

#[test]
fn german_says_du() {
  assert!(formal("a = Öffnen Sie einen Ordner") && formal("b = Einige Ihrer Dateien"));
  assert!(!formal("c = Dateien fehlen. Sie kommen von selbst.") && !formal("d = Öffne deinen Ordner"));
  let found: Vec<&str> = GERMAN.lines().filter(|l| !l.starts_with('#') && formal(l)).collect();
  assert!(found.is_empty(), "{found:#?}");
}

#[test]
fn an_ellipsis_is_one_character() {
  for text in [GERMAN, ENGLISH] {
    let found: Vec<&str> = text
      .lines()
      .filter(|l| !l.starts_with('#') && l.contains("..."))
      .collect();
    assert!(found.is_empty(), "{found:#?}");
  }
}
