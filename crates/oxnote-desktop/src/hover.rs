//! The hovering pointer whose tip the canvas shows. The app says what each pointer would do; whoever sees the pointer
//! (the GPUI window, on Windows the canvas window procedure) says where it is; the host draws [`Hover::preview`].

use std::cell::{Cell, OnceCell, RefCell};
use std::time::{Duration, Instant};

use oxnote_canvas::{Preview, TipLook, TipPace, View};
use oxnote_core::Point;
use oxnote_editor::{Editor, InkStyle, PointerKind, Tip, Tool};
use oxnote_store::Storage;

use crate::tip_cursor::Way;

/// A pen in range that sent nothing for this long may have left without a word: the mouse can take over.
const PEN_QUIET: Duration = Duration::from_millis(200);
/// Pixels the mouse is away from such a pen when it moved by itself: Windows also repeats the cursor's place, where the
/// pen left it, as a mouse move.
const MOUSE_MOVED: f32 = 3.0;

/// The tip of each pointer where it would do something on the page.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Tips {
  pub pen: Option<Tip>,
  /// The pen with its side button or eraser end.
  pub eraser: Option<Tip>,
  pub mouse: Option<Tip>,
}

/// What `editor` takes from the pointers now with `tool` selected: their tips, and the style of the wet ink that the
/// window procedure draws for a pen before the editor has seen the stroke. Nothing where it would refuse the touch.
pub fn taken<S: Storage, C: Storage>(editor: Option<&Editor<S, C>>, tool: Option<Tool>) -> (Tips, Option<InkStyle>) {
  let Some(editor) = editor.filter(|e| e.store().is_none_or(|s| s.pause_reason().is_none())) else {
    return Default::default();
  };
  let tip = |kind| editor.hover_tip(kind, tool);
  let tips = Tips {
    pen: tip(PointerKind::Pen),
    eraser: tip(PointerKind::Eraser),
    mouse: tip(PointerKind::Mouse),
  };
  let wet = match tips.pen {
    Some(Tip::Ink { tool, .. }) => Some(editor.style(tool)),
    _ => None,
  };
  (tips, wet)
}

#[derive(Default)]
pub struct Hover {
  pub title: Cell<bool>,
  tips: Cell<Tips>,
  at: Cell<Option<(PointerKind, (f32, f32))>>,
  /// The window lost the focus. Not "has it": some window managers never say that it came.
  inactive: Cell<bool>,
  /// The last sample of the pen the window procedure saw.
  pen_at: Cell<Option<Instant>>,
  /// The last time the window procedure saw a pointer hover: its frames are not the app's.
  moved: Cell<Option<Instant>>,
  pace: Cell<TipPace>,
  /// Who shows the tip, and the view last painted: how large the cursor has to be.
  way: Cell<Way>,
  view: Cell<Option<View>>,
  /// Show the tip however slow the frames are: tests run on a software GPU.
  unpaced: Cell<bool>,
  /// The frame being drawn began here, before its host drew the canvas.
  began: Cell<Option<Instant>>,
  epoch: OnceCell<Instant>,
}

/// When to draw a hover frame that the screen lacks.
#[cfg_attr(not(windows), allow(dead_code, reason = "drawn by the Windows host"))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Next {
  Draw,
  /// The display shows no other frame before that: ask again then, for a pointer that has stopped by now.
  After(Duration),
  /// A newer sample waits, which asks again.
  Newer,
}

#[cfg_attr(
  not(windows),
  allow(dead_code, reason = "the Windows host sees mouse and pen itself")
)]
impl Hover {
  pub fn set_tips(&self, tips: Tips) {
    self.tips.set(tips);
  }

  pub fn set_way(&self, way: Way) {
    self.way.set(way);
  }

  pub fn set_view(&self, view: View) {
    self.view.set(Some(view));
  }

  /// The pen went out of range.
  pub fn pen_left(&self) {
    let mut way = self.way.get();
    way.pen_left();
    self.way.set(way);
  }

  /// Whether to ask the system if it shows the cursor under the pen; see [`Way::answer`].
  pub fn asks(&self) -> bool {
    !self.by_mouse() && self.look().is_some() && self.way.get().asks()
  }

