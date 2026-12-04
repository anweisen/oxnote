//! End-to-end ink latency probe: injects a pointer move to a fresh spot, then watches the desktop
//! through DXGI Desktop Duplication until that spot turns red (the canvas' ink colour). The
//! latency is the duplicated frame's `LastPresentTime` (QPC of the DWM present that first
//! contains the ink) minus the QPC right before injection. Scan-out to the panel is not included.
//!
//! `latency <mouse|pen> <x0> <y0> <width> <height> [trials] [red|dark]` (physical screen pixels of a canvas area;
//! `dark`: ink is any dark pixel on a light page, as with oxnote-desktop's default black pen)

use std::time::{Duration, Instant};

use windows::Win32::Foundation::POINT;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::UI::Controls::{
  CreateSyntheticPointerDevice, POINTER_FEEDBACK_DEFAULT, POINTER_TYPE_INFO, POINTER_TYPE_INFO_0,
};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Input::Pointer::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::Interface;

fn qpc() -> i64 {
  let mut v = 0;
  unsafe { QueryPerformanceCounter(&mut v).unwrap() };
  v
}

struct Dup {
  ctx: ID3D11DeviceContext,
  dup: IDXGIOutputDuplication,
  staging: ID3D11Texture2D,
}

enum Capture {
  Dup(Dup),
  Wgc(Wgc),
}

impl Capture {
  fn next(&self, p: (i32, i32), timeout_ms: u32) -> Option<(i64, [u8; 4])> {
    match self {
      Capture::Dup(d) => d.next(p, timeout_ms),
      Capture::Wgc(w) => w.next(p, timeout_ms),
    }
  }
}

impl Dup {
  fn new() -> Capture {
    unsafe {
      let factory: IDXGIFactory1 = CreateDXGIFactory1().unwrap();
      let adapter = factory.EnumAdapters1(0).unwrap();
      let mut dev = None;
      let mut ctx = None;
      D3D11CreateDevice(
        &adapter,
        D3D_DRIVER_TYPE_UNKNOWN,
        Default::default(),
        D3D11_CREATE_DEVICE_FLAG(0),
        None,
        D3D11_SDK_VERSION,
        Some(&mut dev),
        None,
        Some(&mut ctx),
      )
      .unwrap();
      let dev: ID3D11Device = dev.unwrap();
      let output: IDXGIOutput1 = adapter.EnumOutputs(0).unwrap().cast().unwrap();
      let dup = output.DuplicateOutput(&dev);
      let desc = D3D11_TEXTURE2D_DESC {
        Width: 1,
        Height: 1,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: 0,
      };
      let mut staging = None;
      dev.CreateTexture2D(&desc, None, Some(&mut staging)).unwrap();
      match dup {
        Ok(dup) => Capture::Dup(Self {
          ctx: ctx.unwrap(),
          dup,
          staging: staging.unwrap(),
        }),
        Err(e) => {
          eprintln!("DuplicateOutput: {e}; falling back to Windows.Graphics.Capture");
          Capture::Wgc(Wgc::new(dev, ctx.unwrap(), staging.unwrap()).expect("WGC"))
        }
      }
    }
  }

  /// Waits for the next desktop frame with new content and returns (present QPC, pixel BGRA at `p`).
  fn next(&self, p: (i32, i32), timeout_ms: u32) -> Option<(i64, [u8; 4])> {
    unsafe {
      let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
      let mut res = None;
      if self.dup.AcquireNextFrame(timeout_ms, &mut info, &mut res).is_err() {
        return None;
      }
      let out = (|| {
        if info.LastPresentTime == 0 {
          return None;
        }
        let tex: ID3D11Texture2D = res.as_ref()?.cast().ok()?;
        let b = D3D11_BOX {
          left: p.0 as u32,
          top: p.1 as u32,
          front: 0,
          right: p.0 as u32 + 1,
          bottom: p.1 as u32 + 1,
          back: 1,
        };
        self
          .ctx
          .CopySubresourceRegion(&self.staging, 0, 0, 0, 0, &tex, 0, Some(&b));
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        self.ctx.Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut m)).ok()?;
        let px = *(m.pData as *const [u8; 4]);
        self.ctx.Unmap(&self.staging, 0);
        Some((info.LastPresentTime, px))
      })();
      let _ = self.dup.ReleaseFrame();
      out
    }
  }
}

struct Wgc {
  ctx: ID3D11DeviceContext,
  pool: windows::Graphics::Capture::Direct3D11CaptureFramePool,
  _session: windows::Graphics::Capture::GraphicsCaptureSession,
  staging: ID3D11Texture2D,
  freq: i64,
}

