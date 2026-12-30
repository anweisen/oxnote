//! Pen and touch input that arrives outside GPUI (Windows `WM_POINTER` in the canvas child window): the window
//! procedure routes it ([`InputRouter`]), queues it here and wakes a GPUI task, which feeds it to the editor like mouse
//! input or moves the view.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use oxnote_canvas::{View, nav};
use oxnote_core::{Color, InkPoint, InkTool, Point, Rect, Stroke, StrokeId};
use oxnote_editor::hint::By;
use oxnote_editor::pen::{PenButtons, PenFlags, PenStep, PenTip};
use oxnote_editor::route::{
  Button, Device, InputRouter, Palm, Press, Route, TWO_FINGERS_MS, TWO_FINGERS_PX, TouchMode,
};
use oxnote_editor::{InkStyle, PointerKind, Response, Sample, picks_up};

/// `0`: the lasso line and a finger's pan wait for the app's frame, as they did before the window procedure drew them.
#[cfg_attr(not(windows), allow(dead_code, reason = "only the Windows host draws them"))]
pub const DIRECT_ENV: &str = "OXNOTE_DIRECT";

#[derive(Clone, Debug, PartialEq)]
pub enum PenEvent {
  Down(PointerKind, Sample),
  Move(Vec<Sample>),
  Up,
  /// The pointer lifted at this time (`dwTime`), maybe later than its last sample.
  UpAt(u32),
  Cancel,
  /// The touch gesture in progress was a palm or the first of two fingers: dropped as if it never happened.
  PalmCancel,
  /// Touch pan/zoom in physical pixels: pan by (`dx`, `dy`), then zoom by `factor` at `at` (canvas pixels); `t_ms` is
  /// the input event's time.
  View {
    dx: f32,
    dy: f32,
    factor: f32,
    at: (f32, f32),
    t_ms: f64,
  },
  /// The last finger of a gesture that moved the view lifted at `t_ms` (the clock of [`PenEvent::View`]): may fling.
  Release {
    t_ms: f64,
  },
  /// A touchpad gesture at `at` (canvas pixels) with these keys held.
  Touchpad {
    gesture: PadGesture,
    at: (f32, f32),
    ctrl: bool,
    shift: bool,
  },
  /// A pen or finger touched the canvas or the touchpad: navigation animations stop.
  Contact,
  /// The pen hovers with its side button or eraser end active, or no longer.
  Erases(bool),
  /// The first pen was seen: touch may have switched from drawing to panning.
  PenSeen,
  /// The pen arrived: touch strokes whose last sample is at or after this time (ms, `dwTime`) were a palm and are
  /// taken back.
  Retract(f64),
}

/// What two fingers on a touchpad did, in physical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PadGesture {
  Pan(f32, f32),
  Pinch(f32),
}

/// The step from one content transform (scale, x, y) of a gesture to the next. A pinch moves the content as well, by
/// where Windows assumes its center; the canvas zooms around the pointer instead.
#[cfg_attr(not(windows), allow(dead_code, reason = "read by the Windows host"))]
pub fn pad_gesture(last: [f32; 3], now: [f32; 3]) -> Option<PadGesture> {
  let factor = now[0] / last[0];
  if !(factor.is_finite() && factor > 0.0) {
    return None;
  }
  if (factor - 1.0).abs() > 1e-5 {
    return Some(PadGesture::Pinch(factor));
  }
  let (dx, dy) = (now[1] - last[1], now[2] - last[2]);
  let pinched = (now[0] - 1.0).abs() > 1e-5;
  (!pinched && dx.is_finite() && dy.is_finite() && (dx, dy) != (0.0, 0.0)).then_some(PadGesture::Pan(dx, dy))
}

/// What a pen that touches does with the lasso.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Lasso {
  /// Another tool, or the editor would refuse it.
  #[default]
  Off,
  /// It draws a line, or drags the selection if it touches it, which has these bounds.
  On(Option<Rect>),
}

/// The gesture in progress as drawn from the window procedure.
struct Wet {
  stroke: Stroke,
  /// The pressure response ink started with; `None` is the line of the lasso.
  ink: Option<Response>,
}

/// A thin line that helps to select, not ink.
pub fn guide(points: Vec<InkPoint>) -> Stroke {
  Stroke {
    id: StrokeId(uuid::Uuid::nil()),
    tool: InkTool::Pen,
    color: Color::rgba(60, 110, 210, 220),
    width: 1.0,
    fit_to_curve: false,
    flat_ends: false,
    points: points.into(),
  }
}

/// Phase of a pen pointer event from the host window or automation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PenPhase {
  Hover,
  Down,
  Move,
  Up,
  Cancel,
  Leave,
}

/// What the host does after [`PenInput::route_pen`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PenAction {
  /// Handled (swallowed second pen, leave cleanup, or hover during an active contact).
  Handled,
  /// Pen hovers with no active contact: Windows moves the cursor and shows the tip for `kind`.
  Hover(PointerKind),
  /// Contact acts as the mouse (while Space is held): Windows synthesizes mouse messages.
  Promote,
  /// Contact goes to the editor: push samples via [`PenInput::push_pen`] with `kind` and `step`.
  Pointer { kind: PointerKind, step: PenStep },
  /// Active contact ended with Cancel (`PenEvent::Cancel` already pushed).
  Cancelled,
}

/// Phase of a touch pointer message from the host window.
#[cfg_attr(not(windows), allow(dead_code, reason = "fed by the Windows host"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TouchPhase {
  Down,
  Move,
  Up,
  Cancel,
}

/// What the host window does after [`PenInput::route_touch`].
#[cfg_attr(not(windows), allow(dead_code, reason = "handled by the Windows host"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TouchAction {
  /// Handled (ignored, gesture, release, or already pushed).
  Handled,
  /// Pushed a [`PenEvent::View`]; the host may render the moved view directly.
  Moved,
  /// The contact goes to the editor as a pointer; the host supplies page-point samples.
  Pointer,
  /// Handed to Windows to synthesize mouse messages (`promote` or already promoted).
  Promote,
}

/// Movement in canvas pixels that distinguishes a single-finger text selection drag from tap jitter.
const TEXT_DRAG_PX: f32 = 6.0;

/// A single-finger touch gesture with the Text tool: held while a second finger may still turn it into pan/zoom, so
/// cancelling leaves the editor untouched.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TextTouch {
  Pending {
    start: Point,
    last: Point,
    since_ms: u32,
    far: bool,
    dragged: bool,
  },
  /// Committed past the two-finger window: the anchor is placed and moves extend the selection live.
  Dragging,
  /// Refused (edits paused) or cancelled (`Escape`): swallows remaining moves until lift or cancel.
  Ignored,
}

/// Editor action produced by [`TextTouch`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TextTouchEffect {
  None,
  /// Tap at `Point`: focus/open text box and set caret without selection.
  Tap(Point),
  /// Drag selection from `from` to `to` (committed past the two-finger window, or lifted after a fast drag).
  Select {
    from: Point,
    to: Point,
  },
  /// Live drag continues: extend selection to `Point`.
  Extend(Point),
}

impl TextTouch {
  pub fn down(sample: Sample) -> Self {
    let start = Point::new(sample.x, sample.y);
    TextTouch::Pending {
      start,
      last: start,
      since_ms: sample.t_ms,
      far: false,
      dragged: false,
    }
  }

  pub fn moved(&mut self, samples: &[Sample], view: &View) -> TextTouchEffect {
    let mut latest = None;
    match self {
      TextTouch::Pending {
        start,
        last,
        since_ms,
        far,
        dragged,
      } => {
        let k = view.px_per_pt();
        let mut last_ms = *since_ms;
        for s in samples.iter().filter(|s| !s.predicted) {
          let p = Point::new(s.x, s.y);
          let d = ((p.x - start.x) * k).hypot((p.y - start.y) * k);
          *far |= d > TWO_FINGERS_PX;
          *dragged |= d > TEXT_DRAG_PX;
          *last = p;
          last_ms = s.t_ms;
          latest = Some(p);
        }
        let elapsed = last_ms.wrapping_sub(*since_ms);
        let past_window = elapsed < 0x8000_0000 && (elapsed as f64) > TWO_FINGERS_MS;
        if let Some(to) = latest
          && *far
          && past_window
        {
          let from = *start;
          *self = TextTouch::Dragging;
          return TextTouchEffect::Select { from, to };
        }
        TextTouchEffect::None
      }
      TextTouch::Dragging => {
        for s in samples.iter().filter(|s| !s.predicted) {
          latest = Some(Point::new(s.x, s.y));
        }
        latest.map_or(TextTouchEffect::None, TextTouchEffect::Extend)
      }
      TextTouch::Ignored => TextTouchEffect::None,
    }
  }

  pub fn up(self) -> TextTouchEffect {
    match self {
      TextTouch::Pending {
        start, last, dragged, ..
      } => {
        if dragged {
          TextTouchEffect::Select { from: start, to: last }
        } else {
          TextTouchEffect::Tap(start)
        }
      }
      TextTouch::Dragging | TextTouch::Ignored => TextTouchEffect::None,
    }
  }
}

/// Shared between the window procedure and the GPUI side, on the UI thread.
#[derive(Default)]
pub struct PenInput {
  events: RefCell<VecDeque<PenEvent>>,
  waker: RefCell<Option<Waker>>,
  /// The view the canvas last showed, to map pixels to page points.
  view: Cell<Option<View>>,
  /// The window procedure draws the lasso line and moves the view with a finger.
  direct: Cell<bool>,
  /// Bounds of the page, which a finger does not leave.
  content: Cell<Option<Rect>>,
  /// Two fingers zoomed since `view`: only the app knows where that leads.
  zoomed: Cell<bool>,
  lasso: Cell<Lasso>,
  /// Pen input goes through [`PenEvent`] (all tools including Text and hand); false promotes to mouse (Space held).
  routed: Cell<bool>,
  /// Touch input promotes to Windows mouse messages (only while Space is held for mouse drag-pan).
  touch_promoted: Cell<bool>,
  /// Style of the current ink tool, to draw the stroke in progress without waiting for GPUI.
  style: Cell<Option<InkStyle>>,
  wet: RefCell<Option<Wet>>,
  /// The shape the editor shows in place of the stroke in progress (hold to snap).
  snapped: RefCell<Option<Stroke>>,
  /// A tool other than the hand is selected (touch may draw or act as the mouse).
  tool: Cell<bool>,
  pub router: RefCell<InputRouter>,
  buttons: Cell<PenButtons>,
  /// The held contact was cut off by a page, notebook or tool change and stays silent until its lift.
  silenced: Cell<bool>,
  /// Pointers handed to Windows to act as the mouse: their messages bypass the router until they lift.
  promoted: RefCell<Vec<u32>>,
}

impl PenInput {
  /// The app shows `view`. Moves it has not seen yet go on from there.
  pub fn set_view(&self, view: View) {
    self.view.set(Some(view));
    self.zoomed.set(false);
    for e in self.events.borrow().iter() {
      self.moves(e);
    }
  }

  pub fn view(&self) -> Option<View> {
    self.view.get()
  }

  pub fn set_direct(&self, direct: bool) {
    self.direct.set(direct);
  }

  pub fn set_content(&self, content: Option<Rect>) {
    self.content.set(content);
  }

  /// Moves the view as the app will when it sees `e`.
  fn moves(&self, e: &PenEvent) {
    let PenEvent::View { dx, dy, factor, .. } = e else {
      return;
    };
    if *factor != 1.0 {
      self.zoomed.set(true);
    }
    if self.direct.get()
      && !self.zoomed.get()
      && let Some(mut view) = self.view.get()
    {
      nav::drag_by(&mut view, *dx, *dy, self.content.get());
      self.view.set(Some(view));
    }
  }

  /// Updates the lasso bounds and active-line flag from `editor`.
  pub fn sync_lasso<S: oxnote_store::Storage, C: oxnote_store::Storage>(
    &self,
    editor: &mut oxnote_editor::Editor<S, C>,
    active: bool,
  ) {
    self.set_lasso(match active.then(|| editor.selection_bounds()) {
      Some(Ok(selection)) => Lasso::On(selection),
      _ => Lasso::Off,
    });
    self.set_lassoing(editor.lasso_path().is_some());
  }

  /// Syncs the window procedure's gesture state from `editor` after an edit, before the next paint.
  pub fn sync_after_edit<S: oxnote_store::Storage, C: oxnote_store::Storage>(
    &self,
    editor: &mut oxnote_editor::Editor<S, C>,
    tool: Option<oxnote_editor::Tool>,
    routed: bool,
    snapped: Option<Stroke>,
  ) {
    self.set_snapped(snapped);
    let lasso = routed && crate::hover::taken(Some(&*editor), tool).0.pen == Some(oxnote_editor::Tip::Lasso);
    self.sync_lasso(editor, lasso);
  }

