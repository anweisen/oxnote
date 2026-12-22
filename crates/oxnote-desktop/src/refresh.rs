//! What the system says about the display's refresh and the mouse wheel, for scroll animations.

/// The time since a display refresh and the refresh period, in ms (Windows, from the compositor), for
/// [`oxnote_canvas::nav::FrameClock`]; `None` where frames start with the refresh or nothing tells.
#[cfg(windows)]
#[allow(
  unsafe_code,
  reason = "Win32 DwmGetCompositionTimingInfo and QueryPerformanceCounter FFI"
)]
pub fn last() -> Option<(f64, f64)> {
  use std::sync::OnceLock;
  use windows::Win32::Foundation::HWND;
  use windows::Win32::Graphics::Dwm::{DWM_TIMING_INFO, DwmGetCompositionTimingInfo};
  use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
  static FREQ: OnceLock<i64> = OnceLock::new();
  let frequency = *FREQ.get_or_init(|| {
    let mut f = 0;
    // SAFETY: `f` is a local i64 that outlives the call; 0 on failure is rejected by `in_ms`
    let _ = unsafe { QueryPerformanceFrequency(&raw mut f) };
    f
  });
  let mut info = DWM_TIMING_INFO {
    cbSize: size_of::<DWM_TIMING_INFO>() as u32,
    ..Default::default()
  };
  let mut now = 0;
  // SAFETY: the out pointers are locals that outlive the calls, `cbSize` is the struct's size
  unsafe {
    DwmGetCompositionTimingInfo(HWND::default(), &raw mut info).ok()?;
    QueryPerformanceCounter(&raw mut now).ok()?;
  }
  in_ms(now, info.qpcVBlank, info.qpcRefreshPeriod, frequency)
}

/// [`last`] from performance counter ticks; `None` for the zeros of remote sessions and virtual displays.
#[cfg_attr(not(windows), allow(dead_code))]
fn in_ms(now: i64, vblank: u64, period: u64, frequency: i64) -> Option<(f64, f64)> {
  if vblank == 0 || period == 0 || frequency <= 0 {
    return None;
  }
  let since = now.checked_sub(i64::try_from(vblank).ok()?)?;
  let ms = 1000.0 / frequency as f64;
  Some((since as f64 * ms, period as f64 * ms))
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

#[cfg(test)]
mod tests {
  use super::in_ms;

  #[test]
  fn refresh_times_from_ticks() {
    assert_eq!(in_ms(1_050_000, 1_000_000, 200_000, 10_000_000), Some((5.0, 20.0)));
    assert_eq!(in_ms(1_000_000, 1_050_000, 100_000, 10_000_000), Some((-5.0, 10.0)));
  }

  #[test]
  fn refresh_times_that_say_nothing() {
    for (now, vblank, period, frequency) in [
      (5, 0, 1, 1),
      (5, 1, 0, 1),
      (5, 1, 1, 0),
      (5, 1, 1, -1),
      (5, u64::MAX, 1, 1),
      (i64::MIN, 1, 1, 1),
    ] {
      assert_eq!(
        in_ms(now, vblank, period, frequency),
        None,
        "{now} {vblank} {period} {frequency}"
      );
    }
  }
}
