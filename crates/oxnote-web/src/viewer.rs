//! The browser side: a wgpu surface on a `<canvas>`, the oxnote canvas, and the calls `web/main.js` makes.

use std::collections::HashMap;

use oxnote_canvas::{Canvas, CanvasOptions, View};
use oxnote_core::{AssetId, Point, Rect};
use oxnote_pdf::{PdfFile, RenderRequest};
use wasm_bindgen::prelude::*;
use web_sys::HtmlCanvasElement;

use crate::notebook::{Opened, open_files, tree};

/// Time per frame for rendering PDF tiles on the main thread; the rest waits for the next frame.
const PDF_BUDGET_MS: f64 = 8.0;
const FIT_MARGIN_PT: f32 = 18.0;

fn now_ms() -> f64 {
  web_sys::window().and_then(|w| w.performance()).map_or(0.0, |p| p.now())
}

fn js_err(e: impl std::fmt::Display) -> JsValue {
  JsValue::from_str(&e.to_string())
}

#[wasm_bindgen]
pub struct Viewer {
  surface: wgpu::Surface<'static>,
  device: wgpu::Device,
  queue: wgpu::Queue,
  config: wgpu::SurfaceConfiguration,
  canvas: Canvas,
  view: View,
  backend: String,
  files: Vec<(String, Vec<u8>)>,
  opened: Option<Opened>,
  pages: Vec<oxnote_core::PageId>,
  bounds: Option<Rect>,
  /// `None`: not a PDF the renderer reads.
  pdf: HashMap<AssetId, Option<Box<dyn PdfFile>>>,
}

#[wasm_bindgen]
impl Viewer {
  /// Sets up WebGPU, or WebGL2 where the browser has no WebGPU or `webgl` is set, on `canvas`.
  pub async fn create(canvas: HtmlCanvasElement, webgl: bool) -> Result<Viewer, JsValue> {
    // a panic otherwise shows as a bare `unreachable` trap
    std::panic::set_hook(Box::new(|info| {
      web_sys::console::error_1(&JsValue::from_str(&info.to_string()))
    }));
    let (w, h) = (canvas.width().max(1), canvas.height().max(1));
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = if webgl {
      wgpu::Backends::GL
    } else {
      wgpu::Backends::BROWSER_WEBGPU | wgpu::Backends::GL
    };
    let instance = wgpu::util::new_instance_with_webgpu_detection(desc).await;
    let mut surface = instance
      .create_surface(wgpu::SurfaceTarget::Canvas(canvas.clone()))
      .map_err(js_err)?;
    let first = instance
      .request_adapter(&wgpu::RequestAdapterOptions {
        compatible_surface: Some(&surface),
        ..Default::default()
      })
      .await;
    let adapter = match first {
      Ok(a) => a,
      Err(_) => {
        // some browsers report WebGPU but hand out no adapter (headless, blocklisted GPUs): WebGL2 then
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = wgpu::Backends::GL;
        let gl = wgpu::Instance::new(desc);
        surface = gl.create_surface(wgpu::SurfaceTarget::Canvas(canvas)).map_err(js_err)?;
        gl.request_adapter(&wgpu::RequestAdapterOptions {
          compatible_surface: Some(&surface),
          ..Default::default()
        })
        .await
        .map_err(js_err)?
      }
    };
    let info = adapter.get_info();
    let (device, queue) = adapter
      .request_device(&wgpu::DeviceDescriptor {
        label: Some("oxnote web"),
        required_limits: adapter.limits(),
        ..Default::default()
      })
      .await
      .map_err(js_err)?;
    let config = surface
      .get_default_config(&adapter, w, h)
      .ok_or_else(|| js_err("the canvas surface is not supported by this adapter"))?;
    surface.configure(&device, &config);
    let canvas = Canvas::with_options(&device, &queue, config.format, CanvasOptions { system_fonts: false });
    Ok(Viewer {
      surface,
      device,
      queue,
      config,
      canvas,
      view: View::new((w, h), 1.0),
      backend: format!("{:?} ({})", info.backend, info.name),
      files: Vec::new(),
      opened: None,
      pages: Vec::new(),
      bounds: None,
      pdf: HashMap::new(),
    })
  }

  /// The graphics backend in use, for the status line.
  pub fn backend(&self) -> String {
    self.backend.clone()
  }

