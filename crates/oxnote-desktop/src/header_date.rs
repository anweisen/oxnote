//! The page header's created date in the user's locale and time zone ([`oxnote_canvas::CanvasOptions::header_date`]).
#![allow(unsafe_code, reason = "Win32 date formatting FFI")]

use oxnote_canvas::HeaderDate;

/// Windows' long date and short time of the user's locale, in local time with the daylight-saving rule of that date;
/// the English UTC form when Windows cannot convert or format it.
#[cfg(windows)]
pub fn format_header_date(created_ms: i64) -> HeaderDate {
  local_header_date(created_ms).unwrap_or_else(|| oxnote_canvas::format_header_date(created_ms))
}

#[cfg(windows)]
fn local_header_date(created_ms: i64) -> Option<HeaderDate> {
  use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
  use windows::Win32::Globalization::{DATE_LONGDATE, GetDateFormatEx, GetTimeFormatEx, TIME_NOSECONDS};
  use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
  use windows::core::PCWSTR;

  // FILETIME counts 100 ns since 1601-01-01
  const UNIX_EPOCH_MS: i64 = 11_644_473_600_000;
  let ticks = created_ms.checked_add(UNIX_EPOCH_MS)?.checked_mul(10_000)?;
  let ticks = u64::try_from(ticks).ok()?;
  let utc = FILETIME {
    dwLowDateTime: ticks as u32,
    dwHighDateTime: (ticks >> 32) as u32,
  };
  let (mut utc_st, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
  // SAFETY: all pointers are to live locals of the right types
  let ok = unsafe {
    FileTimeToSystemTime(&utc, &mut utc_st).is_ok()
      && SystemTimeToTzSpecificLocalTime(None, &utc_st, &mut local).is_ok()
  };
  if !ok {
    return None;
  }
  let mut buf = [0u16; 128];
  // LOCALE_NAME_USER_DEFAULT is a null name; SAFETY: `local` is a valid SYSTEMTIME, `buf` a live buffer
  let n = unsafe {
    GetDateFormatEx(
      PCWSTR::null(),
      DATE_LONGDATE,
      Some(&raw const local),
      PCWSTR::null(),
      Some(&mut buf[..]),
      PCWSTR::null(),
    )
  };
  let date = wide(&buf, n)?;
  // SAFETY: as above
  let n = unsafe {
    GetTimeFormatEx(
      PCWSTR::null(),
      TIME_NOSECONDS,
      Some(&raw const local),
      PCWSTR::null(),
      Some(&mut buf[..]),
    )
  };
  let time = wide(&buf, n)?;
  Some(HeaderDate { date, time })
}

/// The string in the first `n` units of `buf`, `n` counting the terminating null as the Win32 formatters return it.
#[cfg(windows)]
fn wide(buf: &[u16], n: i32) -> Option<String> {
  let n = usize::try_from(n).ok().filter(|&n| n > 0)?;
  String::from_utf16(&buf[..n - 1]).ok()
}

/// English long date in UTC: no locale or time zone source without a new dependency on Linux and macOS yet.
#[cfg(not(windows))]
pub fn format_header_date(created_ms: i64) -> HeaderDate {
  oxnote_canvas::format_header_date(created_ms)
}

#[cfg(test)]
mod tests {
  #[test]
  fn formats_every_date() {
    for ms in [0, 1_758_012_645_000, 253_402_300_799_999, -1] {
      let d = super::format_header_date(ms);
      assert!(!d.date.is_empty() && !d.time.is_empty(), "{d:?}");
      assert!(d.date.chars().any(|c| c.is_ascii_digit()), "{d:?}");
    }
    #[cfg(not(windows))]
    assert_eq!(
      super::format_header_date(1_758_012_645_000).date,
      "Tuesday, 16 September 2025"
    );
  }
}
