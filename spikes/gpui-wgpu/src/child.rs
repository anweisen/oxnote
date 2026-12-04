//! Approach A: a Win32 child window owned by the GPUI window, with its own wgpu surface.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::Pointer::{
  GetPointerInfo, GetPointerPenInfo, GetPointerPenInfoHistory, GetPointerType, POINTER_INFO, POINTER_PEN_INFO,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

use crate::gpu::SurfaceCanvas;
use crate::stats::Stats;

pub struct ChildState {
  pub sc: SurfaceCanvas,
  pub stats: Stats,
  pub pen_events: u64,
  pub mouse_events: u64,
  pub last_pen: Option<(u32, i32, i32)>,
  pub down: bool,
  pub parent: HWND,
  pub mode: InputMode,
  pub render_on_input: bool,
}

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum InputMode {
  /// The child takes all input itself; GPUI sees nothing over the canvas.
  Own,
  /// WM_NCHITTEST returns HTTRANSPARENT: input falls through to the GPUI window.
  Transparent,
  /// The child draws from its own input and re-posts mouse messages to the GPUI window.
  Forward,
}

thread_local! {
  static STATE: RefCell<Option<Rc<RefCell<ChildState>>>> = const { RefCell::new(None) };
}

pub struct Child {
  pub hwnd: HWND,
  pub state: std::mem::ManuallyDrop<Rc<RefCell<ChildState>>>,
  pub pos: [i32; 4],
  holes: Vec<[i32; 4]>,
}

impl Drop for Child {
  fn drop(&mut self) {
    STATE.with(|s| *s.borrow_mut() = None);
    // the last reference: drops the surface and device while the HWND still exists
    unsafe {
      std::mem::ManuallyDrop::drop(&mut self.state);
      let _ = DestroyWindow(self.hwnd);
    }
  }
}

impl Child {
  /// # Safety
  /// `parent` must be a live window owned by this thread.
  pub unsafe fn new(parent: HWND, rect: [i32; 4], mode: InputMode) -> Self {
    unsafe {
      let hinst = GetModuleHandleW(None).unwrap();
      let class = w!("oxnote_spike_canvas");
      let wc = WNDCLASSW {
        lpfnWndProc: Some(wndproc),
        hInstance: hinst.into(),
        lpszClassName: class,
        hCursor: LoadCursorW(None, IDC_CROSS).unwrap(),
        ..Default::default()
      };
      RegisterClassW(&wc);
      let hwnd = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        class,
        w!(""),
        WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS,
        rect[0],
        rect[1],
        rect[2].max(1),
        rect[3].max(1),
        Some(parent),
        None,
        Some(hinst.into()),
        None,
      )
      .expect("CreateWindowExW");
      let instance = crate::gpu::Gpu::instance();
      let surface = instance
        .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
          raw_display_handle: Some(raw_window_handle::RawDisplayHandle::Windows(
            raw_window_handle::WindowsDisplayHandle::new(),
          )),
          raw_window_handle: raw_window_handle::RawWindowHandle::Win32({
            let mut h =
              raw_window_handle::Win32WindowHandle::new(std::num::NonZeroIsize::new(hwnd.0 as isize).unwrap());
            // Vulkan needs the hinstance
            h.hinstance = std::num::NonZeroIsize::new(hinst.0 as isize);
            h
          }),
        })
        .expect("surface");
      let sc = SurfaceCanvas::new(instance, surface, [rect[2] as u32, rect[3] as u32]);
      let state = Rc::new(RefCell::new(ChildState {
        sc,
        stats: Stats::new(format!(
          "A child-hwnd backend={:?} present={:?} input={mode:?}",
          crate::stats::backends(),
          crate::stats::present_mode()
        )),
        pen_events: 0,
        mouse_events: 0,
        last_pen: None,
        down: false,
        parent,
        mode,
        render_on_input: std::env::var("SPIKE_RENDER_ON_INPUT").is_ok(),
      }));
      STATE.with(|s| *s.borrow_mut() = Some(state.clone()));
      Self {
        hwnd,
        state: std::mem::ManuallyDrop::new(state),
        pos: rect,
        holes: Vec::new(),
      }
    }
  }

  /// Excludes `holes` (child client pixels) from the child's window region, so GPUI content
  /// painted there (popups, overlays) shows instead of the canvas.
  pub fn cut_out(&mut self, holes: &[[i32; 4]]) {
    if holes == self.holes.as_slice() {
      return;
    }
    self.holes = holes.to_vec();
    use windows::Win32::Graphics::Gdi::{CombineRgn, CreateRectRgn, DeleteObject, RGN_DIFF, SetWindowRgn};
    unsafe {
      if holes.is_empty() {
        SetWindowRgn(self.hwnd, None, true);
        return;
      }
      let rgn = CreateRectRgn(0, 0, self.pos[2], self.pos[3]);
      for h in holes {
        let hole = CreateRectRgn(h[0], h[1], h[0] + h[2], h[1] + h[3]);
        CombineRgn(Some(rgn), Some(rgn), Some(hole), RGN_DIFF);
        let _ = DeleteObject(hole.into());
      }
      // the system owns the region afterwards
      SetWindowRgn(self.hwnd, Some(rgn), true);
    }
  }

  /// Moves the child to `rect` (physical pixels, parent client coordinates).
  pub fn place(&mut self, rect: [i32; 4]) {
    if rect != self.pos {
      self.pos = rect;
      unsafe {
        let _ = SetWindowPos(
          self.hwnd,
          None,
          rect[0],
          rect[1],
          rect[2].max(1),
          rect[3].max(1),
          SWP_NOZORDER | SWP_NOACTIVATE,
        );
      }
      if let Ok(mut s) = self.state.try_borrow_mut() {
        s.sc.resize([rect[2] as u32, rect[3] as u32]);
      }
    }
  }
}