impl Wgc {
  fn new(dev: ID3D11Device, ctx: ID3D11DeviceContext, staging: ID3D11Texture2D) -> windows::core::Result<Self> {
    use windows::Graphics::Capture::*;
    use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
    use windows::Graphics::DirectX::DirectXPixelFormat;
    use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint};
    use windows::Win32::System::WinRT::Direct3D11::CreateDirect3D11DeviceFromDXGIDevice;
    use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
    unsafe {
      eprintln!("WGC supported: {:?}", GraphicsCaptureSession::IsSupported());
      let dxgi: IDXGIDevice = dev.cast()?;
      let d3d: IDirect3DDevice = CreateDirect3D11DeviceFromDXGIDevice(&dxgi)?.cast()?;
      let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
      let mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
      let item: GraphicsCaptureItem = interop.CreateForMonitor(mon)?;
      let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
        &d3d,
        DirectXPixelFormat::B8G8R8A8UIntNormalized,
        2,
        item.Size()?,
      )?;
      let session = pool.CreateCaptureSession(&item)?;
      let _ = session.SetIsCursorCaptureEnabled(false);
      let _ = session.SetIsBorderRequired(false);
      session.StartCapture()?;
      let mut freq = 0;
      QueryPerformanceFrequency(&mut freq)?;
      Ok(Self {
        ctx,
        pool,
        _session: session,
        staging,
        freq,
      })
    }
  }

  fn next(&self, p: (i32, i32), timeout_ms: u32) -> Option<(i64, [u8; 4])> {
    use windows::Win32::System::WinRT::Direct3D11::IDirect3DDxgiInterfaceAccess;
    let deadline = Instant::now() + Duration::from_millis(timeout_ms as u64);
    loop {
      if let Ok(frame) = self.pool.TryGetNextFrame() {
        unsafe {
          let ticks = frame.SystemRelativeTime().ok()?.Duration; // 100 ns units of the QPC clock
          let qpc_t = (ticks as i128 * self.freq as i128 / 10_000_000) as i64;
          let access: IDirect3DDxgiInterfaceAccess = frame.Surface().ok()?.cast().ok()?;
          let tex: ID3D11Texture2D = access.GetInterface().ok()?;
          let b = D3D11_BOX {
            left: p.0 as u32,
            top: p.1 as u32,
            front: 0,
            right: p.0 as u32 + 1,
            bottom: p.1 as u32 + 1,
            back: 1,
          };
          self
            .ctx
            .CopySubresourceRegion(&self.staging, 0, 0, 0, 0, &tex, 0, Some(&b));
          let mut m = D3D11_MAPPED_SUBRESOURCE::default();
          self.ctx.Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut m)).ok()?;
          let px = *(m.pData as *const [u8; 4]);
          self.ctx.Unmap(&self.staging, 0);
          let _ = frame.Close();
          return Some((qpc_t, px));
        }
      }
      if Instant::now() >= deadline {
        return None;
      }
      std::thread::sleep(Duration::from_micros(200));
    }
  }
}

fn is_ink(px: [u8; 4], dark: bool) -> bool {
  if dark {
    return px[0] < 110 && px[1] < 110 && px[2] < 110;
  }
  // BGRA; ink is (0.85, 0.1, 0.1)
  px[2] > 170 && px[1] < 90 && px[0] < 90
}

enum Input {
  Mouse,
  Pen(windows::Win32::UI::Controls::HSYNTHETICPOINTERDEVICE),
}

