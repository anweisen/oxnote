//! Pen input that arrives outside GPUI (Windows `WM_POINTER` in the canvas child window): the window procedure queues
//! it here and wakes a GPUI task, which feeds it to the editor like mouse input.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use oxnote_canvas::View;
use oxnote_core::{InkPoint, Stroke, StrokeId};
use oxnote_editor::InkStyle;
use oxnote_editor::{PointerKind, Sample};

#[derive(Clone, Debug, PartialEq)]
pub enum PenEvent {
  Down(PointerKind, Sample),
  Move(Vec<Sample>),
  Up,
  Cancel,
}

/// Shared between the window procedure and the GPUI side, on the UI thread.
#[derive(Default)]
pub struct PenInput {
  events: RefCell<VecDeque<PenEvent>>,
  waker: RefCell<Option<Waker>>,
  /// The view the canvas last showed, to map pixels to page points.
  view: Cell<Option<View>>,
  /// Pen input goes to the editor (a drawing tool is active); otherwise it acts as a mouse.
  routed: Cell<bool>,
  /// Style of the current ink tool, to draw the stroke in progress without waiting for GPUI.
  style: Cell<Option<InkStyle>>,
  /// The stroke in progress as drawn from the window procedure.
  wet: RefCell<Option<Stroke>>,
}

impl PenInput {
  pub fn set_view(&self, view: View) {
    self.view.set(Some(view));
  }

  pub fn view(&self) -> Option<View> {
    self.view.get()
  }

  /// What the pen does now: `routed` sends it to the editor, `style` lets the window procedure draw the stroke.
  pub fn set_tool(&self, routed: bool, style: Option<InkStyle>) {
    self.routed.set(routed);
    self.style.set(style);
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
              points: vec![point(s)],
            })
        }
        PenEvent::Move(samples) => {
          if let Some(w) = wet.as_mut() {
            w.points.extend(samples.iter().filter(|s| !s.predicted).map(point));
          }
        }
        PenEvent::Up | PenEvent::Cancel => *wet = None,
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
    pen.set_tool(true, Some(InkStyle::pen()));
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
}
