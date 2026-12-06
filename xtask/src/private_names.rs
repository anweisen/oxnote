use std::path::{Path, PathBuf};

use crate::Finding;

pub const ENV: &str = "OXNOTE_PRIVATE_NAMES";
pub const FILE: &str = ".private-names";

/// Patterns from env `OXNOTE_PRIVATE_NAMES` if it has any, else from the gitignored `.private-names` at `root`.
pub fn load(root: &Path) -> Vec<String> {
  let from_env = std::env::var(ENV).map(|v| parse(&v)).unwrap_or_default();
  if !from_env.is_empty() {
    return from_env;
  }
  std::fs::read_to_string(root.join(FILE))
    .map(|v| parse(&v))
    .unwrap_or_default()
}

/// One lower-cased substring per line; `#` comments and blank lines are ignored.
pub fn parse(text: &str) -> Vec<String> {
  text
    .lines()
    .map(str::trim)
    .filter(|l| !l.is_empty() && !l.starts_with('#'))
    .map(str::to_lowercase)
    .collect()
}

/// Case-insensitive substring hits in the path (line 0) and in each line. Findings name the pattern by number only
/// and mask it in the path, because CI logs are public.
pub fn check(path: &Path, bytes: &[u8], patterns: &[String]) -> Vec<Finding> {
  let mut findings = Vec::new();
  let shown = path.to_string_lossy().into_owned();
  let lower_path = shown.to_lowercase();
  let mut masked = shown.clone();
  let mut path_hits = Vec::new();
  for (n, p) in patterns.iter().enumerate() {
    if lower_path.contains(p.as_str()) {
      path_hits.push(n + 1);
      masked = mask(&masked, p);
    }
  }
  for n in path_hits {
    findings.push(Finding {
      path: PathBuf::from(&masked),
      line: 0,
      what: format!("private name in path (pattern #{n})"),
    });
  }
  let text = String::from_utf8_lossy(bytes);
  for (i, line) in text.lines().enumerate() {
    let lower = line.to_lowercase();
    for (n, p) in patterns.iter().enumerate() {
      if lower.contains(p.as_str()) {
        findings.push(Finding {
          path: PathBuf::from(&masked),
          line: i + 1,
          what: format!("private name (pattern #{})", n + 1),
        });
      }
    }
  }
  findings
}

fn mask(s: &str, pattern: &str) -> String {
  let lower = s.to_lowercase();
  if lower.len() != s.len() {
    return "<path hidden>".to_string();
  }
  let mut out = s.to_string();
  let mut from = 0;
  while let Some(at) = lower[from..].find(pattern) {
    let start = from + at;
    let end = start + pattern.len();
    if !s.is_char_boundary(start) || !s.is_char_boundary(end) {
      return "<path hidden>".to_string();
    }
    out.replace_range(start..end, &"*".repeat(pattern.len()));
    from = end;
  }
  out
}

#[cfg(test)]
mod tests {
  use super::*;

  fn pats(p: &[&str]) -> Vec<String> {
    parse(&p.join("\n"))
  }

  #[test]
  fn private_names_case_insensitive() {
    let f = check(Path::new("a.md"), b"nothing\nthe SeCrEt word\n", &pats(&["secret"]));
    assert_eq!(f.len(), 1);
    assert_eq!(f[0].line, 2);
  }

  #[test]
  fn private_names_never_prints_pattern() {
    let f = check(Path::new("a.md"), b"Hidden\n", &pats(&["hidden"]));
    assert_eq!(f.len(), 1);
    assert_eq!(f[0].what, "private name (pattern #1)");
    assert!(!f[0].to_string().to_lowercase().contains("hidden"));
  }

  #[test]
  fn private_names_skips_comments_and_blank() {
    let p = parse("# a comment\n\n  alpha  \n   \n#beta\nGamma\n");
    assert_eq!(p, vec!["alpha".to_string(), "gamma".to_string()]);
    let f = check(Path::new("a.md"), b"x\ngamma\n", &p);
    assert_eq!(f[0].what, "private name (pattern #2)");
  }

  #[test]
  fn private_names_matches_path() {
    let f = check(Path::new("docs/Secret-notes.md"), b"clean\n", &pats(&["secret"]));
    assert_eq!(f.len(), 1);
    assert_eq!(f[0].line, 0);
    let shown = f[0].to_string().to_lowercase();
    assert!(!shown.contains("secret"), "{shown}");
    assert!(shown.contains("private name in path (pattern #1)"), "{shown}");
  }

  #[test]
  fn private_names_no_patterns_no_findings() {
    assert!(check(Path::new("a.md"), b"anything\n", &[]).is_empty());
  }
}
