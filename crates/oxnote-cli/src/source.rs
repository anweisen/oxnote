//! Opening whatever the user points at: a OneNote file or folder (imported in memory) or an oxnote notebook folder.

use std::path::Path;

use anyhow::{Context, Result};
use oxnote_core::{AssetSource, Notebook};
use oxnote_import_one::import_path;
use oxnote_store::{FsStorage, Store};
use uuid::Uuid;

pub struct Loaded {
  pub notebook: Notebook,
  pub assets: Box<dyn AssetSource>,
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
  let import = import_path(path).with_context(|| format!("importing {}", path.display()))?;
  Ok(Loaded {
    notebook: import.notebook,
    warnings: import.warnings.iter().map(ToString::to_string).collect(),
    assets: Box::new(import.assets),
  })
}
