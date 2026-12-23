//! Renders the PDF tiles the canvas misses on threads of their own. The canvas lists what every frame misses and
//! [`PdfTiles::replace`] puts that list in place of the last one, so a tile that is no longer near the view is dropped
//! before it starts. Workers take the next tile without going through the UI thread, several at a time in one PDF, and
//! each tile is delivered as soon as it is there.
//!
//! The PDFs used last stay open, under a budget of source bytes ([`oxnote_pdf::DEFAULT_PDF_FILE_BUDGET`], at most
//! [`oxnote_pdf::MAX_OPEN_PDFS`]).

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::task::{Poll, Waker};
use std::time::Duration;

use oxnote_canvas::pdf::MAX_WAITING_BYTES;
use oxnote_canvas::schedule::WorkQueue;
use oxnote_canvas::stage::{StagedTile, TileStager};
use oxnote_canvas::{PdfTileKey, PdfTileRequest};
use oxnote_core::{AssetId, AssetSource, ContentHash};
use oxnote_pdf::{Bitmap, OpenFiles, PageLines, PdfFile, RenderRequest};

/// A worker without work keeps its PDF's font and glyph caches this long, then frees them and ends.
const IDLE: Duration = Duration::from_secs(2);

/// Tile threads for a machine with `threads` hardware threads: one per core where a core has two, so the UI, the
/// display driver and page preparation have the rest. Beyond six, tiles no longer come faster (memory bandwidth) and
/// every worker holds caches of its own.
fn worker_count(threads: usize) -> usize {
  (threads / 2).clamp(1, 6)
}

/// Lets the UI thread go first where all cores are busy. On macOS it does already: a new thread has the default QoS
/// class, below the main thread's, and a lower one would move it to the slow cores.
#[allow(unsafe_code, reason = "no thread priorities in std")]
fn yield_to_ui() {
  #[cfg(windows)]
  {
    use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
    // SAFETY: the pseudo handle of this thread is always valid
    let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };
  }
  #[cfg(target_os = "linux")]
  {
    unsafe extern "C" {
      fn setpriority(which: std::ffi::c_int, who: std::ffi::c_uint, prio: std::ffi::c_int) -> std::ffi::c_int;
    }
    // SAFETY: no pointers; process 0 is the calling thread on Linux, which may always lower its own priority
    unsafe { setpriority(0, 0, NICE) };
  }
}

#[cfg(target_os = "linux")]
const NICE: std::ffi::c_int = 10;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
  mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Where a notebook's asset bytes come from.
pub type Assets = Arc<dyn AssetSource + Send + Sync>;

pub enum Tile {
  /// In GPU memory already: the UI thread has nothing to copy.
  Staged(StagedTile),
  Rendered(Bitmap),
  /// The PDF's bytes have not arrived yet (sync in progress): ask again later.
  Unavailable,
  Failed,
}

#[derive(Default)]
struct Files {
  open: OpenFiles<AssetId, Arc<dyn PdfFile>>,
  /// The bytes are there but are not a PDF the renderer reads.
  failed: HashSet<AssetId>,
  /// Held while a PDF is read and opened, so only one worker does it and the other PDFs are not held up.
  opening: HashMap<AssetId, Arc<Mutex<()>>>,
}

impl Files {
  fn get(&mut self, asset: AssetId) -> Option<Result<Arc<dyn PdfFile>, Tile>> {
    if self.failed.contains(&asset) {
      return Some(Err(Tile::Failed));
    }
    self.open.get(&asset).map(|f| Ok(f.clone()))
  }
}

/// The open PDFs of a notebook.
#[derive(Clone, Default)]
pub struct PdfFiles(Arc<Mutex<Files>>);

impl PdfFiles {
  /// Keeps at most `bytes` of source PDFs and `max_files` PDFs open (always the one used last).
  #[cfg(test)]
  fn with_budget(bytes: u64, max_files: usize) -> Self {
    Self(Arc::new(Mutex::new(Files {
      open: OpenFiles::new(bytes, max_files),
      ..Files::default()
    })))
  }

  /// Source bytes of the open PDFs.
  #[cfg(test)]
  fn open_bytes(&self) -> u64 {
    lock(&self.0).open.bytes()
  }

