//! Regression tests for M19-8: long text box repeated commits, scattered multi-paragraph undo/redo,
//! non-mergeable blocks, and cross-device/reopen equivalence.

use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use oxnote_core::{
  Block, BlockContent, BlockId, NodeId, Notebook, Page, PageId, Paragraph, Point, Section, SectionEntry, SectionId,
  Table, TextContent, TextItem, TextRun, TextStyle,
};
use oxnote_editor::{Editor, Item, TEXT_COMMIT_MS, TextPos};
use oxnote_store::{FileStat, MemoryStorage, Op, Storage, Store, into_ops};
use uuid::Uuid;

#[derive(Clone)]
struct MeasuringStorage {
  inner: Arc<Mutex<MemoryStorage>>,
  appends: Arc<AtomicU64>,
  bytes: Arc<AtomicU64>,
  fail_append: Arc<AtomicBool>,
}

impl MeasuringStorage {
  fn new() -> (Self, Arc<AtomicU64>, Arc<AtomicU64>) {
    let appends = Arc::new(AtomicU64::new(0));
    let bytes = Arc::new(AtomicU64::new(0));
    (
      Self {
        inner: Arc::new(Mutex::new(MemoryStorage::new())),
        appends: appends.clone(),
        bytes: bytes.clone(),
        fail_append: Arc::new(AtomicBool::new(false)),
      },
      appends,
      bytes,
    )
  }

  fn snapshot(&self) -> MemoryStorage {
    self.inner.lock().unwrap().clone()
  }
}

impl Storage for MeasuringStorage {
  fn list(&self, dir: &str) -> io::Result<Vec<String>> {
    self.inner.lock().unwrap().list(dir)
  }
  fn read_from(&self, path: &str, offset: u64) -> io::Result<Option<Vec<u8>>> {
    self.inner.lock().unwrap().read_from(path, offset)
  }
  fn len(&self, path: &str) -> io::Result<Option<u64>> {
    self.inner.lock().unwrap().len(path)
  }
  fn stat(&self, path: &str) -> io::Result<Option<FileStat>> {
    self.inner.lock().unwrap().stat(path)
  }
  fn append(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    if self.fail_append.load(Ordering::Relaxed) {
      return Err(io::Error::other("injected append error"));
    }
    self.appends.fetch_add(1, Ordering::Relaxed);
    self.bytes.fetch_add(data.len() as u64, Ordering::Relaxed);
    self.inner.lock().unwrap().append(path, data)
  }
  fn create_new(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    self.inner.lock().unwrap().create_new(path, data)
  }
  fn replace(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    self.inner.lock().unwrap().replace(path, data)
  }
  fn rename(&mut self, from: &str, to: &str) -> io::Result<()> {
    self.inner.lock().unwrap().rename(from, to)
  }
  fn remove(&mut self, path: &str) -> io::Result<()> {
    self.inner.lock().unwrap().remove(path)
  }
}

fn formatted_paragraphs(n: usize) -> TextContent {
  let bold = TextStyle {
    bold: true,
    ..Default::default()
  };
  let italic = TextStyle {
    italic: true,
    ..Default::default()
  };
  let items = (0..n)
    .map(|i| {
      TextItem::Paragraph(Paragraph {
        id: NodeId::new(),
        runs: vec![
          TextRun::plain(format!("Paragraph {i:04}: introducing ")),
          TextRun {
            text: format!("term-{i:04}"),
            style: bold.clone(),
            link: None,
          },
          TextRun {
            text: " with notes and details.".into(),
            style: italic.clone(),
            link: None,
          },
        ],
        ..Default::default()
      })
    })
    .collect();
  TextContent { items }
}

fn editor_with_text(
  content: TextContent,
) -> (
  Editor<MeasuringStorage>,
  MeasuringStorage,
  PageId,
  BlockId,
  Arc<AtomicU64>,
  Arc<AtomicU64>,
) {
  let block = Block::new(Point::new(20.0, 20.0), BlockContent::Text(content));
  let block_id = block.id;
  let mut page = Page::new("text-perf");
  page.blocks.push(block);
  let page_id = page.id;
  let mut nb = Notebook::new("text-perf");
  nb.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "S".into(),
    color: None,
    pages: vec![page],
  }));
  let (storage, appends, bytes) = MeasuringStorage::new();
  let mut store = Store::create(storage.clone(), nb.id, Uuid::from_u128(1)).unwrap();
  store.apply(into_ops(nb), 0).unwrap();
  let mut ed = Editor::new(store);
  ed.open_page(page_id).unwrap();
  ed.take_delta();
  appends.store(0, Ordering::Relaxed);
  bytes.store(0, Ordering::Relaxed);
  (ed, storage, page_id, block_id, appends, bytes)
}

