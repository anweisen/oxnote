//! Work-counting regression tests for M19-2: storage appends, ops applied, delta coalescing, spatial index
//! preservation, canvas uploads, command queue batching and multi-step undo/redo equivalence.

use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use oxnote_core::{
  Block, BlockContent, BlockId, Color, InkContent, InkPoint, InkTool, Notebook, Page, PageId, Point, Section,
  SectionEntry, SectionId, Stroke, StrokeId,
};
use oxnote_editor::{
  CommandHost, CommandQueue, Editor, EditorError, Item, KeyGroup, Motion, PdfInsert, PointerKind, QueuedCommand,
  Sample, Tool, UndoBatch,
};
use oxnote_pdf::testpdf;
use oxnote_store::{FileStat, MemoryStorage, Storage, Store, into_ops};
use uuid::Uuid;

#[derive(Clone)]
struct CountingStorage {
  inner: Arc<Mutex<MemoryStorage>>,
  appends: Arc<AtomicU64>,
  /// If > 0, fail when the 1-based append count reaches this value.
  fail_on: Arc<AtomicU64>,
}

impl CountingStorage {
  fn new() -> (Self, Arc<AtomicU64>) {
    let (s, appends, _) = Self::with_fault();
    (s, appends)
  }

  fn with_fault() -> (Self, Arc<AtomicU64>, Arc<AtomicU64>) {
    let appends = Arc::new(AtomicU64::new(0));
    let fail_on = Arc::new(AtomicU64::new(0));
    (
      Self {
        inner: Arc::new(Mutex::new(MemoryStorage::new())),
        appends: appends.clone(),
        fail_on: fail_on.clone(),
      },
      appends,
      fail_on,
    )
  }
}

impl Storage for CountingStorage {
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
    let n = self.appends.fetch_add(1, Ordering::Relaxed) + 1;
    let target = self.fail_on.load(Ordering::Relaxed);
    if target > 0 && n >= target {
      return Err(io::Error::other("injected append failure"));
    }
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

fn make_stroke(i: usize) -> Stroke {
  let y = 10.0 + (i % 50) as f32 * 5.0;
  let x = 10.0 + (i / 50) as f32 * 20.0;
  Stroke {
    id: StrokeId::new(),
    tool: InkTool::Pen,
    color: Color::BLACK,
    width: 1.5,
    fit_to_curve: false,
    points: vec![InkPoint::new(x, y), InkPoint::new(x + 12.0, y + 3.0)].into(),
  }
}

fn tiny_png() -> Vec<u8> {
  vec![
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00,
    0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49,
    0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00,
    0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
  ]
}

fn editor_with(page: Page) -> (Editor<CountingStorage>, PageId, Arc<AtomicU64>) {
  let page_id = page.id;
  let mut nb = Notebook::new("perf");
  nb.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "S".into(),
    color: None,
    pages: vec![page],
  }));
  let (storage, appends) = CountingStorage::new();
  let mut store = Store::create(storage, nb.id, Uuid::from_u128(1)).unwrap();
  store.apply(into_ops(nb), 0).unwrap();
  let mut ed = Editor::new(store);
  ed.open_page(page_id).unwrap();
  ed.take_delta();
  appends.store(0, Ordering::Relaxed);
  (ed, page_id, appends)
}

#[test]
fn lasso_move_across_many_blocks_uses_one_append_on_undo_and_redo() {
  // 200 separate 1-stroke ink blocks (OneNote import layout)
  let mut page = Page::new("");
  page.blocks = (0..200)
    .map(|i| {
      Block::new(
        Point::ZERO,
        BlockContent::Ink(InkContent {
          strokes: vec![make_stroke(i)],
        }),
      )
    })
    .collect();
  let (mut ed, _, appends) = editor_with(page);
  let items: Vec<Item> = ed
    .page()
    .unwrap()
    .blocks
    .iter()
    .filter_map(|b| match &b.content {
      BlockContent::Ink(ink) => Some(Item::Stroke(b.id, ink.strokes[0].id)),
      _ => None,
    })
    .collect();
  ed.select(items);
  appends.store(0, Ordering::Relaxed);
  ed.move_selection(15.0, 10.0).unwrap();
  assert_eq!(appends.load(Ordering::Relaxed), 1, "move must batch into one append");
  ed.take_delta();

  appends.store(0, Ordering::Relaxed);
  assert!(ed.undo().unwrap());
  assert_eq!(appends.load(Ordering::Relaxed), 1, "undo must batch into one append");
  let delta = ed.take_delta();
  assert_eq!(delta.added_strokes.len(), 200);
  assert_eq!(delta.removed_strokes.len(), 200);

  appends.store(0, Ordering::Relaxed);
  assert!(ed.redo().unwrap());
  assert_eq!(appends.load(Ordering::Relaxed), 1, "redo must batch into one append");
}

#[test]
fn pdf_delete_and_undo_use_one_append_per_step_and_one_per_burst() {
  let (mut ed, _, appends) = editor_with(Page::new(""));
  let ins = ed
    .insert_pdf(&testpdf::lecture_v1(), Point::new(20.0, 20.0), PdfInsert::default())
    .unwrap();
  let original = ed.page().unwrap();
  let n_pages = ins.blocks.len() as u32;
  appends.store(0, Ordering::Relaxed);
  ed.delete_pdf_pages(ins.document, 0..1).unwrap();
  assert_eq!(appends.load(Ordering::Relaxed), 1, "pdf delete must use one append");

  for i in 1..n_pages {
    ed.delete_pdf_pages(ins.document, i..i + 1).unwrap();
  }
  ed.take_delta();

  appends.store(0, Ordering::Relaxed);
  let ops_before = ed.store().unwrap().op_count();
  let batch = ed.undo_many(n_pages as usize).unwrap();
  assert_eq!(batch.steps, n_pages as usize);
  assert!(batch.changed);
  assert_eq!(
    appends.load(Ordering::Relaxed),
    1,
    "undoing all PDF deletes in a burst must use one append"
  );
  // 1 PutDocument + at most (n_pages - 1) UpdateBlocks (no redundant intermediate updates)
  assert!(ed.store().unwrap().op_count() - ops_before <= u64::from(n_pages));
  assert_eq!(ed.page().unwrap(), original);
}

#[test]
fn undo_many_200_drawn_strokes_uses_one_append_and_coalesced_ops() {
  let (mut ed, _, appends) = editor_with(Page::new(""));
  for i in 0..200 {
    ed.add_stroke(make_stroke(i)).unwrap();
  }
  let full = ed.page().unwrap();
  ed.take_delta();

  appends.store(0, Ordering::Relaxed);
  let ops_before = ed.store().unwrap().op_count();
  let batch = ed.undo_many(200).unwrap();
  assert_eq!(batch.steps, 200);
  assert!(batch.changed);
  assert_eq!(appends.load(Ordering::Relaxed), 1);
  assert_eq!(
    ed.store().unwrap().op_count() - ops_before,
    2,
    "1 RemoveStrokes + 1 DeleteBlock for the empty ink layer"
  );
  let delta = ed.take_delta();
  assert_eq!(delta.removed_strokes.len(), 200);
  assert!(delta.added_strokes.is_empty());
  assert!(ed.page().unwrap().blocks.is_empty());

  appends.store(0, Ordering::Relaxed);
  let ops_before = ed.store().unwrap().op_count();
  let batch = ed.redo_many(200).unwrap();
  assert_eq!(batch.steps, 200);
  assert!(batch.changed);
  assert_eq!(appends.load(Ordering::Relaxed), 1);
  assert_eq!(
    ed.store().unwrap().op_count() - ops_before,
    2,
    "1 CreateBlock + 1 AddStrokes"
  );
  // Recreated ink layer has a new BlockId; strokes match in exact order
  let after = ed.page().unwrap();
  fn strokes_of(p: &Page) -> Vec<&Stroke> {
    p.blocks
      .iter()
      .filter_map(|b| match &b.content {
        BlockContent::Ink(ink) => Some(ink.strokes.iter().collect::<Vec<_>>()),
        _ => None,
      })
      .flatten()
      .collect()
  }
  assert_eq!(strokes_of(&after), strokes_of(&full));
}

