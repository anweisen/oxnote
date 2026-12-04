//! Opening a notebook folder (`oxnote-store`) or importing OneNote files in memory.

use std::path::Path;

use anyhow::{Context, Result};
use oxnote_core::{AssetSource, Notebook};
use oxnote_store::{FsStorage, Store};
use uuid::Uuid;

pub struct Loaded {
  pub notebook: Notebook,
  /// Shared with the page-prepare worker.
  pub assets: Box<dyn AssetSource + Send + Sync>,
  pub warnings: Vec<String>,
}

/// A folder with an `oxnote.json` is an oxnote notebook.
pub fn is_store(path: &Path) -> bool {
  path.join("oxnote.json").is_file()
}

pub fn load(path: &Path) -> Result<Loaded> {
  if is_store(path) {
    // reading never writes, so no device id is needed
    let store =
      Store::open(FsStorage::new(path), Uuid::nil()).with_context(|| format!("opening {}", path.display()))?;
    return Ok(Loaded {
      notebook: store.notebook(),
      warnings: store.warnings().iter().map(ToString::to_string).collect(),
      assets: Box::new(store),
    });
  }
  let import = oxnote_import_one::import_path(path).with_context(|| format!("importing {}", path.display()))?;
  Ok(Loaded {
    notebook: import.notebook,
    warnings: import.warnings.iter().map(ToString::to_string).collect(),
    assets: Box::new(import.assets),
  })
}
