//! Gestures that end while the store does not take them, or whose target is away: stored later as if nothing had been
//! in the way, as one step, and taken back like any other.

mod common;

use std::rc::Rc;

use common::{BOX, Ed, Lands, NOTEBOOK, PAGE, device, files, folder, written};
use oxnote_core::{BlockContent, PageId, Point, Rect, Stroke, StrokeId};
use oxnote_editor::{
  CommandQueue, Dropped, Editor, EditorError, InkStyle, Item, Motion, PdfInsert, PointerKind, Sample, Tool, TreeEdit,
};
use oxnote_pdf::testpdf::{self, TestPage, text_lines};
use oxnote_store::{MemoryInstallation, MemoryStorage, Op, Store};

const HEADER: &str = "oxnote.json";
const FOREIGN: u128 = 9;
const THIRD: u128 = 8;

/// Strokes of this device are at y 100 to 500, those of the other one at these.
const THEIRS: [f32; 2] = [600.0, 640.0];

fn at(x: f32, y: f32, t: u32) -> Sample {
  Sample::with_pressure(x, y, 0.5, t)
}

fn wave(y: f32, t: u32) -> Vec<Sample> {
  let point = |i: u32| at(100.0 + i as f32 * 5.0, y + (i % 2) as f32 * 3.0, t + i);
  (0..12).map(point).collect()
}

fn draw(ed: &mut Ed, kind: PointerKind, y: f32, t: u32) -> Result<(), EditorError> {
  let wave = wave(y, t);
  ed.pointer_down(kind, wave[0])?;
  ed.pointer_move(&wave[1..])?;
  ed.pointer_up()
}

/// A folder with the ink of another device, and what it takes to disturb it.
struct Bench {
  ed: Ed,
  header: Vec<u8>,
  /// The log of the other device while it is away.
  theirs: Vec<(String, Vec<u8>)>,
  /// Devices so far whose news made the store read everything again.
  others: u128,
}

impl Bench {
  fn new() -> Self {
    let mut other = common::open(
      written(MemoryInstallation::new(device(1))),
      MemoryInstallation::new(device(FOREIGN)),
    );
    other.set_tool(Tool::Pen).unwrap();
    for y in THEIRS {
      draw(&mut other, PointerKind::Pen, y, 0).unwrap();
    }
    other.tree_edit(TreeEdit::NewPageAfter(PAGE)).unwrap();
    let mut ed = common::open(files(&other), MemoryInstallation::new(device(2)));
    ed.set_tool(Tool::Pen).unwrap();
    let header = files(&ed).files()[HEADER].clone();
    Self {
      ed,
      header,
      theirs: Vec::new(),
      others: 0,
    }
  }

  fn pause(&mut self) {
    folder(&mut self.ed).files.delete(HEADER);
    let _ = self.ed.refresh();
  }

  fn resume(&mut self) {
    let header = self.header.clone();
    folder(&mut self.ed).files.put(HEADER, header);
  }

  /// The log of the other device goes missing, and news make the store read everything again without it.
  fn take_away(&mut self) {
    if !self.theirs.is_empty() {
      return;
    }
    self.others += 1;
    let news = 100 + self.others;
    let mut start = Store::open(written(MemoryInstallation::new(device(1))), device(news)).unwrap();
    let op = Op::SetNotebook {
      name: Some(news.to_string()),
      color: None,
    };
    start.apply(vec![op], 1).unwrap();
    let is_of = |path: &str, n: u128| path.contains(&device(n).to_string());
    let start = start.into_storage();
    let files = &mut folder(&mut self.ed).files;
    for (path, data) in start.files().iter().filter(|(p, _)| is_of(p, news)) {
      files.put(path, data.clone());
    }
    let paths: Vec<String> = files.files().keys().filter(|p| is_of(p, FOREIGN)).cloned().collect();
    self.theirs = paths
      .into_iter()
      .map(|p| (p.clone(), files.delete(&p).unwrap()))
      .collect();
    assert!(!self.theirs.is_empty());
  }

  fn come_back(&mut self) {
    let files = &mut folder(&mut self.ed).files;
    self.theirs.drain(..).for_each(|(p, data)| files.put(&p, data));
  }

  /// Everything is as it should be again, and noticed.
  fn heal(&mut self) {
    folder(&mut self.ed).full = None;
    folder(&mut self.ed).receive();
    self.resume();
    self.come_back();
    self.ed.refresh().unwrap();
    assert!(!self.ed.has_waiting());
  }

  fn strokes(&self) -> Vec<(i32, i32)> {
    shown(&self.ed).0
  }

  /// The stroke whose first point is nearest to `y`.
  fn stroke_at(&self, y: f32) -> Option<Item> {
    let page = self.ed.page()?;
    let mut all: Vec<(f32, Item)> = Vec::new();
    for b in &page.blocks {
      if let BlockContent::Ink(ink) = &b.content {
        let first = |s: &oxnote_core::Stroke| s.points.first().map_or(0.0, |p| p.y + b.position.y);
        all.extend(ink.strokes.iter().map(|s| (first(s), Item::Stroke(b.id, s.id))));
      }
    }
    all.sort_by(|a, b| (a.0 - y).abs().total_cmp(&(b.0 - y).abs()));
    all.first().filter(|(at, _)| (at - y).abs() < 15.0).map(|(_, i)| *i)
  }
}

/// First points of all strokes, and the texts, both sorted: what does not depend on ids and layers.
fn shown(ed: &Ed) -> (Vec<(i32, i32)>, Vec<String>) {
  let page = ed.page().unwrap();
  let (mut strokes, mut texts) = (Vec::new(), Vec::new());
  for b in &page.blocks {
    match &b.content {
      BlockContent::Ink(ink) => strokes.extend(ink.strokes.iter().map(|s| {
        let p = s.points.first().unwrap();
        ((p.x + b.position.x).round() as i32, (p.y + b.position.y).round() as i32)
      })),
      BlockContent::Text(t) => texts.push(t.plain_text()),
      _ => {}
    }
  }
  strokes.sort();
  texts.sort();
  (strokes, texts)
}

fn is_pause(e: &EditorError) -> bool {
  matches!(e, EditorError::Store(e) if e.is_pause())
}

/// The log read again shows the same, each stroke once.
fn replays(ed: &Ed) {
  let there = Store::open(files(ed), device(50)).unwrap();
  assert_eq!(there.notebook(), ed.notebook());
  let mut ids: Vec<StrokeId> = Vec::new();
  for b in ed.page().unwrap().blocks {
    if let BlockContent::Ink(ink) = b.content {
      ids.extend(ink.strokes.iter().map(|s| s.id));
    }
  }
  let count = ids.len();
  ids.sort();
  ids.dedup();
  assert_eq!(ids.len(), count);
}

fn erase_down(b: &mut Bench, kind: PointerKind, y: f32) {
  b.ed.set_tool(Tool::Eraser).unwrap();
  b.ed.pointer_down(kind, at(122.0, y, 1000)).unwrap();
}

/// Grabs the stroke at `y`.
fn drag_down(b: &mut Bench, y: f32) {
  b.ed.set_tool(Tool::Lasso).unwrap();
  let item = b.stroke_at(y).unwrap();
  b.ed.select(vec![item]);
  b.ed.pointer_down(PointerKind::Pen, at(120.0, y + 1.0, 1000)).unwrap();
}

// ---- the target is away

#[test]
fn an_erase_waits_for_strokes_that_are_away() {
  let mut b = Bench::new();
  erase_down(&mut b, PointerKind::Pen, 580.0);
  b.pause();
  assert!(b.ed.pointer_move(&[at(122.0, 660.0, 1010)]).is_err());
  b.ed.pointer_up().unwrap();
  b.take_away();
  b.resume();
  b.ed.refresh().unwrap();
  assert_eq!(b.strokes(), [], "they are away");
  assert!(b.ed.has_pending_input() && b.ed.has_waiting());
  // it holds up nothing
  b.ed.set_tool(Tool::Pen).unwrap();
  draw(&mut b.ed, PointerKind::Pen, 100.0, 2000).unwrap();
  b.come_back();
  assert!(b.ed.refresh().unwrap() > 0);
  assert_eq!(b.strokes(), [(100, 100)]);
  assert!(!b.ed.has_pending_input());
  assert_eq!(b.ed.undo_len(), 2);
  assert!(b.ed.undo().unwrap());
  assert_eq!(b.strokes(), [(100, 100), (100, 600), (100, 640)]);
  replays(&b.ed);
}

#[test]
fn a_move_waits_for_strokes_that_are_away() {
  // whether the drag still runs when they go
  for running in [false, true] {
    let mut b = Bench::new();
    drag_down(&mut b, 600.0);
    b.ed.pointer_move(&[at(120.0, 401.0, 1010)]).unwrap();
    b.pause();
    if !running {
      assert!(b.ed.pointer_up().is_err_and(|e| is_pause(&e)));
    }
    b.take_away();
    b.resume();
    b.ed.refresh().unwrap();
    if running {
      assert!(b.ed.in_gesture());
      b.ed.pointer_up().unwrap();
    }
    assert!(b.ed.has_pending_input() && b.strokes().is_empty());
    assert_eq!(b.ed.drag_offset(), None, "nothing of it shows");
    b.come_back();
    b.ed.refresh().unwrap();
    assert_eq!(b.strokes(), [(100, 400), (100, 640)], "running: {running}");
    assert!(!b.ed.has_pending_input());
    assert_eq!(b.ed.undo_len(), 1);
    replays(&b.ed);
  }
}

/// Another device deleted what the gesture was about: it ends.
#[test]
fn a_waiting_erase_ends_with_its_strokes() {
  let mut b = Bench::new();
  let mut other = common::open(files(&b.ed), MemoryInstallation::new(device(3)));
  erase_down(&mut b, PointerKind::Pen, 580.0);
  b.pause();
  assert!(b.ed.pointer_move(&[at(122.0, 620.0, 1010)]).is_err());
  b.ed.pointer_up().unwrap();
  other.set_tool(Tool::Eraser).unwrap();
  other.pointer_down(PointerKind::Pen, at(122.0, 580.0, 0)).unwrap();
  other.pointer_move(&[at(122.0, 620.0, 10)]).unwrap();
  other.pointer_up().unwrap();
  let log = format!("log/{}/00000000.jsonl", device(3));
  let theirs = files(&other).files()[&log].clone();
  folder(&mut b.ed).files.put(&log, theirs);
  b.resume();
  b.ed.refresh().unwrap();
  assert!(!b.ed.has_pending_input());
  assert_eq!((b.strokes(), b.ed.undo_len()), (vec![(100, 640)], 0));
}

/// The same for a whole block that was dragged.
#[test]
fn a_waiting_move_ends_with_its_block() {
  let mut b = Bench::new();
  let mut other = common::open(files(&b.ed), MemoryInstallation::new(device(3)));
  let page = b.ed.page().unwrap();
  let text = page.blocks.iter().find(|b| matches!(b.content, BlockContent::Text(_)));
  let text = Item::Block(text.unwrap().id);
  b.ed.set_tool(Tool::Lasso).unwrap();
  b.ed.select(vec![text]);
  b.ed
    .pointer_down(PointerKind::Pen, at(BOX.x + 5.0, BOX.y + 5.0, 0))
    .unwrap();
  b.ed.pointer_move(&[at(BOX.x + 5.0, 300.0, 10)]).unwrap();
  b.pause();
  assert!(b.ed.pointer_up().is_err());
  other.select(vec![text]);
  other.delete_selection().unwrap();
  let log = format!("log/{}/00000000.jsonl", device(3));
  let theirs = files(&other).files()[&log].clone();
  folder(&mut b.ed).files.put(&log, theirs);
  b.resume();
  b.ed.refresh().unwrap();
  assert!(!b.ed.has_pending_input());
  assert_eq!((shown(&b.ed).1.len(), b.ed.undo_len()), (0, 0));
}

/// What waited is stored after the next gesture, not in the middle of it.
#[test]
fn a_waiting_move_leaves_a_running_one_alone() {
  let mut b = Bench::new();
  draw(&mut b.ed, PointerKind::Pen, 100.0, 0).unwrap();
  drag_down(&mut b, 600.0);
  b.ed.pointer_move(&[at(120.0, 501.0, 1010)]).unwrap();
  b.pause();
  assert!(b.ed.pointer_up().is_err());
  b.take_away();
  b.resume();
  b.ed.refresh().unwrap();
  drag_down(&mut b, 100.0);
  b.ed.pointer_move(&[at(120.0, 201.0, 1030)]).unwrap();
  b.come_back();
  b.ed.refresh().unwrap();
  assert!(b.ed.in_gesture() && b.ed.has_waiting());
  b.ed.pointer_up().unwrap();
  assert_eq!(b.strokes(), [(100, 200), (100, 500), (100, 640)]);
  assert!(!b.ed.has_pending_input());
  replays(&b.ed);
}

