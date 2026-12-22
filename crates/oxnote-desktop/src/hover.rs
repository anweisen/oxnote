//! The hovering pointer whose tip the canvas shows. The app says what each pointer would do; whoever sees the pointer
//! (the GPUI window, on Windows the canvas window procedure) says where it is; the host draws [`Hover::preview`].

use std::cell::Cell;

use oxnote_canvas::Preview;
use oxnote_core::Point;
use oxnote_editor::{PointerKind, Tip};

/// The tip of each pointer where it would do something on the page.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Tips {
  pub pen: Option<Tip>,
  /// The pen with its side button or eraser end.
  pub eraser: Option<Tip>,
  pub mouse: Option<Tip>,
}

#[derive(Default)]
pub struct Hover {
  tips: Cell<Tips>,
  at: Cell<Option<(PointerKind, (f32, f32))>>,
  /// The window lost the focus. Not "has it": some window managers never say that it came.
  inactive: Cell<bool>,
}

impl Hover {
  pub fn set_tips(&self, tips: Tips) {
    self.tips.set(tips);
  }

  /// A pointer hovers at these canvas pixels; `None` when it touched, left or is over something else.
  pub fn point(&self, at: Option<(PointerKind, (f32, f32))>) {
    self.at.set(at);
  }

  /// The mouse moved over the canvas: a hovering pen, which moves it along, goes first.
  #[cfg_attr(
    not(windows),
    allow(dead_code, reason = "the Windows host sees mouse and pen itself")
  )]
  pub fn mouse(&self, at: Option<(f32, f32)>) {
    if !matches!(self.at.get(), Some((PointerKind::Pen | PointerKind::Eraser, _))) {
      self.at.set(at.map(|at| (PointerKind::Mouse, at)));
    }
  }

  pub fn set_active(&self, active: bool) {
    self.inactive.set(!active);
  }

  /// What the canvas should show now.
  pub fn preview(&self) -> Option<Preview> {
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

/// Whether `GetMessageExtraInfo` says that Windows made this mouse message from a pen or a finger.
#[cfg_attr(not(windows), allow(dead_code, reason = "read by the Windows host"))]
pub fn from_pen_or_touch(extra: isize) -> bool {
  extra as u32 & 0xffff_ff00 == 0xff51_5700
}

#[cfg(test)]
mod tests {
  use super::*;

  fn hover() -> Hover {
    let hover = Hover::default();
    hover.set_tips(Tips {
      pen: Some(Tip::Lasso),
      eraser: Some(Tip::Eraser { radius: 4.0 }),
      mouse: None,
    });
    hover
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
    hover.point(Some((PointerKind::Pen, (3.0, 4.0))));
    hover.mouse(Some((3.0, 4.0)));
    hover.mouse(None);
    assert_eq!(tip(&hover), Some(Tip::Lasso));
    hover.point(None);
    hover.mouse(Some((3.0, 4.0)));
    assert_eq!(tip(&hover), Some(Tip::Eraser { radius: 1.0 }));
    hover.mouse(None);
    assert_eq!(tip(&hover), None);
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
