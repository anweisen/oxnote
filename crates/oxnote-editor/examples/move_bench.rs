//! What picking up, dragging and dropping costs the editor (M18-5, M18-6):
//! `cargo run --release -p oxnote-editor --example move_bench`.
//!
//! Pages of 8 000 and 20 000 strokes in 200 ink blocks (`few`) or a block each as an imported page has them (`each`),
//! with 40 pictures on top beside the ink and one below it. The strokes are moved alone (`ink`), with five pictures
//! between them (`group`) or as the ink of a PDF page that is moved (`pdf`). Dropped beside the pictures, onto one or
//! above the lowest one, then undone and redone. A picture below all ink (`sheet`) is also moved a little
//! onto one. Arguments pick rows, such as `20000 each 2000 group picture`.

use std::collections::HashMap;
use std::hint::black_box;
use std::time::Instant;

use oxnote_core::synthetic::ink_page;
use oxnote_core::{
  Anchor, AssetId, Block, BlockContent, BlockId, ImageContent, InkContent, Notebook, Page, PdfDocument, PdfPageContent,
  Point, Rect, Section, SectionEntry, SectionId, Size,
};
use oxnote_editor::{Editor, Item, PointerKind, Sample, Tool};
use oxnote_store::{MemoryStorage, Op, Store, into_ops};
use uuid::Uuid;

const MOVES: usize = 50;
const ROUNDS: usize = 9;

fn picture(x: f32, y: f32, size: Size) -> Block {
  let content = ImageContent {
    asset: Some(AssetId(Uuid::from_u128(1))),
    size: Some(size),
    ..Default::default()
  };
  Block::new(Point::new(x, y), BlockContent::Image(content))
}

/// The page, and the blocks that move with the strokes.
fn page(strokes: usize, each: bool, count: usize, kind: &str, pdf: &PdfDocument) -> (Page, Vec<BlockId>) {
  let mut page = ink_page(strokes);
  if each {
    let split = |b: Block| match b.content {
      BlockContent::Ink(ink) => {
        let one = |s| Block::new(b.position, BlockContent::Ink(InkContent { strokes: vec![s] }));
        ink.strokes.into_iter().map(one).collect()
      }
      _ => vec![b],
    };
    page.blocks = std::mem::take(&mut page.blocks).into_iter().flat_map(split).collect();
  }
  let mut own = Vec::new();
  match kind {
    "group" => {
      let mut seen = 0;
      let first = page.blocks.iter().position(|b| {
        seen += strokes_of(b);
        seen > strokes / 2
      });
      let first = first.unwrap_or(0);
      let blocks = page.blocks[first..].iter().scan(0, |seen, b| {
        *seen += strokes_of(b);
        (*seen < count).then_some(())
      });
      let among = blocks.count();
      let y = ink_top(&page.blocks[first]);
      for i in 0..5 {
        let b = picture(50.0 + 60.0 * i as f32, y, Size::new(50.0, 50.0));
        own.push(b.id);
        page.blocks.insert(first + i + among * i / 5, b);
      }
    }
    "pdf" => {
      let size = Size::new(1000.0, 1400.0);
      let content = PdfPageContent {
        page: pdf.page_ref(0).expect("page"),
        size: Some(size),
        preview: None,
        text: None,
      };
      let sheet = Block::new(Point::new(0.0, 100.0), BlockContent::PdfPage(content));
      let mut ink = ink_page(count).blocks;
      for b in &mut ink {
        b.anchor = Some(Anchor::PdfPage {
          page: pdf.page_ref(0).expect("page"),
        });
      }
      own.push(sheet.id);
      page.blocks.push(sheet);
      page.blocks.append(&mut ink);
    }
    // a scan of 1540 points below all ink, with one to its right 45 points away
    "sheet" => {
      let sheet = picture(0.0, 0.0, Size::new(1540.0, 2000.0));
      own.push(sheet.id);
      page.blocks.insert(0, sheet);
    }
    _ => {}
  }
  page
    .blocks
    .insert(0, picture(-3200.0, 0.0, Size::new(2400.0, 40_000.0)));
  for i in 0..40 {
    let at = 100.0 + 500.0 * i as f32;
    page.blocks.push(picture(1600.0, at, Size::new(1600.0, 480.0)));
  }
  (page, own)
}

fn strokes_of(b: &Block) -> usize {
  match &b.content {
    BlockContent::Ink(ink) => ink.strokes.len(),
    _ => 0,
  }
}

fn ink_top(b: &Block) -> f32 {
  match &b.content {
    BlockContent::Ink(ink) => ink.bounds().map_or(0.0, |r| r.origin.y + b.position.y),
    _ => 0.0,
  }
}