#[test]
fn undo_many_200_text_edits_emits_one_op_and_preserves_step_by_step_redo() {
  let (mut ed, _, appends) = editor_with(Page::new(""));
  ed.set_tool(Tool::Text).unwrap();
  ed.text_click(Point::new(50.0, 50.0)).unwrap();
  let mut now = 0i64;
  let mut snapshots = Vec::new();
  for i in 0..200 {
    ed.tick(now).unwrap();
    ed.text_insert(&format!("{i} ")).unwrap();
    now += 600;
    ed.tick(now).unwrap();
    snapshots.push(ed.page().unwrap());
  }
  ed.text_blur().unwrap();
  ed.take_delta();

  appends.store(0, Ordering::Relaxed);
  let ops_before = ed.store().unwrap().op_count();
  // Undo 199 steps back to snapshot[0]
  let batch = ed.undo_many(199).unwrap();
  assert_eq!(batch.steps, 199);
  assert_eq!(appends.load(Ordering::Relaxed), 1);
  assert_eq!(
    ed.store().unwrap().op_count() - ops_before,
    1,
    "200 text edits undone together emit one TextUpdate op"
  );
  let delta = ed.take_delta();
  assert_eq!(delta.changed_blocks.len(), 1);
  assert_eq!(ed.page().unwrap(), snapshots[0]);

  // Stepping redo 1-by-1 still replays every intermediate text snapshot
  for expected in &snapshots[1..] {
    assert!(ed.redo().unwrap());
    assert_eq!(ed.page().unwrap(), *expected);
  }
}

#[test]
fn undo_text_and_image_preserves_hit_index() {
  let mut page = Page::new("");
  page.blocks.push(Block::new(
    Point::ZERO,
    BlockContent::Ink(InkContent {
      strokes: (0..100).map(make_stroke).collect(),
    }),
  ));
  let (mut ed, _, appends) = editor_with(page);
  ed.prepare_hits().unwrap();
  assert!(ed.has_hit_index());

  // Pasted image create + undo must not drop the ink hit index
  let png = tiny_png();
  for i in 0..50 {
    ed.insert_image(&png, (1, 1), Point::new(i as f32 * 5.0, 200.0), 400.0, None)
      .unwrap();
  }
  assert!(ed.has_hit_index(), "inserting images must keep StrokeIndex");
  appends.store(0, Ordering::Relaxed);
  ed.undo_many(50).unwrap();
  assert_eq!(appends.load(Ordering::Relaxed), 1);
  assert!(ed.has_hit_index(), "undoing images must keep StrokeIndex");

  // Text edit + undo must not drop the ink hit index
  ed.set_tool(Tool::Text).unwrap();
  ed.text_click(Point::new(10.0, 300.0)).unwrap();
  ed.text_insert("hello").unwrap();
  ed.text_blur().unwrap();
  assert!(ed.has_hit_index(), "creating text block must keep StrokeIndex");
  ed.undo().unwrap();
  assert!(ed.has_hit_index(), "undoing text block must keep StrokeIndex");
}

