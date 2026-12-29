//! Opening a notebook folder (`oxnote-store`, with this installation's snapshot cache) or importing OneNote files in
//! memory.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Poll, Waker};
use std::time::{Duration, Instant};

use oxnote_core::{AssetSource, ContentHash};
use oxnote_editor::Editor;
use oxnote_i18n::{Lang, format, msg};
use oxnote_import_one::ImportError;
use oxnote_store::local::LocalInstallation;
use oxnote_store::{FsStorage, Store, StoreError, asset_path, notebook_id_in};

pub type NotebookEditor = Editor<FsStorage, FsStorage>;

/// The open page plus its two neighbours: at most this many pages stay in memory.
pub const LOADED_PAGES: usize = 3;

pub struct Loaded {
  /// Shared with the page-prepare worker.
  pub assets: Box<dyn AssetSource + Send + Sync>,
  pub warnings: Vec<String>,
}

/// Asset bytes straight from a notebook folder. Assets are immutable files named by their hash, so this reader can
/// run beside the editor's store; a file that is missing or does not match its hash (still syncing) is skipped.
struct FolderAssets {
  root: PathBuf,
  /// Sizes of the assets known when the notebook was opened, and of others once read and checked.
  sizes: Mutex<HashMap<ContentHash, u64>>,
}

impl FolderAssets {
  fn new(root: PathBuf, sizes: HashMap<ContentHash, u64>) -> Self {
    Self {
      root,
      sizes: Mutex::new(sizes),
    }
  }
}

impl AssetSource for FolderAssets {
  fn asset_bytes(&self, hash: &ContentHash) -> Option<Cow<'_, [u8]>> {
    let bytes = std::fs::read(self.root.join(asset_path(hash))).ok()?;
    (ContentHash::of(&bytes) == *hash).then_some(Cow::Owned(bytes))
  }

  /// Checks the file size against the known one; an asset added since the open (this session or a sync) is read and
  /// hashed once, then known.
  fn has_asset(&self, hash: &ContentHash) -> bool {
    let known = self.sizes.lock().unwrap_or_else(|e| e.into_inner()).get(hash).copied();
    match known {
      Some(size) => std::fs::metadata(self.root.join(asset_path(hash))).is_ok_and(|m| m.is_file() && m.len() == size),
      None => {
        let Some(bytes) = self.asset_bytes(hash) else {
          return false;
        };
        let size = bytes.len() as u64;
        self.sizes.lock().unwrap_or_else(|e| e.into_inner()).insert(*hash, size);
        true
      }
    }
  }
}

/// A folder with an `oxnote.json` is an oxnote notebook.
pub fn is_store(path: &Path) -> bool {
  path.join("oxnote.json").is_file()
}

#[derive(Debug)]
pub enum LoadError {
  Device(std::io::Error),
  Open(PathBuf, StoreError),
  Import(PathBuf, ImportError),
}

impl LoadError {
  pub fn message(&self, lang: Lang) -> String {
    match self {
      Self::Device(e) => msg::device_location(lang, &e.to_string()),
      Self::Open(path, e) => msg::open_error(
        lang,
        msg::OpenError {
          path: &path.to_string_lossy(),
          error: &format::store_error(lang, e),
        },
      ),
      Self::Import(path, e) => msg::import_error(
        lang,
        msg::ImportError {
          path: &path.to_string_lossy(),
          error: &import_error(lang, e),
        },
      ),
    }
  }
}

