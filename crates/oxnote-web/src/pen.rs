//! What the browser's pointer events say about pens and pointers, as the numbers the page passes on.

use oxnote_editor::pen::PenFlags;
use oxnote_editor::{Device, PointerKind};

/// `PointerEvent.pointerType` as `web/main.js` numbers it (`DEVICES`).
pub fn device(code: u8) -> Device {
  match code {
    1 => Device::Pen,
    2 => Device::Touch,
    _ => Device::Mouse,
  }
}

/// `PointerEvent.buttons` of a pen: 2 is the side button, 32 the eraser end.
pub fn flags(buttons: u16) -> PenFlags {
  PenFlags::new(buttons & 2 != 0, buttons & 32 != 0)
}

/// What a pointer that is no pen draws as.
pub fn kind(device: Device) -> PointerKind {
  match device {
    Device::Mouse => PointerKind::Mouse,
    Device::Touch => PointerKind::Touch,
    Device::Pen => PointerKind::Pen,
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_browsers_buttons_are_the_flags_of_the_pen() {
    let cases = [
      (0, PenFlags(0)),
      (1, PenFlags(0)),
      (2, PenFlags(PenFlags::BARREL)),
      (3, PenFlags(PenFlags::BARREL)),
      (32, PenFlags(PenFlags::ERASER)),
      (34, PenFlags(PenFlags::BARREL | PenFlags::ERASER)),
    ];
    for (buttons, want) in cases {
      assert_eq!(flags(buttons), want, "{buttons}");
    }
  }
}