#[test]
fn undo_many_matches_step_by_step_on_random_history() {
  // Run 20 seeded edit histories (strokes, erases, lasso moves, PDFs with annotation layers + page deletes, images,
  // formatted text) on two identical editors: undo/redo one in bursts and the other step-by-step, comparing pages,
  // undo/redo stack depths, and reopened logs.
  let png = tiny_png();
  let pdf_bytes = testpdf::lecture_v1();
  for seed in 1..=20u64 {
    let mut rng = 0x00c0_ffee_1902_u64 ^ seed.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    let mut next = || {
      rng = rng.wrapping_add(0x9e37_79b9_7f4a_7c15);
      let mut z = rng;
      z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
      z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
      z ^ (z >> 31)
    };
    let mut base_page = Page::new("");
    base_page.blocks.push(Block::new(
      Point::ZERO,
      BlockContent::Ink(InkContent {
        strokes: (0..30).map(make_stroke).collect(),
      }),
    ));
    let (mut batched, page_id, b_storage, _, _) = editor_with_fault(base_page.clone());
    let (mut single, _, s_storage, _, _) = editor_with_fault(base_page);
    let mut b_pdf = None;
    let mut s_pdf = None;
    let mut now = 0i64;

    for i in 0..36 {
      let kind = next() % 7;
      match kind {
        0 => {
          let (x, y) = if next() % 2 == 0 {
            (420.0 + (next() % 50) as f32, 40.0 + (next() % 100) as f32)
          } else {
            (20.0 + (next() % 80) as f32, 20.0 + (next() % 180) as f32)
          };
          let s = Stroke {
            id: StrokeId::new(),
            tool: InkTool::Pen,
            color: Color::BLACK,
            width: 1.5,
            fit_to_curve: false,
            points: vec![InkPoint::new(x, y), InkPoint::new(x + 12.0, y + 3.0)].into(),
          };
          batched.add_stroke(s.clone()).unwrap();
          single.add_stroke(s).unwrap();
        }
        1 => {
          // erase one stroke by StrokeId (works even if annotation layer BlockId differs)
          let target_sid = batched.page().unwrap().blocks.iter().find_map(|b| match &b.content {
            BlockContent::Ink(ink) if !ink.strokes.is_empty() => {
              let idx = (next() as usize) % ink.strokes.len();
              Some(ink.strokes[idx].id)
            }
            _ => None,
          });
          if let Some(sid) = target_sid {
            for ed in [&mut batched, &mut single] {
              if let Some(bid) = ed.page().unwrap().blocks.iter().find_map(|b| match &b.content {
                BlockContent::Ink(ink) if ink.strokes.iter().any(|s| s.id == sid) => Some(b.id),
                _ => None,
              }) {
                ed.select(vec![Item::Stroke(bid, sid)]);
                ed.delete_selection().unwrap();
              }
            }
          }
        }
        2 => {
          // move up to 4 strokes matched by StrokeId
          let target_sids: Vec<StrokeId> = batched
            .page()
            .unwrap()
            .blocks
            .iter()
            .filter_map(|b| match &b.content {
              BlockContent::Ink(ink) => Some(ink.strokes.iter().map(|s| s.id).collect::<Vec<_>>()),
              _ => None,
            })
            .flatten()
            .take(4)
            .collect();
          if !target_sids.is_empty() {
            let dx = ((next() % 20) as f32) - 10.0;
            let dy = ((next() % 20) as f32) - 10.0;
            for ed in [&mut batched, &mut single] {
              let items: Vec<Item> = ed
                .page()
                .unwrap()
                .blocks
                .iter()
                .filter_map(|b| match &b.content {
                  BlockContent::Ink(ink) => Some(
                    ink
                      .strokes
                      .iter()
                      .filter(|s| target_sids.contains(&s.id))
                      .map(|s| Item::Stroke(b.id, s.id))
                      .collect::<Vec<_>>(),
                  ),
                  _ => None,
                })
                .flatten()
                .collect();
              ed.select(items);
              ed.move_selection(dx, dy).unwrap();
            }
          }
        }
        3 => {
          let pos = Point::new((i * 7) as f32, 400.0);
          for ed in [&mut batched, &mut single] {
            ed.insert_image(&png, (1, 1), pos, 200.0, None).unwrap();
          }
        }
        4 if b_pdf.is_none() => {
          let p = Point::new(400.0, 20.0);
          b_pdf = Some(
            batched
              .insert_pdf(&pdf_bytes, p, PdfInsert::default())
              .unwrap()
              .document,
          );
          s_pdf = Some(single.insert_pdf(&pdf_bytes, p, PdfInsert::default()).unwrap().document);
        }
        5 if b_pdf.is_some() => {
          let bd = b_pdf.unwrap();
          let sd = s_pdf.unwrap();
          let rem = batched
            .meta()
            .documents
            .iter()
            .find(|d| d.id == bd)
            .map_or(0, |d| d.pages.len());
          if rem > 1 {
            let idx = ((next() as usize) % rem) as u32;
            batched.delete_pdf_pages(bd, idx..idx + 1).unwrap();
            single.delete_pdf_pages(sd, idx..idx + 1).unwrap();
          }
        }
        _ => {
          now += 600;
          let toggle_bold = next() % 2 == 0;
          for ed in [&mut batched, &mut single] {
            ed.tick(now).unwrap();
            ed.set_tool(Tool::Text).unwrap();
            ed.text_click(Point::new(300.0, 300.0)).unwrap();
            if toggle_bold {
              ed.text_toggle_bold().unwrap();
            }
            ed.text_insert(&format!("t{i} ")).unwrap();
            ed.text_enter().unwrap();
            ed.text_blur().unwrap();
          }
        }
      }
    }

    let summary = |ed: &Editor<CountingStorage>| {
      let p = ed.page().unwrap();
      let mut strokes: Vec<(Point, Stroke)> = live_strokes_of(&p).into_values().collect();
      strokes.sort_by_key(|(_, s)| s.id);
      let texts: Vec<String> = p
        .blocks
        .iter()
        .filter_map(|b| match &b.content {
          BlockContent::Text(t) => Some(t.plain_text()),
          _ => None,
        })
        .collect();
      let images = p
        .blocks
        .iter()
        .filter(|b| matches!(b.content, BlockContent::Image(_)))
        .count();
      let pdfs = p
        .blocks
        .iter()
        .filter(|b| matches!(b.content, BlockContent::PdfPage(_)))
        .count();
      (strokes, texts, images, pdfs)
    };
    assert_eq!(summary(&batched), summary(&single), "seed {seed}: initial mismatch");

    let u = 18.min(single.undo_len());
    batched.undo_many(u).unwrap();
    for _ in 0..u {
      single.undo().unwrap();
    }
    assert_eq!(summary(&batched), summary(&single), "seed {seed}: after burst undo");
    assert_eq!(batched.undo_len(), single.undo_len());
    assert_eq!(batched.redo_len(), single.redo_len());

    let r = 9.min(single.redo_len());
    batched.redo_many(r).unwrap();
    for _ in 0..r {
      single.redo().unwrap();
    }
    assert_eq!(summary(&batched), summary(&single), "seed {seed}: after burst redo");

    // Reopened logs must match memory and each other
    let mut br = Editor::new(Store::open(b_storage.clone(), Uuid::from_u128(u128::from(seed * 100 + 1))).unwrap());
    let mut sr = Editor::new(Store::open(s_storage.clone(), Uuid::from_u128(u128::from(seed * 100 + 2))).unwrap());
    br.open_page(page_id).unwrap();
    sr.open_page(page_id).unwrap();
    assert_eq!(summary(&br), summary(&batched), "seed {seed}: batched log replay");
    assert_eq!(summary(&br), summary(&sr), "seed {seed}: batched vs single log replay");

    while single.can_redo() {
      assert!(batched.redo().unwrap());
      assert!(single.redo().unwrap());
      assert_eq!(summary(&batched), summary(&single), "seed {seed}: step redo");
    }
    assert!(!batched.can_redo());
  }
}

#[test]
fn command_queue_burst_drives_single_append_and_drops_repeats_on_release() {
  let (mut ed, _, appends) = editor_with(Page::new(""));
  for i in 0..200 {
    ed.add_stroke(make_stroke(i)).unwrap();
  }
  ed.take_delta();

  // Simulate 200 Ctrl+Z events arriving between two frames (1 press + 199 repeats)
  let mut q = CommandQueue::new();
  q.push_undo(false);
  for _ in 1..200 {
    q.push_undo(true);
  }
  assert_eq!(q.len(), 1);

  appends.store(0, Ordering::Relaxed);
  let mut delta_applies = 0u64;
  while let Some(cmd) = q.pop_front() {
    if let QueuedCommand::Undo { count, .. } = cmd {
      let b = ed.undo_many(count).unwrap();
      assert_eq!(b.steps, 200);
    }
  }
  let delta = ed.take_delta();
  if !delta.is_empty() {
    delta_applies += 1;
  }
  assert_eq!(appends.load(Ordering::Relaxed), 1, "200 repeats -> 1 log append");
  assert_eq!(delta_applies, 1, "200 repeats -> 1 canvas delta update");
  assert_eq!(delta.removed_strokes.len(), 200);

  // Now redo all 200, then simulate a time-sliced burst where key is released after slice 1 (10 steps)
  ed.redo_many(200).unwrap();
  q.push_undo(false);
  for _ in 1..100 {
    q.push_undo(true);
  }
  let cmd = q.pop_front().unwrap();
  let QueuedCommand::Undo { count, repeats } = cmd else {
    unreachable!();
  };
  let mut allowed = 10usize;
  let batch = ed
    .undo_many_while(count, || {
      allowed -= 1;
      allowed > 0
    })
    .unwrap();
  assert_eq!(batch.steps, 10);
  if let Some(rem) = (QueuedCommand::Undo { count, repeats }).remainder(batch.steps) {
    q.push_front(rem);
  }
  // User releases Ctrl+Z: all remaining 90 repeats are cancelled immediately
  q.cancel_repeats(KeyGroup::Undo);
  assert!(q.is_empty(), "held key must stop undoing immediately after release");
}

fn editor_with_fault(
  page: Page,
) -> (
  Editor<CountingStorage>,
  PageId,
  CountingStorage,
  Arc<AtomicU64>,
  Arc<AtomicU64>,
) {
  let page_id = page.id;
  let mut nb = Notebook::new("perf");
  nb.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "S".into(),
    color: None,
    pages: vec![page],
  }));
  let (storage, appends, fail_on) = CountingStorage::with_fault();
  let mut store = Store::create(storage.clone(), nb.id, Uuid::from_u128(1)).unwrap();
  store.apply(into_ops(nb), 0).unwrap();
  let mut ed = Editor::new(store);
  ed.open_page(page_id).unwrap();
  ed.take_delta();
  appends.store(0, Ordering::Relaxed);
  (ed, page_id, storage, appends, fail_on)
}