  /// Whether a one-finger pan is currently drawn directly from the window procedure.
  pub fn direct_pan(&self) -> bool {
    self.direct.get() && !self.zoomed.get()
  }

  /// The view to show now, without waiting for the app; `None` if only the app knows it.
  #[cfg_attr(not(windows), allow(dead_code, reason = "drawn by the Windows host"))]
  pub fn moved_view(&self) -> Option<View> {
    self.view.get().filter(|_| self.direct_pan())
  }

  pub fn set_lasso(&self, lasso: Lasso) {
    self.lasso.set(lasso);
  }

  /// Whether the editor draws a lasso line. If it does something else, so does the window procedure; events still
  /// queued may have started the line: then the editor says so again once it has seen them.
  pub fn set_lassoing(&self, lassoing: bool) {
    if !lassoing && self.events.borrow().is_empty() {
      self.wet.borrow_mut().take_if(|w| w.ink.is_none());
    }
  }

  /// What the pen does now: `routed` sends it to the editor, `tool` is a tool other than the hand, `style` lets the
  /// window procedure draw the stroke.
  pub fn set_tool(&self, routed: bool, tool: bool, style: Option<InkStyle>) {
    self.routed.set(routed);
    self.tool.set(tool);
    self.style.set(style);
  }

  /// Whether touch input goes through [`PenEvent`] instead of Windows mouse promotion.
  pub fn set_touch_routed(&self, routed: bool) {
    self.touch_promoted.set(!routed);
  }

  pub fn touch_routed(&self) -> bool {
    !self.touch_promoted.get()
  }

  pub fn has_wet(&self) -> bool {
    self.wet.borrow().is_some()
  }

  /// Cleans up a pointer whose capture was stolen (`WM_POINTERCAPTURECHANGED` or missed lift on leave) without
  /// needing `GetPointerInfo`: forgets promoted state, removes `id` from [`InputRouter`], clears pen button state
  /// and indicator when `id` owns the contact, and cancels any active gesture on `id`. Returns true when `id` was
  /// tracked by oxnote rather than promoted to Windows.
  #[cfg_attr(not(windows), allow(dead_code, reason = "called by the Windows host"))]
  pub fn capture_lost(&self, id: u32, inking: &Cell<Option<u32>>) -> bool {
    if self.promoted(id, true) {
      return false;
    }
    let route = self.router.borrow_mut().up(id);
    if inking.get() == Some(id) {
      inking.set(None);
      let was_silenced = self.silenced.replace(false);
      self.buttons(PenButtons::ends);
      self.show_kind(PointerKind::Pen);
      if !was_silenced {
        self.push(PenEvent::Cancel);
      }
      return true;
    }
    route != Route::Ignore
  }

  /// Routes one pen pointer event through [`InputRouter`] and [`PenButtons`], shared by the Windows window procedure
  /// and desktop automation. Emits side-effect events (`Erases`, `PalmCancel`, `Retract`, `PenSeen`, takeover `Up`,
  /// mid-contact switch `UpAt`/`Cancel`, and active `Cancel`) directly into `self`.
  pub fn route_pen(
    &self,
    id: u32,
    phase: PenPhase,
    held: PenFlags,
    at_px: (f32, f32),
    t_ms: u32,
    inking: &Cell<Option<u32>>,
  ) -> PenAction {
    if phase == PenPhase::Leave {
      if self.promoted(id, true) {
        return PenAction::Handled;
      }
      if inking.get().is_some_and(|other| other != id) {
        return PenAction::Handled;
      }
      if inking.get() == Some(id) {
        inking.set(None);
        let was_silenced = self.silenced.replace(false);
        self.buttons(PenButtons::ends);
        self.router.borrow_mut().up(id);
        if !was_silenced {
          self.push(PenEvent::Cancel);
        }
      }
      self.router.borrow_mut().pen_leave();
      self.buttons(|b| b.reports(None));
      self.show_kind(PointerKind::Pen);
      return PenAction::Handled;
    }
    if phase != PenPhase::Down && self.promoted(id, matches!(phase, PenPhase::Up | PenPhase::Cancel)) {
      return PenAction::Promote;
    }
    let t = f64::from(t_ms);
    let (route, palm, pen_seen) = {
      let mut router = self.router.borrow_mut();
      let first = !router.pen_seen();
      let route = match phase {
        PenPhase::Down => router.down(
          id,
          Device::Pen,
          at_px,
          t,
          Press {
            hand: !self.tool(),
            button: Button::Primary,
            ctrl: false,
            contact_mm: None,
          },
        ),
        PenPhase::Move => router.moved(id, at_px),
        PenPhase::Hover => {
          router.pen_hover(t);
          Route::Ignore
        }
        PenPhase::Up | PenPhase::Cancel => router.up(id),
        PenPhase::Leave => unreachable!(),
      };
      let palm = router.take_palm();
      (route, palm, first && router.pen_seen())
    };
    let inking_touch = inking.get().is_some_and(|i| i != id);
    if (palm.cancel || route == Route::CancelThenPointer) && inking_touch {
      inking.set(None);
      self.silenced.set(false);
      self.push(PenEvent::PalmCancel);
    }
    if let Some(since) = palm.retract_since {
      self.push(PenEvent::Retract(since));
    }
    if pen_seen {
      self.push(PenEvent::PenSeen);
    }
    let active = inking.get() == Some(id);
    if phase == PenPhase::Hover {
      if inking.get().is_some() {
        return PenAction::Handled;
      }
      let kind = self.buttons(|b| b.kind(held));
      self.show_kind(kind);
      return PenAction::Hover(kind);
    }
    if !matches!(phase, PenPhase::Up | PenPhase::Cancel) {
      match route {
        Route::Ignore | Route::Gesture | Route::Release | Route::View { .. } => {
          return PenAction::Handled;
        }
        _ => {}
      }
    }
    if phase == PenPhase::Down {
      let was_silenced = self.silenced.replace(false);
      if let Some(e) = takeover(route, inking.get().is_some()) {
        inking.set(None);
        if !was_silenced {
          self.push(e);
        }
      }
      let kind = self.buttons(|b| b.kind(held));
      self.show_kind(kind);
      if !self.routed() {
        self.promote(id);
        return PenAction::Promote;
      }
      let step = self.buttons(|b| b.step(kind, PenTip::Lands, t_ms));
      inking.set(Some(id));
      return PenAction::Pointer { kind, step };
    }
    match phase {
      PenPhase::Move => {
        if !active || self.silenced.get() {
          return PenAction::Handled;
        }
        let kind = self.buttons(|b| b.kind(held));
        self.show_kind(kind);
        let step = self.buttons(|b| b.step(kind, PenTip::On, t_ms));
        if let Some(end) = switched(step, t_ms) {
          self.push(end);
        }
        PenAction::Pointer { kind, step }
      }
      PenPhase::Up => {
        if !active {
          return PenAction::Handled;
        }
        inking.set(None);
        let was_silenced = self.silenced.replace(false);
        let kind = self.buttons(|b| b.kind(held));
        self.show_kind(kind);
        let step = self.buttons(|b| b.step(kind, PenTip::Air, t_ms));
        if was_silenced {
          return PenAction::Handled;
        }
        PenAction::Pointer { kind, step }
      }
      PenPhase::Cancel => {
        if !active {
          return PenAction::Handled;
        }
        inking.set(None);
        let was_silenced = self.silenced.replace(false);
        self.buttons(PenButtons::ends);
        self.show_kind(PointerKind::Pen);
        if was_silenced {
          return PenAction::Handled;
        }
        self.push(PenEvent::Cancel);
        PenAction::Cancelled
      }
      PenPhase::Down | PenPhase::Hover | PenPhase::Leave => unreachable!(),
    }
  }

  /// Pushes the gesture events for a routed [`PenAction::Pointer`] (`Down`, `Move`, or `Up`).
  pub fn push_pen(&self, kind: PointerKind, step: PenStep, samples: Vec<Sample>, up_at: Option<u32>) {
    match step {
      PenStep::Begins | PenStep::Restarts | PenStep::Switches => {
        let mut iter = samples.into_iter();
        if let Some(first) = iter.next() {
          self.push(PenEvent::Down(kind, first));
          let rest: Vec<Sample> = iter.collect();
          if !rest.is_empty() {
            self.push(PenEvent::Move(rest));
          }
        }
      }
      PenStep::GoesOn => {
        if !samples.is_empty() {
          self.push(PenEvent::Move(samples));
        }
      }
      PenStep::Lifts | PenStep::Air => {
        if !samples.is_empty() {
          self.push(PenEvent::Move(samples));
        }
        self.push(match up_at {
          Some(t) => PenEvent::UpAt(t),
          None => PenEvent::Up,
        });
      }
    }
  }

  /// Routes one touch pointer message through [`InputRouter`], handling promoted pointers, palm/two-finger
  /// cancellation, view pan/zoom, and whether the contact goes to the editor or is promoted to Windows mouse messages.
  #[cfg_attr(not(windows), allow(dead_code, reason = "called by the Windows host"))]
  pub fn route_touch(
    &self,
    id: u32,
    phase: TouchPhase,
    at_px: (f32, f32),
    t_ms: f64,
    contact_mm: Option<f32>,
    inking: &Cell<Option<u32>>,
  ) -> TouchAction {
    if phase != TouchPhase::Down && self.promoted(id, matches!(phase, TouchPhase::Up | TouchPhase::Cancel)) {
      return TouchAction::Promote;
    }
    let route = match phase {
      TouchPhase::Down => self.router.borrow_mut().down(
        id,
        Device::Touch,
        at_px,
        t_ms,
        Press {
          hand: !self.tool(),
          button: Button::Primary,
          ctrl: false,
          contact_mm,
        },
      ),
      TouchPhase::Move => {
        let mut router = self.router.borrow_mut();
        router.touch_size(id, contact_mm);
        router.moved(id, at_px)
      }
      TouchPhase::Up | TouchPhase::Cancel => self.router.borrow_mut().up(id),
    };
    let palm = self.router.borrow_mut().take_palm();
    for e in palm_events(palm, inking.get().is_some(), false) {
      if e == PenEvent::PalmCancel {
        inking.set(None);
      }
      self.push(e);
    }
    match route {
      Route::Ignore | Route::Gesture => return TouchAction::Handled,
      Route::Release => {
        if phase == TouchPhase::Up {
          self.push(PenEvent::Release { t_ms });
        }
        return TouchAction::Handled;
      }
      Route::View { dx, dy, factor, at } => {
        self.push(PenEvent::View {
          dx,
          dy,
          factor,
          at,
          t_ms,
        });
        return TouchAction::Moved;
      }
      _ => {}
    }
    let active = inking.get() == Some(id);
    if phase == TouchPhase::Down && !self.touch_routed() {
      self.promote(id);
      return TouchAction::Promote;
    }
    if !active && phase != TouchPhase::Down {
      return TouchAction::Promote;
    }
    TouchAction::Pointer
  }

  pub fn tool(&self) -> bool {
    self.tool.get()
  }

  pub fn set_touch(&self, mode: TouchMode, pen_seen: bool) {
    *self.router.borrow_mut() = InputRouter::new(mode, pen_seen);
  }

  pub fn routed(&self) -> bool {
    self.routed.get()
  }

  /// Hands the raw facts of the pen to the shared rule ([`PenButtons`]).
  pub fn buttons<R>(&self, f: impl FnOnce(&mut PenButtons) -> R) -> R {
    let mut buttons = self.buttons.get();
    let result = f(&mut buttons);
    self.buttons.set(buttons);
    result
  }

  /// Tells the app when the tool the pen acts with changes, also while it hovers.
  pub fn show_kind(&self, kind: PointerKind) {
    if let Some(erases) = self.buttons(|b| b.shows(kind, self.routed())) {
      self.push(PenEvent::Erases(erases));
    }
  }

  /// A pointer that went down acts as the mouse: it leaves the router, so the mouse messages Windows makes from it
  /// can be routed.
  pub fn promote(&self, id: u32) {
    self.router.borrow_mut().up(id);
    self.promoted.borrow_mut().push(id);
  }

  /// Whether `id` is currently promoted to Windows mouse messages.
  pub fn is_promoted(&self, id: u32) -> bool {
    let promoted = self.promoted.borrow();
    !promoted.is_empty() && promoted.contains(&id)
  }

  /// Whether `id` acts as the mouse; `ends` (it lifted, was cancelled or left) forgets it.
  pub fn promoted(&self, id: u32, ends: bool) -> bool {
    let mut promoted = self.promoted.borrow_mut();
    if promoted.is_empty() {
      return false;
    }
    let Some(i) = promoted.iter().position(|p| *p == id) else {
      return false;
    };
    if ends {
      promoted.swap_remove(i);
    }
    true
  }

  /// The editor shows `shape` in place of the stroke in progress, or its ink again. Events still queued may have
  /// ended that stroke: then the editor says so again once it has seen them.
  pub fn set_snapped(&self, shape: Option<Stroke>) {
    if self.events.borrow().is_empty() {
      *self.snapped.borrow_mut() = shape;
    }
  }

