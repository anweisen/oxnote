//! What it costs that a step is one line of the log (M20-9):
//! `cargo run --release -p oxnote-editor --example step_bench`.
//!
//! Prints a row for each case with its time in µs (the median of its rounds) or its bytes in the log. Compare two builds
//! by running them in turn. Arguments pick cases, such as `lift open`.

use std::time::Instant;

use oxnote_core::synthetic::ink_page;
use oxnote_core::*;
use oxnote_editor::{Editor, Item, PointerKind, Sample, Tool};
use oxnote_store::{MemoryStorage, Store, into_ops};
use uuid::Uuid;

const ROUNDS: usize = 9;

type Ed = Editor<MemoryStorage>;

/// `strokes` in blocks of `per_block`, with a picture on top of each of the first `layers` - 1 blocks.
fn editor(strokes: usize, per_block: usize, layers: usize) -> Ed {
  let mut page = ink_page(strokes);
  let mut all = Vec::new();
  for b in std::mem::take(&mut page.blocks) {
    if let BlockContent::Ink(ink) = b.content {
      let (x, y) = (b.position.x, b.position.y);
      all.extend(ink.strokes.into_iter().map(|s| (x, y, s)));
    }
  }
  for (i, part) in all.chunks(per_block).enumerate() {
    let strokes = part.iter().map(|(_, _, s)| s.clone()).collect();
    let mut block = Block::new(
      Point::new(part[0].0, part[0].1),
      BlockContent::Ink(InkContent { strokes }),
    );
    block.position.x += (i % 7) as f32;
    page.blocks.push(block);
    if i + 1 < layers {
      let content = ImageContent {
        asset: Some(AssetId(Uuid::from_u128(1))),
        size: Some(Size::new(2000.0, 3000.0)),
        ..Default::default()
      };
      page.blocks.push(Block::new(Point::ZERO, BlockContent::Image(content)));
    }
  }
  let id = page.id;
  let mut nb = Notebook::new("n");
  nb.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "S".into(),
    color: None,
    pages: vec![page],
  }));
  let mut store = Store::create(MemoryStorage::new(), nb.id, Uuid::from_u128(1)).expect("store");
  store.apply(into_ops(nb), 0).expect("ops");
  let mut ed = Editor::new(store);
  ed.open_page(id).expect("page");
  ed
}

fn log_size(ed: &Ed) -> usize {
  ed.store()
    .expect("store")
    .storage()
    .files()
    .values()
    .map(Vec::len)
    .sum()
}

fn median(mut times: Vec<f64>) -> f64 {
  times.sort_by(f64::total_cmp);
  times[times.len() / 2]
}

fn lift(strokes: usize) {
  let mut ed = editor(strokes, 100, 1);
  ed.set_tool(Tool::Pen).expect("tool");
  let mut times = Vec::new();
  let start = log_size(&ed);
  for i in 0..400 {
    let at = |n: usize| Sample::new(50.0 + n as f32, 20.0 + (i % 40) as f32 + (n % 5) as f32, n as u32 * 4);
    ed.pointer_down(PointerKind::Pen, at(0)).expect("down");
    ed.pointer_move(&(1..60).map(at).collect::<Vec<_>>()).expect("move");
    let start = Instant::now();
    ed.pointer_up().expect("up");
    times.push(start.elapsed().as_secs_f64() * 1e6);
  }
  println!("lift_{strokes} {:.2}", median(times));
  println!("lift_{strokes}_bytes {}", log_size(&ed) - start);
}

fn select_ink(ed: &mut Ed) {
  let blocks = ed.page().expect("page").blocks;
  let ink = blocks.iter().filter_map(|b| match &b.content {
    BlockContent::Ink(ink) => Some(ink.strokes.iter().map(|s| Item::Stroke(b.id, s.id))),
    _ => None,
  });
  ed.select(ink.flatten().collect());
}

/// Moved or deleted as a whole, then undone and redone.
fn step(name: &str, per_block: usize, layers: usize) {
  let mut ed = editor(5000, per_block, layers);
  let mut times: [Vec<f64>; 6] = Default::default();
  let mut sizes = [0; 6];
  let mut time = |i: usize, ed: &mut Ed, act: &dyn Fn(&mut Ed)| {
    let before = log_size(ed);
    let start = Instant::now();
    act(ed);
    times[i].push(start.elapsed().as_secs_f64() * 1e6);
    sizes[i] = log_size(ed) - before;
  };
  let undo = |ed: &mut Ed| assert!(ed.undo().expect("undo"));
  let redo = |ed: &mut Ed| assert!(ed.redo().expect("redo"));
  for _ in 0..ROUNDS {
    select_ink(&mut ed);
    time(0, &mut ed, &|ed| ed.move_selection(3.0, 2.0).expect("move"));
    time(1, &mut ed, &undo);
    time(2, &mut ed, &redo);
    select_ink(&mut ed);
    time(3, &mut ed, &|ed| ed.delete_selection().expect("delete"));
    time(4, &mut ed, &undo);
    time(5, &mut ed, &redo);
    undo(&mut ed);
  }
  let names = ["move", "move_undo", "move_redo", "delete", "delete_undo", "delete_redo"];
  for ((n, t), size) in names.iter().zip(times).zip(sizes) {
    println!("{name}_{n} {:.1}", median(t));
    println!("{name}_{n}_bytes {size}");
  }
}