#[test]
fn scattered_undo_many_on_long_text_box_emits_small_incremental_update() {
  let n_paras = 400;
  let (mut ed, storage, _page_id, _block_id, appends, bytes) = editor_with_text(formatted_paragraphs(n_paras));
  ed.text_click(Point::new(30.0, 30.0)).unwrap();

  let mut now = 0i64;
  let positions = [0, 399, 50, 350, 100, 300, 150, 250, 200, 10];
  for &pi in &positions {
    ed.text_set_caret(TextPos::new(pi, usize::MAX), false).unwrap();
    ed.text_insert("x").unwrap();
    now += TEXT_COMMIT_MS + 10;
    appends.store(0, Ordering::Relaxed);
    bytes.store(0, Ordering::Relaxed);
    ed.tick(now).unwrap();
    assert_eq!(appends.load(Ordering::Relaxed), 1);
    assert!(
      bytes.load(Ordering::Relaxed) < 1024,
      "single-char commit wrote {} bytes",
      bytes.load(Ordering::Relaxed)
    );
  }
  let after_edits = ed.page().unwrap();

  appends.store(0, Ordering::Relaxed);
  bytes.store(0, Ordering::Relaxed);
  let batch = ed.undo_many(positions.len()).unwrap();
  assert_eq!(batch.steps, positions.len());
  assert!(batch.changed);
  assert_eq!(appends.load(Ordering::Relaxed), 1);
  // 10 single-char undos across 400 paragraphs must NOT delete and re-insert all 400 paragraphs (~60 KB).
  assert!(
    bytes.load(Ordering::Relaxed) < 4096,
    "undo_many(10) across scattered paragraphs wrote {} bytes (re-inserted unchanged paragraphs!)",
    bytes.load(Ordering::Relaxed)
  );

  appends.store(0, Ordering::Relaxed);
  bytes.store(0, Ordering::Relaxed);
  let batch = ed.redo_many(positions.len()).unwrap();
  assert_eq!(batch.steps, positions.len());
  assert!(batch.changed);
  assert_eq!(appends.load(Ordering::Relaxed), 1);
  assert!(
    bytes.load(Ordering::Relaxed) < 4096,
    "redo_many(10) across scattered paragraphs wrote {} bytes",
    bytes.load(Ordering::Relaxed)
  );
  assert_eq!(ed.page().unwrap(), after_edits);

  let reopened = Store::open(storage.snapshot(), Uuid::from_u128(99)).unwrap();
  assert_eq!(reopened.notebook(), ed.notebook());
}

fn prose_paragraphs(n: usize, bytes_per_para: usize) -> TextContent {
  let unit = "The quick brown fox jumps over the lazy dog while taking detailed lecture notes. ";
  let items = (0..n)
    .map(|i| {
      let mut s = format!("Section {i:03}: ");
      while s.len() < bytes_per_para {
        s.push_str(unit);
      }
      s.truncate(bytes_per_para);
      TextItem::Paragraph(Paragraph {
        id: NodeId::new(),
        runs: vec![TextRun::plain(s)],
        ..Default::default()
      })
    })
    .collect();
  TextContent { items }
}

