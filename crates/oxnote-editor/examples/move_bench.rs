//! What picking up, dragging and dropping strokes costs the editor (M18-5):
//! `cargo run --release -p oxnote-editor --example move_bench`.
//!
//! Pages of 8 000 and 20 000 strokes in 200 ink blocks (`few`) or a block each as an imported page has them (`each`),
//! with 40 pictures on top beside the ink. Dropped beside the pictures or onto one, then undone and redone. Arguments
//! pick rows, such as `20000 each 2000 picture`.

use std::hint::black_box;
use std::time::Instant;

use oxnote_core::synthetic::ink_page;
use oxnote_core::{
  AssetId, Block, BlockContent, ImageContent, InkContent, Notebook, Page, Point, Section, SectionEntry, SectionId, Size,
};
use oxnote_editor::{Editor, Item, PointerKind, Sample, Tool};
use oxnote_store::{MemoryStorage, Op, Store, into_ops};
use uuid::Uuid;

const MOVES: usize = 50;
const ROUNDS: usize = 9;

fn page(strokes: usize, each: bool) -> Page {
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
  for i in 0..40 {
    let b = Block::new(
      Point::new(1600.0, 100.0 + 500.0 * i as f32),
      BlockContent::Image(ImageContent {
        asset: Some(AssetId(Uuid::from_u128(1))),
        size: Some(Size::new(1600.0, 480.0)),
        alt_text: None,
        link: None,
        background: false,
      }),
    );
    page.blocks.push(b);
  }
  page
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
        for (to, dx) in [("beside", 5.0), ("picture", 1600.0)] {
          let row = [
            strokes.to_string().as_str(),
            if each { "each" } else { "few" },
            count.to_string().as_str(),
            to,
          ]
          .map(String::from);
          if only.iter().zip(row.clone()).any(|(o, r)| *o != r) {
            continue;
          }
          let mut times = vec![Vec::new(); 5];
          for _ in 0..ROUNDS {
            let page = page(strokes, each);
            let id = page.id;
            let mut nb = Notebook::new("move-bench");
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
            let page = ed.page().expect("page");
            let items: Vec<Item> = page
              .blocks
              .iter()
              .flat_map(|b| match &b.content {
                BlockContent::Ink(ink) => ink.strokes.iter().map(|s| Item::Stroke(b.id, s.id)).collect(),
                _ => Vec::new(),
              })
              .skip(strokes / 2)
              .take(count)
              .collect();
            ed.select(items);
            let r = ed.selection_bounds().expect("bounds").expect("bounds");
            let at = Point::new(r.origin.x + r.size.width / 2.0, r.origin.y + r.size.height / 2.0);
            ed.take_delta();
            let mut time = |i: usize, f: &mut dyn FnMut()| {
              let t = Instant::now();
              f();
              times[i].push(t.elapsed().as_secs_f64() * 1e3);
            };
            time(0, &mut || {
              ed.pointer_down(PointerKind::Pen, Sample::new(at.x, at.y, 0))
                .expect("down");
              ed.pointer_move(&[Sample::new(at.x + 4.0, at.y, 1)]).expect("move");
              black_box(ed.selected_strokes().expect("strokes"));
            });
            for m in 1..=MOVES {
              let x = at.x + dx * m as f32 / MOVES as f32;
              time(1, &mut || {
                ed.pointer_move(&[Sample::new(x, at.y, m as u32 + 1)]).expect("move");
                black_box(ed.selection_bounds().expect("bounds"));
              });
            }
            time(2, &mut || {
              ed.pointer_up().expect("up");
              black_box(ed.take_delta());
            });
            time(3, &mut || {
              assert!(ed.undo().expect("undo"));
              black_box(ed.take_delta());
            });
            time(4, &mut || {
              assert!(ed.redo().expect("redo"));
              black_box(ed.take_delta());
            });
          }
          let t: Vec<String> = times.into_iter().map(|t| format!("{:8.3}", median(t))).collect();
          println!(
            "{:>6} {:<4} {:>5} {:<8} {}",
            row[0],
            row[1],
            row[2],
            row[3],
            t.join(" ")
          );
        }
      }
    }
  }
}
