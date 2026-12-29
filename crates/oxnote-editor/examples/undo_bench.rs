//! CPU and storage cost of undo/redo on the synthetic 20 000-stroke page:
//! `cargo run --release -p oxnote-editor --example undo_bench`.
//!
//! Measures single-step and 200-step bursts in memory and in a notebook folder on disk, across:
//! drawn strokes, erases, 2 000-stroke lasso moves, text edits, pasted images, PDF page deletes,
//! plus single-block (20 000 strokes in one ink layer) and OneNote-style (20 000 1-stroke blocks) layouts.

use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use oxnote_core::synthetic::{LARGE_STROKES, SEED, ink_page};
use oxnote_core::{
  Block, BlockContent, Color, InkContent, InkPoint, InkTool, Notebook, Page, PageId, Point, Section, SectionEntry,
  SectionId, Stroke, StrokeId,
};
use oxnote_editor::{Editor, Item, PdfInsert, PointerKind, Sample, Tool};
use oxnote_pdf::testpdf;
use oxnote_store::{FileStat, FsStorage, MemoryStorage, Storage, Store, into_ops};
use uuid::Uuid;

const BURST: usize = 200;
const ROUNDS: usize = 3;

/// Wraps any `Storage` to count append syscalls and bytes written.
#[derive(Clone)]
struct CountingStorage<S> {
  inner: S,
  appends: Arc<AtomicU64>,
  bytes: Arc<AtomicU64>,
}

impl<S> CountingStorage<S> {
  fn new(inner: S) -> (Self, Arc<AtomicU64>, Arc<AtomicU64>) {
    let appends = Arc::new(AtomicU64::new(0));
    let bytes = Arc::new(AtomicU64::new(0));
    (
      Self {
        inner,
        appends: appends.clone(),
        bytes: bytes.clone(),
      },
      appends,
      bytes,
    )
  }
}

impl<S: Storage> Storage for CountingStorage<S> {
  fn list(&self, dir: &str) -> io::Result<Vec<String>> {
    self.inner.list(dir)
  }
  fn read_from(&self, path: &str, offset: u64) -> io::Result<Option<Vec<u8>>> {
    self.inner.read_from(path, offset)
  }
  fn len(&self, path: &str) -> io::Result<Option<u64>> {
    self.inner.len(path)
  }
  fn stat(&self, path: &str) -> io::Result<Option<FileStat>> {
    self.inner.stat(path)
  }
  fn append(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    self.appends.fetch_add(1, Ordering::Relaxed);
    self.bytes.fetch_add(data.len() as u64, Ordering::Relaxed);
    self.inner.append(path, data)
  }
  fn create_new(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    self.inner.create_new(path, data)
  }
  fn replace(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    self.inner.replace(path, data)
  }
  fn rename(&mut self, from: &str, to: &str) -> io::Result<()> {
    self.inner.rename(from, to)
  }
  fn remove(&mut self, path: &str) -> io::Result<()> {
    self.inner.remove(path)
  }
  fn modified_secs(&self, path: &str) -> io::Result<Option<u64>> {
    self.inner.modified_secs(path)
  }
  fn touch(&self, path: &str) -> io::Result<()> {
    self.inner.touch(path)
  }
}

struct TempDir(PathBuf);

impl TempDir {
  fn new(name: &str) -> Self {
    let dir = std::env::temp_dir().join(format!("oxnote-undo-bench-{name}-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    Self(dir)
  }
}

impl Drop for TempDir {
  fn drop(&mut self) {
    let _ = std::fs::remove_dir_all(&self.0);
  }
}

fn make_stroke(i: usize) -> Stroke {
  let y = 100.0 + (i % 100) as f32 * 10.0;
  let x0 = 50.0 + (i / 100) as f32 * 40.0;
  let points = (0..40)
    .map(|j| InkPoint::with_pressure(x0 + j as f32 * 1.5, y + (j as f32 * 0.3).sin() * 3.0, 0.5))
    .collect();
  Stroke {
    id: StrokeId::new(),
    tool: InkTool::Pen,
    color: Color::BLACK,
    width: 1.5,
    fit_to_curve: false,
    flat_ends: false,
    points,
  }
}

/// Minimal valid 1x1 PNG bytes.
fn tiny_png() -> Vec<u8> {
  vec![
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00,
    0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49,
    0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00,
    0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
  ]
}

fn notebook_with(page: Page) -> (Notebook, PageId) {
  let page_id = page.id;
  let mut nb = Notebook::new("undo-bench");
  nb.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "Synthetic".into(),
    color: None,
    pages: vec![page],
  }));
  (nb, page_id)
}