/// The palm erased, and its strokes went away before it was noticed.
#[test]
fn a_palm_step_is_taken_back_once_its_strokes_are_there() {
  let mut b = Bench::new();
  let before = b.strokes();
  erase_down(&mut b, PointerKind::Touch, 580.0);
  b.ed.pointer_move(&[at(122.0, 660.0, 1010)]).unwrap();
  b.ed.pointer_up().unwrap();
  assert_eq!((b.strokes().len(), b.ed.undo_len()), (0, 1));
  b.take_away();
  b.ed.refresh().unwrap();
  assert!(b.ed.retract_touch(0.0).unwrap());
  assert!(b.ed.has_pending_input());
  assert_eq!(b.ed.undo_len(), 0);
  b.heal();
  assert_eq!(b.strokes(), before);
  replays(&b.ed);
}

#[test]
fn a_palm_erase_whose_undo_fails_is_taken_back_once() {
  for lands in [Lands::Nothing, Lands::Half, Lands::All] {
    let mut b = Bench::new();
    let before = b.strokes();
    erase_down(&mut b, PointerKind::Touch, 580.0);
    b.ed.pointer_move(&[at(122.0, 660.0, 1010)]).unwrap();
    let ops = b.ed.store().unwrap().op_count();
    folder(&mut b.ed).full = Some(lands);
    assert!(b.ed.palm_cancel().is_err());
    b.heal();
    assert_eq!((b.strokes(), b.ed.undo_len()), (before, 0), "{lands:?}");
    assert_eq!(b.ed.store().unwrap().op_count(), ops + 1, "{lands:?}");
    replays(&b.ed);
  }
}

/// It clears the redo history like any edit, once it is stored: until then there is nothing to do again.
#[test]
fn nothing_is_redone_past_a_gesture_that_waits() {
  let mut b = Bench::new();
  draw(&mut b.ed, PointerKind::Pen, 100.0, 0).unwrap();
  assert!(b.ed.undo().unwrap() && b.ed.can_redo());
  erase_down(&mut b, PointerKind::Pen, 580.0);
  b.pause();
  assert!(b.ed.pointer_move(&[at(122.0, 660.0, 1010)]).is_err());
  b.ed.pointer_up().unwrap();
  b.take_away();
  b.resume();
  b.ed.refresh().unwrap();
  assert!(!b.ed.can_redo() && !b.ed.redo().unwrap());
  // no step yet, but there is something to undo
  assert_eq!(b.ed.undo_len(), 0);
  let mut queue = CommandQueue::new();
  assert!(b.ed.can_undo() && queue.push_undo_for(false, &b.ed));
  b.heal();
  assert_eq!((b.strokes(), b.ed.redo_len()), (vec![], 0));
}

#[test]
fn undo_takes_back_the_gesture_that_waits() {
  let mut b = Bench::new();
  draw(&mut b.ed, PointerKind::Pen, 100.0, 0).unwrap();
  erase_down(&mut b, PointerKind::Pen, 80.0);
  b.ed.pointer_move(&[at(122.0, 120.0, 1010)]).unwrap();
  b.pause();
  assert!(b.ed.pointer_move(&[at(122.0, 660.0, 1020)]).is_err());
  b.ed.pointer_up().unwrap();
  b.take_away();
  b.resume();
  b.ed.refresh().unwrap();
  assert!(b.strokes().is_empty() && b.ed.can_undo());
  assert!(b.ed.undo().unwrap());
  assert_eq!(b.strokes(), [(100, 100)], "the erase, not the stroke before it");
  assert!(!b.ed.has_waiting());
  b.heal();
  assert_eq!(b.strokes(), [(100, 100), (100, 600), (100, 640)]);
  assert!(b.ed.undo().unwrap());
  assert_eq!(b.strokes(), [(100, 600), (100, 640)]);
  replays(&b.ed);
}

// ---- one gesture

/// All samples of an event count, also those after the first refused one.
#[test]
fn an_erase_refused_in_mid_event_goes_on() {
  let mut b = Bench::new();
  erase_down(&mut b, PointerKind::Pen, 580.0);
  b.pause();
  let samples = [at(122.0, 620.0, 1010), at(122.0, 660.0, 1011)];
  assert!(b.ed.pointer_move(&samples).is_err_and(|e| is_pause(&e)));
  b.ed.pointer_up().unwrap();
  b.heal();
  assert_eq!(b.strokes(), []);
}

/// Before, during and after the pause: the strokes come back with one undo.
#[test]
fn an_erase_across_a_pause_is_one_step() {
  let mut b = Bench::new();
  draw(&mut b.ed, PointerKind::Pen, 500.0, 0).unwrap();
  let before = b.strokes();
  erase_down(&mut b, PointerKind::Pen, 480.0);
  b.ed.pointer_move(&[at(122.0, 520.0, 1010)]).unwrap();
  b.pause();
  assert!(b.ed.pointer_move(&[at(122.0, 620.0, 1020)]).is_err());
  b.resume();
  b.ed.refresh().unwrap();
  b.ed.pointer_move(&[at(122.0, 660.0, 1030)]).unwrap();
  assert_eq!(b.strokes().len(), 2, "what was refused is not stored in pieces");
  b.ed.pointer_up().unwrap();
  assert_eq!((b.strokes(), b.ed.undo_len()), (vec![], 2));
  assert!(b.ed.undo().unwrap());
  assert_eq!(b.strokes(), before);
  replays(&b.ed);
}

#[test]
fn a_palm_stored_after_a_pause_is_taken_back() {
  let mut b = Bench::new();
  let before = b.strokes();
  let wave = wave(300.0, 1000);
  b.ed.pointer_down(PointerKind::Touch, wave[0]).unwrap();
  b.ed.pointer_move(&wave[1..]).unwrap();
  b.pause();
  assert!(b.ed.pointer_up().is_err());
  b.heal();
  assert_eq!(b.strokes().len(), 3);
  assert!(b.ed.retract_touch(1000.0).unwrap());
  assert_eq!((b.strokes(), b.ed.undo_len()), (before, 0));
}

/// A stroke of the user's own came after it: it stays.
#[test]
fn a_waiting_palm_before_a_pen_stroke_stays() {
  let mut b = Bench::new();
  erase_down(&mut b, PointerKind::Touch, 580.0);
  b.pause();
  assert!(b.ed.pointer_move(&[at(122.0, 660.0, 1010)]).is_err());
  b.ed.pointer_up().unwrap();
  b.take_away();
  b.resume();
  b.ed.refresh().unwrap();
  b.ed.set_tool(Tool::Pen).unwrap();
  draw(&mut b.ed, PointerKind::Pen, 100.0, 2000).unwrap();
  assert!(!b.ed.retract_touch(0.0).unwrap());
  b.heal();
  assert_eq!(b.strokes(), [(100, 100)]);
}

#[test]
fn a_palm_erase_across_a_pause_is_cancelled() {
  // whether the pause ends before the palm is noticed
  for ended in [false, true] {
    let mut b = Bench::new();
    let before = b.strokes();
    erase_down(&mut b, PointerKind::Touch, 580.0);
    b.ed.pointer_move(&[at(122.0, 620.0, 1010)]).unwrap();
    assert_eq!(b.strokes().len(), 1);
    b.pause();
    assert!(b.ed.pointer_move(&[at(122.0, 660.0, 1020)]).is_err());
    if ended {
      b.resume();
      b.ed.refresh().unwrap();
    }
    assert_eq!(b.ed.palm_cancel().is_ok(), ended);
    assert_eq!(b.ed.has_pending_input(), !ended, "what it removed is to come back");
    b.heal();
    assert_eq!((b.strokes(), b.ed.undo_len()), (before, 0), "ended: {ended}");
    replays(&b.ed);
  }
}

#[test]
fn the_end_of_a_session_stores_the_running_stroke() {
  let lift = |pause: bool| {
    let mut b = Bench::new();
    let wave = wave(300.0, 0);
    b.ed.pointer_down(PointerKind::Pen, wave[0]).unwrap();
    b.ed.pointer_move(&wave[1..]).unwrap();
    if pause {
      b.pause();
    }
    b.ed.into_store()
  };
  assert!(lift(true).is_err_and(|e| is_pause(&e)));
  let store = lift(false).unwrap().unwrap();
  let page = store.notebook().pages().find(|p| p.id == PAGE).cloned().unwrap();
  let ink = page.blocks.iter().filter_map(|b| match &b.content {
    BlockContent::Ink(ink) => Some(ink.strokes.len()),
    _ => None,
  });
  assert_eq!(ink.sum::<usize>(), 3);
}

// ---- what ends with its target

/// What another device does to the notebook while edits are paused here.
fn meanwhile(b: &mut Bench, act: impl FnOnce(&mut Ed)) {
  let (log, theirs) = done_elsewhere(b, act);
  folder(&mut b.ed).files.put(&log, theirs);
}

fn done_elsewhere(b: &Bench, act: impl FnOnce(&mut Ed)) -> (String, Vec<u8>) {
  let mut start = files(&b.ed);
  start.put(HEADER, b.header.clone());
  let mut other = common::open(start, MemoryInstallation::new(device(3)));
  act(&mut other);
  let log = format!("log/{}/00000000.jsonl", device(3));
  let theirs = files(&other).files()[&log].clone();
  (log, theirs)
}

fn delete_page(ed: &mut Ed) {
  ed.tree_edit(TreeEdit::Delete(PAGE.0)).unwrap();
}

fn delete_text(ed: &mut Ed) {
  let blocks = ed.page().unwrap().blocks;
  let text = blocks.iter().find(|b| matches!(b.content, BlockContent::Text(_)));
  ed.select(vec![Item::Block(text.unwrap().id)]);
  ed.delete_selection().unwrap();
}

#[test]
fn typed_text_whose_box_is_deleted_is_told() {
  // what notices first that the pause is over
  let refresh: fn(&mut Ed) = |ed| _ = ed.refresh().unwrap();
  let tick: fn(&mut Ed) = |ed| ed.tick(10_000).unwrap();
  let cases = [
    (true, true, refresh),
    (true, false, refresh),
    (true, true, tick),
    (true, false, tick),
    (false, false, refresh),
  ];
  for (typed, left, notice) in cases {
    let mut b = Bench::new();
    b.ed.set_tool(Tool::Text).unwrap();
    b.ed.text_click(BOX).unwrap();
    if typed {
      b.ed.text_insert("keep").unwrap();
    }
    b.pause();
    if left {
      assert!(b.ed.set_tool(Tool::Pen).is_err());
    }
    meanwhile(&mut b, delete_text);
    b.resume();
    notice(&mut b.ed);
    assert!(!b.ed.has_pending_input() && shown(&b.ed).1.is_empty());
    let texts = usize::from(typed);
    assert_eq!(b.ed.take_dropped(), Dropped { texts, strokes: 0 }, "left: {left}");
    assert_eq!(b.ed.take_dropped().count(), 0, "told once");
    // the next box is one like any other
    b.ed.set_tool(Tool::Text).unwrap();
    b.ed.text_click(BOX).unwrap();
    b.ed.text_insert("new").unwrap();
    b.ed.text_blur().unwrap();
    assert_eq!(shown(&b.ed).1, ["new"]);
  }
}

#[test]
fn strokes_whose_page_is_deleted_are_told() {
  // one that waits, one in progress, and an erase, of which nothing is missed
  let running = |b: &mut Bench| {
    let wave = wave(300.0, 1000);
    b.ed.pointer_down(PointerKind::Pen, wave[0]).unwrap();
    b.ed.pointer_move(&wave[1..]).unwrap();
    b.pause();
  };
  let lifted = move |b: &mut Bench| {
    running(b);
    assert!(b.ed.pointer_up().is_err());
  };
  let erased = |b: &mut Bench| {
    erase_down(b, PointerKind::Pen, 580.0);
    b.pause();
    assert!(b.ed.pointer_move(&[at(122.0, 660.0, 1010)]).is_err());
    b.ed.pointer_up().unwrap();
  };
  let text_too = |b: &mut Bench| {
    leave_text_in_pause(b);
    assert!(draw(&mut b.ed, PointerKind::Pen, 300.0, 1000).is_err());
  };
  type Case<'a> = (&'a dyn Fn(&mut Bench), usize, usize);
  let cases: [Case; 4] = [(&running, 0, 1), (&lifted, 0, 1), (&erased, 0, 0), (&text_too, 1, 1)];
  for (i, (act, texts, strokes)) in cases.into_iter().enumerate() {
    let mut b = Bench::new();
    act(&mut b);
    meanwhile(&mut b, delete_page);
    b.resume();
    b.ed.refresh().unwrap();
    assert_eq!(b.ed.page_id(), None);
    assert!(!b.ed.has_pending_input());
    assert_eq!(b.ed.take_dropped(), Dropped { texts, strokes }, "case {i}");
  }
}

