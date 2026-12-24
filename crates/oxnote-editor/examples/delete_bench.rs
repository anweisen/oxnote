//! What deleting costs the editor (M19-11): `cargo run --release -p oxnote-editor --example delete_bench`.
//!
//! `printout`: a PDF page with an ink block for each drawing, as imported ones have, next to other ink. The drawings
//! were not edited (`plain`), or moved onto a picture and back (`moved`). Deleted, undone, redone, then opened from
//! the log; `two` is moving them a little and deleting the page, undone and redone at once. `edits`: a picture
//! deleted and undone, a stroke drawn and undone, a stroke erased and undone. Arguments pick rows, such as
//! `printout 2000 8000 moved` or `edits 200`.

use std::hint::black_box;
use std::time::Instant;

use oxnote_core::synthetic::ink_page;
use oxnote_core::{
  Anchor, AssetId, Block, BlockContent, BlockId, Color, DocumentId, ImageContent, InkContent, InkPoint, InkTool,
  Notebook, Page, PageId, PdfPageContent, PdfPageId, PdfPageRef, Point, Section, SectionEntry, SectionId, Size, Stroke,
  StrokeId,
};
use oxnote_editor::{Editor, Item, PointerKind, Sample, Tool};
use oxnote_store::{MemoryStorage, Op, Store, into_ops};
use uuid::Uuid;

const ROUNDS: usize = 9;
const EDITS: usize = 400;

fn stroke(x: f32, y: f32) -> Stroke {
  Stroke {
    id: StrokeId::new(),
    tool: InkTool::Pen,
    color: Color::BLACK,
    width: 2.0,
    fit_to_curve: false,
    points: vec![InkPoint::new(x, y), InkPoint::new(x + 5.0, y)].into(),
  }
}

fn picture() -> Block {
  let image = ImageContent {
    asset: Some(AssetId(Uuid::from_u128(1))),
    size: Some(Size::new(900.0, 900.0)),
    alt_text: None,
    link: None,
    background: false,
  };
  Block::new(Point::new(1000.0, 0.0), BlockContent::Image(image))
}

fn open(page: Page) -> (Editor<MemoryStorage>, PageId) {
  let id = page.id;
  let mut nb = Notebook::new("delete-bench");
  nb.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "Synthetic".into(),
    color: None,
    pages: vec![page],
  }));
  let mut store = Store::create(MemoryStorage::default(), nb.id, Uuid::from_u128(1)).expect("store");
  store.apply(into_ops(nb), 0).expect("ops");
  // the first append after a large one may copy the whole log in memory, which a file never does
  let nothing = Op::SetNotebook {
    name: None,
    color: None,
  };
  store.apply(vec![nothing], 0).expect("op");
  let mut ed = Editor::new(store);
  ed.open_page(id).expect("page");
  ed.set_tool(Tool::Lasso).expect("tool");
  ed.take_delta();
  (ed, id)
}

fn time(times: &mut Vec<f64>, f: impl FnOnce()) {
  let t = Instant::now();
  f();
  times.push(t.elapsed().as_secs_f64() * 1e3);
}

fn median(mut v: Vec<f64>) -> f64 {
  v.sort_by(f64::total_cmp);
  v[v.len() / 2]
}

/// A page with a printout and its drawings, the block of the printout and the drawings.
fn printout(drawings: usize, others: usize) -> (Page, BlockId, Vec<Item>) {
  let mut page = Page::new("");
  let shown = PdfPageRef {
    document: DocumentId::new(),
    page: PdfPageId::new(),
  };
  let content = PdfPageContent {
    page: shown,
    size: Some(Size::new(600.0, 800.0)),
    preview: None,
    text: None,
  };
  let pdf = Block::new(Point::ZERO, BlockContent::PdfPage(content));
  let id = pdf.id;
  page.blocks.push(pdf);
  let mut items = Vec::new();
  for i in 0..drawings {
    let s = stroke(10.0 + (i % 50) as f32 * 8.0, 10.0 + (i / 50) as f32 * 4.0);
    let sid = s.id;
    let mut b = Block::new(Point::ZERO, BlockContent::Ink(InkContent { strokes: vec![s] }));
    b.anchor = Some(Anchor::PdfPage { page: shown });
    items.push(Item::Stroke(b.id, sid));
    page.blocks.push(b);
  }
  for k in 0..others / 40 {
    let row = |i| stroke(i as f32 * 8.0, 2000.0 + k as f32 * 5.0);
    let strokes = (0..40).map(row).collect();
    let ink = BlockContent::Ink(InkContent { strokes });
    page.blocks.push(Block::new(Point::ZERO, ink));
  }
  page.blocks.push(picture());
  (page, id, items)
}

