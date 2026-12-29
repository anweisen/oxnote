//! What a look at the folder costs the editor when nothing is new, counted in bytes: the host does that every other
//! second on the thread that draws.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use oxnote_core::{
  AssetId, Block, BlockContent, Color, InkContent, InkPoint, InkTool, NotebookId, PageId, PdfDocument, PdfPageContent,
  PdfPageRef, Point, SectionId, Stroke, StrokeId,
};
use oxnote_editor::Editor;
use oxnote_store::{MemoryStorage, Op, Store};
use uuid::Uuid;

struct Counting;

thread_local!(static ALLOCATED: Cell<u64> = const { Cell::new(0) });

fn count(bytes: usize) {
  // not while the thread ends
  let _ = ALLOCATED.try_with(|a| a.set(a.get() + bytes as u64));
}

#[allow(unsafe_code, reason = "passes every call on to the system allocator")]
unsafe impl GlobalAlloc for Counting {
  unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
    count(layout.size());
    unsafe { System.alloc(layout) }
  }

  unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
    unsafe { System.dealloc(ptr, layout) }
  }

  unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
    count(size.saturating_sub(layout.size()));
    unsafe { System.realloc(ptr, layout, size) }
  }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// An editor on a page with a PDF page and `blocks` ink blocks, in a notebook with `documents` PDFs of 100 pages.
fn editor(blocks: usize, documents: usize) -> Editor<MemoryStorage> {
  let (section, page) = (SectionId::new(), PageId::new());
  let mut ops = vec![
    Op::CreateSection {
      id: section,
      parent: None,
      pos: "a0".into(),
      name: "S".into(),
      color: None,
    },
    Op::CreatePage {
      id: page,
      section,
      pos: "a0".into(),
      title: "P".into(),
      level: 0,
      created_ms: None,
      modified_ms: None,
      author: None,
      background: None,
    },
  ];
  let documents: Vec<_> = (0..documents).map(|_| PdfDocument::new(AssetId::new(), 100)).collect();
  let pdf = PdfPageContent {
    page: PdfPageRef {
      document: documents[0].id,
      page: documents[0].pages[0].id,
    },
    size: None,
    preview: None,
    text: None,
  };
  ops.extend(documents.into_iter().map(|document| Op::PutDocument { document }));
  let ink = (0..blocks).map(|_| {
    BlockContent::Ink(InkContent {
      strokes: vec![Stroke {
        id: StrokeId::new(),
        tool: InkTool::Pen,
        color: Color::BLACK,
        width: 2.0,
        fit_to_curve: false,
        flat_ends: false,
        points: vec![InkPoint::new(0.0, 0.0), InkPoint::new(5.0, 0.0)].into(),
      }],
    })
  });
  ops.extend(
    [BlockContent::PdfPage(pdf)]
      .into_iter()
      .chain(ink)
      .map(|content| Op::CreateBlock {
        page,
        pos: "a0".into(),
        block: Block::new(Point::new(0.0, 0.0), content),
      }),
  );
  let mut store = Store::create(MemoryStorage::default(), NotebookId::new(), Uuid::from_u128(1)).unwrap();
  store.apply(ops, 0).unwrap();
  let mut ed = Editor::new(store);
  ed.open_page(page).unwrap();
  ed.refresh().unwrap();
  ed
}

#[test]
fn a_look_that_brings_nothing_costs_the_same_on_every_page() {
  let cost = |blocks, documents| {
    let mut ed = editor(blocks, documents);
    let before = ALLOCATED.get();
    assert_eq!(ed.refresh().unwrap(), 0);
    ALLOCATED.get() - before
  };
  let small = cost(1, 1);
  assert_eq!([cost(500, 1), cost(1, 50)], [small; 2]);
}

/// If a cache rebuild already applied remote edits to the open page before `Editor::refresh`, a refresh that reads no
/// further ops must still mark the open page for reload rather than snapshotting the already-mutated page as `before`.
#[test]
fn a_refresh_after_a_cache_rebuild_reloads_the_open_page() {
  let (section, p1, p2) = (SectionId::new(), PageId::new(), PageId::new());
  let ink = || {
    BlockContent::Ink(InkContent {
      strokes: vec![Stroke {
        id: StrokeId::new(),
        tool: InkTool::Pen,
        color: Color::BLACK,
        width: 2.0,
        fit_to_curve: false,
        flat_ends: false,
        points: vec![InkPoint::new(0.0, 0.0), InkPoint::new(5.0, 0.0)].into(),
      }],
    })
  };
  let folder = MemoryStorage::default();
  let cache = MemoryStorage::default();
  let mut writer = Store::create(folder.clone(), NotebookId::new(), Uuid::from_u128(1))
    .unwrap()
    .with_cache(cache.clone());
  writer
    .apply(
      vec![
        Op::CreateSection {
          id: section,
          parent: None,
          pos: "a0".into(),
          name: "S".into(),
          color: None,
        },
        Op::CreatePage {
          id: p1,
          section,
          pos: "a0".into(),
          title: "P1".into(),
          level: 0,
          created_ms: None,
          modified_ms: None,
          author: None,
          background: None,
        },
        Op::CreatePage {
          id: p2,
          section,
          pos: "a1".into(),
          title: "P2".into(),
          level: 0,
          created_ms: None,
          modified_ms: None,
          author: None,
          background: None,
        },
        Op::CreateBlock {
          page: p1,
          pos: "a0".into(),
          block: Block::new(Point::new(0.0, 0.0), ink()),
        },
        Op::CreateBlock {
          page: p2,
          pos: "a0".into(),
          block: Block::new(Point::new(0.0, 0.0), ink()),
        },
      ],
      0,
    )
    .unwrap();
  writer.write_snapshot().unwrap();
  let snapshot_cache = writer.cache().unwrap().clone();
  let shared = writer.into_storage();

  let store = Store::open_with_cache(shared.clone(), snapshot_cache.clone(), Uuid::from_u128(1)).unwrap();
  let mut ed = Editor::new(store);
  ed.open_page(p1).unwrap();
  ed.take_delta();

  // Another device adds a block to p1 in the folder.
  let mut other = Store::open(shared.clone(), Uuid::from_u128(2)).unwrap();
  other
    .apply(
      vec![Op::CreateBlock {
        page: p1,
        pos: "a1".into(),
        block: Block::new(Point::new(10.0, 10.0), ink()),
      }],
      1,
    )
    .unwrap();
  for (path, bytes) in other.storage().files() {
    if path.starts_with("log/") {
      ed.store_mut().unwrap().storage_mut().put(path, bytes.clone());
    }
  }

  // Damage p2's cached page file so loading p2 forces a rebuild from the logs (which also applies other's edit on p1).
  let p2_key = format!("pages/{}.", p2.0);
  let p2_file = ed
    .store()
    .unwrap()
    .cache()
    .unwrap()
    .files()
    .keys()
    .find(|k| k.contains(&p2_key))
    .unwrap()
    .clone();
  let mut bad = ed.store().unwrap().cache().unwrap().files()[&p2_file].clone();
  let mid = bad.len() / 2;
  bad[mid] ^= 0x40;
  ed.store_mut().unwrap().cache_mut().unwrap().put(&p2_file, bad);

  ed.store_mut().unwrap().load_page(p2).unwrap();
  assert!(ed.refresh().unwrap() > 0);
  let delta = ed.take_delta();
  assert!(
    delta.reload || !delta.changed_blocks.is_empty(),
    "open page changed during cache rebuild, delta must not be empty: {delta:?}"
  );
  assert_eq!(ed.page().unwrap().blocks.len(), 2);
}