// ---- text

/// The tool changes at once; the text is written before what is drawn after it.
/// A click while a stroke still runs, whose lift got lost: no other box takes the place of the text that waits.
#[test]
fn a_click_during_a_stroke_loses_no_text() {
  let mut b = Bench::new();
  folder(&mut b.ed).full = Some(Lands::Nothing);
  b.ed.set_tool(Tool::Text).unwrap();
  b.ed.text_click(BOX).unwrap();
  b.ed.text_insert("keep").unwrap();
  assert!(b.ed.set_tool(Tool::Pen).is_err());
  let wave = wave(300.0, 1000);
  b.ed.pointer_down(PointerKind::Pen, wave[0]).unwrap();
  b.ed.pointer_move(&wave[1..]).unwrap();
  b.ed.set_tool(Tool::Text).unwrap();
  assert!(b.ed.text_click(Point::new(400.0, 400.0)).is_err());
  b.heal();
  assert_eq!(shown(&b.ed).1, ["sharedkeep"]);
  assert_eq!(b.strokes().len(), 3);
}

/// The page that is not [`PAGE`].
fn second(ed: &Ed) -> PageId {
  let pages = &ed.meta().pages;
  *pages.keys().find(|p| **p != PAGE).unwrap()
}

/// What notices that the page is gone need not be a refresh.
#[test]
fn what_ends_with_its_page_is_told_whatever_notices_it() {
  type Notice = fn(&mut Ed);
  let lift: Notice = |ed| ed.pointer_up().unwrap();
  let notices: [(&str, Notice); 6] = [
    ("lift", lift),
    ("press", |ed| {
      assert!(ed.pointer_down(PointerKind::Pen, at(100.0, 400.0, 3000)).is_err());
    }),
    ("the same page", |ed| {
      assert!(matches!(ed.open_page(PAGE), Err(EditorError::NoSuchPage(_))));
    }),
    ("another page", |ed| {
      let other = second(ed);
      ed.open_page(other).unwrap();
      assert_eq!(ed.page_id(), Some(other));
    }),
    ("tick", |ed| ed.tick(10_000).unwrap()),
    ("undo", |ed| assert!(!ed.undo_many(9).is_ok_and(|b| b.steps > 0))),
  ];
  for (name, notice) in notices {
    let mut b = Bench::new();
    let running = name == "lift";
    if !running {
      leave_text_in_pause(&mut b);
      assert!(draw(&mut b.ed, PointerKind::Pen, 200.0, 500).is_err());
    } else {
      (GESTURES[0].1)(&mut b);
      b.pause();
    }
    meanwhile(&mut b, delete_page);
    b.resume();
    notice(&mut b.ed);
    b.ed.refresh().unwrap();
    assert!(!b.ed.has_pending_input(), "{name}");
    let texts = usize::from(!running);
    assert_eq!(b.ed.take_dropped(), Dropped { texts, strokes: 1 }, "{name}");
  }
}

/// `act` is stored although its write seems to fail, and the file is cut before that is read. Returns the file as it was.
fn stored_and_cut(b: &mut Bench, act: impl FnOnce(&mut Bench)) -> Vec<u8> {
  let path = format!("log/{}/00000000.jsonl", device(2));
  let before = files(&b.ed).files().get(&path).map_or(0, Vec::len);
  folder(&mut b.ed).full = Some(Lands::All);
  act(b);
  let all = files(&b.ed).files()[&path].clone();
  folder(&mut b.ed).files.put(&path, all[..before + 40].to_vec());
  b.heal();
  all
}

/// What was cut comes back as a conflict copy.
fn copy_arrives(b: &mut Bench, all: Vec<u8>) {
  let copy = format!("log/{}/00000000 (1).jsonl", device(2));
  folder(&mut b.ed).files.put(&copy, all);
  b.ed.refresh().unwrap();
}

/// The gesture was written again meanwhile: it is there once.
#[test]
fn a_gesture_that_comes_back_in_a_copy_is_there_once() {
  // the lift of an eraser reads the log before anything can cut it
  for (name, gesture) in GESTURES.into_iter().filter(|g| g.0 != "erase") {
    for undone in [false, true] {
      let mut b = Bench::new();
      let mut plain = Bench::new();
      gesture(&mut plain);
      let before = shown(&plain.ed);
      end(&mut plain).unwrap();
      let after = shown(&plain.ed);
      gesture(&mut b);
      let all = stored_and_cut(&mut b, |b| assert!(end(b).is_err()));
      assert_eq!(shown(&b.ed), after, "{name}");
      if undone {
        assert!(b.ed.undo().unwrap());
        assert_eq!(shown(&b.ed), before, "{name}");
      }
      copy_arrives(&mut b, all);
      let wanted = if undone { &before } else { &after };
      let elsewhere = common::open(files(&b.ed), MemoryInstallation::new(device(50)));
      assert_eq!(&shown(&b.ed), wanted, "{name}, undone: {undone}");
      assert_eq!(&shown(&elsewhere), wanted, "{name}, undone: {undone}");
    }
  }
}

/// The marks of a highlighter over three lines of a PDF, on a new layer of its page.
#[test]
fn marks_that_come_back_in_a_copy_are_there_once() {
  let lines = vec!["n".repeat(40); 10];
  let pdf = testpdf::build(&[TestPage::a4(text_lines("F1", &lines, 100.0, 642.0, 10.0))]);
  let mut b = Bench::new();
  b.ed
    .insert_pdf(&pdf, Point::new(1000.0, 0.0), PdfInsert::default())
    .unwrap();
  b.ed.set_tool(Tool::Highlighter).unwrap();
  let all = Rect::new(-1e6, -1e6, 2e6, 2e6);
  for (asset, index) in b.ed.pdf_lines_wanted(all).unwrap() {
    let lines = oxnote_pdf::open(pdf.clone()).unwrap().lines(index).unwrap();
    b.ed.set_pdf_lines(asset, index, lines);
  }
  b.ed.set_style(InkStyle {
    width: 30.0,
    ..InkStyle::highlighter()
  });
  let before = b.strokes().len();
  let copy = stored_and_cut(&mut b, |b| {
    let path: Vec<Sample> = (0..=60)
      .map(|i| Sample::new(1110.0 + 2.5 * i as f32, 236.35, 8 * i))
      .collect();
    b.ed.pointer_down(PointerKind::Pen, path[0]).unwrap();
    b.ed.pointer_move(&path[1..]).unwrap();
    assert!(b.ed.pointer_up().is_err());
  });
  assert_eq!(b.strokes().len(), before + 3);
  copy_arrives(&mut b, copy);
  assert_eq!(b.strokes().len(), before + 3);
}

/// The press writes text whose last try failed: that reads the log, which ends the page.
#[test]
fn no_gesture_begins_on_a_page_that_ends_with_the_press() {
  for heal in [true, false] {
    let mut b = Bench::new();
    b.ed.set_tool(Tool::Text).unwrap();
    b.ed.text_click(BOX).unwrap();
    b.ed.text_insert("X").unwrap();
    folder(&mut b.ed).full = Some(Lands::Bytes(40));
    assert!(b.ed.refresh().is_err());
    meanwhile(&mut b, delete_page);
    if heal {
      folder(&mut b.ed).full = None;
    }
    let press = b.ed.pointer_down(PointerKind::Eraser, at(100.0, 400.0, 3000));
    assert!(press.is_err(), "heal: {heal}");
    assert!(!b.ed.has_pending_input() && b.ed.page_id().is_none());
    assert_eq!(b.ed.take_dropped(), Dropped { texts: 1, strokes: 0 });
  }
}

/// The write seemed to fail, but the other device saw what was drawn or typed and deleted it with its page or box.
#[test]
fn what_was_stored_after_all_is_not_told_as_lost() {
  type Act = fn(&mut Bench);
  let draws: Act = |b| assert!(draw(&mut b.ed, PointerKind::Pen, 300.0, 1000).is_err());
  let types: Act = |b| {
    b.ed.set_tool(Tool::Text).unwrap();
    b.ed.text_click(Point::new(400.0, 400.0)).unwrap();
    b.ed.text_insert("saved").unwrap();
    assert!(b.ed.text_blur().is_err());
  };
  let leaves: Act = |b| {
    b.ed.set_tool(Tool::Text).unwrap();
    b.ed.text_click(BOX).unwrap();
    b.ed.text_insert("saved").unwrap();
    assert!(b.ed.set_tool(Tool::Pen).is_err());
  };
  let types_on: Act = |b| {
    b.ed.set_tool(Tool::Text).unwrap();
    b.ed.text_click(BOX).unwrap();
    b.ed.text_insert("saved").unwrap();
    assert!(b.ed.text_blur().is_err());
    folder(&mut b.ed).full = Some(Lands::Nothing);
    b.ed.text_insert(" and more").unwrap();
  };
  fn clear_box(ed: &mut Ed) {
    ed.set_tool(Tool::Text).unwrap();
    ed.text_click(BOX).unwrap();
    ed.text_move(Motion::End, false).unwrap();
    ed.text_move(Motion::Home, true).unwrap();
    ed.text_backspace().unwrap();
  }
  let empties: Act = |b| {
    clear_box(&mut b.ed);
    assert!(b.ed.text_blur().is_err());
  };
  let empties_and_leaves: Act = |b| {
    clear_box(&mut b.ed);
    assert!(b.ed.set_tool(Tool::Pen).is_err());
  };
  let empties_then_types: Act = |b| {
    clear_box(&mut b.ed);
    assert!(b.ed.text_blur().is_err());
    folder(&mut b.ed).full = Some(Lands::Nothing);
    b.ed.text_insert("back").unwrap();
  };
  let told = |texts, strokes| Dropped { texts, strokes };
  type Delete = fn(&mut Ed);
  let cases: [(&str, Act, Delete, Lands, Dropped); 11] = [
    ("stroke", draws, delete_page, Lands::All, told(0, 0)),
    ("new text", types, delete_page, Lands::All, told(0, 0)),
    ("text that was left", leaves, delete_page, Lands::All, told(0, 0)),
    ("text, its box", leaves, delete_text, Lands::All, told(0, 0)),
    ("emptied text", empties, delete_page, Lands::All, told(0, 0)),
    (
      "emptied text, left",
      empties_and_leaves,
      delete_page,
      Lands::All,
      told(0, 0),
    ),
    (
      "emptied text, typed on",
      empties_then_types,
      delete_page,
      Lands::All,
      told(1, 0),
    ),
    ("more text", types_on, delete_page, Lands::All, told(1, 0)),
    ("stroke, not stored", draws, delete_page, Lands::Nothing, told(0, 1)),
    ("text, not stored", leaves, delete_page, Lands::Nothing, told(1, 0)),
    ("stroke, half stored", draws, delete_page, Lands::Half, told(0, 1)),
  ];
  let notices: [(&str, Delete); 3] = [
    ("refresh", |ed| assert!(ed.refresh().is_ok())),
    ("tick", |ed| ed.tick(100_000).unwrap()),
    ("page", |ed| {
      let _ = ed.open_page(PAGE);
    }),
  ];
  for (name, act, delete, lands, want) in cases {
    for (notice, look) in notices {
      let mut b = Bench::new();
      folder(&mut b.ed).full = Some(lands);
      act(&mut b);
      meanwhile(&mut b, delete);
      folder(&mut b.ed).full = None;
      look(&mut b.ed);
      b.ed.refresh().unwrap();
      assert!(!b.ed.has_pending_input(), "{name}, {notice}");
      assert_eq!(b.ed.take_dropped(), want, "{name}, {notice}");
    }
  }
}