  /// How long to wait before asking the system again for a stationary hovering pen; `None` at rest or once settled.
  pub fn ask_wait(&self, now: Instant) -> Option<Duration> {
    self.asks().then(|| self.way.get().ask_wait(now)).flatten()
  }

  fn stop_pen_watch(&self) {
    let mut way = self.way.get();
    way.pen_stopped();
    self.way.set(way);
  }

  pub fn answer(&self, shows: bool, now: Instant) -> Option<bool> {
    let mut way = self.way.get();
    let settled = way.answer(shows, now);
    self.way.set(way);
    settled
  }

  /// The cursor to show for the hovering pointer, instead of [`Hover::preview`].
  pub fn look(&self) -> Option<TipLook> {
    if !self.way.get().cursor(!self.by_mouse()) {
      return None;
    }
    TipLook::new(self.wanted()?.tip, &self.view.get()?)
  }

  /// A pointer hovers at these canvas pixels; `None` when it touched, left or is over something else.
  pub fn point(&self, at: Option<(PointerKind, (f32, f32))>) {
    self.at.set(at);
    if at.is_none() {
      self.stop_pen_watch();
    }
  }

  /// The window procedure saw a pen hover at these canvas pixels; `None` when it touched or left.
  pub fn pen(&self, at: Option<(PointerKind, (f32, f32))>, now: Instant) {
    self.at.set(at);
    self.pen_at.set(Some(now));
    self.moved.set(Some(now));
    if at.is_none() {
      self.stop_pen_watch();
    }
  }

  /// A finger touched: the mouse, which does not move with it, no longer shows where something is drawn. A pen in
  /// range stays, the finger may be the palm beside it.
  pub fn finger_down(&self) {
    if self.by_mouse() {
      self.at.set(None);
    }
  }

  /// Whether the window procedure saw no pointer hover for `calm`.
  pub fn rests(&self, calm: Duration, now: Instant) -> bool {
    self.moved.get().is_none_or(|t| now.duration_since(t) >= calm)
  }

  fn by_mouse(&self) -> bool {
    matches!(self.at.get(), Some((PointerKind::Mouse, _)))
  }

  /// When to draw [`Hover::preview`], which the frame on screen lacks: the last frame with a tip was `since` ago, the
  /// display shows one every `frame`, `more` says whether newer pen samples wait. A pen is drawn like its ink, the
  /// mouse, which may send a thousand moves a second, once per displayed frame.
  pub fn next(&self, frame: Duration, since: Option<Duration>, more: impl FnOnce() -> bool) -> Next {
    if self.preview().is_none() {
      return Next::Draw;
    }
    if self.by_mouse() {
      // a little early counts: a 125 Hz mouse moves 16 ms after the last frame, not 16.7, and the timer comes late
      return match since.and_then(|s| (frame * 9 / 10).checked_sub(s)) {
        Some(wait) if !wait.is_zero() => Next::After(wait),
        _ => Next::Draw,
      };
    }
    match crate::pen::draws_now(more(), since) {
      true => Next::Draw,
      false => Next::Newer,
    }
  }

  /// The mouse itself hovers at these canvas pixels; `None` when it was pressed or left. A hovering pen, which moves it
  /// along, goes first, unless it seems to be gone: its leave may have been missed.
  pub fn mouse(&self, at: Option<(f32, f32)>, now: Instant) {
    self.moved.set(Some(now));
    if let Some((PointerKind::Pen | PointerKind::Eraser, pen)) = self.at.get() {
      let quiet = self.pen_at.get().is_none_or(|t| now.duration_since(t) >= PEN_QUIET);
      let moved = at.is_none_or(|at| (at.0 - pen.0).hypot(at.1 - pen.1) > MOUSE_MOVED);
      if !(quiet && moved) {
        return;
      }
    }
    self.at.set(at.map(|at| (PointerKind::Mouse, at)));
  }

  pub fn set_active(&self, active: bool) {
    self.inactive.set(!active);
    if !active {
      self.stop_pen_watch();
    }
  }

  pub fn set_unpaced(&self) {
    self.unpaced.set(true);
  }

  /// The app started on a frame at this time; `None` once it is done with it.
  pub fn begins(&self, at: Option<Instant>) {
    self.began.set(at);
  }

