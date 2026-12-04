//! Reproducible input for latency runs: draws circles with SendInput mouse drags or with a
//! synthetic pen (InjectSyntheticPointerInput, with pressure and tilt).
//!
//! `inject <mouse|pen> <center_x> <center_y> <radius> <seconds> <hz>` (physical screen pixels)

use std::time::{Duration, Instant};

use windows::Win32::Foundation::POINT;
use windows::Win32::UI::Controls::{
  CreateSyntheticPointerDevice, DestroySyntheticPointerDevice, POINTER_FEEDBACK_DEFAULT, POINTER_TYPE_INFO,
  POINTER_TYPE_INFO_0,
};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows::Win32::UI::Input::KeyboardAndMouse::{
  INPUT, INPUT_0, INPUT_MOUSE, MOUSE_EVENT_FLAGS, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
  MOUSEEVENTF_MOVE, MOUSEEVENTF_VIRTUALDESK, MOUSEINPUT, SendInput,
};
use windows::Win32::UI::Input::Pointer::{
  InjectSyntheticPointerInput, POINTER_FLAG_DOWN, POINTER_FLAG_INCONTACT, POINTER_FLAG_INRANGE, POINTER_FLAG_UP,
  POINTER_FLAG_UPDATE, POINTER_FLAGS, POINTER_INFO, POINTER_PEN_INFO,
};
use windows::Win32::UI::WindowsAndMessaging::{
  GetSystemMetrics, PEN_MASK_PRESSURE, PEN_MASK_TILT_X, PEN_MASK_TILT_Y, PT_PEN, SM_CXVIRTUALSCREEN,
  SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

fn main() {
  let a: Vec<String> = std::env::args().collect();
  let mode = a.get(1).map(String::as_str).unwrap_or("mouse");
  let num = |i: usize, d: f64| a.get(i).and_then(|v| v.parse().ok()).unwrap_or(d);
  let (cx, cy, r, secs, hz) = (num(2, 700.), num(3, 500.), num(4, 150.), num(5, 4.), num(6, 240.));
  unsafe {
    let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
  }
  let period = Duration::from_secs_f64(1.0 / hz);
  let start = Instant::now();
  let at = |t: f64| (cx + r * (t * 3.0).cos(), cy + r * (t * 3.0).sin());
  let mut n = 0u64;
  match mode {
    "pen" => unsafe {
      let dev = CreateSyntheticPointerDevice(PT_PEN, 1, POINTER_FEEDBACK_DEFAULT).expect("synthetic pen");
      let send = |p: (f64, f64), flags: POINTER_FLAGS| {
        if !gpui_wgpu_spike::guard::safe_target((p.0 as i32, p.1 as i32)) {
          eprintln!("abort: the spike window is not in front under ({}, {})", p.0, p.1);
          std::process::exit(3);
        }
        let info = POINTER_PEN_INFO {
          pointerInfo: POINTER_INFO {
            pointerType: PT_PEN,
            pointerFlags: flags,
            ptPixelLocation: POINT {
              x: p.0 as i32,
              y: p.1 as i32,
            },
            ..Default::default()
          },
          penMask: PEN_MASK_PRESSURE | PEN_MASK_TILT_X | PEN_MASK_TILT_Y,
          pressure: 600,
          tiltX: 25,
          tiltY: -15,
          ..Default::default()
        };
        let ti = POINTER_TYPE_INFO {
          r#type: PT_PEN,
          Anonymous: POINTER_TYPE_INFO_0 { penInfo: info },
        };
        if let Err(e) = InjectSyntheticPointerInput(dev, &[ti]) {
          eprintln!("inject: {e}");
        }
      };
      send(at(0.0), POINTER_FLAG_INRANGE | POINTER_FLAG_UPDATE);
      send(
        at(0.0),
        POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT | POINTER_FLAG_DOWN,
      );
      while start.elapsed().as_secs_f64() < secs {
        send(
          at(start.elapsed().as_secs_f64()),
          POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT | POINTER_FLAG_UPDATE,
        );
        n += 1;
        spin_until(start + period * n as u32);
      }
      send(at(secs), POINTER_FLAG_INRANGE | POINTER_FLAG_UP);
      send(at(secs), POINTER_FLAG_UPDATE);
      DestroySyntheticPointerDevice(dev);
    },
    _ => unsafe {
      let (vx, vy, vw, vh) = (
        GetSystemMetrics(SM_XVIRTUALSCREEN) as f64,
        GetSystemMetrics(SM_YVIRTUALSCREEN) as f64,
        GetSystemMetrics(SM_CXVIRTUALSCREEN) as f64,
        GetSystemMetrics(SM_CYVIRTUALSCREEN) as f64,
      );
      let send = |p: (f64, f64), flags: MOUSE_EVENT_FLAGS| {
        if !gpui_wgpu_spike::guard::safe_target((p.0 as i32, p.1 as i32)) {
          eprintln!("abort: the spike window is not in front under ({}, {})", p.0, p.1);
          std::process::exit(3);
        }
        let input = INPUT {
          r#type: INPUT_MOUSE,
          Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
              dx: ((p.0 - vx) * 65535.0 / (vw - 1.0)) as i32,
              dy: ((p.1 - vy) * 65535.0 / (vh - 1.0)) as i32,
              dwFlags: flags | MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
              ..Default::default()
            },
          },
        };
        SendInput(&[input], std::mem::size_of::<INPUT>() as i32);
      };
      send(at(0.0), MOUSE_EVENT_FLAGS(0));
      send(at(0.0), MOUSEEVENTF_LEFTDOWN);
      while start.elapsed().as_secs_f64() < secs {
        send(at(start.elapsed().as_secs_f64()), MOUSE_EVENT_FLAGS(0));
        n += 1;
        spin_until(start + period * n as u32);
      }
      send(at(secs), MOUSEEVENTF_LEFTUP);
    },
  }
  eprintln!("inject {mode}: {n} events in {:.2}s", start.elapsed().as_secs_f64());
}

fn spin_until(t: Instant) {
  while Instant::now() < t {
    std::hint::spin_loop();
  }
}
