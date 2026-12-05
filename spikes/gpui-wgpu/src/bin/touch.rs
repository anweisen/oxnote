//! Synthetic touch and pen gestures (InjectSyntheticPointerInput) for checking input routing by hand:
//!
//! - `touch drag <x> <y> <dx> <dy>`: one finger moves by (dx, dy)
//! - `touch pinch <x> <y> <r0> <r1>`: two fingers at x +- r0 spread (or close) to x +- r1
//! - `touch pen <x> <y> <dx>`: a pen line to the right
//! - `touch palm <palm_x> <palm_y> <x> <y> <dx>`: a finger rests and moves, the pen draws a line, the finger lifts
//!   halfway through the line, the pen finishes it
//!
//! Physical screen pixels; aborts unless a spike or oxnote window is in front at every point.

use std::thread::sleep;
use std::time::Duration;

use windows::Win32::Foundation::POINT;
use windows::Win32::UI::Controls::{
  CreateSyntheticPointerDevice, DestroySyntheticPointerDevice, HSYNTHETICPOINTERDEVICE, POINTER_FEEDBACK_DEFAULT,
  POINTER_TYPE_INFO, POINTER_TYPE_INFO_0,
};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows::Win32::UI::Input::Pointer::{
  InjectSyntheticPointerInput, POINTER_FLAG_DOWN, POINTER_FLAG_INCONTACT, POINTER_FLAG_INRANGE, POINTER_FLAG_UP,
  POINTER_FLAG_UPDATE, POINTER_FLAGS, POINTER_INFO, POINTER_PEN_INFO, POINTER_TOUCH_INFO,
};
use windows::Win32::UI::WindowsAndMessaging::{PEN_MASK_PRESSURE, PT_PEN, PT_TOUCH};

const STEP: Duration = Duration::from_millis(8);
const DOWN: POINTER_FLAGS = POINTER_FLAGS(POINTER_FLAG_INRANGE.0 | POINTER_FLAG_INCONTACT.0 | POINTER_FLAG_DOWN.0);
const MOVE: POINTER_FLAGS = POINTER_FLAGS(POINTER_FLAG_INRANGE.0 | POINTER_FLAG_INCONTACT.0 | POINTER_FLAG_UPDATE.0);
const UP: POINTER_FLAGS = POINTER_FLAG_UP;

fn check(p: (f64, f64)) {
  if !gpui_wgpu_spike::guard::safe_target((p.0 as i32, p.1 as i32)) {
    eprintln!("abort: no spike or oxnote window in front under ({}, {})", p.0, p.1);
    std::process::exit(3);
  }
}

fn info(
  ty: windows::Win32::UI::WindowsAndMessaging::POINTER_INPUT_TYPE,
  id: u32,
  p: (f64, f64),
  f: POINTER_FLAGS,
) -> POINTER_INFO {
  check(p);
  POINTER_INFO {
    pointerType: ty,
    pointerId: id,
    pointerFlags: f,
    ptPixelLocation: POINT {
      x: p.0 as i32,
      y: p.1 as i32,
    },
    ..Default::default()
  }
}

/// One frame of all touch contacts.
fn touches(dev: HSYNTHETICPOINTERDEVICE, contacts: &[(u32, (f64, f64), POINTER_FLAGS)]) {
  let frame: Vec<POINTER_TYPE_INFO> = contacts
    .iter()
    .map(|&(id, p, f)| POINTER_TYPE_INFO {
      r#type: PT_TOUCH,
      Anonymous: POINTER_TYPE_INFO_0 {
        touchInfo: POINTER_TOUCH_INFO {
          pointerInfo: info(PT_TOUCH, id, p, f),
          ..Default::default()
        },
      },
    })
    .collect();
  if let Err(e) = unsafe { InjectSyntheticPointerInput(dev, &frame) } {
    eprintln!("inject touch: {e}");
  }
  sleep(STEP);
}