#[test]
fn text_that_cannot_be_written_keeps_no_tool() {
  for full in [None, Some(Lands::Nothing), Some(Lands::Half), Some(Lands::All)] {
    // a new box, and one that is there
    for p in [Point::new(330.0, 200.0), BOX] {
      let mut b = Bench::new();
      let (before, there) = shown(&b.ed);
      b.ed.set_tool(Tool::Text).unwrap();
      b.ed.text_click(p).unwrap();
      b.ed.text_insert("draft ").unwrap();
      let typed = shown(&b.ed).1;
      match full {
        None => b.pause(),
        lands => folder(&mut b.ed).full = lands,
      }
      let what = format!("{full:?}");
      assert!(b.ed.set_tool(Tool::Pen).is_err(), "{what}");
      assert_eq!(b.ed.tool(), Tool::Pen, "{what}");
      assert!(b.ed.has_pending_input() && b.ed.text_caret().is_none(), "{what}");
      assert!(matches!(b.ed.text_insert("x"), Err(EditorError::NoText)), "{what}");
      assert_eq!(shown(&b.ed).1, typed, "{what}: still shown");

      let wave = wave(300.0, 5000);
      b.ed.pointer_down(PointerKind::Pen, wave[0]).unwrap();
      b.ed.pointer_move(&wave[1..]).unwrap();
      assert!(b.ed.wet().is_some(), "{what}");
      // where all of the text landed its next write finds it, and only the stroke fails
      assert!(b.ed.pointer_up().is_err(), "{what}");
      assert!(b.ed.has_waiting() && b.ed.wet().is_some(), "{what}");
      folder(&mut b.ed).full = None;
      b.resume();
      b.ed.tick(10_000).unwrap();
      b.ed.refresh().unwrap();
      assert!(!b.ed.has_pending_input(), "{what}");
      assert_eq!((b.strokes().len(), shown(&b.ed).1), (3, typed), "{what}");
      replays(&b.ed);
      assert_eq!(b.ed.undo_len(), 2, "{what}");
      assert!(b.ed.undo().unwrap());
      assert_eq!(b.strokes(), before, "{what}: the stroke came last");
      assert!(b.ed.undo().unwrap());
      assert_eq!(shown(&b.ed), (before, there), "{what}");
    }
  }
}

#[test]
fn a_click_goes_on_in_a_text_that_was_left() {
  let mut b = Bench::new();
  b.ed.set_tool(Tool::Text).unwrap();
  b.ed.text_click(BOX).unwrap();
  b.ed.text_insert("one ").unwrap();
  b.pause();
  assert!(b.ed.set_tool(Tool::Lasso).is_err());
  b.ed.set_tool(Tool::Text).unwrap();
  assert!(
    b.ed.text_click(Point::new(330.0, 200.0)).is_err(),
    "there is one text at a time"
  );
  assert!(b.ed.text_caret().is_none());
  b.ed.text_click(BOX).unwrap();
  b.ed.text_insert("two ").unwrap();
  b.heal();
  b.ed.text_blur().unwrap();
  assert_eq!(shown(&b.ed).1, ["sharedone two "]);
  replays(&b.ed);
}

/// Typed before the palm came, and stored with it.
#[test]
fn a_palm_takes_no_text_with_it() {
  let mut b = Bench::new();
  leave_text_in_pause(&mut b);
  let wave = wave(300.0, 1000);
  b.ed.pointer_down(PointerKind::Touch, wave[0]).unwrap();
  b.ed.pointer_move(&wave[1..]).unwrap();
  b.resume();
  b.ed.pointer_up().unwrap();
  assert_eq!(b.ed.undo_len(), 2);
  assert!(b.ed.retract_touch(1000.0).unwrap());
  assert_eq!((shown(&b.ed).1, b.ed.undo_len()), (vec!["sharedkeep".into()], 1));
  assert_eq!(b.strokes().len(), 2);
}

/// Whatever call stores them.
#[test]
fn text_that_waits_is_stored_before_the_stroke_after_it() {
  let calls: [fn(&mut Ed); 5] = [
    |ed| ed.set_tool(Tool::Eraser).unwrap(),
    |ed| ed.text_blur().unwrap(),
    |ed| ed.tick(10_000).unwrap(),
    |ed| _ = ed.refresh().unwrap(),
    |ed| ed.settle().unwrap(),
  ];
  for (i, call) in calls.iter().enumerate() {
    let mut b = Bench::new();
    leave_text_in_pause(&mut b);
    assert!(draw(&mut b.ed, PointerKind::Pen, 300.0, 1000).is_err());
    b.resume();
    call(&mut b.ed);
    assert_eq!((b.ed.undo_len(), b.ed.has_pending_input()), (2, false), "call {i}");
    assert!(b.ed.undo().unwrap());
    assert_eq!(
      (shown(&b.ed).1, b.strokes().len()),
      (vec!["sharedkeep".into()], 2),
      "call {i}"
    );
  }
}

/// Types into the text there is and goes on with the pen while edits are paused.
fn leave_text_in_pause(b: &mut Bench) {
  b.ed.set_tool(Tool::Text).unwrap();
  b.ed.text_click(BOX).unwrap();
  b.ed.text_insert("keep").unwrap();
  b.pause();
  assert!(b.ed.set_tool(Tool::Pen).is_err());
}

// ---- undo

/// A stroke, an erase that waits for strokes that are away, and another stroke.
fn gap() -> Bench {
  let mut b = Bench::new();
  draw(&mut b.ed, PointerKind::Pen, 100.0, 0).unwrap();
  erase_down(&mut b, PointerKind::Pen, 580.0);
  b.pause();
  assert!(b.ed.pointer_move(&[at(122.0, 660.0, 1010)]).is_err());
  b.ed.pointer_up().unwrap();
  b.take_away();
  b.resume();
  b.ed.refresh().unwrap();
  b.ed.set_tool(Tool::Pen).unwrap();
  draw(&mut b.ed, PointerKind::Pen, 200.0, 2000).unwrap();
  b
}

#[test]
fn many_undos_are_as_many_single_ones() {
  // stroke, erase, stroke
  let left = [
    vec![],
    vec![],
    vec![(100, 100), (100, 600), (100, 640)],
    THEIRS.map(|y| (100, y as i32)).to_vec(),
  ];
  for (n, left) in left.iter().enumerate().skip(1) {
    let mut one = gap();
    let mut many = gap();
    (0..n).for_each(|_| assert!(one.ed.undo().unwrap()));
    let batch = many.ed.undo_many(n + usize::from(n == 3)).unwrap();
    assert_eq!((batch.steps, batch.stopped_by_budget), (n, false));
    one.heal();
    many.heal();
    assert_eq!(one.strokes(), many.strokes());
    assert_eq!(one.ed.undo_len(), many.ed.undo_len());
    if n > 1 {
      assert_eq!(&many.strokes(), left);
    }
    replays(&many.ed);
  }
  // the frame is over after each step: the rest is asked for again
  let mut b = gap();
  for _ in 0..2 {
    let batch = b.ed.undo_many_budget(3, || 0).unwrap();
    assert_eq!((batch.steps, batch.stopped_by_budget), (1, true));
  }
  let batch = b.ed.undo_many_budget(1, || 0).unwrap();
  assert_eq!((batch.steps, batch.stopped_by_budget), (1, false));
  b.heal();
  assert_eq!(b.strokes(), left[3]);
}

#[test]
fn undo_takes_back_what_waits_while_nothing_can_be_stored() {
  for full in [None, Some(Lands::Nothing), Some(Lands::Half)] {
    let what = format!("{full:?}");
    let mut b = Bench::new();
    draw(&mut b.ed, PointerKind::Pen, 100.0, 0).unwrap();
    let before = shown(&b.ed);
    b.ed.set_tool(Tool::Text).unwrap();
    b.ed.text_click(BOX).unwrap();
    b.ed.text_insert("keep").unwrap();
    match full {
      None => b.pause(),
      lands => folder(&mut b.ed).full = lands,
    }
    assert!(b.ed.set_tool(Tool::Pen).is_err(), "{what}");
    assert!(draw(&mut b.ed, PointerKind::Pen, 300.0, 1000).is_err(), "{what}");
    assert!(b.ed.undoes_waiting(), "{what}");
    // first with the disk still full
    assert!(b.ed.undo().unwrap(), "{what}");
    assert!(b.ed.wet().is_none() && !b.ed.has_waiting(), "{what}");
    assert_eq!(shown(&b.ed).1, ["sharedkeep"], "{what}: only the stroke");
    assert!(b.ed.undo().unwrap(), "{what}");
    assert_eq!(b.ed.undo_len(), 1, "{what}");
    b.heal();
    assert_eq!(shown(&b.ed), before, "{what}");
    replays(&b.ed);
    // what is stored needs the store
    b.pause();
    assert!(
      !b.ed.undoes_waiting() && b.ed.undo().is_err_and(|e| is_pause(&e)),
      "{what}"
    );
    b.heal();
    assert!(b.ed.undo().unwrap());
    assert_eq!(b.strokes().len(), 2, "{what}");
  }
}

// ---- writes that fail

type Gesture = fn(&mut Bench);

/// A stroke on an empty page and one more, an erase over two layers, a move out of two layers.
const GESTURES: [(&str, Gesture); 4] = [
  ("first stroke", |b| {
    let wave = wave(300.0, 1000);
    b.ed.pointer_down(PointerKind::Pen, wave[0]).unwrap();
    b.ed.pointer_move(&wave[1..]).unwrap();
  }),
  ("stroke", |b| {
    draw(&mut b.ed, PointerKind::Pen, 100.0, 0).unwrap();
    let wave = wave(300.0, 1000);
    b.ed.pointer_down(PointerKind::Pen, wave[0]).unwrap();
    b.ed.pointer_move(&wave[1..]).unwrap();
  }),
  ("erase", |b| {
    draw(&mut b.ed, PointerKind::Pen, 605.0, 0).unwrap();
    erase_down(b, PointerKind::Pen, 580.0);
  }),
  ("move", |b| {
    draw(&mut b.ed, PointerKind::Pen, 500.0, 0).unwrap();
    b.ed.set_tool(Tool::Lasso).unwrap();
    let items = [500.0, 600.0, 640.0].map(|y| b.stroke_at(y).unwrap());
    b.ed.select(items.to_vec());
    b.ed.pointer_down(PointerKind::Pen, at(120.0, 601.0, 1000)).unwrap();
    b.ed.pointer_move(&[at(120.0, 401.0, 1010)]).unwrap();
  }),
];

/// How many strokes each layer has.
fn layers(ed: &Ed) -> Vec<usize> {
  let blocks = ed.page().unwrap().blocks;
  let inks = blocks.iter().filter_map(|b| match &b.content {
    BlockContent::Ink(ink) => Some(ink.strokes.len()),
    _ => None,
  });
  inks.collect()
}

fn end(b: &mut Bench) -> Result<(), EditorError> {
  let moved = match b.ed.erasing() {
    true => b.ed.pointer_move(&[at(122.0, 660.0, 1010)]),
    false => Ok(()),
  };
  moved.and(b.ed.pointer_up())
}

#[test]
fn a_gesture_whose_append_fails_waits_and_is_stored_once() {
  for (name, begin) in GESTURES {
    let mut plain = Bench::new();
    begin(&mut plain);
    let before = plain.strokes();
    end(&mut plain).unwrap();
    let (wanted, steps) = (plain.strokes(), plain.ed.undo_len());
    plain.ed.set_tool(Tool::Pen).unwrap();
    draw(&mut plain.ed, PointerKind::Pen, 200.0, 3000).unwrap();
    let next = layers(&plain.ed);
    for lands in [Lands::Nothing, Lands::Half, Lands::All] {
      // refreshes while the disk is full
      for refreshes in 0..3 {
        let what = format!("{name}, {lands:?}, {refreshes} refreshes");
        let mut b = Bench::new();
        begin(&mut b);
        folder(&mut b.ed).full = Some(lands);
        assert!(matches!(end(&mut b), Err(EditorError::Store(_))), "{what}");
        // the lift read the log again and found the erase
        let there = (name, lands) == ("erase", Lands::All);
        assert_eq!(b.ed.has_pending_input(), !there, "{what}: not lost");
        assert_eq!(b.ed.has_waiting(), !there, "{what}");
        assert_eq!(b.ed.wet().is_some(), name.contains("stroke"), "{what}: shown");
        assert_eq!(b.ed.drag_offset().is_some(), name == "move", "{what}: shown");
        for _ in 0..refreshes {
          b.ed.refresh().unwrap_or_else(|e| panic!("{what}: told twice: {e}"));
        }
        folder(&mut b.ed).full = None;
        b.ed.refresh().unwrap();
        assert!(!b.ed.has_pending_input(), "{what}");
        assert_eq!(b.strokes(), wanted, "{what}");
        assert_eq!(b.ed.undo_len(), steps, "{what}");
        replays(&b.ed);
        assert!(b.ed.undo().unwrap(), "{what}");
        assert_eq!(b.strokes(), before, "{what}: undone");
        assert!(b.ed.redo().unwrap(), "{what}");
        assert_eq!(b.strokes(), wanted, "{what}: done again");
        b.ed.set_tool(Tool::Pen).unwrap();
        draw(&mut b.ed, PointerKind::Pen, 200.0, 3000).unwrap();
        assert_eq!(layers(&b.ed), next, "{what}: where the next stroke goes");
        replays(&b.ed);
      }
    }
  }
}