  fn file(
    &self,
    asset: AssetId,
    hash: Option<&ContentHash>,
    assets: &dyn AssetSource,
  ) -> Result<Arc<dyn PdfFile>, Tile> {
    let gate = {
      let mut files = lock(&self.0);
      if let Some(known) = files.get(asset) {
        return known;
      }
      files.opening.entry(asset).or_default().clone()
    };
    let _turn = lock(&gate);
    if let Some(known) = lock(&self.0).get(asset) {
      return known;
    }
    // missing bytes are not remembered: a sync client may still deliver them
    let read = hash.and_then(|h| assets.asset_bytes(h)).map(|bytes| {
      let len = bytes.len() as u64;
      (oxnote_pdf::open(bytes.into_owned()), len)
    });
    let mut files = lock(&self.0);
    files.opening.remove(&asset);
    match read {
      None => Err(Tile::Unavailable),
      Some((Ok(file), len)) => {
        let file: Arc<dyn PdfFile> = Arc::from(file);
        files.open.insert(asset, file.clone(), len);
        Ok(file)
      }
      Some((Err(_), _)) => {
        files.failed.insert(asset);
        Err(Tile::Failed)
      }
    }
  }

  /// The text lines of page `index` of `asset` (blocking; call on a background thread): none if the page cannot be
  /// read, `None` while the PDF's bytes have not arrived.
  pub fn lines(
    &self,
    asset: AssetId,
    index: u32,
    hash: Option<&ContentHash>,
    assets: &dyn AssetSource,
  ) -> Option<PageLines> {
    match self.file(asset, hash, assets) {
      Ok(file) => Some(file.lines(index).unwrap_or_default()),
      Err(Tile::Unavailable) => None,
      Err(_) => Some(PageLines::default()),
    }
  }
}

/// A tile to render, with the content hash of its PDF.
struct Job {
  request: PdfTileRequest,
  hash: Option<ContentHash>,
  assets: Assets,
}

#[derive(Default)]
struct State {
  queue: WorkQueue<PdfTileKey, Job>,
  done: Vec<(PdfTileKey, Tile)>,
  /// Of the task that delivers `done`.
  waker: Option<Waker>,
  /// Worker threads, and those rendering.
  workers: usize,
  busy: usize,
  /// Bytes of finished tiles the canvas has not uploaded yet, as of its last frame, and of those in `done`.
  waiting_bytes: u64,
  done_bytes: u64,
  /// Once there is a GPU.
  stager: Option<TileStager>,
  closed: bool,
}

impl State {
  /// Enough finished tiles wait for their upload: workers pause until a frame took some.
  fn full(&self) -> bool {
    self.waiting_bytes + self.done_bytes >= MAX_WAITING_BYTES
  }
}

#[derive(Default)]
struct Shared {
  state: Mutex<State>,
  work: Condvar,
  files: PdfFiles,
}

impl Shared {
  /// The next tile for a worker, one of `asset` among equally urgent ones. `None`: there was nothing to do for
  /// [`IDLE`] (also because no frame uploads what is finished), or the notebook is closed; the worker is no longer
  /// counted and ends.
  fn take(&self, asset: Option<AssetId>) -> Option<Job> {
    let mut s = lock(&self.state);
    loop {
      if !s.closed
        && !s.full()
        && let Some((_, job)) = s.queue.take(
          |a, b| a.request.urgency == b.request.urgency,
          |job| Some(job.request.asset) == asset,
        )
      {
        s.busy += 1;
        return Some(job);
      }
      let timed_out = if s.closed {
        true
      } else {
        let (guard, wait) = self.work.wait_timeout(s, IDLE).unwrap_or_else(|e| e.into_inner());
        s = guard;
        wait.timed_out() && (s.queue.waiting() == 0 || s.full())
      };
      if timed_out {
        s.workers -= 1;
        return None;
      }
    }
  }

  /// A rendered tile, put into GPU memory here and not by the UI thread.
  fn stage(&self, bitmap: Bitmap) -> Tile {
    let stager = lock(&self.state).stager.clone();
    match stager.and_then(|s| s.stage((bitmap.width, bitmap.height), &bitmap.rgba)) {
      Some(tile) => Tile::Staged(tile),
      None => Tile::Rendered(bitmap),
    }
  }

  fn answer(&self, key: PdfTileKey, tile: Tile) {
    let waker = {
      let mut s = lock(&self.state);
      s.busy -= 1;
      s.done_bytes += match &tile {
        Tile::Staged(t) => t.bytes(),
        Tile::Rendered(b) => b.rgba.len() as u64,
        _ => 0,
      };
      s.done.push((key, tile));
      s.waker.take()
    };
    if let Some(w) = waker {
      w.wake();
    }
  }

