//! What the first touches of the eraser and the lasso cost on a page that was just opened, and the steps that make the
//! later ones cheap: `cargo run --release -p oxnote-editor --example hits_bench`. Medians and the longest, ms.

use std::time::{Duration, Instant};

use oxnote_core::synthetic::ink_page;
use oxnote_core::{Block, BlockContent, Notebook, PageId, Point, Section, SectionEntry, SectionId};
use oxnote_editor::{Editor, PointerKind, Sample, Tool};
use oxnote_store::{MemoryStorage, Store, into_ops};
use uuid::Uuid;

const ROUNDS: usize = 15;

fn editor(strokes: usize) -> (Editor<MemoryStorage>, PageId, PageId) {
  let (page, other) = (ink_page(strokes), ink_page(1));
  let ids = (page.id, other.id);
  let mut nb = Notebook::new("hits-bench");
  nb.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "Synthetic".into(),
    color: None,
    pages: vec![page, other],
  }));
  let mut store = Store::create(MemoryStorage::default(), nb.id, Uuid::new_v4()).expect("store");
  store.apply(into_ops(nb), 0).expect("ops");
  (Editor::new(store), ids.0, ids.1)
}

/// A point of a stroke in the middle of the page.
fn on_ink(ed: &Editor<MemoryStorage>) -> Point {
  let page = ed.page().expect("open");
  let ink = |b: &Block| match &b.content {
    BlockContent::Ink(ink) => ink.strokes.first().map(|s| {
      let [x, y] = s.points.xy()[0];
      Point::new(x + b.position.x, y + b.position.y)
    }),
    _ => None,
  };
  let all: Vec<_> = page.blocks.iter().filter_map(ink).collect();
  all[all.len() / 2]
}

struct Times(Vec<(&'static str, Vec<Duration>)>);

impl Times {
  fn of<T>(&mut self, name: &'static str, f: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let out = f();
    self.add(name, start.elapsed());
    out
  }

  fn add(&mut self, name: &'static str, took: Duration) {
    match self.0.iter_mut().find(|(n, _)| *n == name) {
      Some((_, all)) => all.push(took),
      None => self.0.push((name, vec![took])),
    }
  }
}

fn sample(p: Point) -> Sample {
  Sample::new(p.x, p.y, 0)
}

fn lasso(ed: &mut Editor<MemoryStorage>, at: Point, r: f32) {
  ed.set_tool(Tool::Lasso).expect("tool");
  ed.pointer_down(PointerKind::Pen, sample(Point::new(at.x - r, at.y - r)))
    .expect("down");
  let path = [(r, -r), (r, r), (-r, r)].map(|(x, y)| sample(Point::new(at.x + x, at.y + y)));
  ed.pointer_move(&path).expect("move");
}

fn main() {
  for strokes in [800, 8_000, 20_000] {
    let (mut ed, page, other) = editor(strokes);
    let mut t = Times(Vec::new());
    ed.open_page(page).expect("open");
    let at = on_ink(&ed);
    for _ in 0..ROUNDS {
      let anew = |ed: &mut Editor<MemoryStorage>, tool| {
        ed.open_page(other).expect("open");
        ed.open_page(page).expect("open");
        ed.set_tool(tool).expect("tool");
      };
      anew(&mut ed, Tool::Eraser);
      t.of("eraser down", || {
        ed.pointer_down(PointerKind::Pen, sample(at)).expect("down")
      });
      for i in 1..40 {
        let p = Point::new(at.x, at.y + i as f32 * 8.0);
        t.of("eraser move", || ed.pointer_move(&[sample(p)]).expect("move"));
      }
      ed.pointer_up().expect("up");
      while ed.undo().expect("undo") {}

      anew(&mut ed, Tool::Eraser);
      ed.pointer_down(PointerKind::Pen, sample(Point::new(-50.0, -50.0)))
        .expect("down");
      ed.pointer_cancel().expect("cancel");
      anew(&mut ed, Tool::Eraser);
      // written while the page was opened, over its whole height
      let long: Vec<_> = (0..100).map(|i| sample(Point::new(-20.0, i as f32 * 200.0))).collect();
      ed.pointer_down(PointerKind::Pen, long[0]).expect("down");
      t.of("eraser, 100 moves at once", || ed.pointer_move(&long).expect("move"));
      ed.pointer_up().expect("up");

      anew(&mut ed, Tool::Lasso);
      t.of("lasso tap", || ed.tap_select(at).expect("tap"));
      anew(&mut ed, Tool::Lasso);
      lasso(&mut ed, at, 60.0);
      t.of("lasso up", || ed.pointer_up().expect("up"));
      ed.clear_selection();
      lasso(&mut ed, at, 60.0);
      t.of("lasso up, again", || ed.pointer_up().expect("up"));

      anew(&mut ed, Tool::Eraser);
      steps(&mut ed, &mut t, "step of 1 ms", "all steps");

      // the strokes erased first must not make the steps longer
      anew(&mut ed, Tool::Eraser);
      ed.pointer_down(PointerKind::Pen, sample(at)).expect("down");
      ed.pointer_move(&[sample(Point::new(at.x + 300.0, at.y + 100.0))])
        .expect("move");
      ed.pointer_up().expect("up");
      steps(&mut ed, &mut t, "step after erasing", "all steps after erasing");
      while ed.undo().expect("undo") {}
    }
    println!("{strokes} strokes");
    for (name, all) in &mut t.0 {
      all.sort();
      let ms = |d: Duration| d.as_secs_f64() * 1e3;
      let (mid, last) = (all[all.len() / 2], all[all.len() - 1]);
      println!("  {name:<28} {:>8.3} {:>8.3}", ms(mid), ms(last));
    }
  }
}

/// The page's strokes taken in 1 ms at a time, as the desktop does.
fn steps(ed: &mut Editor<MemoryStorage>, t: &mut Times, step: &'static str, whole: &'static str) {
  if !ed.has_hit_index() {
    t.of("tool chosen", || ed.start_hits().expect("start"));
  }
  let mut all = Duration::ZERO;
  while ed.hits_waiting() {
    let start = Instant::now();
    ed.go_on_hits(&mut || start.elapsed() >= Duration::from_millis(1))
      .expect("step");
    t.add(step, start.elapsed());
    all += start.elapsed();
  }
  t.add(whole, all);
}
