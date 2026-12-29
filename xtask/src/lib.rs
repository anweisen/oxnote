//! The repository gate behind `cargo xtask`; see `docs/superpowers/specs/2026-12-06-m11-tooling-design.md`.

pub mod commit_msg;
pub mod files;
pub mod i18n;
pub mod layers;
pub mod pins;
pub mod private_names;
pub mod spell;
pub mod text;

use std::fmt;
use std::path::PathBuf;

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
