//! Windows: a child HWND of the GPUI window with its own DX12 surface (Mailbox), placed at the canvas bounds.
//! GPUI elements over the canvas are cut out of the child's window region. Input passes through to GPUI in M3.

use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use gpui::{Bounds, Pixels, Window};
use oxnote_core::Rect;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{CombineRgn, CreateRectRgn, DeleteObject, RGN_DIFF, SetWindowRgn};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

use super::{Host, physical};
use crate::gpu::{self, Gpu};
use oxnote_canvas::{Canvas, PagePreparer, PreparedPage, View};

/// Field order is drop order: the surface and device go before the window they draw into.
struct Surface {
  surface: wgpu::Surface<'static>,
  config: wgpu::SurfaceConfiguration,
  canvas: Canvas,
  gpu: Gpu,
}

#[derive(Default)]
pub struct ChildWindowHost {
  surface: Option<Surface>,
  hwnd: Option<HWND>,
  pos: [i32; 4],
  holes: Vec<[i32; 4]>,
}

impl Drop for ChildWindowHost {
  fn drop(&mut self) {
    self.teardown();
  }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
  match msg {
    // HTTRANSPARENT: GPUI gets the mouse over the canvas
    WM_NCHITTEST => LRESULT(-1),
    _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
  }
}

impl ChildWindowHost {
  fn teardown(&mut self) {
    self.surface = None;
    if let Some(hwnd) = self.hwnd.take() {
      unsafe {
        let _ = DestroyWindow(hwnd);
      }
    }
  }

  fn ensure(&mut self, window: &Window, rect: [i32; 4]) -> Result<&mut Surface> {
    if self.surface.is_none() {
      let RawWindowHandle::Win32(parent) = HasWindowHandle::window_handle(window)
        .context("window handle")?
        .as_raw()
      else {
        anyhow::bail!("not a Win32 window");
      };
      let parent = HWND(parent.hwnd.get() as *mut _);
      let rect = [rect[0], rect[1], rect[2].max(1), rect[3].max(1)];
      let hwnd = unsafe {
        let hinst = GetModuleHandleW(None)?;
        let class = w!("oxnote_canvas");
        RegisterClassW(&WNDCLASSW {
          lpfnWndProc: Some(wndproc),
          hInstance: hinst.into(),
          lpszClassName: class,
          ..Default::default()
        });
        CreateWindowExW(
          WINDOW_EX_STYLE(0),
          class,
          w!(""),
          WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS,
          rect[0],
          rect[1],
          rect[2],
          rect[3],
          Some(parent),
          None,
          Some(hinst.into()),
          None,
        )?
      };
      self.hwnd = Some(hwnd);
      self.pos = rect;
      self.holes.clear();
      let instance = gpu::instance(wgpu::Backends::DX12);
      let surface = unsafe {
        instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
          raw_display_handle: Some(raw_window_handle::RawDisplayHandle::Windows(
            raw_window_handle::WindowsDisplayHandle::new(),
          )),
          raw_window_handle: RawWindowHandle::Win32(raw_window_handle::Win32WindowHandle::new(
            std::num::NonZeroIsize::new(hwnd.0 as isize).context("null HWND")?,
          )),
        })?
      };
      let gpu = Gpu::new(&instance, Some(&surface))?;
      let caps = surface.get_capabilities(&gpu.adapter);
      let format = caps
        .formats
        .iter()
        .copied()
        .find(|f| !f.is_srgb())
        .unwrap_or(caps.formats[0]);
      let present_mode = if caps.present_modes.contains(&wgpu::PresentMode::Mailbox) {
        wgpu::PresentMode::Mailbox
      } else {
        wgpu::PresentMode::Fifo
      };
      let config = wgpu::SurfaceConfiguration {
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        format,
        width: rect[2] as u32,
        height: rect[3] as u32,
        present_mode,
        desired_maximum_frame_latency: 2,
        alpha_mode: caps.alpha_modes[0],
        view_formats: vec![],
        color_space: wgpu::SurfaceColorSpace::Auto,
      };
      surface.configure(&gpu.device, &config);
      let canvas = Canvas::new(&gpu.device, &gpu.queue, format);
      self.surface = Some(Surface {
        surface,
        config,
        canvas,
        gpu,
      });
    }
    Ok(self.surface.as_mut().unwrap())
  }

  /// Moves the child to `rect` (physical pixels in the parent's client area); true if the size changed.
  fn place(&mut self, rect: [i32; 4]) -> bool {
    let rect = [rect[0], rect[1], rect[2].max(1), rect[3].max(1)];
    if rect == self.pos {
      return false;
    }
    let resized = rect[2..] != self.pos[2..];
    self.pos = rect;
    if let Some(hwnd) = self.hwnd {
      unsafe {
        let _ = SetWindowPos(
          hwnd,
          None,
          rect[0],
          rect[1],
          rect[2],
          rect[3],
          SWP_NOZORDER | SWP_NOACTIVATE,
        );
      }
    }
    if resized && let Some(s) = &mut self.surface {
      s.config.width = rect[2] as u32;
      s.config.height = rect[3] as u32;
      s.surface.configure(&s.gpu.device, &s.config);
    }
    resized
  }

  /// Leaves `holes` (child client pixels) to the GPUI content painted there.
  fn cut_out(&mut self, holes: Vec<[i32; 4]>) {
    let Some(hwnd) = self.hwnd else { return };
    if holes == self.holes {
      return;
    }
    unsafe {
      if holes.is_empty() {
        SetWindowRgn(hwnd, None, true);
      } else {
        let rgn = CreateRectRgn(0, 0, self.pos[2], self.pos[3]);
        for h in &holes {
          let hole = CreateRectRgn(h[0], h[1], h[0] + h[2], h[1] + h[3]);
          CombineRgn(Some(rgn), Some(rgn), Some(hole), RGN_DIFF);
          let _ = DeleteObject(hole.into());
        }
        // the system owns the region afterwards
        SetWindowRgn(hwnd, Some(rgn), true);
      }
    }
    self.holes = holes;
  }
}