fn single_block_page(strokes: usize) -> Page {
  let base = ink_page(strokes);
  let all: Vec<Stroke> = base
    .blocks
    .into_iter()
    .flat_map(|b| match b.content {
      BlockContent::Ink(ink) => ink.strokes,
      _ => Vec::new(),
    })
    .collect();
  let mut page = Page::new("");
  page.blocks = vec![Block::new(Point::ZERO, BlockContent::Ink(InkContent { strokes: all }))];
  page
}

fn per_stroke_block_page(strokes: usize) -> Page {
  let base = ink_page(strokes);
  let mut page = Page::new("");
  page.blocks = base
    .blocks
    .into_iter()
    .flat_map(|b| match b.content {
      BlockContent::Ink(ink) => ink.strokes,
      _ => Vec::new(),
    })
    .map(|s| Block::new(Point::ZERO, BlockContent::Ink(InkContent { strokes: vec![s] })))
    .collect();
  page
}

fn ms(d: Duration) -> f64 {
  d.as_secs_f64() * 1000.0
}

fn print_row(label: &str, mut samples: Vec<Duration>, appends: u64, bytes: u64) {
  samples.sort();
  let median = samples[samples.len() / 2];
  let min = samples[0];
  let max = *samples.last().unwrap();
  println!(
    "  {label:<34} median {:>8.3} ms (min {:>7.3}, max {:>7.3}) | appends {:>5} | {:>7.1} KiB",
    ms(median),
    ms(min),
    ms(max),
    appends,
    bytes as f64 / 1024.0
  );
}

