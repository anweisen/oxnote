//! Injected input must only ever land on the spike's own windows: someone may be using the machine.

use windows::Win32::Foundation::{CloseHandle, POINT};
use windows::Win32::System::Threading::{
  OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
  GA_ROOT, GetAncestor, GetForegroundWindow, GetWindowThreadProcessId, WindowFromPoint,
};
use windows::core::PWSTR;

const ALLOWED: &[&str] = &["gpui_canvas.exe", "winit_baseline.exe"];

fn exe_of(hwnd: windows::Win32::Foundation::HWND) -> Option<String> {
  unsafe {
    let mut pid = 0;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
    let mut buf = [0u16; 512];
    let mut len = buf.len() as u32;
    let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
    let _ = CloseHandle(h);
    ok.then(|| {
      String::from_utf16_lossy(&buf[..len as usize])
        .rsplit('\\')
        .next()
        .unwrap_or("")
        .to_lowercase()
    })
  }
}

/// True if the window under `p` and the foreground window both belong to a spike binary.
pub fn safe_target(p: (i32, i32)) -> bool {
  unsafe {
    let under = GetAncestor(WindowFromPoint(POINT { x: p.0, y: p.1 }), GA_ROOT);
    let fg = GetForegroundWindow();
    under == fg && exe_of(under).is_some_and(|e| ALLOWED.contains(&e.as_str()))
  }
}