  fn ms(&self, now: Instant) -> f64 {
    now.duration_since(*self.epoch.get_or_init(|| now)).as_secs_f64() * 1000.0
  }

  /// A frame was handed to the display at `now` after `took`, one more shows every `display`. A tip drawn by frames
  /// that take longer lags behind, which the system cursor never does: it is shown then.
  pub fn drawn(&self, took: Duration, display: Duration, now: Instant) {
    let took = self.began.take().map_or(took, |t| took.max(now.duration_since(t)));
    let mut pace = self.pace.get();
    pace.frame(
      self.ms(now),
      took.as_secs_f64() * 1000.0,
      display.as_secs_f64() * 1000.0,
    );
    self.pace.set(pace);
  }

  /// The pointer moves without its tip because frames were slow: draw one to see whether they still are.
  pub fn probe_due(&self, now: Instant) -> bool {
    !self.unpaced.get() && self.wanted().is_some() && self.look().is_none() && self.pace.get().probe_due(self.ms(now))
  }

  /// What the canvas should show now.
  pub fn preview(&self) -> Option<Preview> {
    self
      .wanted()
      .filter(|_| self.look().is_none() && (self.unpaced.get() || self.pace.get().keeps_up()))
  }

  fn wanted(&self) -> Option<Preview> {
    let (kind, (x, y)) = self.at.get().filter(|_| !self.inactive.get())?;
    let tips = self.tips.get();
    let tip = match kind {
      PointerKind::Pen => tips.pen,
      PointerKind::Eraser => tips.eraser,
      PointerKind::Mouse => tips.mouse,
      PointerKind::Touch => None,
    }?;
    Some(Preview {
      tip,
      at: Point::new(x, y),
    })
  }
}

/// Presents a canvas whose frame on screen is `stale`, once `draws` agrees. `draws` may ask Windows for waiting input,
/// which first runs messages sent by other threads, and those may paint or close the canvas: it is not borrowed then
/// and looked at again afterwards.
#[cfg_attr(not(windows), allow(dead_code, reason = "drawn by the Windows host"))]
pub fn show<S>(
  surface: &RefCell<Option<S>>,
  stale: impl Fn(&S) -> bool,
  draws: impl FnOnce() -> bool,
  present: impl FnOnce(&mut S),
) {
  let stale = || surface.try_borrow().is_ok_and(|s| s.as_ref().is_some_and(&stale));
  if stale()
    && draws()
    && stale()
    && let Ok(mut s) = surface.try_borrow_mut()
    && let Some(s) = s.as_mut()
  {
    present(s);
  }
}

/// Time between two frames of a display at `hz`; Windows says 0 or 1 where it does not know.
#[cfg_attr(not(windows), allow(dead_code, reason = "read by the Windows host"))]
pub fn frame_time(hz: u32) -> Duration {
  Duration::from_secs(1) / if hz > 1 { hz } else { 60 }
}

/// Whether `GetMessageExtraInfo` says that Windows made this mouse message from a pen or a finger.
#[cfg_attr(not(windows), allow(dead_code, reason = "read by the Windows host"))]
pub fn from_pen_or_touch(extra: isize) -> bool {
  extra as u32 & 0xffff_ff00 == 0xff51_5700
}

#[cfg(test)]
mod tests {
  use super::*;
  use oxnote_core::{InkTool, Notebook, NotebookId, SectionId};
  use oxnote_store::{MemoryStorage, Op, Store};
  use uuid::Uuid;

  fn hover() -> Hover {
    let hover = Hover::default();
    hover.set_tips(Tips {
      pen: Some(Tip::Lasso),
      eraser: Some(Tip::Eraser { radius: 4.0 }),
      mouse: None,
    });
    hover
  }