/// A notebook with much ink, then drawn, moved, erased and undone on: replayed from its log.
fn open() {
  let mut ed = editor(40_000, 100, 4);
  ed.set_tool(Tool::Pen).expect("tool");
  for i in 0..5000 {
    let at = |n: usize| Sample::new(50.0 + n as f32, 20.0 + (i % 900) as f32 + (n % 5) as f32, n as u32 * 4);
    ed.pointer_down(PointerKind::Pen, at(0)).expect("down");
    ed.pointer_move(&(1..30).map(at).collect::<Vec<_>>()).expect("move");
    ed.pointer_up().expect("up");
  }
  for _ in 0..3 {
    select_ink(&mut ed);
    ed.move_selection(3.0, 2.0).expect("move");
    ed.undo().expect("undo");
    select_ink(&mut ed);
    ed.delete_selection().expect("delete");
    ed.undo().expect("undo");
  }
  reopen("open", &ed);
}

/// 20 000 blocks with one short stroke each, a line for each, moved and deleted in steps of as many operations.
fn open_small() {
  let mut ed = editor(20_000, 1, 1);
  select_ink(&mut ed);
  ed.move_selection(3.0, 2.0).expect("move");
  ed.undo().expect("undo");
  select_ink(&mut ed);
  ed.delete_selection().expect("delete");
  ed.undo().expect("undo");
  reopen("open_small", &ed);
}

/// `boxes` texts of `size` characters, `commits` short commits into them: the time of a commit, and to open all that.
fn open_text(name: &str, boxes: usize, size: usize, commits: usize) {
  let mut page = Page::new("");
  let words = "some words of prose ".repeat(size / 20);
  for i in 0..boxes {
    let paragraph = Paragraph {
      runs: vec![TextRun::plain(words.clone())],
      ..Default::default()
    };
    let content = TextContent {
      items: vec![TextItem::Paragraph(paragraph)],
    };
    page.blocks.push(Block::new(
      Point::new(0.0, i as f32 * 100.0),
      BlockContent::Text(content),
    ));
  }
  let mut texts: Vec<(BlockId, TextContent)> = Vec::new();
  for b in &page.blocks {
    if let BlockContent::Text(t) = &b.content {
      texts.push((b.id, t.clone()));
    }
  }
  let mut nb = Notebook::new("n");
  nb.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "S".into(),
    color: None,
    pages: vec![page],
  }));
  let mut store = Store::create(MemoryStorage::new(), nb.id, Uuid::from_u128(1)).expect("store");
  store.apply(into_ops(nb), 0).expect("ops");
  let mut times = Vec::new();
  for i in 0..commits {
    let (id, text) = &mut texts[i % boxes];
    if let TextItem::Paragraph(p) = &mut text.items[0] {
      p.runs[0].text.insert_str(i * 7 % size, "word ");
    }
    let start = Instant::now();
    let op = store.text_update(*id, text).expect("text").expect("change");
    store.apply(vec![op], 0).expect("commit");
    times.push(start.elapsed().as_secs_f64() * 1e6);
  }
  println!("{name}_commit {:.2}", median(times));
  reopen(name, &Editor::new(store));
}

fn reopen(name: &str, ed: &Ed) {
  println!("{name}_bytes {}", log_size(ed));
  let storage = ed.store().expect("store").storage().clone();
  let times = (0..3).map(|_| {
    let storage = storage.clone();
    let start = Instant::now();
    let store = Store::open(storage, Uuid::from_u128(2)).expect("open");
    let time = start.elapsed().as_secs_f64() * 1e6;
    drop(store);
    time
  });
  println!("{name} {:.0}", median(times.collect()));
}

fn main() {
  let picked: Vec<String> = std::env::args().skip(1).collect();
  let is = |name: &str| picked.is_empty() || picked.iter().any(|p| p == name);
  if is("lift") {
    lift(50);
    lift(5000);
  }
  for (name, per_block, layers) in [("one_layer", 5000, 1), ("three_layers", 1700, 3), ("block_each", 1, 1)] {
    if is(name) {
      step(name, per_block, layers);
    }
  }
  if is("open") {
    open();
  }
  if is("open_text") {
    open_text("open_text", 2000, 200, 40_000);
    open_text("open_long_text", 4, 20_000, 1000);
  }
  if is("open_small") {
    open_small();
  }
}
