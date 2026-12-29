//! What finding the places of added strokes costs, counted (M10-21).

use std::cell::Cell;

use oxnote_canvas::{Canvas, CanvasOptions, StrokeChange};
use oxnote_core::*;

fn gpu() -> Option<(wgpu::Device, wgpu::Queue)> {
  let backends = wgpu::Backends::VULKAN;
  let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
    backends,
    ..wgpu::InstanceDescriptor::new_without_display_handle()
  });
  let adapters = pollster::block_on(instance.enumerate_adapters(backends));
  let adapter = adapters.into_iter().find(|a| a.get_info().driver == "llvmpipe");
  let required = std::env::var("OXNOTE_REQUIRE_GPU").is_ok_and(|v| v == "1");
  assert!(
    adapter.is_some() || !required,
    "OXNOTE_REQUIRE_GPU=1 but no llvmpipe device"
  );
  let adapter = adapter?;
  pollster::block_on(adapter.request_device(&Default::default())).ok()
}

/// Many strokes come back all over the page: looking up a few of them tells that they need a new page, and until it is
/// there no more are looked up.
#[test]
fn many_places_are_not_all_looked_up() {
  let Some((d, q)) = gpu() else { return };
  let strokes: Vec<_> = (0..2_000)
    .map(|i| Stroke {
      id: StrokeId::new(),
      tool: InkTool::Pen,
      color: Color::BLACK,
      width: 2.0,
      fit_to_curve: false,
      flat_ends: false,
      points: vec![InkPoint::new(i as f32, 0.0), InkPoint::new(i as f32, 9.0)].into(),
    })
    .collect();
  let block = |strokes: Vec<Stroke>| Block::new(Point::ZERO, BlockContent::Ink(InkContent { strokes }));
  let mut page = Page::new("");
  page.blocks = vec![block(strokes.iter().skip(1).step_by(2).cloned().collect())];
  let id = page.blocks[0].id;
  let options = CanvasOptions {
    system_fonts: false,
    ..Default::default()
  };
  let mut canvas = Canvas::with_options(&d, &q, wgpu::TextureFormat::Rgba8Unorm, options);
  canvas.set_page(&d, &q, &page, &Notebook::new("t"), &MemoryAssetStore::new());
  let place: std::collections::HashMap<_, _> = strokes.iter().enumerate().map(|(i, s)| (s.id, i)).collect();
  let looked = Cell::new(0);
  let below = |_: BlockId, s: StrokeId| {
    looked.set(looked.get() + 1);
    Some(place[&s].checked_sub(1).map(|i| strokes[i].id))
  };
  let back: Vec<_> = strokes.iter().step_by(2).collect();
  let add = |s: &[&Stroke], canvas: &mut Canvas| {
    let changes = s.iter().map(|s| StrokeChange::Add(id, Point::ZERO, s));
    canvas.update_strokes(&d, &q, Some(&below), changes.collect::<Vec<_>>());
  };
  add(&back[..900], &mut canvas);
  let first = looked.replace(0);
  assert!(first > 0 && first <= 20, "{first} strokes looked up for 900");
  add(&back[900..], &mut canvas);
  assert_eq!(looked.get(), 0, "a page is on its way");
  let found = canvas.places_found();
  for _ in 0..5 {
    add(&[], &mut canvas);
  }
  assert_eq!(canvas.places_found(), found, "a pen sample changes no place");

  assert!(canvas.calm_request());
  assert!(!canvas.take_prepare_request(), "it may wait for a pause");
  // a page asked for by something else has them all
  let whole = Page {
    blocks: vec![Block {
      content: BlockContent::Ink(InkContent {
        strokes: strokes.clone(),
      }),
      ..page.blocks[0].clone()
    }],
    ..page.clone()
  };
  canvas.set_page(&d, &q, &whole, &Notebook::new("t"), &MemoryAssetStore::new());
  assert!(!canvas.take_calm_request(), "nothing is left to put in its place");
}