  fn run(&self) {
    yield_to_ui();
    let mut next = self.take(None);
    while let Some(job) = next.take() {
      let asset = job.request.asset;
      let file = match self.files.file(asset, job.hash.as_ref(), job.assets.as_ref()) {
        Ok(file) => file,
        Err(tile) => {
          self.answer(job.request.key, tile);
          next = self.take(None);
          continue;
        }
      };
      let mut first = Some(job);
      let rendering = Cell::new(None);
      // stays with this PDF and its caches until something more urgent is in another one
      file.render_each(
        &mut || {
          let job = first.take().or_else(|| self.take(Some(asset)))?;
          if job.request.asset != asset {
            next = Some(job);
            return None;
          }
          let r = &job.request;
          rendering.set(Some(r.key));
          let request = RenderRequest {
            scale: r.scale,
            region: Some(r.region),
            background: [255, 255, 255, 255],
          };
          Some((r.index, request))
        },
        &mut |result| {
          if let Some(key) = rendering.take() {
            self.answer(key, result.map_or(Tile::Failed, |b| self.stage(b)));
          }
        },
      );
    }
  }
}

/// The tile workers of the open notebook; dropped, they end and what they still had is forgotten.
pub struct PdfTiles {
  shared: Arc<Shared>,
  max_workers: usize,
  staged: bool,
}

impl Default for PdfTiles {
  fn default() -> Self {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    Self::with_workers(worker_count(threads))
  }
}

impl Drop for PdfTiles {
  fn drop(&mut self) {
    let waker = {
      let mut s = lock(&self.shared.state);
      s.closed = true;
      s.queue.clear();
      s.waker.take()
    };
    self.shared.work.notify_all();
    if let Some(w) = waker {
      w.wake();
    }
  }
}

impl PdfTiles {
  fn with_workers(max_workers: usize) -> Self {
    Self {
      shared: Arc::default(),
      max_workers,
      staged: false,
    }
  }

  pub fn files(&self) -> PdfFiles {
    self.shared.files.clone()
  }

  pub fn has_stager(&self) -> bool {
    self.staged
  }

  /// The GPU the tiles are for: from now on the workers put them into its memory.
  pub fn set_stager(&mut self, stager: TileStager) {
    lock(&self.shared.state).stager = Some(stager);
    self.staged = true;
  }

  /// Renders `requests`, most urgent first, instead of what still waits. `hash` gives the content hash of a PDF, from
  /// the notebook as it is now (assets added by other devices included). `waiting_bytes` of finished tiles are with the
  /// canvas and not uploaded yet: workers pause at [`MAX_WAITING_BYTES`].
  pub fn replace(
    &self,
    requests: Vec<PdfTileRequest>,
    hash: impl Fn(AssetId) -> Option<ContentHash>,
    assets: &Assets,
    waiting_bytes: u64,
  ) {
    let mut s = lock(&self.shared.state);
    s.waiting_bytes = waiting_bytes;
    s.queue.replace(requests.into_iter().map(|request| {
      let job = Job {
        request,
        hash: hash(request.asset),
        assets: assets.clone(),
      };
      (request.key, job)
    }));
    while !s.full() && s.workers < self.max_workers && s.workers - s.busy < s.queue.waiting() {
      let shared = self.shared.clone();
      let spawned = std::thread::Builder::new()
        .name("pdf-tiles".into())
        .spawn(move || shared.run());
      if spawned.is_err() {
        break;
      }
      s.workers += 1;
    }
    drop(s);
    self.shared.work.notify_all();
  }

  /// The tile was handed to the canvas: a frame that still misses it may have it rendered again.
  pub fn delivered(&self, key: &PdfTileKey) {
    lock(&self.shared.state).queue.done(key);
  }

  /// Tiles that wait, are rendered or are still to be delivered.
  pub fn pending(&self) -> usize {
    let s = lock(&self.shared.state);
    s.queue.waiting() + s.busy + s.done.len()
  }

  pub fn is_idle(&self) -> bool {
    self.pending() == 0
  }

  pub fn results(&self) -> TileResults {
    TileResults(self.shared.clone())
  }
}

/// The finished tiles of a [`PdfTiles`].
pub struct TileResults(Arc<Shared>);

