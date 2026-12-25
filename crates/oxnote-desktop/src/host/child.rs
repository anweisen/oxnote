//! Windows: a child HWND of the GPUI window with its own DX12 surface (Mailbox, on a DirectComposition visual),
//! placed at the canvas bounds. GPUI elements over the canvas are cut out of the child's window region.
//!
//! The surface is as large as the monitor and the page is drawn on all of it; the window shows the part that fits.
//! Resizing the window then only uncovers pixels that are there already: a surface resized along with it shows
//! nothing, or the old picture stretched, until the next frame is composed.
//!
//! The child owns input over the canvas. Pen and touch (`WM_POINTER`) are routed by the [`InputRouter`] in
//! [`PenInput`]: once a pen was seen fingers pan and zoom, a palm next to the pen is swallowed. Contacts that draw go
//! to the editor (with the coalesced history): the pen with every tool but text (with the hand it writes with the
//! editor's tool), touch with a drawing tool; the stroke in progress is drawn and presented right in the window
//! procedure, without waiting for GPUI, and so are the line of the lasso and the page moved by one finger. Mouse
//! messages, and pen or touch acting as a mouse otherwise (the text tool, touch with the hand), are posted to the GPUI
//! window with its coordinates, where the mouse meets the same router.
//!
//! The tip of a hovering pen or mouse ([`Hover`]) is the system cursor, which follows the pointer without a frame. Where
//! it cannot be ([`tip_cursor`]) it is drawn from the window procedure as well; the cursor is hidden exactly while the
//! frame on screen has it.
//!
//! [`InputRouter`]: oxnote_editor::route::InputRouter
//! [`tip_cursor`]: crate::tip_cursor
#![allow(
  unsafe_code,
  reason = "Win32 FFI: window procedure, pointer input, raw handle for the wgpu surface"
)]

