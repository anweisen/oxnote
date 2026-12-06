use std::path::{Path, PathBuf};
use std::process::Command;

const BINARY_EXTENSIONS: &[&str] = &[
  "png", "pdf", "one", "onepkg", "onetoc2", "onebin", "ico", "ttf", "otf", "woff2", "zip",
];

/// Every tracked path (relative to `root`), as `git ls-files` lists it.
pub fn tracked_files(root: &Path) -> Vec<PathBuf> {
  let out = match Command::new("git").args(["ls-files", "-z"]).current_dir(root).output() {
    Ok(out) if out.status.success() => out.stdout,
    _ => return Vec::new(),
  };
  out
    .split(|&b| b == 0)
    .filter(|p| !p.is_empty())
    .map(|p| PathBuf::from(String::from_utf8_lossy(p).into_owned()))
    .collect()
}

/// Tracked files (relative to `root`) that the text and private-name checks read: `git ls-files` minus `testdata/`,
/// binary extensions and files with a NUL byte in their first 8 KB. Files missing from the work tree are skipped.
pub fn tracked_text_files(root: &Path) -> Vec<PathBuf> {
  tracked_files(root)
    .into_iter()
    .filter(|p| !p.starts_with("testdata"))
    .filter(|p| std::fs::read(root.join(p)).is_ok_and(|bytes| is_text(p, &bytes)))
    .collect()
}

pub fn is_text(path: &Path, bytes: &[u8]) -> bool {
  let ext = path
    .extension()
    .and_then(|e| e.to_str())
    .unwrap_or("")
    .to_ascii_lowercase();
  if BINARY_EXTENSIONS.contains(&ext.as_str()) {
    return false;
  }
  !bytes.iter().take(8192).any(|&b| b == 0)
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