#[test]
fn critical1_pdf_layer_migration_burst_undo_keeps_stroke_editable() {
  let (mut ed, page_id, storage, _, _) = editor_with_fault(Page::new(""));
  // 1. Draw stroke S at (450, 100)
  let s = Stroke {
    id: StrokeId::new(),
    tool: InkTool::Pen,
    color: Color::BLACK,
    width: 1.5,
    fit_to_curve: false,
    points: vec![InkPoint::new(450.0, 100.0), InkPoint::new(470.0, 100.0)].into(),
  };
  let s_id = s.id;
  ed.add_stroke(s).unwrap();
  // 2. Insert a 3-page PDF at (400, 20)
  let doc = ed
    .insert_pdf(&testpdf::lecture_v1(), Point::new(400.0, 20.0), PdfInsert::default())
    .unwrap();
  // 3. Draw on the first PDF page so its annotation layer exists
  ed.add_stroke(Stroke {
    id: StrokeId::new(),
    tool: InkTool::Pen,
    color: Color::BLACK,
    width: 1.5,
    fit_to_curve: false,
    points: vec![InkPoint::new(420.0, 50.0), InkPoint::new(440.0, 50.0)].into(),
  })
  .unwrap();
  // 4. Delete PDF page 1: S changes layer
  ed.delete_pdf_pages(doc.document, 1..2).unwrap();
  // 5. Draw a stroke beside the PDF
  ed.add_stroke(Stroke {
    id: StrokeId::new(),
    tool: InkTool::Pen,
    color: Color::BLACK,
    width: 1.5,
    fit_to_curve: false,
    points: vec![InkPoint::new(20.0, 700.0), InkPoint::new(40.0, 700.0)].into(),
  })
  .unwrap();
  ed.take_delta();
  // 6. Undo 2 steps in one burst, then move S by -50
  ed.undo_many(2).unwrap();
  ed.take_delta();
  let s_block = ed
    .page()
    .unwrap()
    .blocks
    .iter()
    .find_map(|b| match &b.content {
      BlockContent::Ink(ink) if ink.strokes.iter().any(|st| st.id == s_id) => Some(b.id),
      _ => None,
    })
    .expect("S exists after undo_many(2)");
  ed.select(vec![Item::Stroke(s_block, s_id)]);
  ed.move_selection(-50.0, 0.0).unwrap();
  let delta = ed.take_delta();
  let delta_x = delta
    .added_strokes
    .iter()
    .find(|(_, _, st)| st.id == s_id)
    .map(|(_, o, st)| o.x + st.points.xy()[0][0])
    .expect("delta contains moved S");
  let model_x = ed
    .page()
    .unwrap()
    .blocks
    .iter()
    .find_map(|b| match &b.content {
      BlockContent::Ink(ink) => ink
        .strokes
        .iter()
        .find(|st| st.id == s_id)
        .map(|st| b.position.x + st.points.xy()[0][0]),
      _ => None,
    })
    .expect("model has S");
  let reopened = Store::open(storage, Uuid::from_u128(9)).unwrap();
  let mut ed2 = Editor::new(reopened);
  ed2.open_page(page_id).unwrap();
  let reopened_x = ed2
    .page()
    .unwrap()
    .blocks
    .iter()
    .find_map(|b| match &b.content {
      BlockContent::Ink(ink) => ink
        .strokes
        .iter()
        .find(|st| st.id == s_id)
        .map(|st| b.position.x + st.points.xy()[0][0]),
      _ => None,
    })
    .expect("reopened store has S");
  assert!((delta_x - 400.0).abs() < 1.0, "delta_x={delta_x}");
  assert!((model_x - 400.0).abs() < 1.0, "model_x={model_x}");
  assert!((reopened_x - 400.0).abs() < 1.0, "reopened_x={reopened_x}");
}

#[test]
fn important1_failed_append_restores_all_unwritten_steps() {
  let (mut ed, _, _, appends, fail_on) = editor_with_fault(Page::new(""));
  for i in 0..20 {
    ed.add_stroke(make_stroke(i)).unwrap();
  }
  ed.take_delta();
  appends.store(0, Ordering::Relaxed);
  fail_on.store(1, Ordering::Relaxed);

  assert!(ed.undo_many(10).is_err());

  fail_on.store(0, Ordering::Relaxed);
  // All 20 steps must still be on the undo stack!
  let mut undone = 0;
  while ed.undo().unwrap() {
    undone += 1;
  }
  assert_eq!(undone, 20, "failed append must not drop any undo steps");
}

#[test]
fn important2_partial_failure_on_segment_roll_keeps_everything_in_sync() {
  let mut page = Page::new("");
  // 7 separate ink blocks so ops are distinct and can roll a small segment between them
  page.blocks = (0..7)
    .map(|i| {
      Block::new(
        Point::ZERO,
        BlockContent::Ink(InkContent {
          strokes: vec![make_stroke(i)],
        }),
      )
    })
    .collect();
  let (mut ed, page_id, storage, appends, fail_on) = editor_with_fault(page);
  let ids: Vec<_> = ed
    .page()
    .unwrap()
    .blocks
    .iter()
    .map(|b| {
      let BlockContent::Ink(ink) = &b.content else {
        unreachable!();
      };
      (b.id, ink.strokes[0].id)
    })
    .collect();
  // Create 7 undo steps by moving each stroke one by one
  for &(b, s) in &ids {
    ed.select(vec![Item::Stroke(b, s)]);
    ed.move_selection(15.0, 0.0).unwrap();
  }
  ed.prepare_hits().unwrap();
  ed.take_delta();

  // Set tiny segment limit so a 7-op burst splits across at least 2 appends, then fail the 2nd append
  ed.store_mut().unwrap().set_segment_limit(800);
  appends.store(0, Ordering::Relaxed);
  fail_on.store(2, Ordering::Relaxed);

  let err = ed.undo_many(7);
  assert!(err.is_err(), "2nd segment append must fail");

  let delta = ed.take_delta();
  // Clear failure and check consistency with a freshly reopened store
  fail_on.store(0, Ordering::Relaxed);
  let reopened = Store::open(storage.clone(), Uuid::from_u128(9)).unwrap();
  let mut ed2 = Editor::new(reopened);
  ed2.open_page(page_id).unwrap();
  assert_eq!(ed.page().unwrap().blocks, ed2.page().unwrap().blocks);
  assert!(
    delta.reload || !delta.removed_strokes.is_empty(),
    "canvas must be updated for what was written"
  );
  // Undo the remaining steps and redo everything: total steps across both stacks must equal 7
  let mut remaining_undos = 0;
  while ed.undo().unwrap() {
    remaining_undos += 1;
  }
  let mut total_redos = 0;
  while ed.redo().unwrap() {
    total_redos += 1;
  }
  assert_eq!(total_redos, 7, "no steps lost after partial segment-roll failure");
  assert!(
    remaining_undos > 0 && remaining_undos < 7,
    "expected partial commit, remaining_undos={remaining_undos}"
  );
}

