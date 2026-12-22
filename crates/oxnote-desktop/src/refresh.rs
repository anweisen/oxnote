//! What the system says about the display's refresh and the mouse wheel, for scroll animations.

/// The time since a display refresh and the refresh period, in ms (Windows, from the compositor), for
/// [`oxnote_canvas::nav::shown_ms`]; `None` where frames start with the refresh or nothing tells.
#[cfg(windows)]
#[allow(
  unsafe_code,
  reason = "Win32 DwmGetCompositionTimingInfo and QueryPerformanceCounter FFI"
)]
pub fn last() -> Option<(f64, f64)> {
  use windows::Win32::Foundation::HWND;
  use windows::Win32::Graphics::Dwm::{DWM_TIMING_INFO, DwmGetCompositionTimingInfo};
  use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
  let mut info = DWM_TIMING_INFO {
    cbSize: size_of::<DWM_TIMING_INFO>() as u32,
    ..Default::default()
  };
  let (mut now, mut frequency) = (0, 0);
  // SAFETY: the out pointers are locals that outlive the calls, `cbSize` is the struct's size
  unsafe {
    DwmGetCompositionTimingInfo(HWND::default(), &raw mut info).ok()?;
    QueryPerformanceCounter(&raw mut now).ok()?;
    QueryPerformanceFrequency(&raw mut frequency).ok()?;
  }
  let (vblank, period) = (info.qpcVBlank, info.qpcRefreshPeriod);
  let ms = 1000.0 / frequency as f64;
  Some(((now - vblank as i64) as f64 * ms, period as f64 * ms))
}

#[cfg(not(windows))]
pub fn last() -> Option<(f64, f64)> {
  None
}

/// Lines and characters (sideways) GPUI reports per wheel notch: on Windows the user's setting.
#[cfg(windows)]
#[allow(unsafe_code, reason = "Win32 SystemParametersInfoW FFI")]
pub fn wheel_notch() -> (f32, f32) {
  use windows::Win32::UI::WindowsAndMessaging::{
    SPI_GETWHEELSCROLLCHARS, SPI_GETWHEELSCROLLLINES, SYSTEM_PARAMETERS_INFO_ACTION,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
  };
  let setting = |action: SYSTEM_PARAMETERS_INFO_ACTION| {
    let mut n = 3u32;
    // SAFETY: `n` is a u32 that outlives the call, as both actions expect; it stays 3, the default, on failure
    let _ = unsafe {
      SystemParametersInfoW(
        action,
        0,
        Some((&raw mut n).cast()),
        SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
      )
    };
    n as f32
  };
  (setting(SPI_GETWHEELSCROLLLINES), setting(SPI_GETWHEELSCROLLCHARS))
}

#[cfg(not(windows))]
pub fn wheel_notch() -> (f32, f32) {
  use oxnote_canvas::nav::LINES_PER_NOTCH;
  (LINES_PER_NOTCH, LINES_PER_NOTCH)
}