impl TileResults {
  /// Waits for finished tiles; `None` once the [`PdfTiles`] is dropped.
  pub async fn next(&self) -> Option<Vec<(PdfTileKey, Tile)>> {
    std::future::poll_fn(|cx| {
      let mut s = lock(&self.0.state);
      if s.closed {
        return Poll::Ready(None);
      }
      if s.done.is_empty() {
        s.waker = Some(cx.waker().clone());
        return Poll::Pending;
      }
      // with the canvas from here on: counted there, though the next frame says how many bytes exactly
      s.waiting_bytes += std::mem::take(&mut s.done_bytes);
      Poll::Ready(Some(std::mem::take(&mut s.done)))
    })
    .await
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use oxnote_core::{AssetStore, MemoryAssetStore};
  use oxnote_pdf::{DEFAULT_PDF_FILE_BUDGET, MAX_OPEN_PDFS};
  use std::borrow::Cow;
  use std::sync::atomic::{AtomicUsize, Ordering};

  /// Assets that count how often their bytes are read.
  struct Counting(MemoryAssetStore, AtomicUsize);

  impl AssetSource for Counting {
    fn asset_bytes(&self, hash: &ContentHash) -> Option<Cow<'_, [u8]>> {
      self.1.fetch_add(1, Ordering::Relaxed);
      self.0.asset_bytes(hash)
    }
  }

  fn open(files: &PdfFiles, asset: AssetId, hash: &ContentHash, assets: &Counting) -> bool {
    files.file(asset, Some(hash), assets).is_ok()
  }

  #[test]
  fn text_lines_of_a_page_and_of_what_cannot_be_read() {
    let bytes = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../../testdata/pdf/shapes.pdf")).unwrap();
    let mut store = MemoryAssetStore::new();
    let (pdf, broken) = (store.put(bytes), store.put(b"not a pdf".to_vec()));
    let files = PdfFiles::default();
    let (a, b) = (AssetId::new(), AssetId::new());
    assert_eq!(files.lines(a, 0, None, &store), None, "not synced yet: asked again");
    assert_eq!(files.lines(a, 0, Some(&pdf), &store).unwrap().lines.len(), 1);
    let none = Some(PageLines::default());
    assert_eq!(files.lines(a, 99, Some(&pdf), &store), none);
    assert_eq!(files.lines(b, 0, Some(&broken), &store), none);
  }

  #[test]
  fn pdf_file_lru_evicts_by_bytes_and_count() {
    assert_eq!((DEFAULT_PDF_FILE_BUDGET, MAX_OPEN_PDFS), (32 * 1024 * 1024, 6));
    let bytes = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../../testdata/pdf/shapes.pdf")).unwrap();
    let len = bytes.len() as u64;
    let mut store = MemoryAssetStore::new();
    let hash = store.put(bytes);
    let assets = Counting(store, AtomicUsize::new(0));
    let reads = || assets.1.load(Ordering::Relaxed);
    let ids: Vec<AssetId> = (0..4).map(|_| AssetId::new()).collect();

    // by bytes: two and a half files fit, so two stay open
    let files = PdfFiles::with_budget(len * 5 / 2, 6);
    for id in &ids[..3] {
      assert!(open(&files, *id, &hash, &assets));
    }
    assert_eq!(files.open_bytes(), 2 * len);
    assert_eq!(reads(), 3);
    assert!(open(&files, ids[2], &hash, &assets) && open(&files, ids[1], &hash, &assets));
    assert_eq!(reads(), 3, "open files are not read again");
    assert!(open(&files, ids[0], &hash, &assets));
    assert_eq!(reads(), 4, "the least recently used was closed");
    // ids[1] was used after ids[2]: ids[2] went
    assert!(open(&files, ids[1], &hash, &assets));
    assert_eq!(reads(), 4);

    // by count
    let files = PdfFiles::with_budget(u64::MAX, 2);
    for id in &ids {
      assert!(open(&files, *id, &hash, &assets));
    }
    assert_eq!(files.open_bytes(), 2 * len);

    // the newest stays open even above the budget
    let files = PdfFiles::with_budget(0, 6);
    let before = reads();
    assert!(open(&files, ids[0], &hash, &assets) && open(&files, ids[0], &hash, &assets));
    assert_eq!(reads(), before + 1);
    assert_eq!(files.open_bytes(), len);
  }

