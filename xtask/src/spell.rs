use std::collections::{BTreeMap, BTreeSet};
use std::io::{ErrorKind, Write};
use std::path::Path;
use std::process::{Command, Stdio};

use crate::Finding;

pub const INSTALL: &str = "cargo install typos-cli --locked";

/// Whether a missing tool fails the check: on CI (env `CI` set and not `false`) it must be installed.
pub fn required(ci: Option<&str>) -> bool {
  ci.is_some_and(|v| !v.is_empty() && v != "false")
}

/// Runs `typos` (config `_typos.toml`) in `root`. `Ok(None)` when typos is not installed, else whether it passed.
pub fn run(root: &Path) -> Result<Option<bool>, String> {
  match Command::new("typos").current_dir(root).status() {
    Ok(status) => Ok(Some(status.success())),
    Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
    Err(e) => Err(format!("cannot run typos: {e}")),
  }
}

/// typos knows English only: the messages in other languages go through Hunspell, by language tag.
const DICTIONARIES: &[(&str, &str)] = &[("de", "de_DE")];
pub const INSTALL_HUNSPELL: &str = "apt install hunspell hunspell-de-de";
const LOCALES: &str = "crates/oxnote-i18n/locales";

/// Checks each catalog but the English one. Right words the dictionary lacks stand in `words.txt` beside the catalog.
/// `Ok(None)` when Hunspell or its dictionary is not installed.
pub fn catalogs(root: &Path) -> Result<Option<Vec<Finding>>, String> {
  let read = |path: &Path| std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()));
  let mut findings = Vec::new();
  let entries = std::fs::read_dir(root.join(LOCALES)).map_err(|e| format!("{LOCALES}: {e}"))?;
  let mut tags: Vec<_> = entries
    .flatten()
    .filter(|e| e.path().is_dir())
    .map(|e| e.file_name().to_string_lossy().into_owned())
    .filter(|tag| tag != "en")
    .collect();
  tags.sort();
  for tag in tags {
    let path = format!("{LOCALES}/{tag}/main.ftl");
    let Some((_, dictionary)) = DICTIONARIES.iter().find(|(t, _)| *t == tag) else {
      findings.push(Finding {
        path: path.into(),
        line: 1,
        what: "no dictionary for this language, add one to xtask/src/spell.rs".into(),
      });
      continue;
    };
    let words = words(&read(&root.join(&path))?);
    let known = read(&root.join(format!("{LOCALES}/{tag}/words.txt")))?;
    let known: BTreeSet<&str> = known.lines().map(str::trim).collect();
    let Some(unknown) = hunspell(dictionary, words.keys())? else {
      return Ok(None);
    };
    for word in unknown.iter().filter(|w| !known.contains(w.as_str())) {
      for &line in words.get(word).into_iter().flatten() {
        findings.push(Finding {
          path: path.clone().into(),
          line,
          what: format!("unknown word \"{word}\" (if it is right: words.txt beside it)"),
        });
      }
    }
  }
  Ok(Some(findings))
}

/// The words of the messages with their lines, without ids, variables, plural categories and comments.
fn words(catalog: &str) -> BTreeMap<String, Vec<usize>> {
  let mut out: BTreeMap<String, Vec<usize>> = BTreeMap::new();
  for (i, line) in catalog.lines().enumerate() {
    if line.starts_with('#') {
      continue;
    }
    let mut text = match line.split_once('=') {
      Some((_, value)) if line.starts_with(|c: char| c.is_ascii_lowercase()) => value,
      _ => line.trim_start().trim_start_matches('*'),
    };
    if text.starts_with('[') {
      text = text.split_once(']').map_or(text, |(_, value)| value);
    }
    let mut depth = 0;
    let plain: String = text
      .chars()
      .map(|c| {
        depth += i32::from(c == '{');
        let shown = if depth > 0 { ' ' } else { c };
        depth -= i32::from(c == '}');
        shown
      })
      .collect();
    for word in plain
      .split(|c: char| !c.is_alphabetic())
      .filter(|w| w.chars().count() > 1)
    {
      let lines = out.entry(word.to_string()).or_default();
      if lines.last() != Some(&(i + 1)) {
        lines.push(i + 1);
      }
    }
  }
  out
}

/// The words Hunspell does not know.
fn hunspell<'a>(dictionary: &str, words: impl Iterator<Item = &'a String>) -> Result<Option<Vec<String>>, String> {
  let child = Command::new("hunspell")
    .args(["-i", "utf-8", "-d", dictionary, "-l"])
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn();
  let mut child = match child {
    Ok(child) => child,
    Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
    Err(e) => return Err(format!("cannot run hunspell: {e}")),
  };
  let input: String = words.flat_map(|w| [w.as_str(), "\n"]).collect();
  // written from beside: Hunspell answers while it still reads
  let mut stdin = child.stdin.take().ok_or("hunspell takes no input")?;
  let writer = std::thread::spawn(move || stdin.write_all(input.as_bytes()));
  let out = child
    .wait_with_output()
    .map_err(|e| format!("cannot run hunspell: {e}"))?;
  // it ends early without its dictionary
  let written = writer.join().is_ok_and(|w| w.is_ok());
  let error = String::from_utf8_lossy(&out.stderr);
  if error.contains("open the affix or dictionary files") {
    return Ok(None);
  }
  if !out.status.success() || !written {
    return Err(format!("hunspell failed: {}", error.trim()));
  }
  Ok(Some(
    String::from_utf8_lossy(&out.stdout)
      .lines()
      .map(str::to_owned)
      .collect(),
  ))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn words_are_those_of_the_messages() {
    let catalog = "# Kommentar\nsync-ok = { $n ->\n    [one] Dieses Gerät ({ NUMBER($n) })\n   *[other] { $n } Geräte\n  }\n\
      tool-pen = Stift-Größe, x = 1\n  und mehr\n";
    let found: Vec<_> = words(catalog).into_iter().collect();
    let expected = [
      ("Dieses", 3),
      ("Gerät", 3),
      ("Geräte", 4),
      ("Größe", 6),
      ("Stift", 6),
      ("mehr", 7),
      ("und", 7),
    ];
    assert_eq!(found, expected.map(|(w, line)| (w.to_string(), vec![line])));
  }

  #[test]
  fn every_catalog_has_a_dictionary() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    for entry in std::fs::read_dir(root.join(LOCALES)).unwrap() {
      let tag = entry.unwrap().file_name().into_string().unwrap();
      assert!(tag == "en" || DICTIONARIES.iter().any(|(t, _)| *t == tag), "{tag}");
    }
  }

  /// Compound words too, as German makes them.
  #[test]
  fn a_wrong_german_word_is_found() {
    let words = [
      "Abschnittsgruppe",
      "Abschnitsgruppe",
      "Gerät",
      "wiederherstelen",
      "geöffnet",
    ]
    .map(String::from);
    let Some(unknown) = hunspell("de_DE", words.iter()).unwrap() else {
      return println!("skipped: hunspell is not installed");
    };
    assert_eq!(unknown, ["Abschnitsgruppe", "wiederherstelen"]);
  }

  #[test]
  fn missing_tool_fails_only_on_ci() {
    assert!(required(Some("true")));
    assert!(required(Some("1")));
    assert!(!required(Some("false")));
    assert!(!required(Some("")));
    assert!(!required(None));
  }
}