/// Every place where the file can end: a write is cut between or within operations.
#[test]
fn a_write_cut_anywhere_is_completed() {
  let (name, begin) = GESTURES[3];
  let mut plain = Bench::new();
  begin(&mut plain);
  let before = plain.strokes();
  end(&mut plain).unwrap();
  let log = format!("log/{}/00000000.jsonl", device(2));
  let whole = files(&plain.ed).files()[&log].clone();
  let mut probe = Bench::new();
  begin(&mut probe);
  let start = files(&probe.ed).files()[&log].len();
  let lines = whole.iter().enumerate().skip(start).filter(|(_, c)| **c == b'\n');
  let ends: Vec<usize> = lines.map(|(i, _)| i + 1 - start).collect();
  assert!(ends.len() > 1, "{name}: more than one operation");
  for cut in ends.iter().flat_map(|n| [n - 1, *n, n + 1]) {
    let mut b = Bench::new();
    begin(&mut b);
    folder(&mut b.ed).full = Some(Lands::Bytes(cut));
    assert!(end(&mut b).is_err());
    folder(&mut b.ed).full = None;
    b.ed.refresh().unwrap();
    assert_eq!(b.strokes(), plain.strokes(), "cut at {cut} of {ends:?}");
    replays(&b.ed);
    assert_eq!(b.ed.undo_len(), plain.ed.undo_len());
    assert!(b.ed.undo().unwrap());
    assert_eq!(b.strokes(), before, "cut at {cut} of {ends:?}: undone");
  }
}

/// It waits in a pause, and its write fails once that is over: the new reason is told, once.
#[test]
fn each_reason_is_told_once() {
  let mut b = Bench::new();
  let wave = wave(300.0, 0);
  b.ed.pointer_down(PointerKind::Pen, wave[0]).unwrap();
  b.ed.pointer_move(&wave[1..]).unwrap();
  b.pause();
  assert!(b.ed.pointer_up().is_err_and(|e| is_pause(&e)));
  b.resume();
  folder(&mut b.ed).full = Some(Lands::Nothing);
  let why = b.ed.refresh().unwrap_err().to_string();
  assert!(why.contains("disk full"), "{why}");
  for _ in 0..3 {
    b.ed.refresh().unwrap();
    assert!(b.ed.has_pending_input() && b.ed.wet().is_some());
  }
  folder(&mut b.ed).full = None;
  assert!(b.ed.refresh().unwrap() > 0);
  assert!(!b.ed.has_pending_input());
  assert_eq!(b.strokes().len(), 3);
}

/// The eraser told of the pause, its lift finds the disk full.
#[test]
fn another_reason_at_the_lift_is_told() {
  let mut b = Bench::new();
  erase_down(&mut b, PointerKind::Pen, 580.0);
  b.pause();
  assert!(
    b.ed
      .pointer_move(&[at(122.0, 660.0, 1010)])
      .is_err_and(|e| is_pause(&e))
  );
  b.resume();
  folder(&mut b.ed).full = Some(Lands::Nothing);
  let why = b.ed.pointer_up().unwrap_err().to_string();
  assert!(why.contains("disk full"), "{why}");
  for _ in 0..3 {
    b.ed.refresh().unwrap();
  }
  assert!(b.ed.has_waiting());
}

#[test]
fn a_reason_is_told_once_for_text_too() {
  for left in [true, false] {
    let mut b = Bench::new();
    b.ed.set_tool(Tool::Text).unwrap();
    b.ed.text_click(BOX).unwrap();
    b.ed.text_insert("keep").unwrap();
    for _ in 0..2 {
      folder(&mut b.ed).full = Some(Lands::Nothing);
      // the call of the user, or the first refresh
      assert!(match left {
        true => b.ed.set_tool(Tool::Pen).is_err(),
        false => b.ed.refresh().is_err(),
      });
      for _ in 0..3 {
        b.ed.refresh().unwrap();
        assert!(b.ed.has_pending_input());
      }
      b.heal();
      assert!(!b.ed.has_pending_input());
      // and again the next time
      b.ed.set_tool(Tool::Text).unwrap();
      b.ed.text_click(BOX).unwrap();
      b.ed.text_insert("more").unwrap();
    }
  }
}

/// Ours in the folder, and how many of them end within a line.
fn own_segments(b: &Bench) -> (usize, usize) {
  let files = files(&b.ed);
  let mine = files.files().iter().filter(|(p, _)| p.contains(&device(2).to_string()));
  let mine: Vec<_> = mine.map(|(_, d)| d.last().is_some_and(|c| *c != b'\n')).collect();
  (mine.len(), mine.iter().filter(|torn| **torn).count())
}

/// So few bytes of the next append fit that no line gets whole.
fn nearly_full(b: &mut Bench, random: &mut Random) {
  folder(&mut b.ed).full = Some(Lands::Bytes(random.below(4) as usize));
}

fn operations(b: &Bench) -> u64 {
  b.ed.store().unwrap().op_count()
}

/// Each try is cut off somewhere, and the next one goes on behind that: with one thing or several that wait, at the
/// start of the log or behind other lines.
#[test]
fn tries_on_a_full_disk_leave_no_more_files() {
  type Act = fn(&mut Bench) -> Result<(), EditorError>;
  let acts: [(&str, Act); 6] = [
    ("first stroke", |b| draw(&mut b.ed, PointerKind::Pen, 300.0, 1000)),
    ("stroke", |b| draw(&mut b.ed, PointerKind::Pen, 300.0, 1000)),
    ("text, then a stroke", |b| {
      b.ed.set_tool(Tool::Text).unwrap();
      b.ed.text_click(BOX).unwrap();
      b.ed.text_insert("more").unwrap();
      let left = b.ed.set_tool(Tool::Pen);
      left.and(draw(&mut b.ed, PointerKind::Pen, 300.0, 1000))
    }),
    ("erase", |b| {
      erase_down(b, PointerKind::Pen, 580.0);
      end(b)
    }),
    ("move", |b| {
      drag_down(b, 600.0);
      b.ed.pointer_move(&[at(120.0, 401.0, 1010)]).unwrap();
      b.ed.pointer_up()
    }),
    ("text", |b| {
      b.ed.set_tool(Tool::Text).unwrap();
      b.ed.text_click(BOX).unwrap();
      b.ed.text_insert("more").unwrap();
      b.ed.set_tool(Tool::Pen)
    }),
  ];
  for (name, act) in acts {
    let start = || {
      let mut b = Bench::new();
      if name != "first stroke" {
        draw(&mut b.ed, PointerKind::Pen, 100.0, 0).unwrap();
      }
      b
    };
    let mut plain = start();
    act(&mut plain).unwrap();
    for seed in 0..4 {
      let what = format!("{name}, seed {seed}");
      let mut random = Random(seed);
      let mut b = start();
      nearly_full(&mut b, &mut random);
      assert!(act(&mut b).is_err(), "{what}");
      for _ in 0..50 {
        nearly_full(&mut b, &mut random);
        b.ed.refresh().unwrap();
        assert!(own_segments(&b).0 <= 1, "{what}");
      }
      b.heal();
      assert_eq!(own_segments(&b), (1, 0), "{what}");
      assert_eq!(shown(&b.ed), shown(&plain.ed), "{what}");
      assert_eq!(operations(&b), operations(&plain), "{what}");
      assert_eq!(b.ed.undo_len(), plain.ed.undo_len(), "{what}");
      replays(&b.ed);
      while plain.ed.undo_len() > 0 && b.ed.undo_len() > plain.ed.undo_len() - 1 {
        b.ed.undo().unwrap();
      }
      replays(&b.ed);
    }
  }
}

/// An undo that is refused is not tried again by itself, but by the user.
#[test]
fn undos_on_a_full_disk_leave_no_more_files() {
  for undo in [true, false] {
    for many in [1, 2] {
      let step = |ed: &mut Ed| match undo {
        true => ed.undo_many(many),
        false => ed.redo_many(many),
      };
      let start = || {
        let mut b = Bench::new();
        for i in 0..3u8 {
          draw(
            &mut b.ed,
            PointerKind::Pen,
            100.0 + 40.0 * f32::from(i),
            1000 * u32::from(i),
          )
          .unwrap();
        }
        if !undo {
          b.ed.undo_many(3).unwrap();
        }
        b
      };
      let mut plain = start();
      step(&mut plain.ed).unwrap();
      let mut random = Random(7);
      let mut b = start();
      let before = b.strokes();
      for i in 0..50 {
        nearly_full(&mut b, &mut random);
        assert!(step(&mut b.ed).is_err());
        assert_eq!(b.strokes(), before);
        if i % 3 == 0 {
          b.ed.refresh().unwrap();
        }
      }
      folder(&mut b.ed).full = None;
      assert_eq!(step(&mut b.ed).unwrap().steps, many);
      assert_eq!(own_segments(&b), (1, 0));
      assert_eq!(shown(&b.ed), shown(&plain.ed));
      assert_eq!(
        (b.ed.undo_len(), b.ed.redo_len()),
        (plain.ed.undo_len(), plain.ed.redo_len())
      );
      assert_eq!(operations(&b), operations(&plain));
      replays(&b.ed);
    }
  }
}

/// What is taken back or ends with its page while it waits leaves nothing.
#[test]
fn what_is_given_up_on_a_full_disk_is_not_written() {
  for deleted in [false, true] {
    let mut random = Random(3);
    let mut b = Bench::new();
    draw(&mut b.ed, PointerKind::Pen, 100.0, 0).unwrap();
    folder(&mut b.ed).full = Some(Lands::Bytes(40));
    assert!(draw(&mut b.ed, PointerKind::Pen, 300.0, 1000).is_err());
    for _ in 0..3 {
      nearly_full(&mut b, &mut random);
      b.ed.refresh().unwrap();
    }
    if deleted {
      let there = second(&b.ed);
      meanwhile(&mut b, delete_page);
      b.ed.refresh().unwrap();
      assert_eq!(b.ed.take_dropped().strokes, 1);
      b.ed.open_page(there).unwrap();
    } else {
      assert!(b.ed.undo().unwrap());
    }
    assert!(!b.ed.has_waiting());
    nearly_full(&mut b, &mut random);
    draw(&mut b.ed, PointerKind::Pen, 500.0, 2000).ok();
    for _ in 0..50 {
      nearly_full(&mut b, &mut random);
      b.ed.refresh().unwrap();
    }
    b.heal();
    assert_eq!(own_segments(&b), (1, 0), "deleted: {deleted}");
    let wanted: &[(i32, i32)] = match deleted {
      true => &[(100, 500)],
      false => &[(100, 100), (100, 500), (100, 600), (100, 640)],
    };
    assert_eq!(b.strokes(), wanted);
    replays(&b.ed);
  }
}

/// Others type into the box while a write of it is cut off: both stay, and undo takes back only what was typed here.
#[test]
fn text_that_is_stored_later_is_one_step_of_its_own() {
  let mut b = Bench::new();
  b.ed.set_tool(Tool::Text).unwrap();
  b.ed.text_click(BOX).unwrap();
  b.ed.text_insert(" mine").unwrap();
  folder(&mut b.ed).full = Some(Lands::Bytes(40));
  assert!(b.ed.set_tool(Tool::Pen).is_err());
  meanwhile(&mut b, |ed| {
    ed.text_click(BOX).unwrap();
    ed.text_set_caret(oxnote_editor::TextPos::new(0, 0), false).unwrap();
    ed.text_insert("theirs ").unwrap();
    ed.text_blur().unwrap();
  });
  b.ed.refresh().unwrap();
  b.heal();
  assert_eq!(shown(&b.ed).1, ["theirs shared mine"]);
  assert_eq!(own_segments(&b), (1, 0));
  replays(&b.ed);
  assert!(b.ed.undo().unwrap());
  assert_eq!(shown(&b.ed).1, ["theirs shared"]);
  assert_eq!(b.ed.undo_len(), 0);
}

