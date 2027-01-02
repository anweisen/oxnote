//! Whether controls have their size for a finger or for a mouse, and when they switch.
//!
//! The size follows the finger or the mouse, whichever was used last. A pen leaves it as it is: in writing it takes turns
//! with the palm, and the page would move by the height of the bars each time. It changes only while nothing is pressed, so that a control does
//! not move under the pointer before its release arrives and the canvas does not change size during a stroke.

use crate::hint::By;
use crate::values::size;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Targets {
  touch: bool,
  wanted: bool,
}

impl Targets {
  pub const fn new(touch: bool) -> Self {
    Self { touch, wanted: touch }
  }

  /// Whether controls are sized for a finger now.
  pub const fn touch(self) -> bool {
    self.touch
  }

  /// Whether a switch waits for all pointers to lift.
  pub const fn pending(self) -> bool {
    self.touch != self.wanted
  }

  /// Smallest side of a control in logical pixels.
  pub const fn target(self) -> f32 {
    if self.touch {
      size::TARGET_TOUCH
    } else {
      size::TARGET_MOUSE
    }
  }

  /// Smallest side of a control in logical pixels at text scale `text` (1.0 = 100 %).
  pub fn target_at(self, text: f32) -> f32 {
    self.target() * text
  }

  /// Height of a row in a list in logical pixels.
  pub const fn row(self) -> f32 {
    if self.touch { size::ROW_TOUCH } else { size::ROW }
  }

  /// Height of a row in a list in logical pixels at text scale `text`.
  pub fn row_at(self, text: f32) -> f32 {
    self.row() * text
  }

  /// Height of the title bar in logical pixels.
  pub const fn title_height(self) -> f32 {
    self.target() + size::TITLE_ROOM
  }

  /// Height of the title bar in logical pixels at text scale `text`.
  pub fn title_height_at(self, text: f32) -> f32 {
    self.target_at(text) + size::TITLE_ROOM
  }

  /// Height of the top tool bar in logical pixels.
  pub const fn dock_height(self) -> f32 {
    self.target() + size::DOCK_ROOM
  }

  /// Height of the top tool bar in logical pixels at text scale `text`.
  pub fn dock_height_at(self, text: f32) -> f32 {
    self.target_at(text) + size::DOCK_ROOM
  }

  /// Width of a window caption button in logical pixels.
  pub const fn caption_width(self) -> f32 {
    if self.touch {
      size::TARGET_TOUCH
    } else {
      size::CAPTION_MOUSE
    }
  }

  /// A pointer event arrived. `pressed`: whether any pointer is down after this event.
  /// Returns whether the active size changed.
  pub fn see(&mut self, by: By, pressed: bool) -> bool {
    match by {
      By::Finger => self.wanted = true,
      By::Mouse => self.wanted = false,
      By::Pen => {}
    }
    self.settle(pressed)
  }

  /// Applies a waiting switch once nothing is pressed. Returns whether the active size changed.
  pub fn settle(&mut self, pressed: bool) -> bool {
    if pressed || self.touch == self.wanted {
      return false;
    }
    self.touch = self.wanted;
    true
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn sizes_follow_mouse_and_finger() {
    let mouse = Targets::new(false);
    assert!(!mouse.touch());
    assert_eq!(mouse.target(), 32.);
    assert_eq!(mouse.row(), 26.);
    assert_eq!(mouse.title_height(), 36.);
    assert_eq!(mouse.dock_height(), 40.);
    assert_eq!(mouse.caption_width(), 38.);

    let touch = Targets::new(true);
    assert!(touch.touch());
    assert_eq!(touch.target(), 44.);
    assert_eq!(touch.row(), 34.);
    assert_eq!(touch.title_height(), 48.);
    assert_eq!(touch.dock_height(), 52.);
    assert_eq!(touch.caption_width(), 44.);
  }

  #[test]
  fn switches_only_while_nothing_is_pressed() {
    let mut t = Targets::new(false);
    // finger down waits until lift
    assert!(!t.see(By::Finger, true));
    assert!(!t.touch());
    assert!(t.pending());
    assert!(!t.settle(true));
    assert!(t.settle(false));
    assert!(t.touch());
    assert!(!t.pending());
    // another finger tap changes nothing
    assert!(!t.see(By::Finger, true));
    assert!(!t.settle(false));
    // mouse click waits until release
    assert!(!t.see(By::Mouse, true));
    assert!(t.touch());
    assert!(t.pending());
    assert!(t.settle(false));
    assert!(!t.touch());
    // hover switches right away
    assert!(t.see(By::Finger, false));
    assert!(t.touch());
    assert!(t.see(By::Mouse, false));
    assert!(!t.touch());
  }

  #[test]
  fn a_pen_that_takes_turns_with_the_palm_moves_nothing() {
    for touch in [false, true] {
      let mut t = Targets::new(touch);
      assert!(!t.see(By::Pen, false) && !t.see(By::Pen, true) && !t.settle(false));
      assert_eq!(t.touch(), touch);
    }
    let mut t = Targets::new(true);
    for _ in 0..3 {
      assert!(!t.see(By::Finger, true) && !t.settle(false));
      assert!(!t.see(By::Pen, true) && !t.settle(false));
    }
    // the switch a finger waits for comes even so
    let mut t = Targets::new(false);
    assert!(!t.see(By::Finger, true) && !t.see(By::Pen, true));
    assert!(t.settle(false) && t.touch());
  }

  #[test]
  fn last_pointer_wins_when_released() {
    let mut t = Targets::new(false);
    assert!(!t.see(By::Finger, true));
    assert!(!t.see(By::Mouse, true));
    assert!(!t.settle(false));
    assert!(!t.touch());
  }
}
