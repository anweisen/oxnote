//! Process memory counters: `/proc/self/status` on Linux, `K32GetProcessMemoryInfo` on Windows, `None` elsewhere.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcessMemory {
  /// Resident set size on Linux (`VmRSS`) or Working Set on Windows (`WorkingSetSize`).
  pub rss_bytes: u64,
  /// Peak resident set size on Linux (`VmHWM`) or Peak Working Set on Windows (`PeakWorkingSetSize`).
  pub hwm_bytes: u64,
  /// Private commit on Windows (`PrivateUsage`), `None` on Linux.
  pub private_bytes: Option<u64>,
}

#[cfg(any(target_os = "linux", test))]
fn parse_status_bytes(line: &str, key: &str) -> Option<u64> {
  let rest = line.strip_prefix(key)?;
  let mut parts = rest.split_whitespace();
  let value: u64 = parts.next()?.parse().ok()?;
  let mult = match parts.next()? {
    "kB" => 1024,
    "B" => 1,
    _ => return None,
  };
  if parts.next().is_some() {
    return None;
  }
  value.checked_mul(mult)
}

#[cfg(any(target_os = "linux", test))]
fn parse_proc_status(text: &str) -> Option<ProcessMemory> {
  let mut rss = None;
  let mut hwm = None;
  for line in text.lines() {
    if rss.is_none() {
      rss = parse_status_bytes(line, "VmRSS:");
    }
    if hwm.is_none() {
      hwm = parse_status_bytes(line, "VmHWM:");
    }
    if rss.is_some() && hwm.is_some() {
      break;
    }
  }
  Some(ProcessMemory {
    rss_bytes: rss?,
    hwm_bytes: hwm?,
    private_bytes: None,
  })
}

#[cfg(target_os = "linux")]
pub fn current() -> Option<ProcessMemory> {
  let text = std::fs::read_to_string("/proc/self/status").ok()?;
  parse_proc_status(&text)
}

#[cfg(windows)]
#[allow(unsafe_code, reason = "Win32 process memory FFI")]
pub fn current() -> Option<ProcessMemory> {
  use windows::Win32::System::ProcessStatus::{
    K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
  };
  use windows::Win32::System::Threading::GetCurrentProcess;

  let cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
  let mut counters = PROCESS_MEMORY_COUNTERS_EX {
    cb,
    ..Default::default()
  };
  // SAFETY: `counters` is a live `PROCESS_MEMORY_COUNTERS_EX` whose prefix matches `PROCESS_MEMORY_COUNTERS`
  // and `cb` tells `K32GetProcessMemoryInfo` the exact size of the extended struct.
  let ok = unsafe {
    K32GetProcessMemoryInfo(
      GetCurrentProcess(),
      (&raw mut counters).cast::<PROCESS_MEMORY_COUNTERS>(),
      cb,
    )
  };
  ok.as_bool().then_some(ProcessMemory {
    rss_bytes: counters.WorkingSetSize as u64,
    hwm_bytes: counters.PeakWorkingSetSize as u64,
    private_bytes: Some(counters.PrivateUsage as u64),
  })
}

#[cfg(not(any(target_os = "linux", windows)))]
pub fn current() -> Option<ProcessMemory> {
  None
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn parses_linux_proc_status() {
    let sample = "\
Name:\toxnote-desktop
VmPeak:\t  500000 kB
VmSize:\t  450000 kB
VmHWM:\t   98765 kB
VmRSS:\t   43210 kB
RssAnon:\t   40000 kB
";
    assert_eq!(
      parse_proc_status(sample),
      Some(ProcessMemory {
        rss_bytes: 43210 * 1024,
        hwm_bytes: 98765 * 1024,
        private_bytes: None,
      })
    );
    assert_eq!(parse_proc_status("VmRSS:\t100 kB\n"), None);
    assert_eq!(parse_proc_status("VmHWM:\t100 kB\n"), None);
    assert_eq!(parse_proc_status("VmHWM:\t200 kB\nVmRSS:\t100 kB extra\n"), None);
  }

  #[cfg(target_os = "linux")]
  #[test]
  fn current_returns_nonzero_on_linux() {
    let m = current().expect("linux /proc/self/status");
    assert!(m.rss_bytes > 0, "rss_bytes must be nonzero: {m:?}");
    assert!(m.hwm_bytes >= m.rss_bytes, "hwm must be >= rss: {m:?}");
    assert_eq!(m.private_bytes, None);
  }

  #[cfg(windows)]
  #[test]
  fn current_returns_nonzero_on_windows() {
    let m = current().expect("Windows K32GetProcessMemoryInfo");
    assert!(m.rss_bytes > 0, "working set must be nonzero: {m:?}");
    assert!(
      m.hwm_bytes >= m.rss_bytes,
      "peak working set must be >= working set: {m:?}"
    );
    assert!(
      m.private_bytes.is_some_and(|b| b > 0),
      "private bytes must be nonzero: {m:?}"
    );
  }
}