/// The layer of a stroke that is cut off is deleted on another device: the stroke goes to a new one.
#[test]
fn a_stroke_whose_layer_is_deleted_meanwhile_is_written_anew() {
  let mut b = Bench::new();
  draw(&mut b.ed, PointerKind::Pen, 100.0, 0).unwrap();
  folder(&mut b.ed).full = Some(Lands::Bytes(40));
  assert!(draw(&mut b.ed, PointerKind::Pen, 300.0, 1000).is_err());
  meanwhile(&mut b, |ed| {
    let blocks = ed.page().unwrap().blocks;
    let ours = blocks.iter().find(|b| match &b.content {
      BlockContent::Ink(ink) => ink
        .strokes
        .first()
        .is_some_and(|s| s.points.first().unwrap().y + b.position.y < 200.0),
      _ => false,
    });
    ed.select(vec![Item::Block(ours.unwrap().id)]);
    ed.delete_selection().unwrap();
  });
  b.heal();
  assert_eq!(b.strokes(), [(100, 300), (100, 600), (100, 640)]);
  replays(&b.ed);
}

/// What was typed is deleted again before it could be stored.
#[test]
fn text_that_is_gone_again_is_not_written() {
  let mut b = Bench::new();
  let before = operations(&b);
  b.ed.set_tool(Tool::Text).unwrap();
  b.ed.text_click(BOX).unwrap();
  b.ed.text_insert("X").unwrap();
  folder(&mut b.ed).full = Some(Lands::Bytes(40));
  assert!(b.ed.refresh().is_err());
  b.ed.text_backspace().unwrap();
  b.heal();
  b.ed.text_blur().unwrap();
  assert_eq!((operations(&b), b.ed.undo_len()), (before, 0));
  b.ed.text_click(BOX).unwrap();
  b.ed.text_insert("Y").unwrap();
  b.ed.text_blur().unwrap();
  assert_eq!((operations(&b), b.ed.undo_len()), (before + 1, 1));
  assert_eq!(shown(&b.ed).1, ["sharedY"]);
  replays(&b.ed);
}

/// What was typed changes before it could be stored: only what is there then was ever written, as one step.
#[test]
fn text_that_changed_while_it_waited_brings_nothing_back() {
  for landed in [Lands::Nothing, Lands::All] {
    let mut b = Bench::new();
    b.ed.set_tool(Tool::Text).unwrap();
    b.ed.text_click(BOX).unwrap();
    b.ed.text_insert("X").unwrap();
    folder(&mut b.ed).full = Some(Lands::Bytes(40));
    assert!(b.ed.refresh().is_err());
    b.ed.text_backspace().unwrap();
    b.ed.text_insert("Y").unwrap();
    folder(&mut b.ed).full = Some(landed);
    b.ed.text_blur().ok();
    let elsewhere = common::open(files(&b.ed), MemoryInstallation::new(device(50)));
    assert_ne!(shown(&elsewhere).1, ["sharedX"]);
    b.heal();
    b.ed.text_blur().unwrap();
    assert_eq!(shown(&b.ed).1, ["sharedY"]);
    assert_eq!((b.ed.undo_len(), own_segments(&b)), (1, (1, 0)));
    b.ed.undo().unwrap();
    assert_eq!(shown(&b.ed).1, ["shared"]);
  }
}

/// An undo of several steps, or of a move over several layers, is cut off anywhere: nothing stays of the line.
#[test]
fn an_undo_cut_anywhere_leaves_no_line_behind() {
  for (moved, step) in [(false, 13), (true, 29)] {
    for cut in (0..3000).step_by(step) {
      let mut b = Bench::new();
      match moved {
        true => {
          GESTURES[3].1(&mut b);
          end(&mut b).unwrap();
        }
        false => (0..3u8).for_each(|i| {
          draw(
            &mut b.ed,
            PointerKind::Pen,
            100.0 + 50.0 * f32::from(i),
            1000 * u32::from(i),
          )
          .unwrap();
        }),
      }
      let left = b.ed.undo_len() - 2;
      folder(&mut b.ed).full = Some(Lands::Bytes(cut));
      let _ = b.ed.undo_many(2);
      b.heal();
      while b.ed.undo_len() > left {
        assert!(b.ed.undo().unwrap());
      }
      if own_segments(&b).1 > 0 {
        // it was refused, and all of it had arrived but the last line
        draw(&mut b.ed, PointerKind::Pen, 300.0, 9000).unwrap();
      }
      assert_eq!(own_segments(&b), (1, 0), "moved: {moved}, cut at {cut}");
      replays(&b.ed);
    }
  }
}

/// A sync client brings the log of a copy of this installation, in the place of our cut-off line or beside it, before
/// any single call of the refresh that would go on behind that.
#[test]
fn a_log_that_comes_while_ours_is_written_anew_is_kept() {
  for beside in ["", " (1)", "-failed"] {
    for call in 0.. {
      let mut b = Bench::new();
      let mut other = common::open(files(&b.ed), MemoryInstallation::new(device(2)));
      other.set_tool(Tool::Pen).unwrap();
      draw(&mut other, PointerKind::Pen, 200.0, 1000).unwrap();
      let log = |name: &str| format!("log/{}/00000000{name}.jsonl", device(2));
      let theirs = files(&other).files()[&log("")].clone();
      folder(&mut b.ed).full = Some(Lands::Bytes(40));
      assert!(draw(&mut b.ed, PointerKind::Pen, 300.0, 1000).is_err());
      // once ours is whole, this would take it away again
      let replaces = beside.is_empty();
      let delivery = move |there: Option<&Vec<u8>>| {
        let ours = replaces && there.is_some_and(|t| t.ends_with(b"\n"));
        (!ours).then(|| theirs.clone())
      };
      let mail = (call, log(beside), Rc::new(delivery) as _);
      folder(&mut b.ed).mail.get_mut().push(mail);
      folder(&mut b.ed).full = None;
      b.ed.refresh().unwrap();
      let came = folder(&mut b.ed).mail.get_mut().is_empty();
      folder(&mut b.ed).receive();
      b.ed.refresh().unwrap();
      b.ed.refresh().unwrap();
      let came = came && b.strokes().contains(&(100, 200));
      if !came {
        break;
      }
      let what = format!("{beside:?}, call {call}");
      assert!(!b.ed.has_waiting(), "{what}");
      assert_eq!(b.strokes(), [(100, 200), (100, 300), (100, 600), (100, 640)], "{what}");
      replays(&b.ed);
      assert!(files(&b.ed).files().contains_key(&log(beside)));
    }
  }
}

/// Two programs with one explicit device id: the line that arrived under the number of the failed one is not ours.
#[test]
fn a_line_of_another_writer_is_not_taken_for_ours() {
  let mut b = Bench::new();
  b.ed = Editor::new(Store::open(common::Folder::new(files(&b.ed)), device(2)).unwrap());
  b.ed.open_page(PAGE).unwrap();
  draw(&mut b.ed, PointerKind::Pen, 100.0, 0).unwrap();
  let mut other = Editor::new(Store::open(common::Folder::new(files(&b.ed)), device(2)).unwrap());
  other.open_page(PAGE).unwrap();
  draw(&mut other, PointerKind::Pen, 200.0, 1000).unwrap();
  folder(&mut b.ed).full = Some(Lands::Nothing);
  assert!(draw(&mut b.ed, PointerKind::Pen, 300.0, 1000).is_err());
  folder(&mut b.ed).files = files(&other).into();
  b.heal();
  assert_eq!(b.strokes().len(), 5);
}

/// The same with a file that cannot be read just when that is looked at.
#[test]
fn nothing_is_taken_for_ours_that_cannot_be_read() {
  for explicit in [true, false] {
    for call in 1..60 {
      let mut b = Bench::new();
      let me = MemoryInstallation::new(device(2));
      let open = |files: MemoryStorage| {
        let folder = common::Folder::new(files);
        let store = match explicit {
          true => Store::open(folder, device(2)),
          false => Store::open_as(folder, None, common::copy_of(&me)),
        };
        let mut ed = Editor::new(store.unwrap());
        ed.open_page(PAGE).unwrap();
        ed
      };
      b.ed = open(files(&b.ed));
      draw(&mut b.ed, PointerKind::Pen, 100.0, 0).unwrap();
      let mut other = open(files(&b.ed));
      draw(&mut other, PointerKind::Pen, 200.0, 1000).unwrap();
      folder(&mut b.ed).full = Some(Lands::Nothing);
      assert!(draw(&mut b.ed, PointerKind::Pen, 300.0, 1000).is_err());
      folder(&mut b.ed).files = files(&other).into();
      folder(&mut b.ed).full = None;
      folder(&mut b.ed).fail_in.set(call);
      let _ = b.ed.refresh();
      folder(&mut b.ed).fail_in.set(0);
      for _ in 0..3 {
        let _ = b.ed.refresh();
      }
      assert!(!b.ed.has_waiting());
      assert_eq!(b.strokes().len(), 5, "explicit: {explicit}, call {call}");
    }
  }
}

#[cfg(unix)]
#[test]
fn a_stroke_waits_for_a_folder_that_cannot_be_written() {
  use std::fs;
  use std::os::unix::fs::PermissionsExt;

  use oxnote_store::{FsStorage, Storage};

  let dir = tempfile_dir();
  let files = written(MemoryInstallation::new(device(1)));
  for (path, data) in files.files() {
    FsStorage::new(&dir).create_new(path, data).unwrap();
  }
  let log = dir.join("log");
  let mode = |m: u32| fs::set_permissions(&log, fs::Permissions::from_mode(m)).unwrap();
  let mut ed = Editor::new(Store::open(FsStorage::new(&dir), device(2)).unwrap());
  ed.open_page(PAGE).unwrap();
  let wave = wave(300.0, 0);
  ed.pointer_down(PointerKind::Pen, wave[0]).unwrap();
  ed.pointer_move(&wave[1..]).unwrap();
  let header = fs::read(dir.join(HEADER)).unwrap();
  fs::remove_file(dir.join(HEADER)).unwrap();
  assert!(ed.pointer_up().is_err_and(|e| is_pause(&e)));
  mode(0o555);
  let root = fs::write(log.join("probe"), b"").is_ok();
  fs::write(dir.join(HEADER), header).unwrap();
  if !root {
    assert!(ed.refresh().is_err_and(|e| !is_pause(&e)));
    ed.refresh().unwrap();
    assert!(ed.has_pending_input() && ed.wet().is_some());
  }
  mode(0o755);
  let _ = fs::remove_file(log.join("probe"));
  ed.refresh().unwrap();
  assert!(!ed.has_pending_input());
  let strokes = |ed: &Editor<FsStorage>| ed.index().page(PAGE).unwrap().counts.strokes;
  assert_eq!(strokes(&ed), 1);
  drop(ed);
  let again = Editor::new(Store::open(FsStorage::new(&dir), device(3)).unwrap());
  assert_eq!(strokes(&again), 1);
  fs::remove_dir_all(&dir).unwrap();
}

#[cfg(unix)]
fn tempfile_dir() -> std::path::PathBuf {
  let dir = std::env::temp_dir().join(format!("oxnote-held-{}", std::process::id()));
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  dir
}

// ---- random sequences

/// SplitMix64.
#[derive(Clone)]
struct Random(u64);

impl Random {
  fn next(&mut self) -> u64 {
    self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = self.0;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
  }
  fn below(&mut self, n: u64) -> u64 {
    self.next() % n
  }
}

#[derive(Clone, Copy, Debug)]
enum Do {
  Stroke(PointerKind, f32),
  /// From there to there, over what is in between.
  Erase(PointerKind, f32, f32),
  /// The stroke nearest to the first by so much.
  Drag(PointerKind, f32, f32),
  Text(f32),
  Tool(Tool),
  /// So many at once.
  Undo(usize),
  Redo(usize),
  /// The touch gesture before turns out to be a palm.
  Retract,
  /// A touch gesture, eraser or pen, that is found to be a palm while it moves.
  Cancel(bool, f32, f32),
}

/// How a sequence is disturbed.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
  /// Everything heals before each gesture that is about what is there.
  Often,
  /// The folder stays as it is until the user cannot go on; no log is away.
  Rarely,
  /// The same with a log that comes and goes.
  Gaps,
}

