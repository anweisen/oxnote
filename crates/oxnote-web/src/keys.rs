//! Keys for an open text box, from `KeyboardEvent.key`; typed characters come through the page's text input instead.

use oxnote_editor::Motion;
use oxnote_editor::shortcuts::{Action, CTRL, Key, Place, SHIFT, TYPES, find};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextKey {
  Enter,
  Backspace,
  Delete,
  /// A caret motion the editor does itself; `true` extends the selection (Shift).
  Move(Motion, bool),
  /// Up or down one line, which needs the canvas's layout.
  Vertical {
    down: bool,
    extend: bool,
  },
  Blur,
  Bold,
  Italic,
  SelectAll,
}

/// What `key` does in an open text box, as on desktop; `None` for everything else. `mods` as
/// [`oxnote_editor::shortcuts::mods`] has them.
pub fn text_key(key: &str, mods: u8) -> Option<TextKey> {
  match Key::named(key).and_then(|key| find(Place::TextBox, mods, key, false)) {
    Some(Action::Bold) => return Some(TextKey::Bold),
    Some(Action::Italic) => return Some(TextKey::Italic),
    Some(Action::SelectAll) => return Some(TextKey::SelectAll),
    _ => {}
  }
  let (ctrl, shift) = (mods & (CTRL | TYPES) == CTRL, mods & SHIFT != 0);
  Some(match (key, ctrl) {
    ("Enter", false) => TextKey::Enter,
    ("Backspace", false) => TextKey::Backspace,
    ("Delete", false) => TextKey::Delete,
    ("ArrowLeft", _) => TextKey::Move(Motion::Left, shift),
    ("ArrowRight", _) => TextKey::Move(Motion::Right, shift),
    ("Home", _) => TextKey::Move(Motion::Home, shift),
    ("End", _) => TextKey::Move(Motion::End, shift),
    ("ArrowUp", false) => TextKey::Vertical {
      down: false,
      extend: shift,
    },
    ("ArrowDown", false) => TextKey::Vertical {
      down: true,
      extend: shift,
    },
    ("Escape", _) => TextKey::Blur,
    _ => return None,
  })
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn arrows_move_and_shift_extends() {
    assert_eq!(text_key("ArrowLeft", SHIFT), Some(TextKey::Move(Motion::Left, true)));
    assert_eq!(text_key("ArrowRight", 0), Some(TextKey::Move(Motion::Right, false)));
    assert_eq!(text_key("Home", SHIFT), Some(TextKey::Move(Motion::Home, true)));
    assert_eq!(text_key("End", 0), Some(TextKey::Move(Motion::End, false)));
  }

  #[test]
  fn up_down_are_vertical() {
    assert_eq!(
      text_key("ArrowUp", 0),
      Some(TextKey::Vertical {
        down: false,
        extend: false
      })
    );
    assert_eq!(
      text_key("ArrowDown", SHIFT),
      Some(TextKey::Vertical {
        down: true,
        extend: true
      })
    );
  }

  #[test]
  fn ctrl_b_and_i_toggle_styles() {
    assert_eq!(text_key("b", CTRL), Some(TextKey::Bold));
    assert_eq!(text_key("B", CTRL | SHIFT), Some(TextKey::Bold));
    assert_eq!(text_key("i", CTRL), Some(TextKey::Italic));
    assert_eq!(text_key("I", CTRL | SHIFT), Some(TextKey::Italic));
  }

  #[test]
  fn ctrl_a_selects_all() {
    assert_eq!(text_key("a", CTRL), Some(TextKey::SelectAll));
    assert_eq!(text_key("a", CTRL | TYPES), None, "AltGr");
  }

  #[test]
  fn plain_letters_are_not_keys() {
    assert_eq!(text_key("a", 0), None);
    assert_eq!(text_key("b", 0), None);
    assert_eq!(text_key("z", CTRL), None);
    assert_eq!(text_key("b", CTRL | TYPES), None, "AltGr");
    assert_eq!(text_key(" ", 0), None);
  }

  #[test]
  fn escape_blurs() {
    assert_eq!(text_key("Escape", 0), Some(TextKey::Blur));
  }

  #[test]
  fn editing_keys() {
    assert_eq!(text_key("Enter", 0), Some(TextKey::Enter));
    assert_eq!(text_key("Backspace", 0), Some(TextKey::Backspace));
    assert_eq!(text_key("Delete", 0), Some(TextKey::Delete));
  }
}
