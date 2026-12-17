//! CPU cost of lasso and drag on the synthetic large page:
//! `cargo run --release -p oxnote-editor --example lasso_bench`.
//!
//! Measures per-sample `pointer_move` during lasso, `pointer_up` (selecting about 2 000 strokes), per-sample
//! `pointer_move` during drag with that selection, and `selection_bounds` per call: the first call after each lasso
//! (`selection_bounds 1st`) apart from the repeated calls, so a cache shows in the repeated line, and
//! `selected_strokes` (what a drag lifts onto the GPU).

use std::hint::black_box;
use std::time::{Duration, Instant};

use oxnote_core::synthetic::{LARGE_STROKES, SEED, ink_page};
use oxnote_core::{Notebook, Point, Section, SectionEntry, SectionId};
use oxnote_editor::{Editor, PointerKind, Sample, Tool};
use oxnote_store::{MemoryStorage, Store, into_ops};
use uuid::Uuid;

const LASSO_POINTS: usize = 400;
const DRAG_MOVES: usize = 100;
const BOUNDS_CALLS: usize = 20;
const ROUNDS: usize = 10;

fn us(d: Duration) -> f64 {
  d.as_secs_f64() * 1_000_000.0
}

fn print_stats(label: &str, samples: &mut [Duration]) {
  samples.sort();
  let mean = samples.iter().sum::<Duration>() / samples.len() as u32;
  let p95 = samples[(samples.len() * 95).div_ceil(100) - 1];
  println!(
    "  {label:<20} (n={:<4}): mean {:>9.2} us, p95 {:>9.2} us",
    samples.len(),
    us(mean),
    us(p95)
  );
}

fn main() {
  let page = ink_page(LARGE_STROKES);
  let page_id = page.id;
  let mut nb = Notebook::new("lasso-bench");
  nb.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "Synthetic".into(),
    color: None,
    pages: vec![page],
  }));
  let mut store = Store::create(MemoryStorage::default(), nb.id, Uuid::new_v4()).expect("store");
  store.apply(into_ops(nb), 0).expect("ops");

  let mut editor = Editor::new(store);
  editor.open_page(page_id).expect("open_page");
  editor.set_tool(Tool::Lasso).expect("set_tool");

  // ~10 % of the 1500 x 20000 pt page area selects about 2 000 of the 20 000 strokes
  let lasso_pts: Vec<Point> = (0..LASSO_POINTS)
    .map(|i| {
      let a = std::f32::consts::TAU * i as f32 / LASSO_POINTS as f32;
      Point::new(750.0 + 680.0 * a.cos(), 10_000.0 + 1450.0 * a.sin())
    })
    .collect();

  // warm up once so the spatial index is built before steady-state rounds
  editor
    .pointer_down(PointerKind::Pen, Sample::new(lasso_pts[0].x, lasso_pts[0].y, 0))
    .expect("warmup down");
  for (i, p) in lasso_pts.iter().enumerate().skip(1) {
    editor
      .pointer_move(&[Sample::new(p.x, p.y, i as u32)])
      .expect("warmup move");
  }
  let t0 = Instant::now();
  editor.pointer_up().expect("warmup up");
  let cold_up = t0.elapsed();
  let selected = editor.selection().len();

  println!(
    "lasso-bench: seed {SEED:#x}, {LARGE_STROKES} strokes, selected {selected} strokes, \
     {ROUNDS} rounds (cold pointer_up {:.2} ms incl. index build)",
    cold_up.as_secs_f64() * 1000.0
  );

  let mut lasso_moves = Vec::with_capacity(ROUNDS * (LASSO_POINTS - 1));
  let mut lasso_ups = Vec::with_capacity(ROUNDS);
  let mut drag_moves = Vec::with_capacity(ROUNDS * DRAG_MOVES);
  let mut bounds_first = Vec::with_capacity(ROUNDS);
  let mut bounds_calls = Vec::with_capacity(ROUNDS * BOUNDS_CALLS);
  let mut selected_strokes = Vec::with_capacity(ROUNDS);

  for _ in 0..ROUNDS {
    editor.clear_selection();
    editor
      .pointer_down(PointerKind::Pen, Sample::new(lasso_pts[0].x, lasso_pts[0].y, 0))
      .expect("lasso down");
    for (i, p) in lasso_pts.iter().enumerate().skip(1) {
      let sample = Sample::new(p.x, p.y, i as u32);
      let t = Instant::now();
      black_box(editor.pointer_move(&[black_box(sample)])).expect("lasso move");
      lasso_moves.push(t.elapsed());
    }
    let t = Instant::now();
    editor.pointer_up().expect("lasso up");
    lasso_ups.push(t.elapsed());
    assert_eq!(editor.selection().len(), selected);

    let t = Instant::now();
    let mut bounds = black_box(editor.selection_bounds().expect("selection_bounds"));
    bounds_first.push(t.elapsed());
    for _ in 0..BOUNDS_CALLS {
      let t = Instant::now();
      bounds = black_box(editor.selection_bounds().expect("selection_bounds"));
      bounds_calls.push(t.elapsed());
    }
    let t = Instant::now();
    let strokes = black_box(editor.selected_strokes().expect("selected_strokes"));
    selected_strokes.push(t.elapsed());
    assert_eq!(strokes.len(), selected);
    let r = bounds.expect("non-empty selection bounds");
    let (cx, cy) = (r.origin.x + r.size.width / 2.0, r.origin.y + r.size.height / 2.0);

    editor
      .pointer_down(PointerKind::Pen, Sample::new(cx, cy, 0))
      .expect("drag down");
    assert!(editor.drag_offset().is_some(), "drag must start inside selection");
    for i in 1..=DRAG_MOVES {
      let sample = Sample::new(cx + i as f32, cy + i as f32 * 0.5, i as u32);
      let t = Instant::now();
      black_box(editor.pointer_move(&[black_box(sample)])).expect("drag move");
      black_box(editor.drag_offset());
      drag_moves.push(t.elapsed());
    }
    editor.pointer_cancel().expect("drag cancel");
  }

  print_stats("lasso pointer_move", &mut lasso_moves);
  print_stats("lasso pointer_up", &mut lasso_ups);
  print_stats("drag pointer_move", &mut drag_moves);
  print_stats("selection_bounds 1st", &mut bounds_first);
  print_stats("selection_bounds", &mut bounds_calls);
  print_stats("selected_strokes", &mut selected_strokes);
}