fn import_error(lang: Lang, e: &ImportError) -> String {
  match e {
    ImportError::Parse { .. } | ImportError::Io(..) => e.to_string(),
    ImportError::ParserPanic { path, message } => msg::import_parser(
      lang,
      msg::ImportParser {
        path: &path.to_string_lossy(),
        error: message,
      },
    ),
    ImportError::NoReadableSections { path, failures } => msg::import_no_sections(
      lang,
      msg::ImportNoSections {
        path: &path.to_string_lossy(),
        errors: &failures
          .iter()
          .map(|e| import_error(lang, e))
          .collect::<Vec<_>>()
          .join("; "),
      },
    ),
    ImportError::NoBackupForDate { path, date } => msg::import_backup(
      lang,
      msg::ImportBackup {
        path: &path.to_string_lossy(),
        date: &date.to_string(),
      },
    ),
    ImportError::Unsupported(path) => msg::import_unsupported(lang, &path.to_string_lossy()),
    ImportError::NonUtf8Path(path) => msg::import_path(lang, &path.to_string_lossy()),
    ImportError::InvalidPath { path, reason } => msg::import_invalid(lang, msg::ImportInvalid { path, reason }),
    ImportError::MissingAsset(hash) => msg::import_missing(lang, &hash.to_string()),
  }
}

/// Opens `path` with an editor: writable for a notebook folder (as this installation's device), read-only for
/// OneNote files, which are imported in memory.
pub fn load(path: &Path) -> Result<(Loaded, NotebookEditor), LoadError> {
  if is_store(path) {
    let installation = LocalInstallation::new().map_err(LoadError::Device)?;
    let notebook = notebook_id_in(&FsStorage::new(path)).map_err(|e| LoadError::Open(path.into(), e))?;
    return open_store(path, oxnote_store::local::snapshot_dir(notebook), installation);
  }
  let import = oxnote_import_one::import_path(path).map_err(|e| LoadError::Import(path.into(), e))?;
  let loaded = Loaded {
    warnings: import.warnings.iter().map(ToString::to_string).collect(),
    assets: Box::new(import.assets),
  };
  Ok((loaded, Editor::without_store_owned(import.notebook)))
}

/// Opens the notebook folder `path` with its snapshot cache in `cache` (none if `None`). A cold open writes the
/// snapshot, so the next open is warm. While another process writes the notebook as this device, or when the writer
/// lock cannot be taken at all, the notebook opens read-only with a notice: an edit without the lock can be lost to an
/// `oxnote` command writing at the same time.
fn open_store(
  path: &Path,
  cache: Option<PathBuf>,
  installation: LocalInstallation,
) -> Result<(Loaded, NotebookEditor), LoadError> {
  let mut warnings = Vec::new();
  let cache = cache.filter(|dir| match std::fs::create_dir_all(dir) {
    Ok(()) => true,
    Err(e) => {
      warnings.push(format!("snapshot cache {}: {e}", dir.display())); // i18n-ok: log only
      false
    }
  });
  let opened = Store::open_as(FsStorage::new(path), cache.map(FsStorage::new), installation);
  let mut store = opened.map_err(|e| LoadError::Open(path.into(), e))?;
  if store.is_read_only() {
    warnings.push(StoreError::ReadOnly.to_string());
  }
  store.set_page_cache_limit(LOADED_PAGES);
  // `watch_folder` refreshes on the UI thread
  store.set_checks_apart(true);
  if store.needs_snapshot()
    && let Err(e) = store.write_snapshot()
  {
    warnings.push(format!("writing the snapshot cache: {e}")); // i18n-ok: log only
  }
  warnings.extend(store.warnings().iter().map(ToString::to_string));
  let sizes = store.meta().assets.values().map(|a| (a.hash, a.size)).collect();
  let loaded = Loaded {
    warnings,
    assets: Box::new(FolderAssets::new(path.to_path_buf(), sizes)),
  };
  Ok((loaded, Editor::new(store)))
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

  pub fn is_current(&self, id: u64) -> bool {
    self.current.as_ref().is_some_and(|(c, _)| *c == id)
  }

  /// The load tagged `id` finished: true if it is the newest one (apply it), false if it is stale (drop it).
  pub fn finish(&mut self, id: u64) -> bool {
    if self.is_current(id) {
      self.current = None;
      return true;
    }
    false
  }

  /// The tag of the load in flight.
  pub fn current(&self) -> Option<u64> {
    self.current.as_ref().map(|(id, _)| *id)
  }

  /// The path of the load in flight.
  pub fn path(&self) -> Option<&Path> {
    self.current.as_ref().map(|(_, p)| p.as_path())
  }

  /// Whether the load in flight opens `path` (also spelled differently).
  pub fn is_loading(&self, path: &Path) -> bool {
    self.path().is_some_and(|p| same_path(p, path))
  }
}