  /// A PDF whose pages take as long as `render` does.
  struct Fake<F>(F);

  impl<F: Fn(u32) + Send + Sync> PdfFile for Fake<F> {
    fn page_count(&self) -> u32 {
      100
    }
    fn page_size(&self, _: u32) -> Result<oxnote_core::Size, oxnote_pdf::PdfError> {
      unimplemented!()
    }
    fn render(&self, index: u32, _: &RenderRequest) -> Result<Bitmap, oxnote_pdf::PdfError> {
      (self.0)(index);
      Ok(Bitmap {
        width: 1,
        height: 1,
        rgba: vec![0; 4],
      })
    }
    fn text(&self, _: u32) -> Result<String, oxnote_pdf::PdfError> {
      unimplemented!()
    }
    fn lines(&self, _: u32) -> Result<PageLines, oxnote_pdf::PdfError> {
      unimplemented!()
    }
    fn content_hash(&self, _: u32) -> Result<u64, oxnote_pdf::PdfError> {
      unimplemented!()
    }
  }

  fn fake(workers: usize, render: impl Fn(u32) + Send + Sync + 'static) -> (PdfTiles, AssetId) {
    let (tiles, asset) = (PdfTiles::with_workers(workers), AssetId::new());
    lock(&tiles.shared.files.0)
      .open
      .insert(asset, Arc::new(Fake(render)), 1);
    (tiles, asset)
  }

  fn no_assets() -> Assets {
    Arc::new(MemoryAssetStore::new())
  }

  fn request(asset: AssetId, index: u32) -> PdfTileRequest {
    PdfTileRequest {
      key: PdfTileKey::page(asset, index),
      asset,
      index,
      scale: 1.0,
      region: oxnote_core::Rect::new(0.0, 0.0, 1.0, 1.0),
      size_px: (1, 1),
      urgency: 0,
    }
  }

  fn pages(asset: AssetId, indices: impl IntoIterator<Item = u32>) -> Vec<PdfTileRequest> {
    indices.into_iter().map(|i| request(asset, i)).collect()
  }

  /// The next `n` finished tiles, delivered.
  fn finished(tiles: &PdfTiles, n: usize) -> Vec<u32> {
    let mut out = Vec::new();
    while out.len() < n {
      for (key, _) in pollster::block_on(tiles.results().next()).unwrap() {
        tiles.delivered(&key);
        out.push(key.index);
      }
    }
    out
  }

  #[test]
  fn workers_follow_the_cores() {
    let counts = [1, 2, 4, 8, 12, 16, 64].map(worker_count);
    assert_eq!(counts, [1, 1, 2, 4, 6, 6, 6]);
  }

  #[cfg(target_os = "linux")]
  #[test]
  fn workers_let_the_ui_thread_go_first() {
    let (nice, nices) = std::sync::mpsc::channel();
    let nice = Mutex::new(nice);
    let (tiles, pdf) = fake(1, move |_| {
      let stat = std::fs::read_to_string("/proc/thread-self/stat").unwrap();
      let fields = stat.rsplit(')').next().unwrap();
      let _ = lock(&nice).send(fields.split_whitespace().nth(16).unwrap().to_owned());
    });
    tiles.replace(pages(pdf, [0]), |_| None, &no_assets(), 0);
    assert_eq!(nices.recv().unwrap(), NICE.to_string());
  }

  /// Tiles that no frame uploads (a slow or hidden window) do not pile up in memory.
  #[test]
  fn workers_pause_while_finished_tiles_wait() {
    let rendered = Arc::new(AtomicUsize::new(0));
    let count = rendered.clone();
    let (tiles, pdf) = fake(2, move |_| {
      count.fetch_add(1, Ordering::Relaxed);
    });
    tiles.replace(pages(pdf, 0..10), |_| None, &no_assets(), MAX_WAITING_BYTES);
    assert!(lock(&tiles.shared.state).workers == 0 && !tiles.is_idle());
    // room for one tile of 4 bytes
    tiles.replace(pages(pdf, 0..10), |_| None, &no_assets(), MAX_WAITING_BYTES - 4);
    finished(&tiles, 1);
    std::thread::sleep(Duration::from_millis(50));
    let n = rendered.load(Ordering::Relaxed);
    assert!(
      (1..=2).contains(&n),
      "{n} rendered, one more than there is room for at most"
    );
    // they end instead of waiting with their caches, and come back with the next frame
    let end = std::time::Instant::now() + 2 * IDLE;
    while lock(&tiles.shared.state).workers > 0 {
      assert!(std::time::Instant::now() < end, "a worker is still there");
      std::thread::sleep(Duration::from_millis(20));
    }
    tiles.replace(pages(pdf, 0..10), |_| None, &no_assets(), 0);
    finished(&tiles, 10);
  }