#[test]
fn long_prose_box_repeated_commits_and_undo_emit_small_updates() {
  let n_paras = 200;
  let (mut ed, storage, _page_id, _block_id, appends, bytes) = editor_with_text(prose_paragraphs(n_paras, 1024));
  let initial = ed.page().unwrap();
  ed.text_click(Point::new(30.0, 30.0)).unwrap();

  let mut now = 0i64;
  for step in 1..=25 {
    let pi = (step * 37) % n_paras;
    ed.text_set_caret(TextPos::new(pi, 500), false).unwrap();
    ed.text_insert("word ").unwrap();
    now += TEXT_COMMIT_MS + 10;
    appends.store(0, Ordering::Relaxed);
    bytes.store(0, Ordering::Relaxed);
    ed.tick(now).unwrap();
    assert_eq!(appends.load(Ordering::Relaxed), 1);
    assert!(
      bytes.load(Ordering::Relaxed) < 1024,
      "prose step {step} wrote {} bytes",
      bytes.load(Ordering::Relaxed)
    );
  }
  let after = ed.page().unwrap();

  appends.store(0, Ordering::Relaxed);
  bytes.store(0, Ordering::Relaxed);
  let batch = ed.undo_many(25).unwrap();
  assert_eq!(batch.steps, 25);
  assert_eq!(appends.load(Ordering::Relaxed), 1);
  assert!(
    bytes.load(Ordering::Relaxed) < 8192,
    "undo_many(25) wrote {} bytes",
    bytes.load(Ordering::Relaxed)
  );
  assert_eq!(ed.page().unwrap(), initial);

  let batch = ed.redo_many(25).unwrap();
  assert_eq!(batch.steps, 25);
  assert_eq!(ed.page().unwrap(), after);

  let reopened = Store::open(storage.snapshot(), Uuid::from_u128(99)).unwrap();
  assert_eq!(reopened.notebook(), ed.notebook());
}

#[test]
fn mixed_paragraph_insert_delete_style_and_move_undo_on_long_box() {
  let (mut ed, storage, _page_id, block_id, _, _) = editor_with_text(formatted_paragraphs(120));
  let initial = ed.page().unwrap();
  let mut now = 0i64;

  // Edit 1: split paragraph 10 with Enter + insert
  ed.text_click(Point::new(30.0, 30.0)).unwrap();
  ed.text_set_caret(TextPos::new(10, 5), false).unwrap();
  ed.text_enter().unwrap();
  ed.text_insert("inserted line").unwrap();
  now += TEXT_COMMIT_MS + 10;
  ed.tick(now).unwrap();

  // Edit 2: toggle bold on a slice of paragraph 90
  ed.text_set_caret(TextPos::new(90, 0), false).unwrap();
  ed.text_set_caret(TextPos::new(90, 9), true).unwrap();
  ed.text_toggle_bold().unwrap();
  now += TEXT_COMMIT_MS + 10;
  ed.tick(now).unwrap();

  // Edit 3: move the text box
  ed.text_blur().unwrap();
  ed.select(vec![Item::Block(block_id)]);
  ed.move_selection(40.0, 25.0).unwrap();

  // Edit 4: join paragraph 50 and 51 with Backspace
  ed.text_click(Point::new(70.0, 55.0)).unwrap();
  ed.text_set_caret(TextPos::new(51, 0), false).unwrap();
  ed.text_backspace().unwrap();
  ed.text_blur().unwrap();

  let final_page = ed.page().unwrap();
  let steps = ed.undo_len();
  assert_eq!(steps, 4);

  // Undo all in one burst, then redo step-by-step, then undo step-by-step.
  assert_eq!(ed.undo_many(steps).unwrap().steps, steps);
  assert_eq!(ed.page().unwrap(), initial);
  for _ in 0..steps {
    assert!(ed.redo().unwrap());
  }
  assert_eq!(ed.page().unwrap(), final_page);
  for _ in 0..steps {
    assert!(ed.undo().unwrap());
  }
  assert_eq!(ed.page().unwrap(), initial);
  assert_eq!(ed.redo_many(steps).unwrap().steps, steps);
  assert_eq!(ed.page().unwrap(), final_page);

  let reopened = Store::open(storage.snapshot(), Uuid::from_u128(99)).unwrap();
  assert_eq!(reopened.notebook(), ed.notebook());
}