use std::cell::{RefCell, RefMut};
use std::rc::Rc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use gpui::{Bounds, Pixels, Window};
use oxnote_core::Rect;
use oxnote_editor::route::{Button, Device, Press, Route};
use oxnote_editor::{PointerKind, Sample};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WAIT_OBJECT_0, WPARAM};
use windows::Win32::Graphics::Gdi::{
  ClientToScreen, CombineRgn, CreateRectRgn, DEVMODEW, DeleteObject, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW,
  GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MONITORINFOEXW, MapWindowPoints, MonitorFromWindow,
  RGN_DIFF, ScreenToClient, SetWindowRgn,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::WaitForSingleObject;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{
  GetKeyState, ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VIRTUAL_KEY, VK_CONTROL,
  VK_SHIFT,
};
use windows::Win32::UI::Input::Pointer::{
  GetPointerDeviceRects, GetPointerInfo, GetPointerInfoHistory, GetPointerPenInfo, GetPointerPenInfoHistory,
  GetPointerTouchInfo, GetPointerType, POINTER_FLAG_CANCELED, POINTER_FLAG_INCONTACT, POINTER_FLAGS, POINTER_INFO,
  POINTER_PEN_INFO, POINTER_TOUCH_INFO,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

use super::cursor;
use super::touchpad::Touchpad;
use super::watch::Watch;
use super::{Host, new_canvas, pen_switch, physical};
use crate::gpu::{self, Gpu};
use crate::hover::{self, Hover, Next, from_pen_or_touch};
use crate::pen::{PenEvent, PenInput};
use crate::tickets::Tickets;
use crate::tip_cursor::{self, Cursors, Pointer, Way};
use crate::trace;
use oxnote_canvas::{Canvas, PagePreparer, PreparedPage, View};

/// `SetTimer` id: the mouse stopped after a move that was not drawn, a pan frame was deferred, or the swap chain took
/// no frame.
const HOVER_TIMER: usize = 1;
/// `SetTimer` id: checks whether Windows shows our cursor under a stationary hovering pen; armed only while asking.
const CURSOR_TIMER: usize = 2;
/// Ask the swap chain again after this many ms, unless something else does before.
const RETRY_MS: u32 = 5;

/// Field order is drop order: the surface and device go before the window they draw into.
struct Surface {
  surface: wgpu::Surface<'static>,
  config: wgpu::SurfaceConfiguration,
  canvas: Canvas,
  gpu: Gpu,
  /// The view last presented.
  shown: Option<View>,
}

impl Surface {
  /// `view` over the whole surface.
  fn full(&self, view: &View) -> View {
    View {
      size_px: (self.config.width, self.config.height),
      ..*view
    }
  }
}

/// What the window procedure reaches: the surface (shared with the host, which holds it except during its own calls)
/// and the pen queue. Nothing here may stay borrowed across a call that can run other messages (`PeekMessageW`, creating
/// or moving a window, Direct Manipulation): they come back to this window procedure, a paint or the teardown.
struct Shared {
  surface: RefCell<Option<Surface>>,
  pen: Rc<PenInput>,
  parent: std::cell::Cell<Option<HWND>>,
  /// The pointer whose contact is going to the editor.
  inking: std::cell::Cell<Option<u32>>,
  /// What the pen in contact does, and when it touched or last switched (`dwTime`).
  pen_contact: std::cell::Cell<Option<(PointerKind, u32)>>,
  /// When a frame was last handed to the display.
  presented: std::cell::Cell<Option<Instant>>,
  /// When the window procedure last drew the stroke in progress.
  wet_drawn: std::cell::Cell<Option<Instant>>,
  hover: Rc<Hover>,
  /// The pen last seen: its leave may come when Windows no longer knows the pointer.
  pen_id: std::cell::Cell<Option<u32>>,
  /// When a frame with the hovering tip was last drawn.
  hover_drawn: std::cell::Cell<Option<Instant>>,
  /// Time between two frames of the display, which display that is, and when it was read.
  frame_time: std::cell::Cell<Option<(Duration, HMONITOR, Instant)>>,
  hwnd: std::cell::Cell<Option<HWND>>,
  tickets: RefCell<Tickets>,
  /// What the cursor is while it is over the canvas.
  pointer: std::cell::Cell<Pointer>,
  /// Kept while the window is there: a tool, colour, width or zoom used again needs no new one.
  cursors: RefCell<Cursors<HCURSOR>>,
  /// The one of `pointer`, if that is a tip.
  cursor: std::cell::Cell<Option<HCURSOR>>,
  /// Whether `CURSOR_TIMER` is currently armed.
  cursor_timer: std::cell::Cell<bool>,
  /// `None` where Windows has none: gestures then arrive as wheel messages.
  touchpad: RefCell<Option<Rc<Touchpad>>>,
}

thread_local! {
  static SHARED: RefCell<Option<Rc<Shared>>> = const { RefCell::new(None) };
}

pub struct ChildWindowHost {
  shared: Rc<Shared>,
  hwnd: Option<HWND>,
  pos: [i32; 4],
  holes: Vec<[i32; 4]>,
  watch: Watch,
}

impl Default for ChildWindowHost {
  fn default() -> Self {
    let shared = Rc::new(Shared {
      surface: RefCell::new(None),
      pen: Rc::new(PenInput::default()),
      parent: Default::default(),
      inking: Default::default(),
      pen_contact: Default::default(),
      presented: Default::default(),
      wet_drawn: Default::default(),
      hover: Default::default(),
      pen_id: Default::default(),
      hover_drawn: Default::default(),
      frame_time: Default::default(),
      hwnd: Default::default(),
      tickets: Default::default(),
      pointer: Default::default(),
      cursors: Default::default(),
      cursor: Default::default(),
      cursor_timer: Default::default(),
      touchpad: Default::default(),
    });
    let direct = std::env::var(crate::pen::DIRECT_ENV);
    shared.pen.set_direct(direct.as_deref() != Ok("0"));
    let way = std::env::var(tip_cursor::ENV).ok();
    shared.hover.set_way(Way::parse(way.as_deref()));
    SHARED.with(|s| *s.borrow_mut() = Some(shared.clone()));
    Self {
      shared,
      hwnd: None,
      pos: [0; 4],
      holes: Vec::new(),
      watch: Watch::default(),
    }
  }
}

impl Drop for ChildWindowHost {
  fn drop(&mut self) {
    self.teardown();
  }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
  let since = trace::handling();
  let result = handle(hwnd, msg, wparam, lparam);
  trace::handled("canvas", msg, since);
  result
}

fn handle(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
  let shared = SHARED.with(|s| s.borrow().clone());
  if let Some(shared) = shared {
    match msg {
      WM_POINTERDOWN | WM_POINTERUPDATE | WM_POINTERUP | WM_POINTERLEAVE if pointer(&shared, hwnd, msg, wparam) => {
        return LRESULT(0);
      }
      WM_INPUT => {
        if let Some(erase) = pen_switch::erases(lparam) {
          shared.pen.set_switches(Some(erase));
        }
      }
      DM_POINTERHITTEST => {
        let touchpad = shared.touchpad.borrow().clone();
        if touchpad.is_some_and(|t| t.hit_test((wparam.0 & 0xffff) as u32)) {
          // stops a fling and wakes the app, which steps the gesture with every frame
          shared.pen.push(PenEvent::Contact);
        }
      }
      WM_INPUT_DEVICE_CHANGE => pen_switch::forget_devices(),
      WM_SETCURSOR if shared.pointer.get() != Pointer::System && (lparam.0 & 0xffff) as u32 == HTCLIENT => {
        // SAFETY: a cursor of `cursors`, or none
        unsafe { SetCursor(shared.cursor.get()) };
        return LRESULT(1);
      }
      WM_MOUSELEAVE => {
        shared.hover.mouse(None, Instant::now());
        show_hover(&shared, hwnd);
      }
      WM_TIMER if wparam.0 == HOVER_TIMER => {
        let _ = unsafe { KillTimer(Some(hwnd), HOVER_TIMER) };
        let owed = shared.tickets.borrow().owes_frame();
        if owed
          && let Some(view) = shared.pen.view()
          && let Ok(mut s) = shared.surface.try_borrow_mut()
          && let Some(s) = s.as_mut()
          && matches!(present(&shared, s, &view, true), Presented::Later)
        {
          return LRESULT(0);
        }
        render_moved(&shared, hwnd);
        show_hover(&shared, hwnd);
        return LRESULT(0);
      }
      WM_TIMER if wparam.0 == CURSOR_TIMER => {
        let _ = unsafe { KillTimer(Some(hwnd), CURSOR_TIMER) };
        shared.cursor_timer.set(false);
        show_hover(&shared, hwnd);
        return LRESULT(0);
      }
      WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_LBUTTONDBLCLK | WM_RBUTTONDOWN | WM_RBUTTONUP
      | WM_MBUTTONDOWN | WM_MBUTTONUP | WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
        let waited = trace::input(match msg {
          WM_MOUSEMOVE => "mouse",
          WM_MOUSEWHEEL | WM_MOUSEHWHEEL => "wheel",
          _ => "button",
        });
        mouse_hover(&shared, hwnd, msg, wparam, lparam);
        if msg == WM_MOUSEMOVE && trace::on() && shared.hover.look().is_some() {
          trace::needs_none(waited);
        }
        forward(&shared, hwnd, msg, wparam, lparam);
        return LRESULT(0);
      }
      _ => {}
    }
  }
  unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn client_point(lparam: LPARAM) -> POINT {
  POINT {
    x: (lparam.0 & 0xffff) as i16 as i32,
    y: ((lparam.0 >> 16) & 0xffff) as i16 as i32,
  }
}

/// The mouse itself moved or was pressed: shows its tip, or hides it while a button, Ctrl or a stroke is down.
fn mouse_hover(shared: &Shared, hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) {
  if matches!(msg, WM_MOUSEWHEEL | WM_MOUSEHWHEEL) || from_pen_or_touch(unsafe { GetMessageExtraInfo() }.0) {
    return;
  }
  // the low word has the buttons and Ctrl (0x08), Shift (0x04) aside
  let held = wparam.0 & 0xffff & !0x04 != 0;
  let p = client_point(lparam);
  let hovers = msg == WM_MOUSEMOVE && !held && shared.inking.get().is_none();
  let at = hovers.then_some((p.x as f32, p.y as f32));
  shared.hover.mouse(at, Instant::now());
  if hovers {
    let mut track = TRACKMOUSEEVENT {
      cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
      dwFlags: TME_LEAVE,
      hwndTrack: hwnd,
      dwHoverTime: 0,
    };
    // SAFETY: `track` outlives the call; asking again for the same window changes nothing
    let _ = unsafe { TrackMouseEvent(&mut track) };
  }
  show_hover(shared, hwnd);
}

/// Posts a mouse message to the GPUI window as if it happened there.
fn forward(shared: &Shared, hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) {
  let Some(parent) = shared.parent.get() else { return };
  unsafe {
    // keep getting the drag outside the child, like GPUI's own window would
    match msg {
      WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
        SetCapture(hwnd);
      }
      WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP => {
        let _ = ReleaseCapture();
      }
      _ => {}
    }
    let lparam = if msg == WM_MOUSEWHEEL || msg == WM_MOUSEHWHEEL {
      lparam // screen coordinates already
    } else {
      let mut p = client_point(lparam);
      MapWindowPoints(Some(hwnd), Some(parent), std::slice::from_mut(&mut p));
      LPARAM(((p.y as u16 as isize) << 16) | p.x as u16 as isize)
    };
    let _ = PostMessageW(Some(parent), msg, wparam, lparam);
  }
}

/// Handles a pointer message; false lets Windows turn it into mouse messages (pen or touch used as a mouse).
fn pointer(shared: &Shared, hwnd: HWND, msg: u32, wparam: WPARAM) -> bool {
  let id = (wparam.0 & 0xffff) as u32;
  let mut ty = POINTER_INPUT_TYPE::default();
  if unsafe { GetPointerType(id, &mut ty) }.is_err() {
    if msg != WM_POINTERLEAVE || shared.pen_id.get() != Some(id) {
      return false;
    }
    ty = PT_PEN;
  }
  if msg == WM_POINTERDOWN && matches!(ty, PT_PEN | PT_TOUCH) {
    shared.pen.push(PenEvent::Contact);
  }
  match ty {
    PT_PEN => {
      let waited = trace::input("pen");
      let taken = pen(shared, hwnd, msg, id);
      // a stroke that began has drawn a frame without the tip already
      show_hover(shared, hwnd);
      if trace::on() && shared.hover.look().is_some() {
        trace::needs_none(waited);
      }
      taken
    }
    PT_TOUCH => {
      trace::input("touch");
      if msg == WM_POINTERDOWN {
        shared.hover.finger_down();
      }
      let taken = touch(shared, hwnd, msg, id);
      show_hover(shared, hwnd);
      taken
    }
    _ => false,
  }
}

/// Client pixel position of a pointer.
fn client_px(p: &POINTER_INFO, hwnd: HWND) -> (f32, f32) {
  let mut origin = POINT::default();
  let _ = unsafe { ClientToScreen(hwnd, &mut origin) };
  (
    (p.ptPixelLocation.x - origin.x) as f32,
    (p.ptPixelLocation.y - origin.y) as f32,
  )
}

fn pen(shared: &Shared, hwnd: HWND, msg: u32, id: u32) -> bool {
  let pen = &shared.pen;
  if msg == WM_POINTERLEAVE {
    shared.hover.pen(None, Instant::now());
    shared.hover.pen_left();
    pen.promoted(id, true);
    pen.router.borrow_mut().pen_leave();
    pen.set_switches(None);
    pen.show_kind(PointerKind::Pen);
    return false;
  }
  shared.pen_id.set(Some(id));
  let mut latest = POINTER_PEN_INFO::default();
  if unsafe { GetPointerPenInfo(id, &mut latest) }.is_err() {
    return false;
  }
  let info = latest.pointerInfo;
  let flags = info.pointerFlags;
  let kind = pen.kind(
    latest.penFlags & PEN_FLAG_BARREL != 0,
    latest.penFlags & (PEN_FLAG_ERASER | PEN_FLAG_INVERTED) != 0,
  );
  pen.show_kind(kind);
  let hovers = msg == WM_POINTERUPDATE && !flags.contains(POINTER_FLAG_INCONTACT) && shared.inking.get().is_none();
  let at = (hovers && !flags.contains(POINTER_FLAG_CANCELED)).then(|| (kind, client_px(&info, hwnd)));
  shared.hover.pen(at, Instant::now());
  if msg != WM_POINTERDOWN && pen.promoted(id, msg == WM_POINTERUP || flags.contains(POINTER_FLAG_CANCELED)) {
    return false;
  }
  let t = info.dwTime as f64;
  let first = !pen.router.borrow().pen_seen();
  let route = match msg {
    WM_POINTERDOWN => pen.router.borrow_mut().down(
      id,
      Device::Pen,
      client_px(&info, hwnd),
      t,
      Press {
        hand: !pen.tool(),
        button: Button::Primary,
        ctrl: false,
        contact_mm: None,
      },
    ),
    WM_POINTERUPDATE if flags.contains(POINTER_FLAG_INCONTACT) && !flags.contains(POINTER_FLAG_CANCELED) => {
      pen.router.borrow_mut().moved(id, client_px(&info, hwnd))
    }
    WM_POINTERUPDATE if !flags.contains(POINTER_FLAG_CANCELED) => {
      pen.router.borrow_mut().pen_hover(t);
      Route::Ignore
    }
    _ => pen.router.borrow_mut().up(id),
  };
  // a palm that drew before the pen came: the touch stroke in progress and those from just before go
  let palm = pen.router.borrow_mut().take_palm();
  let inking_touch = shared.inking.get().is_some_and(|i| i != id);
  for e in crate::pen::palm_events(palm, inking_touch, route == Route::CancelThenPointer) {
    if e == PenEvent::PalmCancel {
      shared.inking.set(None);
    }
    pen.push(e);
  }
  if first && pen.router.borrow().pen_seen() {
    pen.push(PenEvent::PenSeen);
  }
  let inking = shared.inking.get() == Some(id);
  match route {
    // hovering: a stroke in progress keeps the messages, otherwise they move the mouse; a second pen is swallowed
    Route::Ignore | Route::Gesture | Route::Release | Route::View { .. } => return inking || msg == WM_POINTERDOWN,
    _ => {}
  }
  if let Some(e) = crate::pen::takeover(route, shared.inking.get().is_some()) {
    if e == PenEvent::PalmCancel {
      shared.inking.set(None);
    }
    pen.push(e);
  }
  if msg == WM_POINTERDOWN && !pen.routed() {
    // acts as the mouse: the router gets the mouse messages Windows makes from it instead
    pen.promote(id);
    return false;
  }
  if !inking && msg != WM_POINTERDOWN {
    return false;
  }
  let Some(view) = pen.view() else { return false };
  // coalesced samples since the last message, newest first
  let mut n = 0u32;
  let mut history = Vec::new();
  unsafe {
    if GetPointerPenInfoHistory(id, &mut n, None).is_ok() && n > 0 {
      history.resize(n as usize, POINTER_PEN_INFO::default());
      if GetPointerPenInfoHistory(id, &mut n, Some(history.as_mut_ptr())).is_err() {
        history.clear();
      }
      history.truncate(n as usize);
    }
  }
  if history.is_empty() {
    history.push(latest);
  }
  history.reverse();
  let mut origin = POINT::default();
  let _ = unsafe { ClientToScreen(hwnd, &mut origin) };
  let samples: Vec<Sample> = history.iter().map(|i| pen_sample(i, origin, &view)).collect();
  if msg == WM_POINTERDOWN {
    shared.pen_contact.set(Some((kind, info.dwTime)));
  } else if let Some((was, since)) = shared.pen_contact.get()
    && was != kind
    && msg == WM_POINTERUPDATE
    && flags.contains(POINTER_FLAG_INCONTACT)
    && !flags.contains(POINTER_FLAG_CANCELED)
  {
    // the side button pressed or released on the page: the other tool goes on from here
    shared.pen_contact.set(Some((kind, info.dwTime)));
    pen.push(crate::pen::switched(since, info.dwTime));
    return ink(shared, hwnd, WM_POINTERDOWN, id, kind, flags, samples);
  }
  ink(shared, hwnd, msg, id, kind, flags, samples)
}

/// A finger: pans and zooms, or draws like the pen, or acts as the mouse (returns false), as the router says.
fn touch(shared: &Shared, hwnd: HWND, msg: u32, id: u32) -> bool {
  let pen = &shared.pen;
  let mut info = POINTER_INFO::default();
  if msg == WM_POINTERLEAVE || unsafe { GetPointerInfo(id, &mut info) }.is_err() {
    pen.promoted(id, msg == WM_POINTERLEAVE);
    return false;
  }
  let flags = info.pointerFlags;
  // a finger acting as the mouse: Windows makes the mouse moves and the button up from these
  if msg != WM_POINTERDOWN && pen.promoted(id, msg == WM_POINTERUP || flags.contains(POINTER_FLAG_CANCELED)) {
    return false;
  }
  let at = client_px(&info, hwnd);
  let route = match msg {
    WM_POINTERDOWN => pen.router.borrow_mut().down(
      id,
      Device::Touch,
      at,
      info.dwTime as f64,
      Press {
        hand: !pen.tool(),
        button: Button::Primary,
        ctrl: false,
        contact_mm: contact_mm(id),
      },
    ),
    WM_POINTERUPDATE if !flags.contains(POINTER_FLAG_CANCELED) => {
      // a contact that grows into a palm stops drawing and panning
      let mut router = pen.router.borrow_mut();
      router.touch_size(id, contact_mm(id));
      router.moved(id, at)
    }
    _ => pen.router.borrow_mut().up(id),
  };
  // that palm, or the first of two fingers: what it drew goes
  let palm = pen.router.borrow_mut().take_palm();
  for e in crate::pen::palm_events(palm, shared.inking.get().is_some(), false) {
    if e == PenEvent::PalmCancel {
      shared.inking.set(None);
    }
    pen.push(e);
  }
  match route {
    Route::Ignore | Route::Gesture => return true,
    Route::Release => {
      // a cancelled gesture never flings
      if msg == WM_POINTERUP && !flags.contains(POINTER_FLAG_CANCELED) {
        pen.push(PenEvent::Release {
          t_ms: info.dwTime as f64,
        });
      }
      return true;
    }
    Route::View { dx, dy, factor, at } => {
      pen.push(PenEvent::View {
        dx,
        dy,
        factor,
        at,
        t_ms: info.dwTime as f64,
      });
      render_moved(shared, hwnd);
      return true;
    }
    _ => {}
  }
  let inking = shared.inking.get() == Some(id);
  if msg == WM_POINTERDOWN && !pen.routed() {
    pen.promote(id);
    return false;
  }
  if !inking && msg != WM_POINTERDOWN {
    return false;
  }
  let Some(view) = pen.view() else { return false };
  let mut n = 0u32;
  let mut history = Vec::new();
  unsafe {
    if GetPointerInfoHistory(id, &mut n, None).is_ok() && n > 0 {
      history.resize(n as usize, POINTER_INFO::default());
      if GetPointerInfoHistory(id, &mut n, Some(history.as_mut_ptr())).is_err() {
        history.clear();
      }
      history.truncate(n as usize);
    }
  }
  if history.is_empty() {
    history.push(info);
  }
  history.reverse();
  let mut origin = POINT::default();
  let _ = unsafe { ClientToScreen(hwnd, &mut origin) };
  let samples = history.iter().map(|p| sample(p, origin, &view)).collect();
  ink(shared, hwnd, msg, id, PointerKind::Touch, flags, samples)
}

/// Larger side of a touch contact in mm: its contact rectangle (pixels) scaled by the digitizer's size (himetric) per
/// display pixel. `None` where the digitizer reports no contact area.
fn contact_mm(id: u32) -> Option<f32> {
  let mut touch = POINTER_TOUCH_INFO::default();
  unsafe { GetPointerTouchInfo(id, &mut touch) }.ok()?;
  if touch.touchMask & TOUCH_MASK_CONTACTAREA == 0 {
    return None;
  }
  let (mut dev, mut disp) = (RECT::default(), RECT::default());
  unsafe { GetPointerDeviceRects(touch.pointerInfo.sourceDevice, &mut dev, &mut disp) }.ok()?;
  let mm_per_px = |himetric: i32, px: i32| (himetric > 0 && px > 0).then(|| himetric as f32 / 100.0 / px as f32);
  let mx = mm_per_px(dev.right - dev.left, disp.right - disp.left)?;
  let my = mm_per_px(dev.bottom - dev.top, disp.bottom - disp.top)?;
  let c = touch.rcContact;
  Some(((c.right - c.left) as f32 * mx).max((c.bottom - c.top) as f32 * my))
}

/// Feeds a drawing contact to the editor and draws the stroke in progress.
fn ink(
  shared: &Shared,
  hwnd: HWND,
  msg: u32,
  id: u32,
  kind: PointerKind,
  flags: POINTER_FLAGS,
  samples: Vec<Sample>,
) -> bool {
  match msg {
    WM_POINTERDOWN => {
      shared.inking.set(Some(id));
      shared.pen.push(PenEvent::Down(kind, samples[0]));
      if samples.len() > 1 {
        shared.pen.push(PenEvent::Move(samples[1..].to_vec()));
      }
    }
    WM_POINTERUPDATE if flags.contains(POINTER_FLAG_CANCELED) => {
      shared.inking.set(None);
      shared.pen.push(PenEvent::Cancel);
    }
    WM_POINTERUPDATE if flags.contains(POINTER_FLAG_INCONTACT) => shared.pen.push(PenEvent::Move(samples)),
    WM_POINTERUPDATE => return true,
    _ => {
      shared.inking.set(None);
      // the lift's own time: a palm held still before lifting counts from then
      shared.pen.push(if flags.contains(POINTER_FLAG_CANCELED) {
        PenEvent::Cancel
      } else {
        PenEvent::UpAt(samples.last().map_or(0, |s| s.t_ms))
      });
      return true;
    }
  }
  let since = shared.wet_drawn.get().map(|t| t.elapsed());
  if crate::pen::draws_now(more_samples(hwnd), since) {
    shared.wet_drawn.set(Some(Instant::now()));
    render_wet(shared);
  }
  true
}

/// Whether a newer pointer update already waits for this window. Runs messages sent by other threads first, whatever
/// their kind: nothing may be borrowed.
fn more_samples(hwnd: HWND) -> bool {
  let mut msg = MSG::default();
  // SAFETY: `msg` outlives the call, which leaves the message in the queue
  unsafe { PeekMessageW(&mut msg, Some(hwnd), WM_POINTERUPDATE, WM_POINTERUPDATE, PM_NOREMOVE) }.as_bool()
}

/// Whether a new pointer contact already waits: ink stays ahead of pan frames. Runs sent messages first; nothing may be
/// borrowed.
fn pointer_down_waiting(hwnd: HWND) -> bool {
  let mut msg = MSG::default();
  // SAFETY: `msg` outlives the call, which leaves the message in the queue
  unsafe { PeekMessageW(&mut msg, Some(hwnd), WM_POINTERDOWN, WM_POINTERDOWN, PM_NOREMOVE) }.as_bool()
}

fn schedule_hover_timer(hwnd: HWND, wait: Duration) {
  let ms = (wait.as_millis() as u32).saturating_add(1);
  // SAFETY: `hwnd` is our child window on this thread
  let _ = unsafe { SetTimer(Some(hwnd), HOVER_TIMER, ms, None) };
}

/// Sample in page points, sub-pixel from the himetric position where the device reports its rectangles.
fn sample(p: &POINTER_INFO, client: POINT, view: &View) -> Sample {
  let (mut dev, mut disp) = (RECT::default(), RECT::default());
  let (x, y) = if unsafe { GetPointerDeviceRects(p.sourceDevice, &mut dev, &mut disp) }.is_ok()
    && dev.right > dev.left
    && dev.bottom > dev.top
  {
    let fx = (disp.right - disp.left) as f32 / (dev.right - dev.left) as f32;
    let fy = (disp.bottom - disp.top) as f32 / (dev.bottom - dev.top) as f32;
    (
      disp.left as f32 + (p.ptHimetricLocation.x - dev.left) as f32 * fx,
      disp.top as f32 + (p.ptHimetricLocation.y - dev.top) as f32 * fy,
    )
  } else {
    (p.ptPixelLocation.x as f32, p.ptPixelLocation.y as f32)
  };
  let at = view.to_page(oxnote_core::Point::new(x - client.x as f32, y - client.y as f32));
  Sample::new(at.x, at.y, p.dwTime)
}

/// Pen sample with pressure and tilt.
fn pen_sample(info: &POINTER_PEN_INFO, client: POINT, view: &View) -> Sample {
  let (tx, ty) = (info.tiltX as f32, info.tiltY as f32);
  let tilted = tx != 0.0 || ty != 0.0;
  Sample {
    pressure: (info.penMask & PEN_MASK_PRESSURE != 0).then_some(info.pressure as f32 / 1024.0),
    tilt: tilted.then(|| (tx.to_radians().tan().hypot(ty.to_radians().tan())).atan()),
    azimuth: tilted.then(|| ty.atan2(tx)),
    ..sample(&info.pointerInfo, client, view)
  }
}

/// Shows the page where the finger has moved it, right from the window procedure. The app moves its view with its next
/// frame, which draws only what this one did not.
fn render_moved(shared: &Shared, hwnd: HWND) {
  // ink stays first: never draw a pan frame during a stroke
  if shared.inking.get().is_some() {
    return;
  }
  let Some(view) = shared.pen.moved_view() else { return };
  let stale = shared
    .surface
    .try_borrow()
    .is_ok_and(|s| s.as_ref().is_some_and(|s| s.shown != Some(s.full(&view))));
  if !stale {
    return;
  }
  let since = shared.presented.get().map(|t| t.elapsed());
  match crate::pen::pan_frame(frame_time(shared, hwnd), since, false) {
    crate::pen::PanFrame::After(wait) => {
      schedule_hover_timer(hwnd, wait);
      return;
    }
    crate::pen::PanFrame::Draw => {}
  }
  // let a waiting pen contact (or second finger) run ahead of a pan frame; retry shortly if it turned out to be a palm
  if pointer_down_waiting(hwnd) {
    schedule_hover_timer(hwnd, Duration::from_millis(u64::from(RETRY_MS)));
    return;
  }
  let Ok(mut s) = shared.surface.try_borrow_mut() else {
    return;
  };
  // at the edge of the page it stays; re-checked after PeekMessageW
  if let Some(s) = s.as_mut()
    && s.shown != Some(s.full(&view))
  {
    present(shared, s, &view, true);
  }
}

/// Draws the page with the stroke or lasso line in progress and presents it, right from the window procedure.
fn render_wet(shared: &Shared) {
  let (Some(stroke), Some(view)) = (shared.pen.wet(), shared.pen.view()) else {
    return;
  };
  let Ok(mut s) = shared.surface.try_borrow_mut() else {
    return;
  };
  let Some(s) = s.as_mut() else { return };
  s.canvas
    .set_wet(&s.gpu.device, &s.gpu.queue, std::slice::from_ref(&stroke));
  present(shared, s, &view, true);
}

/// Shows the hovering tip as the cursor, or draws it, or the page without it, where the frame on screen differs; the page
/// itself is reused.
fn show_hover(shared: &Shared, hwnd: HWND) {
  ask_cursor(shared);
  let stale = |s: &Surface| {
    let wanted = shared.hover.preview();
    s.canvas.preview() != wanted
      || (shared.pointer.get() == Pointer::Hidden) != wanted.is_some()
      || shared.hover.probe_due(Instant::now())
  };
  let draws = || {
    let since = shared.hover_drawn.get().map(|t| t.elapsed());
    match shared
      .hover
      .next(frame_time(shared, hwnd), since, || more_samples(hwnd))
    {
      Next::Draw => true,
      Next::Newer => false,
      // without a timer nothing would draw the last move
      Next::After(wait) => unsafe { SetTimer(Some(hwnd), HOVER_TIMER, wait.as_millis() as u32 + 1, None) == 0 },
    }
  };
  hover::show(&shared.surface, stale, draws, |s| {
    if let Some(view) = shared.pen.view() {
      present(shared, s, &view, true);
    }
  });
  settle_pointer(shared);
  sync_cursor_timer(shared, hwnd);
}

/// Arms `CURSOR_TIMER` only while the cursor is actively asked for under a hovering pen, never at rest.
fn sync_cursor_timer(shared: &Shared, hwnd: HWND) {
  let wait = matches!(shared.pointer.get(), Pointer::Tip(_))
    .then(|| shared.hover.ask_wait(Instant::now()))
    .flatten();
  match wait {
    Some(wait) => {
      if !shared.cursor_timer.get() {
        let ms = (wait.as_millis() as u32).max(1).saturating_add(1);
        // SAFETY: `hwnd` is our child window on this thread
        if unsafe { SetTimer(Some(hwnd), CURSOR_TIMER, ms, None) } != 0 {
          shared.cursor_timer.set(true);
        }
      }
    }
    None => {
      if shared.cursor_timer.replace(false) {
        // SAFETY: as above
        let _ = unsafe { KillTimer(Some(hwnd), CURSOR_TIMER) };
      }
    }
  }
}

/// Asks the system whether it shows the tip's cursor under the pen, until it says so or the tip is drawn instead.
fn ask_cursor(shared: &Shared) {
  if !shared.hover.asks() || !matches!(shared.pointer.get(), Pointer::Tip(_)) {
    return;
  }
  let Some((shows, flags)) = cursor::shown(shared.cursor.get()) else {
    return;
  };
  if let Some(shows) = shared.hover.answer(shows, Instant::now()) {
    let by = if shows { "cursor" } else { "drawn" };
    trace::event(|| serde_json::json!({"hover_tip": by, "cursor_flags": flags}));
  }
}

/// Sets the cursor that goes with the frame on screen.
fn settle_pointer(shared: &Shared) {
  let on_screen = match shared.surface.try_borrow() {
    Ok(s) => s.as_ref().is_some_and(|s| s.canvas.preview().is_some()),
    // being drawn: it settles that itself
    Err(_) => return,
  };
  set_pointer(shared, on_screen);
}

/// Time between two frames of the display `hwnd` is on. Reading it can take ms: again for another display, and now and
/// then because its rate may have changed.
fn frame_time(shared: &Shared, hwnd: HWND) -> Duration {
  let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
  if let Some((time, of, read)) = shared.frame_time.get()
    && of == monitor
    && read.elapsed() < Duration::from_secs(10)
  {
    return time;
  }
  let mut info = MONITORINFOEXW::default();
  info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
  let mut mode = DEVMODEW {
    dmSize: size_of::<DEVMODEW>() as u16,
    ..Default::default()
  };
  // SAFETY: both structs outlive the calls and have their sizes set; the first field of `info` is the plain MONITORINFO
  let known = unsafe {
    GetMonitorInfoW(monitor, (&raw mut info).cast()).as_bool()
      && EnumDisplaySettingsW(PCWSTR(info.szDevice.as_ptr()), ENUM_CURRENT_SETTINGS, &mut mode).as_bool()
  };
  let time = hover::frame_time(if known { mode.dmDisplayFrequency } else { 0 });
  shared.frame_time.set(Some((time, monitor, Instant::now())));
  time
}

enum Presented {
  Yes,
  /// The swap chain takes no frame yet: the timer or the next paint tries again.
  Later,
  /// The surface has to be configured again.
  Lost,
}

/// Whether the swap chain takes a frame now; takes the ticket for it.
fn poll_ticket(surface: &wgpu::Surface) -> bool {
  // SAFETY: the handle lives as long as the swap chain, which `surface` keeps; waiting for no time only asks
  unsafe {
    surface
      .as_hal::<wgpu::hal::api::Dx12>()
      .and_then(|s| s.waitable_handle().map(|h| WaitForSingleObject(h, 0) == WAIT_OBJECT_0))
      .unwrap_or(true)
  }
}

/// Draws the page with the hovering tip on the whole surface and presents it. `direct`: from the window procedure.
fn present(shared: &Shared, s: &mut Surface, view: &View, direct: bool) -> Presented {
  let start = Instant::now();
  let display = shared.frame_time.get().map_or(hover::frame_time(0), |f| f.0);
  let ticket = shared.tickets.borrow_mut().take(start, || poll_ticket(&s.surface));
  let owed = match ticket {
    Ok(owed) => owed,
    Err(owed) => {
      trace::refused();
      if owed > display {
        // the tip on screen falls behind: better the cursor
        shared.hover.drawn(owed, display, start);
        set_pointer(shared, s.canvas.preview().is_some());
      }
      if let Some(hwnd) = shared.hwnd.get() {
        unsafe { SetTimer(Some(hwnd), HOVER_TIMER, RETRY_MS, None) };
      }
      return Presented::Later;
    }
  };
  let shown = view.size_px;
  let view = s.full(view);
  let frame = match s.surface.get_current_texture() {
    wgpu::CurrentSurfaceTexture::Success(f) | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
    _ => {
      set_pointer(shared, false);
      s.surface.configure(&s.gpu.device, &s.config);
      shared.tickets.borrow_mut().spent();
      s.shown = None;
      return Presented::Lost;
    }
  };
  let acquired = Instant::now();
  let preview = shared.hover.preview();
  if preview.is_some() {
    shared.hover_drawn.set(Some(acquired));
  }
  let (device, queue) = (&s.gpu.device, &s.gpu.queue);
  s.canvas.set_preview(preview);
  s.canvas.set_shown(Some(shown));
  s.canvas.time_gpu(device, queue, trace::on());
  let target = frame.texture.create_view(&Default::default());
  s.canvas.render(device, queue, &target, &view);
  let rendered = Instant::now();
  s.gpu.queue.present(frame);
  let end = Instant::now();
  shared.tickets.borrow_mut().spent();
  s.shown = Some(view);
  shared.presented.set(Some(end));
  shared.hover.drawn(owed + (end - start), display, end);
  set_pointer(shared, preview.is_some());
  if trace::on() {
    let frame = trace::Frame {
      direct,
      owed,
      acquire: acquired - start,
      render: rendered - acquired,
      present: end - rendered,
      tip: preview.is_some(),
      shown,
      images_requested: s.canvas.images_requested(),
      pdf_pending: s.canvas.pdf_tiles_pending(),
    };
    let (stats, shapes) = (s.canvas.frame_stats(), s.canvas.shape_stats());
    trace::frame(|| s.gpu.describe(), &frame, &view, stats, shapes);
  }
  Presented::Yes
}

/// Sets the cursor at once, also under a pointer that rests; `WM_SETCURSOR` does the same with every move. `on_screen`:
/// the frame on screen has a tip. Asks no window what is under the pointer: that sends messages, and GPUI may be painting.
fn set_pointer(shared: &Shared, on_screen: bool) {
  let hover = &shared.hover;
  let mut pointer = tip_cursor::pointer(hover.look(), hover.preview().is_some(), on_screen);
  if shared.pointer.get() == pointer {
    return;
  }
  let mut old = None;
  let cursor = match pointer {
    // SAFETY: the arrow is a shared system cursor
    Pointer::System => unsafe { LoadCursorW(None, IDC_ARROW) }.ok(),
    Pointer::Hidden => None,
    Pointer::Tip(look) => match shared.cursors.borrow_mut().get(look, cursor::make) {
      Some((cursor, unused)) => {
        old = unused;
        Some(cursor)
      }
      None => {
        // drawn from the next move on
        hover.set_way(Way::Drawn);
        trace::event(|| serde_json::json!({"hover_tip": "drawn", "cursor_flags": null}));
        pointer = Pointer::System;
        // SAFETY: as above
        unsafe { LoadCursorW(None, IDC_ARROW) }.ok()
      }
    },
  };
  shared.pointer.set(pointer);
  shared.cursor.set(cursor.filter(|_| pointer != Pointer::System));
  // SAFETY: the arrow, or a cursor of `cursors`
  unsafe { SetCursor(cursor) };
  cursor::destroy(old);
}

/// Size of the surface for a canvas of `canvas` pixels on a monitor of `monitor`: it never shrinks below `old`.
fn surface_size(old: [u32; 2], canvas: [i32; 2], monitor: [i32; 2]) -> [u32; 2] {
  std::array::from_fn(|i| old[i].max(canvas[i].max(monitor[i]).max(1) as u32))
}

/// Where the child window goes for a canvas at `canvas` in a client area of `client`: at the right and bottom edge
/// it reaches past the client area, which cuts it off, so a growing window shows the page at once.
fn child_rect(canvas: [i32; 4], client: [i32; 2], surface: [u32; 2]) -> [i32; 4] {
  let len = |i: usize| {
    // rounding and a window border leave a pixel
    if canvas[i] + canvas[i + 2] + 1 >= client[i] {
      surface[i] as i32
    } else {
      canvas[i + 2]
    }
  };
  [canvas[0], canvas[1], len(0), len(1)]
}

fn client_size(hwnd: HWND) -> [i32; 2] {
  let mut r = RECT::default();
  // SAFETY: `r` outlives the call
  let _ = unsafe { GetClientRect(hwnd, &mut r) };
  [r.right, r.bottom]
}

/// Size of the monitor `hwnd` is on, zero if unknown.
fn monitor_size(hwnd: HWND) -> [i32; 2] {
  let mut info = MONITORINFO {
    cbSize: size_of::<MONITORINFO>() as u32,
    ..Default::default()
  };
  // SAFETY: `info` outlives the call and has its size set
  let _ = unsafe { GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut info) };
  let r = info.rcMonitor;
  [r.right - r.left, r.bottom - r.top]
}