impl Host for ChildWindowHost {
  fn name(&self) -> &'static str {
    "child window"
  }

  fn preparer(&mut self, window: &mut Window) -> PagePreparer {
    let pos = self.pos;
    self.ensure(window, pos).expect("canvas surface").canvas.preparer()
  }

  fn set_prepared(&mut self, window: &mut Window, page: PreparedPage) -> Option<Rect> {
    let pos = self.pos;
    let s = self.ensure(window, pos).expect("canvas surface");
    s.canvas.set_prepared(&s.gpu.device, &s.gpu.queue, page);
    s.canvas.page_bounds()
  }

  fn paint(
    &mut self,
    window: &mut Window,
    bounds: Bounds<Pixels>,
    view: &View,
    overlays: &[Bounds<Pixels>],
    redraw: bool,
  ) -> Option<Duration> {
    let scale = window.scale_factor();
    let rect = physical(bounds, scale);
    let fresh = self.surface.is_none();
    self.ensure(window, rect).expect("canvas surface");
    let resized = self.place(rect);
    let holes = overlays
      .iter()
      .map(|b| {
        [
          (f32::from(b.origin.x) * scale).floor() as i32 - rect[0],
          (f32::from(b.origin.y) * scale).floor() as i32 - rect[1],
          (f32::from(b.size.width) * scale).ceil() as i32 + 1,
          (f32::from(b.size.height) * scale).ceil() as i32 + 1,
        ]
      })
      .collect();
    self.cut_out(holes);
    if !(redraw || resized || fresh) {
      return None;
    }
    let t = Instant::now();
    let s = self.surface.as_mut()?;
    let frame = match s.surface.get_current_texture() {
      wgpu::CurrentSurfaceTexture::Success(f) | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
      _ => {
        s.surface.configure(&s.gpu.device, &s.config);
        return None;
      }
    };
    let target = frame.texture.create_view(&Default::default());
    s.canvas.render(&s.gpu.device, &s.gpu.queue, &target, view);
    s.gpu.queue.present(frame);
    Some(t.elapsed())
  }

  fn with_canvas(&mut self, f: &mut dyn FnMut(&wgpu::Device, &wgpu::Queue, &mut Canvas)) {
    if let Some(s) = &mut self.surface {
      f(&s.gpu.device, &s.gpu.queue, &mut s.canvas);
    }
  }

  fn wait_gpu(&self) {
    if let Some(s) = &self.surface {
      s.gpu.wait();
    }
  }

  fn shutdown(&mut self, _: &mut Window) {
    self.teardown();
  }
}