fn run_suite<S: Storage>(name: &str, make_storage: impl Fn() -> S, base_page: impl Fn() -> Page) {
  println!("\n=== {name} ===");

  // 1. Drawn strokes: 1 undo & 200 undos (and 200 redos)
  {
    let mut t_one = Vec::new();
    let mut t_burst = Vec::new();
    let mut t_redo = Vec::new();
    let (mut app_one, mut bytes_one) = (0, 0);
    let (mut app_burst, mut bytes_burst) = (0, 0);
    let (mut app_redo, mut bytes_redo) = (0, 0);
    for _ in 0..ROUNDS {
      let (nb, page_id) = notebook_with(base_page());
      let (storage, appends, bytes) = CountingStorage::new(make_storage());
      let mut store = Store::create(storage, nb.id, Uuid::new_v4()).expect("store");
      store.apply(into_ops(nb), 0).expect("init");
      let mut ed = Editor::new(store);
      ed.open_page(page_id).expect("open");
      for i in 0..=BURST {
        ed.add_stroke(make_stroke(i)).expect("add");
      }
      ed.take_delta();

      appends.store(0, Ordering::Relaxed);
      bytes.store(0, Ordering::Relaxed);
      let t = Instant::now();
      assert!(ed.undo().expect("undo 1"));
      let _ = ed.take_delta();
      t_one.push(t.elapsed());
      app_one = appends.load(Ordering::Relaxed);
      bytes_one = bytes.load(Ordering::Relaxed);

      appends.store(0, Ordering::Relaxed);
      bytes.store(0, Ordering::Relaxed);
      let t = Instant::now();
      assert_eq!(ed.undo_many(BURST).expect("undo burst").steps, BURST);
      let _ = ed.take_delta();
      t_burst.push(t.elapsed());
      app_burst = appends.load(Ordering::Relaxed);
      bytes_burst = bytes.load(Ordering::Relaxed);

      appends.store(0, Ordering::Relaxed);
      bytes.store(0, Ordering::Relaxed);
      let t = Instant::now();
      assert_eq!(ed.redo_many(BURST).expect("redo burst").steps, BURST);
      let _ = ed.take_delta();
      t_redo.push(t.elapsed());
      app_redo = appends.load(Ordering::Relaxed);
      bytes_redo = bytes.load(Ordering::Relaxed);
    }
    print_row("drawn strokes: 1 undo", t_one, app_one, bytes_one);
    print_row("drawn strokes: 200 undos (batch)", t_burst, app_burst, bytes_burst);
    print_row("drawn strokes: 200 redos (batch)", t_redo, app_redo, bytes_redo);
  }

  // 2. Erases: 200 single-stroke erases -> 1 undo, 200 undos
  {
    let mut t_one = Vec::new();
    let mut t_burst = Vec::new();
    let (mut app_one, mut bytes_one) = (0, 0);
    let (mut app_burst, mut bytes_burst) = (0, 0);
    for _ in 0..ROUNDS {
      let (nb, page_id) = notebook_with(base_page());
      let (storage, appends, bytes) = CountingStorage::new(make_storage());
      let mut store = Store::create(storage, nb.id, Uuid::new_v4()).expect("store");
      store.apply(into_ops(nb), 0).expect("init");
      let mut ed = Editor::new(store);
      ed.open_page(page_id).expect("open");
      ed.prepare_hits().expect("hits");
      let targets: Vec<Item> = ed
        .page()
        .unwrap()
        .blocks
        .iter()
        .filter_map(|b| match &b.content {
          BlockContent::Ink(ink) => Some(ink.strokes.iter().map(|s| Item::Stroke(b.id, s.id)).collect::<Vec<_>>()),
          _ => None,
        })
        .flatten()
        .take(BURST + 1)
        .collect();
      for item in targets {
        ed.select(vec![item]);
        ed.delete_selection().expect("delete");
      }
      ed.take_delta();

      appends.store(0, Ordering::Relaxed);
      bytes.store(0, Ordering::Relaxed);
      let t = Instant::now();
      assert!(ed.undo().expect("undo erase 1"));
      let _ = ed.take_delta();
      t_one.push(t.elapsed());
      app_one = appends.load(Ordering::Relaxed);
      bytes_one = bytes.load(Ordering::Relaxed);

      appends.store(0, Ordering::Relaxed);
      bytes.store(0, Ordering::Relaxed);
      let t = Instant::now();
      assert_eq!(ed.undo_many(BURST).expect("undo erase burst").steps, BURST);
      let _ = ed.take_delta();
      t_burst.push(t.elapsed());
      app_burst = appends.load(Ordering::Relaxed);
      bytes_burst = bytes.load(Ordering::Relaxed);
    }
    print_row("erases: 1 undo", t_one, app_one, bytes_one);
    print_row("erases: 200 undos (batch)", t_burst, app_burst, bytes_burst);
  }

  // 3. Lasso move of 2 000 strokes -> 1 undo, 1 redo
  {
    let mut t_undo = Vec::new();
    let mut t_redo = Vec::new();
    let (mut app_u, mut bytes_u) = (0, 0);
    let (mut app_r, mut bytes_r) = (0, 0);
    for _ in 0..ROUNDS {
      let (nb, page_id) = notebook_with(base_page());
      let (storage, appends, bytes) = CountingStorage::new(make_storage());
      let mut store = Store::create(storage, nb.id, Uuid::new_v4()).expect("store");
      store.apply(into_ops(nb), 0).expect("init");
      let mut ed = Editor::new(store);
      ed.open_page(page_id).expect("open");
      ed.prepare_hits().expect("hits");
      let items: Vec<Item> = ed
        .page()
        .unwrap()
        .blocks
        .iter()
        .filter_map(|b| match &b.content {
          BlockContent::Ink(ink) => Some(ink.strokes.iter().map(|s| Item::Stroke(b.id, s.id)).collect::<Vec<_>>()),
          _ => None,
        })
        .flatten()
        .take(2_000)
        .collect();
      ed.select(items);
      ed.move_selection(25.0, -15.0).expect("move");
      ed.take_delta();

      appends.store(0, Ordering::Relaxed);
      bytes.store(0, Ordering::Relaxed);
      let t = Instant::now();
      assert!(ed.undo().expect("undo move 2000"));
      let _ = ed.take_delta();
      t_undo.push(t.elapsed());
      app_u = appends.load(Ordering::Relaxed);
      bytes_u = bytes.load(Ordering::Relaxed);

      appends.store(0, Ordering::Relaxed);
      bytes.store(0, Ordering::Relaxed);
      let t = Instant::now();
      assert!(ed.redo().expect("redo move 2000"));
      let _ = ed.take_delta();
      t_redo.push(t.elapsed());
      app_r = appends.load(Ordering::Relaxed);
      bytes_r = bytes.load(Ordering::Relaxed);
    }
    print_row("lasso move 2000: 1 undo", t_undo, app_u, bytes_u);
    print_row("lasso move 2000: 1 redo", t_redo, app_r, bytes_r);
  }

  // 4. Text edits: 200 commits -> 1 undo, 200 undos
  {
    let mut t_one = Vec::new();
    let mut t_burst = Vec::new();
    let (mut app_one, mut bytes_one) = (0, 0);
    let (mut app_burst, mut bytes_burst) = (0, 0);
    for _ in 0..ROUNDS {
      let (nb, page_id) = notebook_with(base_page());
      let (storage, appends, bytes) = CountingStorage::new(make_storage());
      let mut store = Store::create(storage, nb.id, Uuid::new_v4()).expect("store");
      store.apply(into_ops(nb), 0).expect("init");
      let mut ed = Editor::new(store);
      ed.open_page(page_id).expect("open");
      ed.set_tool(Tool::Text).expect("text");
      ed.text_click(Point::new(100.0, 100.0)).expect("click");
      let mut now = 0i64;
      for i in 0..=BURST {
        ed.tick(now).expect("tick");
        ed.text_insert(&format!("w{i} ")).expect("insert");
        now += 600;
        ed.tick(now).expect("commit");
      }
      ed.text_blur().expect("blur");
      ed.take_delta();

      appends.store(0, Ordering::Relaxed);
      bytes.store(0, Ordering::Relaxed);
      let t = Instant::now();
      assert!(ed.undo().expect("undo text 1"));
      let _ = ed.take_delta();
      t_one.push(t.elapsed());
      app_one = appends.load(Ordering::Relaxed);
      bytes_one = bytes.load(Ordering::Relaxed);

      appends.store(0, Ordering::Relaxed);
      bytes.store(0, Ordering::Relaxed);
      let t = Instant::now();
      assert_eq!(ed.undo_many(BURST).expect("undo text burst").steps, BURST);
      let _ = ed.take_delta();
      t_burst.push(t.elapsed());
      app_burst = appends.load(Ordering::Relaxed);
      bytes_burst = bytes.load(Ordering::Relaxed);
    }
    print_row("text edits: 1 undo", t_one, app_one, bytes_one);
    print_row("text edits: 200 undos (batch)", t_burst, app_burst, bytes_burst);
  }

  // A text box typed into and moved in turns: 1 vs 200 undos
  {
    let (mut t_one, mut t_all, mut app, mut size) = (Vec::new(), Vec::new(), [0; 2], [0; 2]);
    for _ in 0..ROUNDS {
      let (nb, page_id) = notebook_with(base_page());
      let (storage, appends, bytes) = CountingStorage::new(make_storage());
      let mut store = Store::create(storage, nb.id, Uuid::new_v4()).expect("store");
      store.apply(into_ops(nb), 0).expect("init");
      let mut ed = Editor::new(store);
      ed.open_page(page_id).expect("open");
      type_and_move(&mut ed, BURST + 1);
      for (steps, times) in [(1, &mut t_one), (BURST, &mut t_all)] {
        appends.store(0, Ordering::Relaxed);
        bytes.store(0, Ordering::Relaxed);
        let t = Instant::now();
        assert_eq!(ed.undo_many(steps).expect("undo").steps, steps);
        let _ = ed.take_delta();
        times.push(t.elapsed());
        app[usize::from(steps > 1)] = appends.load(Ordering::Relaxed);
        size[usize::from(steps > 1)] = bytes.load(Ordering::Relaxed);
      }
    }
    print_row("text + box moves: 1 undo", t_one, app[0], size[0]);
    print_row("text + box moves: 200 undos", t_all, app[1], size[1]);
  }

  // 5. Pasted pictures: 200 inserts -> 1 undo, 200 undos
  {
    let png = tiny_png();
    let mut t_one = Vec::new();
    let mut t_burst = Vec::new();
    let (mut app_one, mut bytes_one) = (0, 0);
    let (mut app_burst, mut bytes_burst) = (0, 0);
    for _ in 0..ROUNDS {
      let (nb, page_id) = notebook_with(base_page());
      let (storage, appends, bytes) = CountingStorage::new(make_storage());
      let mut store = Store::create(storage, nb.id, Uuid::new_v4()).expect("store");
      store.apply(into_ops(nb), 0).expect("init");
      let mut ed = Editor::new(store);
      ed.open_page(page_id).expect("open");
      for i in 0..=BURST {
        ed.insert_image(&png, (1, 1), Point::new(50.0 + i as f32, 50.0), 400.0, None)
          .expect("img");
      }
      ed.take_delta();

      appends.store(0, Ordering::Relaxed);
      bytes.store(0, Ordering::Relaxed);
      let t = Instant::now();
      assert!(ed.undo().expect("undo img 1"));
      let _ = ed.take_delta();
      t_one.push(t.elapsed());
      app_one = appends.load(Ordering::Relaxed);
      bytes_one = bytes.load(Ordering::Relaxed);

      appends.store(0, Ordering::Relaxed);
      bytes.store(0, Ordering::Relaxed);
      let t = Instant::now();
      assert_eq!(ed.undo_many(BURST).expect("undo img burst").steps, BURST);
      let _ = ed.take_delta();
      t_burst.push(t.elapsed());
      app_burst = appends.load(Ordering::Relaxed);
      bytes_burst = bytes.load(Ordering::Relaxed);
    }
    print_row("pasted pictures: 1 undo", t_one, app_one, bytes_one);
    print_row("pasted pictures: 200 undos (batch)", t_burst, app_burst, bytes_burst);
  }

  // 6. PDF deletes: insert lecture_v1 (multiple pages), delete pages one by one -> 1 undo, all undos
  {
    let pdf = testpdf::lecture_v1();
    let mut t_one = Vec::new();
    let mut t_all = Vec::new();
    let (mut app_one, mut bytes_one) = (0, 0);
    let (mut app_all, mut bytes_all) = (0, 0);
    for _ in 0..ROUNDS {
      let (nb, page_id) = notebook_with(base_page());
      let (storage, appends, bytes) = CountingStorage::new(make_storage());
      let mut store = Store::create(storage, nb.id, Uuid::new_v4()).expect("store");
      store.apply(into_ops(nb), 0).expect("init");
      let mut ed = Editor::new(store);
      ed.open_page(page_id).expect("open");
      let ins = ed
        .insert_pdf(&pdf, Point::new(1600.0, 20.0), PdfInsert::default())
        .expect("insert pdf");
      let n_pages = ins.blocks.len() as u32;
      for i in 0..n_pages {
        ed.delete_pdf_pages(ins.document, i..i + 1).expect("del pdf page");
      }
      ed.take_delta();

      appends.store(0, Ordering::Relaxed);
      bytes.store(0, Ordering::Relaxed);
      let t = Instant::now();
      assert!(ed.undo().expect("undo pdf 1"));
      let _ = ed.take_delta();
      t_one.push(t.elapsed());
      app_one = appends.load(Ordering::Relaxed);
      bytes_one = bytes.load(Ordering::Relaxed);

      appends.store(0, Ordering::Relaxed);
      bytes.store(0, Ordering::Relaxed);
      let t = Instant::now();
      let rest = (n_pages - 1) as usize;
      assert_eq!(ed.undo_many(rest).expect("undo pdf rest").steps, rest);
      let _ = ed.take_delta();
      t_all.push(t.elapsed());
      app_all = appends.load(Ordering::Relaxed);
      bytes_all = bytes.load(Ordering::Relaxed);
    }
    print_row("PDF delete: 1 undo", t_one, app_one, bytes_one);
    print_row("PDF delete: rest undos (batch)", t_all, app_all, bytes_all);
  }
}