fn pen(dev: HSYNTHETICPOINTERDEVICE, p: (f64, f64), f: POINTER_FLAGS) {
  let ti = POINTER_TYPE_INFO {
    r#type: PT_PEN,
    Anonymous: POINTER_TYPE_INFO_0 {
      penInfo: POINTER_PEN_INFO {
        pointerInfo: info(PT_PEN, 0, p, f),
        penMask: PEN_MASK_PRESSURE,
        pressure: 600,
        ..Default::default()
      },
    },
  };
  if let Err(e) = unsafe { InjectSyntheticPointerInput(dev, &[ti]) } {
    eprintln!("inject pen: {e}");
  }
  sleep(STEP);
}

fn main() {
  let a: Vec<String> = std::env::args().collect();
  let n = |i: usize| -> f64 { a.get(i).and_then(|v| v.parse().ok()).expect("number argument") };
  unsafe {
    let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
  }
  let t = unsafe { CreateSyntheticPointerDevice(PT_TOUCH, 2, POINTER_FEEDBACK_DEFAULT) }.expect("synthetic touch");
  let p = unsafe { CreateSyntheticPointerDevice(PT_PEN, 1, POINTER_FEEDBACK_DEFAULT) }.expect("synthetic pen");
  const STEPS: usize = 30;
  match a.get(1).map(String::as_str) {
    Some("drag") => {
      let (x, y, dx, dy) = (n(2), n(3), n(4), n(5));
      touches(t, &[(0, (x, y), DOWN)]);
      for i in 1..=STEPS {
        let k = i as f64 / STEPS as f64;
        touches(t, &[(0, (x + dx * k, y + dy * k), MOVE)]);
      }
      touches(t, &[(0, (x + dx, y + dy), UP)]);
    }
    Some("pinch") => {
      let (x, y, r0, r1) = (n(2), n(3), n(4), n(5));
      touches(t, &[(0, (x - r0, y), DOWN), (1, (x + r0, y), DOWN)]);
      for i in 1..=STEPS {
        let r = r0 + (r1 - r0) * i as f64 / STEPS as f64;
        touches(t, &[(0, (x - r, y), MOVE), (1, (x + r, y), MOVE)]);
      }
      touches(t, &[(0, (x - r1, y), UP), (1, (x + r1, y), UP)]);
    }
    Some("pen") => {
      let (x, y, dx) = (n(2), n(3), n(4));
      pen(p, (x, y), POINTER_FLAG_INRANGE | POINTER_FLAG_UPDATE);
      pen(p, (x, y), DOWN);
      for i in 1..=STEPS {
        pen(p, (x + dx * i as f64 / STEPS as f64, y), MOVE);
      }
      pen(p, (x + dx, y), POINTER_FLAG_INRANGE | UP);
      pen(p, (x + dx, y), POINTER_FLAG_UPDATE);
    }
    Some("palm") => {
      let (px, py, x, y, dx) = (n(2), n(3), n(4), n(5), n(6));
      // the palm lands before the pen comes near
      touches(t, &[(0, (px, py), DOWN)]);
      pen(p, (x, y), POINTER_FLAG_INRANGE | POINTER_FLAG_UPDATE);
      pen(p, (x, y), DOWN);
      let mut palm = Some((px, py));
      for i in 1..=STEPS {
        pen(p, (x + dx * i as f64 / STEPS as f64, y), MOVE);
        if let Some((qx, qy)) = palm {
          let q = (qx + 2.0, qy + 1.0);
          if i == STEPS / 2 {
            touches(t, &[(0, q, UP)]);
            palm = None;
          } else {
            touches(t, &[(0, q, MOVE)]);
            palm = Some(q);
          }
        }
      }
      pen(p, (x + dx, y), POINTER_FLAG_INRANGE | UP);
      pen(p, (x + dx, y), POINTER_FLAG_UPDATE);
    }
    _ => eprintln!("usage: touch drag|pinch|pen|palm ..."),
  }
  unsafe {
    DestroySyntheticPointerDevice(t);
    DestroySyntheticPointerDevice(p);
  }
}
