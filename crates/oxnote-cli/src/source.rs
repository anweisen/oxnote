//! Opening whatever the user points at: a OneNote file or folder (imported in memory) or an oxnote notebook folder.

use std::borrow::Cow;
use std::path::Path;

use anyhow::{Context, Result, bail};
use oxnote_core::{AssetSource, Notebook, NotebookIndex, Page, PageId};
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

/// With `cache`, a notebook folder starts from a fitting snapshot in the snapshot cache (read only).
pub fn load(path: &Path, cache: bool) -> Result<Opened> {
  if is_store(path) {
    // reading never writes, so no device id is needed
    return Ok(Opened::Store(Box::new(open_reader(path, cache, Uuid::nil())?)));
  }
  let import = import_path(path).with_context(|| format!("importing {}", path.display()))?;
  Ok(Opened::Imported(import))
}

/// The notebook folder `path` for reading as `device`, with the snapshot cache unless `cache` is false. While another
/// process writes the notebook, the cache is read but not written.
pub fn open_reader(path: &Path, cache: bool, device: Uuid) -> Result<Store<FsStorage, FsStorage>> {
  let opening = || format!("opening {}", path.display());
  let storage = FsStorage::new(path);
  let notebook = notebook_id_in(&storage).with_context(opening)?;
  let dir = device::snapshot_dir(notebook).filter(|_| cache);
  let busy = dir.as_deref().is_some_and(WriterLock::any_held_elsewhere);
  let cache = dir.map(FsStorage::new);
  match busy {
    true => Store::open_read_only(storage, cache, device),
    false => Store::open_with_optional_cache(storage, cache, device),
  }
  .with_context(opening)
}

/// The notebook folder `path` for writing as `device`, holding its [`WriterLock`] (also with `cache` false); fails
/// while another process writes as `device`.
pub fn open_writer(
  path: &Path,
  cache: bool,
  device: Uuid,
) -> Result<(Store<FsStorage, FsStorage>, Option<WriterLock>)> {
  let opening = || format!("opening {}", path.display());
  let storage = FsStorage::new(path);
  let notebook = notebook_id_in(&storage).with_context(opening)?;
  let dir = device::snapshot_dir(notebook);
  let lock = writer_lock(dir.as_deref(), device)?;
  let cache = dir.filter(|_| cache).map(FsStorage::new);
  let store = Store::open_with_optional_cache(storage, cache, device).with_context(opening)?;
  Ok((store, lock))
}

pub fn writer_lock(dir: Option<&Path>, device: Uuid) -> Result<Option<WriterLock>> {
  Ok(match dir.map(|d| WriterLock::acquire(d, device)) {
    Some(Ok(Some(lock))) => Some(lock),
    Some(Ok(None)) => bail!(
      "another oxnote process (the app or a command) is writing this notebook as this device ({device}); close it and try \
       again"
    ),
    Some(Err(e)) => {
      eprintln!("warning: cannot lock the snapshot cache folder: {e}");
      None
    }
    None => None,
  })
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