#[test]
fn failed_append_on_long_text_box_leaves_store_clean_and_recovers() {
  let (mut ed, storage, _page_id, _block_id, _, _) = editor_with_text(formatted_paragraphs(200));
  ed.text_click(Point::new(30.0, 30.0)).unwrap();

  let mut now = 0i64;
  ed.text_set_caret(TextPos::new(50, usize::MAX), false).unwrap();
  ed.text_insert(" first").unwrap();
  now += TEXT_COMMIT_MS + 10;
  ed.tick(now).unwrap();
  let after_first = ed.page().unwrap();

  // Inject append failure on the second commit: the store must stay as the log has it.
  ed.text_set_caret(TextPos::new(150, usize::MAX), false).unwrap();
  ed.text_insert(" second").unwrap();
  storage.fail_append.store(true, Ordering::Relaxed);
  now += TEXT_COMMIT_MS + 10;
  assert!(ed.tick(now).is_err());
  assert_eq!(
    ed.store().unwrap().notebook().entries,
    Store::open(storage.snapshot(), Uuid::from_u128(98))
      .unwrap()
      .notebook()
      .entries
  );

  // Heal storage, type more, commit and verify exact convergence.
  storage.fail_append.store(false, Ordering::Relaxed);
  ed.text_insert(" recovered").unwrap();
  ed.text_blur().unwrap();
  let after_second = ed.page().unwrap();
  assert_ne!(after_second, after_first);
  assert!(ed.undo().unwrap());
  assert_eq!(ed.page().unwrap(), after_first);
  assert!(ed.redo().unwrap());
  assert_eq!(ed.page().unwrap(), after_second);

  let reopened = Store::open(storage.snapshot(), Uuid::from_u128(99)).unwrap();
  assert_eq!(reopened.notebook(), ed.notebook());
}

#[test]
fn non_mergeable_text_box_still_commits_and_undoes() {
  let content = TextContent {
    items: vec![
      TextItem::Paragraph(Paragraph {
        id: NodeId::new(),
        runs: vec![TextRun::plain("before")],
        ..Default::default()
      }),
      TextItem::Table(Table::default()),
      TextItem::Paragraph(Paragraph {
        id: NodeId::new(),
        runs: vec![TextRun::plain("after")],
        ..Default::default()
      }),
    ],
  };
  let (mut ed, storage, _page_id, _block_id, _, _) = editor_with_text(content);
  let initial = ed.page().unwrap();
  ed.text_click(Point::new(30.0, 30.0)).unwrap();
  ed.text_set_caret(TextPos::new(0, 6), false).unwrap();
  ed.text_insert("!").unwrap();
  ed.text_blur().unwrap();
  let after = ed.page().unwrap();
  assert_ne!(after, initial);
  assert!(ed.undo().unwrap());
  assert_eq!(ed.page().unwrap(), initial);
  assert!(ed.redo().unwrap());
  assert_eq!(ed.page().unwrap(), after);
  let reopened = Store::open(storage.snapshot(), Uuid::from_u128(99)).unwrap();
  assert_eq!(reopened.notebook(), ed.notebook());
}

struct Rng(u64);

impl Rng {
  fn below(&mut self, n: usize) -> usize {
    self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = self.0;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    ((z ^ (z >> 31)) % n as u64) as usize
  }
}

/// Undo and redo, one by one and many at once, always lead to a page that was there before, also when writes fail, and
/// the log says the same.
#[test]
fn random_edits_undo_and_redo_to_the_pages_there_were() {
  for seed in 0..24 {
    let r = &mut Rng(seed);
    let (mut ed, storage, _, block, _, _) = editor_with_text(formatted_paragraphs([6, 20, 70][seed as usize % 3]));
    // `pages[i]`: with `i` steps done
    let mut pages = vec![ed.page().unwrap()];
    let mut now = 0;
    for step in 0..40 {
      let at = format!("seed {seed}, step {step}");
      let failing = r.below(6) == 0;
      match r.below(10) {
        kind @ 0..2 => {
          let count = 1 + r.below(if kind == 0 { 1 } else { 6 });
          let undo = r.below(3) > 0;
          let (before, done) = (ed.page().unwrap(), ed.undo_len());
          let run = |ed: &mut Editor<MeasuringStorage>| if undo { ed.undo_many(count) } else { ed.redo_many(count) };
          storage.fail_append.store(failing, Ordering::Relaxed);
          let result = run(&mut ed);
          storage.fail_append.store(false, Ordering::Relaxed);
          if result.is_err() {
            assert!(failing, "{at}: {result:?}");
            assert_eq!(ed.page().unwrap(), before, "{at}: a failed step");
            assert_eq!(ed.undo_len(), done, "{at}");
            run(&mut ed).unwrap();
          }
          let expected = if undo {
            done.saturating_sub(count)
          } else {
            (done + count).min(pages.len() - 1)
          };
          assert_eq!(ed.undo_len(), expected, "{at}");
          assert_eq!(ed.page().unwrap(), pages[expected], "{at}: undo {undo}, {count} steps");
        }
        2 => {
          ed.text_blur().unwrap();
          ed.select(vec![Item::Block(block)]);
          ed.move_selection(1.0 + r.below(3) as f32, 2.0).unwrap();
        }
        _ => {
          let page = ed.page().unwrap();
          let BlockContent::Text(text) = &page.blocks[0].content else {
            panic!("not a text");
          };
          let paragraph = r.below(text.items.len());
          let place = page.blocks[0].position;
          ed.text_click(Point::new(place.x + 5.0, place.y + 5.0)).unwrap();
          ed.text_set_caret(TextPos::new(paragraph, r.below(12)), false).unwrap();
          match r.below(6) {
            0 => ed.text_enter().unwrap(),
            1 => ed.text_backspace().unwrap(),
            2 => {
              ed.text_set_caret(TextPos::new(paragraph, 20), true).unwrap();
              ed.text_toggle_bold().unwrap();
            }
            _ => ed
              .text_insert(["x", "ä", "a\u{308}", "😀", "👨\u{200d}👩\u{200d}👧"][r.below(5)])
              .unwrap(),
          }
          now += TEXT_COMMIT_MS + 10;
          storage.fail_append.store(failing, Ordering::Relaxed);
          let result = ed.tick(now);
          storage.fail_append.store(false, Ordering::Relaxed);
          if result.is_err() {
            assert!(failing, "{at}: {result:?}");
            ed.text_blur().unwrap();
          }
        }
      }
      let done = ed.undo_len();
      if pages.get(done) != Some(&ed.page().unwrap()) {
        pages.truncate(done);
        assert_eq!(pages.len(), done, "{at}: steps");
        pages.push(ed.page().unwrap());
      }
      if step % 8 == 7 {
        let reopened = Store::open(storage.snapshot(), Uuid::from_u128(99)).unwrap();
        assert_eq!(reopened.notebook(), ed.notebook(), "{at}: the log");
      }
    }
  }
}

