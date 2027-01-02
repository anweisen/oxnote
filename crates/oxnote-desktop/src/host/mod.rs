//! Where the canvas is shown inside the GPUI window.

#[cfg(windows)]
mod child;
#[cfg(windows)]
#[allow(unsafe_code, reason = "Win32 FFI: making and asking for cursors")]
mod cursor;
#[cfg(windows)]
#[allow(unsafe_code, reason = "Win32 FFI: raw input and HID report parsing")]
mod pen_switch;
mod readback;
#[cfg(windows)]
#[allow(unsafe_code, reason = "Win32 COM: Direct Manipulation")]
mod touchpad;
#[cfg(windows)]
#[allow(unsafe_code, reason = "Win32 FFI: window procedures")]
mod watch;

use std::rc::Rc;
use std::time::Duration;

use gpui::{Bounds, Pixels, Window};
use oxnote_canvas::{Canvas, CanvasOptions, PagePreparer, PreparedPage};
use oxnote_core::Rect;

#[cfg(windows)]
pub use child::ChildWindowHost;
use oxnote_canvas::View;
pub use readback::ReadbackHost;

use crate::hover::Hover;

#[cfg(windows)]
#[allow(unsafe_code, reason = "Win32 FFI: the window owns its system menu")]
pub fn system_menu(window: &Window, at: gpui::Point<Pixels>, cx: &mut gpui::App) {
  use raw_window_handle::{HasWindowHandle, RawWindowHandle};
  use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
  use windows::Win32::Graphics::Gdi::ClientToScreen;
  use windows::Win32::UI::WindowsAndMessaging::{
    EnableMenuItem, GetSystemMenu, IsZoomed, MF_ENABLED, MF_GRAYED, PostMessageW, SC_CLOSE, SC_MAXIMIZE, SC_MOVE,
    SC_RESTORE, SC_SIZE, SetMenuDefaultItem, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenuEx, WM_SYSCOMMAND,
  };

  let Ok(RawWindowHandle::Win32(handle)) = HasWindowHandle::window_handle(window).map(|h| h.as_raw()) else {
    return;
  };
  let hwnd = HWND(handle.hwnd.get() as _);
  let physical = |p: Pixels| (f32::from(p) * window.scale_factor()).round() as i32;
  let mut point = POINT {
    x: physical(at.x),
    y: physical(at.y),
  };
  // The menu pumps messages. Release GPUI's App borrow before another task runs inside it.
  cx.spawn(async move |_| unsafe {
    let menu = GetSystemMenu(hwnd, false);
    if menu.is_invalid() || !ClientToScreen(hwnd, &mut point).as_bool() {
      return;
    }
    let maximized = IsZoomed(hwnd).as_bool();
    for command in [SC_RESTORE, SC_MOVE, SC_SIZE, SC_MAXIMIZE] {
      let enabled = (command == SC_RESTORE) == maximized;
      let _ = EnableMenuItem(menu, command, if enabled { MF_ENABLED } else { MF_GRAYED });
    }
    let _ = SetMenuDefaultItem(menu, SC_CLOSE, 0);
    let flags = (TPM_RETURNCMD | TPM_RIGHTBUTTON).0;
    let command = TrackPopupMenuEx(menu, flags, point.x, point.y, hwnd, None).0;
    if command != 0 {
      let _ = PostMessageW(Some(hwnd), WM_SYSCOMMAND, WPARAM(command as usize), LPARAM(0));
    }
  })
  .detach();
}

/// Canvas options of every host: system fonts, the page header date in the user's locale and time zone, images
/// decoded as they come into view ([`crate::image_worker`]) and PDF pages drawn from tiles instead of previews.
fn canvas_options() -> CanvasOptions {
  CanvasOptions {
    header_date: crate::header_date::format_header_date,
    async_images: true,
    prefer_pdf_tiles: true,
    ..Default::default()
  }
}

