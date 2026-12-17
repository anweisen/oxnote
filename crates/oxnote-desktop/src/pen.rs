//! Pen and touch input that arrives outside GPUI (Windows `WM_POINTER` in the canvas child window): the window
//! procedure routes it ([`InputRouter`]), queues it here and wakes a GPUI task, which feeds it to the editor like mouse
//! input or moves the view.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use oxnote_canvas::View;
use oxnote_core::{InkPoint, Stroke, StrokeId};
use oxnote_editor::InkStyle;
use oxnote_editor::route::{InputRouter, Route, TouchMode};
use oxnote_editor::{PointerKind, Sample};

#[derive(Clone, Debug, PartialEq)]
pub enum PenEvent {
  Down(PointerKind, Sample),
  Move(Vec<Sample>),
  Up,
  Cancel,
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
  /// A pen or finger touched the canvas: navigation animations stop.
  Contact,
  /// The first pen was seen: touch may have switched from drawing to panning.
  PenSeen,
}

/// Shared between the window procedure and the GPUI side, on the UI thread.
#[derive(Default)]
pub struct PenInput {
  events: RefCell<VecDeque<PenEvent>>,
  waker: RefCell<Option<Waker>>,
  /// The view the canvas last showed, to map pixels to page points.
  view: Cell<Option<View>>,
  /// Pen input goes to the editor (any tool but text, also the hand); otherwise it acts as a mouse.
  routed: Cell<bool>,
  /// Style of the current ink tool, to draw the stroke in progress without waiting for GPUI.
  style: Cell<Option<InkStyle>>,
  /// The stroke in progress as drawn from the window procedure.
  wet: RefCell<Option<Stroke>>,
  /// A tool other than the hand is selected (touch may draw or act as the mouse).
  tool: Cell<bool>,
  pub router: RefCell<InputRouter>,
  /// Pointers handed to Windows to act as the mouse: their messages bypass the router until they lift.
  promoted: RefCell<Vec<u32>>,
}

impl PenInput {
  pub fn set_view(&self, view: View) {
    self.view.set(Some(view));
  }

  pub fn view(&self) -> Option<View> {
    self.view.get()
  }