/// Undo and redo of a text take back what was typed and leave alone what another device did meanwhile: the same for a
/// short text, which the history keeps whole, and for a long one.
#[test]
fn undo_and_redo_keep_what_another_device_changed() {
  for paragraphs in [6, 100] {
    let (mut ed, storage, _, block, _, _) = editor_with_text(formatted_paragraphs(paragraphs));
    let text = |ed: &mut Editor<MeasuringStorage>| {
      let page = ed.page().unwrap();
      let BlockContent::Text(text) = &page.blocks[0].content else {
        panic!("not a text");
      };
      (page.blocks[0].position, text.clone())
    };
    let append = |text: &mut TextContent, paragraph: usize, typed: &str| {
      if let TextItem::Paragraph(p) = &mut text.items[paragraph] {
        p.runs.last_mut().unwrap().text.push_str(typed);
      }
    };
    let (_, mut expected) = text(&mut ed);
    ed.text_click(Point::new(30.0, 30.0)).unwrap();
    ed.text_set_caret(TextPos::new(2, usize::MAX), false).unwrap();
    ed.text_insert("mine").unwrap();
    ed.text_blur().unwrap();

    let mut other = Store::open(storage.clone(), Uuid::from_u128(7)).unwrap();
    let (_, mut theirs) = text(&mut ed);
    append(&mut theirs, 4, "theirs");
    let place = Point::new(300.0, 200.0);
    let moved = Op::UpdateBlock {
      id: block,
      position: Some(place),
      size: None,
      anchor: None,
      pos: None,
      content: None,
    };
    let typed = other.text_update(block, &theirs).unwrap().unwrap();
    other.apply(vec![moved, typed], 1).unwrap();
    assert!(ed.refresh().unwrap() > 0);

    append(&mut expected, 4, "theirs");
    assert!(ed.undo().unwrap(), "{paragraphs} paragraphs");
    assert_eq!(
      text(&mut ed),
      (place, expected.clone()),
      "{paragraphs} paragraphs, undo"
    );
    assert!(ed.redo().unwrap(), "{paragraphs} paragraphs");
    assert_eq!(text(&mut ed), (place, theirs.clone()), "{paragraphs} paragraphs, redo");

    // where both typed there is no going back to what it was before
    other.refresh().unwrap();
    append(&mut theirs, 2, "too");
    let typed = other.text_update(block, &theirs).unwrap().unwrap();
    other.apply(vec![typed], 2).unwrap();
    assert!(ed.refresh().unwrap() > 0);
    ed.undo().unwrap();
    assert_eq!(text(&mut ed), (place, theirs), "{paragraphs} paragraphs, typed by both");
  }
}