  /// The notebook is an import, is written by another process, or this device's own log cannot be read: a pen that
  /// touches draws no wet ink, as the editor will refuse the stroke (M18-3).
  #[test]
  fn wet_ink_only_where_the_editor_takes_the_stroke() {
    let device = Uuid::from_u128(1);
    let open = |folder| Editor::new(Store::open_with_cache(folder, MemoryStorage::new(), device).unwrap());
    let mut store = Store::create(MemoryStorage::new(), NotebookId::new(), device).unwrap();
    let op = Op::CreateSection {
      id: SectionId::new(),
      parent: None,
      pos: "a0".into(),
      name: "a".into(),
      color: None,
    };
    store.apply(vec![op], 1).unwrap();
    let folder = store.storage().clone();
    let mut writes = open(folder.clone());
    let (tips, wet) = taken(Some(&writes), Some(Tool::Pen));
    assert!(matches!(tips.pen, Some(Tip::Ink { .. })), "{tips:?}");
    assert_eq!(wet, Some(writes.style(InkTool::Pen)));
    let (tips, wet) = taken(Some(&writes), None);
    assert_eq!((tips.mouse, wet), (None, Some(writes.style(InkTool::Pen))), "the hand");
    writes.set_tool(Tool::Lasso).unwrap();
    let (tips, wet) = taken(Some(&writes), Some(Tool::Lasso));
    assert_eq!((tips.pen, wet), (Some(Tip::Lasso), None));

    let import: Editor<MemoryStorage, MemoryStorage> = Editor::without_store_owned(Notebook::new("n"));
    let elsewhere = Store::open_read_only(folder.clone(), None::<MemoryStorage>, device).unwrap();
    let mut away = folder;
    away.put(&format!("log/{device}/.00000001.jsonl.icloud"), b"bplist00".to_vec());
    for (what, editor) in [
      ("import", import),
      ("written elsewhere", Editor::new(elsewhere)),
      ("paused", open(away)),
    ] {
      let (tips, wet) = taken(Some(&editor), Some(Tool::Pen));
      assert_eq!((tips, wet), (Tips::default(), None), "{what}");
    }
    let none = None::<&Editor<MemoryStorage, MemoryStorage>>;
    assert_eq!(taken(none, Some(Tool::Pen)), (Tips::default(), None));
  }

  #[test]
  fn each_pointer_shows_its_own_tip_where_it_is() {
    let hover = hover();
    assert_eq!(hover.preview(), None, "no pointer yet");
    let at = (3.0, 4.0);
    let tip = |kind| {
      hover.point(Some((kind, at)));
      hover.preview().map(|p| (p.tip, p.at))
    };
    let p = Point::new(3.0, 4.0);
    assert_eq!(tip(PointerKind::Pen), Some((Tip::Lasso, p)));
    assert_eq!(tip(PointerKind::Eraser), Some((Tip::Eraser { radius: 4.0 }, p)));
    assert_eq!(tip(PointerKind::Mouse), None);
    assert_eq!(tip(PointerKind::Touch), None);
  }

  #[test]
  fn a_pointer_the_window_procedure_sees_is_no_pause() {
    let (hover, now, calm) = (hover(), Instant::now(), Duration::from_millis(100));
    assert!(hover.rests(calm, now), "none came yet");
    hover.pen(Some((PointerKind::Pen, (3.0, 4.0))), now);
    assert!(!hover.rests(calm, now + calm / 2));
    assert!(hover.rests(calm, now + calm));
    hover.mouse(Some((9.0, 9.0)), now + calm);
    assert!(!hover.rests(calm, now + calm));
  }

  #[test]
  fn the_mouse_moved_along_by_a_pen_is_not_a_mouse() {
    assert!(from_pen_or_touch(0xff51_5702) && from_pen_or_touch(0xff51_5780_u32 as i32 as isize));
    assert!(!from_pen_or_touch(0));
    let hover = hover();
    hover.set_tips(Tips {
      pen: Some(Tip::Lasso),
      mouse: Some(Tip::Eraser { radius: 1.0 }),
      eraser: None,
    });
    let tip = |hover: &Hover| hover.preview().map(|p| p.tip);
    let now = Instant::now();
    hover.pen(Some((PointerKind::Pen, (3.0, 4.0))), now);
    hover.mouse(Some((3.0, 4.0)), now);
    hover.mouse(None, now);
    assert_eq!(tip(&hover), Some(Tip::Lasso));
    hover.pen(None, now);
    hover.mouse(Some((3.0, 4.0)), now);
    assert_eq!(tip(&hover), Some(Tip::Eraser { radius: 1.0 }));
    hover.mouse(None, now);
    assert_eq!(tip(&hover), None);
  }