fn lparam_xy(l: LPARAM) -> (i32, i32) {
  ((l.0 & 0xffff) as i16 as i32, ((l.0 >> 16) & 0xffff) as i16 as i32)
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
  let t = Instant::now();
  let state = STATE.with(|s| s.borrow().clone());
  let Some(state) = state else {
    return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
  };
  let Ok(mut s) = state.try_borrow_mut() else {
    return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
  };
  match msg {
    WM_NCHITTEST if s.mode == InputMode::Transparent => return LRESULT(-1), // HTTRANSPARENT
    WM_POINTERDOWN | WM_POINTERUPDATE | WM_POINTERUP => unsafe {
      let id = (wparam.0 & 0xffff) as u32;
      let mut ty = Default::default();
      if GetPointerType(id, &mut ty).is_ok() && ty == windows::Win32::UI::WindowsAndMessaging::PT_PEN {
        let mut info = POINTER_PEN_INFO::default();
        if GetPointerPenInfo(id, &mut info).is_ok() {
          s.pen_events += 1;
          // coalesced samples since the last message
          let mut n = 0u32;
          let _ = GetPointerPenInfoHistory(id, &mut n, None);
          s.stats.val("pen_history_len", n as f64);
          let mut p = POINT {
            x: info.pointerInfo.ptPixelLocation.x,
            y: info.pointerInfo.ptPixelLocation.y,
          };
          let _ = ScreenToClient(hwnd, &mut p);
          s.last_pen = Some((info.pressure, info.tiltX, info.tiltY));
          let pressure = info.pressure as f32 / 1024.0;
          match msg {
            WM_POINTERDOWN => s.sc.canvas.pen_down([p.x as f32, p.y as f32]),
            WM_POINTERUP => s.sc.canvas.pen_up(),
            _ => {
              if pressure > 0.0 {
                s.sc.canvas.pen_move([p.x as f32, p.y as f32], pressure)
              }
            }
          }
          s.sc.pending.push(t);
          if s.render_on_input {
            let ChildState { sc, stats, .. } = &mut *s;
            sc.render(stats);
          }
          return LRESULT(0);
        }
      } else {
        let mut info = POINTER_INFO::default();
        let _ = GetPointerInfo(id, &mut info);
      }
    },
    WM_LBUTTONDOWN | WM_MOUSEMOVE | WM_LBUTTONUP => {
      s.mouse_events += 1;
      let (x, y) = lparam_xy(lparam);
      match msg {
        WM_LBUTTONDOWN => {
          s.down = true;
          s.sc.canvas.pen_down([x as f32, y as f32]);
          unsafe { windows::Win32::UI::Input::KeyboardAndMouse::SetCapture(hwnd) };
        }
        WM_LBUTTONUP => {
          s.down = false;
          s.sc.canvas.pen_up();
          let _ = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture() };
        }
        _ if s.down => s.sc.canvas.pen_move([x as f32, y as f32], 0.5),
        _ => {}
      }
      s.sc.pending.push(t);
      if s.render_on_input {
        let ChildState { sc, stats, .. } = &mut *s;
        sc.render(stats);
      }
      if s.mode == InputMode::Forward {
        let mut p = POINT { x, y };
        unsafe {
          let _ =
            windows::Win32::Graphics::Gdi::MapWindowPoints(Some(hwnd), Some(s.parent), std::slice::from_mut(&mut p));
          let _ = PostMessageW(
            Some(s.parent),
            msg,
            wparam,
            LPARAM(((p.y as u16 as isize) << 16) | p.x as u16 as isize),
          );
        }
      }
      return LRESULT(0);
    }
    _ => {}
  }
  drop(s);
  unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}
