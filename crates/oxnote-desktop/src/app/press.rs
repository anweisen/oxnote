//! What can be clicked.

use std::fmt::Display;

use gpui::{App, ClickEvent, Div, Stateful, Window, prelude::*};

/// The only way to handle a click: `cargo xtask clicks` refuses others. So the tests know of every control, also of one
/// that nobody told them of.
pub trait OnPress: Sized {
  /// `key`: as in the list of controls (`oxnote-editor/contracts/controls.json`).
  fn on_press(self, key: impl Display, act: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self;
}

impl OnPress for Stateful<Div> {
  #[cfg(not(gui_test))]
  fn on_press(self, _: impl Display, act: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
    self.on_click(act)
  }

  #[cfg(gui_test)]
  fn on_press(self, key: impl Display, act: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
    super::automation::layout::pressable(self, key).on_click(act)
  }
}
