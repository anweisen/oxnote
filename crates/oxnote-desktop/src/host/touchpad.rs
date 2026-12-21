//! Touchpad pans and pinches over the canvas through Direct Manipulation. Without it Windows turns a pinch into whole
//! wheel notches (20 % zoom each). The canvas window needs a viewport of its own: Windows refuses contacts of a child
//! window for the viewport GPUI has on its parent.

use std::cell::Cell;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::DirectManipulation::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Input::Pointer::GetPointerType;
use windows::Win32::UI::WindowsAndMessaging::{POINTER_INPUT_TYPE, PT_TOUCHPAD};
use windows::core::Result;

use crate::pen::{PadGesture, pad_gesture};

/// The viewport only recognizes gestures, so its size does not matter.
const SIZE: i32 = 1000;
/// How long to look for a gesture after the fingers landed.
const START: Duration = Duration::from_millis(500);

pub struct Touchpad {
  manager: IDirectManipulationManager,
  update: IDirectManipulationUpdateManager,
  viewport: IDirectManipulationViewport,
  content: IDirectManipulationContent,
  hwnd: HWND,
  /// Scale and offset reported last.
  last: Cell<[f32; 3]>,
  landed: Cell<Option<Instant>>,
}

impl Touchpad {
  pub fn new(hwnd: HWND) -> Result<Self> {
    // SAFETY: COM calls on the UI thread, where GPUI initialized COM; the pointers passed outlive the calls
    unsafe {
      let manager: IDirectManipulationManager =
        CoCreateInstance(&DirectManipulationManager, None, CLSCTX_INPROC_SERVER)?;
      let update: IDirectManipulationUpdateManager = manager.GetUpdateManager()?;
      let viewport: IDirectManipulationViewport = manager.CreateViewport(None, hwnd)?;
      viewport.ActivateConfiguration(
        DIRECTMANIPULATION_CONFIGURATION_INTERACTION
          | DIRECTMANIPULATION_CONFIGURATION_TRANSLATION_X
          | DIRECTMANIPULATION_CONFIGURATION_TRANSLATION_Y
          | DIRECTMANIPULATION_CONFIGURATION_TRANSLATION_INERTIA
          | DIRECTMANIPULATION_CONFIGURATION_RAILS_X
          | DIRECTMANIPULATION_CONFIGURATION_RAILS_Y
          | DIRECTMANIPULATION_CONFIGURATION_SCALING,
      )?;
      viewport.SetViewportOptions(
        DIRECTMANIPULATION_VIEWPORT_OPTIONS_MANUALUPDATE | DIRECTMANIPULATION_VIEWPORT_OPTIONS_DISABLEPIXELSNAPPING,
      )?;
      viewport.SetViewportRect(&RECT {
        left: 0,
        top: 0,
        right: SIZE,
        bottom: SIZE,
      })?;
      manager.Activate(hwnd)?;
      viewport.Enable()?;
      update.Update(None)?;
      let content: IDirectManipulationContent = viewport.GetPrimaryContent()?;
      Ok(Self {
        manager,
        update,
        viewport,
        content,
        hwnd,
        last: Cell::new([1.0, 0.0, 0.0]),
        landed: Cell::new(None),
      })
    }
  }

  /// `DM_POINTERHITTEST`: takes the fingers of a touchpad. Whether it did.
  pub fn hit_test(&self, pointer: u32) -> bool {
    let mut kind = POINTER_INPUT_TYPE::default();
    // SAFETY: `kind` outlives the call; an unknown pointer is refused
    let taken = unsafe {
      GetPointerType(pointer, &mut kind).is_ok() && kind == PT_TOUCHPAD && self.viewport.SetContact(pointer).is_ok()
    };
    if taken {
      self.landed.set(Some(Instant::now()));
    }
    taken
  }

  /// Advances the gesture by a frame: what it did since the last one, and whether it may go on.
  pub fn step(&self) -> (Option<PadGesture>, bool) {
    let Some(landed) = self.landed.get() else {
      return (None, false);
    };
    let mut t = [1.0f32, 0.0, 0.0, 1.0, 0.0, 0.0];
    // SAFETY: COM calls on the UI thread; `t` holds the six elements asked for
    let status = unsafe {
      let _ = self.update.Update(None);
      let _ = self.content.GetContentTransform(&mut t);
      self.viewport.GetStatus()
    };
    let now = [t[0], t[4], t[5]];
    let gesture = pad_gesture(self.last.get(), now);
    self.last.set(now);
    let moving = matches!(status, Ok(DIRECTMANIPULATION_RUNNING | DIRECTMANIPULATION_INERTIA));
    if !moving && now != [1.0, 0.0, 0.0] {
      // back to the start for the next gesture; not a gesture itself
      // SAFETY: as above
      unsafe {
        let _ = self.viewport.ZoomToRect(0.0, 0.0, SIZE as f32, SIZE as f32, false);
        let _ = self.update.Update(None);
      }
      self.last.set([1.0, 0.0, 0.0]);
    }
    let more = moving || landed.elapsed() < START;
    if !more {
      self.landed.set(None);
    }
    (gesture, more)
  }
}

impl Drop for Touchpad {
  fn drop(&mut self) {
    // SAFETY: COM calls on the UI thread
    unsafe {
      let _ = self.viewport.Stop();
      let _ = self.viewport.Abandon();
      let _ = self.manager.Deactivate(self.hwnd);
    }
  }
}