#[test]
fn important4_redo_then_undo_in_same_frame_leaves_no_ghost_stroke() {
  let (mut ed, _, _, _, _) = editor_with_fault(Page::new(""));
  for i in 0..5 {
    ed.add_stroke(make_stroke(i)).unwrap();
  }
  ed.undo_many(2).unwrap();
  ed.take_delta();

  // Redo 1 then undo 1 before take_delta() (same frame)
  ed.redo_many(1).unwrap();
  ed.undo_many(1).unwrap();
  let delta = ed.take_delta();

  // Simulate host replay: all removes then all adds
  let mut live: std::collections::HashSet<(oxnote_core::BlockId, StrokeId)> = ed
    .page()
    .unwrap()
    .blocks
    .iter()
    .flat_map(|b| match &b.content {
      BlockContent::Ink(ink) => ink.strokes.iter().map(move |s| (b.id, s.id)).collect::<Vec<_>>(),
      _ => Vec::new(),
    })
    .collect();
  // Start from pre-frame set (same 3 strokes)
  let expected = live.clone();
  for k in &delta.removed_strokes {
    live.remove(k);
  }
  for (b, _, s) in &delta.added_strokes {
    live.insert((*b, s.id));
  }
  assert_eq!(live, expected, "redo+undo in same frame must leave no ghost stroke");
}

#[test]
fn minor1_burst_undo_of_layer_move_and_empty_delete_removes_layer() {
  let (mut ed, _, _, _, _) = editor_with_fault(Page::new(""));
  // Step 1: draw s1 (creates ink layer at (0, 0))
  let s1 = make_stroke(0);
  let s1_id = s1.id;
  ed.add_stroke(s1).unwrap();
  let layer = ed.page().unwrap().blocks[0].id;
  // Step 2: erase s1 (ink layer stays at (0, 0) with 0 strokes)
  ed.select(vec![Item::Stroke(layer, s1_id)]);
  ed.delete_selection().unwrap();
  // Step 3: move the empty ink layer to (30, 40)
  ed.select(vec![Item::Block(layer)]);
  ed.move_selection(30.0, 40.0).unwrap();
  ed.take_delta();

  // Burst undo all 3 steps: undoing move leaves pending pos (0, 0) while store still has (30, 40)
  ed.undo_many(3).unwrap();
  assert!(
    ed.page().unwrap().blocks.is_empty(),
    "empty ink layer must be deleted even after undoing a move in the same burst"
  );
  let mut redos = 0;
  while ed.redo().unwrap() {
    redos += 1;
  }
  assert_eq!(redos, 3);
}

#[test]
fn minor2_burst_undo_on_layer_deleted_by_other_device_emits_no_ghost_strokes() {
  let (mut ed1, page_id, storage, _, _) = editor_with_fault(Page::new(""));
  for i in 0..5 {
    ed1.add_stroke(make_stroke(i)).unwrap();
  }
  let layer = ed1.page().unwrap().blocks[0].id;
  let strokes: Vec<_> = match &ed1.page().unwrap().blocks[0].content {
    BlockContent::Ink(ink) => ink.strokes.iter().map(|s| Item::Stroke(layer, s.id)).collect(),
    _ => unreachable!(),
  };
  // Erase first, then move layer: so undo runs move (touches batch.blocks) BEFORE erase (touches stroke_ops)
  ed1.select(strokes[0..3].to_vec());
  ed1.delete_selection().unwrap();
  ed1.select(vec![Item::Block(layer)]);
  ed1.move_selection(20.0, 0.0).unwrap();
  ed1.prepare_hits().unwrap();

  // Device 2 deletes the entire ink layer
  let store2 = Store::open(storage.clone(), Uuid::from_u128(2)).unwrap();
  let mut ed2 = Editor::new(store2);
  ed2.open_page(page_id).unwrap();
  ed2.select(vec![Item::Block(layer)]);
  ed2.delete_selection().unwrap();

  // Device 1 refreshes, sees layer gone, then burst-undoes move + erase
  ed1.refresh().unwrap();
  ed1.take_delta();
  ed1.undo_many(2).unwrap();
  let delta = ed1.take_delta();
  assert!(
    delta.added_strokes.is_empty(),
    "deleted remote layer must not emit ghost strokes: {:?}",
    delta.added_strokes.len()
  );
}

#[test]
fn critical2_bold_text_redo_undo_burst_is_exact_100_times() {
  for iter in 0..100 {
    let (mut ed, page_id, storage, _, _) = editor_with_fault(Page::new(""));
    ed.set_tool(Tool::Text).unwrap();
    ed.tick(0).unwrap();
    ed.text_click(Point::new(50.0, 50.0)).unwrap();
    ed.text_toggle_bold().unwrap();
    ed.text_insert("First bold line").unwrap();
    ed.text_enter().unwrap();
    ed.tick(1000).unwrap(); // commit step 1
    let expected_step1 = ed.page().unwrap().blocks;

    ed.text_insert("Second bold line").unwrap();
    ed.text_enter().unwrap();
    ed.text_blur().unwrap(); // commit step 2

    // Undo 2, redo 2, undo 1 in bursts
    ed.undo_many(2).unwrap();
    assert!(
      ed.page().unwrap().blocks.is_empty(),
      "iter {iter}: after undo 2 box must be gone"
    );
    ed.redo_many(2).unwrap();
    ed.undo_many(1).unwrap();

    let mem_blocks = ed.page().unwrap().blocks;
    let reopened = Store::open(storage.clone(), Uuid::from_u128(99 + iter)).unwrap();
    let mut ed2 = Editor::new(reopened);
    ed2.open_page(page_id).unwrap();
    assert_eq!(
      mem_blocks,
      ed2.page().unwrap().blocks,
      "iter {iter}: memory must equal replayed log"
    );
    assert_eq!(mem_blocks.len(), 1);
    assert_eq!(
      mem_blocks[0].content, expected_step1[0].content,
      "iter {iter}: burst redo 2 + undo 1 must match step 1 content exactly (including bold runs)"
    );
    assert_eq!(mem_blocks[0].position, expected_step1[0].position);

    // Undoing the remaining 1 step must remove the box completely
    ed.undo_many(1).unwrap();
    assert!(
      ed.page().unwrap().blocks.is_empty(),
      "iter {iter}: box must vanish after undoing all steps"
    );
  }
}

struct MockHost<S: Storage> {
  ed: Editor<S>,
  now_ms: i64,
  paused: bool,
  fit_count: usize,
  layout_refreshes: usize,
  vertical_moves: usize,
  errors: Vec<String>,
}

impl<S: Storage> MockHost<S> {
  fn new(ed: Editor<S>) -> Self {
    Self {
      ed,
      now_ms: 0,
      paused: false,
      fit_count: 0,
      layout_refreshes: 0,
      vertical_moves: 0,
      errors: Vec::new(),
    }
  }
}

