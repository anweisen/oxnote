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
use oxnote_editor::route::{InputRouter, TouchMode};
use oxnote_editor::{PointerKind, Sample};

#[derive(Clone, Debug, PartialEq)]
pub enum PenEvent {
  Down(PointerKind, Sample),
  Move(Vec<Sample>),
  Up,
  Cancel,
  /// Touch pan/zoom in physical pixels: pan by (`dx`, `dy`), then zoom by `factor` at `at` (canvas pixels).
  View {
    dx: f32,
    dy: f32,
    factor: f32,
    at: (f32, f32),
  },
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
              points: vec![point(s)],
            })
        }
        PenEvent::Move(samples) => {
          if let Some(w) = wet.as_mut() {
            w.points.extend(samples.iter().filter(|s| !s.predicted).map(point));
          }
        }
        PenEvent::Up | PenEvent::Cancel => *wet = None,
        PenEvent::View { .. } | PenEvent::PenSeen => {}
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