impl ChildWindowHost {
  fn teardown(&mut self) {
    self.watch.end();
    // taken out first: dropping them calls DXGI and COM, which may run other messages
    drop(self.shared.surface.take());
    self.shared.tickets.borrow_mut().spent();
    drop(self.shared.touchpad.take());
    self.shared.hwnd.set(None);
    self.shared.cursor_timer.set(false);
    if let Some(hwnd) = self.hwnd.take() {
      self.shared.pointer.set(Pointer::System);
      self.shared.cursor.set(None);
      // SAFETY: the arrow is a shared system cursor; those destroyed next are no longer set
      unsafe { SetCursor(LoadCursorW(None, IDC_ARROW).ok()) };
      cursor::destroy(self.shared.cursors.take().take());
      unsafe {
        let _ = DestroyWindow(hwnd);
      }
    }
  }

  fn ensure(&mut self, window: &Window, rect: [i32; 4]) -> Result<RefMut<'_, Surface>> {
    if self.shared.surface.borrow().is_none() {
      let RawWindowHandle::Win32(parent) = HasWindowHandle::window_handle(window)
        .context("window handle")?
        .as_raw()
      else {
        anyhow::bail!("not a Win32 window");
      };
      let parent = HWND(parent.hwnd.get() as *mut _);
      self.shared.parent.set(Some(parent));
      let rect = [rect[0], rect[1], rect[2].max(1), rect[3].max(1)];
      let size = surface_size([0, 0], [rect[2], rect[3]], monitor_size(parent));
      let hwnd = unsafe {
        let hinst = GetModuleHandleW(None)?;
        let class = w!("oxnote_canvas");
        RegisterClassW(&WNDCLASSW {
          lpfnWndProc: Some(wndproc),
          hInstance: hinst.into(),
          lpszClassName: class,
          ..Default::default()
        });
        CreateWindowExW(
          WINDOW_EX_STYLE(0),
          class,
          w!(""),
          WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS,
          rect[0],
          rect[1],
          rect[2],
          rect[3],
          Some(parent),
          None,
          Some(hinst.into()),
          None,
        )?
      };
      pen_switch::register(hwnd);
      *self.shared.touchpad.borrow_mut() = Touchpad::new(hwnd).ok().map(Rc::new);
      self.hwnd = Some(hwnd);
      self.shared.hwnd.set(Some(hwnd));
      self.pos = rect;
      self.holes.clear();
      let instance = gpu::instance(wgpu::Backends::DX12);
      let surface = unsafe {
        instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
          raw_display_handle: Some(raw_window_handle::RawDisplayHandle::Windows(
            raw_window_handle::WindowsDisplayHandle::new(),
          )),
          raw_window_handle: RawWindowHandle::Win32(raw_window_handle::Win32WindowHandle::new(
            std::num::NonZeroIsize::new(hwnd.0 as isize).context("null HWND")?,
          )),
        })?
      };
      let gpu = Gpu::new(&instance, Some(&surface))?;
      let caps = surface.get_capabilities(&gpu.adapter);
      let format = caps
        .formats
        .iter()
        .copied()
        .find(|f| !f.has_srgb_suffix())
        .unwrap_or(caps.formats[0]);
      let present_mode = if caps.present_modes.contains(&wgpu::PresentMode::Mailbox) {
        wgpu::PresentMode::Mailbox
      } else {
        wgpu::PresentMode::Fifo
      };
      let config = wgpu::SurfaceConfiguration {
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        format,
        width: size[0],
        height: size[1],
        present_mode,
        desired_maximum_frame_latency: 2,
        alpha_mode: caps.alpha_modes[0],
        view_formats: vec![],
        color_space: wgpu::SurfaceColorSpace::Auto,
      };
      surface.configure(&gpu.device, &config);
      let canvas = new_canvas(&gpu.device, &gpu.queue, format);
      *self.shared.surface.borrow_mut() = Some(Surface {
        surface,
        config,
        canvas,
        gpu,
        shown: None,
      });
    }
    Ok(RefMut::map(self.shared.surface.borrow_mut(), |s| {
      s.as_mut().expect("surface")
    }))
  }

  /// Moves the child to `rect` (physical pixels in the parent's client area).
  fn place(&mut self, rect: [i32; 4]) {
    if rect == self.pos {
      return;
    }
    self.pos = rect;
    let Some(hwnd) = self.hwnd else { return };
    unsafe {
      let _ = SetWindowPos(
        hwnd,
        None,
        rect[0],
        rect[1],
        rect[2],
        rect[3],
        SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOCOPYBITS | SWP_NOREDRAW,
      );
    }
  }

  /// Draws the page on the whole surface and presents it; `None` when no frame could be had (yet).
  fn render(&self, view: &View) -> Option<Duration> {
    let t = Instant::now();
    let mut s = self.shared.surface.borrow_mut();
    let s = s.as_mut()?;
    match present(&self.shared, s, view, false) {
      Presented::Yes => Some(t.elapsed()),
      Presented::Later | Presented::Lost => None,
    }
  }

  /// Leaves `holes` (child client pixels) to the GPUI content painted there.
  fn cut_out(&mut self, holes: Vec<[i32; 4]>) {
    let Some(hwnd) = self.hwnd else { return };
    if holes == self.holes {
      return;
    }
    unsafe {
      if holes.is_empty() {
        SetWindowRgn(hwnd, None, true);
      } else {
        let rgn = CreateRectRgn(0, 0, i16::MAX.into(), i16::MAX.into());
        for h in &holes {
          let hole = CreateRectRgn(h[0], h[1], h[0] + h[2], h[1] + h[3]);
          CombineRgn(Some(rgn), Some(rgn), Some(hole), RGN_DIFF);
          let _ = DeleteObject(hole.into());
        }
        // the system owns the region afterwards
        SetWindowRgn(hwnd, Some(rgn), true);
      }
    }
    self.holes = holes;
  }
}

