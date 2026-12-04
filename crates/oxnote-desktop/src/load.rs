//! Opening a notebook folder (`oxnote-store`) or importing OneNote files in memory.

use std::borrow::Cow;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use oxnote_core::{AssetSource, ContentHash, Notebook};
use oxnote_editor::Editor;
use oxnote_store::{FsStorage, Store, asset_path};

pub type NotebookEditor = Editor<FsStorage>;

pub struct Loaded {
  pub notebook: Notebook,
  /// Shared with the page-prepare worker.
  pub assets: Box<dyn AssetSource + Send + Sync>,
  pub warnings: Vec<String>,
}

/// Asset bytes straight from a notebook folder. Assets are immutable files named by their hash, so this reader can
/// run beside the editor's store; a file that is missing or does not match its hash (still syncing) is skipped.
struct FolderAssets(PathBuf);

impl AssetSource for FolderAssets {
  fn asset_bytes(&self, hash: &ContentHash) -> Option<Cow<'_, [u8]>> {
    let bytes = std::fs::read(self.0.join(asset_path(hash))).ok()?;
    (ContentHash::of(&bytes) == *hash).then_some(Cow::Owned(bytes))
  }
}

/// A folder with an `oxnote.json` is an oxnote notebook.
pub fn is_store(path: &Path) -> bool {
  path.join("oxnote.json").is_file()
}

/// Opens `path` with an editor: writable for a notebook folder (as this installation's device), read-only for
/// OneNote files, which are imported in memory.
pub fn load(path: &Path) -> Result<(Loaded, NotebookEditor)> {
  if is_store(path) {
    let device = oxnote_store::local::device_id().context("reading or creating this device's id")?;
    let store = Store::open(FsStorage::new(path), device).with_context(|| format!("opening {}", path.display()))?;
    let loaded = Loaded {
      notebook: store.notebook(),
      warnings: store.warnings().iter().map(ToString::to_string).collect(),
      assets: Box::new(FolderAssets(path.to_path_buf())),
    };
    return Ok((loaded, Editor::new(store)));
  }
  let import = oxnote_import_one::import_path(path).with_context(|| format!("importing {}", path.display()))?;
  let editor = Editor::without_store(&import.notebook);
  let loaded = Loaded {
    notebook: import.notebook,
    warnings: import.warnings.iter().map(ToString::to_string).collect(),
    assets: Box::new(import.assets),
  };
  Ok((loaded, editor))
}
