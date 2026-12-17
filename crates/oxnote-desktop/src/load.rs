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
    let mut store = Store::open(FsStorage::new(path), device).with_context(|| format!("opening {}", path.display()))?;
    let loaded = Loaded {
      notebook: store.materialize()?,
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

/// Notebook loads on the background thread, tagged so only the newest one is applied: a load started earlier (the
/// start-up `PATH`, an earlier open) that finishes later is dropped.
#[derive(Default)]
pub struct Loads {
  started: u64,
  current: Option<(u64, PathBuf)>,
}

impl Loads {
  /// A load of `path` starts; returns its tag.
  pub fn start(&mut self, path: PathBuf) -> u64 {
    self.started += 1;
    self.current = Some((self.started, path));
    self.started
  }

  /// The load tagged `id` finished: true if it is the newest one (apply it), false if it is stale (drop it).
  pub fn finish(&mut self, id: u64) -> bool {
    if self.current.as_ref().is_some_and(|(c, _)| *c == id) {
      self.current = None;
      return true;
    }
    false
  }

  /// The path of the load in flight.
  pub fn path(&self) -> Option<&Path> {
    self.current.as_ref().map(|(_, p)| p.as_path())
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn only_the_newest_load_applies() {
    let mut loads = Loads::default();
    assert_eq!(loads.path(), None);
    let first = loads.start("a.oxnote".into());
    let second = loads.start("b.oxnote".into());
    assert_eq!(loads.path(), Some(Path::new("b.oxnote")));
    assert!(!loads.finish(first), "the older load finishing first is stale");
    assert_eq!(
      loads.path(),
      Some(Path::new("b.oxnote")),
      "still busy with the newer load"
    );
    assert!(loads.finish(second));
    assert_eq!(loads.path(), None);
    assert!(!loads.finish(second), "a finished load does not finish twice");
  }

  #[test]
  fn an_older_load_finishing_last_is_dropped() {
    let mut loads = Loads::default();
    let first = loads.start("a.oxnote".into());
    let second = loads.start("b.oxnote".into());
    assert!(loads.finish(second));
    assert!(!loads.finish(first));
    assert_eq!(loads.path(), None);
  }
}
