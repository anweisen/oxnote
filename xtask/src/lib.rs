//! The repository gate behind `cargo xtask`; see `docs/superpowers/specs/2026-12-06-m11-tooling-design.md`.

pub mod affected;
pub mod clicks;
pub mod commit_msg;
pub mod files;
pub mod i18n;
pub mod layers;
pub mod pins;
pub mod private_names;
pub mod spell;
pub mod text;
pub mod values;

use std::fmt;
use std::path::{Path, PathBuf};

/// One problem in one file. `line` is 1-based; 0 means the file path itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
  pub path: PathBuf,
  pub line: usize,
  pub what: String,
}

impl fmt::Display for Finding {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "{}:{}: {}", self.path.display(), self.line, self.what)
  }
}

/// The names of what is in `dir`, sorted; a folder that cannot be read counts as one.
pub fn left_behind(dir: &Path) -> Vec<String> {
  let Ok(entries) = std::fs::read_dir(dir) else {
    return vec![dir.display().to_string()];
  };
  let mut names: Vec<_> = entries
    .flatten()
    .map(|e| e.file_name().to_string_lossy().into_owned())
    .collect();
  names.sort();
  names
}