  /// A mouse with a lasso, a pen with an eraser, and a pen that hovered at (50, 50) at the returned time.
  fn pen_and_mouse() -> (Hover, Instant) {
    let hover = Hover::default();
    hover.set_tips(Tips {
      pen: Some(Tip::Eraser { radius: 1.0 }),
      eraser: None,
      mouse: Some(Tip::Lasso),
    });
    let now = Instant::now();
    hover.pen(Some((PointerKind::Pen, (50.0, 50.0))), now);
    (hover, now)
  }

  #[test]
  fn a_missed_pen_leave_does_not_lock_out_the_mouse() {
    let ms = Duration::from_millis;
    let shown = |hover: &Hover| hover.preview().map(|p| (p.tip, p.at.x));
    let pen = Some((Tip::Eraser { radius: 1.0 }, 50.0));

    let (hover, t) = pen_and_mouse();
    hover.mouse(Some((90.0, 50.0)), t + ms(20));
    assert_eq!(shown(&hover), pen, "a pen in range sends more than that");
    hover.mouse(Some((51.0, 50.0)), t + ms(5000));
    assert_eq!(
      shown(&hover),
      pen,
      "Windows repeats the cursor's place under a resting pen"
    );
    hover.mouse(Some((58.0, 50.0)), t + ms(5000));
    assert_eq!(shown(&hover), Some((Tip::Lasso, 58.0)), "a mouse that moves takes over");
    hover.pen(Some((PointerKind::Pen, (50.0, 50.0))), t + ms(5001));
    assert_eq!(shown(&hover), pen, "until the pen is back");

    // pressed, or gone from the canvas
    let (hover, t) = pen_and_mouse();
    hover.mouse(None, t + ms(20));
    assert_eq!(shown(&hover), pen);
    hover.mouse(None, t + ms(5000));
    assert_eq!(shown(&hover), None);
  }

  #[test]
  fn a_finger_takes_the_tip_of_a_resting_mouse_but_not_of_the_pen() {
    let (hover, now) = pen_and_mouse();
    hover.finger_down();
    assert!(hover.preview().is_some(), "a palm beside the hovering pen");
    hover.pen(None, now);
    hover.mouse(Some((3.0, 4.0)), now);
    assert!(hover.preview().is_some());
    hover.finger_down();
    assert_eq!(hover.preview(), None);
  }

  /// Runs `moves` (ms, x) of the mouse on a display of `hz` where a frame takes `cost` ms; Windows timers come up to
  /// 16 ms late. The frames drawn: when, and where the tip was.
  fn mouse_frames(moves: &[(f64, f32)], hz: u32, cost: f64) -> Vec<(f64, f32)> {
    let hover = Hover::default();
    hover.set_tips(Tips {
      mouse: Some(Tip::Lasso),
      ..Tips::default()
    });
    let start = Instant::now();
    let mut frames: Vec<(f64, f32)> = Vec::new();
    let (mut now, mut timer) = (0.0f64, None::<f64>);
    let mut ask = |now: &mut f64, timer: &mut Option<f64>| {
      let x = hover.preview().unwrap().at.x;
      if frames.last().is_some_and(|f| f.1 == x) {
        return;
      }
      let since = frames.last().map(|f| Duration::from_secs_f64((*now - f.0) / 1000.0));
      match hover.next(frame_time(hz), since, || false) {
        Next::Draw => {
          frames.push((*now, x));
          *now += cost;
        }
        Next::After(wait) => *timer = Some(*now + wait.as_secs_f64() * 1000.0 + 16.0),
        Next::Newer => panic!("no pen here"),
      }
    };
    for &(at, x) in moves {
      while let Some(due) = timer.filter(|t| *t <= at) {
        timer = None;
        now = now.max(due);
        ask(&mut now, &mut timer);
      }
      now = now.max(at);
      hover.mouse(Some((x, 0.0)), start + Duration::from_secs_f64(now / 1000.0));
      ask(&mut now, &mut timer);
    }
    while let Some(due) = timer.take() {
      now = now.max(due);
      ask(&mut now, &mut timer);
    }
    frames
  }