fn drag(ed: &mut Editor<MemoryStorage>, items: Vec<Item>, dx: f32) {
  ed.select(items);
  let b = ed.selection_bounds().expect("bounds").expect("bounds");
  let (x, y) = (b.origin.x + b.size.width / 2.0, b.origin.y + b.size.height / 2.0);
  ed.pointer_down(PointerKind::Pen, Sample::new(x, y, 0)).expect("down");
  ed.pointer_move(&[Sample::new(x + dx, y, 9)]).expect("move");
  ed.pointer_up().expect("up");
  ed.take_delta();
}

fn printout_row(drawings: usize, others: usize, moved: bool) -> [f64; 6] {
  let mut times: [Vec<f64>; 6] = Default::default();
  for _ in 0..ROUNDS {
    let (page, pdf, items) = printout(drawings, others);
    let (mut ed, id) = open(page.clone());
    if moved {
      drag(&mut ed, items.clone(), 1100.0);
      assert!(ed.undo().expect("undo"));
      ed.take_delta();
    }
    ed.select(vec![Item::Block(pdf)]);
    time(&mut times[0], || {
      ed.delete_selection().expect("delete");
      black_box(ed.take_delta());
    });
    time(&mut times[1], || {
      assert!(ed.undo().expect("undo"));
      black_box(ed.take_delta());
    });
    time(&mut times[2], || {
      assert!(ed.redo().expect("redo"));
      black_box(ed.take_delta());
    });
    let log = ed.store().expect("store").storage().clone();
    time(&mut times[3], || {
      let mut store = Store::open(log, Uuid::from_u128(9)).expect("open");
      black_box(store.page(id).expect("page"));
    });
    if moved {
      continue;
    }
    let (mut ed, _) = open(page);
    drag(&mut ed, items, 5.0);
    ed.select(vec![Item::Block(pdf)]);
    ed.delete_selection().expect("delete");
    ed.take_delta();
    time(&mut times[4], || {
      assert_eq!(ed.undo_many(2).expect("undo").steps, 2);
      black_box(ed.take_delta());
    });
    time(&mut times[5], || {
      assert_eq!(ed.redo_many(2).expect("redo").steps, 2);
      black_box(ed.take_delta());
    });
  }
  times.map(|t| if t.is_empty() { f64::NAN } else { median(t) })
}

fn edits_row(strokes: usize) -> [f64; 6] {
  let mut page = ink_page(strokes);
  let layer = page.blocks.iter().rev().find_map(|b| match &b.content {
    BlockContent::Ink(ink) => Some((b.id, ink.strokes.last()?.id)),
    _ => None,
  });
  let (block, last) = layer.expect("ink");
  let image = picture();
  let image_id = image.id;
  page.blocks.push(image);
  let (mut ed, _) = open(page);
  let mut times: [Vec<f64>; 6] = Default::default();
  let mut image_id = image_id;
  for i in 0..EDITS {
    ed.select(vec![Item::Block(image_id)]);
    time(&mut times[0], || {
      ed.delete_selection().expect("delete");
      black_box(ed.take_delta());
    });
    time(&mut times[1], || {
      assert!(ed.undo().expect("undo"));
      image_id = ed.take_delta().changed_blocks[0];
    });
    time(&mut times[2], || {
      ed.add_stroke(stroke(20.0, 20.0 + i as f32)).expect("stroke");
      black_box(ed.take_delta());
    });
    time(&mut times[3], || {
      assert!(ed.undo().expect("undo"));
      black_box(ed.take_delta());
    });
    ed.select(vec![Item::Stroke(block, last)]);
    assert_eq!(ed.selection().len(), 1);
    time(&mut times[4], || {
      ed.delete_selection().expect("erase");
      black_box(ed.take_delta());
    });
    time(&mut times[5], || {
      assert!(ed.undo().expect("undo"));
      black_box(ed.take_delta());
    });
  }
  times.map(median)
}

fn main() {
  let only: Vec<String> = std::env::args().skip(1).collect();
  let picked = |row: &[&str]| only.iter().zip(row).all(|(o, r)| o == r);
  println!("printout, ms: delete, undo, redo, open, undo two, redo two");
  for drawings in [200, 1_000, 2_000, 4_000, 8_000] {
    for others in [0, 20_000] {
      for (name, moved) in [("plain", false), ("moved", true)] {
        if picked(&["printout", &drawings.to_string(), &others.to_string(), name]) {
          let t = printout_row(drawings, others, moved).map(|t| format!("{t:8.2}"));
          println!("printout {drawings:>5} {others:>5} {name} {}", t.join(" "));
        }
      }
    }
  }
  println!("edits, us: delete a picture, undo, draw, undo, erase, undo");
  for strokes in [200, 20_000] {
    if picked(&["edits", &strokes.to_string()]) {
      let t = edits_row(strokes).map(|t| format!("{:8.1}", t * 1e3));
      println!("edits {strokes:>5} {}", t.join(" "));
    }
  }
}
