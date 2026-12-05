//! Keys for an open text box, from `KeyboardEvent.key`; typed characters come through the page's text input instead.

use oxnote_editor::Motion;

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
}

/// What `key` does in an open text box (`ctrl`: Ctrl or Cmd held), as on desktop; `None` for everything else.
pub fn text_key(key: &str, ctrl: bool, shift: bool) -> Option<TextKey> {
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
    ("b" | "B", true) => TextKey::Bold,
    ("i" | "I", true) => TextKey::Italic,
    _ => return None,
  })
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn arrows_move_and_shift_extends() {
    assert_eq!(
      text_key("ArrowLeft", false, true),
      Some(TextKey::Move(Motion::Left, true))
    );
    assert_eq!(
      text_key("ArrowRight", false, false),
      Some(TextKey::Move(Motion::Right, false))
    );
    assert_eq!(text_key("Home", false, true), Some(TextKey::Move(Motion::Home, true)));
    assert_eq!(text_key("End", false, false), Some(TextKey::Move(Motion::End, false)));
  }

  #[test]
  fn up_down_are_vertical() {
    assert_eq!(
      text_key("ArrowUp", false, false),
      Some(TextKey::Vertical {
        down: false,
        extend: false
      })
    );
    assert_eq!(
      text_key("ArrowDown", false, true),
      Some(TextKey::Vertical {
        down: true,
        extend: true
      })
    );
  }

  #[test]
  fn ctrl_b_and_i_toggle_styles() {
    assert_eq!(text_key("b", true, false), Some(TextKey::Bold));
    assert_eq!(text_key("B", true, true), Some(TextKey::Bold));
    assert_eq!(text_key("i", true, false), Some(TextKey::Italic));
    assert_eq!(text_key("I", true, true), Some(TextKey::Italic));
  }

  #[test]
  fn plain_letters_are_not_keys() {
    assert_eq!(text_key("a", false, false), None);
    assert_eq!(text_key("b", false, false), None);
    assert_eq!(text_key("z", true, false), None);
    assert_eq!(text_key(" ", false, false), None);
  }

  #[test]
  fn escape_blurs() {
    assert_eq!(text_key("Escape", false, false), Some(TextKey::Blur));
  }

  #[test]
  fn editing_keys() {
    assert_eq!(text_key("Enter", false, false), Some(TextKey::Enter));
    assert_eq!(text_key("Backspace", false, false), Some(TextKey::Backspace));
    assert_eq!(text_key("Delete", false, false), Some(TextKey::Delete));
  }
}