impl<S: Storage> CommandHost for MockHost<S> {
  fn refuse_paused(&mut self) -> bool {
    self.paused
  }
  fn undo_many(&mut self, count: usize, rem: &mut dyn FnMut() -> u64) -> Option<Result<UndoBatch, EditorError>> {
    Some(
      self
        .ed
        .tick(self.now_ms)
        .and_then(|_| self.ed.undo_many_budget(count, rem)),
    )
  }
  fn redo_many(&mut self, count: usize, rem: &mut dyn FnMut() -> u64) -> Option<Result<UndoBatch, EditorError>> {
    Some(
      self
        .ed
        .tick(self.now_ms)
        .and_then(|_| self.ed.redo_many_budget(count, rem)),
    )
  }
  fn delete_selection(&mut self) -> bool {
    if self.ed.selection().is_empty() {
      return false;
    }
    if let Err(e) = self.ed.delete_selection() {
      self.errors.push(e.to_string());
    }
    true
  }
  fn text_insert(&mut self, text: &str) -> bool {
    if let Err(e) = self.ed.text_insert(text) {
      self.errors.push(e.to_string());
    }
    true
  }
  fn text_enter(&mut self, count: usize) -> bool {
    for _ in 0..count {
      if let Err(e) = self.ed.text_enter() {
        self.errors.push(e.to_string());
        break;
      }
    }
    true
  }
  fn text_backspace(&mut self, count: usize) -> bool {
    for _ in 0..count {
      if let Err(e) = self.ed.text_backspace() {
        self.errors.push(e.to_string());
        break;
      }
    }
    true
  }
  fn text_delete(&mut self, count: usize) -> bool {
    for _ in 0..count {
      if let Err(e) = self.ed.text_delete() {
        self.errors.push(e.to_string());
        break;
      }
    }
    true
  }
  fn text_move(&mut self, motion: Motion, extend: bool, count: usize) -> bool {
    for _ in 0..count {
      if let Err(e) = self.ed.text_move(motion, extend) {
        self.errors.push(e.to_string());
        break;
      }
    }
    true
  }
  fn refresh_text_layout(&mut self) {
    self.layout_refreshes += 1;
  }
  fn text_vertical(&mut self, _down: bool, _extend: bool) {
    self.vertical_moves += 1;
  }
  fn text_toggle_bold(&mut self) -> bool {
    let _ = self.ed.text_toggle_bold();
    true
  }
  fn text_toggle_italic(&mut self) -> bool {
    let _ = self.ed.text_toggle_italic();
    true
  }
  fn text_blur(&mut self) -> bool {
    let _ = self.ed.text_blur();
    true
  }
  fn fit_width(&mut self) {
    self.fit_count += 1;
  }
  fn record_result(&mut self, res: Result<(), EditorError>) {
    if let Err(e) = res {
      self.errors.push(e.to_string());
    }
  }
}

#[test]
fn important3_held_undo_past_start_leaves_nothing_for_next_pen_stroke() {
  let (mut ed, _, _, _, _) = editor_with_fault(Page::new(""));
  for i in 0..3 {
    ed.add_stroke(make_stroke(i)).unwrap();
  }
  let mut host = MockHost::new(ed);
  let mut q = CommandQueue::new();
  // Queue 6 undos (raw push, bypassing cap) followed by FitWidth: history only has 3 steps.
  q.push_undo(false);
  for _ in 0..5 {
    q.push_undo(true);
  }
  q.push_fit_width();

  // Frame flush with a normal budget must run all 3 undos, NOT push a leftover remainder, and run FitWidth.
  let res = q.flush(&mut host, || 8_000);
  assert!(res.touched_editor);
  assert!(res.needs_redraw);
  assert_eq!(host.fit_count, 1, "FitWidth behind exhausted undo must still run");
  assert!(q.is_empty(), "exhausted history must leave nothing queued");

  // Also test push_undo_for caps to available undo_len
  for i in 0..3 {
    host.ed.add_stroke(make_stroke(10 + i)).unwrap();
  }
  for i in 0..10 {
    q.push_undo_for(i > 0, &host.ed);
  }
  assert_eq!(q.pop_front(), Some(QueuedCommand::Undo { count: 3, repeats: 2 }));

  // Hold undo past start, then put pen down: flush_before_input drops repeats and leaves nothing to cancel the stroke.
  q.push_undo(false);
  for _ in 0..5 {
    q.push_undo(true);
  }
  q.flush_before_input(&mut host);
  assert!(q.is_empty());
  host.ed.set_tool(Tool::Pen).unwrap();
  host
    .ed
    .pointer_down(PointerKind::Pen, Sample::new(20.0, 20.0, 1))
    .unwrap();
  host
    .ed
    .pointer_move(&[Sample::new(40.0, 25.0, 10), Sample::new(60.0, 30.0, 20)])
    .unwrap();
  // A frame flush mid-stroke must have nothing queued to cancel the wet stroke!
  let mid = q.flush(&mut host, || 8_000);
  assert!(!mid.ran);
  host.ed.pointer_up().unwrap();
  let stroke_count: usize = host
    .ed
    .page()
    .unwrap()
    .blocks
    .iter()
    .map(|b| match &b.content {
      BlockContent::Ink(ink) => ink.strokes.len(),
      _ => 0,
    })
    .sum();
  assert_eq!(
    stroke_count, 3,
    "pen stroke after held undo must be stored, not cancelled"
  );
}

#[test]
fn important5_frame_budget_bounds_large_lasso_moves_to_one_step_per_frame() {
  // 2000 strokes across 20 blocks (100 strokes each), 40 pts per stroke -> ~22 ms estimated per move
  let mut page = Page::new("");
  let mut all_items = Vec::with_capacity(2000);
  for b_idx in 0..20 {
    let strokes: Vec<Stroke> = (0..100)
      .map(|j| {
        let base_x = (b_idx * 30) as f32;
        let base_y = (j * 5) as f32;
        let pts: Vec<InkPoint> = (0..40)
          .map(|k| InkPoint::new(base_x + k as f32 * 0.5, base_y + (k % 3) as f32))
          .collect();
        Stroke {
          id: StrokeId::new(),
          tool: InkTool::Pen,
          color: Color::BLACK,
          width: 1.5,
          fit_to_curve: false,
          points: pts.into(),
        }
      })
      .collect();
    let block = Block::new(Point::ZERO, BlockContent::Ink(InkContent { strokes }));
    if let BlockContent::Ink(ink) = &block.content {
      for s in &ink.strokes {
        all_items.push(Item::Stroke(block.id, s.id));
      }
    }
    page.blocks.push(block);
  }
  let (mut ed, _, _, _, _) = editor_with_fault(page);
  ed.select(all_items);
  for _ in 0..5 {
    ed.move_selection(5.0, 0.0).unwrap();
  }
  ed.take_delta();

  // With an 8 ms budget, each flush must stop after 1 large move (not pile 3-4 moves into one frame!)
  let mut host = MockHost::new(ed);
  let mut q = CommandQueue::new();
  q.push_undo_for(false, &host.ed);
  for _ in 1..5 {
    q.push_undo_for(true, &host.ed);
  }
  let res = q.flush(&mut host, || 8_000);
  assert!(res.touched_editor);
  assert_eq!(host.ed.undo_len(), 4, "8 ms budget must run 1 large move per frame");
  assert_eq!(host.ed.redo_len(), 1);
  assert!(!q.is_empty(), "remaining 4 steps stay queued for later frames");

  // Releasing Ctrl+Z cancels the remaining 4 repeats immediately
  q.cancel_repeats(KeyGroup::Undo);
  assert!(q.is_empty());
}

