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

/// One line per problem in `messages` (`(short sha, message)`; an empty sha is the hook's message file, checked raw,
/// `#` lines included). When a message holds a private name, nothing from it is quoted: a subject error is a fixed
/// line and the hit is `commit <sha>: private name (pattern #N)`, because CI logs are public.
pub fn problems(messages: &[(String, String)], patterns: &[String]) -> Vec<String> {
  let mut out = Vec::new();
  for (sha, message) in messages {
    let at = if sha.is_empty() {
      "commit message".to_string()
    } else {
      format!("commit {sha}")
    };
    let lower = message.to_lowercase();
    let hits: Vec<usize> = patterns
      .iter()
      .enumerate()
      .filter(|(_, p)| lower.contains(p.as_str()))
      .map(|(n, _)| n + 1)
      .collect();
    let subject = subject(message);
    if let Err(e) = check(subject) {
      if hits.is_empty() {
        out.push(format!("{at}: {e}: {subject:?}"));
      } else {
        out.push(format!("{at}: subject does not match `type(scope)?!?: subject`"));
      }
    }
    out.extend(hits.iter().map(|n| format!("{at}: private name (pattern #{n})")));
  }
  out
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

  #[test]
  fn problems_report_private_names_by_number_only() {
    let patterns = vec!["zebracorn".to_string(), "other".to_string()];
    let messages = vec![
      ("abc123".to_string(), "feat: add ZebraCorn notes\n\nbody\n".to_string()),
      ("def456".to_string(), "fix: fine\n".to_string()),
      (String::new(), "Zebracorn stuff\n".to_string()),
    ];
    let got = problems(&messages, &patterns);
    assert_eq!(got[0], "commit abc123: private name (pattern #1)");
    assert_eq!(
      got[1],
      "commit message: subject does not match `type(scope)?!?: subject`"
    );
    assert_eq!(got[2], "commit message: private name (pattern #1)");
    assert_eq!(got.len(), 3);
    assert!(got.iter().all(|l| !l.to_lowercase().contains("zebracorn")), "{got:?}");
  }

  #[test]
  fn problems_without_patterns_check_subjects_only() {
    let got = problems(&[("a1".to_string(), "Update stuff\n".to_string())], &[]);
    assert_eq!(got.len(), 1);
    assert!(
      got[0].starts_with("commit a1: ") && got[0].ends_with(": \"Update stuff\""),
      "{got:?}"
    );
  }

  #[test]
  fn problems_never_quote_a_message_with_a_private_name() {
    let patterns = vec!["zebracorn".to_string()];
    for sha in ["abc123", ""] {
      for message in ["zebracorn: notes\n", "feat(zebracorn notes): x\n", "Zebracorn.\n"] {
        let got = problems(&[(sha.to_string(), message.to_string())], &patterns);
        let at = if sha.is_empty() {
          "commit message".to_string()
        } else {
          format!("commit {sha}")
        };
        assert_eq!(
          got,
          vec![
            format!("{at}: subject does not match `type(scope)?!?: subject`"),
            format!("{at}: private name (pattern #1)"),
          ],
          "{message:?}"
        );
      }
    }
  }

  #[test]
  fn problems_check_comment_lines_for_private_names() {
    let got = problems(
      &[(String::new(), "feat: x\n# zebracorn\n".to_string())],
      &["zebracorn".to_string()],
    );
    assert_eq!(got, vec!["commit message: private name (pattern #1)".to_string()]);
  }
}
