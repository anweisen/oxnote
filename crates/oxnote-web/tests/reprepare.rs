//! The web canvas on Mesa llvmpipe (skipped without it, required with `OXNOTE_REQUIRE_GPU=1`), as in the canvas
//! goldens.

use std::borrow::Cow;
use std::cell::Cell;

use oxnote_canvas::{Canvas, View};
use oxnote_core::{
  AssetSource, AssetStore, Block, BlockContent, ContentHash, ImageContent, MemoryAssetStore, Notebook, Page, Point,
  Size,
};

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

fn gpu() -> Option<(wgpu::Device, wgpu::Queue)> {
  let required = std::env::var("OXNOTE_REQUIRE_GPU").is_ok_and(|v| v == "1");
  let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
    backends: wgpu::Backends::VULKAN,
    ..wgpu::InstanceDescriptor::new_without_display_handle()
  });
  let adapters = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN));
  let Some(adapter) = adapters.into_iter().find(|a| a.get_info().driver == "llvmpipe") else {
    assert!(!required, "OXNOTE_REQUIRE_GPU=1 but no llvmpipe adapter");
    eprintln!("skipping: no llvmpipe adapter");
    return None;
  };
  pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()
}

/// Counts how often image bytes are read.
struct Counting(MemoryAssetStore, Cell<usize>);

impl AssetSource for Counting {
  fn asset_bytes(&self, hash: &ContentHash) -> Option<Cow<'_, [u8]>> {
    self.1.set(self.1.get() + 1);
    self.0.asset_bytes(hash)
  }

  fn has_asset(&self, hash: &ContentHash) -> bool {
    self.0.has_asset(hash)
  }
}

/// A page whose image decodes add up to more than the 16 MiB a preparer keeps (carried over from M14 Task 6): with
/// the web's canvas options, preparing it again after an edit reads and decodes none of them again.
#[test]
fn web_reprepare_of_a_large_image_page_reads_no_image_again() {
  let Some((d, q)) = gpu() else { return };
  let mut nb = Notebook::new("t");
  let mut store = MemoryAssetStore::new();
  let blocks = (0..5)
    .map(|i| {
      let img = image::RgbaImage::from_fn(1600, 1600, |x, y| {
        image::Rgba([(i * 50) as u8, (x / 7) as u8, (y / 7) as u8, 255])
      });
      let mut data = Vec::new();
      img
        .write_to(&mut std::io::Cursor::new(&mut data), image::ImageFormat::Png)
        .unwrap();
      let len = data.len() as u64;
      let asset = nb.add_asset(store.put(data), len, "image/png".into(), None);
      let (x, y) = (10.0 + 410.0 * (i % 3) as f32, 10.0 + 410.0 * (i / 3) as f32);
      Block::new(
        Point::new(x, y),
        BlockContent::Image(ImageContent {
          asset: Some(asset),
          size: Some(Size::new(400.0, 400.0)),
          ..Default::default()
        }),
      )
    })
    .collect();
  let page = Page {
    id: oxnote_core::PageId::new(),
    title: String::new(),
    level: 0,
    created_ms: None,
    modified_ms: None,
    author: None,
    background: None,
    blocks,
  };
  let assets = Counting(store, Cell::new(0));
  let view = View {
    zoom: 1.0,
    origin: Point::ZERO,
    ..View::new((1660, 1110), 1.0)
  };
  let options = oxnote_web::canvas_options(oxnote_canvas::format_header_date);
  let mut canvas = Canvas::with_options(&d, &q, FORMAT, options);
  canvas.set_page(&d, &q, &page, &nb, &assets);
  // settle as the viewer does: decode what the canvas asks for
  for _ in 0..12 {
    oxnote_canvas::render_step_to_rgba(&d, &q, &mut canvas, &view);
    for r in canvas.take_image_requests() {
      match assets
        .asset_bytes(&r.key.hash)
        .and_then(|b| oxnote_canvas::decode_image(&b, r.key.max_side, r.srgb))
      {
        Some(decoded) => canvas.set_image(r.key, decoded),
        None => canvas.image_failed(r.key),
      }
    }
  }
  assert!(!canvas.is_loading());
  let settled = assets.1.get();
  assert!(settled >= 5, "{settled}");
  for _ in 0..3 {
    canvas.set_page(&d, &q, &page, &nb, &assets);
    for _ in 0..3 {
      oxnote_canvas::render_step_to_rgba(&d, &q, &mut canvas, &view);
      assert!(canvas.take_image_requests().is_empty());
    }
  }
  assert_eq!(assets.1.get(), settled, "image bytes read again after a re-prepare");
}