/// `steps` undo steps on one text box: typing and moving it in turns.
fn type_and_move<S: Storage>(ed: &mut Editor<S>, steps: usize) {
  let mut now = 0;
  for i in 0..steps {
    let page = ed.page().expect("page");
    let text = page
      .blocks
      .iter()
      .find(|b| matches!(b.content, BlockContent::Text(_)) && b.position.y >= 900.0);
    match text {
      Some(b) if i % 2 == 1 => {
        ed.select(vec![Item::Block(b.id)]);
        ed.move_selection(1.0, 0.0).expect("move");
      }
      _ => {
        now += 1000;
        let at = text.map_or(Point::new(900.0, 900.0), |b| b.position);
        ed.tick(now).expect("tick");
        ed.set_tool(Tool::Text).expect("tool");
        ed.text_click(Point::new(at.x + 2.0, at.y + 2.0)).expect("click");
        ed.text_insert("word ").expect("type");
        ed.text_blur().expect("blur");
      }
    }
    assert_eq!(ed.undo_len(), i + 1);
  }
  ed.take_delta();
}

fn main() {
  println!("undo-bench: seed {SEED:#x}, {LARGE_STROKES} strokes, burst {BURST}, rounds {ROUNDS}");
  // Small page (250 strokes) + large page (20 000 strokes) to verify neither small nor large pages regress.
  run_suite(
    "small page (250 strokes) / MemoryStorage",
    MemoryStorage::default,
    || ink_page(250),
  );
  // Note: Editor::pointer_down with Pen adds strokes into one session ink layer; also test single-block 20k and
  // 20k single-stroke blocks (OneNote import layout) to expose both intra-block and per-block scaling.
  run_suite(
    "20k synthetic (200x100) / MemoryStorage",
    MemoryStorage::default,
    || ink_page(LARGE_STROKES),
  );

  run_suite(
    "20k synthetic (200x100) / FsStorage (disk)",
    || {
      let dir = TempDir::new("fs");
      let path = dir.0.clone();
      std::mem::forget(dir);
      FsStorage::new(path)
    },
    || ink_page(LARGE_STROKES),
  );

  // Also measure single-block 20 000 strokes (session ink layer growth) and 20 000 1-stroke blocks (OneNote import)
  println!("\n=== Layout scaling (MemoryStorage, 20k strokes) ===");
  for (label, page_fn) in [
    ("single-block (1x20000)", single_block_page as fn(usize) -> Page),
    ("per-stroke-block (20000x1)", per_stroke_block_page as fn(usize) -> Page),
  ] {
    println!("-- {label} --");
    // 1. Erase 201 strokes, undo 1 and 200
    {
      let (nb, page_id) = notebook_with(page_fn(LARGE_STROKES));
      let (storage, appends, bytes) = CountingStorage::new(MemoryStorage::default());
      let mut store = Store::create(storage, nb.id, Uuid::new_v4()).expect("store");
      store.apply(into_ops(nb), 0).expect("init");
      let mut ed = Editor::new(store);
      ed.open_page(page_id).expect("open");
      ed.prepare_hits().expect("hits");
      let targets: Vec<Item> = ed
        .page()
        .unwrap()
        .blocks
        .iter()
        .filter_map(|b| match &b.content {
          BlockContent::Ink(ink) => Some(ink.strokes.iter().map(|s| Item::Stroke(b.id, s.id)).collect::<Vec<_>>()),
          _ => None,
        })
        .flatten()
        .take(BURST + 1)
        .collect();
      for item in targets {
        ed.select(vec![item]);
        ed.delete_selection().expect("del");
      }
      ed.take_delta();
      appends.store(0, Ordering::Relaxed);
      bytes.store(0, Ordering::Relaxed);
      let t = Instant::now();
      assert!(ed.undo().expect("undo 1"));
      let _ = ed.take_delta();
      print_row(
        "erases: 1 undo",
        vec![t.elapsed()],
        appends.load(Ordering::Relaxed),
        bytes.load(Ordering::Relaxed),
      );

      appends.store(0, Ordering::Relaxed);
      bytes.store(0, Ordering::Relaxed);
      let t = Instant::now();
      assert_eq!(ed.undo_many(BURST).expect("undo burst").steps, BURST);
      let _ = ed.take_delta();
      print_row(
        "erases: 200 undos (batch)",
        vec![t.elapsed()],
        appends.load(Ordering::Relaxed),
        bytes.load(Ordering::Relaxed),
      );
    }

    // 2. Lasso move 2 000 strokes -> 1 undo
    {
      let (nb, page_id) = notebook_with(page_fn(LARGE_STROKES));
      let (storage, appends, bytes) = CountingStorage::new(MemoryStorage::default());
      let mut store = Store::create(storage, nb.id, Uuid::new_v4()).expect("store");
      store.apply(into_ops(nb), 0).expect("init");
      let mut ed = Editor::new(store);
      ed.open_page(page_id).expect("open");
      ed.prepare_hits().expect("hits");
      let items: Vec<Item> = ed
        .page()
        .unwrap()
        .blocks
        .iter()
        .filter_map(|b| match &b.content {
          BlockContent::Ink(ink) => Some(ink.strokes.iter().map(|s| Item::Stroke(b.id, s.id)).collect::<Vec<_>>()),
          _ => None,
        })
        .flatten()
        .take(2_000)
        .collect();
      ed.select(items);
      ed.move_selection(25.0, -15.0).expect("move");
      ed.take_delta();
      appends.store(0, Ordering::Relaxed);
      bytes.store(0, Ordering::Relaxed);
      let t = Instant::now();
      assert!(ed.undo().expect("undo move 2000"));
      let _ = ed.take_delta();
      print_row(
        "lasso move 2000: 1 undo",
        vec![t.elapsed()],
        appends.load(Ordering::Relaxed),
        bytes.load(Ordering::Relaxed),
      );
    }
  }

  // The whole ink layer moved and one of its strokes erased, in turns: every second step needs the staged strokes
  for strokes in [250, LARGE_STROKES] {
    let (nb, page_id) = notebook_with(single_block_page(strokes));
    let (storage, appends, bytes) = CountingStorage::new(MemoryStorage::default());
    let mut store = Store::create(storage, nb.id, Uuid::new_v4()).expect("store");
    store.apply(into_ops(nb), 0).expect("init");
    let mut ed = Editor::new(store);
    ed.open_page(page_id).expect("open");
    let page = ed.page().expect("page");
    let block = &page.blocks[0];
    let BlockContent::Ink(ink) = &block.content else {
      unreachable!()
    };
    for s in &ink.strokes[..10] {
      ed.select(vec![Item::Block(block.id)]);
      ed.move_selection(1.0, 0.0).expect("move");
      ed.select(vec![Item::Stroke(block.id, s.id)]);
      ed.delete_selection().expect("erase");
    }
    ed.take_delta();
    for steps in [1, 19] {
      appends.store(0, Ordering::Relaxed);
      bytes.store(0, Ordering::Relaxed);
      let t = Instant::now();
      assert_eq!(ed.undo_many(steps).expect("undo").steps, steps);
      let _ = ed.take_delta();
      print_row(
        &format!("layer moves + erases ({strokes}): {steps}"),
        vec![t.elapsed()],
        appends.load(Ordering::Relaxed),
        bytes.load(Ordering::Relaxed),
      );
    }
  }

  // Stage probes on the 20 000-stroke page
  println!("\n=== Stage probes (20k synthetic 200x100) ===");
  {
    let (nb, page_id) = notebook_with(ink_page(LARGE_STROKES));
    let mut store = Store::create(MemoryStorage::default(), nb.id, Uuid::new_v4()).expect("store");
    store.apply(into_ops(nb), 0).expect("init");
    let mut ed = Editor::new(store);
    ed.open_page(page_id).expect("open");
    let t = Instant::now();
    let snap = ed.page_snapshot().expect("snapshot");
    println!("  editor.page_snapshot() (20k):      {:>8.3} ms", ms(t.elapsed()));
    let t = Instant::now();
    let page = snap.into_page();
    println!("  PageSnapshot::into_page() (worker):{:>8.3} ms", ms(t.elapsed()));

    // Time JSON serialization + State::apply of a 2000-stroke AddStrokes op
    let sample_strokes: Vec<Stroke> = page
      .blocks
      .iter()
      .filter_map(|b| match &b.content {
        BlockContent::Ink(ink) => Some(ink.strokes.as_slice()),
        _ => None,
      })
      .flatten()
      .take(2_000)
      .cloned()
      .collect();
    let block_id = page.blocks[0].id;
    let op = oxnote_store::Op::AddStrokes {
      block: block_id,
      strokes: sample_strokes.clone(),
      after: None,
      revive: false,
    };
    let t = Instant::now();
    let json = serde_json::to_vec(&op).expect("json");
    println!(
      "  serde_json::to_vec (2000 strokes): {:>8.3} ms ({:.1} KiB)",
      ms(t.elapsed()),
      json.len() as f64 / 1024.0
    );
    let t = Instant::now();
    let mut c = sample_strokes.clone();
    for s in &mut c {
      s.canonicalize();
    }
    println!("  canonicalize (2000 strokes):       {:>8.3} ms", ms(t.elapsed()));
    let t = Instant::now();
    let mut idx = oxnote_ink::StrokeIndex::new();
    for (i, s) in sample_strokes.iter().enumerate() {
      idx.insert(i, s, Point::ZERO);
    }
    println!("  StrokeIndex::insert (2000 strokes):{:>8.3} ms", ms(t.elapsed()));
    let t = Instant::now();
    for (i, s) in sample_strokes.iter().enumerate() {
      idx.remove(i);
      idx.insert(i, s, Point::new(10.0, 10.0));
    }
    println!("  StrokeIndex rem+ins (2000 strokes):{:>8.3} ms", ms(t.elapsed()));

    // Minor 6 probe: 1-stroke undo on 1x20000 while holding PageSnapshot (concurrent background prepare)
    {
      let (nb, pid) = notebook_with(single_block_page(LARGE_STROKES));
      let mut st = Store::create(MemoryStorage::default(), nb.id, Uuid::new_v4()).expect("store");
      st.apply(into_ops(nb), 0).expect("init");
      let mut e = Editor::new(st);
      e.open_page(pid).expect("open");
      e.prepare_hits().expect("hits");
      let target = e
        .page()
        .unwrap()
        .blocks
        .iter()
        .find_map(|b| match &b.content {
          BlockContent::Ink(ink) => Some(Item::Stroke(b.id, ink.strokes[0].id)),
          _ => None,
        })
        .unwrap();
      e.select(vec![target]);
      e.delete_selection().expect("del");
      e.take_delta();
      let held_snap = e.page_snapshot().expect("snap");
      let t = Instant::now();
      assert!(e.undo().expect("undo while snap held"));
      let d = t.elapsed();
      drop(held_snap);
      println!("  1x20000 1-stroke undo (snap held): {:>8.3} ms", ms(d));
    }

    // Important 5 probe: 10 separate 2 000-stroke moves drained with 8 ms frame budget
    {
      let (nb, pid) = notebook_with(ink_page(LARGE_STROKES));
      let mut st = Store::create(MemoryStorage::default(), nb.id, Uuid::new_v4()).expect("store");
      st.apply(into_ops(nb), 0).expect("init");
      let mut e = Editor::new(st);
      e.open_page(pid).expect("open");
      e.prepare_hits().expect("hits");
      let items: Vec<Item> = e
        .page()
        .unwrap()
        .blocks
        .iter()
        .filter_map(|b| match &b.content {
          BlockContent::Ink(ink) => Some(ink.strokes.iter().map(|s| Item::Stroke(b.id, s.id)).collect::<Vec<_>>()),
          _ => None,
        })
        .flatten()
        .take(2_000)
        .collect();
      e.select(items);
      for _ in 0..10 {
        e.move_selection(5.0, 0.0).expect("move");
      }
      e.take_delta();
      let mut frames = Vec::new();
      let mut rem = 10usize;
      while rem > 0 {
        let start = Instant::now();
        let b = e
          .undo_many_budget(rem, || {
            Duration::from_millis(8).saturating_sub(start.elapsed()).as_micros() as u64
          })
          .expect("budgeted undo");
        let _ = e.take_delta();
        frames.push((b.steps, ms(start.elapsed())));
        rem -= b.steps;
        if b.steps == 0 {
          break;
        }
      }
      println!(
        "  10x 2000-stroke moves (8ms budget): {} frames {:?}",
        frames.len(),
        frames
      );
    }

    // Memory probe: StrokePoints heap bytes on 20k synthetic page + sizeof(Stroke)
    let pts_bytes: usize = page
      .blocks
      .iter()
      .filter_map(|b| match &b.content {
        BlockContent::Ink(ink) => Some(ink.strokes.iter().map(|s| s.points.heap_bytes()).sum::<usize>()),
        _ => None,
      })
      .sum();
    println!(
      "  memory (20k page): sizeof(Stroke)={} B, StrokePoints heap={:.2} MiB",
      std::mem::size_of::<Stroke>(),
      pts_bytes as f64 / (1024.0 * 1024.0)
    );
  }

  // Clean up any temp dirs created for FsStorage
  let _ = std::fs::read_dir(std::env::temp_dir()).map(|entries| {
    for e in entries.flatten() {
      if e.file_name().to_string_lossy().starts_with("oxnote-undo-bench-") {
        let _ = std::fs::remove_dir_all(e.path());
      }
    }
  });
}

// Keep unused imports silent if needed
#[allow(dead_code)]
fn _touch_imports() -> (PointerKind, Sample) {
  (PointerKind::Pen, Sample::new(0.0, 0.0, 0))
}
