use std::path::Path;

use crate::Finding;

const BANNED: &[(char, &str)] = &[
  ('\u{2014}', "em dash (U+2014)"),
  ('\u{2018}', "curly quote (U+2018)"),
  ('\u{2019}', "curly quote (U+2019)"),
  ('\u{201C}', "curly quote (U+201C)"),
  ('\u{201D}', "curly quote (U+201D)"),
];

/// Style rules for one tracked text file: no em dash, curly quotes, UTF-8 BOM or CR (except `.bat`/`.cmd`, which
/// keep CRLF). Non-UTF-8 content is not text and is skipped.
pub fn check(path: &Path, bytes: &[u8]) -> Vec<Finding> {
  let Ok(text) = std::str::from_utf8(bytes) else {
    return Vec::new();
  };
  let ext = path
    .extension()
    .and_then(|e| e.to_str())
    .unwrap_or("")
    .to_ascii_lowercase();
  let crlf_ok = ext == "bat" || ext == "cmd";
  let mut findings = Vec::new();
  let mut add = |line: usize, what: &str| {
    findings.push(Finding {
      path: path.to_path_buf(),
      line,
      what: what.to_string(),
    });
  };
  if text.starts_with('\u{FEFF}') {
    add(1, "UTF-8 BOM");
  }
  for (i, line) in text.split('\n').enumerate() {
    for (c, what) in BANNED {
      if ext == "ftl" && path.starts_with("crates/oxnote-i18n/locales/de") && *c == '\u{201c}' {
        continue;
      }
      if line.contains(*c) {
        add(i + 1, what);
      }
    }
    if line.contains('\r') && !crlf_ok {
      add(i + 1, "CR (use LF line endings)");
    }
  }
  findings
}

#[cfg(test)]
mod tests {
  use super::*;

  fn run(name: &str, s: &str) -> Vec<Finding> {
    check(Path::new(name), s.as_bytes())
  }

  #[test]
  fn text_flags_em_dash() {
    let f = run("a.md", "a \u{2014} b");
    assert_eq!(f.len(), 1);
    assert_eq!(f[0].line, 1);
    assert!(f[0].what.contains("em dash"), "{}", f[0].what);
  }

  #[test]
  fn text_flags_curly_quotes() {
    let f = run("a.md", "ok\n\u{201C}q\u{201D} it\u{2019}s \u{2018}x\n");
    assert!(!f.is_empty());
    assert!(f.iter().all(|f| f.line == 2 && f.what.contains("curly quote")), "{f:?}");
  }

  #[test]
  fn german_quotes_only_in_the_catalog() {
    let path = "crates/oxnote-i18n/locales/de/main.ftl";
    assert!(run(path, "\u{201e}Name\u{201c}").is_empty());
    assert_eq!(run(path, "\u{2014}\r").len(), 2);
    assert_eq!(run("a.ftl", "\u{201c}").len(), 1);
  }

  #[test]
  fn text_flags_bom() {
    let f = run("a.rs", "\u{FEFF}fn main() {}\n");
    assert_eq!(f.len(), 1);
    assert_eq!(f[0].line, 1);
    assert!(f[0].what.contains("BOM"));
  }

  #[test]
  fn text_flags_crlf() {
    let f = run("a.rs", "a\nb\r\nc\n");
    assert_eq!(f.len(), 1);
    assert_eq!(f[0].line, 2);
    assert!(f[0].what.contains("CR"));
  }

  #[test]
  fn text_allows_crlf_in_bat() {
    assert!(run("run.bat", "@echo off\r\nexit\r\n").is_empty());
    assert!(run("run.CMD", "@echo off\r\n").is_empty());
  }

  #[test]
  fn text_passes_clean() {
    assert!(run("a.md", "plain \"ascii\" - text, 'quoted' and a -- dash\n").is_empty());
  }

  #[test]
  fn text_skips_non_utf8() {
    assert!(check(Path::new("a.bin"), &[0xff, 0xfe, 0x00]).is_empty());
  }
}