  /// One file of what the user picked or dropped; `path` relative to the picked folder.
  pub fn add_file(&mut self, path: String, bytes: Vec<u8>) {
    self.files.push((path, bytes));
  }

  /// Opens the added files and shows the first page; returns the tree as JSON (`[{depth, label, page}]`).
  pub fn open(&mut self) -> Result<String, JsValue> {
    let opened = open_files(std::mem::take(&mut self.files)).map_err(js_err)?;
    let (rows, pages) = tree(&opened.notebook);
    self.opened = Some(opened);
    self.pages = pages;
    self.pdf.clear();
    if !self.pages.is_empty() {
      self.show_page(0);
    }
    serde_json::to_string(&rows).map_err(js_err)
  }

  pub fn warnings(&self) -> usize {
    self.opened.as_ref().map_or(0, |o| o.warnings.len())
  }

  pub fn show_page(&mut self, index: usize) {
    let (Some(opened), Some(id)) = (&self.opened, self.pages.get(index)) else {
      return;
    };
    let Some(page) = opened.notebook.pages().find(|p| p.id == *id) else {
      return;
    };
    self.canvas.set_page(
      &self.device,
      &self.queue,
      page,
      &opened.notebook,
      opened.assets.as_ref(),
    );
    self.bounds = self.canvas.page_bounds();
    self.fit_width();
  }

  /// The canvas element's size in device pixels and the device pixel ratio.
  pub fn resize(&mut self, width_px: u32, height_px: u32, device_pixel_ratio: f32) {
    let max = self.device.limits().max_texture_dimension_2d;
    self.config.width = width_px.clamp(1, max);
    self.config.height = height_px.clamp(1, max);
    self.surface.configure(&self.device, &self.config);
    self.view.size_px = (self.config.width, self.config.height);
    self.view.scale = device_pixel_ratio.max(0.1) * oxnote_canvas::PX_PER_PT;
  }

  pub fn pan(&mut self, dx_px: f32, dy_px: f32) {
    self.view.pan_px(dx_px, dy_px);
  }

  pub fn zoom_at(&mut self, factor: f32, x_px: f32, y_px: f32) {
    let z = (self.view.zoom * factor).clamp(0.05, 16.0) / self.view.zoom;
    self.view.zoom_at(z, Point::new(x_px, y_px));
  }

  pub fn fit_width(&mut self) {
    if let Some(b) = self.bounds {
      self.view.fit_width(b, FIT_MARGIN_PT);
    }
  }

  pub fn zoom(&self) -> f32 {
    self.view.zoom
  }

  /// Draws a frame. Returns true while it wants another one (PDF tiles or images still coming).
  pub fn frame(&mut self) -> bool {
    let frame = match self.surface.get_current_texture() {
      wgpu::CurrentSurfaceTexture::Success(f) | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
      _ => {
        self.surface.configure(&self.device, &self.config);
        return true;
      }
    };
    let target = frame.texture.create_view(&Default::default());
    self.canvas.render(&self.device, &self.queue, &target, &self.view);
    self.queue.present(frame);
    let more_tiles = self.render_pdf_tiles();
    more_tiles || self.canvas.is_loading()
  }
}

impl Viewer {
  /// Renders the tiles the last frame asked for until the time budget is used; returns whether some wait.
  fn render_pdf_tiles(&mut self) -> bool {
    let requests = self.canvas.take_pdf_requests();
    if requests.is_empty() {
      return false;
    }
    let Some(opened) = &self.opened else { return false };
    let start = now_ms();
    let mut rendered_any = false;
    for r in &requests {
      if now_ms() - start > PDF_BUDGET_MS && rendered_any {
        self.canvas.pdf_tile_unavailable(r.key);
        continue;
      }
      let file = self.pdf.entry(r.asset).or_insert_with(|| {
        let hash = opened.notebook.asset(r.asset)?.hash;
        let bytes = opened.assets.asset_bytes(&hash)?;
        oxnote_pdf::open(bytes.into_owned()).ok()
      });
      let request = RenderRequest {
        scale: r.scale,
        region: Some(r.region),
        background: [255, 255, 255, 255],
      };
      match file.as_ref().map(|f| f.render(r.index, &request)) {
        Some(Ok(b)) => {
          self
            .canvas
            .set_pdf_tile(&self.device, &self.queue, r.key, (b.width, b.height), &b.rgba);
          rendered_any = true;
        }
        _ => self.canvas.pdf_tile_failed(r.key),
      }
    }
    true
  }
}
