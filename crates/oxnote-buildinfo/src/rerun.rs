//! Source paths whose changes rerun the build script, so an unstaged edit after a clean build shows `-dirty`.
//! Shared by `build.rs` (through `#[path]`) and the crate's tests.

use std::path::{Path, PathBuf};

/// Directories and files under the checkout root `root` that go into a build. Cargo scans a directory recursively
/// by mtime. `web/` is listed entry by entry to leave out build output (`pkg`) and `node_modules`.
pub fn source_paths(root: &Path) -> Vec<PathBuf> {
  let mut paths: Vec<PathBuf> = ["crates", "xtask", "Cargo.toml", "Cargo.lock"]
    .iter()
    .map(|p| root.join(p))
    .filter(|p| p.exists())
    .collect();
  web_paths(&root.join("web"), &mut paths);
  paths
}

const SKIPPED: [&str; 2] = ["pkg", "node_modules"];

fn web_paths(dir: &Path, out: &mut Vec<PathBuf>) {
  let Ok(entries) = std::fs::read_dir(dir) else {
    return;
  };
  let mut entries: Vec<_> = entries.filter_map(|e| e.ok()).collect();
  entries.sort_by_key(|e| e.file_name());
  for entry in entries {
    let path = entry.path();
    if SKIPPED.iter().any(|s| entry.file_name() == *s) {
      continue;
    }
    if path.is_dir() {
      web_paths(&path, out);
    } else {
      out.push(path);
    }
  }
}
