//! Cursors made of a tip's picture.

use std::sync::OnceLock;

use oxnote_canvas::TipLook;
use windows::Win32::Graphics::Gdi::{
  BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS, DeleteObject,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::UI::WindowsAndMessaging::{
  CURSOR_CREATION_SCALING_NONE, CURSOR_SHOWING, CURSORINFO, CreateIconIndirect, DestroyCursor, GetCursorInfo, HCURSOR,
  ICONINFO,
};
use windows::core::{s, w};

type SetScaling = unsafe extern "system" fn(u32) -> u32;

/// `SetThreadCursorCreationScaling`, which Windows has since 11.
fn set_scaling() -> Option<SetScaling> {
  static FN: OnceLock<Option<SetScaling>> = OnceLock::new();
  *FN.get_or_init(|| {
    // SAFETY: user32 stays loaded; the type is the documented signature, UINT (UINT)
    unsafe {
      let address = GetProcAddress(
        GetModuleHandleW(w!("user32.dll")).ok()?,
        s!("SetThreadCursorCreationScaling"),
      )?;
      Some(std::mem::transmute::<unsafe extern "system" fn() -> isize, SetScaling>(
        address,
      ))
    }
  })
}

/// A cursor of `look` with its place in the middle, to be destroyed with [`destroy`].
pub fn make(look: &TipLook) -> Option<HCURSOR> {
  let (side, pixels) = (look.side() as i32, look.bgra());
  let info = BITMAPINFO {
    bmiHeader: BITMAPINFOHEADER {
      biSize: size_of::<BITMAPINFOHEADER>() as u32,
      biWidth: side,
      // rows from the top
      biHeight: -side,
      biPlanes: 1,
      biBitCount: 32,
      biCompression: BI_RGB.0,
      ..Default::default()
    },
    ..Default::default()
  };
  // rows of whole 16-bit words; a 1 leaves the screen as it is where the picture is transparent
  let stride = (side as usize).div_ceil(16) * 2;
  let mut mask = vec![0u8; stride * side as usize];
  for (i, _) in pixels.as_chunks::<4>().0.iter().enumerate().filter(|(_, p)| p[3] == 0) {
    let (x, y) = (i % side as usize, i / side as usize);
    mask[y * stride + x / 8] |= 0x80 >> (x % 8);
  }
  // the picture is in pixels of this display already
  let scaling = set_scaling();
  // SAFETY: `info`, `pixels` and `mask` outlive the calls and have the sizes given; the section holds side * side
  // pixels of 4 bytes; CreateIconIndirect copies both bitmaps, which are deleted here
  unsafe {
    let mut bits = std::ptr::null_mut();
    let color = CreateDIBSection(None, &raw const info, DIB_RGB_COLORS, &raw mut bits, None, 0).ok()?;
    if bits.is_null() {
      let _ = DeleteObject(color.into());
      return None;
    }
    std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits.cast::<u8>(), pixels.len());
    let mask = CreateBitmap(side, side, 1, 1, Some(mask.as_ptr().cast()));
    if mask.is_invalid() {
      let _ = DeleteObject(color.into());
      return None;
    }
    let was = scaling.map(|set| set(CURSOR_CREATION_SCALING_NONE)).filter(|&w| w != 0);
    let cursor = CreateIconIndirect(&ICONINFO {
      fIcon: false.into(),
      xHotspot: look.hotspot(),
      yHotspot: look.hotspot(),
      hbmMask: mask,
      hbmColor: color,
    });
    if let (Some(set), Some(was)) = (scaling, was) {
      set(was);
    }
    let _ = DeleteObject(color.into());
    let _ = DeleteObject(mask.into());
    cursor.ok().map(|c| HCURSOR(c.0))
  }
}

/// Destroys cursors of [`make`] that are not set any more.
pub fn destroy(cursors: impl IntoIterator<Item = HCURSOR>) {
  for cursor in cursors {
    // SAFETY: made by CreateIconIndirect, not shared and not in use
    let _ = unsafe { DestroyCursor(cursor) };
  }
}

/// Whether the system shows `cursor` now, and its flags (1 shown, 2 suppressed for pen or touch, 0 hidden).
pub fn shown(cursor: Option<HCURSOR>) -> Option<(bool, u32)> {
  let mut info = CURSORINFO {
    cbSize: size_of::<CURSORINFO>() as u32,
    ..Default::default()
  };
  // SAFETY: `info` outlives the call and has its size set
  unsafe { GetCursorInfo(&raw mut info) }.ok()?;
  let ours = cursor == Some(info.hCursor);
  Some((info.flags == CURSOR_SHOWING && ours, info.flags.0))
}