/// The notebook folders this window has open, is loading or still saves. Each copy keeps its [`Claim`] until it let go
/// of the writer lock, so opening the folder again waits for that instead of finding the lock and opening read-only.
#[derive(Clone, Default)]
pub struct Claims(Arc<Mutex<Claimed>>);

#[derive(Default)]
struct Claimed {
  paths: Vec<PathBuf>,
  waiting: Vec<Waker>,
}

pub struct Claim {
  path: PathBuf,
  claims: Claims,
}

impl Claims {
  fn lock(&self) -> MutexGuard<'_, Claimed> {
    self.0.lock().unwrap_or_else(|e| e.into_inner())
  }

  /// Claims `path` once no other copy of it is left.
  pub async fn claim(&self, path: &Path) -> Claim {
    let path = canonical(path);
    std::future::poll_fn(|cx| {
      let mut claimed = self.lock();
      if claimed.paths.contains(&path) {
        claimed.waiting.push(cx.waker().clone());
        return Poll::Pending;
      }
      claimed.paths.push(path.clone());
      Poll::Ready(())
    })
    .await;
    Claim {
      path,
      claims: self.clone(),
    }
  }
}

impl Claim {
  pub fn is(&self, path: &Path) -> bool {
    self.path == canonical(path)
  }
}

impl Drop for Claim {
  fn drop(&mut self) {
    let mut claimed = self.claims.lock();
    claimed.paths.retain(|p| *p != self.path);
    let waiting = std::mem::take(&mut claimed.waiting);
    drop(claimed);
    waiting.into_iter().for_each(Waker::wake);
  }
}

