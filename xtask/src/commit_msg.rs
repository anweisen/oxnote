use std::path::Path;
use std::process::Command;

const TYPES: &[&str] = &[
  "feat", "fix", "docs", "style", "refactor", "perf", "test", "build", "ci", "chore", "revert",
];
const PASS_PREFIXES: &[&str] = &["Merge ", "fixup! ", "squash! ", "Revert \""];
const MAX_CHARS: usize = 100;

/// Checks a Conventional Commits subject line: `type(scope)?!?: subject`, a known type, a non-empty subject without
/// a trailing period, at most 100 characters. Merge, fixup, squash and revert lines git writes itself pass.
pub fn check(subject: &str) -> Result<(), String> {
  if PASS_PREFIXES.iter().any(|p| subject.starts_with(p)) {
    return Ok(());
  }
  let len = subject.chars().count();
  if len > MAX_CHARS {
    return Err(format!("subject is {len} characters, at most {MAX_CHARS}"));
  }
  let Some((head, text)) = subject.split_once(": ") else {
    return Err("expected `type(scope)?!?: subject`, e.g. `feat(store): add snapshots`".to_string());
  };
  let head = head.strip_suffix('!').unwrap_or(head);
  let ty = match head.split_once('(') {
    Some((ty, scope)) => {
      let scope = scope
        .strip_suffix(')')
        .ok_or_else(|| format!("scope in `{head}` is not closed with `)`"))?;
      if scope.is_empty() || scope.contains(['(', ')', ' ']) {
        return Err(format!("bad scope `({scope})`"));
      }
      ty
    }
    None => head,
  };
  if !TYPES.contains(&ty) {
    return Err(format!("type `{ty}` is not one of {}", TYPES.join(", ")));
  }
  let text = text.trim();
  if text.is_empty() {
    return Err("empty subject after the type".to_string());
  }
  if text.ends_with('.') {
    return Err("subject ends with a period".to_string());
  }
  Ok(())
}

/// The first line of a commit message file that is not blank or a `#` comment.
pub fn subject(message: &str) -> &str {
  message
    .lines()
    .map(str::trim_end)
    .find(|l| !l.trim().is_empty() && !l.starts_with('#'))
    .unwrap_or("")
}

/// `(short sha, message)` of every commit `git rev-list <revs>` lists in `root`, newest first. Fails when git fails,
/// so an unreadable range never passes as empty.
pub fn commits(root: &Path, revs: &[&str]) -> Result<Vec<(String, String)>, String> {
  let list = git(root, &[&["rev-list"], revs].concat())?;
  let mut out = Vec::new();
  for sha in list.split_whitespace() {
    let message = git(root, &["log", "-1", "--format=%B", sha])?;
    out.push((sha.chars().take(12).collect(), message));
  }
  Ok(out)
}

fn git(root: &Path, args: &[&str]) -> Result<String, String> {
  let out = Command::new("git")
    .args(args)
    .current_dir(root)
    .output()
    .map_err(|e| format!("cannot run git: {e}"))?;
  if !out.status.success() {
    let stderr = String::from_utf8_lossy(&out.stderr);
    return Err(format!("git {} failed: {}", args.join(" "), stderr.trim()));
  }
  Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn commit_msg_accepts() {
    for s in [
      "feat: x",
      "fix(store): y (M6-1)",
      "refactor!: z",
      "Merge branch 'a'",
      "fixup! feat: x",
      "squash! feat: x",
      "Revert \"feat: x\"",
      "build(deps): bump serde from 1.0.1 to 1.0.2",
    ] {
      assert_eq!(check(s), Ok(()), "{s}");
    }
  }

  #[test]
  fn commit_msg_rejects() {
    let long = format!("feat: {}", "a".repeat(95));
    assert_eq!(long.chars().count(), 101);
    for s in [
      "Update stuff",
      "feat:",
      "feat: ",
      "feat: x.",
      "wip: x",
      long.as_str(),
      "Feat: x",
      "feat:x",
      "",
    ] {
      assert!(check(s).is_err(), "{s:?} passed");
    }
  }

  #[test]
  fn commit_msg_allows_100_chars() {
    let s = format!("feat: {}", "a".repeat(94));
    assert_eq!(check(&s), Ok(()));
  }

  #[test]
  fn subject_skips_comments_and_blank_lines() {
    assert_eq!(subject("\n# comment\nfeat: x\n\nbody\n"), "feat: x");
    assert_eq!(subject("fix: y\r\n"), "fix: y");
  }
}
