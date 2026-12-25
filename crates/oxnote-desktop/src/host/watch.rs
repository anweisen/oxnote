//! Times the messages of the GPUI windows for the frame trace, by a window procedure put before theirs.

use std::cell::RefCell;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
  CallWindowProcW, DefWindowProcW, FindWindowExW, GWLP_WNDPROC, GetWindowLongPtrW, GetWindowThreadProcessId,
  HWND_MESSAGE, SetWindowLongPtrW, WM_NCDESTROY, WNDPROC,
};
use windows::core::{PCWSTR, w};

use crate::trace;

/// GPUI runs its tasks in the messages of this window.
const APP_WINDOW: PCWSTR = w!("Zed::PlatformWindow");

thread_local! {
  /// The windows watched and their own procedures.
  static WATCHED: RefCell<Vec<(HWND, &'static str, isize)>> = const { RefCell::new(Vec::new()) };
}

unsafe extern "system" fn watch(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
  let of = WATCHED.with_borrow(|w| w.iter().find(|w| w.0 == hwnd).copied());
  let Some((_, name, own)) = of else {
    // SAFETY: passes on what it got
    return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
  };
  let since = trace::handling();
  // SAFETY: `own` is what SetWindowLongPtrW returned for this window, which CallWindowProcW takes also where it is a
  // handle; the integer has the size of the optional function pointer
  let result = unsafe {
    let own = std::mem::transmute::<isize, WNDPROC>(own);
    CallWindowProcW(own, hwnd, msg, wparam, lparam)
  };
  trace::handled(name, msg, since);
  if msg == WM_NCDESTROY {
    WATCHED.with_borrow_mut(|w| w.retain(|e| e.0 != hwnd));
  }
  result
}

/// Puts [`watch`] before the procedure of a window of this thread, if it is not among them still.
fn add(hwnd: HWND, name: &'static str) {
  if WATCHED.with_borrow(|w| w.iter().any(|w| w.0 == hwnd)) {
    return;
  }
  let ours = watch as *const () as isize;
  // SAFETY: the window belongs to this thread; its procedure is known before a message can arrive, as setting it sends
  // none
  unsafe {
    let own = GetWindowLongPtrW(hwnd, GWLP_WNDPROC);
    if own == 0 || own == ours {
      return;
    }
    WATCHED.with_borrow_mut(|w| w.push((hwnd, name, own)));
    if SetWindowLongPtrW(hwnd, GWLP_WNDPROC, ours) == 0 {
      WATCHED.with_borrow_mut(|w| w.pop());
    }
  }
}

#[derive(Default)]
pub struct Watch {
  on: bool,
}

impl Watch {
  /// Watches the GPUI window `main` and the one of GPUI's tasks while the trace is `on`.
  pub fn set(&mut self, on: bool, main: HWND) {
    if on == self.on {
      return;
    }
    if !on {
      return self.end();
    }
    self.on = true;
    add(main, "gpui");
    // GPUI creates `Zed::PlatformWindow` as a hidden top-level window; check message-only as well in case that changes
    for parent in [None, Some(HWND_MESSAGE)] {
      let mut last = None;
      // SAFETY: only asks; the class name is a constant
      while let Ok(hwnd) = unsafe { FindWindowExW(parent, last, APP_WINDOW, None) } {
        if unsafe { GetWindowThreadProcessId(hwnd, None) == GetCurrentThreadId() } {
          add(hwnd, "app");
        }
        last = Some(hwnd);
      }
    }
  }

  /// Gives the windows their own procedures back; one that something else was put before since stays as it is, and only
  /// passes on.
  pub fn end(&mut self) {
    self.on = false;
    let ours = watch as *const () as isize;
    // not borrowed during the calls
    let mut watched = WATCHED.take();
    // SAFETY: windows of this thread; for one that is gone the calls fail and change nothing
    watched.retain(|&(hwnd, _, own)| unsafe {
      let now = GetWindowLongPtrW(hwnd, GWLP_WNDPROC);
      if now == ours {
        SetWindowLongPtrW(hwnd, GWLP_WNDPROC, own);
      }
      now != ours && now != 0
    });
    WATCHED.set(watched);
  }
}
