//! Opening what the browser hands over (every file of a picked folder, or single files) and the page tree. No
//! browser APIs here, so it is tested natively.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io;

use oxnote_core::{
  AssetSource, BlockId, Color, ContentHash, IndexEntry, NotebookId, NotebookIndex, PageId, Point, SectionGroupId,
  SectionId,
};
use oxnote_editor::{Editor, EditorError, PdfInsert, PdfInserted, TreeEdit, UndoBatch};
use oxnote_i18n::{Lang, format, msg};
use oxnote_import_one::MemoryFiles;
use oxnote_store::{
  FileStat, Installation, MemoryInstallation, MemoryStorage, Storage, Store, SyncStatus, Unreadable, asset_path,
  notebook_id_in,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::said::{Reason, Why, said};

/// Bytes of assets read on demand that stay in memory; the least recently read beyond it are dropped (and read again
/// when needed).
pub const DEFAULT_WEB_ASSET_BYTES: u64 = 32 * 1024 * 1024;

/// The picked files in memory, plus the ones the browser could not read (a cloud file not downloaded): those fail as
/// they would on a file system, so the store skips them, reports them and pauses edits if one is this device's log.
/// Assets may be listed by size only ([`PageStorage::add_asset_meta`]): their bytes come when the page needs them
/// ([`PageStorage::provide_asset`]).
#[derive(Clone, Debug)]
pub struct PageStorage {
  files: MemoryStorage,
  unreadable: BTreeMap<String, Reason>,
  /// Assets listed with their size, read on demand.
  asset_sizes: HashMap<String, u64>,
  /// Assets read on demand that are in `files`, least recently read first.
  clean: RefCell<VecDeque<String>>,
  clean_bytes: u64,
  asset_budget: u64,
  /// Assets a decode still waits for, with how many: never dropped until it has them.
  pinned: HashMap<String, u32>,
}

impl Default for PageStorage {
  fn default() -> Self {
    Self {
      files: MemoryStorage::default(),
      unreadable: BTreeMap::new(),
      asset_sizes: HashMap::new(),
      clean: RefCell::default(),
      clean_bytes: 0,
      asset_budget: DEFAULT_WEB_ASSET_BYTES,
      pinned: HashMap::new(),
    }
  }
}

/// One version of a file: neither if there is none.
#[derive(Debug, Default)]
struct FileSide {
  bytes: Option<Vec<u8>>,
  error: Option<Reason>,
}

impl PageStorage {
  /// All readable files in memory with their contents, sorted by path (assets read on demand only while kept).
  pub fn files(&self) -> &BTreeMap<String, Vec<u8>> {
    self.files.files()
  }

  /// Files the browser could not read and why, by path.
  pub fn unreadable(&self) -> &BTreeMap<String, Reason> {
    &self.unreadable
  }

  /// Lists asset `path` with its `size` without its bytes: it counts as present for sync status and drawing.
  pub fn add_asset_meta(&mut self, path: &str, size: u64) {
    self.asset_sizes.insert(path.to_string(), size);
  }

  /// Whether `path` was listed by [`PageStorage::add_asset_meta`] (and not written since).
  pub fn has_asset_meta(&self, path: &str) -> bool {
    self.asset_sizes.contains_key(path)
  }

  /// Whether `path` is listed and readable but its bytes are not in memory: they can be asked for.
  pub fn is_pending(&self, path: &str) -> bool {
    self.has_asset_meta(path) && !self.unreadable.contains_key(path) && !self.files().contains_key(path)
  }

  /// The bytes of a listed asset, read on demand; false (and ignored) for a path not listed or written here since.
  /// Kept as read-only: beyond [`DEFAULT_WEB_ASSET_BYTES`] the least recently read go again.
  pub fn provide_asset(&mut self, path: &str, bytes: Vec<u8>) -> bool {
    if !self.has_asset_meta(path) {
      return false;
    }
    self.drop_clean(path);
    self.clean_bytes += bytes.len() as u64;
    self.files.put(path, bytes);
    self.clean.get_mut().push_back(path.to_string());
    self.shrink();
    true
  }

  /// Keeps listed asset `path` in memory once read, until as many [`PageStorage::unpin`] calls; false if it is not
  /// listed.
  pub fn pin(&mut self, path: &str) -> bool {
    if !self.has_asset_meta(path) {
      return false;
    }
    *self.pinned.entry(path.to_string()).or_default() += 1;
    true
  }

  /// Ends one [`PageStorage::pin`] of `path`.
  pub fn unpin(&mut self, path: &str) {
    if let Some(n) = self.pinned.get_mut(path) {
      *n -= 1;
      if *n == 0 {
        self.pinned.remove(path);
        self.shrink();
      }
    }
  }

  /// Drops the least recently read assets that are not pinned while over the budget; the newest always stays.
  fn shrink(&mut self) {
    let clean = self.clean.get_mut();
    let mut i = 0;
    while self.clean_bytes > self.asset_budget && i + 1 < clean.len() {
      if self.pinned.contains_key(&clean[i]) {
        i += 1;
        continue;
      }
      let Some(old) = clean.remove(i) else { break };
      self.clean_bytes -= self.files.files().get(&old).map_or(0, |b| b.len() as u64);
      self.files.delete(&old);
    }
  }

  /// Bytes of assets read on demand that are in memory now.
  pub fn lazy_bytes(&self) -> u64 {
    self.clean_bytes
  }

  /// The browser could not read `path`: it fails from now on.
  pub fn mark_unreadable(&mut self, path: &str, reason: impl Into<Reason>) {
    self.drop_clean(path);
    self.files.delete(path);
    self.unreadable.insert(path.to_string(), reason.into());
  }

  /// Exchanges the log file `path` with `side`: a second time puts back what was there.
  fn swap(&mut self, path: &str, side: &mut FileSide) {
    let there = FileSide {
      bytes: self.files.delete(path),
      error: self.unreadable.remove(path),
    };
    let FileSide { bytes, error } = std::mem::replace(side, there);
    if let Some(bytes) = bytes {
      self.files.put(path, bytes);
    }
    if let Some(error) = error {
      self.unreadable.insert(path.to_string(), error);
    }
  }

  fn drop_clean(&mut self, path: &str) {
    let clean = self.clean.get_mut();
    if let Some(i) = clean.iter().position(|p| p == path) {
      clean.remove(i);
      self.clean_bytes -= self.files.files().get(path).map_or(0, |b| b.len() as u64);
    }
  }

  /// `path` is written here: it is no longer an asset read on demand, so it stays until saved.
  fn written(&mut self, path: &str) {
    self.drop_clean(path);
    self.asset_sizes.remove(path);
  }

  fn check(&self, path: &str) -> io::Result<()> {
    match self.unreadable.get(path) {
      Some(reason) => Err(io::Error::other(reason.to_string())),
      None => Ok(()),
    }
  }
}

impl Storage for PageStorage {
  fn list(&self, dir: &str) -> io::Result<Vec<String>> {
    let mut names = self.files.list(dir)?;
    let prefix = if dir.is_empty() {
      String::new()
    } else {
      format!("{dir}/")
    };
    for path in self.unreadable.keys().chain(self.asset_sizes.keys()) {
      if let Some(rest) = path.strip_prefix(&prefix) {
        names.push(rest.split('/').next().unwrap_or(rest).to_string());
      }
    }
    names.sort();
    names.dedup();
    Ok(names)
  }

  fn read_from(&self, path: &str, offset: u64) -> io::Result<Option<Vec<u8>>> {
    self.check(path)?;
    let data = self.files.read_from(path, offset)?;
    if data.is_some() {
      let mut clean = self.clean.borrow_mut();
      if let Some(i) = clean.iter().position(|p| p == path)
        && let Some(p) = clean.remove(i)
      {
        clean.push_back(p);
      }
    }
    Ok(data)
  }

  fn len(&self, path: &str) -> io::Result<Option<u64>> {
    self.check(path)?;
    match self.files.len(path)? {
      Some(len) => Ok(Some(len)),
      None => Ok(self.asset_sizes.get(path).copied()),
    }
  }

  fn stat(&self, path: &str) -> io::Result<Option<FileStat>> {
    self.check(path)?;
    Ok(self.files.stat(path)?.or_else(|| {
      let len = self.asset_sizes.get(path).copied()?;
      Some(FileStat { len, version: None })
    }))
  }

  fn append(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    self.append_to(path, data, None).map(drop)
  }

  fn append_to(&mut self, path: &str, data: &[u8], known: Option<FileStat>) -> io::Result<Option<u128>> {
    self.check(path)?;
    self.written(path);
    self.files.append_to(path, data, known)
  }

  fn create_new(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    self.check(path)?;
    self.written(path);
    self.files.create_new(path, data)
  }

  fn replace(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    self.check(path)?;
    self.written(path);
    self.files.replace(path, data)
  }

  fn rename(&mut self, from: &str, to: &str) -> io::Result<()> {
    self.check(from)?;
    self.check(to)?;
    self.written(from);
    self.written(to);
    self.files.rename(from, to)
  }

  fn remove(&mut self, path: &str) -> io::Result<()> {
    self.check(path)?;
    self.written(path);
    self.files.remove(path)
  }
}

/// The locks the page holds for a notebook (Web Locks), one per device id it may write as, and one more for the next
/// new id.
#[derive(Debug, Deserialize)]
pub struct HeldLocks {
  notebook: NotebookId,
  devices: Vec<Uuid>,
  spare: Option<Uuid>,
}

impl HeldLocks {
  pub fn give(self, installation: &MemoryInstallation) {
    installation.set_locks(self.notebook, self.devices, self.spare);
  }
}

/// Who writes the open notebook, for the locks the page has to hold.
#[derive(Debug, Serialize)]
pub struct Writer {
  notebook: NotebookId,
  /// The id written as, or, while read-only, the one another tab writes as.
  device: Uuid,
  spare: Option<Uuid>,
  read_only: bool,
}

/// The ids this browser may write the notebook with this `oxnote.json` as: the locks to try before it is read.
pub fn lock_candidates(header: Vec<u8>, stored: &str) -> Option<(NotebookId, Vec<Uuid>)> {
  let mut storage = MemoryStorage::new();
  storage.put("oxnote.json", header);
  let notebook = notebook_id_in(&storage).ok()?;
  let installation = MemoryInstallation::default();
  installation.load_json(stored);
  let mut devices: Vec<Uuid> = installation.logs(notebook).into_keys().collect();
  devices.extend(installation.device().filter(|d| !devices.contains(d)));
  Some((notebook, devices))
}

/// What is different in the picked folder since the page read or wrote it last, with paths as picked.
#[derive(Debug, Default)]
pub struct FolderNews {
  pub files: Vec<(String, Vec<u8>)>,
  pub unreadable: Vec<(String, String)>,
  /// Assets by size, also those that are known.
  pub assets: Vec<(String, u64)>,
  pub gone: Vec<String>,
}

pub struct Opened {
  /// Writable for a notebook folder, read-only for OneNote files.
  pub editor: Editor<PageStorage>,
  /// Who edits to a notebook folder are written as.
  installation: MemoryInstallation,
  /// The importer's assets for OneNote files; a notebook folder's come from its store.
  imported: Option<Box<dyn AssetSource>>,
  pub warnings: Vec<String>,
  /// Folder prefix of the notebook in the picked paths, and each file's size when it was opened.
  root: String,
  baseline: HashMap<String, usize>,
  /// The sizes of the log files before this page wrote to them.
  before: HashMap<String, usize>,
  /// See [`Opened::note_stored`].
  stored: String,
}

impl Opened {
  pub fn assets(&self) -> &dyn AssetSource {
    match &self.imported {
      Some(a) => a.as_ref(),
      None => self.editor.store().expect("a notebook folder has a store"),
    }
  }

  /// The bytes of the asset with content `hash`, or where to read them from when they are listed but not read yet.
  pub fn asset_fetch(&self, hash: &ContentHash) -> AssetFetch {
    let Some(store) = self.editor.store() else {
      return self
        .assets()
        .asset_bytes(hash)
        .map_or(AssetFetch::Missing, |b| AssetFetch::Here(b.into_owned()));
    };
    if let Ok(Some(bytes)) = store.asset_bytes(hash) {
      return AssetFetch::Here(bytes);
    }
    let rel = asset_path(hash);
    if store.storage().is_pending(&rel) {
      AssetFetch::Lazy(format!("{}{rel}", self.root))
    } else {
      AssetFetch::Missing
    }
  }

  /// The bytes of asset `path` (as picked, see [`AssetFetch::Lazy`]), read on demand. They count as saved.
  pub fn provide_asset(&mut self, path: &str, bytes: Vec<u8>) {
    let Some(rel) = path.strip_prefix(&self.root) else {
      return;
    };
    let len = bytes.len();
    if let Some(store) = self.editor.store_mut()
      && store.storage_mut().provide_asset(rel, bytes)
    {
      self.baseline.insert(rel.to_string(), len);
    }
  }

  /// Keeps the bytes of asset `hash` once read until [`Opened::unpin_asset`]; the path (as picked) if it is read on
  /// demand, `None` if its bytes are always here.
  pub fn pin_asset(&mut self, hash: &ContentHash) -> Option<String> {
    let rel = asset_path(hash);
    let store = self.editor.store_mut()?;
    store.storage_mut().pin(&rel).then(|| format!("{}{rel}", self.root))
  }

  /// Ends one [`Opened::pin_asset`] of `path` (as picked).
  pub fn unpin_asset(&mut self, path: &str) {
    if let (Some(rel), Some(store)) = (path.strip_prefix(&self.root), self.editor.store_mut()) {
      store.storage_mut().unpin(rel);
    }
  }

  /// Asset `path` (as picked) could not be read: it is missing from now on and listed in the sync status.
  pub fn asset_unavailable(&mut self, path: &str, reason: impl Into<Reason>) {
    if let (Some(rel), Some(store)) = (path.strip_prefix(&self.root), self.editor.store_mut()) {
      store.storage_mut().mark_unreadable(rel, reason);
    }
  }

  /// Files written since the notebook was opened (this device's log, new assets), as paths in the picked folder.
  pub fn changed_files(&self) -> Vec<String> {
    let Some(store) = self.editor.store() else {
      return Vec::new();
    };
    let changed = store.storage().files().iter().filter(|f| self.is_changed(f));
    let mut out: Vec<String> = changed.map(|(p, _)| format!("{}{p}", self.root)).collect();
    out.sort();
    out
  }

  fn is_changed(&self, (path, bytes): &(&String, &Vec<u8>)) -> bool {
    self.baseline.get(*path) != Some(&bytes.len())
  }

  /// Whether what the user does now is stored, at the latest once a pause ends: not in OneNote files, nor in a tab that
  /// never was the one that writes.
  pub fn stores_edits(&self) -> bool {
    self.editor.store().is_some_and(Store::could_write)
  }

  /// Whether the folder lacks something: a changed file, or input that is not in one yet (`queued`: the host has some
  /// that did not get to the editor).
  pub fn unsaved(&self, queued: bool) -> bool {
    let files = self.editor.store().map(|s| s.storage().files());
    (self.stores_edits() && (queued || self.editor.has_pending_input()))
      || self.editor.store().is_some_and(Store::has_unwritten_ops)
      || files.is_some_and(|f| f.iter().any(|f| self.is_changed(&f)))
  }

  /// The first `len` bytes of `path` (as [`Opened::changed_files`] names it) were written back. Only what was written
  /// counts as saved: edits made while the page was writing keep the file changed.
  pub fn mark_saved(&mut self, path: &str, len: usize) {
    if let Some(rel) = path.strip_prefix(&self.root) {
      self.baseline.insert(rel.to_string(), len);
    }
  }

  /// The installation as the browser should remember it (`stored`: what it remembers now, which another tab may have
  /// changed) before this notebook's log is written back: up to where the log in the folder goes, with a session that
  /// writes on from there. If the page dies while it writes, the rest of the log still counts as its own.
  pub fn remembered(&self, stored: &str) -> Option<String> {
    let store = self.editor.store()?;
    Some(
      self
        .installation
        .merged_json(stored, &self.stored, store.notebook_id(), store.device()),
    )
  }

  /// [`Opened::remembered`] after writing back, up to the end of the log if all of it is in the folder.
  pub fn remembered_after_saving(&mut self, stored: &str) -> Option<String> {
    let logs = format!("{}log/", self.root);
    let unsaved = self.changed_files().iter().any(|p| p.starts_with(&logs));
    if !unsaved && let Some(store) = self.editor.store_mut() {
      store.end_session();
    }
    self.remembered(stored)
  }

  /// `json` is what the browser remembers from now on. An id that was in it and is gone later was given up by another
  /// tab; one that never was is only not stored yet. [`open_files`] and [`Opened::follow`] note what they are given.
  pub fn note_stored(&mut self, json: &str) {
    self.stored = json.to_string();
  }

  /// Who writes the notebook; `None` for OneNote files.
  pub fn writer(&self) -> Option<Writer> {
    let store = self.editor.store()?;
    Some(Writer {
      notebook: store.notebook_id(),
      device: store.device(),
      spare: self.installation.spare(),
      read_only: store.is_read_only(),
    })
  }

  pub fn installation(&self) -> &MemoryInstallation {
    &self.installation
  }

  /// What the paths of this device's log start with, as picked.
  pub fn own_log(&self) -> Option<String> {
    Some(format!("{}{}", self.root, own_log(self.editor.store()?.device())))
  }

  /// Whether another tab gave up the id this one writes as (`stored`: what the browser remembers now).
  pub fn id_lost(&self, stored: &str) -> bool {
    let store = self.editor.store().filter(|s| !s.is_read_only());
    store.is_some_and(|s| MemoryInstallation::gave_up(stored, &self.stored, s.device()))
  }

  /// Whether `bytes` are what this page last read or wrote of `path` (as picked).
  pub fn is_saved(&self, path: &str, bytes: &[u8]) -> bool {
    let Some(rel) = path.strip_prefix(&self.root) else {
      return false;
    };
    let mine = self.editor.store().and_then(|s| s.storage().files().get(rel));
    let saved = self.baseline.get(rel).and_then(|n| mine?.get(..*n));
    saved == Some(bytes)
  }

  /// The folder or this device's log in it cannot be read now, for `reason`: edits pause, and what is not saved stays
  /// as it is, until a [`Opened::follow`] can.
  pub fn pause(&mut self, reason: impl Into<Reason>) {
    let Some(store) = self.editor.store_mut().filter(|s| !s.is_read_only()) else {
      return;
    };
    let own = own_log(store.device());
    let storage = store.storage_mut();
    let path = storage.files().keys().rfind(|p| p.starts_with(&own)).cloned();
    let path = path.unwrap_or_else(|| format!("{own}/00000000.jsonl"));
    storage.unreadable.insert(path, reason.into());
    // the store finds it unreadable; an open text box keeps what it has
    let _ = self.editor.refresh();
  }

  /// Reads what somebody else changed in the folder. If that touched this device's log, the store decides whether it is
  /// still its own, and what this page wrote and nobody has goes to the end of the log it writes from then on. A
  /// read-only notebook becomes writable if the page holds the lock now. If this device's log cannot be read, nothing
  /// changes and edits pause.
  ///
  /// `stored`: what the browser remembers now (`None`: it cannot). Returns what it has to remember, if that changed.
  pub fn follow(&mut self, news: FolderNews, stored: Option<&str>) -> Result<Option<String>, Why> {
    let root = self.root.clone();
    let Some(store) = self.editor.store_mut() else {
      return Ok(None);
    };
    let (notebook, device, read_only) = (store.notebook_id(), store.device(), store.is_read_only());
    let own = own_log(device);
    // the news says it again if it is still so; the id may be another one than when `pause` noted it
    let listed = &mut store.storage_mut().unreadable;
    let logs_away: Vec<_> = listed.extract_if(.., |p, _| p.starts_with("log/")).collect();

    let rel = |p: &str| p.strip_prefix(&root).map(str::to_string);
    let files = news.files.into_iter().filter_map(|(p, b)| Some((rel(&p)?, b)));
    let mut files: Vec<_> = files.collect();
    let unreadable: BTreeMap<_, _> = news
      .unreadable
      .into_iter()
      .filter_map(|(p, e)| Some((rel(&p)?, e)))
      .collect();
    let assets = news.assets.into_iter().filter_map(|(p, n)| Some((rel(&p)?, n)));
    let gone: Vec<_> = news.gone.iter().filter_map(|p| rel(p)).collect();
    for (path, size) in assets {
      let storage = store.storage_mut();
      if !storage.files().contains_key(&path) && !storage.has_asset_meta(&path) {
        storage.unreadable.remove(&path);
        storage.add_asset_meta(&path, size);
      }
      self.baseline.entry(path).or_insert(size as usize);
    }

    if let Some(stored) = stored {
      // the other tab's records are newer than what this one read when it opened
      let now = match read_only && !stored.is_empty() {
        true => stored.to_string(),
        false => self.installation.merged_json(stored, &self.stored, notebook, device),
      };
      self.installation.load_json(&now);
      self.stored = stored.to_string();
    }
    // written by this page, which did not get to note it, or the same bytes with a new date
    let baseline = &mut self.baseline;
    files.retain(|(path, bytes)| {
      let mine = store.storage().files().get(path).filter(|_| path.starts_with(&own));
      let known = baseline.get(path).copied().unwrap_or(0);
      let same = mine.is_some_and(|m| bytes.len() >= known && m.starts_with(bytes));
      if same {
        baseline.insert(path.clone(), bytes.len());
      }
      !same
    });
    let changed = files.iter().map(|(p, _)| p).chain(&gone).chain(unreadable.keys());
    let changed = changed.into_iter().any(|p| p.starts_with(&own));
    let rewrite = !read_only && (changed || !self.installation.knows(notebook, device));

    let saved = self.baseline.clone();
    let mut sides: BTreeMap<String, FileSide> = BTreeMap::new();
    if rewrite {
      // this device's log without what is not saved
      let mine = store.storage().files().iter().filter(|(p, _)| p.starts_with(&own));
      for (path, bytes) in mine {
        let there = saved.get(path).copied();
        if there != Some(bytes.len()) {
          let bytes = there.and_then(|n| bytes.get(..n)).map(<[u8]>::to_vec);
          sides.insert(path.clone(), FileSide { bytes, error: None });
        }
      }
    }
    sides.extend(gone.into_iter().map(|p| (p, FileSide::default())));
    let away = unreadable.into_iter().map(|(p, e)| {
      let error = Some(Reason::Other(e));
      (p, FileSide { bytes: None, error })
    });
    sides.extend(away);
    let there = files.into_iter().map(|(p, b)| {
      let bytes = Some(b);
      (p, FileSide { bytes, error: None })
    });
    sides.extend(there);
    let after: Vec<_> = sides
      .iter()
      .map(|(p, s)| (p.clone(), s.bytes.as_ref().map(Vec::len)))
      .collect();
    let mut swapped = false;
    let swap = |storage: &mut PageStorage| {
      swapped = !swapped;
      for (path, side) in &mut sides {
        storage.swap(path, side);
      }
    };

    let before = &self.before;
    let len = |of: &HashMap<String, usize>, path: &str| of.get(path).map_or(0, |n| *n as u64);
    let read = self.editor.refresh_with(|store| {
      if rewrite {
        return store.follow_folder(|p| len(&saved, p), |p| len(before, p), swap);
      }
      let mut swap = swap;
      swap(store.storage_mut());
      match store.retry_writing()? {
        true => store.refresh(),
        false => Ok(store.take_news()),
      }
    });
    if swapped {
      for (path, len) in after {
        match len {
          Some(len) => self.baseline.insert(path, len),
          None => self.baseline.remove(&path),
        };
      }
    }
    if let Err(e) = read {
      if rewrite && !swapped {
        // nothing was taken in: what was away before still is
        if let Some(store) = self.editor.store_mut() {
          let others = logs_away.into_iter().filter(|(p, _)| !p.starts_with(&own));
          store.storage_mut().unreadable.extend(others);
        }
        let stub = sides.keys().any(|p| p.starts_with(&own) && p.ends_with(".icloud"));
        let why = sides
          .iter()
          .filter(|(p, _)| p.starts_with(&own))
          .find_map(|(_, s)| s.error.clone());
        let stub = stub.then_some(Reason::NotDownloaded);
        let why = why.or(stub);
        self.pause(why.unwrap_or_else(|| Reason::Said(said(|lang| format::editor_error(lang, &e)))));
      }
      return Err(e.into());
    }
    if read_only {
      self.before = log_sizes(&self.baseline);
    }
    // edits reach the folder only when saved
    let logs = format!("{}log/", self.root);
    let unsaved = self.changed_files().iter().any(|p| p.starts_with(&logs));
    let Some(store) = self.editor.store_mut() else {
      return Ok(None);
    };
    if !unsaved {
      store.end_session();
    }
    let new = store.device() != device || read_only && !store.is_read_only();
    Ok(new.then(|| self.installation.to_json()))
  }

  /// Why files of the folder cannot be read, by path, as far as the page said.
  pub fn unreadable(&self) -> Option<&BTreeMap<String, Reason>> {
    Some(self.editor.store()?.storage().unreadable())
  }

  /// What is missing, unreadable or merged in a notebook folder; `None` for OneNote files, which have no folder to
  /// sync. Files the browser could not read are listed even where the store never looks.
  pub fn sync_status(&self) -> Option<SyncStatus> {
    self.sync_report(true)
  }

  pub fn sync_report(&self, details: bool) -> Option<SyncStatus> {
    let store = self.editor.store()?;
    let mut status = store.sync_report(details);
    for (path, error) in store.storage().unreadable() {
      let listed =
        status.unreadable.iter().any(|u| u.path == *path) || status.missing_assets.iter().any(|a| a.path == *path);
      if !listed {
        status.unreadable.push(Unreadable {
          path: path.clone(),
          error: error.to_string(),
        });
      }
    }
    status.unreadable.sort_by(|a, b| a.path.cmp(&b.path));
    Some(status)
  }

  /// Runs `f` on the editor at `now` (ms). What waited to be written comes first; if that fails, `f` runs all the same,
  /// and the error tells.
  pub fn edit(
    &mut self,
    now: i64,
    f: impl FnOnce(&mut Editor<PageStorage>) -> Result<(), EditorError>,
  ) -> Result<(), EditorError> {
    let written = self.editor.tick(now);
    f(&mut self.editor).and(written)
  }

  /// [`Self::edit`] for undo and redo: these write what waits by themselves, or take it back, and tell if it fails.
  pub fn step(
    &mut self,
    now: i64,
    f: impl FnOnce(&mut Editor<PageStorage>) -> Result<UndoBatch, EditorError>,
  ) -> Result<UndoBatch, EditorError> {
    let _ = self.editor.tick(now);
    f(&mut self.editor)
  }

  /// One undo at `now`, or why not: while edits are paused only what waits can be taken back.
  pub fn undo(&mut self, now: i64) -> Result<UndoBatch, Why> {
    match self.edit_refusal() {
      Some(why) if !self.editor.undoes_waiting() => Err(why.into()),
      _ => self.step(now, |e| e.undo_many(1)).map_err(Why::from),
    }
  }

  /// Why an edit may not start: another tab writes the notebook, the folder got another format or notebook, or this
  /// device's own log cannot be read, so it could not be saved. `None` when edits may start (OneNote files are refused by the editor itself).
  pub fn edit_refusal(&self) -> Option<oxnote_store::StoreError> {
    self.editor.store()?.pause_reason()
  }

  /// Whether pages, sections and groups can be changed now: not in OneNote files, while another tab writes the notebook
  /// or while edits pause.
  pub fn tree_writable(&self) -> bool {
    !self.editor.is_read_only() && self.edit_refusal().is_none()
  }

  /// [`Editor::entry_deleted`] for an id from the page.
  pub fn entry_deleted(&self, id: &str) -> bool {
    Uuid::parse_str(id).is_ok_and(|id| self.editor.entry_deleted(id))
  }

  /// What a cut or paste is for: the open text box as it is now ([`Editor::text_revision`]).
  pub fn text_target(&self) -> Option<String> {
    let store = self.editor.store()?;
    let (page, caret) = (self.editor.page_id()?, self.editor.text_caret()?);
    let revision = self.editor.text_revision()?;
    let (notebook, block) = (store.notebook_id(), caret.block);
    Some(format!("{notebook}/{page}/{block}/{revision:016x}"))
  }

  /// Runs a [`TreeCommand`] given as JSON, `now` being the wall clock in ms. Returns the entry it created or changed.
  pub fn tree_edit(&mut self, command: &str, now: i64) -> Result<Uuid, TreeRefusal> {
    if let Some(why) = self.edit_refusal() {
      return Err(Why::from(why).into());
    }
    let command: TreeCommand = serde_json::from_str(command).map_err(diagnostic)?;
    let ed = &mut self.editor;
    if let TreeCommand::Delete {
      id,
      expect: Some(expect),
    } = &command
    {
      let revision = u64::from_str_radix(expect, 16).map_err(diagnostic)?;
      return Ok(ed.tick(now).and_then(|()| ed.delete_unchanged(*id, revision))?);
    }
    let edit = command.edit().map_err(diagnostic)?;
    Ok(ed.tick(now).and_then(|()| ed.tree_edit(edit))?)
  }

  /// What deleting the entry `id` takes away, as JSON `{pages, strokes, sections, revision}`, what was typed or drawn
  /// until now included. `revision` is for the delete ([`TreeCommand::Delete`]).
  pub fn tree_facts(&mut self, id: &str, now: i64) -> Result<String, Why> {
    let id = Uuid::parse_str(id).map_err(diagnostic)?;
    let ed = &mut self.editor;
    if ed.store().is_some_and(|s| !s.is_read_only() && s.writable()) {
      ed.tick(now).and_then(|()| ed.settle())?;
    }
    let facts = ed.tree_facts(id)?;
    let json = serde_json::json!({
      "pages": facts.pages,
      "strokes": facts.strokes,
      "sections": facts.sections,
      "revision": format!("{:016x}", facts.revision),
    });
    Ok(json.to_string())
  }

  /// Bytes of a file named by [`Opened::changed_files`].
  pub fn file(&self, path: &str) -> Option<Vec<u8>> {
    let rel = path.strip_prefix(&self.root)?;
    self.editor.store()?.storage().read(rel).ok().flatten()
  }

  /// Inserts a dropped or picked file on the open page: a PDF (by its `%PDF` header) as stacked pages, anything else
  /// as an image if it decodes as one, at most `max_width` points wide. `at` is the top left in page points.
  pub fn insert_file(&mut self, name: &str, bytes: &[u8], at: Point, max_width: f32) -> Result<Inserted, Why> {
    // the asset would be written before the edit is refused
    if let Some(why) = self.edit_refusal() {
      return Err(why.into());
    }
    if bytes.starts_with(b"%PDF") {
      let options = PdfInsert {
        file_name: Some(name.to_string()),
        ..Default::default()
      };
      return self
        .editor
        .insert_pdf(bytes, at, options)
        .map(Inserted::Pdf)
        .map_err(Why::from);
    }
    let pixels = oxnote_canvas::image_size(bytes).ok_or_else(|| Why::NotImage(name.to_string()))?;
    // decoding more could fail to allocate, which aborts the module with every unsaved edit
    if u64::from(pixels.0) * u64::from(pixels.1) > oxnote_canvas::MAX_IMAGE_PIXELS {
      return Err(Why::TooLarge {
        name: name.to_string(),
        width: pixels.0,
        height: pixels.1,
      });
    }
    self
      .editor
      .insert_image(bytes, pixels, at, max_width, Some(name))
      .map(Inserted::Image)
      .map_err(Why::from)
  }
}

/// What the paths of the log of `device` start with, copies included.
fn own_log(device: Uuid) -> String {
  format!("log/{device}")
}

fn log_sizes(files: &HashMap<String, usize>) -> HashMap<String, usize> {
  let logs = files.iter().filter(|(p, _)| p.starts_with("log/"));
  logs.map(|(p, n)| (p.clone(), *n)).collect()
}

/// Where an asset's bytes are: see [`Opened::asset_fetch`].
#[derive(Debug)]
pub enum AssetFetch {
  Here(Vec<u8>),
  /// Listed but not read yet: read the file at this path (as picked) and hand it to [`Opened::provide_asset`].
  Lazy(String),
  /// Not in the folder, not readable or not this content.
  Missing,
}

/// What [`Opened::insert_file`] placed.
#[derive(Debug)]
pub enum Inserted {
  Pdf(PdfInserted),
  Image(BlockId),
}

/// An oxnote notebook folder if an `oxnote.json` is among the files (its folder is the notebook's root), else OneNote
/// files for the importer. Paths use `/`, as browsers report them (`webkitRelativePath`). Edits to a notebook folder
/// are written as `installation`, which may take a new device id here. `unreadable`: files the browser could not read
/// (path, error). `lazy`: assets of a notebook folder by size (path, size), read when needed
/// ([`Opened::asset_fetch`]).
pub fn open_files(
  files: Vec<(String, Vec<u8>)>,
  unreadable: Vec<(String, String)>,
  installation: &MemoryInstallation,
  lazy: Vec<(String, u64)>,
) -> Result<Opened, Why> {
  if files.is_empty() && unreadable.is_empty() && lazy.is_empty() {
    return Err(Why::Other("no files".into())); // i18n-ok: the page never asks this
  }
  let root = files
    .iter()
    .map(|(p, _)| p)
    .chain(unreadable.iter().map(|(p, _)| p))
    .chain(lazy.iter().map(|(p, _)| p))
    .filter_map(|p| p.strip_suffix("oxnote.json"))
    .filter(|prefix| prefix.is_empty() || prefix.ends_with('/'))
    .min_by_key(|prefix| prefix.len())
    .map(str::to_owned);
  if let Some(root) = root {
    let mut storage = PageStorage::default();
    for (path, bytes) in files {
      if let Some(rel) = path.strip_prefix(&root) {
        storage.files.put(rel, bytes);
      }
    }
    for (path, error) in unreadable {
      if let Some(rel) = path.strip_prefix(&root) {
        storage.unreadable.insert(rel.to_string(), error.into());
      }
    }
    let mut baseline: HashMap<String, usize> = storage.files().iter().map(|(p, b)| (p.clone(), b.len())).collect();
    for (path, size) in lazy {
      if let Some(rel) = path.strip_prefix(&root) {
        storage.add_asset_meta(rel, size);
        // read later as they are in the folder: never a change to save
        baseline.insert(rel.to_string(), size as usize);
      }
    }
    let stored = installation.to_json();
    let mut store = Store::open_as(storage, None, installation.clone())?;
    // edits reach the folder only when saved: until then its log ends here
    store.end_session();
    return Ok(Opened {
      installation: installation.clone(),
      warnings: store.warnings().iter().map(ToString::to_string).collect(),
      editor: Editor::new(store),
      imported: None,
      root,
      before: log_sizes(&baseline),
      baseline,
      stored,
    });
  }
  let mut set = MemoryFiles::new();
  for (path, bytes) in files {
    set.insert(&path, bytes).map_err(Why::Import)?;
  }
  let import = oxnote_import_one::import_files(&set).map_err(Why::Import)?;
  let mut warnings: Vec<String> = unreadable
    .iter()
    .map(|(path, error)| msg::sync_unreadable(Lang::En, msg::SyncUnreadable { path, error }))
    .collect();
  warnings.extend(import.warnings.iter().map(ToString::to_string));
  Ok(Opened {
    installation: installation.clone(),
    editor: Editor::without_store_owned(import.notebook),
    warnings,
    imported: Some(Box::new(import.assets)),
    root: String::new(),
    baseline: HashMap::new(),
    before: HashMap::new(),
    stored: String::new(),
  })
}

/// Why [`Opened::tree_edit`] did nothing. `code`: for the page to act on, `changed` if what a delete takes away is not
/// what was asked about any more.
#[derive(Debug)]
pub struct TreeRefusal {
  pub why: Why,
  pub code: Option<&'static str>,
}

impl From<Why> for TreeRefusal {
  fn from(why: Why) -> Self {
    Self { why, code: None }
  }
}

impl From<EditorError> for TreeRefusal {
  fn from(e: EditorError) -> Self {
    Self {
      code: matches!(e, EditorError::Changed).then_some("changed"),
      why: e.into(),
    }
  }
}

fn diagnostic(e: impl std::fmt::Display) -> Why {
  Why::Other(e.to_string())
}

/// A [`TreeEdit`] as the page sends it.
#[derive(Debug, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
enum TreeCommand {
  NewPage {
    after: Option<PageId>,
    section: Option<SectionId>,
  },
  NewSubpage {
    of: PageId,
  },
  Rename {
    id: Uuid,
    name: String,
  },
  Indent {
    id: PageId,
  },
  Outdent {
    id: PageId,
  },
  /// With `expect`, the `revision` of [`Opened::tree_facts`], only if that is still what goes.
  Delete {
    id: Uuid,
    expect: Option<String>,
  },
  NewSection {
    parent: Option<SectionGroupId>,
    after: Option<Uuid>,
    name: String,
  },
  NewGroup {
    parent: Option<SectionGroupId>,
    name: String,
  },
}

impl TreeCommand {
  fn edit(self) -> Result<TreeEdit, String> {
    Ok(match self {
      Self::NewPage {
        after: Some(page),
        section: None,
      } => TreeEdit::NewPageAfter(page),
      Self::NewPage {
        after: None,
        section: Some(section),
      } => TreeEdit::NewPage(section),
      Self::NewPage { .. } => return Err("new_page needs either after or section".into()), // i18n-ok: command contract
      Self::NewSubpage { of } => TreeEdit::NewSubpage(of),
      Self::Rename { id, name } => TreeEdit::Rename { id, name },
      Self::Indent { id } => TreeEdit::Indent(id),
      Self::Outdent { id } => TreeEdit::Outdent(id),
      Self::Delete { id, .. } => TreeEdit::Delete(id),
      Self::NewSection { parent, after, name } => TreeEdit::NewSection { parent, after, name },
      Self::NewGroup { parent, name } => TreeEdit::NewGroup { parent, name },
    })
  }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RowKind {
  Group,
  Section,
  Page,
}

/// One line of the tree the page shows: a group, a section or a page (`page` = index into the page list). `id` stays
/// the same while the notebook changes, and no two rows share one.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Row {
  pub id: Uuid,
  pub kind: RowKind,
  pub depth: usize,
  pub label: String,
  pub page: Option<usize>,
  /// `#rrggbb` of a section that has one.
  pub color: Option<String>,
}

fn hex(color: Color) -> String {
  format!("#{:02x}{:02x}{:02x}", color.r, color.g, color.b)
}

/// The tree rows and the pages in the same order, from the page summaries (no page is read).
pub fn tree_from_index(index: &NotebookIndex) -> (Vec<Row>, Vec<PageId>) {
  let mut rows = Vec::new();
  let mut pages = Vec::new();
  walk(&index.entries, 0, &mut rows, &mut pages);
  // section groups of a OneNote notebook can share a file identity, and with it their id
  let mut seen = HashSet::with_capacity(rows.len());
  for row in &mut rows {
    while !seen.insert(row.id) {
      row.id = Uuid::new_v5(&row.id, b"row");
    }
  }
  (rows, pages)
}

fn walk(entries: &[IndexEntry], depth: usize, rows: &mut Vec<Row>, pages: &mut Vec<PageId>) {
  for entry in entries {
    match entry {
      IndexEntry::Group(g) => {
        rows.push(Row {
          id: g.id.0,
          kind: RowKind::Group,
          depth,
          label: g.name.clone(),
          page: None,
          color: None,
        });
        walk(&g.entries, depth + 1, rows, pages);
      }
      IndexEntry::Section(s) => {
        rows.push(Row {
          id: s.id.0,
          kind: RowKind::Section,
          depth,
          label: s.name.clone(),
          page: None,
          color: s.color.map(hex),
        });
        for p in &s.pages {
          rows.push(Row {
            id: p.id.0,
            kind: RowKind::Page,
            depth: depth + 1 + p.level as usize,
            label: label(&p.title),
            page: Some(pages.len()),
            color: None,
          });
          pages.push(p.id);
        }
      }
    }
  }
}

/// The stored title, empty for a page without one: the page list names it in its language.
fn label(title: &str) -> String {
  if title.trim().is_empty() {
    String::new()
  } else {
    title.to_string()
  }
}

#[cfg(test)]
pub(crate) mod tests {
  fn refusal_of(opened: &Opened) -> Option<String> {
    opened.edit_refusal().map(|e| e.to_string())
  }

  use super::*;
  use oxnote_core::{BlockContent, Notebook, SectionEntry, Size};
  use oxnote_store::StoreError;
  use std::path::Path;

  /// The tree as it was built from the whole notebook before the index.
  fn tree(notebook: &Notebook) -> (Vec<Row>, Vec<PageId>) {
    fn walk(entries: &[SectionEntry], depth: usize, rows: &mut Vec<Row>, pages: &mut Vec<PageId>) {
      for entry in entries {
        match entry {
          SectionEntry::Group(g) => {
            rows.push(Row {
              id: g.id.0,
              kind: RowKind::Group,
              depth,
              label: g.name.clone(),
              page: None,
              color: None,
            });
            walk(&g.entries, depth + 1, rows, pages);
          }
          SectionEntry::Section(s) => {
            rows.push(Row {
              id: s.id.0,
              kind: RowKind::Section,
              depth,
              label: s.name.clone(),
              page: None,
              color: s.color.map(hex),
            });
            for p in &s.pages {
              rows.push(Row {
                id: p.id.0,
                kind: RowKind::Page,
                depth: depth + 1 + p.level as usize,
                label: p.display_title().to_string(),
                page: Some(pages.len()),
                color: None,
              });
              pages.push(p.id);
            }
          }
        }
      }
    }
    let mut rows = Vec::new();
    let mut pages = Vec::new();
    walk(&notebook.entries, 0, &mut rows, &mut pages);
    (rows, pages)
  }

  #[test]
  fn tree_from_index_matches_tree() {
    let files = folder(&testdata("onenote-rs/New Section Group"), "New Section Group/");
    let mut imported = open_files(files, Vec::new(), &installation(), Vec::new()).unwrap();
    let (files, original) = notebook_folder("Notes.oxnote/");
    let mut folder = open_files(files, Vec::new(), &installation(), Vec::new()).unwrap();
    for opened in [&mut imported, &mut folder] {
      let from_index = tree_from_index(&opened.editor.index());
      assert!(!from_index.1.is_empty());
      assert_eq!(from_index, tree(&opened.editor.materialize().unwrap()));
    }
    assert_eq!(tree_from_index(&folder.editor.index()), tree(&original));
  }

  #[test]
  fn no_two_rows_share_an_id() {
    let files = folder(&testdata("onenote-rs/New Section Group"), "New Section Group/");
    let opened = open_files(files, Vec::new(), &installation(), Vec::new()).unwrap();
    let mut index = opened.editor.index();
    // two section groups can come with the same file identity and name
    index.entries.extend(index.entries.clone());
    let rows = tree_from_index(&index).0;
    let ids: HashSet<_> = rows.iter().map(|r| r.id).collect();
    assert_eq!(ids.len(), rows.len());
    assert_eq!(rows, tree_from_index(&index).0, "the same ids each time");
  }

  /// So that a refresh reads only what somebody else changed.
  #[test]
  fn the_store_knows_which_files_changed() {
    let mut storage = PageStorage::default();
    storage.append("log/a", b"one").unwrap();
    let known = storage.stat("log/a").unwrap();
    assert!(known.unwrap().version.is_some());
    let version = storage.append_to("log/a", b"two", known).unwrap();
    assert!(version.is_some());
    assert_eq!(storage.stat("log/a").unwrap(), Some(FileStat { len: 6, version }));
    // changed in between
    assert_eq!(storage.append_to("log/a", b"three", known).unwrap(), None);
  }

  fn folder(dir: &Path, prefix: &str) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
      for e in std::fs::read_dir(&d).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
          stack.push(p);
        } else {
          let rel = p.strip_prefix(dir).unwrap().to_string_lossy().replace('\\', "/");
          out.push((format!("{prefix}{rel}"), std::fs::read(&p).unwrap()));
        }
      }
    }
    out
  }

  fn testdata(rel: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata").join(rel)
  }

  const DEVICE: uuid::Uuid = uuid::Uuid::from_u128(7);

  #[test]
  fn onenote_folder_opens_through_the_importer() {
    let files = folder(&testdata("onenote-rs/New Section Group"), "New Section Group/");
    let opened = open_files(files, Vec::new(), &installation(), Vec::new()).unwrap();
    let native = oxnote_import_one::import_path(&testdata("onenote-rs/New Section Group")).unwrap();
    let mut opened = opened;
    let nb = opened.editor.materialize().unwrap();
    assert_eq!(nb.pages().count(), native.notebook.pages().count());
    assert!(opened.editor.is_read_only(), "OneNote files are not written");
    let (rows, pages) = tree_from_index(&opened.editor.index());
    assert_eq!(pages.len(), nb.pages().count());
    assert!(rows.iter().any(|r| r.page.is_none()), "sections are rows too");
    let json = serde_json::to_string(&rows).unwrap();
    assert!(json.contains("\"page\":0"));
    assert!(opened.changed_files().is_empty());
  }

  fn notebook_folder(prefix: &str) -> (Vec<(String, Vec<u8>)>, Notebook) {
    let import = oxnote_import_one::import_path(&testdata("onenote-rs/New Section 1.one")).unwrap();
    let mut store = Store::create(MemoryStorage::new(), import.notebook.id, uuid::Uuid::new_v4()).unwrap();
    for asset in import.notebook.assets.values() {
      let bytes = oxnote_core::AssetStore::get(&import.assets, &asset.hash)
        .unwrap()
        .to_vec();
      store.put_asset(&bytes).unwrap();
    }
    store.apply(oxnote_store::into_ops(import.notebook.clone()), 1).unwrap();
    let files = store
      .into_storage()
      .files()
      .iter()
      .map(|(p, b)| (format!("{prefix}{p}"), b.clone()))
      .collect();
    (files, import.notebook)
  }

  fn installation() -> MemoryInstallation {
    MemoryInstallation::new(DEVICE)
  }

  /// A browser: what the page keeps in `localStorage`, and the picked folder.
  #[derive(Clone, Default)]
  struct Browser {
    stored: String,
    folder: BTreeMap<String, Vec<u8>>,
  }

  impl Browser {
    fn open(&mut self) -> (Opened, uuid::Uuid) {
      let mut opened = self.open_unnoted();
      opened.note_stored(&self.stored);
      let device = opened.editor.store().unwrap().device();
      (opened, device)
    }

    /// The page dies, or cannot store, before it knows that the browser has the id.
    fn open_unnoted(&mut self) -> Opened {
      let me = MemoryInstallation::default();
      me.load_json(&self.stored);
      let files = self.folder.clone().into_iter().collect();
      let mut opened = open_files(files, Vec::new(), &me, Vec::new()).unwrap();
      self.stored = me.to_json();
      let page = opened.editor.materialize().unwrap().pages().next().unwrap().id;
      opened.editor.open_page(page).unwrap();
      opened
    }

    /// Writes back as the page does; `dies` before it remembers the end.
    fn save(&mut self, opened: &mut Opened, dies: bool) {
      self.stored = opened.remembered(&self.stored).unwrap();
      opened.note_stored(&self.stored);
      for path in opened.changed_files() {
        let bytes = opened.file(&path).unwrap();
        opened.mark_saved(&path, bytes.len());
        self.folder.insert(path, bytes);
      }
      if !dies {
        self.stored = opened.remembered_after_saving(&self.stored).unwrap();
        opened.note_stored(&self.stored);
      }
    }

    fn devices(&self) -> usize {
      let logs = self.folder.keys().filter_map(|p| p.split_once("/log/"));
      let devices: std::collections::BTreeSet<_> = logs.filter_map(|(_, l)| l.split('/').next()).collect();
      devices.len()
    }
  }

  #[test]
  fn reopening_a_folder_keeps_the_device_id() {
    let mut me = Browser {
      folder: notebook_folder("Notes.oxnote/").0.into_iter().collect(),
      ..Browser::default()
    };
    let (mut opened, first) = me.open();
    let strokes = |o: &Opened| o.editor.index().pages().map(|p| p.counts.strokes).sum::<usize>();
    let before = strokes(&opened);
    for (i, how) in [
      "saved",
      "not saved",
      "died while saving",
      "saved twice",
      "saved in part",
    ]
    .iter()
    .enumerate()
    {
      let y = 20.0 * i as f32;
      stroke(&mut opened.editor, y);
      match *how {
        "saved" => me.save(&mut opened, false),
        "not saved" => {}
        "died while saving" => me.save(&mut opened, true),
        "saved twice" => {
          me.save(&mut opened, false);
          stroke(&mut opened.editor, y + 5.0);
          me.save(&mut opened, false);
        }
        _ => {
          // a stroke while the page writes stays unsaved
          me.stored = opened.remembered(&me.stored).unwrap();
          let path = opened.changed_files().remove(0);
          let bytes = opened.file(&path).unwrap();
          stroke(&mut opened.editor, y + 5.0);
          opened.mark_saved(&path, bytes.len());
          me.folder.insert(path, bytes);
          me.stored = opened.remembered_after_saving(&me.stored).unwrap();
        }
      }
      let device;
      (opened, device) = me.open();
      assert_eq!(device, first, "{how}");
    }
    assert_eq!(me.devices(), 2, "the importer's and this browser's");
    // 1 saved, 1 saved while dying, 2 saved, 1 of 2 saved
    assert_eq!(strokes(&opened) - before, 5);
  }

  /// `folder` as it is now against what `opened` knows, as the page finds it by size and date.
  fn news(opened: &Opened, folder: &BTreeMap<String, Vec<u8>>, seen: &BTreeMap<String, Vec<u8>>) -> FolderNews {
    let (assets, logs): (Vec<_>, Vec<_>) = folder.iter().partition(|(p, _)| p.contains("/assets/"));
    assert!(opened.own_log().is_some());
    FolderNews {
      files: logs
        .into_iter()
        .filter(|(p, b)| seen.get(*p) != Some(*b))
        .map(|(p, b)| (p.clone(), b.clone()))
        .collect(),
      unreadable: Vec::new(),
      assets: assets.into_iter().map(|(p, b)| (p.clone(), b.len() as u64)).collect(),
      gone: seen.keys().filter(|p| !folder.contains_key(*p)).cloned().collect(),
    }
  }

  fn strokes(o: &Opened) -> usize {
    o.editor.index().pages().map(|p| p.counts.strokes).sum()
  }

  #[test]
  fn a_log_that_grew_is_read_and_unsaved_strokes_go_to_a_new_one() {
    let mut me = Browser {
      folder: notebook_folder("picked/Notes.oxnote/").0.into_iter().collect(),
      ..Browser::default()
    };
    let (mut opened, first) = me.open();
    let before = strokes(&opened);
    stroke(&mut opened.editor, 10.0);
    me.save(&mut opened, false);
    let seen = me.folder.clone();
    let mut clone = me.clone();
    let (mut theirs, _) = clone.open();
    stroke(&mut theirs.editor, 40.0);
    clone.save(&mut theirs, false);
    stroke(&mut opened.editor, 70.0);
    me.folder = clone.folder.clone();
    // the page finds it before it writes
    let found = news(&opened, &me.folder, &seen);
    let stored = opened.follow(found, Some(&me.stored)).unwrap();
    me.stored = stored.expect("a new id to remember");
    let new = opened.editor.store().unwrap().device();
    assert_ne!(new, first);
    assert_eq!(strokes(&opened) - before, 3);
    let changed = opened.changed_files();
    assert!(
      changed.len() == 1 && changed[0].contains(&new.to_string()),
      "{changed:?}"
    );
    me.save(&mut opened, false);
    let (again, device) = me.open();
    assert_eq!((device, strokes(&again) - before), (new, 3));
    assert_eq!(again.sync_status().unwrap().problems(), 0);
  }

  #[test]
  fn a_folder_that_gets_a_newer_format_pauses_edits_until_it_is_back() {
    const HEADER: &str = "Notes.oxnote/oxnote.json";
    // without and with a change of this device's log, which has the unsaved strokes written again
    for clone in [false, true] {
      let mut me = Browser {
        folder: notebook_folder("Notes.oxnote/").0.into_iter().collect(),
        ..Browser::default()
      };
      let (mut opened, _) = me.open();
      let before = strokes(&opened);
      stroke(&mut opened.editor, 10.0);
      me.save(&mut opened, false);
      let seen = me.folder.clone();
      if clone {
        let mut other = me.clone();
        let (mut theirs, _) = other.open();
        stroke(&mut theirs.editor, 40.0);
        other.save(&mut theirs, false);
        me.folder = other.folder.clone();
      }
      stroke(&mut opened.editor, 70.0);
      let right = me.folder[HEADER].clone();
      let newer = String::from_utf8(right.clone()).unwrap();
      let format = oxnote_store::FOLDER_FORMAT;
      let newer = newer.replace(&format!(":{format}"), &format!(":{}", format + 1));
      me.folder.insert(HEADER.into(), newer.into_bytes());
      let why = StoreError::UnsupportedFormat(format + 1).to_string();
      for _ in 0..2 {
        let found = news(&opened, &me.folder, &seen);
        assert_eq!(
          opened.follow(found, Some(&me.stored)).unwrap_err().to_string(),
          why,
          "{clone}"
        );
        assert_eq!(refusal_of(&opened), Some(why.clone()));
        assert!(!opened.tree_writable() && opened.sync_status().unwrap().problems() > 0);
        assert!(!opened.changed_files().contains(&HEADER.to_string()));
      }
      let away = me.folder.clone();
      me.folder.insert(HEADER.into(), right);
      let found = news(&opened, &me.folder, &away);
      if let Some(stored) = opened.follow(found, Some(&me.stored)).unwrap() {
        me.stored = stored;
      }
      assert_eq!(refusal_of(&opened), None);
      me.save(&mut opened, false);
      let (again, _) = me.open();
      let all = before + 2 + usize::from(clone);
      assert_eq!((strokes(&opened), strokes(&again)), (all, all), "{clone}");
    }
  }

  #[test]
  fn pause_does_not_hide_unsaved_ink_when_the_own_log_disappears() {
    let mut me = Browser {
      folder: notebook_folder("Notes.oxnote/").0.into_iter().collect(),
      ..Browser::default()
    };
    let (mut opened, _) = me.open();
    stroke(&mut opened.editor, 10.);
    me.save(&mut opened, false);
    let seen = me.folder.clone();
    stroke(&mut opened.editor, 50.);
    let expected = strokes(&opened);
    let path = opened.own_log().unwrap() + "/00000000.jsonl";
    me.folder.remove(&path).unwrap();
    me.folder.insert("Notes.oxnote/oxnote.json".into(), b"{".to_vec());
    let found = news(&opened, &me.folder, &seen);
    assert!(opened.follow(found, Some(&me.stored)).is_err());
    assert!(opened.unsaved(false));
    let found = news(&opened, &seen, &me.folder);
    opened.follow(found, Some(&me.stored)).unwrap();
    assert!(opened.unsaved(false));
    assert_eq!(strokes(&opened), expected);
  }

  /// `queued` input counts as unsaved only where it can still be stored.
  #[test]
  fn queued_input_is_unsaved_unless_the_tab_never_had_the_lock() {
    const HEADER: &str = "Notes.oxnote/oxnote.json";
    let mut me = Browser {
      folder: notebook_folder("Notes.oxnote/").0.into_iter().collect(),
      ..Browser::default()
    };
    let (mut opened, device) = me.open();
    stroke(&mut opened.editor, 10.0);
    me.save(&mut opened, false);
    assert!(!opened.unsaved(false) && opened.unsaved(true), "writes");

    // another tab writes the notebook
    let locks = |notebook, devices: &[Uuid]| HeldLocks {
      notebook,
      devices: devices.to_vec(),
      spare: None,
    };
    let notebook = opened.writer().unwrap().notebook;
    let theirs = MemoryInstallation::default();
    theirs.load_json(&me.stored);
    locks(notebook, &[]).give(&theirs);
    let files = me.folder.clone().into_iter().collect();
    let second = open_files(files, Vec::new(), &theirs, Vec::new()).unwrap();
    assert!(second.writer().unwrap().read_only);
    assert!(!second.unsaved(true) && !second.unsaved(false), "never had the lock");

    // paused, the lock still there
    let seen = me.folder.clone();
    let right = me.folder.insert(HEADER.into(), b"{".to_vec()).unwrap();
    let found = news(&opened, &me.folder, &seen);
    assert!(opened.follow(found, Some(&me.stored)).is_err());
    assert!(!opened.unsaved(false) && opened.unsaved(true), "paused");
    let away = me.folder.clone();
    me.folder.insert(HEADER.into(), right);
    let found = news(&opened, &me.folder, &away);
    opened.follow(found, Some(&me.stored)).unwrap();

    // a copy of the browser's profile wrote as this device, and no lock is to be had
    let seen = me.folder.clone();
    let mut clone = me.clone();
    let (mut other, _) = clone.open();
    stroke(&mut other.editor, 40.0);
    clone.save(&mut other, false);
    me.folder = clone.folder.clone();
    let before = strokes(&opened);
    use oxnote_editor::{PointerKind, Sample, Tool};
    opened.editor.set_tool(Tool::Pen).unwrap();
    opened
      .editor
      .pointer_down(PointerKind::Mouse, Sample::new(10.0, 70.0, 0))
      .unwrap();
    opened.editor.pointer_move(&[Sample::new(40.0, 90.0, 16)]).unwrap();
    locks(NotebookId::new(), &[]).give(opened.installation());
    let found = news(&opened, &me.folder, &seen);
    let _ = opened.follow(found, Some(&me.stored));
    assert!(opened.writer().unwrap().read_only);
    assert!(opened.editor.pointer_up().is_err());
    assert!(opened.changed_files().is_empty());
    assert!(
      opened.unsaved(false) && opened.unsaved(true),
      "had the lock and lost it"
    );

    locks(notebook, &[device]).give(opened.installation());
    let found = news(&opened, &me.folder, &me.folder);
    opened.follow(found, Some(&me.stored)).unwrap();
    assert!(!opened.writer().unwrap().read_only);
    assert_eq!(strokes(&opened) - before, 2, "the clone's and the one that waited");
    me.save(&mut opened, false);
    assert!(!opened.unsaved(false));
  }

  #[test]
  fn bytes_of_this_page_are_no_news() {
    let mut me = Browser {
      folder: notebook_folder("Notes.oxnote/").0.into_iter().collect(),
      ..Browser::default()
    };
    let (mut opened, device) = me.open();
    stroke(&mut opened.editor, 10.0);
    // written, but the page could not note it
    let path = opened.changed_files().remove(0);
    let bytes = opened.file(&path).unwrap();
    stroke(&mut opened.editor, 40.0);
    for _ in 0..2 {
      let mut found = FolderNews::default();
      found.files.push((path.clone(), bytes.clone()));
      assert_eq!(opened.follow(found, Some(&me.stored)).unwrap(), None);
    }
    assert_eq!(opened.editor.store().unwrap().device(), device);
    assert_eq!(opened.changed_files(), std::slice::from_ref(&path), "the second stroke");
    opened.mark_saved(&path, opened.file(&path).unwrap().len());
    assert!(opened.changed_files().is_empty());
  }

  #[test]
  fn a_second_tab_reads_until_it_has_the_lock() {
    let mut me = Browser {
      folder: notebook_folder("Notes.oxnote/").0.into_iter().collect(),
      ..Browser::default()
    };
    let (mut first, device) = me.open();
    let before = strokes(&first);
    let header = me.folder["Notes.oxnote/oxnote.json"].clone();
    let (notebook, devices) = lock_candidates(header, &me.stored).unwrap();
    assert_eq!(devices, [device]);
    assert!(lock_candidates(b"{}".to_vec(), &me.stored).is_none());
    let spare = Uuid::from_u128(77);
    let held = |devices: &[Uuid]| HeldLocks {
      notebook,
      devices: devices.to_vec(),
      spare: Some(spare),
    };
    let theirs = MemoryInstallation::default();
    theirs.load_json(&me.stored);
    held(&[spare]).give(&theirs);
    let seen = me.folder.clone();
    let mut second = open_files(seen.clone().into_iter().collect(), Vec::new(), &theirs, Vec::new()).unwrap();
    let writer = second.writer().unwrap();
    assert!(writer.read_only && writer.device == device);
    assert_eq!(refusal_of(&second), Some(StoreError::ReadOnly.to_string()));
    assert!(!second.tree_writable());
    let page = second.editor.index().pages().next().unwrap().id;
    second.editor.open_page(page).unwrap();

    stroke(&mut first.editor, 10.0);
    first
      .insert_file("dot.png", &png(4, 4), Point::new(0.0, 0.0), 50.0)
      .unwrap();
    me.save(&mut first, false);
    held(&[device, spare]).give(second.installation());
    let found = news(&second, &me.folder, &seen);
    me.stored = second.follow(found, Some(&me.stored)).unwrap().unwrap();
    assert_eq!(refusal_of(&second), None);
    assert!(second.tree_writable());
    assert_eq!(second.editor.store().unwrap().device(), device);
    assert_eq!(strokes(&second) - before, 1);
    assert_eq!(second.sync_status().unwrap().problems(), 0, "the new asset is known");
    assert!(second.changed_files().is_empty());
    stroke(&mut second.editor, 40.0);
    me.save(&mut second, false);
    let (again, id) = me.open();
    assert_eq!((id, strokes(&again) - before), (device, 2));
  }

  /// Typed a while ago, so that writing it is due, and the page does that before it does anything else.
  #[test]
  fn what_is_due_to_be_written_in_a_pause_keeps_nothing_from_being_done() {
    const HEADER: &str = "Notes.oxnote/oxnote.json";
    for left in [false, true] {
      let mut me = Browser {
        folder: notebook_folder("Notes.oxnote/").0.into_iter().collect(),
        ..Browser::default()
      };
      let (mut opened, _) = me.open();
      let before = text_of(&opened);
      let ed = &mut opened.editor;
      ed.tick(1_000).unwrap();
      ed.set_tool(oxnote_editor::Tool::Text).unwrap();
      ed.text_click(Point::new(3000.0, 3000.0)).unwrap();
      ed.text_insert("typed").unwrap();
      let seen = me.folder.clone();
      me.folder.insert(HEADER.into(), br#"{"format": 99}"#.to_vec());
      let found = news(&opened, &me.folder, &seen);
      opened.follow(found, Some(&me.stored)).unwrap_err();
      if left {
        assert!(opened.edit(10_000, |e| e.set_tool(oxnote_editor::Tool::Pen)).is_err());
        assert_eq!(opened.editor.tool(), oxnote_editor::Tool::Pen);
      }
      assert!(opened.editor.undoes_waiting());
      let done = opened.undo(20_000).unwrap();
      assert_eq!(done.steps, 1, "left: {left}");
      assert_eq!(text_of(&opened), before);
      // what is stored stays
      assert_eq!(opened.undo(20_000).err().map(|e| e.to_string()), refusal_of(&opened));
    }
  }

  fn text_of(o: &Opened) -> String {
    let page = o.editor.page().unwrap();
    let blocks = page.blocks.iter();
    let mut texts: Vec<String> = blocks
      .filter_map(|b| match &b.content {
        oxnote_core::BlockContent::Text(t) => Some(t.plain_text()),
        _ => None,
      })
      .collect();
    texts.sort();
    texts.join("|")
  }

  fn add_text(o: &mut Opened, y: f32, text: &str) {
    o.editor.set_tool(oxnote_editor::Tool::Text).unwrap();
    o.editor.text_click(Point::new(900.0, y)).unwrap();
    o.editor.text_insert(text).unwrap();
    o.editor.text_blur().unwrap();
    o.editor.set_tool(oxnote_editor::Tool::Pen).unwrap();
  }

  /// This device's log becomes something the page cannot go on with, and comes back later.
  #[test]
  fn unsaved_edits_survive_a_log_that_is_away() {
    for kind in ["placeholder", "unreadable", "both", "vanished", "shortened", "empty"] {
      for many in [false, true] {
        let what = format!("{kind}, {}", if many { "several edits" } else { "one stroke" });
        let mut me = Browser {
          folder: notebook_folder("Notes.oxnote/").0.into_iter().collect(),
          ..Browser::default()
        };
        let (mut opened, _) = me.open();
        // the line that a shortened log keeps
        stroke(&mut opened.editor, 5.0);
        let start = strokes(&opened);
        stroke(&mut opened.editor, 10.0);
        me.save(&mut opened, false);
        let path = opened.own_log().unwrap() + "/00000000.jsonl";
        let log = me.folder[&path].clone();
        let seen = me.folder.clone();
        stroke(&mut opened.editor, 40.0);
        let mut drawn = 2;
        if many {
          add_text(&mut opened, 200.0, "typed");
          stroke(&mut opened.editor, 70.0);
          drawn = 3;
        }
        let text = text_of(&opened);

        me.folder.remove(&path);
        let mut found = match kind {
          "shortened" => {
            let end = log.iter().position(|b| *b == b'\n').unwrap() + 1;
            me.folder.insert(path.clone(), log[..end].to_vec());
            news(&opened, &me.folder, &seen)
          }
          "empty" => {
            me.folder.insert(path.clone(), Vec::new());
            news(&opened, &me.folder, &seen)
          }
          _ => news(&opened, &me.folder, &seen),
        };
        if matches!(kind, "placeholder" | "both") {
          let stub = path.replace("00000000.jsonl", ".00000000.jsonl.icloud");
          found.files.push((stub, b"stub".to_vec()));
        }
        if matches!(kind, "unreadable" | "both") {
          found.gone.clear();
          found.unreadable.push((path.clone(), "not downloaded".into()));
        }
        let away = matches!(kind, "placeholder" | "unreadable" | "both");
        match opened.follow(found, Some(&me.stored)) {
          Ok(new) => {
            assert!(!away, "{what}");
            me.stored = new.expect("a new id");
          }
          Err(e) => assert!(away, "{what}: {e}"),
        }
        if away {
          assert_eq!(strokes(&opened) - start, drawn, "{what}: still shown");
          assert_eq!(text_of(&opened), text, "{what}");
          assert_eq!(
            opened.changed_files(),
            std::slice::from_ref(&path),
            "{what}: still to save"
          );
          assert!(opened.edit_refusal().is_some(), "{what}: edits pause");
          assert!(opened.sync_status().unwrap().problems() > 0, "{what}");
        } else {
          me.save(&mut opened, false);
        }

        // the log is back
        let there = me.folder.clone();
        me.folder.insert(path.clone(), log.clone());
        let found = news(&opened, &me.folder, if away { &seen } else { &there });
        if let Some(new) = opened.follow(found, Some(&me.stored)).unwrap() {
          me.stored = new;
        }
        assert_eq!(refusal_of(&opened), None, "{what}: edits go on");
        assert_eq!(strokes(&opened) - start, drawn, "{what}: all there again");
        stroke(&mut opened.editor, 100.0);
        me.save(&mut opened, false);
        assert_eq!(me.devices(), if away { 2 } else { 3 }, "{what}: ids");
        let (again, _) = me.open();
        assert_eq!(strokes(&again) - start, drawn + 1, "{what}: opened again");
        assert_eq!(text_of(&again), text, "{what}");
        assert_eq!(again.sync_status().unwrap().problems(), 0, "{what}");
      }
    }
  }

  #[test]
  fn an_id_that_another_tab_gave_up_is_not_written_any_more() {
    let mut me = Browser {
      folder: notebook_folder("Notes.oxnote/").0.into_iter().collect(),
      ..Browser::default()
    };
    let (mut opened, device) = me.open();
    let before = strokes(&opened);
    stroke(&mut opened.editor, 10.0);
    me.save(&mut opened, false);
    assert!(!opened.id_lost(&me.stored) && !opened.id_lost(""));
    // another notebook showed that somebody else writes as it
    let mut other = MemoryInstallation::default();
    other.load_json(&me.stored);
    other.replace_device(Some(device), Uuid::from_u128(5)).unwrap();
    me.stored = other.to_json();
    assert!(opened.id_lost(&me.stored));
    stroke(&mut opened.editor, 40.0);
    me.stored = opened.follow(FolderNews::default(), Some(&me.stored)).unwrap().unwrap();
    assert!(!opened.id_lost(&me.stored));
    assert_ne!(opened.editor.store().unwrap().device(), device);
    me.save(&mut opened, false);
    assert_eq!(strokes(&me.open().0) - before, 2);
  }

  /// A browser whose folder came back from a backup: the notebook is written as an id of its own.
  fn restored() -> (Browser, Opened, Uuid) {
    let mut me = Browser {
      folder: notebook_folder("Notes.oxnote/").0.into_iter().collect(),
      ..Browser::default()
    };
    let (mut opened, first) = me.open();
    stroke(&mut opened.editor, 10.0);
    me.save(&mut opened, false);
    let backup = me.folder.clone();
    stroke(&mut opened.editor, 40.0);
    me.save(&mut opened, false);
    me.folder = backup;
    let (opened, own) = me.open();
    assert_ne!(own, first);
    let now = MemoryInstallation::default();
    now.load_json(&me.stored);
    assert_eq!(now.device(), Some(first), "other notebooks keep the browser's id");
    (me, opened, own)
  }

  #[test]
  fn an_id_of_one_notebook_that_another_tab_gave_up_does_not_come_back() {
    for saved in [false, true] {
      let (mut me, mut opened, own) = restored();
      let before = strokes(&opened);
      stroke(&mut opened.editor, 70.0);
      if saved {
        me.save(&mut opened, false);
      }
      // a clashed copy of the notebook
      let mut other = MemoryInstallation::default();
      other.load_json(&me.stored);
      other.forget(own).unwrap();
      me.stored = other.to_json();
      stroke(&mut opened.editor, 100.0);
      assert!(opened.id_lost(&me.stored));
      let new = opened.follow(FolderNews::default(), Some(&me.stored)).unwrap();
      let device = opened.editor.store().unwrap().device();
      assert_ne!(device, own, "saved before: {saved}");
      me.stored = new.expect("a new id to remember");
      opened.note_stored(&me.stored);
      me.save(&mut opened, false);
      let now = MemoryInstallation::default();
      now.load_json(&me.stored);
      let notebook = opened.editor.store().unwrap().notebook_id();
      assert!(!now.knows(notebook, own) && now.knows(notebook, device));
      let (again, id) = me.open();
      assert_eq!((id, strokes(&again) - before), (device, 2));
    }
  }

  /// The browser could not store the new id, or the page had no chance to.
  #[test]
  fn an_id_that_was_never_stored_is_not_taken_for_one_given_up() {
    let mut me = Browser {
      folder: notebook_folder("Notes.oxnote/").0.into_iter().collect(),
      ..Browser::default()
    };
    let (mut opened, _) = me.open();
    stroke(&mut opened.editor, 10.0);
    me.save(&mut opened, false);
    let backup = me.folder.clone();
    stroke(&mut opened.editor, 40.0);
    me.save(&mut opened, false);
    me.folder = backup;
    let not_stored = me.stored.clone();
    let mut opened = me.open_unnoted();
    let own = opened.editor.store().unwrap().device();
    me.stored = not_stored;
    stroke(&mut opened.editor, 70.0);
    assert_eq!(opened.follow(FolderNews::default(), Some(&me.stored)).unwrap(), None);
    assert_eq!(opened.editor.store().unwrap().device(), own);
    me.save(&mut opened, false);
    assert_eq!(me.open().1, own, "stored with the save");
  }

  /// The browser could not store what the open brought, but it had the id before.
  #[test]
  fn an_id_that_was_there_at_the_open_is_given_up_with_another_tab() {
    let (mut me, _, own) = restored();
    let mut opened = me.open_unnoted();
    assert_eq!(opened.editor.store().unwrap().device(), own);
    let mut other = MemoryInstallation::default();
    other.load_json(&me.stored);
    other.forget(own).unwrap();
    me.stored = other.to_json();
    assert!(opened.id_lost(&me.stored));
    opened.follow(FolderNews::default(), Some(&me.stored)).unwrap();
    assert_ne!(opened.editor.store().unwrap().device(), own);
  }

  #[test]
  fn an_id_that_was_never_stored_is_not_lost() {
    let (mut me, _, own) = restored();
    let other = MemoryInstallation::default();
    other.load_json(&me.stored);
    other.clone().forget(own).unwrap();
    me.stored = other.to_json();
    let opened = me.open_unnoted();
    assert_ne!(opened.editor.store().unwrap().device(), own);
    assert!(!opened.id_lost(&other.to_json()));
  }

  #[test]
  fn a_follow_that_fails_keeps_the_other_unreadable_logs_listed() {
    let (files, _) = notebook_folder("Notes.oxnote/");
    let other = format!("log/{}/00000000.jsonl", Uuid::from_u128(9));
    let away = vec![(format!("Notes.oxnote/{other}"), "not downloaded".to_string())];
    let mut opened = open_files(files, away, &installation(), Vec::new()).unwrap();
    let page = opened.editor.index().pages().next().unwrap().id;
    opened.editor.open_page(page).unwrap();
    stroke(&mut opened.editor, 10.0);
    let listed = |o: &Opened| o.sync_status().unwrap().unreadable.iter().any(|u| u.path == other);
    assert!(listed(&opened));
    let found = FolderNews {
      unreadable: vec![(opened.changed_files().remove(0), "locked".into())],
      ..FolderNews::default()
    };
    opened.follow(found, None).unwrap_err();
    assert!(listed(&opened), "nothing changed");
    opened.follow(FolderNews::default(), None).unwrap();
    assert!(!listed(&opened), "the news says it again if it is still so");
  }

  #[test]
  fn a_log_that_cannot_be_read_changes_nothing() {
    let mut opened = opened_notebook();
    stroke(&mut opened.editor, 10.0);
    let changed = opened.changed_files();
    let found = FolderNews {
      unreadable: vec![(changed[0].clone(), "not downloaded".into())],
      ..FolderNews::default()
    };
    assert_eq!(
      opened.follow(found, None).map_err(|e| e.to_string()),
      Err(StoreError::OwnLogUnreadable.to_string())
    );
    assert_eq!(opened.changed_files(), changed);
    assert_eq!(refusal_of(&opened), Some(StoreError::OwnLogUnreadable.to_string()));
  }

  #[test]
  fn a_copied_browser_profile_takes_a_new_device_id() {
    let mut me = Browser {
      folder: notebook_folder("Notes.oxnote/").0.into_iter().collect(),
      ..Browser::default()
    };
    let (mut opened, first) = me.open();
    stroke(&mut opened.editor, 10.0);
    me.save(&mut opened, false);
    let mut clone = me.clone();
    let (mut theirs, device) = clone.open();
    assert_eq!(device, first);
    stroke(&mut theirs.editor, 40.0);
    clone.save(&mut theirs, false);
    // the sync client brings the clone's longer log
    me.folder = clone.folder.clone();
    let (mut opened, new) = me.open();
    assert_ne!(new, first);
    stroke(&mut opened.editor, 70.0);
    me.save(&mut opened, false);
    assert_eq!((me.open().1, me.devices()), (new, 3));
  }

  #[test]
  fn notebook_folder_opens_as_a_store_wherever_it_sits() {
    let (files, original) = notebook_folder("picked/Notes.oxnote/");
    let mut opened = open_files(files, Vec::new(), &installation(), Vec::new()).unwrap();
    assert_eq!(opened.editor.materialize().unwrap(), original);
    let hash = &original.assets.values().next().unwrap().hash;
    assert!(opened.assets().asset_bytes(hash).is_some());
    assert!(opened.changed_files().is_empty());
  }

  #[test]
  fn edits_show_up_as_changed_files_to_save() {
    let (files, original) = notebook_folder("Notes.oxnote/");
    let mut opened = open_files(files, Vec::new(), &installation(), Vec::new()).unwrap();
    let page = original.pages().next().unwrap().id;
    let ed = &mut opened.editor;
    ed.open_page(page).unwrap();
    ed.set_tool(oxnote_editor::Tool::Pen).unwrap();
    ed.pointer_down(
      oxnote_editor::PointerKind::Mouse,
      oxnote_editor::Sample::new(10.0, 10.0, 0),
    )
    .unwrap();
    ed.pointer_move(&[oxnote_editor::Sample::new(40.0, 30.0, 16)]).unwrap();
    ed.pointer_up().unwrap();
    let changed = opened.changed_files();
    assert_eq!(changed.len(), 1, "{changed:?}");
    assert!(
      changed[0].starts_with(&format!("Notes.oxnote/log/{DEVICE}/")),
      "{changed:?}"
    );
    let log = String::from_utf8(opened.file(&changed[0]).unwrap()).unwrap();
    assert!(log.contains("add_strokes"));
    assert!(opened.file("elsewhere/log").is_none());
    opened.mark_saved(&changed[0], log.len());
    assert!(opened.changed_files().is_empty(), "saved files are not listed again");
  }

  fn stroke(ed: &mut Editor<PageStorage>, y: f32) {
    use oxnote_editor::{PointerKind, Sample, Tool};
    ed.set_tool(Tool::Pen).unwrap();
    ed.pointer_down(PointerKind::Mouse, Sample::new(10.0, y, 0)).unwrap();
    ed.pointer_move(&[Sample::new(40.0, y + 20.0, 16)]).unwrap();
    ed.pointer_up().unwrap();
  }

  fn command(opened: &mut Opened, command: serde_json::Value) -> Result<String, String> {
    let done = opened.tree_edit(&command.to_string(), 5_000);
    done.map(|id| id.to_string()).map_err(|e| e.why.to_string())
  }

  fn rows(opened: &Opened) -> Vec<serde_json::Value> {
    let rows = serde_json::to_value(tree_from_index(&opened.editor.index()).0).unwrap();
    rows.as_array().unwrap().clone()
  }

  #[test]
  fn tree_commands_from_json() {
    use serde_json::json;
    let mut opened = opened_notebook();
    let first = rows(&opened)[1]["id"].clone();
    let group = command(&mut opened, json!({"do": "new_group", "parent": null, "name": "G"})).unwrap();
    let new = json!({"do": "new_section", "parent": group, "after": null, "name": "S"});
    let section = command(&mut opened, new).unwrap();
    let new = json!({"do": "new_section", "parent": group, "after": section, "name": "T"});
    let second = command(&mut opened, new).unwrap();
    let page = command(&mut opened, json!({"do": "new_page", "section": section})).unwrap();
    let sub = command(&mut opened, json!({"do": "new_subpage", "of": page})).unwrap();
    let next = command(&mut opened, json!({"do": "new_page", "after": page})).unwrap();
    command(&mut opened, json!({"do": "rename", "id": page, "name": " Title "})).unwrap();
    command(&mut opened, json!({"do": "indent", "id": next})).unwrap();
    let all = rows(&opened);
    let at = all.iter().position(|r| r["id"] == group.as_str()).unwrap();
    let base = all[at + 2]["page"].as_u64().unwrap();
    let row = |id: &str, kind: &str, depth: u64, label: &str, page: Option<u64>| json!({"id": id, "kind": kind, "depth": depth, "label": label, "page": page.map(|p| base + p), "color": null});
    assert_eq!(
      all[at..],
      [
        row(&group, "group", 0, "G", None),
        row(&section, "section", 1, "S", None),
        row(&page, "page", 2, "Title", Some(0)),
        row(&sub, "page", 3, "", Some(1)),
        row(&next, "page", 3, "", Some(2)),
        row(&second, "section", 1, "T", None),
      ]
    );
    let facts: serde_json::Value = serde_json::from_str(&opened.tree_facts(&group, 0).unwrap()).unwrap();
    let revision = &facts["revision"];
    assert!(revision.as_str().is_some_and(|r| r.len() == 16));
    assert_eq!(
      facts,
      json!({"pages": 3, "strokes": 0, "sections": 2, "revision": revision})
    );
    command(&mut opened, json!({"do": "outdent", "id": next})).unwrap();
    assert_eq!(opened.changed_files().len(), 1);
    assert!(opened.unsaved(false));
    command(&mut opened, json!({"do": "delete", "id": group})).unwrap();
    assert_eq!(rows(&opened).len(), at);

    // refused in words, and nothing is written
    let written = opened.editor.store().unwrap().op_count();
    let refused = [
      (
        json!({"do": "delete", "id": group}),
        "this page, section or group does not exist any more",
      ),
      (
        json!({"do": "indent", "id": first}),
        "this page cannot be indented: the page above it is not on its level",
      ),
      (
        json!({"do": "new_group", "parent": null, "name": " "}),
        "a section or group needs a name",
      ),
      (json!({"do": "new_page"}), "new_page needs either after or section"),
    ];
    for (json, why) in refused {
      assert_eq!(command(&mut opened, json).unwrap_err(), why);
    }
    assert!(command(&mut opened, json!({"do": "fly"})).is_err());
    assert_eq!(opened.editor.store().unwrap().op_count(), written);
    assert!(opened.tree_facts("nonsense", 0).is_err());
  }

  fn facts(opened: &mut Opened, id: &str) -> serde_json::Value {
    serde_json::from_str(&opened.tree_facts(id, 5_000).unwrap()).unwrap()
  }

  #[test]
  fn a_deleted_entry_is_told_from_a_missing_one() {
    use serde_json::json;
    let mut opened = opened_notebook();
    let group = command(&mut opened, json!({"do": "new_group", "parent": null, "name": "G"})).unwrap();
    let new = json!({"do": "new_section", "parent": group, "after": null, "name": "S"});
    let section = command(&mut opened, new).unwrap();
    let page = command(&mut opened, json!({"do": "new_page", "section": section})).unwrap();
    let all = [&group, &section, &page];
    assert!(all.iter().all(|id| !opened.entry_deleted(id)));
    let logs: Vec<_> = opened.changed_files();
    assert_eq!(logs.len(), 1);
    command(&mut opened, json!({"do": "delete", "id": group})).unwrap();
    assert!(all.iter().all(|id| opened.entry_deleted(id)), "with what is in it");
    assert!(!opened.entry_deleted(&Uuid::new_v4().to_string()));
    assert!(!opened.entry_deleted("no id"));

    // the log that made them is not there: nothing says that they are deleted
    let (files, _) = notebook_folder("Notes.oxnote/");
    let without = open_files(files, Vec::new(), &installation(), Vec::new()).unwrap();
    assert!(all.iter().all(|id| !without.entry_deleted(id)));
  }

  #[test]
  fn a_newer_header_pauses_edits_although_this_devices_log_cannot_be_read() {
    let mut opened = opened_notebook();
    stroke(&mut opened.editor, 10.0);
    let log = opened.changed_files().remove(0);
    let (files, _) = notebook_folder("Notes.oxnote/");
    let header = "Notes.oxnote/oxnote.json".to_string();
    let right = files.into_iter().find(|(p, _)| *p == header).unwrap().1;
    let now = format!("\"format\":{}", oxnote_store::FOLDER_FORMAT);
    let text = String::from_utf8(right.clone()).unwrap();
    assert!(text.contains(&now), "{text}");
    let newer = text.replace(&now, "\"format\":99").into_bytes();
    let found = |bytes: Vec<u8>, away: bool| FolderNews {
      files: vec![(header.clone(), bytes)],
      unreadable: away
        .then(|| (log.clone(), "not downloaded".into()))
        .into_iter()
        .collect(),
      ..FolderNews::default()
    };
    let newer_format = Some(StoreError::UnsupportedFormat(99).to_string());
    opened.follow(found(newer, true), None).unwrap_err();
    assert_eq!(refusal_of(&opened), newer_format);
    let changed = opened.changed_files();
    assert!(
      command(
        &mut opened,
        serde_json::json!({"do": "new_group", "parent": null, "name": "G"})
      )
      .is_err()
    );
    assert_eq!(opened.changed_files(), changed);
    // the log is back: the header that was refused still counts
    let _ = opened.follow(FolderNews::default(), None);
    assert_eq!(refusal_of(&opened), newer_format);
    opened.follow(found(right, false), None).unwrap();
    assert_eq!(refusal_of(&opened), None);
  }

  #[test]
  fn a_delete_that_was_asked_about_before_a_change_deletes_nothing() {
    use oxnote_editor::{PointerKind, Sample};
    use serde_json::json;
    let mut opened = opened_notebook();
    let page = rows(&opened)[1]["id"].as_str().unwrap().to_string();
    let asked = facts(&mut opened, &page);
    command(&mut opened, json!({"do": "rename", "id": page, "name": "Other"})).unwrap();
    let written = opened.editor.store().unwrap().op_count();
    let there = rows(&opened);
    let delete = |revision: &serde_json::Value| json!({"do": "delete", "id": page, "expect": revision}).to_string();
    let refused = opened.tree_edit(&delete(&asked["revision"]), 5_000).unwrap_err();
    assert_eq!(refused.code, Some("changed"));
    assert_eq!(
      (opened.editor.store().unwrap().op_count(), rows(&opened)),
      (written, there)
    );

    // what is being drawn is stored all the same
    opened.editor.open_page(PageId(page.parse().unwrap())).unwrap();
    let asked = facts(&mut opened, &page);
    opened
      .editor
      .pointer_down(PointerKind::Mouse, Sample::new(10.0, 10.0, 0))
      .unwrap();
    opened.editor.pointer_move(&[Sample::new(40.0, 30.0, 16)]).unwrap();
    let refused = opened.tree_edit(&delete(&asked["revision"]), 5_000).unwrap_err();
    assert_eq!(refused.code, Some("changed"));
    let now = facts(&mut opened, &page);
    assert_eq!(now["strokes"], asked["strokes"].as_u64().unwrap() + 1);
    assert!(opened.editor.store().unwrap().op_count() > written);
    let asked = facts(&mut opened, &page);
    opened.tree_edit(&delete(&asked["revision"]), 5_000).unwrap();
    // it is gone: that is a change as well
    let refused = opened.tree_edit(&delete(&asked["revision"]), 5_000).unwrap_err();
    assert_eq!(refused.code, Some("changed"));
  }

  #[test]
  fn facts_have_what_is_still_being_drawn() {
    use oxnote_editor::{PointerKind, Sample};
    let mut opened = opened_notebook();
    let page = rows(&opened)[1]["id"].as_str().unwrap().to_string();
    let ed = &mut opened.editor;
    ed.open_page(PageId(page.parse().unwrap())).unwrap();
    let before = ed.tree_facts(page.parse().unwrap()).unwrap().strokes;
    ed.pointer_down(PointerKind::Mouse, Sample::new(10.0, 10.0, 0)).unwrap();
    ed.pointer_move(&[Sample::new(40.0, 30.0, 16)]).unwrap();
    assert_eq!(facts(&mut opened, &page)["strokes"], before + 1);
  }

  #[test]
  fn a_paste_is_for_the_text_box_it_was_asked_in() {
    use oxnote_editor::{Motion, Tool};
    let mut opened = opened_notebook();
    let page = rows(&opened)[1]["id"].as_str().unwrap().parse().unwrap();
    opened.editor.open_page(PageId(page)).unwrap();
    assert_eq!(opened.text_target(), None);
    opened.editor.set_tool(Tool::Text).unwrap();
    opened.editor.text_click(Point::new(2000.0, 2000.0)).unwrap();
    opened.editor.text_insert("one two").unwrap();
    let mut seen = vec![opened.text_target()];
    let changes: [fn(&mut Editor<PageStorage>); 4] = [
      |e| e.text_move(Motion::DocStart, true).unwrap(),
      |e| e.text_move(Motion::DocEnd, false).unwrap(),
      |e| e.text_insert("!").unwrap(),
      |e| e.text_click(Point::new(2000.0, 4000.0)).unwrap(),
    ];
    for (i, change) in changes.into_iter().enumerate() {
      change(&mut opened.editor);
      let now = opened.text_target();
      assert!(now.is_some());
      // back where it was, with nothing selected as before
      assert_eq!(seen.iter().position(|s| *s == now), (i == 1).then_some(0), "{i}");
      seen.push(now);
    }
    opened.editor.tick(10_000).unwrap();
    assert_eq!(
      opened.text_target().as_ref(),
      seen[4].as_ref(),
      "writing it changes nothing"
    );
    opened.editor.text_blur().unwrap();
    assert_eq!(opened.text_target(), None);
  }

  #[test]
  fn a_section_row_has_its_colour() {
    let mut index = Notebook::new("n").index();
    index.entries.push(IndexEntry::Section(oxnote_core::IndexSection {
      id: SectionId::new(),
      name: "S".into(),
      color: Some(Color::rgb(255, 10, 0)),
      pages: Vec::new(),
    }));
    assert_eq!(tree_from_index(&index).0[0].color.as_deref(), Some("#ff0a00"));
  }

  #[test]
  fn tree_commands_are_refused_where_nothing_can_be_saved() {
    use serde_json::json;
    let new = json!({"do": "new_group", "parent": null, "name": "G"});
    let mut opened = opened_notebook();
    assert!(opened.tree_writable());
    opened.pause("not downloaded");
    assert!(!opened.tree_writable());
    assert_eq!(
      command(&mut opened, new.clone()).unwrap_err(),
      StoreError::OwnLogUnreadable.to_string()
    );
    assert!(opened.changed_files().is_empty());
    let files = folder(&testdata("onenote-rs/New Section Group"), "New Section Group/");
    let mut onenote = open_files(files, Vec::new(), &installation(), Vec::new()).unwrap();
    assert!(!onenote.tree_writable());
    assert_eq!(
      command(&mut onenote, new).unwrap_err(),
      oxnote_editor::EditorError::ReadOnly.to_string()
    );
  }

  #[test]
  fn edits_while_saving_stay_unsaved() {
    let mut opened = opened_notebook();
    stroke(&mut opened.editor, 10.0);
    let changed = opened.changed_files();
    let written = opened.file(&changed[0]).unwrap();
    // the page writes those bytes; meanwhile another stroke lands in the log
    stroke(&mut opened.editor, 60.0);
    opened.mark_saved(&changed[0], written.len());
    assert_eq!(opened.changed_files(), changed, "the second stroke still needs saving");
    let now = opened.file(&changed[0]).unwrap();
    assert!(now.len() > written.len());
    opened.mark_saved(&changed[0], now.len());
    assert!(opened.changed_files().is_empty());
    opened.mark_saved("elsewhere/log", 3);
    assert!(
      opened.changed_files().is_empty(),
      "paths outside the notebook are ignored"
    );
  }

  fn png(w: u32, h: u32) -> Vec<u8> {
    let mut out = Vec::new();
    image::RgbaImage::from_pixel(w, h, image::Rgba([0, 0, 0, 255]))
      .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
      .unwrap();
    out
  }

  pub(crate) fn opened_notebook() -> Opened {
    let (files, original) = notebook_folder("Notes.oxnote/");
    let mut opened = open_files(files, Vec::new(), &installation(), Vec::new()).unwrap();
    opened.editor.open_page(original.pages().next().unwrap().id).unwrap();
    opened
  }

  #[test]
  fn inserting_an_image_writes_an_asset_and_a_block() {
    let mut opened = opened_notebook();
    let inserted = opened
      .insert_file("dot.png", &png(200, 100), Point::new(10.0, 20.0), 50.0)
      .unwrap();
    let Inserted::Image(id) = inserted else {
      panic!("{inserted:?}")
    };
    let block = opened.editor.block(id).unwrap();
    assert_eq!(block.position, Point::new(10.0, 20.0));
    let BlockContent::Image(img) = &block.content else {
      panic!("{:?}", block.content)
    };
    assert_eq!(img.size, Some(Size::new(50.0, 25.0)));
    assert!(opened.editor.page().unwrap().blocks.iter().any(|b| b.id == id));
    let changed = opened.changed_files();
    assert_eq!(changed.len(), 2, "{changed:?}");
    let asset = changed
      .iter()
      .find_map(|p| p.strip_prefix("Notes.oxnote/assets/"))
      .expect("an asset");
    let (dir, name) = asset.split_once('/').unwrap();
    let hex = |s: &str, n: usize| s.len() == n && s.bytes().all(|b| b.is_ascii_hexdigit());
    assert!(hex(dir, 2) && hex(name, 64), "{asset}");
    assert!(
      changed
        .iter()
        .any(|p| p.starts_with(&format!("Notes.oxnote/log/{DEVICE}/")))
    );
  }

  #[test]
  fn inserting_a_pdf_stacks_its_pages() {
    let mut opened = opened_notebook();
    let bytes = std::fs::read(testdata("pdf/lecture-v1.pdf")).unwrap();
    let pages = oxnote_pdf::open(bytes.clone()).unwrap().page_count();
    let inserted = opened
      .insert_file("lecture.pdf", &bytes, Point::new(0.0, 0.0), 400.0)
      .unwrap();
    let Inserted::Pdf(pdf) = inserted else {
      panic!("{inserted:?}")
    };
    assert_eq!(pdf.blocks.len(), pages as usize);
    assert!(pages > 1);
  }

  #[test]
  fn inserting_text_is_refused() {
    let mut opened = opened_notebook();
    let err = opened
      .insert_file("notes.txt", b"hello", Point::new(0.0, 0.0), 400.0)
      .unwrap_err();
    assert_eq!(err.to_string(), "notes.txt: not an image or PDF");
    assert!(opened.changed_files().is_empty());
  }

  /// A BMP header only (no pixel data) of `w` x `h` pixels.
  fn bmp_header(w: i32, h: i32) -> Vec<u8> {
    let mut out = b"BM".to_vec();
    for v in [0u32, 0, 54, 40] {
      out.extend(v.to_le_bytes());
    }
    out.extend(w.to_le_bytes());
    out.extend(h.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(24u16.to_le_bytes());
    out.extend([0u8; 24]);
    out
  }

  #[test]
  fn inserting_a_huge_image_is_refused_before_decoding() {
    assert_eq!(oxnote_canvas::image_size(&bmp_header(9000, 8000)), Some((9000, 8000)));
    let mut opened = opened_notebook();
    let err = opened
      .insert_file("huge.bmp", &bmp_header(9000, 8000), Point::new(0.0, 0.0), 400.0)
      .unwrap_err();
    assert_eq!(
      err.to_string(),
      "huge.bmp: image too large (9000 x 8000 pixels, at most 64 megapixels)"
    );
    assert!(opened.changed_files().is_empty());
  }

  #[test]
  fn inserting_into_onenote_import_is_read_only() {
    let files = folder(&testdata("onenote-rs/New Section Group"), "New Section Group/");
    let mut opened = open_files(files, Vec::new(), &installation(), Vec::new()).unwrap();
    let page = opened.editor.index().pages().next().unwrap().id;
    opened.editor.open_page(page).unwrap();
    let err = opened
      .insert_file("dot.png", &png(4, 4), Point::new(0.0, 0.0), 400.0)
      .unwrap_err();
    assert_eq!(err.to_string(), oxnote_editor::EditorError::ReadOnly.to_string());
  }

  fn problem_lines(status: &SyncStatus) -> Vec<String> {
    status
      .lines()
      .into_iter()
      .filter(|l| l.level == oxnote_store::Level::Problem)
      .map(|l| l.text)
      .collect()
  }

  #[test]
  fn sync_status_of_a_folder_with_a_missing_asset() {
    let (mut files, _) = notebook_folder("Notes.oxnote/");
    let at = files.iter().position(|(p, _)| p.contains("/assets/")).unwrap();
    let (gone, _) = files.remove(at);
    let opened = open_files(files, Vec::new(), &installation(), Vec::new()).unwrap();
    let status = opened.sync_status().unwrap();
    assert_eq!(status.problems(), 1, "{:?}", status.lines());
    assert_eq!(status.summary(), "1 sync problem");
    let rel = gone.strip_prefix("Notes.oxnote/").unwrap();
    assert_eq!(problem_lines(&status), [format!("asset {rel}: missing")]);
    assert!(opened.edit_refusal().is_none());
  }

  #[test]
  fn unreadable_files_from_the_page_are_listed() {
    let (files, _) = notebook_folder("picked/Notes.oxnote/");
    let other = uuid::Uuid::from_u128(9);
    let asset = files
      .iter()
      .find_map(|(p, _)| {
        p.strip_prefix("picked/Notes.oxnote/")
          .filter(|r| r.starts_with("assets/"))
      })
      .unwrap()
      .to_string();
    let files: Vec<_> = files.into_iter().filter(|(p, _)| !p.ends_with(&asset)).collect();
    let unreadable = vec![
      (
        format!("picked/Notes.oxnote/log/{other}/00000000.jsonl"),
        "not downloaded".to_string(),
      ),
      ("picked/Notes.oxnote/notes.txt".to_string(), "locked".to_string()),
      (format!("picked/Notes.oxnote/{asset}"), "not downloaded".to_string()),
      ("picked/elsewhere.txt".to_string(), "locked".to_string()),
    ];
    let opened = open_files(files, unreadable, &installation(), Vec::new()).unwrap();
    let status = opened.sync_status().unwrap();
    let paths: Vec<_> = status.unreadable.iter().map(|u| u.path.as_str()).collect();
    let segment = format!("log/{other}/00000000.jsonl");
    assert_eq!(
      paths,
      [segment.as_str(), "notes.txt"],
      "the asset is listed once, as an asset"
    );
    assert_eq!(status.problems(), 3, "{:?}", status.lines());
    let lines = problem_lines(&status);
    assert!(
      lines.contains(&format!("{segment}: cannot be read: not downloaded")),
      "{lines:?}"
    );
    assert!(
      lines.contains(&"notes.txt: cannot be read: locked".to_string()),
      "{lines:?}"
    );
    assert!(
      lines.contains(&format!("asset {asset}: cannot be read: not downloaded")),
      "{lines:?}"
    );
    assert!(
      opened.warnings.iter().any(|w| w.contains(&segment)),
      "{:?}",
      opened.warnings
    );
    assert!(
      opened.edit_refusal().is_none(),
      "another device's log does not pause edits"
    );
  }

  #[test]
  fn conflict_copies_in_the_picked_folder_are_read_and_never_changed() {
    let (mut files, original) = notebook_folder("Notes.oxnote/");
    let title = |seq: u32, title: &str| {
      let op = format!(r#"{{"type":"set_notebook","name":"{title}"}}"#);
      format!("{{\"seq\":{seq},\"clock\":9000,\"time\":0,\"op\":{op}}}\n").into_bytes()
    };
    let copies = [
      format!("Notes.oxnote/log/{DEVICE}/00000000 (1).jsonl"),
      format!("Notes.oxnote/log/{DEVICE}/00000000-LAPTOP.jsonl"),
    ];
    files.push((copies[0].clone(), title(9000, "one")));
    files.push((copies[1].clone(), title(9000, "two")));
    let mut opened = open_files(files, Vec::new(), &installation(), Vec::new()).unwrap();
    assert_ne!(opened.editor.meta().name, original.name);
    let lines = problem_lines(&opened.sync_status().unwrap());
    assert!(
      lines.iter().any(|l| l.contains("device id used by two installations")),
      "{lines:?}"
    );
    assert!(opened.edit_refusal().is_none());
    // somebody else wrote as this browser: it goes on under an id of its own
    assert_ne!(opened.editor.store().unwrap().device(), DEVICE);
    let op = oxnote_store::Op::SetNotebook {
      name: Some("three".into()),
      color: None,
    };
    opened.editor.store_mut().unwrap().apply(vec![op], 1).unwrap();
    let changed = opened.changed_files();
    assert_eq!(changed.len(), 1, "{changed:?}");
    assert!(!copies.contains(&changed[0]), "{changed:?}");
  }

  #[test]
  fn edits_pause_while_this_devices_log_is_unreadable() {
    let (files, original) = notebook_folder("Notes.oxnote/");
    let own = format!("Notes.oxnote/log/{DEVICE}/00000000.jsonl");
    let mut opened = open_files(files, vec![(own, "not downloaded".into())], &installation(), Vec::new()).unwrap();
    assert_eq!(
      refusal_of(&opened).as_deref(),
      Some("this device's log cannot be read right now, edits are paused until it can")
    );
    let status = opened.sync_status().unwrap();
    assert!(!status.writable);
    assert!(
      problem_lines(&status).contains(&"edits paused: this device's log cannot be read".to_string()),
      "{:?}",
      status.lines()
    );
    opened.editor.open_page(original.pages().next().unwrap().id).unwrap();
    let err = opened
      .insert_file("dot.png", &png(4, 4), Point::new(0.0, 0.0), 400.0)
      .unwrap_err();
    assert_eq!(err.to_string(), StoreError::OwnLogUnreadable.to_string());
    assert!(
      opened.changed_files().is_empty(),
      "nothing is written into the unreadable log"
    );
  }

  #[test]
  fn onenote_import_has_no_sync_status() {
    let files = folder(&testdata("onenote-rs/New Section Group"), "New Section Group/");
    let opened = open_files(
      files,
      vec![("New Section Group/x.one".into(), "locked".into())],
      &installation(),
      Vec::new(),
    )
    .unwrap();
    assert!(opened.sync_status().is_none());
    assert!(opened.edit_refusal().is_none());
    assert!(
      opened
        .warnings
        .iter()
        .any(|w| w == "New Section Group/x.one: cannot be read: locked")
    );
  }

  type Files = Vec<(String, Vec<u8>)>;

  /// `files` with every asset left out, and the assets as (path, size) for [`open_files`].
  fn split_assets(files: Files) -> (Files, Files) {
    files.into_iter().partition(|(p, _)| !p.contains("/assets/"))
  }

  fn sizes(assets: &[(String, Vec<u8>)]) -> Vec<(String, u64)> {
    assets.iter().map(|(p, b)| (p.clone(), b.len() as u64)).collect()
  }

  #[test]
  fn lazy_assets_report_sync_status_without_reading_bytes() {
    let (files, original) = notebook_folder("Notes.oxnote/");
    let (files, assets) = split_assets(files);
    assert!(!assets.is_empty());
    let mut opened = open_files(files.clone(), Vec::new(), &installation(), sizes(&assets)).unwrap();
    let status = opened.sync_status().unwrap();
    assert_eq!(status.problems(), 0, "{:?}", status.lines());
    let storage = || opened.editor.store().unwrap().storage();
    assert!(
      storage().files().keys().all(|p| !p.starts_with("assets/")),
      "no asset bytes read"
    );
    assert_eq!(storage().lazy_bytes(), 0);
    let (path, bytes) = &assets[0];
    let rel = path.strip_prefix("Notes.oxnote/").unwrap();
    assert!(storage().has_asset_meta(rel));
    let hash = &original.assets.values().next().unwrap().hash;
    assert!(opened.assets().has_asset(hash));
    assert!(matches!(opened.asset_fetch(hash), AssetFetch::Lazy(p) if p == *path));

    // a size that does not match is reported, an asset not listed at all is missing
    let mut wrong = sizes(&assets);
    wrong[0].1 -= 1;
    let short = open_files(files.clone(), Vec::new(), &installation(), wrong).unwrap();
    let lines = problem_lines(&short.sync_status().unwrap());
    assert_eq!(
      lines,
      [format!(
        "asset {rel}: incomplete ({} of {} bytes)",
        bytes.len() - 1,
        bytes.len()
      )]
    );
    let none = open_files(files.clone(), Vec::new(), &installation(), Vec::new()).unwrap();
    assert_eq!(
      problem_lines(&none.sync_status().unwrap()),
      [format!("asset {rel}: missing")]
    );

    // fetched bytes are read-only: nothing to save
    opened.provide_asset(path, bytes.clone());
    assert!(matches!(opened.asset_fetch(hash), AssetFetch::Here(b) if b == *bytes));
    assert!(opened.changed_files().is_empty(), "{:?}", opened.changed_files());
    assert_eq!(
      opened.editor.store().unwrap().storage().lazy_bytes(),
      bytes.len() as u64
    );

    // clean bytes above the budget go, oldest first; a new asset of this device stays until saved
    opened.editor.open_page(original.pages().next().unwrap().id).unwrap();
    opened
      .insert_file("dot.png", &png(4, 4), Point::new(0.0, 0.0), 50.0)
      .unwrap();
    let unsaved = opened.changed_files();
    assert_eq!(unsaved.len(), 2, "{unsaved:?}");
    let big = |i: u8| {
      (
        format!("Notes.oxnote/assets/{i:02x}/{}", "0".repeat(64)),
        vec![i; 12 << 20],
      )
    };
    let mut opened = {
      let mut lazy = sizes(&assets);
      lazy.extend((1..=3).map(|i| (big(i).0, 12 << 20)));
      let mut o = open_files(files, Vec::new(), &installation(), lazy).unwrap();
      o.editor.open_page(original.pages().next().unwrap().id).unwrap();
      o.insert_file("dot.png", &png(4, 4), Point::new(0.0, 0.0), 50.0)
        .unwrap();
      o
    };
    for i in 1..=3 {
      let (p, b) = big(i);
      opened.provide_asset(&p, b);
    }
    let storage = opened.editor.store().unwrap().storage();
    assert_eq!(DEFAULT_WEB_ASSET_BYTES, 32 << 20);
    assert_eq!(storage.lazy_bytes(), 24 << 20, "the oldest went");
    let first = big(1).0;
    let first = first.strip_prefix("Notes.oxnote/").unwrap();
    assert!(!storage.files().contains_key(first) && storage.has_asset_meta(first));
    assert_eq!(
      storage.len(first).unwrap(),
      Some(12 << 20),
      "still listed with its size"
    );
    assert_eq!(opened.changed_files(), unsaved, "the new asset and the log stay");
  }

  #[test]
  fn lazy_pdf_retries_without_blacklisting() {
    let mut opened = opened_notebook();
    let bytes = std::fs::read(testdata("pdf/lecture-v1.pdf")).unwrap();
    opened
      .insert_file("lecture.pdf", &bytes, Point::new(0.0, 0.0), 400.0)
      .unwrap();
    let files: Vec<_> = opened
      .editor
      .store()
      .unwrap()
      .storage()
      .files()
      .iter()
      .map(|(p, b)| (format!("Notes.oxnote/{p}"), b.clone()))
      .collect();
    let (files, assets) = split_assets(files);
    let mut opened = open_files(files.clone(), Vec::new(), &installation(), sizes(&assets)).unwrap();
    let doc = opened.editor.meta().documents[0].clone();
    let hash = opened.editor.meta().assets[&doc.asset].hash;
    let path = format!("Notes.oxnote/{}", oxnote_store::asset_path(&hash));
    // listed but not read yet: pending, not missing, so the tile is asked for again once the bytes are here
    assert!(matches!(opened.asset_fetch(&hash), AssetFetch::Lazy(p) if p == path));
    opened.provide_asset(&path, bytes.clone());
    assert!(matches!(opened.asset_fetch(&hash), AssetFetch::Here(b) if b == bytes));
    assert!(opened.changed_files().is_empty());
    // not listed: missing
    assert!(matches!(
      opened.asset_fetch(&oxnote_core::ContentHash::of(b"elsewhere")),
      AssetFetch::Missing
    ));
    // the browser could not read it after all: missing from now on, and reported
    let mut again = open_files(files, Vec::new(), &installation(), sizes(&assets)).unwrap();
    again.asset_unavailable(&path, "not downloaded");
    assert!(matches!(again.asset_fetch(&hash), AssetFetch::Missing));
    let rel = path.strip_prefix("Notes.oxnote/").unwrap();
    assert_eq!(
      problem_lines(&again.sync_status().unwrap()),
      [format!("asset {rel}: cannot be read: not downloaded")]
    );
  }

  #[test]
  fn nothing_readable_is_an_error() {
    assert!(open_files(Vec::new(), Vec::new(), &installation(), Vec::new()).is_err());
    assert!(
      open_files(
        vec![("notes.txt".into(), b"hi".to_vec())],
        Vec::new(),
        &installation(),
        Vec::new()
      )
      .is_err()
    );
  }

  #[test]
  fn open_files_imports_onenote_backup_folder() {
    let older = std::fs::read(testdata("onenote-rs/New Section 1.one")).unwrap();
    let newer = std::fs::read(testdata("onenote-oracle/page-backgrounds.one")).unwrap();
    let files = vec![
      ("Backup/Physics (On 2025-11-01).one".into(), newer),
      ("Backup/Physics (On 2025-11-15).one".into(), older.clone()),
      ("Backup/Lectures/Week 1 (Am 01.11.2025).one".into(), older),
      ("Backup/Lectures/Week 1 (Am 15.11.2025).one".into(), b"corrupt".to_vec()),
    ];
    let opened = open_files(files, Vec::new(), &installation(), Vec::new()).unwrap();
    let (rows, pages) = tree_from_index(&opened.editor.index());
    let labels: Vec<&str> = rows
      .iter()
      .filter(|r| r.page.is_none())
      .map(|r| r.label.as_str())
      .collect();
    assert_eq!(labels, vec!["Lectures", "Week 1", "Physics"]);
    // 1 page in Week 1 (fallback from corrupt newest copy) + 16 pages in Physics (newest by content).
    assert_eq!(pages.len(), 17);
    assert!(opened.warnings.iter().any(|w| w.contains("newest by content")));
    assert!(opened.warnings.iter().any(|w| w.contains("fallback")));
  }
}