fn canonical(path: &Path) -> PathBuf {
  path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// When the idle flush tries a failed snapshot write again (cache disk full, folder gone): after 10 s, doubling up
/// to 5 min, instead of on every 2 s poll on the UI thread. A success resets it.
#[derive(Default)]
pub struct FlushBackoff {
  failures: u32,
  until: Option<Instant>,
}

impl FlushBackoff {
  const FIRST: Duration = Duration::from_secs(10);
  const MAX: Duration = Duration::from_secs(300);

  pub fn due(&self, now: Instant) -> bool {
    self.until.is_none_or(|u| now >= u)
  }

  pub fn failed(&mut self, now: Instant) {
    self.failures = self.failures.saturating_add(1);
    let pause = Self::FIRST
      .saturating_mul(1 << (self.failures - 1).min(8))
      .min(Self::MAX);
    self.until = Some(now + pause);
  }

  pub fn succeeded(&mut self) {
    *self = Self::default();
  }
}

/// Whether `a` and `b` name the same file or folder.
pub fn same_path(a: &Path, b: &Path) -> bool {
  match (a.canonicalize(), b.canonicalize()) {
    (Ok(a), Ok(b)) => a == b,
    _ => a == b,
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use uuid::Uuid;

  struct TempDir(PathBuf);

  impl TempDir {
    fn new(name: &str) -> Self {
      let dir = std::env::temp_dir().join(format!("oxnote-load-{name}-{}", Uuid::new_v4().simple()));
      std::fs::create_dir_all(&dir).unwrap();
      Self(dir)
    }
  }

  /// An installation with its files in `dir`, which locks notebooks in `dir/locks`.
  fn installation(dir: &TempDir) -> LocalInstallation {
    LocalInstallation::in_dirs(&dir.0.join("config"), &dir.0.join("locks"))
  }

  impl Drop for TempDir {
    fn drop(&mut self) {
      let _ = std::fs::remove_dir_all(&self.0);
    }
  }

  fn notebook(dir: &Path) -> PathBuf {
    let path = dir.join("nb.oxnote");
    crate::write_synthetic_memory_notebook(&path, false).unwrap();
    path
  }

  #[test]
  fn english_import_errors_read_like_the_importer() {
    use oxnote_import_one::{BackupDate, ImportError::*};
    let path = || PathBuf::from("a/b.one");
    let io = || Io(path(), std::io::ErrorKind::NotFound.into());
    let date: BackupDate = "2026-01-02".parse().unwrap();
    for e in [
      io(),
      ParserPanic {
        path: path(),
        message: "x".into(),
      },
      NoReadableSections {
        path: path(),
        failures: vec![io(), Unsupported(path())],
      },
      NoBackupForDate { path: path(), date },
      Unsupported(path()),
      NonUtf8Path(path()),
      InvalidPath {
        path: "../x".into(),
        reason: "leaves it",
      },
      MissingAsset(ContentHash::of(b"x")),
    ] {
      assert_eq!(import_error(Lang::En, &e), e.to_string());
    }
    let e = LoadError::Import(path(), Unsupported(path()));
    assert_eq!(
      e.message(Lang::En),
      "importing a/b.one: a/b.one: unsupported input (expected a .one, .onetoc2 or a directory containing them)"
    );
  }

  #[test]
  fn unwritable_cache_dir_warns_and_opens_uncached() {
    let dir = TempDir::new("unwritable");
    let path = notebook(&dir.0);
    // a file where the cache folder's parent should be
    let blocker = dir.0.join("cache");
    std::fs::write(&blocker, b"").unwrap();
    let (loaded, mut editor) = open_store(&path, Some(blocker.join("snapshots")), installation(&dir)).unwrap();
    assert!(
      loaded.warnings.iter().any(|w| w.contains("snapshot cache")),
      "{:?}",
      loaded.warnings
    );
    let store = editor.store().unwrap();
    assert!(store.cache().is_none() && !store.needs_snapshot());
    let pages = crate::tree::pages(&editor.index());
    assert_eq!(pages.len(), 12);
    editor.open_page(pages[0]).unwrap();
    assert!(editor.page().is_some());
  }

  #[test]
  fn a_claimed_folder_waits_for_the_copy_before_it() {
    struct Woken(std::sync::atomic::AtomicBool);
    impl std::task::Wake for Woken {
      fn wake(self: Arc<Self>) {
        self.0.store(true, std::sync::atomic::Ordering::SeqCst);
      }
    }
    let woken = Arc::new(Woken(Default::default()));
    let waker = Waker::from(woken.clone());
    let mut cx = std::task::Context::from_waker(&waker);
    let dir = TempDir::new("claims");
    let claims = Claims::default();
    let ready = |p: Poll<Claim>| match p {
      Poll::Ready(claim) => claim,
      Poll::Pending => panic!("not claimed"),
    };
    let first = ready(std::pin::pin!(claims.claim(&dir.0)).poll(&mut cx));
    let respelled = dir.0.join(".");
    assert!(first.is(&respelled));
    let other = ready(std::pin::pin!(claims.claim(Path::new("other"))).poll(&mut cx));
    let mut again = std::pin::pin!(claims.claim(&respelled));
    assert!(again.as_mut().poll(&mut cx).is_pending());
    drop(first);
    assert!(woken.0.load(std::sync::atomic::Ordering::SeqCst));
    let again = ready(again.poll(&mut cx));
    drop((other, again));
    assert!(claims.lock().paths.is_empty());
  }

  fn stroke(x: f32) -> oxnote_core::Stroke {
    oxnote_core::Stroke {
      id: oxnote_core::StrokeId::new(),
      tool: oxnote_core::InkTool::Pen,
      color: oxnote_core::Color::BLACK,
      width: 1.0,
      fit_to_curve: false,
      flat_ends: false,
      points: vec![
        oxnote_core::InkPoint::new(x, 10.0),
        oxnote_core::InkPoint::new(x + 5.0, 20.0),
      ]
      .into(),
    }
  }

  /// Two windows on one notebook as one device (M14-1 Task 4 review P2): before, both appended the same sequence
  /// numbers and one stroke was dropped on the next open.
  #[test]
  fn a_second_window_on_the_same_device_loses_no_edit() {
    let dir = TempDir::new("two-writers");
    let path = notebook(&dir.0);
    let cache = dir.0.join("cache");
    let (_, mut first) = open_store(&path, Some(cache.clone()), installation(&dir)).unwrap();
    let device = first.store().unwrap().device();
    let (loaded, mut second) = open_store(&path, Some(cache.clone()), installation(&dir)).unwrap();
    let pages = crate::tree::pages(&first.index());
    first.open_page(pages[0]).unwrap();
    second.open_page(pages[1]).unwrap();
    let mut written = 0;
    for (editor, x) in [(&mut first, 10.0), (&mut second, 40.0)] {
      if editor.add_stroke(stroke(x)).is_ok() {
        written += 1;
      }
    }
    if written < 2 {
      assert!(second.store().unwrap().is_read_only());
      assert!(
        loaded.warnings.iter().any(|w| w.contains("read-only")),
        "{:?}",
        loaded.warnings
      );
    }
    drop((first, second));
    let store = Store::open(FsStorage::new(&path), device).unwrap();
    let warnings: Vec<String> = store.warnings().iter().map(ToString::to_string).collect();
    assert!(!warnings.iter().any(|w| w.contains("appears twice")), "{warnings:?}");
    let strokes: usize = store.index().pages().map(|p| p.counts.strokes).sum();
    let before = Store::open(FsStorage::new(notebook(&TempDir::new("fresh").0)), device)
      .unwrap()
      .index()
      .pages()
      .map(|p| p.counts.strokes)
      .sum::<usize>();
    assert_eq!(strokes, before + written, "every stroke that was accepted is kept");
    // the lock goes with the window: the next open writes again
    let (_, mut third) = open_store(&path, Some(cache), installation(&dir)).unwrap();
    assert_eq!(third.store().unwrap().device(), device);
    third.open_page(pages[0]).unwrap();
    third.add_stroke(stroke(70.0)).unwrap();
  }

  #[test]
  fn cold_open_writes_the_cache_and_keeps_few_pages() {
    let dir = TempDir::new("cold");
    let path = notebook(&dir.0);
    let cache = dir.0.join("cache");
    let (loaded, mut editor) = open_store(&path, Some(cache.clone()), installation(&dir)).unwrap();
    let device = editor.store().unwrap().device();
    assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
    assert!(cache.join(format!("v4/{device}/index.bin")).is_file());
    let pages = crate::tree::pages(&editor.index());
    for p in &pages {
      editor.open_page(*p).unwrap();
      assert!(editor.store().unwrap().loaded_page_count() <= LOADED_PAGES);
    }
    drop(editor);
    let (_, editor) = open_store(&path, Some(cache), installation(&dir)).unwrap();
    let store = editor.store().unwrap();
    assert!(store.cache_warm() && !store.needs_snapshot());
  }

  #[test]
  fn folder_assets_check_sizes_without_reading() {
    let dir = TempDir::new("assets");
    let (good, short, unknown) = (
      b"good asset".as_slice(),
      b"truncated".as_slice(),
      b"added later".as_slice(),
    );
    let hashes: Vec<_> = [good, short, unknown].iter().map(|b| ContentHash::of(b)).collect();
    for (bytes, hash) in [good, &short[..4], unknown].iter().zip(&hashes) {
      let file = dir.0.join(asset_path(hash));
      std::fs::create_dir_all(file.parent().unwrap()).unwrap();
      std::fs::write(file, bytes).unwrap();
    }
    let missing = ContentHash::of(b"missing");
    let assets = FolderAssets::new(
      dir.0.clone(),
      [
        (hashes[0], good.len() as u64),
        (hashes[1], short.len() as u64),
        (missing, 3),
      ]
      .into(),
    );
    assert!(assets.has_asset(&hashes[0]));
    assert!(!assets.has_asset(&hashes[1]), "still syncing");
    assert!(assets.has_asset(&hashes[2]), "not known at open: read and checked");
    assert!(!assets.has_asset(&missing));
    assert!(!assets.has_asset(&ContentHash::of(b"unknown and missing")));
    // an asset added during the session is read once, then checked by its size like the others
    std::fs::write(dir.0.join(asset_path(&hashes[2])), b"added_later").unwrap();
    assert!(assets.has_asset(&hashes[2]), "size learned on the first check");
  }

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

  #[test]
  fn a_notebook_already_loading_is_not_loaded_again() {
    let dir = TempDir::new("loading");
    let path = notebook(&dir.0);
    let mut loads = Loads::default();
    assert!(!loads.is_loading(&path));
    let first = loads.start(path.clone());
    // the same folder by another spelling: a second load would find the first one's writer lock and open read-only
    assert!(loads.is_loading(&dir.0.join(".").join("nb.oxnote")));
    assert!(!loads.is_loading(&dir.0.join("other.oxnote")));
    assert!(loads.finish(first));
    assert!(!loads.is_loading(&path));
  }

  #[test]
  fn a_failing_snapshot_write_backs_off() {
    let start = std::time::Instant::now();
    let s = |secs: u64| start + std::time::Duration::from_secs(secs);
    let mut retry = FlushBackoff::default();
    assert!(retry.due(start));
    retry.failed(s(0));
    assert!(!retry.due(s(2)), "not on the next 2 s poll");
    assert!(retry.due(s(10)));
    retry.failed(s(10));
    assert!(!retry.due(s(29)) && retry.due(s(30)), "the pause doubles");
    for _ in 0..20 {
      retry.failed(s(30));
    }
    assert!(retry.due(s(30 + 300)), "at most 5 minutes");
    retry.succeeded();
    assert!(retry.due(s(30)));
  }

  #[test]
  fn a_lock_error_opens_read_only_and_says_so() {
    let dir = TempDir::new("lockerror");
    let path = notebook(&dir.0);
    // the lock file cannot be created: a file in place of its folder
    std::fs::write(dir.0.join("locks"), b"a file, not a folder").unwrap();
    for cache in [Some(dir.0.join("cache")), None] {
      let (loaded, editor) = open_store(&path, cache, installation(&dir)).unwrap();
      let said = |part: &str| loaded.warnings.iter().any(|w| w.contains(part));
      assert!(said("cannot lock") && said("read-only"), "{:?}", loaded.warnings);
      assert!(editor.store().unwrap().is_read_only(), "no edit without the lock");
    }
  }

  #[test]
  fn without_a_cache_there_is_still_one_writer() {
    let dir = TempDir::new("nocache");
    let path = notebook(&dir.0);
    let (_, first) = open_store(&path, None, installation(&dir)).unwrap();
    assert!(!first.store().unwrap().is_read_only());
    let (loaded, second) = open_store(&path, None, installation(&dir)).unwrap();
    assert!(second.store().unwrap().is_read_only());
    assert!(
      loaded.warnings.iter().any(|w| w.contains("read-only")),
      "{:?}",
      loaded.warnings
    );
    drop(first);
    let (_, third) = open_store(&path, None, installation(&dir)).unwrap();
    assert!(!third.store().unwrap().is_read_only(), "the lock goes with the store");
  }
}