#[test]
fn host_flush_covers_minor3_minor4_minor5_and_readonly() {
  // Minor 4: TextInsert + TextVertical in one frame triggers layout refresh before vertical move
  let (mut ed, _, _, _, _) = editor_with_fault(Page::new(""));
  ed.set_tool(Tool::Text).unwrap();
  ed.text_click(Point::new(20.0, 20.0)).unwrap();
  let mut host = MockHost::new(ed);
  let mut q = CommandQueue::new();
  q.push_text_insert("line 1", false);
  q.push_text_enter(false);
  q.push_text_insert("line 2", false);
  q.push_text_vertical(false, false, false);
  q.flush(&mut host, || 8_000);
  assert_eq!(
    host.layout_refreshes, 1,
    "layout must refresh before vertical caret move"
  );
  assert_eq!(host.vertical_moves, 1);

  // Minor 5: Escape (TextBlur) then Delete in one frame -> closes_text_box() routes Delete to DeleteSelection
  let s = make_stroke(0);
  let s_id = s.id;
  host.ed.text_blur().unwrap();
  host.ed.add_stroke(s).unwrap();
  let ink_block = host
    .ed
    .page()
    .unwrap()
    .blocks
    .iter()
    .find_map(|b| matches!(b.content, BlockContent::Ink(_)).then_some(b.id))
    .unwrap();
  host.ed.set_tool(Tool::Text).unwrap();
  host.ed.text_click(Point::new(20.0, 20.0)).unwrap();
  host.ed.select(vec![Item::Stroke(ink_block, s_id)]);
  assert!(host.ed.text_caret().is_some());
  q.push_text_blur(); // Escape
  assert!(
    q.closes_text_box(),
    "after Escape is queued, subsequent Delete must NOT route to text box"
  );
  q.push_delete_selection(false); // Delete routed to selection!
  q.flush(&mut host, || 8_000);
  assert!(host.ed.text_caret().is_none());
  assert!(
    !live_strokes_of(&host.ed.page().unwrap()).contains_key(&(ink_block, s_id)),
    "Delete after queued Escape must delete the selected stroke"
  );

  // Minor 3: flush_before_input drops held repeat backlog and runs explicit press before insert
  for i in 0..10 {
    host.ed.add_stroke(make_stroke(100 + i)).unwrap();
  }
  let before = host.ed.undo_len();
  q.push_undo(false);
  for _ in 0..50 {
    q.push_undo(true);
  }
  q.flush_before_input(&mut host);
  assert!(q.is_empty());
  assert_eq!(
    host.ed.undo_len(),
    before - 1,
    "flush_before_input must drop 50 repeats and run only the 1 explicit press"
  );

  // Read-only OneNote editor: queued undo produces no touched_editor / redraw and leaves queue empty
  let mut nb = Notebook::new("ro");
  let p = Page::new("p");
  let pid = p.id;
  nb.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "S".into(),
    color: None,
    pages: vec![p],
  }));
  let mut ro_ed: Editor<MemoryStorage> = Editor::without_store_owned(nb);
  ro_ed.open_page(pid).unwrap();
  let mut ro_host = MockHost::new(ro_ed);
  q.push_undo(false);
  q.push_undo(true);
  let res = q.flush(&mut ro_host, || 8_000);
  assert!(!res.touched_editor);
  assert!(!res.needs_redraw);
  assert!(q.is_empty());
}

/// Helper: computes the exact map of live `(BlockId, StrokeId) -> (origin, Stroke)` from a freshly prepared `Page`.
fn live_strokes_of(page: &Page) -> std::collections::HashMap<(BlockId, StrokeId), (Point, Stroke)> {
  // Resolve origins matching Editor::origin (PdfPage anchors + block positions)
  let mut pdf_pos = std::collections::HashMap::new();
  let mut block_pos = std::collections::HashMap::new();
  for b in &page.blocks {
    block_pos.insert(b.id, b.position);
    if let BlockContent::PdfPage(p) = &b.content {
      pdf_pos.insert(p.page, b.position);
    }
  }
  let mut out = std::collections::HashMap::new();
  for b in &page.blocks {
    let origin = match b.anchor {
      Some(oxnote_core::Anchor::PdfPage { page: pref }) => {
        let a = pdf_pos.get(&pref).copied().unwrap_or(Point::ZERO);
        Point::new(a.x + b.position.x, a.y + b.position.y)
      }
      Some(oxnote_core::Anchor::Block { block: bid }) => {
        let a = block_pos.get(&bid).copied().unwrap_or(Point::ZERO);
        Point::new(a.x + b.position.x, a.y + b.position.y)
      }
      None => b.position,
    };
    if let BlockContent::Ink(ink) = &b.content {
      for s in &ink.strokes {
        out.insert((b.id, s.id), (origin, s.clone()));
      }
    }
  }
  out
}

fn apply_delta_to_canvas_map(
  ed: &mut Editor<CountingStorage>,
  canvas: &mut std::collections::HashMap<(BlockId, StrokeId), (Point, Stroke)>,
) {
  let delta = ed.take_delta();
  if delta.reload || !delta.changed_blocks.is_empty() {
    *canvas = live_strokes_of(&ed.page().unwrap());
  } else {
    for k in &delta.removed_strokes {
      canvas.remove(k);
    }
    for (b, o, s) in delta.added_strokes {
      canvas.insert((b, s.id), (o, s));
    }
  }
}