/// A canvas with [`canvas_options`]; tests shrink its image memory with `OXNOTE_IMAGE_GPU_BUDGET` (bytes).
fn new_canvas(device: &wgpu::Device, queue: &wgpu::Queue, format: wgpu::TextureFormat) -> Canvas {
  let mut canvas = Canvas::with_options(device, queue, format, canvas_options());
  if let Some(bytes) = std::env::var("OXNOTE_IMAGE_GPU_BUDGET")
    .ok()
    .and_then(|v| v.parse().ok())
  {
    canvas.set_image_budget(bytes);
  }
  canvas
}

pub trait Host {
  fn name(&self, lang: oxnote_i18n::Lang) -> &'static str;
  /// A preparer for this host's canvas (creates the GPU resources on first use). Pages it prepares on another
  /// thread go to [`Host::set_prepared`].
  fn preparer(&mut self, window: &mut Window) -> PagePreparer;
  /// Uploads a prepared page and returns its content bounds in points.
  fn set_prepared(&mut self, window: &mut Window, page: PreparedPage) -> Option<Rect>;
  /// Shows the canvas at `bounds` (GPUI window coordinates), re-rendering when `redraw` is set or the size changed.
  /// `overlays` are GPUI elements painted over the canvas. Returns the render time when it rendered.
  fn paint(
    &mut self,
    window: &mut Window,
    bounds: Bounds<Pixels>,
    view: &View,
    overlays: &[Bounds<Pixels>],
    redraw: bool,
  ) -> Option<Duration>;
  /// Runs `f` with the canvas and its GPU, if they exist yet.
  fn with_canvas(&mut self, f: &mut dyn FnMut(&wgpu::Device, &wgpu::Queue, &mut Canvas));
  /// Pen input this host receives outside GPUI, if any (Windows child window).
  fn pen_input(&self) -> Option<Rc<crate::pen::PenInput>> {
    None
  }
  /// The hovering pointer: every paint shows its [`Hover::preview`], and renders when that changed.
  fn hover(&self) -> &Rc<Hover>;
  /// The host sees the mouse over the canvas itself and tells [`Host::hover`]; otherwise the GPUI window does.
  fn sees_pointer(&self) -> bool {
    false
  }
  /// Queues what a touchpad gesture did since the last frame as [`Host::pen_input`]; whether it may go on.
  fn step_touchpad(&mut self) -> bool {
    false
  }
  /// Pretends that such a gesture goes on.
  #[cfg(gui_test)]
  fn set_touchpad(&mut self, _more: bool) {}
  /// The last paint could not show its frame yet: paint again with the next one.
  fn owes_frame(&self) -> bool {
    false
  }
  /// Something opaque lay over all of the canvas in the last paint, which drew nothing: the next one in sight does.
  fn covered(&self) -> bool {
    false
  }
  /// The frame on screen shows this view already: the window procedure moved it with a finger.
  fn shows(&self, _view: &View) -> bool {
    false
  }
  /// Blocks until the GPU finished the submitted work (for measurements).
  fn wait_gpu(&self);
  /// Releases the GPU resources, then any native window, before GPUI shuts down.
  fn shutdown(&mut self, window: &mut Window);
}

/// `bounds` in physical pixels: x, y, width, height.
pub fn physical(bounds: Bounds<Pixels>, scale: f32) -> [i32; 4] {
  [
    (f32::from(bounds.origin.x) * scale).round() as i32,
    (f32::from(bounds.origin.y) * scale).round() as i32,
    (f32::from(bounds.size.width) * scale).round() as i32,
    (f32::from(bounds.size.height) * scale).round() as i32,
  ]
}

#[cfg(windows)]
pub fn default_host(readback: bool) -> Box<dyn Host> {
  if readback {
    Box::new(ReadbackHost::default())
  } else {
    Box::new(ChildWindowHost::default())
  }
}

#[cfg(not(windows))]
pub fn default_host(_readback: bool) -> Box<dyn Host> {
  Box::new(ReadbackHost::default())
}
