use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::Finding;

const BINARY_EXTENSIONS: &[&str] = &[
  "png", "pdf", "one", "onepkg", "onetoc2", "onebin", "ico", "ttf", "otf", "woff2", "zip",
];

/// Tracked text files with their content, plus what could not be read.
#[derive(Debug, Default)]
pub struct TextFiles {
  pub files: Vec<(PathBuf, Vec<u8>)>,
  /// Tracked files that exist but cannot be read; the checks report them as findings.
  pub unreadable: Vec<Finding>,
  /// Tracked files deleted from the work tree; skipped with a note.
  pub missing: Vec<PathBuf>,
}

/// Every tracked path (relative to `root`), as `git ls-files` lists it. Fails when git cannot run, git fails or
/// nothing is tracked, so a check never passes without having looked at anything.
pub fn tracked_files(root: &Path) -> Result<Vec<PathBuf>, String> {
  let out = Command::new("git")
    .args(["ls-files", "-z"])
    .current_dir(root)
    .output()
    .map_err(|e| format!("cannot run git ls-files in {}: {e}", root.display()))?;
  if !out.status.success() {
    let stderr = String::from_utf8_lossy(&out.stderr);
    return Err(format!("git ls-files failed in {}: {}", root.display(), stderr.trim()));
  }
  let files: Vec<PathBuf> = out
    .stdout
    .split(|&b| b == 0)
    .filter(|p| !p.is_empty())
    .map(|p| PathBuf::from(String::from_utf8_lossy(p).into_owned()))
    .collect();
  if files.is_empty() {
    return Err(format!("git ls-files lists no files in {}", root.display()));
  }
  Ok(files)
}

/// Tracked files (relative to `root`) that the text and private-name checks read: `git ls-files` minus `testdata/`,
/// binary extensions and files with a NUL byte in their first 8 KB.
pub fn tracked_text_files(root: &Path) -> Result<TextFiles, String> {
  let mut out = TextFiles::default();
  for path in tracked_files(root)? {
    if path.starts_with("testdata") || has_binary_extension(&path) {
      continue;
    }
    match std::fs::read(root.join(&path)) {
      Ok(bytes) if is_text(&path, &bytes) => out.files.push((path, bytes)),
      Ok(_) => {}
      Err(e) if e.kind() == ErrorKind::NotFound => out.missing.push(path),
      Err(e) => out.unreadable.push(Finding {
        path,
        line: 0,
        what: format!("cannot read tracked file: {e}"),
      }),
    }
  }
  Ok(out)
}

fn has_binary_extension(path: &Path) -> bool {
  let ext = path
    .extension()
    .and_then(|e| e.to_str())
    .unwrap_or("")
    .to_ascii_lowercase();
  BINARY_EXTENSIONS.contains(&ext.as_str())
}

pub fn is_text(path: &Path, bytes: &[u8]) -> bool {
  !has_binary_extension(path) && !bytes.iter().take(8192).any(|&b| b == 0)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn binary_extension_is_skipped() {
    assert!(!is_text(Path::new("a/B.PNG"), b"plain"));
    assert!(!is_text(Path::new("x.onetoc2"), b"plain"));
  }

  #[test]
  fn nul_byte_is_skipped() {
    assert!(!is_text(Path::new("x.dat"), b"ab\0cd"));
  }

  #[test]
  fn plain_text_is_kept() {
    assert!(is_text(Path::new("x.rs"), b"fn main() {}\n"));
  }
}