fn run_chaos_seed(seed: u64) {
  let mut rng = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
  let mut next = || -> u64 {
    rng = rng.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = rng;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
  };

  let (mut ed, page_id, storage, appends, fail_on) = editor_with_fault(Page::new(""));
  let store2 = Store::open(storage.clone(), Uuid::from_u128(2)).unwrap();
  let mut dev2 = Editor::new(store2);
  dev2.open_page(page_id).unwrap();

  let mut canvas = live_strokes_of(&ed.page().unwrap());
  let mut pdf_doc = None;
  let mut next_stroke_id = 0usize;
  let mut clock = 0i64;

  // Phase 1: build rich history with strokes, PDF + annotation layers, delete_pdf_pages, moves, erases, text, images,
  // and concurrent device-2 edits.
  for step in 0..32 {
    clock += 1000;
    ed.tick(clock).unwrap();
    let op = next() % 10;
    match op {
      0..=2 => {
        // Draw stroke (half over PDF area at x=420..480, half loose at x=20..120)
        let (x, y) = if next() % 2 == 0 {
          (420.0 + (next() % 60) as f32, 40.0 + (next() % 120) as f32)
        } else {
          (20.0 + (next() % 100) as f32, 20.0 + (next() % 200) as f32)
        };
        let s = Stroke {
          id: StrokeId::new(),
          tool: InkTool::Pen,
          color: Color::BLACK,
          width: 1.5,
          fit_to_curve: false,
          points: vec![InkPoint::new(x, y), InkPoint::new(x + 15.0, y + 4.0)].into(),
        };
        ed.add_stroke(s).unwrap();
        next_stroke_id += 1;
      }
      3 if pdf_doc.is_none() => {
        let ins = ed
          .insert_pdf(&testpdf::lecture_v1(), Point::new(400.0, 20.0), PdfInsert::default())
          .unwrap();
        pdf_doc = Some(ins.document);
      }
      4 if pdf_doc.is_some() => {
        let doc = pdf_doc.unwrap();
        let remaining = ed
          .meta()
          .documents
          .iter()
          .find(|d| d.id == doc)
          .map_or(0, |d| d.pages.len());
        if remaining > 1 {
          let idx = ((next() as usize) % remaining) as u32;
          let _ = ed.delete_pdf_pages(doc, idx..idx + 1);
        }
      }
      5 => {
        // Lasso move a subset of strokes
        let items: Vec<Item> = live_strokes_of(&ed.page().unwrap())
          .keys()
          .take(1 + (next() as usize % 4))
          .map(|&(b, s)| Item::Stroke(b, s))
          .collect();
        if !items.is_empty() {
          ed.select(items);
          let _ = ed.move_selection(-12.0 + (next() % 25) as f32, 5.0);
        }
      }
      6 => {
        // Erase 1-2 strokes
        let items: Vec<Item> = live_strokes_of(&ed.page().unwrap())
          .keys()
          .take(1 + (next() as usize % 2))
          .map(|&(b, s)| Item::Stroke(b, s))
          .collect();
        if !items.is_empty() {
          ed.select(items);
          let _ = ed.delete_selection();
        }
      }
      7 => {
        // Text box edit (with occasional bold)
        ed.set_tool(Tool::Text).unwrap();
        ed.text_click(Point::new(10.0, 320.0)).unwrap();
        if next() % 2 == 0 {
          ed.text_toggle_bold().unwrap();
        }
        ed.text_insert(&format!("s{step}")).unwrap();
        ed.text_enter().unwrap();
        ed.text_blur().unwrap();
        ed.set_tool(Tool::Pen).unwrap();
      }
      8 => {
        let _ = ed.insert_image(&tiny_png(), (1, 1), Point::new(150.0, 250.0), 40.0, None);
      }
      _ => {
        // Concurrent second-device edit (draw or delete a stroke) + refresh
        dev2.refresh().unwrap();
        if next() % 2 == 0 {
          let _ = dev2.add_stroke(make_stroke(500 + next_stroke_id));
          next_stroke_id += 1;
        } else {
          let first = live_strokes_of(&dev2.page().unwrap())
            .keys()
            .next()
            .map(|&(b, s)| Item::Stroke(b, s));
          if let Some(item) = first {
            dev2.select(vec![item]);
            let _ = dev2.delete_selection();
          }
        }
        ed.refresh().unwrap();
      }
    }
    apply_delta_to_canvas_map(&mut ed, &mut canvas);
    assert_eq!(
      canvas,
      live_strokes_of(&ed.page().unwrap()),
      "seed {seed} step {step}: canvas mismatch"
    );
  }

  ed.prepare_hits().unwrap();

  // Phase 2: burst undo, undo-redo-undo in ONE frame, verify canvas delta + reopened log + hit index
  for round in 0..5 {
    let u = 1 + (next() as usize % 6);
    let r = 1 + (next() as usize % 4);
    let u2 = 1 + (next() as usize % 3);
    ed.undo_many(u).unwrap();
    ed.redo_many(r).unwrap();
    ed.undo_many(u2).unwrap();
    // Apply ONE frame's combined delta (covers Important 4!)
    apply_delta_to_canvas_map(&mut ed, &mut canvas);
    let fresh = live_strokes_of(&ed.page().unwrap());
    assert_eq!(
      canvas, fresh,
      "seed {seed} round {round}: undo-redo-undo canvas mismatch"
    );

    // Verify reopened log equals memory
    let reopened = Store::open(storage.clone(), Uuid::from_u128(u128::from(1000 + seed * 10 + round))).unwrap();
    let mut ed_re = Editor::new(reopened);
    ed_re.open_page(page_id).unwrap();
    assert_eq!(
      ed.page().unwrap().blocks,
      ed_re.page().unwrap().blocks,
      "seed {seed} round {round}: reopened log mismatch"
    );

    // Verify hit index matches live strokes (sampling live strokes via tap_select)
    for (&(b, s), (origin, stroke)) in fresh.iter().take(5) {
      let [x, y] = stroke.points.xy()[0];
      ed.tap_select(Point::new(origin.x + x, origin.y + y)).unwrap();
      // Every hit returned must exist in `fresh` (no ghost stroke in hit index)
      for item in ed.selection() {
        if let Item::Stroke(hb, hs) = item {
          assert!(
            fresh.contains_key(&(*hb, *hs)),
            "seed {seed} round {round}: ghost stroke ({hb:?}, {hs:?}) in hit index"
          );
        }
      }
      let _ = (b, s);
    }
  }

  // Phase 3: settle any remote-conflicted no-op steps with one clean undo+redo sweep, then inject append failures
  // at positions 1, 2, 3 with a small segment limit (forces segment roll mid-batch).
  ed.redo_many(100).unwrap();
  ed.undo_many(100).unwrap();
  let page_at_bottom = ed.page().unwrap().blocks;
  ed.redo_many(100).unwrap();
  let page_at_top = ed.page().unwrap().blocks;
  apply_delta_to_canvas_map(&mut ed, &mut canvas);
  ed.store_mut().unwrap().set_segment_limit(700);

  for fail_pos in [1u64, 2, 3] {
    let before_total = ed.undo_len() + ed.redo_len();
    appends.store(0, Ordering::Relaxed);
    fail_on.store(fail_pos, Ordering::Relaxed);
    let _ = ed.undo_many(10);
    apply_delta_to_canvas_map(&mut ed, &mut canvas);
    fail_on.store(0, Ordering::Relaxed);

    let fresh = live_strokes_of(&ed.page().unwrap());
    assert_eq!(
      canvas, fresh,
      "seed {seed} fail_pos {fail_pos}: canvas mismatch after error"
    );
    let reopened = Store::open(
      storage.clone(),
      Uuid::from_u128(u128::from(2000 + seed * 10 + fail_pos)),
    )
    .unwrap();
    let mut ed_re = Editor::new(reopened);
    ed_re.open_page(page_id).unwrap();
    assert_eq!(
      ed.page().unwrap().blocks,
      ed_re.page().unwrap().blocks,
      "seed {seed} fail_pos {fail_pos}: reopened log mismatch after error"
    );
    // No steps dropped (note: a straddling step split into written+unwritten can increase total count by 1).
    let after_total = ed.undo_len() + ed.redo_len();
    assert!(
      after_total >= before_total,
      "seed {seed} fail_pos {fail_pos}: lost steps ({after_total} < {before_total})"
    );
    // Completing undo to bottom and redo to top after recovery must reach exact endpoints!
    ed.undo_many(100).unwrap();
    let got_bottom = ed.page().unwrap().blocks;
    assert_eq!(
      got_bottom.len(),
      page_at_bottom.len(),
      "seed {seed} fail_pos {fail_pos}: bottom block count mismatch\n  got: {:?}\n  exp: {:?}",
      got_bottom
        .iter()
        .map(|b| (
          b.id,
          b.anchor,
          match &b.content {
            BlockContent::Ink(ink) => format!("Ink({})", ink.strokes.len()),
            BlockContent::Text(t) => format!("Text({:?})", t.plain_text()),
            BlockContent::PdfPage(p) => format!("Pdf({:?})", p.page),
            BlockContent::Image(_) => "Img".into(),
            BlockContent::File(_) => "File".into(),
          }
        ))
        .collect::<Vec<_>>(),
      page_at_bottom
        .iter()
        .map(|b| (
          b.id,
          b.anchor,
          match &b.content {
            BlockContent::Ink(ink) => format!("Ink({})", ink.strokes.len()),
            BlockContent::Text(t) => format!("Text({:?})", t.plain_text()),
            BlockContent::PdfPage(p) => format!("Pdf({:?})", p.page),
            BlockContent::Image(_) => "Img".into(),
            BlockContent::File(_) => "File".into(),
          }
        ))
        .collect::<Vec<_>>(),
    );
    ed.redo_many(100).unwrap();
    assert_eq!(
      ed.page().unwrap().blocks.len(),
      page_at_top.len(),
      "seed {seed} fail_pos {fail_pos}: top block count mismatch after recovery"
    );
    apply_delta_to_canvas_map(&mut ed, &mut canvas);
  }
}

#[test]
fn chaos_burst_equivalence_pdfs_devices_deltas_and_faults() {
  for seed in 1..=60 {
    run_chaos_seed(seed);
  }
}

#[test]
#[ignore]
fn chaos_burst_equivalence_long_300_seeds() {
  for seed in 1..=300 {
    run_chaos_seed(seed);
  }
}