  /// Silences the contact currently held in the router until its lift, cancel, leave, or a fresh landing of the same
  /// id (after a page, notebook, or cancelled-text tool change).
  pub fn silence_contact(&self) {
    if self.router.borrow().pressed() {
      self.silenced.set(true);
      self.buttons(PenButtons::ends);
      self.show_kind(PointerKind::Pen);
    } else {
      self.silenced.set(false);
    }
  }

  /// The page changes under a stroke in progress, which the editor drops: nothing of it is drawn on the next page,
  /// and the held contact stays silent until its lift.
  pub fn forget_stroke(&self) {
    *self.wet.borrow_mut() = None;
    *self.snapped.borrow_mut() = None;
    self.silence_contact();
  }

  pub fn push(&self, e: PenEvent) {
    {
      let mut wet = self.wet.borrow_mut();
      if matches!(e, PenEvent::Down(..)) {
        // the lift of the last stroke may never have come
        *self.snapped.borrow_mut() = None;
      }
      match &e {
        PenEvent::Down(PointerKind::Eraser, _) => *wet = None,
        PenEvent::Down(_, s) => {
          let ink = self.style.get().map(|style| Wet {
            stroke: Stroke {
              id: StrokeId(uuid::Uuid::nil()),
              tool: style.tool,
              color: style.color,
              width: style.width,
              fit_to_curve: true,
              flat_ends: false,
              points: vec![point(s, style.response)].into(),
            },
            ink: Some(style.response),
          });
          *wet = ink.or_else(|| self.lasso_line(s));
        }
        PenEvent::Move(samples) => {
          if let Some(Wet { stroke, ink }) = wet.as_mut() {
            let drawn = samples.iter().filter(|s| !s.predicted);
            stroke.points.extend(drawn.map(|s| match ink {
              Some(response) => point(s, *response),
              None => InkPoint::new(s.x, s.y),
            }));
          }
        }
        PenEvent::Up | PenEvent::UpAt(_) | PenEvent::Cancel | PenEvent::PalmCancel => {
          *wet = None;
          *self.snapped.borrow_mut() = None;
        }
        PenEvent::View { .. }
        | PenEvent::Release { .. }
        | PenEvent::Contact
        | PenEvent::Touchpad { .. }
        | PenEvent::Erases(_)
        | PenEvent::PenSeen
        | PenEvent::Retract(_) => {}
      }
    }
    self.moves(&e);
    self.events.borrow_mut().push_back(e);
    if let Some(w) = self.waker.borrow_mut().take() {
      w.wake();
    }
  }

  /// The line that a lasso touching at `s` begins, if it does.
  fn lasso_line(&self, s: &Sample) -> Option<Wet> {
    let Lasso::On(selection) = self.lasso.get() else {
      return None;
    };
    // what is still queued may change the selection
    let known = self.direct.get() && self.gesture_seen();
    (known && !picks_up(selection, Point::new(s.x, s.y))).then(|| Wet {
      stroke: guide(vec![InkPoint::new(s.x, s.y)]),
      ink: None,
    })
  }

  /// Whether the app has seen the end of the gesture before.
  fn gesture_seen(&self) -> bool {
    let ends = |e: &PenEvent| {
      matches!(
        e,
        PenEvent::Up | PenEvent::UpAt(_) | PenEvent::Cancel | PenEvent::PalmCancel | PenEvent::Retract(_)
      )
    };
    !self.events.borrow().iter().any(ends)
  }

  /// The stroke in progress, as far as the window procedure has seen it, or the shape it snapped to; or the line of the
  /// lasso.
  pub fn wet(&self) -> Option<Stroke> {
    let wet = self.wet.borrow();
    let drawn = &wet.as_ref()?.stroke;
    Some(self.snapped.borrow().as_ref().unwrap_or(drawn).clone())
  }

  /// Everything queued, consecutive moves merged into one.
  pub fn drain(&self) -> Vec<PenEvent> {
    let mut out: Vec<PenEvent> = Vec::new();
    for e in self.events.borrow_mut().drain(..) {
      match (out.last_mut(), e) {
        (Some(PenEvent::Move(a)), PenEvent::Move(b)) => {
          // predicted samples only make sense at the end
          a.retain(|s| !s.predicted);
          a.extend(b);
        }
        (_, e) => out.push(e),
      }
    }
    out
  }

  /// Resolves when events are queued.
  pub fn wait(self: &Rc<Self>) -> Wait {
    Wait(self.clone())
  }
}

/// What ends the stroke before the one that begins now, if a button of the pen changed the tool while it draws.
pub fn switched(step: PenStep, now: u32) -> Option<PenEvent> {
  match step {
    PenStep::Restarts => Some(PenEvent::Cancel),
    PenStep::Switches => Some(PenEvent::UpAt(now)),
    PenStep::Air | PenStep::Begins | PenStep::GoesOn | PenStep::Lifts => None,
  }
}

/// Longest time the stroke in progress stays undrawn while samples keep waiting.
#[cfg_attr(not(windows), allow(dead_code, reason = "drawn by the Windows host"))]
const WET_MAX_DELAY: Duration = Duration::from_millis(33);

/// Whether to draw the stroke in progress after a sample: `more` samples wait already, the last frame was `since` ago.
/// A pen sends about 360 a second; a frame for each falls seconds behind on a page that takes longer to draw.
#[cfg_attr(not(windows), allow(dead_code, reason = "drawn by the Windows host"))]
pub fn draws_now(more: bool, since: Option<Duration>) -> bool {
  !more || since.is_none_or(|s| s >= WET_MAX_DELAY)
}

/// What a host does with a pending frame during a one-finger pan.
#[cfg_attr(not(windows), allow(dead_code, reason = "drawn by the Windows host"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanFrame {
  Draw,
  After(Duration),
}

/// Decides whether to present a pan frame now or defer it; `urgent` is true for edits, tiles, zoom, resize or hover.
#[cfg_attr(not(windows), allow(dead_code, reason = "drawn by the Windows host"))]
pub fn pan_frame(frame: Duration, since: Option<Duration>, urgent: bool) -> PanFrame {
  if urgent {
    return PanFrame::Draw;
  }
  let due = frame * 9 / 10;
  match since.and_then(|s| due.checked_sub(s)).filter(|w| !w.is_zero()) {
    Some(wait) => PanFrame::After(wait),
    None => PanFrame::Draw,
  }
}

/// What ends the gesture a new contact takes over from (`route` from [`InputRouter::down`]): a stroke drawn in the
/// window procedure (`inking`, a palm that landed first) is cancelled, a mouse gesture (handled by GPUI) is ended.
pub fn takeover(route: Route, inking: bool) -> Option<PenEvent> {
  match route {
    Route::CancelThenPointer if inking => Some(PenEvent::PalmCancel),
    Route::EndThenPointer => Some(PenEvent::Up),
    _ => None,
  }
}

/// What the pen arriving (or a touch contact growing into a palm, or a second finger) does to the touch strokes before
/// it ([`InputRouter::take_palm`]; `takeover`: the pen touched down as [`Route::CancelThenPointer`]): the touch stroke
/// being drawn (`inking_touch`) is dropped first, then finished ones from just before are taken back.
pub fn palm_events(palm: Palm, inking_touch: bool, takeover: bool) -> Vec<PenEvent> {
  let cancel = ((palm.cancel || takeover) && inking_touch).then_some(PenEvent::PalmCancel);
  cancel
    .into_iter()
    .chain(palm.retract_since.map(PenEvent::Retract))
    .collect()
}

/// `SM_DIGITIZER` bits: `NID_INTEGRATED_PEN` (0x04) or `NID_EXTERNAL_PEN` (0x08).
pub fn digitizer_has_pen(bits: i32) -> bool {
  bits & (0x04 | 0x08) != 0
}

/// Whether the platform says a pen is available (Windows digitizer); starts the app in pen mode, not persisted.
/// `OXNOTE_PEN_EXPECTED` (`0` or `1`) decides instead, so tests do not depend on the machine.
pub fn pen_expected() -> bool {
  match std::env::var("OXNOTE_PEN_EXPECTED").as_deref() {
    Ok("0") => false,
    Ok("1") => true,
    _ => platform_has_pen(),
  }
}

#[cfg(windows)]
#[allow(unsafe_code, reason = "Win32 GetSystemMetrics FFI")]
fn platform_has_pen() -> bool {
  use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_DIGITIZER};
  // SAFETY: no pointers; an unknown index answers 0
  digitizer_has_pen(unsafe { GetSystemMetrics(SM_DIGITIZER) })
}

/// Whether mouse, pen or touch input waits that the app has not seen yet.
#[cfg(windows)]
#[allow(unsafe_code, reason = "Win32 GetQueueStatus FFI")]
pub fn input_waiting() -> bool {
  use windows::Win32::UI::WindowsAndMessaging::{GetQueueStatus, QS_MOUSE, QS_POINTER, QS_TOUCH, QUEUE_STATUS_FLAGS};
  // unlike PeekMessageW it runs no window procedure; the high word is what is in the queue now
  // SAFETY: no pointers
  unsafe { GetQueueStatus(QUEUE_STATUS_FLAGS(QS_MOUSE.0 | QS_POINTER | QS_TOUCH)) >> 16 != 0 }
}

#[cfg(not(windows))]
pub fn input_waiting() -> bool {
  false
}

/// What the mouse message that is handled now was made from. Other systems than Windows do not tell.
pub fn pointed_by() -> By {
  #[cfg(gui_test)]
  if let Some(by) = TEST_POINTER.get() {
    return by;
  }
  #[cfg(windows)]
  #[allow(unsafe_code, reason = "Win32 GetMessageExtraInfo FFI")]
  // SAFETY: no pointers
  return signed_by(unsafe { windows::Win32::UI::WindowsAndMessaging::GetMessageExtraInfo() }.0 as u32);
  #[cfg(not(windows))]
  By::Mouse
}

#[cfg(gui_test)]
thread_local! {
  /// What a test points with, while its event is handled.
  pub static TEST_POINTER: Cell<Option<By>> = const { Cell::new(None) };
}

/// Windows marks the mouse messages it makes from a pen (`0xFF5157xx`), and those from a finger with one more bit.
#[cfg_attr(not(windows), allow(dead_code, reason = "Windows signs its mouse messages"))]
pub fn signed_by(extra: u32) -> By {
  match (extra & 0xffff_ff00 == 0xff51_5700, extra & 0x80 != 0) {
    (true, true) => By::Finger,
    (true, false) => By::Pen,
    _ => By::Mouse,
  }
}

#[cfg(not(windows))]
fn platform_has_pen() -> bool {
  false
}

/// Whether the platform asks for less motion (Windows: client area animations off); disables fling and eased zoom.
#[cfg(windows)]
#[allow(unsafe_code, reason = "Win32 SystemParametersInfoW FFI")]
pub fn reduced_motion() -> bool {
  use windows::Win32::UI::WindowsAndMessaging::{
    SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
  };
  let mut on = windows::core::BOOL(1);
  // SAFETY: `on` is a BOOL that outlives the call, as SPI_GETCLIENTAREAANIMATION expects
  let ok = unsafe {
    SystemParametersInfoW(
      SPI_GETCLIENTAREAANIMATION,
      0,
      Some((&raw mut on).cast()),
      SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
    )
  };
  ok.is_ok() && !on.as_bool()
}

#[cfg(not(windows))]
pub fn reduced_motion() -> bool {
  false
}

fn point(s: &Sample, response: Response) -> InkPoint {
  InkPoint {
    t_ms: None,
    ..s.point(s.t_ms, response)
  }
}

pub struct Wait(Rc<PenInput>);

impl Future for Wait {
  type Output = ();

  fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
    if self.0.events.borrow().is_empty() {
      *self.0.waker.borrow_mut() = Some(cx.waker().clone());
      Poll::Pending
    } else {
      Poll::Ready(())
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use oxnote_editor::route::{Device, Press};

  const MOUSE: u32 = 0xb000_0001;

  #[test]
  fn wet_ink_is_as_wide_as_the_stored_stroke() {
    let samples = |from: u32| {
      (from..from + 5).map(|i| Sample::with_pressure(i as f32 * 5., (i % 2) as f32 * 9., i as f32 / 10., i * 4))
    };
    for response in Response::ALL {
      let style = InkStyle {
        response,
        ..InkStyle::pen()
      };
      let pen = PenInput::default();
      pen.set_tool(true, true, Some(style));
      let all: Vec<Sample> = samples(0).chain(samples(5)).collect();
      pen.push(PenEvent::Down(PointerKind::Pen, all[0]));
      pen.push(PenEvent::Move(all[1..5].to_vec()));
      // a setting changed meanwhile is for the next stroke
      pen.set_tool(true, true, Some(InkStyle::highlighter()));
      pen.push(PenEvent::Move(all[5..].to_vec()));
      let wet = pen.wet().unwrap();
      let mut builder = oxnote_ink::StrokeBuilder::new(style, PointerKind::Pen);
      builder.push(&all);
      let stored = builder.finish(StrokeId::new()).unwrap();
      assert_eq!(
        (wet.tool, wet.color, wet.width),
        (stored.tool, stored.color, stored.width)
      );
      let factors = |s: &Stroke| (0..s.points.len()).map(|i| s.points.factor_at(i)).collect::<Vec<_>>();
      assert_eq!(factors(&wet), factors(&stored), "{response:?}");
      assert_eq!(wet.points.len(), all.len());
    }
  }

  #[test]
  fn moves_merge_and_wet_follows_the_pen() {
    let pen = PenInput::default();
    pen.set_tool(true, true, Some(InkStyle::pen()));
    pen.push(PenEvent::Down(PointerKind::Pen, Sample::new(1.0, 2.0, 0)));
    pen.push(PenEvent::Move(vec![
      Sample::new(2.0, 2.0, 1),
      Sample {
        predicted: true,
        ..Sample::new(9.0, 9.0, 1)
      },
    ]));
    pen.push(PenEvent::Move(vec![Sample::new(3.0, 2.0, 2)]));
    assert_eq!(
      pen.wet().map(|w| w.points.len()),
      Some(3),
      "predicted samples are not drawn"
    );
    let events = pen.drain();
    assert_eq!(events.len(), 2);
    assert_eq!(
      events[1],
      PenEvent::Move(vec![Sample::new(2.0, 2.0, 1), Sample::new(3.0, 2.0, 2)])
    );
    pen.push(PenEvent::Up);
    assert!(pen.wet().is_none());

    pen.push(PenEvent::Down(PointerKind::Eraser, Sample::new(0.0, 0.0, 3)));
    assert!(pen.wet().is_none(), "the eraser end draws nothing");
  }

  #[test]
  fn a_snapped_stroke_is_drawn_as_its_shape_until_the_editor_lets_go() {
    let pen = PenInput::default();
    pen.set_tool(true, true, Some(InkStyle::pen()));
    let at = |x: f32, t: u32| Sample::new(x, 2.0, t);
    let points = |pen: &PenInput| pen.wet().map(|w| w.points.len());
    pen.push(PenEvent::Down(PointerKind::Pen, at(1.0, 0)));
    pen.push(PenEvent::Move((1..9).map(|i| at(i as f32, i)).collect()));
    pen.drain();
    let shape = Stroke {
      points: vec![InkPoint::new(1.0, 2.0), InkPoint::new(9.0, 2.0)].into(),
      ..pen.wet().unwrap()
    };
    pen.set_snapped(Some(shape.clone()));
    assert_eq!(pen.wet(), Some(shape.clone()));
    // the pen trembles during the preview
    pen.push(PenEvent::Move(vec![at(9.5, 500)]));
    assert_eq!(pen.wet(), Some(shape.clone()), "no wet ink over the preview");
    pen.drain();
    // it moves on: the editor drops the shape, and all the ink is back
    pen.push(PenEvent::Move(vec![at(30.0, 510)]));
    pen.drain();
    pen.set_snapped(None);
    assert_eq!(points(&pen), Some(11));

    // lifted and touched down again before the editor heard of it: the new stroke is not hidden by the old shape
    pen.set_snapped(Some(shape.clone()));
    pen.push(PenEvent::UpAt(600));
    assert_eq!(pen.wet(), None);
    pen.set_snapped(Some(shape.clone()));
    pen.push(PenEvent::Down(PointerKind::Pen, at(50.0, 700)));
    pen.set_snapped(Some(shape.clone()));
    assert_eq!(points(&pen), Some(1));

    // nor when the lift got lost
    pen.drain();
    pen.set_snapped(Some(shape));
    pen.push(PenEvent::Down(PointerKind::Pen, at(90.0, 900)));
    assert_eq!(points(&pen), Some(1));
  }

  #[test]
  fn a_page_change_leaves_nothing_of_the_stroke_to_draw() {
    for snap in [false, true] {
      let pen = PenInput::default();
      pen.set_tool(true, true, Some(InkStyle::pen()));
      pen.push(PenEvent::Down(PointerKind::Pen, Sample::new(1.0, 2.0, 0)));
      pen.drain();
      let shape = pen.wet();
      pen.set_snapped(shape.filter(|_| snap));
      // samples not handled yet do not keep it
      pen.push(PenEvent::Move(vec![Sample::new(2.0, 2.0, 8)]));
      pen.forget_stroke();
      assert_eq!(pen.wet(), None);
      pen.push(PenEvent::Move(vec![Sample::new(3.0, 2.0, 16)]));
      assert_eq!(pen.wet(), None, "the pen is still down");
      pen.push(PenEvent::UpAt(20));
      pen.push(PenEvent::Down(PointerKind::Pen, Sample::new(5.0, 2.0, 100)));
      assert_eq!(pen.wet().map(|w| w.points.len()), Some(1), "the next stroke draws");
    }
  }

  #[test]
  fn a_promoted_pointer_leaves_the_router_to_its_mouse() {
    let pen = PenInput::default();
    let at = (10.0, 10.0);
    let touch = pen
      .router
      .borrow_mut()
      .down(5, Device::Touch, at, 0.0, Press::default());
    assert_eq!(touch, Route::Pointer, "touch draws without a pen");
    pen.promote(5);
    let mouse = pen
      .router
      .borrow_mut()
      .down(MOUSE, Device::Mouse, at, 1.0, Press::default());
    assert_eq!(
      mouse,
      Route::Pointer,
      "the mouse Windows makes from the finger is routed"
    );
    assert!(pen.promoted(5, false), "its moves go to Windows");
    assert!(pen.promoted(5, true), "and its lift");
    assert!(!pen.promoted(5, false), "forgotten after the lift");
    assert!(!pen.promoted(6, true));
  }

  #[test]
  fn a_pen_taking_over_ends_the_mouse_gesture() {
    let mut router = InputRouter::default();
    let at = (10.0, 10.0);
    router.down(MOUSE, Device::Mouse, at, 0.0, Press::default());
    let route = router.down(2, Device::Pen, at, 1.0, Press::default());
    assert_eq!(takeover(route, false), Some(PenEvent::Up));
    assert_eq!(takeover(Route::CancelThenPointer, true), Some(PenEvent::PalmCancel));
    assert_eq!(takeover(Route::CancelThenPointer, false), None);
    assert_eq!(takeover(Route::Pointer, true), None);
  }

  #[test]
  fn a_pen_arriving_drops_the_palm_strokes_before_it() {
    let mut router = InputRouter::new(TouchMode::Draw, true);
    router.down(5, Device::Touch, (0.0, 0.0), 0.0, Press::default());
    router.up(5);
    router.down(6, Device::Touch, (0.0, 0.0), 500.0, Press::default());
    router.pen_hover(800.0);
    assert_eq!(
      palm_events(router.take_palm(), true, false),
      vec![PenEvent::PalmCancel, PenEvent::Retract(-200.0)]
    );
    assert_eq!(palm_events(router.take_palm(), true, false), vec![]);
    // the pen touching down: the stroke in progress goes before the earlier ones
    router.pen_leave();
    router.down(7, Device::Touch, (0.0, 0.0), 2000.0, Press::default());
    let route = router.down(8, Device::Pen, (0.0, 0.0), 2100.0, Press::default());
    assert_eq!(route, Route::CancelThenPointer);
    assert_eq!(
      palm_events(router.take_palm(), true, true),
      vec![PenEvent::PalmCancel, PenEvent::Retract(1100.0)]
    );
    let hover = Palm {
      cancel: true,
      retract_since: None,
    };
    assert_eq!(
      palm_events(hover, false, true),
      vec![],
      "no touch stroke drawn by the host"
    );
  }

  /// The stroke the window procedure draws and the one of the editor, through the same events.
  #[test]
  fn wet_ink_and_editor_agree_after_every_command() {
    use oxnote_editor::{Editor, Tool};
    use oxnote_store::{MemoryStorage, Store, into_ops};
    let mut nb = oxnote_core::Notebook::new("t");
    let pages = [oxnote_core::Page::new("a"), oxnote_core::Page::new("b")];
    let ids = [pages[0].id, pages[1].id];
    nb.entries
      .push(oxnote_core::SectionEntry::Section(oxnote_core::Section {
        id: oxnote_core::SectionId::new(),
        name: "S".into(),
        color: None,
        pages: pages.into(),
      }));
    let mut store = Store::create(MemoryStorage::default(), nb.id, uuid::Uuid::from_u128(1)).unwrap();
    store.apply(into_ops(nb), 0).unwrap();
    let mut ed = Editor::new(store);
    ed.open_page(ids[0]).unwrap();
    let pen = PenInput::default();
    pen.set_tool(true, true, Some(InkStyle::pen()));
    let feed = |ed: &mut Editor<MemoryStorage>| {
      for e in pen.drain() {
        match e {
          PenEvent::Down(kind, s) => ed.pointer_down(kind, s),
          PenEvent::Move(s) => ed.pointer_move(&s),
          PenEvent::UpAt(t) => ed.pointer_up_at(t),
          PenEvent::PalmCancel => ed.palm_cancel(),
          e => panic!("{e:?}"),
        }
        .unwrap();
      }
    };
    let stored = |ed: &Editor<MemoryStorage>| {
      let ink = |b: &oxnote_core::Block| match &b.content {
        oxnote_core::BlockContent::Ink(ink) => ink.strokes.len(),
        _ => 0,
      };
      ed.page().unwrap().blocks.iter().map(ink).sum::<usize>()
    };
    type Command = fn(&mut Editor<MemoryStorage>);
    let commands: [(&str, Command); 5] = [
      ("undo", |ed| _ = ed.undo().unwrap()),
      ("undo again", |ed| _ = ed.undo().unwrap()),
      ("redo", |ed| _ = ed.redo().unwrap()),
      ("another tool", |ed| ed.set_tool(Tool::Eraser).unwrap()),
      ("the pen", |ed| ed.set_tool(Tool::Pen).unwrap()),
    ];
    let mut t = 0;
    let mut at = |kind: Option<PointerKind>| {
      t += 8;
      let s = Sample::with_pressure(t as f32, 40.0, 0.5, t);
      match kind {
        Some(kind) => pen.push(PenEvent::Down(kind, s)),
        None => pen.push(PenEvent::Move(vec![s])),
      }
      t
    };
    for _ in 0..2 {
      at(Some(PointerKind::Pen));
      let t = at(None);
      pen.push(PenEvent::UpAt(t));
    }
    at(Some(PointerKind::Pen));
    feed(&mut ed);
    for (name, command) in commands {
      command(&mut ed);
      at(None);
      feed(&mut ed);
      let wet = pen.wet().map(|w| w.points.len());
      assert_eq!(wet, ed.wet().map(|w| w.committed), "{name}");
      assert!(wet.is_some(), "{name}");
    }
    let before = stored(&ed);
    // another page: gone from both, and stored
    ed.open_page(ids[1]).unwrap();
    pen.forget_stroke();
    at(None);
    feed(&mut ed);
    assert!(pen.wet().is_none() && ed.wet().is_none());
    let end = at(None);
    pen.push(PenEvent::UpAt(end));
    feed(&mut ed);
    ed.open_page(ids[0]).unwrap();
    assert_eq!((before, stored(&ed)), (1, 2));

    // two fingers
    let mut router = InputRouter::new(TouchMode::Draw, true);
    router.down(5, Device::Touch, (0.0, 0.0), 0.0, Press::default());
    at(Some(PointerKind::Touch));
    feed(&mut ed);
    router.down(6, Device::Touch, (90.0, 0.0), 80.0, Press::default());
    for e in palm_events(router.take_palm(), true, false) {
      pen.push(e);
    }
    assert!(pen.wet().is_none());
    feed(&mut ed);
    assert!(ed.wet().is_none() && stored(&ed) == 2);
  }

  /// The lasso line the window procedure draws and the one of the editor, through the same events.
  #[test]
  fn the_lasso_line_and_the_editor_agree_after_every_command() {
    use oxnote_editor::{Editor, Tool};
    use oxnote_store::{MemoryStorage, Store, into_ops};
    let mut nb = oxnote_core::Notebook::new("t");
    let pages = [oxnote_core::Page::new("a"), oxnote_core::Page::new("b")];
    let ids = [pages[0].id, pages[1].id];
    nb.entries
      .push(oxnote_core::SectionEntry::Section(oxnote_core::Section {
        id: oxnote_core::SectionId::new(),
        name: "S".into(),
        color: None,
        pages: pages.into(),
      }));
    let mut store = Store::create(MemoryStorage::default(), nb.id, uuid::Uuid::from_u128(1)).unwrap();
    store.apply(into_ops(nb), 0).unwrap();
    let mut ed = Editor::new(store);
    ed.open_page(ids[0]).unwrap();
    // a dot to select
    ed.pointer_down(PointerKind::Pen, Sample::new(50.0, 50.0, 0)).unwrap();
    ed.pointer_move(&[Sample::new(52.0, 50.0, 8)]).unwrap();
    ed.pointer_up().unwrap();
    ed.set_tool(Tool::Lasso).unwrap();

    let pen = PenInput::default();
    pen.set_tool(true, true, None);
    pen.set_direct(true);
    pen.set_lasso(Lasso::On(None));
    // what the app does in drain_pen + apply_delta (without waiting for paint / sync_pen)
    let feed = |ed: &mut Editor<MemoryStorage>| {
      for e in pen.drain() {
        match e {
          PenEvent::Down(kind, s) => ed.pointer_down(kind, s),
          PenEvent::Move(s) => ed.pointer_move(&s),
          PenEvent::UpAt(t) => ed.pointer_up_at(t),
          PenEvent::Cancel => ed.pointer_cancel(),
          PenEvent::PalmCancel => ed.palm_cancel(),
          e => panic!("{e:?}"),
        }
        .unwrap();
        pen.sync_after_edit(ed, Some(Tool::Lasso), true, None);
      }
    };
    let agree = |ed: &Editor<MemoryStorage>, what: &str| {
      let wet = pen
        .wet()
        .map(|w| w.points.iter().map(|p| (p.x, p.y)).collect::<Vec<_>>());
      let path = ed
        .lasso_path()
        .map(|p| p.iter().map(|p| (p.x, p.y)).collect::<Vec<_>>());
      assert_eq!(wet, path, "{what}");
      wet.is_some()
    };
    let sample = |x: f32, y: f32| Sample::with_pressure(x, y, 0.7, (x + y) as u32);
    let down = |x: f32, y: f32| pen.push(PenEvent::Down(PointerKind::Pen, sample(x, y)));
    let line = |points: &[(f32, f32)]| pen.push(PenEvent::Move(points.iter().map(|p| sample(p.0, p.1)).collect()));
    feed(&mut ed);

    // around the dot; what the editor will show is there before it saw a thing
    down(20.0, 20.0);
    line(&[(80.0, 20.0), (80.0, 80.0)]);
    assert_eq!(pen.wet().unwrap().points.len(), 3);
    assert_eq!(pen.wet().unwrap(), guide(pen.wet().unwrap().points.iter().collect()));
    feed(&mut ed);
    assert!(agree(&ed, "drawn"));
    type Command = fn(&mut Editor<MemoryStorage>);
    let commands: [(&str, Command); 3] = [
      ("undo", |ed| _ = ed.undo().unwrap()),
      ("redo", |ed| _ = ed.redo().unwrap()),
      ("the lasso again", |ed| ed.set_tool(Tool::Lasso).unwrap()),
    ];
    for (i, (name, command)) in commands.into_iter().enumerate() {
      command(&mut ed);
      line(&[(70.0 - i as f32, 80.0)]);
      feed(&mut ed);
      assert!(agree(&ed, name), "{name}");
    }
    line(&[(20.0, 80.0)]);
    pen.push(PenEvent::UpAt(500));
    assert!(pen.wet().is_none());
    // down again before the editor saw the lift: nobody knows yet what is selected
    down(51.0, 50.0);
    assert!(pen.wet().is_none());
    feed(&mut ed);
    assert!(!agree(&ed, "drags what it selected") && ed.drag_offset().is_some());
    pen.push(PenEvent::Cancel);
    feed(&mut ed);

    // in the selection it drags, beside it a new line
    down(51.0, 50.0);
    line(&[(60.0, 50.0)]);
    assert!(pen.wet().is_none());
    feed(&mut ed);
    assert!(!agree(&ed, "drag") && ed.drag_offset().is_some());
    pen.push(PenEvent::Cancel);
    feed(&mut ed);
    // tap outside clears selection without a paint: next press inside the old bounds must draw a direct lasso line
    down(200.0, 200.0);
    pen.push(PenEvent::UpAt(600));
    feed(&mut ed);
    assert!(ed.selection_bounds().unwrap().is_none());
    down(51.0, 50.0);
    assert!(
      pen.wet().is_some(),
      "cleared selection allows direct lasso in old bounds"
    );
    pen.push(PenEvent::Cancel);
    feed(&mut ed);

    down(200.0, 200.0);
    feed(&mut ed);
    line(&[(210.0, 200.0)]);
    feed(&mut ed);
    assert!(agree(&ed, "direct line after clear"));
    // begun behind a lift the app had not seen: drawn by the app alone
    pen.push(PenEvent::Cancel);
    down(200.0, 200.0);
    feed(&mut ed);
    line(&[(210.0, 200.0)]);
    feed(&mut ed);
    assert!(pen.wet().is_none() && ed.lasso_path().is_some());
    for end in [PenEvent::Cancel, PenEvent::PalmCancel] {
      pen.push(PenEvent::Cancel);
      feed(&mut ed);
      down(200.0, 200.0);
      feed(&mut ed);
      assert!(agree(&ed, "a new line"));
      pen.push(end);
      assert!(pen.wet().is_none());
      feed(&mut ed);
      assert!(!agree(&ed, "cancelled"));
    }

    // the selection the pen knew of was not the editor's any more
    down(300.0, 300.0);
    assert!(pen.wet().is_some());
    pen.drain();
    pen.set_lassoing(false);
    assert!(pen.wet().is_none(), "the editor has no line");
    line(&[(310.0, 300.0)]);
    assert!(pen.wet().is_none());
    pen.drain();

    // another page
    down(20.0, 20.0);
    feed(&mut ed);
    assert!(agree(&ed, "before the switch"));
    ed.open_page(ids[1]).unwrap();
    pen.forget_stroke();
    line(&[(30.0, 20.0)]);
    feed(&mut ed);
    assert!(!agree(&ed, "after it"));

    // the eraser end, and the old way
    pen.push(PenEvent::Down(PointerKind::Eraser, sample(20.0, 20.0)));
    assert!(pen.wet().is_none());
    pen.push(PenEvent::Cancel);
    pen.drain();
    pen.set_direct(false);
    down(20.0, 20.0);
    assert!(pen.wet().is_none());
  }

  /// The page as a finger moves it in the window procedure is where the app takes it, whenever the app looks.
  #[test]
  fn a_page_moved_by_a_finger_is_where_the_app_comes_to() {
    let content = Some(Rect::new(0.0, 0.0, 900.0, 1500.0));
    let mut rng = 7u32;
    let mut random = |n: u32| {
      rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
      (rng >> 16) % n
    };
    let pen = PenInput::default();
    pen.set_direct(true);
    pen.set_content(content);
    let mut nav = oxnote_canvas::Navigator::default();
    nav.set_content(content);
    let mut app = View::new((800, 600), 1.5);
    pen.set_view(app);
    let apply = |app: &mut View, nav: &mut oxnote_canvas::Navigator| {
      for e in pen.drain() {
        if let PenEvent::View {
          dx,
          dy,
          factor,
          at,
          t_ms,
        } = e
        {
          match factor == 1.0 {
            true => nav.touch_pan(app, dx, dy, t_ms),
            false => {
              nav.pan(app, dx, dy);
              nav.zoom_by(app, factor, Point::new(at.0, at.1));
            }
          }
        }
      }
    };
    let (mut direct, mut clamped) = (0, 0);
    let mut t = 0.0;
    for _ in 0..5000 {
      t += 4.0;
      match random(8) {
        // the app takes what is there, and paints or not
        0 => apply(&mut app, &mut nav),
        1 => {
          apply(&mut app, &mut nav);
          let painted = app;
          // a sample that comes while it paints
          if random(2) == 0 {
            pen.push(PenEvent::View {
              dx: 3.25,
              dy: -7.5,
              factor: 1.0,
              at: (0.0, 0.0),
              t_ms: t,
            });
          }
          pen.set_view(painted);
        }
        k => {
          let factor = if k == 2 && random(6) == 0 { 1.01 } else { 1.0 };
          let before = pen.view();
          pen.push(PenEvent::View {
            dx: random(400) as f32 / 8.0 - 25.0,
            dy: random(400) as f32 / 8.0 - 25.0,
            factor,
            at: (300.0, 200.0),
            t_ms: t,
          });
          clamped += usize::from(pen.view() == before);
        }
      }
      if let Some(shown) = pen.moved_view() {
        let (mut then, mut nav) = (app, nav.clone());
        let queued = pen.events.borrow().clone();
        apply(&mut then, &mut nav);
        *pen.events.borrow_mut() = queued;
        assert_eq!(shown, then);
        direct += 1;
      }
    }
    assert!(direct > 2000 && clamped < 2000, "{direct} {clamped}");

    pen.set_direct(false);
    pen.set_view(app);
    pen.push(PenEvent::View {
      dx: 5.0,
      dy: 5.0,
      factor: 1.0,
      at: (0.0, 0.0),
      t_ms: t,
    });
    assert_eq!((pen.view(), pen.moved_view()), (Some(app), None), "the old way");
  }

  #[test]
  fn a_pan_draws_no_more_frames_than_the_display_shows() {
    let frame = Duration::from_micros(16_667);
    // digitizers of 60, 120, 240 and 1000 reports a second; a frame takes 1.5 or 20 ms
    for (every, cost) in [(16.6, 1.5), (8.3, 1.5), (4.2, 1.5), (1.0, 1.5), (4.2, 20.0)] {
      let (mut now, mut last, mut frames, mut late) = (0.0f64, None::<f64>, 0, 0.0f64);
      let n = (1000.0 / every) as usize;
      for i in 0..n {
        now = now.max(i as f64 * every);
        let since = last.map(|l| Duration::from_secs_f64((now - l) / 1000.0));
        if pan_frame(frame, since, false) == PanFrame::Draw {
          late = late.max(now - i as f64 * every);
          now += cost;
          last = Some(now);
          frames += 1;
        }
      }
      assert!(frames <= 67, "{frames} frames with a report every {every} ms");
      assert!(frames >= 25, "{frames} frames with a report every {every} ms");
      assert!(late <= cost + 1.0, "{late} ms behind the finger");
    }
  }

  #[test]
  fn a_pan_with_interleaved_app_paints_draws_at_most_one_frame_per_refresh() {
    let frame = Duration::from_micros(16_667);
    let period = 16.667f64;
    let min_gap = (frame * 9 / 10).as_secs_f64() * 1000.0 - 0.01;
    // digitizers of 60, 120, 240 and 1000 Hz; small and large pages; arbitrary GPUI vsync phases
    for (every, cost) in [(16.6, 1.5), (8.3, 1.5), (4.2, 1.5), (4.2, 12.0), (1.0, 1.5)] {
      for phase in [0.0, 2.0, 5.0, 8.3, 12.0, 15.0] {
        let mut now = 0.0f64;
        let mut last_present: Option<f64> = None;
        let mut shown = 0usize;
        let mut current = 0usize;
        let mut timer: Option<f64> = None;
        let mut frames = 0usize;
        let mut gpui_frames = 0usize;
        let mut min_seen_gap = f64::INFINITY;
        let n = (1000.0 / every) as usize;
        let mut next_sample = 1usize;
        let mut next_paint = phase;

        let present = |now: &mut f64,
                       last_present: &mut Option<f64>,
                       shown: &mut usize,
                       current: usize,
                       frames: &mut usize,
                       min_seen_gap: &mut f64| {
          if let Some(prev) = *last_present {
            *min_seen_gap = min_seen_gap.min(*now - prev);
          }
          *now += cost;
          *last_present = Some(*now);
          *shown = current;
          *frames += 1;
        };

        loop {
          let t_sample = (next_sample <= n).then_some(next_sample as f64 * every);
          let t_paint = (next_paint <= 1050.0).then_some(next_paint);
          let t_timer = timer;
          let Some(next) = [t_sample, t_paint, t_timer].into_iter().flatten().reduce(f64::min) else {
            break;
          };
          now = now.max(next);
          if t_sample == Some(next) {
            current = next_sample;
            next_sample += 1;
            let since = last_present.map(|l| Duration::from_secs_f64((now - l).max(0.0) / 1000.0));
            if shown != current {
              match pan_frame(frame, since, false) {
                PanFrame::Draw => {
                  timer = None;
                  present(
                    &mut now,
                    &mut last_present,
                    &mut shown,
                    current,
                    &mut frames,
                    &mut min_seen_gap,
                  );
                }
                PanFrame::After(wait) => {
                  timer = Some(now + wait.as_secs_f64() * 1000.0 + 1.0);
                }
              }
            }
          } else if t_timer == Some(next) {
            timer = None;
            let since = last_present.map(|l| Duration::from_secs_f64((now - l).max(0.0) / 1000.0));
            if shown != current {
              match pan_frame(frame, since, false) {
                PanFrame::Draw => {
                  present(
                    &mut now,
                    &mut last_present,
                    &mut shown,
                    current,
                    &mut frames,
                    &mut min_seen_gap,
                  );
                }
                PanFrame::After(wait) => {
                  timer = Some(now + wait.as_secs_f64() * 1000.0 + 1.0);
                }
              }
            }
          } else {
            next_paint += period;
            let since = last_present.map(|l| Duration::from_secs_f64((now - l).max(0.0) / 1000.0));
            if shown != current {
              match pan_frame(frame, since, false) {
                PanFrame::Draw => {
                  timer = None;
                  present(
                    &mut now,
                    &mut last_present,
                    &mut shown,
                    current,
                    &mut frames,
                    &mut min_seen_gap,
                  );
                  gpui_frames += 1;
                }
                PanFrame::After(wait) => {
                  timer = Some(now + wait.as_secs_f64() * 1000.0 + 1.0);
                }
              }
            }
          }
        }
        assert!(
          min_seen_gap >= min_gap,
          "double present: min gap {min_seen_gap:.2} ms < {min_gap:.2} ms (every={every}, cost={cost}, phase={phase})"
        );
        assert!(
          frames <= 68,
          "{frames} frames in 1s (every={every}, cost={cost}, phase={phase}, gpui={gpui_frames})"
        );
        assert_eq!(
          shown, n,
          "last sample must be shown (every={every}, cost={cost}, phase={phase})"
        );
      }
    }
    assert_eq!(
      pan_frame(frame, Some(Duration::ZERO), true),
      PanFrame::Draw,
      "urgent redraws never wait"
    );
  }

  /// The shared cases through `PenInput::route_pen`: pointer flags in, actions and events out.
  #[test]
  fn pen_buttons_arrive_as_the_shared_rule_says() {
    let file: serde_json::Value =
      serde_json::from_str(include_str!("../../oxnote-editor/contracts/pen-buttons.json")).unwrap();
    for case in file["cases"].as_array().unwrap() {
      let pen = PenInput::default();
      pen.set_tool(true, true, Some(InkStyle::pen()));
      let inking = Cell::new(None);
      let mut shows = false;
      for e in case["events"].as_array().unwrap() {
        let is = |name: &str| e[name].as_bool().unwrap_or(false);
        if let Some(report) = e.get("report") {
          pen.buttons(|b| b.reports(report.as_bool()));
        }
        let t = e["t"].as_u64().unwrap() as u32;
        let held = PenFlags::new(is("barrel"), is("eraser"));
        let down = inking.get().is_some();
        let phase = match e["tip"].as_str().unwrap() {
          _ if is("lost") => PenPhase::Cancel,
          "lands" => PenPhase::Down,
          "on" if !down => PenPhase::Down,
          "on" => PenPhase::Move,
          _ if down => PenPhase::Up,
          _ => PenPhase::Hover,
        };
        let action = pen.route_pen(1, phase, held, (10.0, 10.0), t, &inking);
        let mut end = None;
        for told in pen.drain() {
          match told {
            PenEvent::Erases(on) => shows = on,
            PenEvent::PenSeen | PenEvent::Up => {}
            PenEvent::Cancel | PenEvent::UpAt(_) => end = Some(told),
            other => panic!("{}: {other:?}", case["name"]),
          }
        }
        assert_eq!(shows, is("shows"), "{}: {e}", case["name"]);
        let expected_step = match e["step"].as_str().unwrap() {
          "air" => PenStep::Air,
          "begins" => PenStep::Begins,
          "goes_on" => PenStep::GoesOn,
          "restarts" => PenStep::Restarts,
          "switches" => PenStep::Switches,
          "lifts" => PenStep::Lifts,
          other => panic!("unknown step {other}"),
        };
        match action {
          PenAction::Pointer { step, .. } => assert_eq!(step, expected_step, "{}: {e}", case["name"]),
          PenAction::Hover(_) => assert_eq!(expected_step, PenStep::Air, "{}: {e}", case["name"]),
          PenAction::Cancelled => assert!(is("lost"), "{}: {e}", case["name"]),
          other => panic!("{}: unexpected {other:?} for {e}", case["name"]),
        }
        if !is("lost") {
          let expected_end = match expected_step {
            PenStep::Restarts => Some(PenEvent::Cancel),
            PenStep::Switches => Some(PenEvent::UpAt(t)),
            _ => None,
          };
          assert_eq!(end, expected_end, "{}: {e}", case["name"]);
        }
      }
    }
  }

  #[test]
  fn route_pen_owns_text_tool_contact_and_switches_both_ways() {
    let pen = PenInput::default();
    // Text tool: routed = true, tool = true, no ink style (so no wet ink is drawn)
    pen.set_tool(true, true, None);
    let inking = Cell::new(None);
    let s = |x: f32, t: u32| Sample::new(x, 20.0, t);
    let barrel = PenFlags::new(true, false);
    let eraser = PenFlags::new(false, true);
    let tip = PenFlags::default();

    // Hover with barrel shows eraser without starting a contact
    assert_eq!(
      pen.route_pen(7, PenPhase::Hover, barrel, (10.0, 20.0), 0, &inking),
      PenAction::Hover(PointerKind::Eraser)
    );
    assert_eq!(inking.get(), None);
    assert_eq!(pen.drain(), vec![PenEvent::PenSeen, PenEvent::Erases(true)]);

    // One contact: tip -> barrel -> tip -> barrel again -> lift (no promotion, one owner throughout)
    let a = pen.route_pen(7, PenPhase::Down, tip, (10.0, 20.0), 100, &inking);
    assert_eq!(
      a,
      PenAction::Pointer {
        kind: PointerKind::Pen,
        step: PenStep::Begins
      }
    );
    assert_eq!(inking.get(), Some(7));
    assert!(!pen.is_promoted(7));
    pen.push_pen(PointerKind::Pen, PenStep::Begins, vec![s(10.0, 100)], None);
    assert!(!pen.has_wet(), "text tool draws no wet ink");
    assert_eq!(
      pen.drain(),
      vec![PenEvent::Erases(false), PenEvent::Down(PointerKind::Pen, s(10.0, 100))]
    );

    // Tip -> barrel (> 50 ms -> Switches)
    let a = pen.route_pen(7, PenPhase::Move, barrel, (20.0, 20.0), 200, &inking);
    assert_eq!(
      a,
      PenAction::Pointer {
        kind: PointerKind::Eraser,
        step: PenStep::Switches
      }
    );
    pen.push_pen(PointerKind::Eraser, PenStep::Switches, vec![s(20.0, 200)], None);
    assert_eq!(
      pen.drain(),
      vec![
        PenEvent::Erases(true),
        PenEvent::UpAt(200),
        PenEvent::Down(PointerKind::Eraser, s(20.0, 200)),
      ]
    );

    // Barrel -> tip (> 50 ms -> Switches)
    let a = pen.route_pen(7, PenPhase::Move, tip, (30.0, 20.0), 300, &inking);
    assert_eq!(
      a,
      PenAction::Pointer {
        kind: PointerKind::Pen,
        step: PenStep::Switches
      }
    );
    pen.push_pen(PointerKind::Pen, PenStep::Switches, vec![s(30.0, 300)], None);
    assert_eq!(
      pen.drain(),
      vec![
        PenEvent::Erases(false),
        PenEvent::UpAt(300),
        PenEvent::Down(PointerKind::Pen, s(30.0, 300)),
      ]
    );

    // Second barrel press before lift (< 50 ms -> Restarts)
    let a = pen.route_pen(7, PenPhase::Move, barrel, (40.0, 20.0), 320, &inking);
    assert_eq!(
      a,
      PenAction::Pointer {
        kind: PointerKind::Eraser,
        step: PenStep::Restarts
      }
    );
    pen.push_pen(PointerKind::Eraser, PenStep::Restarts, vec![s(40.0, 320)], None);
    assert_eq!(
      pen.drain(),
      vec![
        PenEvent::Erases(true),
        PenEvent::Cancel,
        PenEvent::Down(PointerKind::Eraser, s(40.0, 320)),
      ]
    );

    // Lift ends contact and frees router
    let a = pen.route_pen(7, PenPhase::Up, tip, (40.0, 20.0), 400, &inking);
    assert_eq!(
      a,
      PenAction::Pointer {
        kind: PointerKind::Pen,
        step: PenStep::Lifts
      }
    );
    pen.push_pen(PointerKind::Pen, PenStep::Lifts, vec![], Some(400));
    assert_eq!(inking.get(), None);
    assert!(!pen.router.borrow().pressed(), "router clean after lift");
    assert_eq!(pen.drain(), vec![PenEvent::Erases(false), PenEvent::UpAt(400)]);

    // Eraser end down -> cancel cleans up router, inking, and buttons
    assert_eq!(
      pen.route_pen(8, PenPhase::Down, eraser, (10.0, 20.0), 500, &inking),
      PenAction::Pointer {
        kind: PointerKind::Eraser,
        step: PenStep::Begins
      }
    );
    assert_eq!(
      pen.route_pen(8, PenPhase::Cancel, tip, (10.0, 20.0), 530, &inking),
      PenAction::Cancelled
    );
    assert_eq!(inking.get(), None);
    assert!(!pen.router.borrow().pressed(), "router clean after cancel");
    assert_eq!(
      pen.drain(),
      vec![PenEvent::Erases(true), PenEvent::Erases(false), PenEvent::Cancel]
    );

    // Leave while active (missed lift) cancels contact and clears router and eraser indicator
    assert_eq!(
      pen.route_pen(9, PenPhase::Down, barrel, (10.0, 20.0), 600, &inking),
      PenAction::Pointer {
        kind: PointerKind::Eraser,
        step: PenStep::Begins
      }
    );
    pen.drain();
    assert_eq!(
      pen.route_pen(9, PenPhase::Leave, tip, (0.0, 0.0), 0, &inking),
      PenAction::Handled
    );
    assert_eq!(inking.get(), None);
    assert!(!pen.router.borrow().pressed(), "router clean after missed-lift leave");
    assert_eq!(pen.drain(), vec![PenEvent::Cancel, PenEvent::Erases(false)]);

    // Space held (routed = false): promotes contact to mouse, leaves router free, stays promoted until lift
    pen.set_tool(false, true, None);
    assert_eq!(
      pen.route_pen(10, PenPhase::Down, barrel, (10.0, 20.0), 700, &inking),
      PenAction::Promote
    );
    assert_eq!(inking.get(), None);
    assert!(pen.is_promoted(10));
    assert!(!pen.router.borrow().pressed(), "promoted pointer left router");
    assert!(pen.drain().is_empty(), "no eraser shown while Space is held");
    // Even if Space is released mid-pan, the promoted contact stays promoted until lift
    pen.set_tool(true, true, None);
    assert_eq!(
      pen.route_pen(10, PenPhase::Move, barrel, (20.0, 20.0), 720, &inking),
      PenAction::Promote
    );
    assert_eq!(
      pen.route_pen(10, PenPhase::Up, tip, (20.0, 20.0), 740, &inking),
      PenAction::Promote
    );
    assert!(!pen.is_promoted(10));
    // Next contact after lift is routed normally again
    assert_eq!(
      pen.route_pen(11, PenPhase::Down, tip, (10.0, 20.0), 800, &inking),
      PenAction::Pointer {
        kind: PointerKind::Pen,
        step: PenStep::Begins
      }
    );
    assert_eq!(
      pen.route_pen(11, PenPhase::Cancel, tip, (10.0, 20.0), 810, &inking),
      PenAction::Cancelled
    );
    pen.drain();

    // Second pen while first pen is down is swallowed without disrupting the active contact
    assert_eq!(
      pen.route_pen(12, PenPhase::Down, tip, (10.0, 20.0), 900, &inking),
      PenAction::Pointer {
        kind: PointerKind::Pen,
        step: PenStep::Begins
      }
    );
    assert_eq!(
      pen.route_pen(13, PenPhase::Down, barrel, (50.0, 50.0), 910, &inking),
      PenAction::Handled
    );
    assert_eq!(inking.get(), Some(12));
    assert_eq!(
      pen.route_pen(12, PenPhase::Up, tip, (15.0, 20.0), 950, &inking),
      PenAction::Pointer {
        kind: PointerKind::Pen,
        step: PenStep::Lifts
      }
    );
    assert_eq!(inking.get(), None);
    assert!(!pen.router.borrow().pressed());
  }

  #[test]
  fn page_or_tool_change_silences_contact_until_lift() {
    let pen = PenInput::default();
    pen.set_tool(true, true, None);
    let inking = Cell::new(None);
    let tip = PenFlags::default();
    let barrel = PenFlags::new(true, false);

    // Tip down -> forget_stroke (page/notebook change) -> pressing barrel stays silent until lift
    assert_eq!(
      pen.route_pen(1, PenPhase::Down, tip, (10.0, 20.0), 100, &inking),
      PenAction::Pointer {
        kind: PointerKind::Pen,
        step: PenStep::Begins,
      }
    );
    pen.drain();
    pen.forget_stroke();
    pen.drain();
    assert_eq!(
      pen.route_pen(1, PenPhase::Move, barrel, (20.0, 20.0), 200, &inking),
      PenAction::Handled,
      "barrel press after page change must stay silent"
    );
    assert_eq!(
      pen.route_pen(1, PenPhase::Move, tip, (30.0, 20.0), 300, &inking),
      PenAction::Handled,
      "barrel release after page change must stay silent"
    );
    assert!(pen.drain().is_empty(), "no Down/UpAt/Erases emitted while silenced");
    assert_eq!(
      pen.route_pen(1, PenPhase::Up, tip, (30.0, 20.0), 350, &inking),
      PenAction::Handled
    );
    assert_eq!(inking.get(), None);
    assert!(!pen.router.borrow().pressed());
    assert!(pen.drain().is_empty(), "silenced lift emits no UpAt on the new page");

    // Barrel down -> forget_stroke -> releasing barrel and pressing again stays silent until lift
    assert_eq!(
      pen.route_pen(2, PenPhase::Down, barrel, (10.0, 20.0), 400, &inking),
      PenAction::Pointer {
        kind: PointerKind::Eraser,
        step: PenStep::Begins,
      }
    );
    pen.drain();
    pen.forget_stroke();
    assert_eq!(pen.drain(), vec![PenEvent::Erases(false)]);
    assert_eq!(
      pen.route_pen(2, PenPhase::Move, tip, (20.0, 20.0), 500, &inking),
      PenAction::Handled
    );
    assert_eq!(
      pen.route_pen(2, PenPhase::Move, barrel, (30.0, 20.0), 600, &inking),
      PenAction::Handled
    );
    assert!(pen.drain().is_empty());
    assert_eq!(
      pen.route_pen(2, PenPhase::Up, tip, (30.0, 20.0), 650, &inking),
      PenAction::Handled
    );
    assert_eq!(inking.get(), None);
    assert!(!pen.router.borrow().pressed());

    // Next fresh contact after lift works normally
    assert_eq!(
      pen.route_pen(3, PenPhase::Down, tip, (10.0, 20.0), 700, &inking),
      PenAction::Pointer {
        kind: PointerKind::Pen,
        step: PenStep::Begins,
      }
    );
    assert_eq!(
      pen.route_pen(3, PenPhase::Up, tip, (10.0, 20.0), 720, &inking),
      PenAction::Pointer {
        kind: PointerKind::Pen,
        step: PenStep::Lifts,
      }
    );
  }

  #[test]
  fn capture_lost_with_barrel_clears_eraser_indicator() {
    let pen = PenInput::default();
    pen.set_tool(true, true, None);
    let inking = Cell::new(None);
    let barrel = PenFlags::new(true, false);

    assert_eq!(
      pen.route_pen(4, PenPhase::Down, barrel, (10.0, 20.0), 100, &inking),
      PenAction::Pointer {
        kind: PointerKind::Eraser,
        step: PenStep::Begins,
      }
    );
    assert_eq!(pen.drain(), vec![PenEvent::PenSeen, PenEvent::Erases(true)]);
    assert!(pen.capture_lost(4, &inking));
    assert_eq!(inking.get(), None);
    assert!(!pen.router.borrow().pressed());
    assert_eq!(
      pen.drain(),
      vec![PenEvent::Erases(false), PenEvent::Cancel],
      "lost capture clears PenButtons::shown (Erases(false)) and cancels"
    );
    // Pressing barrel on a subsequent hover re-emits Erases(true)
    assert_eq!(
      pen.route_pen(4, PenPhase::Hover, barrel, (15.0, 20.0), 200, &inking),
      PenAction::Hover(PointerKind::Eraser)
    );
    assert_eq!(pen.drain(), vec![PenEvent::Erases(true)]);
  }

  #[test]
  fn second_pen_never_changes_toolbar_or_promotes() {
    let pen = PenInput::default();
    pen.set_tool(true, true, None);
    let inking = Cell::new(None);
    let tip = PenFlags::default();
    let barrel = PenFlags::new(true, false);

    // Pen 1 lands with tip (no eraser shown)
    assert_eq!(
      pen.route_pen(1, PenPhase::Down, tip, (10.0, 20.0), 100, &inking),
      PenAction::Pointer {
        kind: PointerKind::Pen,
        step: PenStep::Begins,
      }
    );
    assert_eq!(pen.drain(), vec![PenEvent::PenSeen]);

    // Pen 2 lands, moves, lifts, and leaves with barrel held: swallowed, never promotes, never flashes Erases
    assert_eq!(
      pen.route_pen(2, PenPhase::Down, barrel, (50.0, 50.0), 120, &inking),
      PenAction::Handled
    );
    assert_eq!(
      pen.route_pen(2, PenPhase::Move, barrel, (60.0, 50.0), 140, &inking),
      PenAction::Handled,
      "second pen move must not Promote"
    );
    assert_eq!(
      pen.route_pen(2, PenPhase::Up, barrel, (60.0, 50.0), 160, &inking),
      PenAction::Handled
    );
    assert_eq!(
      pen.route_pen(2, PenPhase::Leave, tip, (0.0, 0.0), 170, &inking),
      PenAction::Handled
    );
    assert!(pen.drain().is_empty(), "second pen must emit no Erases or Cancel");
    assert_eq!(inking.get(), Some(1));

    // Pen 1 switches to barrel, then Pen 2 leaves / loses capture: Pen 1 keeps Erases(true) and ownership
    assert_eq!(
      pen.route_pen(1, PenPhase::Move, barrel, (20.0, 20.0), 200, &inking),
      PenAction::Pointer {
        kind: PointerKind::Eraser,
        step: PenStep::Switches,
      }
    );
    assert_eq!(pen.drain(), vec![PenEvent::Erases(true), PenEvent::UpAt(200)]);
    assert_eq!(
      pen.route_pen(2, PenPhase::Hover, tip, (80.0, 80.0), 210, &inking),
      PenAction::Handled
    );
    assert_eq!(
      pen.route_pen(2, PenPhase::Leave, tip, (0.0, 0.0), 220, &inking),
      PenAction::Handled
    );
    assert!(!pen.capture_lost(2, &inking));
    assert!(
      pen.drain().is_empty(),
      "second pen leave/capture_lost must not clear pen 1"
    );
    assert_eq!(inking.get(), Some(1));

    // Pen 1 lifts cleanly
    assert_eq!(
      pen.route_pen(1, PenPhase::Up, tip, (25.0, 20.0), 260, &inking),
      PenAction::Pointer {
        kind: PointerKind::Pen,
        step: PenStep::Lifts,
      }
    );
    assert_eq!(inking.get(), None);
    assert!(!pen.router.borrow().pressed());
    assert_eq!(pen.drain(), vec![PenEvent::Erases(false)]);
  }

  #[test]
  fn a_finger_is_told_from_a_pen_and_a_mouse() {
    assert_eq!(signed_by(0xff51_5780), By::Finger);
    assert_eq!(signed_by(0xff51_578c), By::Finger);
    assert_eq!(signed_by(0xff51_5702), By::Pen);
    assert_eq!(signed_by(0), By::Mouse);
    assert_eq!(signed_by(0x80), By::Mouse);
  }

  #[test]
  fn the_tool_shown_follows_the_hovering_pen() {
    let pen = PenInput::default();
    let kind = || pen.buttons(|b| b.kind(PenFlags::default()));
    pen.set_tool(true, true, Some(InkStyle::pen()));
    pen.buttons(|b| b.reports(Some(true)));
    pen.show_kind(kind());
    pen.show_kind(kind());
    pen.buttons(|b| b.reports(Some(false)));
    pen.show_kind(kind());
    assert_eq!(pen.drain(), [PenEvent::Erases(true), PenEvent::Erases(false)]);
    pen.set_tool(false, true, None);
    pen.show_kind(PointerKind::Eraser);
    assert!(pen.drain().is_empty(), "the pen acts as the mouse");
  }

  #[test]
  fn slow_frames_do_not_queue_up_behind_the_pen() {
    // 2.5 s of samples every 2.8 ms, 12 ms a frame
    let (mut now, mut last, mut frames) = (0.0f64, None, 0);
    for i in 0..900 {
      let sent = i as f64 * 2.8;
      now = now.max(sent);
      let more = i < 899 && (i + 1) as f64 * 2.8 <= now;
      if draws_now(more, last.map(|l| Duration::from_secs_f64((now - l) / 1000.0))) {
        last = Some(now);
        now += 12.0;
        frames += 1;
      }
    }
    assert!(now - 899.0 * 2.8 < 50.0, "caught up at the lift, {now} ms");
    assert!(frames > 100, "and drew all along: {frames} frames");
    assert!(
      draws_now(false, Some(Duration::ZERO)),
      "the last sample is always drawn"
    );
  }

  #[test]
  fn touchpad_steps_are_pans_or_pinches() {
    let start = [1.0, 0.0, 0.0];
    assert_eq!(pad_gesture(start, start), None);
    assert_eq!(pad_gesture(start, [1.0, 3.0, -4.5]), Some(PadGesture::Pan(3.0, -4.5)));
    // the content shifts with every pinch step
    assert_eq!(
      pad_gesture([1.0, 3.0, 0.0], [1.02, -7.0, 2.0]),
      Some(PadGesture::Pinch(1.02))
    );
    assert_eq!(
      pad_gesture([1.5, -7.0, 2.0], [1.5, -9.0, 2.0]),
      None,
      "no pan while pinched"
    );
    assert_eq!(pad_gesture(start, [0.0, 0.0, 0.0]), None);
    assert_eq!(pad_gesture(start, [f32::NAN, 0.0, 0.0]), None);
    assert_eq!(pad_gesture(start, [1.0, f32::NAN, 0.0]), None);
  }

  #[test]
  fn digitizer_bits() {
    assert!(digitizer_has_pen(0xC5));
    assert!(!digitizer_has_pen(0xC0 | 0x01));
    assert!(digitizer_has_pen(0x08));
  }

  #[test]
  fn pen_input_default_routes_touch() {
    assert!(PenInput::default().touch_routed());
  }

  #[test]
  fn text_tool_two_fingers_pan_and_zoom_with_touch_draw() {
    let pen = PenInput::default();
    pen.set_touch(TouchMode::Draw, true);
    // Text tool: pen acts as mouse (routed = false), tool = true, touch_routed = true, no ink style
    pen.set_tool(false, true, None);
    pen.set_touch_routed(true);
    let view = View::new((800, 600), 1.0);
    pen.set_view(view);
    let inking = Cell::new(None);

    let feed = |id: u32, phase: TouchPhase, at: (f32, f32), t: f64, mm: Option<f32>| -> TouchAction {
      let action = pen.route_touch(id, phase, at, t, mm, &inking);
      if action == TouchAction::Pointer {
        let p = view.to_page(Point::new(at.0, at.1));
        let s = Sample::new(p.x, p.y, t as u32);
        match phase {
          TouchPhase::Down => {
            inking.set(Some(id));
            pen.push(PenEvent::Down(PointerKind::Touch, s));
          }
          TouchPhase::Move => pen.push(PenEvent::Move(vec![s])),
          TouchPhase::Up => {
            inking.set(None);
            pen.push(PenEvent::UpAt(s.t_ms));
          }
          TouchPhase::Cancel => {
            inking.set(None);
            pen.push(PenEvent::Cancel);
          }
        }
      }
      action
    };

    // 1. Early second finger (< 300 ms): cancels first finger and pans/zooms, never promotes
    assert_eq!(
      feed(1, TouchPhase::Down, (100.0, 100.0), 1000.0, None),
      TouchAction::Pointer
    );
    assert_eq!(
      feed(1, TouchPhase::Move, (125.0, 100.0), 1050.0, None),
      TouchAction::Pointer
    );
    assert_eq!(
      feed(2, TouchPhase::Down, (225.0, 100.0), 1100.0, None),
      TouchAction::Handled
    );
    assert_eq!(inking.get(), None);
    assert_eq!(
      feed(1, TouchPhase::Move, (75.0, 100.0), 1120.0, None),
      TouchAction::Moved
    );
    assert_eq!(
      feed(2, TouchPhase::Move, (275.0, 100.0), 1120.0, None),
      TouchAction::Moved
    );
    // third finger ignored during pinch
    assert_eq!(
      feed(3, TouchPhase::Down, (300.0, 300.0), 1130.0, None),
      TouchAction::Handled
    );
    assert_eq!(
      feed(3, TouchPhase::Move, (320.0, 300.0), 1135.0, None),
      TouchAction::Handled
    );
    assert_eq!(
      feed(3, TouchPhase::Up, (320.0, 300.0), 1140.0, None),
      TouchAction::Handled
    );
    assert_eq!(
      feed(1, TouchPhase::Up, (75.0, 100.0), 1150.0, None),
      TouchAction::Handled
    );
    assert_eq!(
      feed(2, TouchPhase::Up, (275.0, 100.0), 1160.0, None),
      TouchAction::Handled
    );
    let events = pen.drain();
    assert!(
      events.contains(&PenEvent::PalmCancel),
      "first finger cancelled: {events:?}"
    );
    assert!(
      events
        .iter()
        .any(|e| matches!(e, PenEvent::View { factor, .. } if *factor > 1.2)),
      "pinch zoomed: {events:?}"
    );
    // Drive TextTouch over the same events: zero text edits
    let mut tt: Option<TextTouch> = None;
    for e in events {
      let effect = match e {
        PenEvent::Down(PointerKind::Touch, s) => {
          tt = Some(TextTouch::down(s));
          TextTouchEffect::None
        }
        PenEvent::Move(samples) => tt.as_mut().map_or(TextTouchEffect::None, |t| t.moved(&samples, &view)),
        PenEvent::Up | PenEvent::UpAt(_) => tt.take().map_or(TextTouchEffect::None, TextTouch::up),
        PenEvent::PalmCancel | PenEvent::Cancel => {
          tt = None;
          TextTouchEffect::None
        }
        _ => TextTouchEffect::None,
      };
      assert_eq!(effect, TextTouchEffect::None, "no stray text action during early pinch");
    }

    // 2. First finger stays within 16 px + second finger after > 300 ms: cancels and zooms, no text edit
    assert_eq!(
      feed(1, TouchPhase::Down, (100.0, 100.0), 2000.0, None),
      TouchAction::Pointer
    );
    assert_eq!(
      feed(1, TouchPhase::Move, (110.0, 100.0), 2200.0, None),
      TouchAction::Pointer
    );
    assert_eq!(
      feed(2, TouchPhase::Down, (210.0, 100.0), 2600.0, None),
      TouchAction::Handled
    );
    assert_eq!(inking.get(), None);
    assert_eq!(
      feed(2, TouchPhase::Move, (310.0, 100.0), 2620.0, None),
      TouchAction::Moved
    );
    assert_eq!(
      feed(1, TouchPhase::Up, (110.0, 100.0), 2640.0, None),
      TouchAction::Handled
    );
    assert_eq!(
      feed(2, TouchPhase::Up, (310.0, 100.0), 2650.0, None),
      TouchAction::Handled
    );
    let events = pen.drain();
    assert!(events.contains(&PenEvent::PalmCancel));
    assert!(
      events
        .iter()
        .any(|e| matches!(e, PenEvent::View { factor, .. } if (*factor - 2.0).abs() < 0.01)),
      "{events:?}"
    );
    let mut tt: Option<TextTouch> = None;
    for e in events {
      let effect = match e {
        PenEvent::Down(PointerKind::Touch, s) => {
          tt = Some(TextTouch::down(s));
          TextTouchEffect::None
        }
        PenEvent::Move(samples) => tt.as_mut().map_or(TextTouchEffect::None, |t| t.moved(&samples, &view)),
        PenEvent::Up | PenEvent::UpAt(_) => tt.take().map_or(TextTouchEffect::None, TextTouch::up),
        PenEvent::PalmCancel | PenEvent::Cancel => {
          tt = None;
          TextTouchEffect::None
        }
        _ => TextTouchEffect::None,
      };
      assert_eq!(effect, TextTouchEffect::None, "no stray text action during late pinch");
    }

    // 3. First finger drags > 16 px past 300 ms + second finger: text selection stays, second finger ignored
    let mut effects = Vec::new();
    let mut tt: Option<TextTouch> = None;
    let mut drain_text = || {
      let events = pen.drain();
      assert!(!events.contains(&PenEvent::PalmCancel));
      assert!(!events.iter().any(|e| matches!(e, PenEvent::View { .. })));
      for e in events {
        let effect = match e {
          PenEvent::Down(PointerKind::Touch, s) => {
            tt = Some(TextTouch::down(s));
            TextTouchEffect::None
          }
          PenEvent::Move(samples) => tt.as_mut().map_or(TextTouchEffect::None, |t| t.moved(&samples, &view)),
          PenEvent::Up | PenEvent::UpAt(_) => tt.take().map_or(TextTouchEffect::None, TextTouch::up),
          _ => TextTouchEffect::None,
        };
        if effect != TextTouchEffect::None {
          effects.push(effect);
        }
      }
    };
    assert_eq!(
      feed(1, TouchPhase::Down, (100.0, 100.0), 4000.0, None),
      TouchAction::Pointer
    );
    drain_text();
    assert_eq!(
      feed(1, TouchPhase::Move, (150.0, 100.0), 4350.0, None),
      TouchAction::Pointer
    );
    drain_text();
    assert_eq!(
      feed(2, TouchPhase::Down, (300.0, 100.0), 4400.0, None),
      TouchAction::Handled
    );
    assert_eq!(inking.get(), Some(1), "first finger stays active");
    assert_eq!(
      feed(2, TouchPhase::Move, (350.0, 100.0), 4420.0, None),
      TouchAction::Handled
    );
    assert_eq!(
      feed(1, TouchPhase::Move, (180.0, 100.0), 4450.0, None),
      TouchAction::Pointer
    );
    drain_text();
    assert_eq!(
      feed(2, TouchPhase::Up, (350.0, 100.0), 4460.0, None),
      TouchAction::Handled
    );
    assert_eq!(
      feed(1, TouchPhase::Up, (180.0, 100.0), 4500.0, None),
      TouchAction::Pointer
    );
    drain_text();
    assert_eq!(
      effects,
      vec![
        TextTouchEffect::Select {
          from: view.to_page(Point::new(100.0, 100.0)),
          to: view.to_page(Point::new(150.0, 100.0)),
        },
        TextTouchEffect::Extend(view.to_page(Point::new(180.0, 100.0))),
      ]
    );

    // 4. Single-finger tap (with small jitter) -> Tap; fast single-finger drag (< 300 ms) -> Select on lift
    let mut tt = TextTouch::down(Sample::new(100.0, 100.0, 6000));
    assert_eq!(
      tt.moved(&[Sample::new(102.0, 101.0, 6020)], &view),
      TextTouchEffect::None
    );
    assert_eq!(tt.up(), TextTouchEffect::Tap(Point::new(100.0, 100.0)));

    let mut tt = TextTouch::down(Sample::new(100.0, 100.0, 7000));
    assert_eq!(
      tt.moved(&[Sample::new(140.0, 100.0, 7100)], &view),
      TextTouchEffect::None
    );
    assert_eq!(
      tt.up(),
      TextTouchEffect::Select {
        from: Point::new(100.0, 100.0),
        to: Point::new(140.0, 100.0),
      }
    );

    // 5. Palm (> 20 mm) on down ignored; finger growing into palm cancels without text edit
    assert_eq!(
      feed(1, TouchPhase::Down, (100.0, 100.0), 8000.0, Some(25.0)),
      TouchAction::Handled
    );
    assert!(pen.drain().is_empty());
    assert_eq!(
      feed(1, TouchPhase::Down, (100.0, 100.0), 8100.0, Some(10.0)),
      TouchAction::Pointer
    );
    assert_eq!(
      feed(1, TouchPhase::Move, (105.0, 100.0), 8120.0, Some(25.0)),
      TouchAction::Handled
    );
    assert_eq!(inking.get(), None);
    assert!(pen.drain().contains(&PenEvent::PalmCancel));
    assert_eq!(
      feed(1, TouchPhase::Up, (105.0, 100.0), 8150.0, Some(25.0)),
      TouchAction::Handled
    );

    // 6. Pen down + finger: finger ignored; Space held (touch_routed = false) promotes to mouse
    pen
      .router
      .borrow_mut()
      .down(9, Device::Pen, (50.0, 50.0), 9000.0, Press::default());
    assert_eq!(
      feed(1, TouchPhase::Down, (200.0, 200.0), 9050.0, None),
      TouchAction::Handled
    );
    pen.router.borrow_mut().up(9);
    pen.router.borrow_mut().pen_leave();
    pen.set_touch_routed(false);
    assert_eq!(
      feed(1, TouchPhase::Down, (200.0, 200.0), 9500.0, None),
      TouchAction::Promote
    );
    assert_eq!(
      feed(1, TouchPhase::Move, (210.0, 200.0), 9520.0, None),
      TouchAction::Promote
    );
    assert_eq!(
      feed(1, TouchPhase::Up, (210.0, 200.0), 9550.0, None),
      TouchAction::Promote
    );
  }

  #[test]
  fn capture_lost_and_cancel_unwedge_router_inking_and_text_touch() {
    let pen = PenInput::default();
    pen.set_touch(TouchMode::Draw, true);
    pen.set_tool(false, true, None);
    let view = View::new((800, 600), 1.0);
    pen.set_view(view);
    let inking = Cell::new(None);

    // Capture loss during single-finger Text touch clears router, inking, and emits Cancel
    assert_eq!(
      pen.route_touch(10, TouchPhase::Down, (100.0, 100.0), 1000.0, None, &inking),
      TouchAction::Pointer
    );
    inking.set(Some(10));
    pen.push(PenEvent::Down(PointerKind::Touch, Sample::new(75.0, 75.0, 1000)));
    pen.drain();
    assert!(pen.capture_lost(10, &inking));
    assert_eq!(inking.get(), None);
    assert!(!pen.router.borrow().pressed(), "router unwedged");
    assert_eq!(pen.drain(), vec![PenEvent::Cancel]);
    // Subsequent touch works normally
    assert_eq!(
      pen.route_touch(11, TouchPhase::Down, (120.0, 120.0), 1200.0, None, &inking),
      TouchAction::Pointer
    );
    inking.set(Some(11));
    // TouchPhase::Cancel also clears router and lets host emit Cancel
    assert_eq!(
      pen.route_touch(11, TouchPhase::Cancel, (120.0, 120.0), 1250.0, None, &inking),
      TouchAction::Pointer
    );
    inking.set(None);
    pen.push(PenEvent::Cancel);
    assert!(!pen.router.borrow().pressed());
    assert_eq!(pen.drain(), vec![PenEvent::Cancel]);

    // Capture loss during wet ink stroke clears wet ink as well
    pen.set_tool(true, true, Some(InkStyle::pen()));
    assert_eq!(
      pen.route_touch(12, TouchPhase::Down, (100.0, 100.0), 2000.0, None, &inking),
      TouchAction::Pointer
    );
    inking.set(Some(12));
    pen.push(PenEvent::Down(PointerKind::Touch, Sample::new(75.0, 75.0, 2000)));
    assert!(pen.has_wet());
    assert!(pen.capture_lost(12, &inking));
    assert_eq!(inking.get(), None);
    assert!(!pen.has_wet(), "wet ink cleared on capture loss");
    assert!(!pen.router.borrow().pressed());
    pen.drain();

    // Capture loss during one-finger pan removes finger without emitting Release (no fling)
    pen.set_touch(TouchMode::Pan, true);
    assert_eq!(
      pen.route_touch(13, TouchPhase::Down, (100.0, 100.0), 3000.0, None, &inking),
      TouchAction::Handled
    );
    assert_eq!(
      pen.route_touch(13, TouchPhase::Move, (140.0, 100.0), 3020.0, None, &inking),
      TouchAction::Moved
    );
    pen.drain();
    assert!(pen.capture_lost(13, &inking));
    assert!(!pen.router.borrow().pressed());
    assert!(pen.drain().is_empty(), "capture loss never flings");

    // Capture loss for a promoted pointer forgets it and returns false so Windows cleans up mouse state
    pen.set_touch(TouchMode::Draw, true);
    pen.set_touch_routed(false);
    assert_eq!(
      pen.route_touch(14, TouchPhase::Down, (100.0, 100.0), 4000.0, None, &inking),
      TouchAction::Promote
    );
    assert!(!pen.capture_lost(14, &inking));
    assert!(!pen.promoted(14, false));

    // Duplicate capture_lost / leave after lift is a harmless no-op
    assert!(!pen.capture_lost(14, &inking));
    assert!(pen.drain().is_empty());
  }

  #[test]
  fn text_touch_ignored_swallows_events_and_view_origin_shift_keeps_tap() {
    let mut view = View::new((800, 600), 1.0);
    let mut tt = TextTouch::Ignored;
    assert_eq!(
      tt.moved(&[Sample::new(200.0, 100.0, 5000)], &view),
      TextTouchEffect::None
    );
    assert_eq!(tt.up(), TextTouchEffect::None);

    // Shifting view.origin mid-Pending must not make a stationary finger look like a drag
    let mut tt = TextTouch::down(Sample::new(100.0, 100.0, 1000));
    view.origin = Point::new(50.0, 50.0);
    assert_eq!(
      tt.moved(&[Sample::new(101.0, 100.0, 1500)], &view),
      TextTouchEffect::None
    );
    assert_eq!(tt.up(), TextTouchEffect::Tap(Point::new(100.0, 100.0)));
  }
}