fn sequence(random: &mut Random, mode: Mode) -> Vec<Do> {
  // so that the layer of this device is there and stays the topmost one
  let mut out = vec![Do::Stroke(PointerKind::Pen, 340.0)];
  for _ in 0..12 {
    let kind = match random.below(3) {
      0 => PointerKind::Touch,
      _ => PointerKind::Pen,
    };
    let y = |r: &mut Random| 100.0 + 40.0 * r.below(14) as f32;
    let (from, to) = (y(random), y(random));
    let many = 1 + random.below(3) as usize;
    out.push(match random.below(16) {
      0..=3 => Do::Stroke(kind, from),
      4..=6 => Do::Erase(kind, from - 20.0, to + 20.0),
      7 | 8 => Do::Drag(kind, from, to + 7.0),
      9 | 10 => Do::Text(from),
      11 | 12 => Do::Undo(many),
      // what waits and is undone cannot be done again
      13 if mode == Mode::Often && random.below(3) > 0 => Do::Redo(many),
      13 => Do::Cancel(random.below(3) > 0, from - 20.0, to + 20.0),
      14 => Do::Tool([Tool::Pen, Tool::Eraser, Tool::Lasso, Tool::Text][random.below(4) as usize]),
      _ => Do::Retract,
    });
  }
  out
}

/// A run of a sequence, `trouble` making it hard.
struct Run {
  b: Bench,
  trouble: Option<Random>,
  mode: Mode,
  /// Several undos in one call.
  batched: bool,
  t: u32,
  /// When the last touch gesture began.
  touched: u32,
  /// The eraser still looks for strokes: it cannot hit one that is away.
  hitting: bool,
  /// The step before only added something.
  added: bool,
  /// Where the texts are.
  typed: Vec<f32>,
  /// The failures the user was told of since something waits.
  told: Vec<String>,
  /// The last gesture is a stroke that could not be stored: the undo steps at its end. One more, and it may be stored.
  held: Option<usize>,
  /// The log of a device that a sync client delivers, and the copies of ours.
  third: Vec<u8>,
  copies: usize,
}

impl Run {
  /// Between two events.
  fn trouble(&mut self) {
    let Some(random) = &mut self.trouble else { return };
    let away = self.mode != Mode::Rarely && !self.hitting;
    // which operation comes first in a write depends on the ids, and so what a part of it shows
    let parts = self.mode != Mode::Gaps;
    let b = &mut self.b;
    match random.below(16) {
      0 | 1 => b.pause(),
      2 | 3 => b.resume(),
      4 if parts => folder(&mut b.ed).full = Some([Lands::Nothing, Lands::Half, Lands::All][random.below(3) as usize]),
      5 if parts => folder(&mut b.ed).full = Some(Lands::Bytes(random.below(900) as usize)),
      4 | 5 => folder(&mut b.ed).full = Some([Lands::Nothing, Lands::All][random.below(2) as usize]),
      6 => folder(&mut b.ed).full = None,
      7 | 8 if away => b.take_away(),
      9 => b.come_back(),
      10..=12 => self.refresh(),
      13 | 14 => self.mail(),
      _ => {}
    }
  }

  /// A sync client brings a file before one of the next calls: the log of a third device by halves, whole or as it was
  /// before, or a copy of ours that lacks its end. None of it is seen on the page.
  fn mail(&mut self) {
    let Some(random) = &mut self.trouble else { return };
    let (soon, later) = (random.below(20) as usize, random.below(20) as usize);
    let (what, part) = (random.below(4), random.next() as usize);
    let own = |(p, _): &(&String, &Vec<u8>)| p.contains(&device(2).to_string()) && !p.contains('(');
    let ours = files(&self.b.ed);
    let folder = folder(&mut self.b.ed);
    let mut put = |calls: usize, path: String, data: Vec<u8>, older: bool| {
      let delivery = move |there: Option<&Vec<u8>>| {
        let grows = there.is_none_or(|t| t.len() < data.len());
        (older || grows).then(|| data.clone())
      };
      folder.mail.get_mut().push((calls, path, Rc::new(delivery)));
    };
    if what == 0 {
      if let Some((path, data)) = ours.files().iter().rfind(own) {
        self.copies += 1;
        let path = path.replace(".jsonl", &format!(" ({}).jsonl", self.copies));
        put(soon, path, data[..part % (data.len() + 1)].to_vec(), false);
      }
      return;
    }
    let path = format!("log/{}/00000000.jsonl", device(THIRD));
    let before = self.third.len();
    let n = 1 + self.third.iter().filter(|b| **b == b'\n').count();
    let line = format!(
      r#"{{"seq":{n},"clock":{},"time":0,"op":{{"type":"set_notebook","name":"{n}"}}}}"#,
      n * 7
    );
    self.third.extend(line.as_bytes());
    self.third.push(b'\n');
    let half = before + part % (self.third.len() - before);
    if what == 3 {
      put(soon, path.clone(), self.third[..before].to_vec(), true);
    } else {
      put(soon, path.clone(), self.third[..half].to_vec(), false);
    }
    put(soon + later, path, self.third.clone(), false);
  }

  /// Often in the mode for it: the strokes that an eraser went over in a pause are away when that is over.
  fn gap(&mut self, begin: bool) {
    let Some(random) = &mut self.trouble else { return };
    if self.mode != Mode::Gaps || random.below(3) == 0 {
      return;
    }
    if begin {
      return self.b.pause();
    }
    self.b.take_away();
    self.b.resume();
    folder(&mut self.b.ed).full = None;
    self.refresh();
  }

  /// Each reason why something waits is told, and by refreshes only once.
  fn refresh(&mut self) {
    if !self.b.ed.has_pending_input() {
      self.told.clear();
    }
    for again in [false, true] {
      let refreshed = self.b.ed.refresh();
      if refreshed.as_ref().is_err_and(is_pause) {
        return self.tell(refreshed.map(drop));
      }
      assert!(!again || refreshed.is_ok(), "told again: {refreshed:?}");
      let waits = self.b.ed.has_waiting() && !self.b.ed.in_gesture() && self.b.theirs.is_empty();
      let full = folder(&mut self.b.ed).full.is_some();
      self.tell(refreshed.map(drop));
      assert!(
        !(waits && full) || self.told.iter().any(|e| e.contains("disk full")),
        "not told, but: {:?}",
        self.told
      );
    }
  }

  fn tell(&mut self, result: Result<(), EditorError>) {
    if let Err(e) = result {
      self.told.push(e.to_string());
    }
  }

  fn calm(&mut self) {
    if self.trouble.is_some() {
      self.b.heal();
    }
  }

  fn time(&mut self) -> u32 {
    self.t += 10;
    self.t
  }

  /// The user does it again if it is refused.
  fn insist(&mut self, mut f: impl FnMut(&mut Bench) -> Result<(), EditorError>) {
    if let Err(e) = f(&mut self.b) {
      self.tell(Err(e));
      self.calm();
      f(&mut self.b).unwrap();
    }
  }

  /// The tool changes at once, whatever becomes of the text.
  fn tool(&mut self, tool: Tool) {
    let result = self.b.ed.set_tool(tool);
    self.tell(result);
    assert_eq!(self.b.ed.tool(), tool);
  }

  fn down(&mut self, kind: PointerKind, x: f32, y: f32) {
    let t = self.time();
    if kind == PointerKind::Touch {
      self.touched = t;
    }
    let down = self.b.ed.pointer_down(kind, at(x, y, t));
    let refused = down.is_err();
    self.tell(down);
    // the eraser is down all the same and goes on
    if refused && !self.b.ed.in_gesture() {
      self.calm();
      self.b.ed.pointer_down(kind, at(x, y, t)).unwrap();
    }
  }

  fn go(&mut self, samples: &[(f32, f32)]) {
    let samples: Vec<Sample> = samples.iter().map(|(x, y)| at(*x, *y, self.time())).collect();
    let result = self.b.ed.pointer_move(&samples);
    self.tell(result);
    self.trouble();
  }

  fn up(&mut self) {
    let result = self.b.ed.pointer_up();
    self.tell(result);
  }

  fn erase(&mut self, kind: PointerKind, from: f32, to: f32) {
    self.tool(Tool::Eraser);
    self.hitting = true;
    self.down(kind, 122.0, from);
    self.trouble();
    self.gap(true);
    let step = |i: usize| (122.0, from + (to - from) * i as f32 / 6.0);
    for i in [1, 3, 5] {
      self.hitting = i < 5;
      self.go(&[step(i), step(i + 1)]);
    }
    self.gap(false);
  }

  /// What has to be as in a run without trouble before `what`.
  fn prepare(&mut self, what: Do) {
    let adds = matches!(what, Do::Stroke(..) | Do::Text(_) | Do::Tool(_));
    let calm = match self.mode {
      // what is away cannot be hit, and an erase or a move that waits for it comes after what is done meanwhile
      Mode::Often => !(adds && self.added),
      // a stroke that waits cannot be hit, nor one that is away
      _ => {
        let hits = matches!(what, Do::Erase(..) | Do::Drag(..) | Do::Cancel(true, ..));
        hits && (self.b.ed.has_waiting() || !self.b.theirs.is_empty())
      }
    };
    self.added = adds;
    if calm {
      self.calm();
    }
  }

  fn undo(&mut self, n: usize) {
    if self.trouble.is_some() {
      // as the hosts do first: what was typed is due to be written
      let ticked = self.b.ed.tick(100_000 * i64::from(self.t + 1));
      self.tell(ticked);
    }
    // else a refused one may be done all the same, or half
    let full = &mut folder(&mut self.b.ed).full;
    *full = full.map(|_| Lands::Nothing);
    let (paused, well) = (
      !files(&self.b.ed).files().contains_key(HEADER),
      folder(&mut self.b.ed).full.is_none(),
    );
    let well = well && !paused;
    let mut left = n;
    while left > 0 {
      let done = match (self.batched, well) {
        (false, _) => self.b.ed.undo().map(|_| left - 1),
        (true, true) => self.b.ed.undo_many(left).map(|_| 0),
        // which of them is refused tells only one that ends after each
        (true, false) => self
          .b
          .ed
          .undo_many_budget(left, || 0)
          .map(|batch| match batch.stopped_by_budget {
            true => left - batch.steps,
            false => left - 1,
          }),
      };
      left = done.unwrap_or_else(|e| {
        assert!(
          !(self.held.is_some() && paused) || left < n,
          "a stroke that waits is not undone: {e}"
        );
        self.tell(Err(e));
        self.calm();
        left
      });
    }
  }

  fn act(&mut self, what: Do) {
    self.prepare(what);
    let held = std::mem::take(&mut self.held);
    self.held = held.filter(|steps| matches!(what, Do::Undo(_)) && *steps == self.b.ed.undo_len());
    let steps = self.b.ed.undo_len();
    match what {
      Do::Stroke(kind, y) => {
        self.tool(Tool::Pen);
        self.trouble();
        let wave = wave(y, 0);
        self.down(kind, wave[0].x, wave[0].y);
        self.trouble();
        self.go(&wave[1..].iter().map(|s| (s.x, s.y)).collect::<Vec<_>>());
        self.up();
        let held = self.b.ed.has_waiting() && self.b.theirs.is_empty();
        self.held = (held && self.b.ed.undo_len() == steps).then_some(steps);
      }
      Do::Erase(kind, from, to) => {
        self.erase(kind, from, to);
        self.up();
      }
      Do::Drag(kind, y, to) => {
        self.tool(Tool::Lasso);
        let Some(item) = self.b.stroke_at(y) else { return };
        self.b.ed.select(vec![item]);
        let from = self.b.ed.selection_bounds().unwrap().unwrap();
        let from = from.origin.y + from.size.height / 2.0;
        self.down(kind, 120.0, from);
        self.trouble();
        self.go(&[(125.0, from + to - y)]);
        self.up();
      }
      Do::Text(y) => {
        let p = match y < 260.0 {
          true => BOX,
          false => Point::new(BOX.x + 300.0, y),
        };
        // typing on in a text that waits makes one step of both
        if self.typed.contains(&p.y) {
          self.calm();
        }
        self.typed.push(p.y);
        self.insist(|b| {
          b.ed.set_tool(Tool::Text)?;
          b.ed.text_click(p)
        });
        self.trouble();
        self.b.ed.text_insert(&format!("at {y} ")).unwrap();
        self.trouble();
        self.tool(Tool::Pen);
      }
      Do::Tool(tool) => self.tool(tool),
      Do::Undo(n) => {
        self.undo(n);
        self.held = None;
      }
      Do::Redo(n) => match self.batched {
        true => self.insist(|b| b.ed.redo_many(n).map(drop)),
        false => (0..n).for_each(|_| self.insist(|b| b.ed.redo().map(drop))),
      },
      Do::Retract => self.retract(),
      Do::Cancel(eraser, from, to) => {
        match eraser {
          true => self.erase(PointerKind::Touch, from, to),
          false => {
            self.tool(Tool::Pen);
            self.down(PointerKind::Touch, 100.0, from);
            self.go(&[(130.0, from), (150.0, from + 10.0)]);
          }
        }
        let result = self.b.ed.palm_cancel();
        self.tell(result);
      }
    }
    self.trouble();
    // a pen that comes just after the palm
    if matches!(
      what,
      Do::Stroke(PointerKind::Touch, _) | Do::Erase(PointerKind::Touch, ..) | Do::Drag(PointerKind::Touch, ..)
    ) && (what_y(what) as u32 / 40).is_multiple_of(3)
    {
      self.retract();
    }
    self.trouble();
  }

