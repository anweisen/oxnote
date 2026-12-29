//! The pen's side button and eraser end from its own HID reports. Windows fixes the eraser flags of a pointer when the
//! pen comes into range: a button pressed while it hovers or draws never reaches `WM_POINTER`, only the raw reports
//! (measured on a Samsung S Pen, 2026-12-21).

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;

use windows::Win32::Devices::HumanInterfaceDevice::{
  HIDP_STATUS_SUCCESS, HidP_GetUsages, HidP_Input, PHIDP_PREPARSED_DATA,
};
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM};
use windows::Win32::UI::Input::{
  GetRawInputData, GetRawInputDeviceInfoW, HRAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RID_INPUT, RIDEV_DEVNOTIFY,
  RIDI_PREPARSEDDATA, RIM_TYPEHID, RegisterRawInputDevices,
};

use oxnote_editor::pen::usages_erase;

const DIGITIZER_PAGE: u16 = 0x0d;
const PEN: u16 = 0x02;

thread_local! {
  /// Preparsed report descriptions by device handle.
  static DEVICES: RefCell<HashMap<isize, Vec<u64>>> = RefCell::new(HashMap::new());
}

/// Has `hwnd` get `WM_INPUT` for pens while the app is in front. Best effort: without it the pointer flags decide.
pub fn register(hwnd: HWND) {
  let pen = RAWINPUTDEVICE {
    usUsagePage: DIGITIZER_PAGE,
    usUsage: PEN,
    dwFlags: RIDEV_DEVNOTIFY,
    hwndTarget: hwnd,
  };
  // SAFETY: one initialized RAWINPUTDEVICE of the stated size
  let _ = unsafe { RegisterRawInputDevices(&[pen], size_of::<RAWINPUTDEVICE>() as u32) };
}

/// A device came or went: handles may be reused.
pub fn forget_devices() {
  DEVICES.with(|d| d.borrow_mut().clear());
}

/// Whether the pen erases according to the latest report of a `WM_INPUT` message; `None` if it says nothing.
pub fn erases(lparam: LPARAM) -> Option<bool> {
  let handle = HRAWINPUT(lparam.0 as *mut c_void);
  let header = size_of::<RAWINPUTHEADER>();
  let mut size = 0u32;
  // SAFETY: a null buffer asks for the size
  unsafe { GetRawInputData(handle, RID_INPUT, None, &mut size, header as u32) };
  // u64 for the alignment of the header
  let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
  // SAFETY: the buffer holds `size` bytes
  let read = unsafe {
    GetRawInputData(
      handle,
      RID_INPUT,
      Some(buffer.as_mut_ptr().cast()),
      &mut size,
      header as u32,
    )
  };
  if read == u32::MAX || (read as usize) < header + 8 {
    return None;
  }
  // SAFETY: at least a header was read into an aligned buffer
  let head = unsafe { &*buffer.as_ptr().cast::<RAWINPUTHEADER>() };
  if head.dwType != RIM_TYPEHID.0 {
    return None;
  }
  let device = head.hDevice;
  // SAFETY: `read` bytes of the buffer are initialized
  let bytes = unsafe { std::slice::from_raw_parts_mut(buffer.as_mut_ptr().cast::<u8>(), read as usize) };
  // RAWHID: size of a report, number of reports, the reports
  let word = |at: usize| u32::from_ne_bytes(bytes[at..at + 4].try_into().expect("4 bytes")) as usize;
  let (len, count) = (word(header), word(header + 4));
  let last = header + 8 + len.checked_mul(count.checked_sub(1)?)?;
  let report = bytes.get_mut(last..last.checked_add(len)?)?;
  DEVICES.with(|devices| {
    let mut devices = devices.borrow_mut();
    let data = devices.entry(device.0 as isize).or_insert_with(|| preparsed(device));
    if data.is_empty() {
      return None;
    }
    let mut usages = [0u16; 32];
    let mut n = usages.len() as u32;
    // SAFETY: `usages` holds `n` entries, `data` is the preparsed data of the device the report came from
    let status = unsafe {
      HidP_GetUsages(
        HidP_Input,
        DIGITIZER_PAGE,
        None,
        usages.as_mut_ptr(),
        &mut n,
        PHIDP_PREPARSED_DATA(data.as_ptr() as isize),
        report,
      )
    };
    (status == HIDP_STATUS_SUCCESS).then(|| usages_erase(&usages[..n as usize]))
  })
}

fn preparsed(device: HANDLE) -> Vec<u64> {
  let mut size = 0u32;
  // SAFETY: a null buffer asks for the size
  unsafe { GetRawInputDeviceInfoW(Some(device), RIDI_PREPARSEDDATA, None, &mut size) };
  let mut data = vec![0u64; (size as usize).div_ceil(8)];
  // SAFETY: the buffer holds `size` bytes
  let read = unsafe {
    GetRawInputDeviceInfoW(
      Some(device),
      RIDI_PREPARSEDDATA,
      Some(data.as_mut_ptr().cast()),
      &mut size,
    )
  };
  if read == u32::MAX || read == 0 {
    data.clear();
  }
  data
}
