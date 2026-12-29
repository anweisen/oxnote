//! What deleting costs the editor (M19-11): `cargo run --release -p oxnote-editor --example delete_bench`.
//!
//! `printout`: a PDF page with an ink block for each drawing, as imported ones have, next to other ink. The drawings
//! were not edited (`plain`), or moved onto a picture and back (`moved`). Deleted, undone, redone, then opened from
//! the log; `two` is moving them a little and deleting the page, undone and redone at once. `edits`: a picture
//! deleted and undone, a stroke drawn and undone, a stroke erased and undone. `layer`: an ink layer deleted, undone,
//! redone and undone, then opened from the log and from a snapshot, with the size of both, after `rounds` deletes and
//! undos. Arguments pick rows, such as `printout 2000 8000 moved`, `edits 200` or `layer 20000`.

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
    flat_ends: false,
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

/// Milliseconds, and the bytes of the log after the page itself and of the snapshot in KB.
fn layer_row(strokes: usize, rounds: usize) -> [f64; 8] {
  let mut times: [Vec<f64>; 8] = Default::default();
  for _ in 0..ROUNDS {
    let mut page = ink_page(strokes);
    let all = page.blocks.drain(..).flat_map(|b| match b.content {
      BlockContent::Ink(ink) => ink.strokes,
      _ => Vec::new(),
    });
    let ink = InkContent { strokes: all.collect() };
    let block = Block::new(Point::ZERO, BlockContent::Ink(ink));
    let mut layer = block.id;
    page.blocks.push(block);
    let (ed, id) = open(page);
    let store = ed.into_store().expect("close").expect("store");
    let mut store =
      Store::open_with_cache(store.into_storage(), MemoryStorage::new(), Uuid::from_u128(1)).expect("open");
    store.set_segment_limit(1 << 30);
    let size = |files: &MemoryStorage| files.files().values().map(Vec::len).sum::<usize>() as f64 / 1024.0;
    let before = size(store.storage());
    let mut ed = Editor::new(store);
    ed.open_page(id).expect("page");
    ed.set_tool(Tool::Lasso).expect("tool");
    ed.take_delta();
    for round in 0..rounds {
      ed.select(vec![Item::Block(layer)]);
      let mut first = Vec::new();
      let [delete, undo, redo, again, ..] = &mut times;
      let delete = if round == 0 { delete } else { &mut first };
      time(delete, || {
        ed.delete_selection().expect("delete");
        black_box(ed.take_delta());
      });
      let mut step = |times: &mut Vec<f64>, undo: bool| {
        let (mut ids, mut later) = (Vec::new(), Vec::new());
        time(if round == 0 { times } else { &mut later }, || {
          let done = if undo { ed.undo() } else { ed.redo() };
          assert!(done.expect("step"));
          ids = ed.take_delta().changed_blocks;
        });
        if undo {
          layer = *ids.last().expect("layer");
        }
      };
      step(undo, true);
      step(redo, false);
      step(again, true);
    }
    let mut store = ed.into_store().expect("close").expect("store");
    store.write_snapshot().expect("snapshot");
    let (log, cache) = (store.storage().clone(), store.cache().expect("cache").clone());
    times[6].push(size(&log) - before);
    times[7].push(size(&cache));
    let again = log.clone();
    time(&mut times[4], || {
      let mut store = Store::open(again, Uuid::from_u128(9)).expect("open");
      black_box(store.page(id).expect("page"));
    });
    time(&mut times[5], || {
      let mut store = Store::open_with_cache(log, cache, Uuid::from_u128(1)).expect("open");
      black_box(store.page(id).expect("page"));
    });
  }
  times.map(median)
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
  println!("layer, ms: delete, undo, redo, undo, open, from a snapshot; KB: log, snapshot");
  for strokes in [200, 20_000] {
    for rounds in [1, 10] {
      if picked(&["layer", &strokes.to_string(), &rounds.to_string()]) {
        let t = layer_row(strokes, rounds).map(|t| format!("{t:8.2}"));
        println!("layer {strokes:>5} {rounds:>2} {}", t.join(" "));
      }
    }
  }
}