  fn retract(&mut self) {
    self.held = None;
    let since = f64::from(self.touched);
    if let Err(e) = self.b.ed.retract_touch(since) {
      self.tell(Err(e));
      self.calm();
      self.b.ed.retract_touch(since).unwrap();
    }
  }
}

fn what_y(what: Do) -> f32 {
  match what {
    Do::Stroke(_, y) | Do::Erase(_, y, _) | Do::Drag(_, y, _) => y,
    _ => 0.0,
  }
}

/// All there is to see, without the ids: they differ from run to run.
#[derive(PartialEq)]
struct State {
  /// In drawing order, each with its strokes in page coordinates.
  layers: Vec<Vec<Stroke>>,
  /// By their place.
  texts: Vec<(i32, i32, String)>,
  undo: usize,
  redo: usize,
}

impl std::fmt::Debug for State {
  fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
    let first = |s: &Stroke| s.points.first().map(|p| (p.x, p.y));
    let layers: Vec<Vec<_>> = self
      .layers
      .iter()
      .map(|l| l.iter().filter_map(first).collect())
      .collect();
    write!(f, "{layers:?} {:?}, {} undo, {} redo", self.texts, self.undo, self.redo)
  }
}

fn state(ed: &Ed) -> State {
  let (mut layers, mut texts) = (Vec::new(), Vec::new());
  for b in ed.page().unwrap().blocks {
    match b.content {
      BlockContent::Ink(ink) if !ink.strokes.is_empty() => {
        let on_page = |mut s: Stroke| {
          s.id = StrokeId(NOTEBOOK.0);
          s.points.translate(b.position.x, b.position.y);
          s
        };
        layers.push(ink.strokes.into_iter().map(on_page).collect());
      }
      BlockContent::Text(t) => texts.push((b.position.x as i32, b.position.y as i32, t.plain_text())),
      _ => {}
    }
  }
  texts.sort();
  State {
    layers,
    texts,
    undo: ed.undo_len(),
    redo: ed.redo_len(),
  }
}

fn run(sequence: &[Do], start: &MemoryStorage, trouble: Option<Random>, mode: Mode, batched: bool) -> Vec<State> {
  let mut b = Bench::new();
  b.ed = common::open(start.clone(), MemoryInstallation::new(device(2)));
  b.header = start.files()[HEADER].clone();
  let mut run = Run {
    b,
    trouble: None,
    mode,
    batched,
    t: 0,
    touched: 0,
    hitting: false,
    added: true,
    typed: Vec::new(),
    told: Vec::new(),
    held: None,
    third: Vec::new(),
    copies: 0,
  };
  let mut out = Vec::new();
  for (i, what) in sequence.iter().enumerate() {
    run.act(*what);
    if i == 0 {
      run.trouble = trouble.clone();
    }
    match mode {
      Mode::Often if i % 3 > 0 => {
        run.calm();
        assert!(!run.b.ed.has_pending_input());
        out.push(state(&run.b.ed));
      }
      Mode::Gaps => out.push(state(&run.b.ed)),
      _ => {}
    }
  }
  run.calm();
  replays(&run.b.ed);
  assert_eq!(run.b.ed.store().unwrap().notebook_id(), NOTEBOOK);
  out.push(state(&run.b.ed));
  while run.b.ed.undo().unwrap() {
    out.push(state(&run.b.ed));
  }
  replays(&run.b.ed);
  if mode == Mode::Rarely {
    out.iter_mut().for_each(|s| s.redo = 0);
  }
  out
}

/// `OXNOTE_HELD_SEED`: one seed, or a range `from..to`.
fn seeds(count: u64) -> std::ops::Range<u64> {
  match std::env::var("OXNOTE_HELD_SEED") {
    Ok(seeds) => {
      let (from, to) = seeds.split_once("..").unwrap_or((&seeds, ""));
      let from: u64 = from.parse().unwrap();
      from..to.parse().unwrap_or(from + 1)
    }
    Err(_) => 0..count,
  }
}

fn compare(mode: Mode, count: u64) {
  let start = files(&Bench::new().ed);
  for seed in seeds(count) {
    let sequence = sequence(&mut Random(seed), mode);
    let attempt = |trouble: Option<Random>, batched| {
      let run = std::panic::catch_unwind(|| run(&sequence, &start, trouble.clone(), mode, batched));
      run.unwrap_or_else(|_| panic!("{mode:?} seed {seed}: {sequence:?}"))
    };
    let trouble = Some(Random(!seed));
    let (a, b) = match mode {
      Mode::Gaps => (attempt(trouble.clone(), false), attempt(trouble, true)),
      _ => (attempt(None, false), attempt(trouble, seed % 2 == 0)),
    };
    let same = a.iter().zip(&b).take_while(|(a, b)| a == b).count();
    assert!(
      a.get(same) == b.get(same),
      "{mode:?} seed {seed}, state {same} after {sequence:?}:\n{:?}\n{:?}",
      a.get(same),
      b.get(same)
    );
  }
}

/// The same sequence with and without pauses, failing writes and logs that come and go ends the same after each
/// gesture, and so does each undo.
#[test]
fn trouble_changes_nothing_in_the_end() {
  compare(Mode::Often, 300);
}

/// The same with several things that wait for each other.
#[test]
fn what_waits_long_ends_the_same() {
  compare(Mode::Rarely, 300);
}

/// Several undos in one call are as many single ones, whatever waits between the steps.
#[test]
fn many_undos_are_single_ones_whatever_waits() {
  compare(Mode::Gaps, 200);
}

/// Another device deletes the page while things wait, and anything may notice it: each stroke and text is in the log or
/// told, once.
#[test]
fn nothing_is_lost_without_being_told() {
  let start = files(&Bench::new().ed);
  for seed in seeds(300) {
    let mut random = Random(seed);
    let mut b = Bench::new();
    b.ed = common::open(start.clone(), MemoryInstallation::new(device(2)));
    b.header = start.files()[HEADER].clone();
    let (mut strokes, mut texts) = (0, Vec::new());
    let mut told = Dropped::default();
    let deleted = 3 + random.below(10);
    let mut steps = Vec::new();
    for i in 0..20u32 {
      if u64::from(i) == deleted {
        // it comes by halves, before any of the next calls
        let (log, all) = done_elsewhere(&b, delete_page);
        let half = all[..random.below(all.len() as u64) as usize].to_vec();
        let soon = random.below(40) as usize;
        for (calls, data) in [(soon, half), (soon + random.below(40) as usize, all)] {
          let mail = (
            calls,
            log.clone(),
            Rc::new(move |_: Option<&Vec<u8>>| Some(data.clone())) as _,
          );
          folder(&mut b.ed).mail.get_mut().push(mail);
        }
      }
      let (what, t) = (random.below(12), 1000 * (i + 1));
      steps.push(what);
      match what {
        0..=2 => {
          b.ed.set_tool(Tool::Pen).ok();
          let wave = wave(100.0 + 20.0 * i as f32, t);
          let down = b.ed.pointer_down(PointerKind::Pen, wave[0]);
          strokes += usize::from(down.is_ok() && b.ed.in_gesture());
          b.ed.pointer_move(&wave[1..]).unwrap();
          match random.below(4) {
            0 => b.pause(),
            1 => b.resume(),
            _ => {}
          }
          if random.below(4) > 0 {
            b.ed.pointer_up().ok();
          }
        }
        3 | 4 => {
          b.ed.set_tool(Tool::Text).ok();
          let place = Point::new(400.0, 100.0 + 40.0 * i as f32);
          let text = format!("text {i}.");
          if b.ed.text_click(place).is_ok() && b.ed.text_insert(&text).is_ok() {
            texts.push(text);
          }
        }
        5 => b.pause(),
        6 => b.resume(),
        7 => {
          let some = Lands::Bytes(random.below(900) as usize);
          folder(&mut b.ed).full = Some([Lands::Nothing, some, Lands::All][random.below(3) as usize]);
        }
        8 => folder(&mut b.ed).full = None,
        9 => drop(b.ed.tick(10_000 * i64::from(i))),
        10 => {
          let page = [PAGE, second(&b.ed)][random.below(2) as usize];
          b.ed.open_page(page).ok();
        }
        _ => drop(b.ed.refresh()),
      }
      if random.below(3) == 0 {
        let more = b.ed.take_dropped();
        (told.texts, told.strokes) = (told.texts + more.texts, told.strokes + more.strokes);
      }
    }
    b.ed.pointer_up().ok();
    b.heal();
    b.ed.text_blur().unwrap();
    assert!(!b.ed.has_pending_input());
    let more = b.ed.take_dropped();
    (told.texts, told.strokes) = (told.texts + more.texts, told.strokes + more.strokes);
    // as if the page were still there
    let mut kept = files(&b.ed);
    kept.delete(&format!("log/{}/00000000.jsonl", device(3)));
    let there = Store::open(kept, device(50)).unwrap().notebook();
    let blocks = || there.pages().flat_map(|p| &p.blocks);
    let ink = blocks().filter_map(|b| match &b.content {
      BlockContent::Ink(ink) => Some(ink.strokes.len()),
      _ => None,
    });
    let stored = ink.sum::<usize>() - THEIRS.len();
    let shown = common::texts(&there);
    let kept = texts.iter().filter(|t| shown.contains(t)).count();
    let (drawn, typed) = (strokes, texts.len());
    let all = Dropped {
      texts: kept + told.texts,
      strokes: stored + told.strokes,
    };
    assert_eq!(
      all,
      Dropped {
        texts: typed,
        strokes: drawn
      },
      "seed {seed}: {steps:?}, told {told:?}"
    );
  }
}

/// What a host compares to know that text was added since it asked whether unsaved work may be lost: also once the text
/// box was left and has no caret.
#[test]
fn every_change_to_text_is_counted_also_after_its_box_was_left() {
  let mut b = Bench::new();
  b.ed.set_tool(Tool::Text).unwrap();
  b.ed.text_click(BOX).unwrap();
  assert_eq!(b.ed.text_edits(), 0, "nothing typed");
  b.ed.text_insert("earlier").unwrap();
  b.pause();
  type Change = fn(&mut Ed);
  let changes: [(&str, Change); 9] = [
    ("typing", |ed| ed.text_insert("a").unwrap()),
    ("a new paragraph", |ed| ed.text_enter().unwrap()),
    ("backspace", |ed| ed.text_backspace().unwrap()),
    ("delete", |ed| ed.text_delete().unwrap()),
    ("paste", |ed| ed.text_paste("b c").unwrap()),
    ("bold", |ed| ed.text_toggle_bold().unwrap()),
    ("italic", |ed| ed.text_toggle_italic().unwrap()),
    ("cut", |ed| {
      ed.text_move(Motion::Home, true).unwrap();
      assert!(ed.text_cut().unwrap().is_some());
    }),
    ("typing over nothing", |ed| ed.text_insert("d").unwrap()),
  ];
  for (what, change) in changes {
    let typed = b.ed.text_edits();
    assert!(b.ed.set_tool(Tool::Pen).is_err() && b.ed.text_caret().is_none());
    let asked = b.ed.text_edits();
    assert_eq!(asked, typed, "{what}: the box before it was left");
    b.ed.set_tool(Tool::Text).unwrap();
    b.ed.text_click(BOX).unwrap();
    b.ed.text_move(Motion::End, false).unwrap();
    assert_eq!(b.ed.text_edits(), asked, "{what}: only opened again");
    change(&mut b.ed);
    assert!(b.ed.set_tool(Tool::Pen).is_err() && b.ed.text_caret().is_none());
    assert!(b.ed.text_edits() > asked, "{what}");
  }
  let edits = b.ed.text_edits();
  assert!(b.ed.text_insert("x").is_err());
  assert_eq!(b.ed.text_edits(), edits, "not accepted");
  b.resume();
  b.ed.refresh().unwrap();
  assert!(!b.ed.has_pending_input());
  assert_eq!(b.ed.text_edits(), edits, "written");
}
