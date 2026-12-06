//! The local time zone for the page header's date ([`oxnote_canvas::CanvasOptions::utc_offset`]).
#![allow(unsafe_code, reason = "Win32 time zone conversion FFI")]

/// Minutes to add to UTC for local time at `unix_ms`, with the daylight-saving rule of that date.
#[cfg(windows)]
pub fn utc_offset(unix_ms: i64) -> i32 {
  use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
  use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTime};

  // FILETIME counts 100 ns since 1601-01-01
  const UNIX_EPOCH_MS: i64 = 11_644_473_600_000;
  let Some(ticks) = unix_ms.checked_add(UNIX_EPOCH_MS).and_then(|ms| ms.checked_mul(10_000)) else {
    return 0;
  };
  let Ok(ticks) = u64::try_from(ticks) else { return 0 };
  let utc = FILETIME {
    dwLowDateTime: ticks as u32,
    dwHighDateTime: (ticks >> 32) as u32,
  };
  let (mut utc_st, mut local_st, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default(), FILETIME::default());
  // SAFETY: all pointers are to live locals of the right types
  let ok = unsafe {
    FileTimeToSystemTime(&utc, &mut utc_st).is_ok()
      && SystemTimeToTzSpecificLocalTime(None, &utc_st, &mut local_st).is_ok()
      && SystemTimeToFileTime(&local_st, &mut local).is_ok()
  };
  if !ok {
    return 0;
  }
  let local = ((u64::from(local.dwHighDateTime) << 32) | u64::from(local.dwLowDateTime)) as i64;
  ((local - ticks as i64) / 600_000_000) as i32
}

/// UTC: no time zone source without a new dependency on Linux and macOS yet.
#[cfg(not(windows))]
pub fn utc_offset(_unix_ms: i64) -> i32 {
  0
}

#[cfg(test)]
mod tests {
  #[test]
  fn offset_is_a_real_time_zone() {
    for ms in [0, 1_758_012_645_000, 1_735_689_600_000] {
      let m = super::utc_offset(ms);
      assert!((-14 * 60..=14 * 60).contains(&m), "{m}");
    }
    #[cfg(not(windows))]
    assert_eq!(super::utc_offset(1_758_012_645_000), 0);
  }
}