  /// What the pen does now: `routed` sends it to the editor, `tool` is a tool other than the hand, `style` lets the
  /// window procedure draw the stroke.
  pub fn set_tool(&self, routed: bool, tool: bool, style: Option<InkStyle>) {
    self.routed.set(routed);
    self.tool.set(tool);
    self.style.set(style);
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

  /// A pointer that went down acts as the mouse: it leaves the router, so the mouse messages Windows makes from it
  /// can be routed.
  pub fn promote(&self, id: u32) {
    self.router.borrow_mut().up(id);
    self.promoted.borrow_mut().push(id);
  }

  /// Whether `id` acts as the mouse; `ends` (it lifted, was cancelled or left) forgets it.
  pub fn promoted(&self, id: u32, ends: bool) -> bool {
    let mut promoted = self.promoted.borrow_mut();
    let Some(i) = promoted.iter().position(|p| *p == id) else {
      return false;
    };
    if ends {
      promoted.swap_remove(i);
    }
    true
  }

  pub fn push(&self, e: PenEvent) {
    {
      let mut wet = self.wet.borrow_mut();
      match &e {
        PenEvent::Down(kind, s) => {
          *wet = self
            .style
            .get()
            .filter(|_| *kind != PointerKind::Eraser)
            .map(|style| Stroke {
              id: StrokeId(uuid::Uuid::nil()),
              tool: style.tool,
              color: style.color,
              width: style.width,
              fit_to_curve: false,
              points: vec![point(s)].into(),
            })
        }
        PenEvent::Move(samples) => {
          if let Some(w) = wet.as_mut() {
            w.points.extend(samples.iter().filter(|s| !s.predicted).map(point));
          }
        }
        PenEvent::Up | PenEvent::Cancel => *wet = None,
        PenEvent::View { .. } | PenEvent::Release { .. } | PenEvent::Contact | PenEvent::PenSeen => {}
      }
    }
    self.events.borrow_mut().push_back(e);
    if let Some(w) = self.waker.borrow_mut().take() {
      w.wake();
    }
  }

  /// The stroke in progress, as far as the window procedure has seen it.
  pub fn wet(&self) -> Option<Stroke> {
    self.wet.borrow().clone()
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

/// What ends the gesture a new contact takes over from (`route` from [`InputRouter::down`]): a stroke drawn in the
/// window procedure (`inking`, a palm that landed first) is cancelled, a mouse gesture (handled by GPUI) is ended.
pub fn takeover(route: Route, inking: bool) -> Option<PenEvent> {
  match route {
    Route::CancelThenPointer if inking => Some(PenEvent::Cancel),
    Route::EndThenPointer => Some(PenEvent::Up),
    _ => None,
  }
}

/// `oxnote/input` next to the device id: the touch mode and whether this device has seen a pen.
fn touch_file() -> Option<std::path::PathBuf> {
  oxnote_store::local::device_id_file().map(|p| p.with_file_name("input"))
}

/// The touch setting of this device: `touch=auto|draw|pan` and `pen=1` lines.
pub fn parse_touch(text: &str) -> (TouchMode, bool) {
  let mut out = (TouchMode::Auto, false);
  for line in text.lines() {
    match line.split_once('=') {
      Some(("touch", v)) => out.0 = TouchMode::parse(v).unwrap_or_default(),
      Some(("pen", v)) => out.1 = v.trim() == "1",
      _ => {}
    }
  }
  out
}

pub fn load_touch() -> (TouchMode, bool) {
  touch_file()
    .and_then(|p| std::fs::read_to_string(p).ok())
    .map_or((TouchMode::Auto, false), |t| parse_touch(&t))
}

/// Best effort: without a config directory the setting lasts until the app closes.
pub fn save_touch(router: &InputRouter) {
  let Some(path) = touch_file() else { return };
  if let Some(dir) = path.parent() {
    let _ = std::fs::create_dir_all(dir);
  }
  let _ = std::fs::write(path, format_touch(router));
}

fn format_touch(router: &InputRouter) -> String {
  format!("touch={}\npen={}\n", router.mode().name(), u8::from(router.pen_seen()))
}

/// `SM_DIGITIZER` bits: `NID_INTEGRATED_PEN` (0x04) or `NID_EXTERNAL_PEN` (0x08).
pub fn digitizer_has_pen(bits: i32) -> bool {
  bits & (0x04 | 0x08) != 0
}

/// Whether the platform says a pen is available (Windows digitizer); starts the app in pen mode, not persisted.
#[cfg(windows)]
#[allow(unsafe_code, reason = "Win32 GetSystemMetrics FFI")]
pub fn pen_expected() -> bool {
  use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_DIGITIZER};
  // SAFETY: no pointers; an unknown index answers 0
  digitizer_has_pen(unsafe { GetSystemMetrics(SM_DIGITIZER) })
}

#[cfg(not(windows))]
pub fn pen_expected() -> bool {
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

fn point(s: &Sample) -> InkPoint {
  InkPoint {
    pressure: s.pressure,
    ..InkPoint::new(s.x, s.y)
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
    assert_eq!(takeover(Route::CancelThenPointer, true), Some(PenEvent::Cancel));
    assert_eq!(takeover(Route::CancelThenPointer, false), None);
    assert_eq!(takeover(Route::Pointer, true), None);
  }

  #[test]
  fn digitizer_bits() {
    assert!(digitizer_has_pen(0xC5));
    assert!(!digitizer_has_pen(0xC0 | 0x01));
    assert!(digitizer_has_pen(0x08));
  }

  #[test]
  fn touch_setting_round_trips() {
    assert_eq!(parse_touch(""), (TouchMode::Auto, false));
    assert_eq!(parse_touch("touch=pan\r\npen=1\r\n"), (TouchMode::Pan, true));
    assert_eq!(parse_touch("touch=bogus\nx\n"), (TouchMode::Auto, false));
    let text = format_touch(&InputRouter::new(TouchMode::Draw, true));
    assert_eq!(parse_touch(&text), (TouchMode::Draw, true));
  }
}