  #[test]
  fn a_fast_mouse_draws_no_more_frames_than_the_display_shows() {
    // 1000 moves a second, for a second
    let moves: Vec<_> = (0..1000).map(|i| (f64::from(i), i as f32)).collect();
    for (hz, cost) in [(60, 0.3), (60, 1.2), (144, 1.2), (240, 0.3)] {
      let frames = mouse_frames(&moves, hz, cost);
      let n = frames.len();
      assert!(n <= hz as usize * 11 / 10 + 2, "{n} frames at {hz} Hz");
      assert!(n >= hz as usize * 3 / 4, "follows the mouse: {n} frames at {hz} Hz");
      assert_eq!(frames.last().unwrap().1, 999.0, "the last position");
      assert!(frames.last().unwrap().0 < 1050.0);
    }
    // an ordinary mouse, whose moves come just before each displayed frame
    let moves: Vec<_> = (0..125).map(|i| (f64::from(i) * 8.0, i as f32)).collect();
    let n = mouse_frames(&moves, 60, 0.3).len();
    assert!((58..=65).contains(&n), "{n} frames for 125 moves at 60 Hz");
    // slower than the display: each at once
    let slow: Vec<_> = (0..10).map(|i| (f64::from(i) * 20.0, i as f32)).collect();
    assert_eq!(mouse_frames(&slow, 60, 1.0), slow);
  }

  /// M19-1: a page of dense ink took so long to draw that the tip came far behind the pen, with no cursor.
  #[test]
  fn a_tip_that_lags_gives_way_to_the_system_cursor() {
    let ms = Duration::from_millis;
    let (hover, t) = pen_and_mouse();
    let display = frame_time(60);
    hover.drawn(ms(2), display, t);
    // the canvas was quick, the window around it was not
    for i in 1..=2 {
      hover.begins(Some(t + ms(i * 50)));
      hover.drawn(ms(2), display, t + ms(i * 50 + 30));
    }
    assert_eq!(hover.preview(), None);
    assert!(!hover.probe_due(t + ms(140)));
    let mut now = t;
    for i in 0..4 {
      now = t + ms(300 + i * 100);
      assert!(
        hover.preview().is_none() && hover.probe_due(now),
        "tries again while the pointer is there"
      );
      hover.drawn(ms(2), display, now);
    }
    assert!(hover.preview().is_some(), "fast again");

    hover.drawn(ms(40), display, now + ms(50));
    hover.drawn(ms(40), display, now + ms(100));
    assert_eq!(hover.preview(), None);
    hover.pen(None, now);
    assert!(!hover.probe_due(now + ms(5000)), "no pointer, no frames");
    hover.set_unpaced();
    hover.mouse(Some((3.0, 4.0)), now);
    assert!(hover.preview().is_some());
  }

  #[test]
  fn hiding_the_tip_never_waits() {
    let hover = Hover::default();
    assert_eq!(hover.next(frame_time(60), Some(Duration::ZERO), || true), Next::Draw);
    let (hover, _) = pen_and_mouse();
    assert_eq!(hover.next(frame_time(60), Some(Duration::ZERO), || true), Next::Newer);
    assert_eq!(
      hover.next(frame_time(60), Some(Duration::ZERO), || false),
      Next::Draw,
      "the pen's last sample is drawn at once"
    );
  }

  #[test]
  fn an_unknown_refresh_rate_counts_as_60_hz() {
    // Windows says 0 or 1 for "the hardware's default"
    assert_eq!([0, 1].map(frame_time), [frame_time(60); 2]);
    assert_eq!(frame_time(250), Duration::from_millis(4));
  }

  /// M18-3 review: asking for waiting input runs the window's other messages, which may draw or close the canvas.
  #[test]
  fn nothing_is_borrowed_while_other_messages_run() {
    let presented = Cell::new(0);
    let show = |canvas: &RefCell<Option<i32>>, meanwhile: &dyn Fn()| {
      let draws = || {
        meanwhile();
        true
      };
      show(
        canvas,
        |shown| *shown != 1,
        draws,
        |shown| {
          *shown = 1;
          presented.set(presented.get() + 1);
        },
      );
    };
    let canvas = RefCell::new(Some(0));
    show(&canvas, &|| {
      assert!(canvas.try_borrow_mut().is_ok(), "the canvas is borrowed")
    });
    assert_eq!((presented.get(), *canvas.borrow()), (1, Some(1)));
    show(&canvas, &|| panic!("nothing to draw, nothing to ask"));

    // painted meanwhile, or closed
    for now in [Some(1), None] {
      canvas.replace(Some(0));
      show(&canvas, &|| {
        canvas.replace(now);
      });
      assert_eq!((presented.get(), *canvas.borrow()), (1, now));
    }
  }

