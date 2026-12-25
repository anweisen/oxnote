//! Opening whatever the user points at: a OneNote file or folder (imported in memory) or an oxnote notebook folder.

use std::borrow::Cow;
use std::path::Path;

use anyhow::{Context, Result, bail};
use oxnote_core::{AssetSource, Notebook, NotebookId, NotebookIndex, Page, PageId};
use oxnote_import_one::{Import, ImportOptions, import_path_with_options};
use oxnote_store::local::{LocalInstallation, WriterLock};
use oxnote_store::{FsStorage, Storage, Store, notebook_id_in};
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
  load_with_options(path, cache, &ImportOptions::default())
}

/// Like [`load`], forwarding [`ImportOptions`] when reading a OneNote source.
pub fn load_with_options(path: &Path, cache: bool, options: &ImportOptions) -> Result<Opened> {
  if is_store(path) {
    if options.backup_date.is_some() {
      bail!("--backup-date only applies to OneNote backup folders");
    }
    // A reader needs no installation id. Its own cache uses the nil device.
    return Ok(Opened::Store(Box::new(open_reader(path, cache)?)));
  }
  let import = import_path_with_options(path, options).with_context(|| format!("importing {}", path.display()))?;
  Ok(Opened::Imported(import))
}

/// The notebook folder `path` seen as this installation, with the snapshot cache unless `cache` is false. Never writes
/// the cache: that needs the device's writer lock, and an app starting meanwhile would open read-only.
pub fn open_as_installed(path: &Path, cache: bool) -> Result<Store<FsStorage, FsStorage>> {
  let opening = || format!("opening {}", path.display());
  let storage = FsStorage::new(path);
  let notebook = notebook_id_in(&storage).with_context(opening)?;
  let dir = device::snapshot_dir(notebook).filter(|_| cache);
  let cache = dir.map(FsStorage::new);
  match LocalInstallation::new() {
    Ok(installation) => Store::open_read_only_as(storage, cache, installation),
    Err(_) => Store::open_read_only(storage, cache, Uuid::nil()),
  }
  .with_context(opening)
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

/// Who a command writes as.
pub enum Writer {
  /// This installation, under the device id it chose for the notebook. Its lock is in the store.
  Installed(LocalInstallation),
  /// `--device`: nothing is remembered about it.
  Device(Uuid),
}

impl Writer {
  /// `--device` if given and not the installation's own id, whose log has to be followed.
  pub fn new(flag: Option<Uuid>) -> Result<Self> {
    let installation = LocalInstallation::new();
    match (flag, installation) {
      (Some(id), Ok(i)) if oxnote_store::Installation::device(&i) == Some(id) => Ok(Self::Installed(i)),
      (Some(id), _) => Ok(Self::Device(id)),
      (None, Ok(i)) => Ok(Self::Installed(i)),
      (None, Err(e)) => Err(e).context("no place for the device id (set HOME, or pass --device <uuid>)"),
    }
  }
}

/// The notebook folder `path` for writing as `writer`, holding its [`WriterLock`] (also with `cache` false); fails
/// while another process has it. Call [`Store::end_session`] after the last edit.
pub fn open_writer(
  path: &Path,
  cache: bool,
  writer: Writer,
) -> Result<(Store<FsStorage, FsStorage>, Option<WriterLock>)> {
  let opening = || format!("opening {}", path.display());
  let storage = FsStorage::new(path);
  let notebook = notebook_id_in(&storage).with_context(opening)?;
  let snapshots = snapshots(notebook, cache);
  match writer {
    Writer::Installed(installation) => {
      let store = Store::open_as(storage, snapshots, installation).with_context(opening)?;
      check_lock(&store)?;
      Ok((store, None))
    }
    Writer::Device(device) => {
      let lock = lock_device(notebook, device)?;
      let store = Store::open_with_optional_cache(storage, snapshots, device).with_context(opening)?;
      Ok((store, Some(lock)))
    }
  }
}

/// A new notebook in `storage`, as [`open_writer`].
pub fn create(
  storage: FsStorage,
  notebook: NotebookId,
  writer: Writer,
) -> Result<(Store<FsStorage>, Option<WriterLock>)> {
  let creating = || "creating the notebook";
  match writer {
    Writer::Installed(installation) => {
      let store = Store::create_as(storage, notebook, installation).with_context(creating)?;
      check_lock(&store)?;
      Ok((store, None))
    }
    Writer::Device(device) => {
      let lock = lock_device(notebook, device)?;
      Ok((
        Store::create(storage, notebook, device).with_context(creating)?,
        Some(lock),
      ))
    }
  }
}

pub fn snapshots(notebook: NotebookId, cache: bool) -> Option<FsStorage> {
  device::snapshot_dir(notebook).filter(|_| cache).map(FsStorage::new)
}

/// A store for writing opens read-only if it did not get the writer lock.
fn check_lock<S: Storage, C: Storage>(store: &Store<S, C>) -> Result<()> {
  if !store.is_read_only() {
    return Ok(());
  }
  match store.warnings().iter().find(|w| w.path == "writer lock") {
    Some(problem) => bail!("{problem}"),
    None => bail!(busy(store.device())),
  }
}

fn busy(device: Uuid) -> String {
  format!(
    "another oxnote process (the app or a command) is writing this notebook as this device ({device}); close it and \
     try again"
  )
}

/// Even with snapshots disabled, take the same lock as the desktop before writing to the device log.
fn lock_device(notebook: NotebookId, device: Uuid) -> Result<WriterLock> {
  let dir = device::snapshot_dir(notebook).unwrap_or_else(|| oxnote_store::local::no_cache_lock_dir(notebook));
  let lock = WriterLock::acquire(&dir, device)
    .with_context(|| format!("cannot acquire writer lock for device {device} in {}", dir.display()))?;
  lock.with_context(|| busy(device))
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