impl Host for ChildWindowHost {
  fn name(&self) -> &'static str {
    "child window"
  }

  fn step_touchpad(&mut self) -> bool {
    let touchpad = self.shared.touchpad.borrow().clone();
    let Some((gesture, more)) = touchpad.map(|t| t.step()) else {
      return false;
    };
    if let (Some(gesture), Some(hwnd)) = (gesture, self.hwnd) {
      let mut p = POINT::default();
      // SAFETY: `p` outlives the calls
      let held = |key: VIRTUAL_KEY| unsafe { GetKeyState(i32::from(key.0)) } < 0;
      unsafe {
        let _ = GetCursorPos(&mut p);
        let _ = ScreenToClient(hwnd, &mut p);
      }
      self.shared.pen.push(PenEvent::Touchpad {
        gesture,
        at: (p.x as f32, p.y as f32),
        ctrl: held(VK_CONTROL),
        shift: held(VK_SHIFT),
      });
    }
    more
  }

  fn preparer(&mut self, window: &mut Window) -> PagePreparer {
    let pos = self.pos;
    self.ensure(window, pos).expect("canvas surface").canvas.preparer()
  }

  fn set_prepared(&mut self, window: &mut Window, page: PreparedPage) -> Option<Rect> {
    let pos = self.pos;
    let mut guard = self.ensure(window, pos).expect("canvas surface");
    let s = &mut *guard;
    s.canvas.set_prepared(&s.gpu.device, &s.gpu.queue, page);
    s.canvas.page_bounds()
  }

  fn paint(
    &mut self,
    window: &mut Window,
    bounds: Bounds<Pixels>,
    view: &View,
    overlays: &[Bounds<Pixels>],
    redraw: bool,
  ) -> Option<Duration> {
    let scale = window.scale_factor();
    let rect = physical(bounds, scale);
    drop(self.ensure(window, rect).expect("canvas surface"));
    self.shared.pen.set_view(*view);
    self.shared.hover.set_view(*view);
    if let Some(hwnd) = self.hwnd {
      frame_time(&self.shared, hwnd);
    }
    let rect = [rect[0], rect[1], rect[2].max(1), rect[3].max(1)];
    let parent = self.shared.parent.get()?;
    self.watch.set(trace::on(), parent);
    let (urgent, view_stale, size) = {
      let mut s = self.shared.surface.borrow_mut();
      let s = s.as_mut()?;
      let old = [s.config.width, s.config.height];
      let size = surface_size(old, [rect[2], rect[3]], monitor_size(parent));
      if size != old {
        [s.config.width, s.config.height] = size;
        s.surface.configure(&s.gpu.device, &s.config);
        self.shared.tickets.borrow_mut().spent();
        s.shown = None;
      }
      let hovered = s.canvas.preview() != self.shared.hover.preview();
      let full = s.full(view);
      let view_stale = s.shown != Some(full);
      let panned_only = s.shown.is_some_and(|shown| {
        shown != full
          && View {
            origin: full.origin,
            ..shown
          } == full
      });
      (redraw || hovered || (view_stale && !panned_only), view_stale, size)
    };
    let took = if urgent || view_stale {
      let direct_pan = !urgent && self.shared.pen.moved_view().is_some();
      let since = self.shared.presented.get().map(|t| t.elapsed());
      let ft = self
        .hwnd
        .map_or(hover::frame_time(0), |hwnd| frame_time(&self.shared, hwnd));
      match crate::pen::pan_frame(ft, since, !direct_pan) {
        crate::pen::PanFrame::Draw => self.render(view),
        crate::pen::PanFrame::After(wait) => {
          if let Some(hwnd) = self.hwnd {
            schedule_hover_timer(hwnd, wait);
          }
          None
        }
      }
    } else {
      None
    };
    self.place(child_rect(rect, client_size(parent), size));
    let holes = overlays
      .iter()
      .map(|b| {
        [
          (f32::from(b.origin.x) * scale).floor() as i32 - rect[0],
          (f32::from(b.origin.y) * scale).floor() as i32 - rect[1],
          (f32::from(b.size.width) * scale).ceil() as i32 + 1,
          (f32::from(b.size.height) * scale).ceil() as i32 + 1,
        ]
      })
      .collect();
    self.cut_out(holes);
    // another tool, zoom or window in front, which needs no frame
    settle_pointer(&self.shared);
    if let Some(hwnd) = self.hwnd {
      sync_cursor_timer(&self.shared, hwnd);
    }
    took
  }

  fn with_canvas(&mut self, f: &mut dyn FnMut(&wgpu::Device, &wgpu::Queue, &mut Canvas)) {
    if let Some(s) = self.shared.surface.borrow_mut().as_mut() {
      f(&s.gpu.device, &s.gpu.queue, &mut s.canvas);
    }
  }

  fn pen_input(&self) -> Option<Rc<PenInput>> {
    Some(self.shared.pen.clone())
  }

  fn hover(&self) -> &Rc<Hover> {
    &self.shared.hover
  }

  fn sees_pointer(&self) -> bool {
    true
  }

  fn owes_frame(&self) -> bool {
    self.shared.tickets.borrow().owes_frame()
  }

  fn shows(&self, view: &View) -> bool {
    let s = self.shared.surface.try_borrow();
    s.is_ok_and(|s| s.as_ref().is_some_and(|s| s.shown == Some(s.full(view))))
  }

  fn wait_gpu(&self) {
    if let Some(s) = self.shared.surface.borrow().as_ref() {
      s.gpu.wait();
    }
  }

  fn shutdown(&mut self, _: &mut Window) {
    self.teardown();
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  const MONITOR: [i32; 2] = [1920, 1080];

  #[test]
  fn resizing_the_window_leaves_surface_and_child_alone() {
    let mut size = surface_size([0, 0], [800, 600], MONITOR);
    let first = child_rect([300, 80, 800, 600], [1100, 680], size);
    for (w, h) in [(801, 600), (1200, 900), (1620, 1000), (200, 100)] {
      size = surface_size(size, [w, h], MONITOR);
      assert_eq!(size, [1920, 1080]);
      assert_eq!(child_rect([300, 80, w, h], [300 + w, 80 + h], size), first);
    }
  }

  #[test]
  fn child_ends_where_something_else_begins() {
    // a panel on the right, a border of one pixel at the bottom
    let rect = child_rect([300, 80, 500, 600], [1100, 681], [1920, 1080]);
    assert_eq!(rect, [300, 80, 500, 1080]);
  }

  #[test]
  fn surface_grows_for_a_larger_monitor_or_canvas_and_stays() {
    assert_eq!(surface_size([1920, 1080], [900, 700], [2560, 1440]), [2560, 1440]);
    assert_eq!(surface_size([2560, 1440], [900, 700], MONITOR), [2560, 1440]);
    assert_eq!(surface_size([1920, 1080], [3000, 700], MONITOR), [3000, 1080]);
    assert_eq!(surface_size([0, 0], [0, 0], [0, 0]), [1, 1]);
  }
}