  #[test]
  fn a_tip_is_the_cursor_or_drawn_but_not_both() {
    let (hover, now) = pen_and_mouse();
    hover.set_way(Way::parse(None));
    assert!(hover.look().is_none() && hover.preview().is_some(), "size unknown yet");
    let mut view = View::new((800, 600), 1.0);
    let shown = |hover: &Hover| {
      let (cursor, drawn) = (hover.look().is_some(), hover.preview().is_some());
      assert!(!(cursor && drawn));
      (cursor, drawn)
    };
    hover.set_view(view);
    assert_eq!(shown(&hover), (true, false));
    // slow frames do not matter to it
    for i in 1..4 {
      hover.drawn(
        Duration::from_millis(80),
        frame_time(60),
        now + Duration::from_millis(80 * i),
      );
    }
    assert_eq!(shown(&hover), (true, false));
    assert!(!hover.probe_due(now + Duration::from_secs(5)));
    hover.set_unpaced();
    view.zoom = 60.0;
    hover.set_view(view);
    assert_eq!(shown(&hover), (false, true), "too large");
    view.zoom = 1.0;
    hover.set_view(view);
    // the system shows no cursor under the pen
    assert!(hover.asks());
    hover.answer(false, now);
    assert_eq!(hover.answer(false, now + Duration::from_millis(150)), Some(false));
    assert_eq!(shown(&hover), (false, true));
    hover.set_active(false);
    assert_eq!(shown(&hover), (false, false));
    hover.set_active(true);
    hover.pen(None, now);
    hover.mouse(Some((3.0, 4.0)), now);
    assert_eq!(shown(&hover), (true, false), "the mouse");
    assert!(!hover.asks());
    hover.mouse(None, now);
    assert_eq!(shown(&hover), (false, false));
  }

  #[test]
  fn stroke_time_does_not_count_toward_cursor_fallback() {
    let ms = Duration::from_millis;
    let (hover, t) = pen_and_mouse();
    hover.set_way(Way::parse(None));
    hover.set_view(View::new((800, 600), 1.0));
    assert!(hover.asks() && hover.look().is_some());
    // briefly suppressed after a finger pan, then the pen touches down to write a long stroke
    assert_eq!(hover.answer(false, t), None);
    hover.pen(None, t + ms(10));
    hover.pen(Some((PointerKind::Pen, (50.0, 50.0))), t + ms(1010));
    assert_eq!(
      hover.answer(false, t + ms(1015)),
      None,
      "stroke time does not trip the 100 ms hover timeout"
    );
    assert!(hover.look().is_some());
    assert_eq!(hover.answer(false, t + ms(1114)), None);
    assert_eq!(hover.answer(false, t + ms(1115)), Some(false));
    assert!(hover.look().is_none());
    assert_eq!(hover.ask_wait(t + ms(1115)), None, "no timer after fallback");
    hover.pen_left();
    hover.pen(Some((PointerKind::Pen, (50.0, 50.0))), t + ms(2000));
    assert!(hover.ask_wait(t + ms(2000)).is_some());
    hover.pen(None, t + ms(2010));
    assert_eq!(hover.ask_wait(t + ms(2010)), None, "no timer while pen is down");
    hover.mouse(Some((50.0, 50.0)), t + ms(2020));
    assert_eq!(hover.ask_wait(t + ms(2020)), None, "no timer for mouse");
  }

  #[test]
  fn it_goes_when_the_pointer_or_the_focus_does() {
    let hover = hover();
    hover.point(Some((PointerKind::Pen, (3.0, 4.0))));
    hover.set_active(false);
    assert_eq!(hover.preview(), None);
    hover.set_active(true);
    assert!(hover.preview().is_some());
    hover.set_tips(Tips::default());
    assert_eq!(hover.preview(), None, "the tool no longer draws");
    hover.point(None);
    assert_eq!(hover.preview(), None);
  }
}
