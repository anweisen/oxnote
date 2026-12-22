//! Opening whatever the user points at: a OneNote file or folder (imported in memory) or an oxnote notebook folder.

use std::borrow::Cow;
use std::path::Path;

use anyhow::{Context, Result, bail};
use oxnote_core::{AssetSource, Notebook, NotebookId, NotebookIndex, Page, PageId};
use oxnote_import_one::{Import, import_path};
use oxnote_store::local::WriterLock;
use oxnote_store::{FsStorage, Store, notebook_id_in};
use uuid::Uuid;

use crate::device;

/// A notebook folder's store (pages read when asked for) or a OneNote import (in memory).
pub enum Opened {
  Store(Box<Store<FsStorage, FsStorage>>),
  Imported(Import),
}

/// A folder with an `oxnote.json` is an oxnote notebook.
pub fn is_store(path: &Path) -> bool {
  path.join("oxnote.json").is_file()
}

/// With `cache`, a notebook folder starts from a fitting snapshot in the snapshot cache and updates it when idle.
pub fn load(path: &Path, cache: bool) -> Result<Opened> {
  if is_store(path) {
    // A reader needs no installation id. Its own cache uses the nil device.
    return Ok(Opened::Store(Box::new(open_reader(path, cache)?)));
  }
  let import = import_path(path).with_context(|| format!("importing {}", path.display()))?;
  Ok(Opened::Imported(import))
}

/// The notebook folder `path` seen as this installation's `device`, with the snapshot cache unless `cache` is false.
/// Never writes the cache: that needs the device's writer lock, and an app starting meanwhile would open read-only.
pub fn open_as_device(path: &Path, cache: bool, device: Uuid) -> Result<Store<FsStorage, FsStorage>> {
  let opening = || format!("opening {}", path.display());
  let storage = FsStorage::new(path);
  let notebook = notebook_id_in(&storage).with_context(opening)?;
  let dir = device::snapshot_dir(notebook).filter(|_| cache);
  Store::open_read_only(storage, dir.map(FsStorage::new), device).with_context(opening)
}

/// The notebook folder `path` for reading, with the snapshot cache of the nil device unless `cache` is false. While
/// another process writes the notebook, the cache is read but not written.
fn open_reader(path: &Path, cache: bool) -> Result<Store<FsStorage, FsStorage>> {
  let device = Uuid::nil();
  let opening = || format!("opening {}", path.display());
  let storage = FsStorage::new(path);
  let notebook = notebook_id_in(&storage).with_context(opening)?;
  let dir = device::snapshot_dir(notebook).filter(|_| cache);
  let Some(dir) = dir else {
    return Store::open_with_optional_cache(storage, None, device).with_context(opening);
  };
  let cache = Some(FsStorage::new(&dir));
  if WriterLock::any_held_elsewhere(&dir) {
    return Store::open_read_only(storage, cache, device).with_context(opening);
  }
  let Ok(Some(_lock)) = WriterLock::try_acquire(&dir, device) else {
    return Store::open_read_only(storage, cache, device).with_context(opening);
  };
  let mut store = Store::open_with_optional_cache(storage, cache, device).with_context(opening)?;
  if store.needs_snapshot()
    && let Err(e) = store.write_snapshot()
  {
    eprintln!("warning: writing the snapshot cache: {e}");
  }
  Ok(store)
}

/// The notebook folder `path` for writing as `device`, holding its [`WriterLock`] (also with `cache` false); fails
/// while another process writes as `device`.
pub fn open_writer(path: &Path, cache: bool, device: Uuid) -> Result<(Store<FsStorage, FsStorage>, WriterLock)> {
  let opening = || format!("opening {}", path.display());
  let storage = FsStorage::new(path);
  let notebook = notebook_id_in(&storage).with_context(opening)?;
  let (cache, lock) = writer_cache(notebook, cache, device)?;
  let store = Store::open_with_optional_cache(storage, cache, device).with_context(opening)?;
  Ok((store, lock))
}

/// Even with snapshots disabled, take the same lock as the desktop before writing to the device log.
pub fn writer_cache(notebook: NotebookId, cache: bool, device: Uuid) -> Result<(Option<FsStorage>, WriterLock)> {
  let dir = device::snapshot_dir(notebook);
  let lock_dir = dir
    .clone()
    .unwrap_or_else(|| oxnote_store::local::no_cache_lock_dir(notebook));
  let Some(lock) = WriterLock::acquire(&lock_dir, device).with_context(|| {
    format!(
      "cannot acquire writer lock for device {device} in {}",
      lock_dir.display()
    )
  })?
  else {
    bail!(
      "another oxnote process (the app or a command) is writing this notebook as this device ({device}); close it and try \
       again"
    );
  };
  Ok((dir.filter(|_| cache).map(FsStorage::new), lock))
}

impl Opened {
  pub fn warnings(&self) -> Vec<String> {
    match self {
      Opened::Store(s) => s.warnings().iter().map(ToString::to_string).collect(),
      Opened::Imported(i) => i.warnings.iter().map(ToString::to_string).collect(),
    }
  }

  /// The tree with page summaries; a store reads no page for it.
  pub fn index(&self) -> NotebookIndex {
    match self {
      Opened::Store(s) => s.index(),
      Opened::Imported(i) => i.notebook.index(),
    }
  }

  /// One page with its blocks; a store reads only that page.
  pub fn page(&mut self, id: PageId) -> Result<Option<Page>> {
    Ok(match self {
      Opened::Store(s) => s.page(id)?,
      Opened::Imported(i) => i.notebook.pages().find(|p| p.id == id).cloned(),
    })
  }

  /// The whole notebook, every page read (exports), and its assets.
  pub fn notebook(&mut self) -> Result<(Cow<'_, Notebook>, &dyn AssetSource)> {
    Ok(match self {
      Opened::Store(s) => {
        let notebook = s.materialize()?;
        (Cow::Owned(notebook), &**s)
      }
      Opened::Imported(i) => (Cow::Borrowed(&i.notebook), &i.assets),
    })
  }

  pub fn assets(&self) -> &dyn AssetSource {
    match self {
      Opened::Store(s) => s.as_ref(),
      Opened::Imported(i) => &i.assets,
    }
  }
}
