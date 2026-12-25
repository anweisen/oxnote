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
