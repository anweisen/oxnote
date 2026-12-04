//! Renders one page of the oxnote model with wgpu: ink, rich text, images, attachments and PDF page previews.
//!
//! No windowing: a host hands in a device, a queue and a target texture view. Page content is uploaded once per
//! [`Canvas::set_page`]; [`Canvas::render`] only updates the view transform and text glyphs.

mod fonts;
mod images;
mod render;
mod scene;
mod shape;
mod view;

use std::collections::HashMap;

use oxnote_core::{AssetId, AssetSource, BlockContent, Notebook, Page, Rect, TextItem};

pub use images::MAX_TEXTURE_SIDE;
pub use view::{PX_PER_PT, View};

use crate::fonts::Fonts;
use crate::render::Renderer;
use crate::scene::{ImageInfo, Scene};

/// Options for [`Canvas::with_options`].
#[derive(Clone, Copy, Debug)]
pub struct CanvasOptions {
  /// Use installed fonts for families a page names. Without, all text uses the bundled Noto Sans, which makes
  /// rendering identical on every machine (golden tests). Always off on the web.
  pub system_fonts: bool,
}

impl Default for CanvasOptions {
  fn default() -> Self {
    Self {
      system_fonts: !cfg!(target_arch = "wasm32"),
    }
  }
}

pub struct Canvas {
  renderer: Renderer,
  fonts: Fonts,
  scene: Option<Scene>,
  /// Offscreen texture and readback buffer of `render_to_rgba`, kept while the size stays.
  readback: Option<Readback>,
}

struct Readback {
  texture: wgpu::Texture,
  buffer: wgpu::Buffer,
  size: (u32, u32),
  row: u32,
}

impl Canvas {
  pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, format: wgpu::TextureFormat) -> Self {
    Self::with_options(device, queue, format, CanvasOptions::default())
  }

  pub fn with_options(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    format: wgpu::TextureFormat,
    options: CanvasOptions,
  ) -> Self {
    Self {
      renderer: Renderer::new(device, queue, format),
      fonts: Fonts::new(options.system_fonts),
      scene: None,
      readback: None,
    }
  }

  /// The target format this canvas renders to.
  pub fn format(&self) -> wgpu::TextureFormat {
    self.renderer.format()
  }

  /// Upload a page: geometry and textures stay on the GPU until the next `set_page`.
  pub fn set_page(
    &mut self,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    page: &Page,
    notebook: &Notebook,
    assets: &dyn AssetSource,
  ) {
    let max_side = MAX_TEXTURE_SIDE.min(device.limits().max_texture_dimension_2d);
    let mut decoded = Vec::new();
    let mut infos = HashMap::new();
    for id in image_assets(page) {
      if infos.contains_key(&id) {
        continue;
      }
      let Some(asset) = notebook.asset(id) else { continue };
      let Some(bytes) = assets.asset_bytes(&asset.hash) else {
        continue;
      };
      let Some(d) = images::decode(&bytes, max_side) else {
        continue;
      };
      infos.insert(
        id,
        ImageInfo {
          texture: decoded.len(),
          size_px: d.source_size,
        },
      );
      decoded.push(d);
    }
    let scene = Scene::build(page, notebook, &mut self.fonts, &infos);
    self.renderer.upload(device, queue, &scene, &decoded);
    self.scene = Some(scene);
  }

  /// Drop the current page; `render` then only clears to the background.
  pub fn clear_page(&mut self) {
    self.scene = None;
  }

  /// Content bounds of the current page in points.
  pub fn page_bounds(&self) -> Option<Rect> {
    self.scene.as_ref()?.bounds
  }

  pub fn render(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, target: &wgpu::TextureView, view: &View) {
    self
      .renderer
      .render(device, queue, target, view, self.scene.as_ref(), &mut self.fonts);
  }
}

/// Every asset of a page that is drawn as an image: image blocks, inline images, PDF page previews.
fn image_assets(page: &Page) -> Vec<AssetId> {
  let mut out = Vec::new();
  for block in &page.blocks {
    match &block.content {
      BlockContent::Image(i) => out.extend(i.asset),
      BlockContent::PdfPage(p) => out.extend(p.preview),
      BlockContent::Text(t) => t.walk(&mut |item| {
        if let TextItem::Image(i) = item {
          out.extend(i.asset);
        }
      }),
      BlockContent::Ink(_) | BlockContent::File(_) => {}
    }
  }
  out
}

/// Offscreen helper for tests and the readback host: renders `view` and returns tightly packed RGBA8 rows
/// (`size_px.0 * size_px.1 * 4` bytes). The canvas format must be an 8-bit RGBA or BGRA format.
pub fn render_to_rgba(device: &wgpu::Device, queue: &wgpu::Queue, canvas: &mut Canvas, view: &View) -> Vec<u8> {
  use wgpu::TextureFormat as F;
  let format = canvas.format();
  let bgra = match format {
    F::Rgba8Unorm | F::Rgba8UnormSrgb => false,
    F::Bgra8Unorm | F::Bgra8UnormSrgb => true,
    other => panic!("render_to_rgba: unsupported canvas format {other:?}"),
  };
  let (w, h) = (view.size_px.0.max(1), view.size_px.1.max(1));
  let view = View {
    size_px: (w, h),
    ..*view
  };
  if canvas.readback.as_ref().is_none_or(|r| r.size != (w, h)) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
      label: Some("oxnote offscreen"),
      size: wgpu::Extent3d {
        width: w,
        height: h,
        depth_or_array_layers: 1,
      },
      mip_level_count: 1,
      sample_count: 1,
      dimension: wgpu::TextureDimension::D2,
      format,
      usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
      view_formats: &[],
    });
    let row = (w * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
      label: Some("oxnote readback"),
      size: (row * h) as u64,
      usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
      mapped_at_creation: false,
    });
    canvas.readback = Some(Readback {
      texture,
      buffer,
      size: (w, h),
      row,
    });
  }
  let rb = canvas.readback.take().expect("readback resources");
  canvas.render(device, queue, &rb.texture.create_view(&Default::default()), &view);
  let (texture, buffer, row) = (&rb.texture, &rb.buffer, rb.row);
  let mut encoder = device.create_command_encoder(&Default::default());
  encoder.copy_texture_to_buffer(
    texture.as_image_copy(),
    wgpu::TexelCopyBufferInfo {
      buffer,
      layout: wgpu::TexelCopyBufferLayout {
        offset: 0,
        bytes_per_row: Some(row),
        rows_per_image: None,
      },
    },
    wgpu::Extent3d {
      width: w,
      height: h,
      depth_or_array_layers: 1,
    },
  );
  queue.submit([encoder.finish()]);
  let slice = buffer.slice(..);
  slice.map_async(wgpu::MapMode::Read, |_| {});
  let _ = device.poll(wgpu::PollType::wait_indefinitely());
  let mut out = Vec::with_capacity((w * h * 4) as usize);
  {
    let data = slice.get_mapped_range().expect("readback buffer mapped");
    for y in 0..h {
      let start = (y * row) as usize;
      out.extend_from_slice(&data[start..start + (w * 4) as usize]);
    }
  }
  buffer.unmap();
  canvas.readback = Some(rb);
  if bgra {
    for px in out.as_chunks_mut::<4>().0 {
      px.swap(0, 2);
    }
  }
  out
}