impl Input {
  fn send(&self, p: (i32, i32), phase: u8) {
    if !gpui_wgpu_spike::guard::safe_target((p.0 as i32, p.1 as i32)) {
      eprintln!("abort: the spike window is not in front under ({}, {})", p.0, p.1);
      std::process::exit(3);
    }
    unsafe {
      match self {
        Input::Mouse => {
          let (vw, vh) = (
            GetSystemMetrics(SM_CXVIRTUALSCREEN) as f64,
            GetSystemMetrics(SM_CYVIRTUALSCREEN) as f64,
          );
          let flags = match phase {
            0 => MOUSEEVENTF_LEFTDOWN,
            2 => MOUSEEVENTF_LEFTUP,
            _ => MOUSE_EVENT_FLAGS(0),
          };
          let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
              mi: MOUSEINPUT {
                dx: (p.0 as f64 * 65535.0 / (vw - 1.0)) as i32,
                dy: (p.1 as f64 * 65535.0 / (vh - 1.0)) as i32,
                dwFlags: flags | MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                ..Default::default()
              },
            },
          };
          SendInput(&[input], std::mem::size_of::<INPUT>() as i32);
        }
        Input::Pen(dev) => {
          let flags = match phase {
            0 => POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT | POINTER_FLAG_DOWN,
            2 => POINTER_FLAG_INRANGE | POINTER_FLAG_UP,
            _ => POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT | POINTER_FLAG_UPDATE,
          };
          let info = POINTER_PEN_INFO {
            pointerInfo: POINTER_INFO {
              pointerType: PT_PEN,
              pointerFlags: flags,
              ptPixelLocation: POINT { x: p.0, y: p.1 },
              ..Default::default()
            },
            penMask: PEN_MASK_PRESSURE | PEN_MASK_TILT_X | PEN_MASK_TILT_Y,
            pressure: 700,
            tiltX: 25,
            tiltY: -15,
            ..Default::default()
          };
          let ti = POINTER_TYPE_INFO {
            r#type: PT_PEN,
            Anonymous: POINTER_TYPE_INFO_0 { penInfo: info },
          };
          if let Err(e) = InjectSyntheticPointerInput(*dev, &[ti]) {
            eprintln!("inject: {e}");
          }
        }
      }
    }
  }
}

fn main() {
  unsafe {
    let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
  }
  let a: Vec<String> = std::env::args().collect();
  let n = |i: usize, d: i32| a.get(i).and_then(|v| v.parse().ok()).unwrap_or(d);
  let (x0, y0, w, h, trials) = (n(2, 100), n(3, 150), n(4, 1200), n(5, 750), n(6, 80));
  let dark = a.get(7).is_some_and(|v| v == "dark");
  let input = match a.get(1).map(String::as_str) {
    Some("pen") => Input::Pen(unsafe { CreateSyntheticPointerDevice(PT_PEN, 1, POINTER_FEEDBACK_DEFAULT).unwrap() }),
    _ => Input::Mouse,
  };
  let mut freq = 0;
  unsafe { QueryPerformanceFrequency(&mut freq).unwrap() };
  let dup = Dup::new();
  // grid of fresh spots, visited column by column, away from the seeded handwriting rows' centres
  let cols = 12;
  let rows = (trials + cols - 1) / cols;
  let spot = |i: i32| {
    (
      x0 + 40 + (i / rows) * (w - 80) / cols,
      y0 + 40 + (i % rows) * (h - 80) / rows + 17,
    )
  };
  let mut prev = spot(0);
  input.send(prev, 1);
  std::thread::sleep(Duration::from_millis(50));
  input.send(prev, 0);
  std::thread::sleep(Duration::from_millis(100));
  let mut lat = Vec::new();
  let mut misses = 0;
  let mut rng = 12345u64;
  for i in 1..trials {
    let p = spot(i);
    if i % rows == 0 {
      // new column: lift, move, put down without measuring
      input.send(prev, 2);
      std::thread::sleep(Duration::from_millis(30));
      input.send(p, 1);
      input.send(p, 0);
      prev = p;
      std::thread::sleep(Duration::from_millis(60));
      continue;
    }
    // drain pending desktop frames
    while dup.next(p, 0).is_some() {}
    let t_send = qpc();
    input.send(p, 1);
    prev = p;
    let deadline = Instant::now() + Duration::from_millis(300);
    let mut hit = None;
    while Instant::now() < deadline {
      if let Some((t, px)) = dup.next(p, 50) {
        if t >= t_send && is_ink(px, dark) {
          hit = Some(t);
          break;
        }
      }
    }
    match hit {
      Some(t) => lat.push((t - t_send) as f64 * 1000.0 / freq as f64),
      None => misses += 1,
    }
    // random 20..40 ms pause decorrelates the injection from vsync
    rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
    std::thread::sleep(Duration::from_millis(20 + (rng >> 33) % 21));
  }
  input.send(prev, 2);
  lat.sort_by(|a, b| a.partial_cmp(b).unwrap());
  if lat.is_empty() {
    println!("latency: no hits, {misses} misses");
    return;
  }
  let p = |q: f64| lat[((lat.len() - 1) as f64 * q).round() as usize];
  let mean = lat.iter().sum::<f64>() / lat.len() as f64;
  println!(
    "e2e input->DWM present ms: n={} misses={misses} mean={mean:.2} min={:.2} p50={:.2} p95={:.2} max={:.2}",
    lat.len(),
    p(0.0),
    p(0.5),
    p(0.95),
    p(1.0)
  );
}