/// The host knows where the blocks are.
fn tell_bounds(ed: &mut Editor<MemoryStorage>) {
  let page = ed.page().expect("page");
  let sheet = |b: &&Block| matches!(b.content, BlockContent::PdfPage(_));
  let sheet = page.blocks.iter().find(sheet).map_or(Point::ZERO, |b| b.position);
  let rect = |b: &Block| {
    let on = if b.anchor.is_some() { sheet } else { Point::ZERO };
    let at = Point::new(b.position.x + on.x, b.position.y + on.y);
    let r = match &b.content {
      BlockContent::Ink(ink) => ink.bounds()?,
      BlockContent::Image(i) => Rect::new(0.0, 0.0, i.size?.width, i.size?.height),
      BlockContent::PdfPage(p) => Rect::new(0.0, 0.0, p.size?.width, p.size?.height),
      _ => return None,
    };
    let r = Rect::new(r.origin.x + at.x, r.origin.y + at.y, r.size.width, r.size.height);
    Some((b.id, r))
  };
  let bounds: HashMap<_, _> = page.blocks.iter().filter_map(rect).collect();
  ed.set_block_bounds(bounds);
}

fn median(mut v: Vec<f64>) -> f64 {
  v.sort_by(f64::total_cmp);
  v[v.len() / 2]
}

fn main() {
  let only: Vec<String> = std::env::args().skip(1).collect();
  println!("ms, medians of {ROUNDS}: pick up, a move, drop, undo, redo");
  for strokes in [8_000, 20_000] {
    for each in [false, true] {
      for count in [20, 200, 2_000] {
        for (kind, to, dx) in ["ink", "group", "pdf"]
          .into_iter()
          .flat_map(|k| [(k, "beside", 5.0), (k, "picture", 1600.0), (k, "above", -1600.0)])
          // strokes on it that do not move keep it below
          .chain([
            ("sheet", "beside", 5.0),
            ("sheet", "picture", 1600.0),
            ("sheet", "nudged", 100.0),
            // only strokes reach a picture, not the pictures with them
            ("group", "nudged", 100.0),
          ])
        {
          let row = [
            strokes.to_string().as_str(),
            if each { "each" } else { "few" },
            count.to_string().as_str(),
            kind,
            to,
          ]
          .map(String::from);
          if only.iter().zip(row.clone()).any(|(o, r)| *o != r) {
            continue;
          }
          let mut times = vec![Vec::new(); 5];
          for _ in 0..ROUNDS {
            let mut nb = Notebook::new("move-bench");
            let pdf = PdfDocument::new(AssetId(Uuid::from_u128(2)), 1);
            let (page, own) = page(strokes, each, count, kind, &pdf);
            nb.documents.push(pdf);
            let id = page.id;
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
            // the host does this in the pauses before the first touch
            ed.prepare_hits().expect("index");
            let page = ed.page().expect("page");
            let mut items: Vec<Item> = page
              .blocks
              .iter()
              .flat_map(|b| match &b.content {
                BlockContent::Ink(ink) => ink.strokes.iter().map(|s| Item::Stroke(b.id, s.id)).collect(),
                _ => Vec::new(),
              })
              .skip(strokes / 2)
              .take(if kind == "pdf" { 0 } else { count })
              .collect();
            items.extend(own.iter().map(|b| Item::Block(*b)));
            tell_bounds(&mut ed);
            ed.select(items);
            let r = ed.selection_bounds().expect("bounds").expect("bounds");
            let at = Point::new(r.origin.x + r.size.width / 2.0, r.origin.y + r.size.height / 2.0);
            ed.take_delta();
            let mut time = |i: usize, ed: &mut Editor<MemoryStorage>, f: &mut dyn FnMut(&mut Editor<MemoryStorage>)| {
              let t = Instant::now();
              f(ed);
              times[i].push(t.elapsed().as_secs_f64() * 1e3);
            };
            time(0, &mut ed, &mut |ed| {
              ed.pointer_down(PointerKind::Pen, Sample::new(at.x, at.y, 0))
                .expect("down");
              ed.pointer_move(&[Sample::new(at.x + 4.0, at.y, 1)]).expect("move");
              black_box(ed.selected_strokes().expect("strokes"));
            });
            for m in 1..=MOVES {
              let x = at.x + dx * m as f32 / MOVES as f32;
              time(1, &mut ed, &mut |ed| {
                ed.pointer_move(&[Sample::new(x, at.y, m as u32 + 1)]).expect("move");
                black_box(ed.selection_bounds().expect("bounds"));
              });
            }
            time(2, &mut ed, &mut |ed| {
              ed.pointer_up().expect("up");
              black_box(ed.take_delta());
            });
            tell_bounds(&mut ed);
            time(3, &mut ed, &mut |ed| {
              assert!(ed.undo().expect("undo"));
              black_box(ed.take_delta());
            });
            tell_bounds(&mut ed);
            time(4, &mut ed, &mut |ed| {
              assert!(ed.redo().expect("redo"));
              black_box(ed.take_delta());
            });
          }
          let t: Vec<String> = times.into_iter().map(|t| format!("{:8.3}", median(t))).collect();
          println!(
            "{:>6} {:<4} {:>5} {:<5} {:<8} {}",
            row[0],
            row[1],
            row[2],
            row[3],
            row[4],
            t.join(" ")
          );
        }
      }
    }
  }
}
