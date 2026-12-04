//! Opening whatever the user points at: a OneNote file or folder (imported in memory) or an oxnote notebook folder.

use std::path::Path;

use anyhow::{Context, Result};
use oxnote_core::{AssetSource, Notebook};
use oxnote_import_one::import_path;
use oxnote_store::{FsStorage, Storage, Store, notebook_id_in};
use uuid::Uuid;

use crate::device;

pub struct Loaded {
  pub notebook: Notebook,
  pub assets: Box<dyn AssetSource>,
  pub warnings: Vec<String>,
}

/// A folder with an `oxnote.json` is an oxnote notebook.
pub fn is_store(path: &Path) -> bool {
  path.join("oxnote.json").is_file()
}

/// With `cache`, a notebook folder starts from a fitting snapshot in the snapshot cache (read only).
pub fn load(path: &Path, cache: bool) -> Result<Loaded> {
  if is_store(path) {
    let opening = || format!("opening {}", path.display());
    let storage = FsStorage::new(path);
    let notebook = notebook_id_in(&storage).with_context(opening)?;
    // reading never writes, so no device id is needed
    return match device::snapshot_dir(notebook).filter(|_| cache) {
      Some(dir) => Ok(loaded(
        Store::open_with_cache(storage, FsStorage::new(dir), Uuid::nil()).with_context(opening)?,
      )),
      None => Ok(loaded(Store::open(storage, Uuid::nil()).with_context(opening)?)),
    };
  }
  let import = import_path(path).with_context(|| format!("importing {}", path.display()))?;
  Ok(Loaded {
    notebook: import.notebook,
    warnings: import.warnings.iter().map(ToString::to_string).collect(),
    assets: Box::new(import.assets),
  })
}

fn loaded<C: Storage + 'static>(store: Store<FsStorage, C>) -> Loaded {
  Loaded {
    notebook: store.notebook(),
    warnings: store.warnings().iter().map(ToString::to_string).collect(),
    assets: Box::new(store),
  }
}