  #[test]
  fn one_pdf_is_rendered_by_several_workers() {
    let together = std::sync::Barrier::new(3);
    // returns only once three pages are rendered at the same time
    let (tiles, pdf) = fake(3, move |_| {
      together.wait();
    });
    tiles.replace(pages(pdf, 0..3), |_| None, &no_assets(), 0);
    let mut done = finished(&tiles, 3);
    done.sort_unstable();
    assert_eq!(done, [0, 1, 2]);
    assert!(tiles.is_idle());
  }

  #[test]
  fn each_tile_is_delivered_when_it_is_done() {
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let wait = Mutex::new(wait);
    let (tiles, pdf) = fake(1, move |i| {
      if i == 1 {
        let _ = lock(&wait).recv();
      }
    });
    tiles.replace(pages(pdf, 0..2), |_| None, &no_assets(), 0);
    assert_eq!(finished(&tiles, 1), [0], "while the next one is rendered");
    assert!(!tiles.is_idle());
    go.send(()).unwrap();
    assert_eq!(finished(&tiles, 1), [1]);
  }

  #[test]
  fn what_a_new_frame_does_not_miss_is_dropped_before_it_starts() {
    let (started, starts) = std::sync::mpsc::channel();
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let (started, wait) = (Mutex::new(started), Mutex::new(wait));
    let (tiles, pdf) = fake(1, move |i| {
      let _ = lock(&started).send(i);
      let _ = lock(&wait).recv();
    });
    tiles.replace(pages(pdf, 0..50), |_| None, &no_assets(), 0);
    assert_eq!(starts.recv().unwrap(), 0);
    // still being rendered: not started again
    tiles.replace(pages(pdf, [0, 70, 71]), |_| None, &no_assets(), 0);
    drop(go);
    assert_eq!(finished(&tiles, 3), [0, 70, 71]);
    assert_eq!(starts.try_iter().collect::<Vec<_>>(), [70, 71]);
    tiles.replace(pages(pdf, [0]), |_| None, &no_assets(), 0);
    assert_eq!(finished(&tiles, 1), [0], "delivered but missed again");
  }

  #[test]
  fn a_pdf_without_bytes_is_not_asked_for_until_it_is_delivered() {
    let mut store = MemoryAssetStore::new();
    let broken = store.put(b"not a pdf".to_vec());
    let assets: Assets = Arc::new(store);
    let tiles = PdfTiles::with_workers(2);
    let (missing, bad) = (request(AssetId::new(), 0), request(AssetId::new(), 0));
    let hash = |a| (a == bad.asset).then_some(broken);
    tiles.replace(vec![missing, bad], hash, &assets, 0);
    let mut done = Vec::new();
    while done.len() < 2 {
      done.extend(pollster::block_on(tiles.results().next()).unwrap());
    }
    let of = |key| done.iter().find(|(k, _)| *k == key).map(|(_, t)| t);
    assert!(matches!(of(missing.key), Some(Tile::Unavailable)));
    assert!(matches!(of(bad.key), Some(Tile::Failed)));
    tiles.replace(vec![missing], hash, &assets, 0);
    assert!(tiles.is_idle(), "the host waits before it looks again");
    tiles.delivered(&missing.key);
    tiles.replace(vec![missing], hash, &assets, 0);
    assert_eq!(finished(&tiles, 1), [0]);
  }

  #[test]
  fn closing_the_notebook_ends_the_workers() {
    let (tiles, pdf) = fake(2, |_| {});
    tiles.replace(pages(pdf, 0..10), |_| None, &no_assets(), 0);
    finished(&tiles, 10);
    let results = tiles.results();
    drop(tiles);
    assert!(pollster::block_on(results.next()).is_none());
    let end = std::time::Instant::now() + IDLE;
    while Arc::strong_count(&results.0) > 1 {
      assert!(std::time::Instant::now() < end, "a worker is still there");
      std::thread::sleep(Duration::from_millis(5));
    }
  }
}
