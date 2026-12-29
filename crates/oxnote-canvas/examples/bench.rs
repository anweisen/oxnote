//! Frame times of one page in a 1920x1080 view: `cargo run --release -p oxnote-canvas --example bench -- <.one or dir>
//! [page number] [zoom]`. Prints upload time, frame time (render + wait for the GPU) and readback time.
//!
//! With `all` as the page number it loads every page (prepare, then upload) and prints the slowest instead.
//!
//! `bench -- --synthetic-large` builds a large ink page in code instead (fixed seed, same page on every run) and prints
//! mean and p95 frame time for the whole page in view, a 100 % zoom view in its middle, writing a wet stroke and
//! drawing a 400-point wet lasso at 100 %, then the same for the page with every stroke fit-to-curve.
//!
//! `bench -- --memory` measures 100 % scroll and 8 px/ms touch-fling p50/p95/p99 frame times and GPU cache byte
//! counters on `LARGE_STROKES`.
//!
//! `bench -- --pdf-highlighter` pans over PDF pages with highlighter ink at 100 % and 50 % and drags one of the strokes
//! at 50 %: p50 and p95 frame times.
//!
//! `bench -- --picture-highlighter` does the same over 100 printouts as pictures, each with highlighter ink above it.
//!
//! `bench -- --flat-highlighter` compares 4,000 flat-ended highlights against 4,000 round-ended ones on one page.
//!
//! `bench -- --motion <display scale> [--large | <.one or dir> <page number> [starting y in pt]]` measures dense ink
//! motion at absolute zoom. Try scales 1, 1.25 and 2. `--large` keeps the dense synthetic page long enough to exceed
//! the optional detail buffer budget. Use a starting y to keep the view on writing for the full scroll.
//!
//! `bench -- --overlays <display scale> [<.one or dir> <page number> [starting y in pt]]` moves the hovering tip, a
//! lasso and a highlighter over a page at rest, complete and with a picture that never arrives.
//!
//! `bench -- --matrix [--quick] [--against <other bench>] [--page <.one or dir> <page>] [filter...]` times the whole
//! page x action matrix: the longest frame, all frames, how long until the input shows and preparing the page, per run
//! of an action, and p50/p95 of a frame. With `--against` it compares two builds in turns and reports only what got
//! slower beyond the measured spread; `--quick` leaves the small pages out.
//!
//! `bench -- --drags [plain | picture | pdf | ink | ink+picture]` picks up, drags and writes highlighter ink over each
//! kind of page.
//!
//! `WGPU_BACKEND` and `WGPU_ADAPTER_NAME` (substring, e.g. `llvmpipe`) pick the adapter.

use std::time::{Duration, Instant};

use oxnote_canvas::{Canvas, CanvasOptions, Navigator, View, decode_image, render_to_rgba};
use oxnote_core::synthetic::{LARGE_STROKES, SEED, ink_page};
use oxnote_core::{BlockContent, Color, InkPoint, InkTool, MemoryAssetStore, Notebook, Page, Point, Stroke, StrokeId};

const SIZE: (u32, u32) = (1920, 1080);
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

fn ms(d: Duration) -> f64 {
  d.as_secs_f64() * 1000.0
}

fn images(page: &Page) -> usize {
  page
    .blocks
    .iter()
    .filter(|b| matches!(&b.content, BlockContent::Image(_) | BlockContent::PdfPage(_)))
    .count()
}

fn ink_segments(page: &Page) -> usize {
  page
    .blocks
    .iter()
    .map(|b| match &b.content {
      BlockContent::Ink(i) => i.strokes.iter().map(|s| s.points.len().max(1) - 1).sum(),
      _ => 0,
    })
    .sum()
}

fn gpu() -> (wgpu::Device, wgpu::Queue) {
  let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
    backends: wgpu::Backends::from_env().unwrap_or_default(),
    ..wgpu::InstanceDescriptor::new_without_display_handle()
  });
  let adapter =
    pollster::block_on(wgpu::util::initialize_adapter_from_env_or_default(&instance, None)).expect("adapter");
  let info = adapter.get_info();
  println!("adapter: {} ({:?}, {})", info.name, info.backend, info.driver_info);
  pollster::block_on(adapter.request_device(&Default::default())).expect("device")
}

fn target(device: &wgpu::Device) -> wgpu::TextureView {
  let texture = device.create_texture(&wgpu::TextureDescriptor {
    label: None,
    size: wgpu::Extent3d {
      width: SIZE.0,
      height: SIZE.1,
      depth_or_array_layers: 1,
    },
    mip_level_count: 1,
    sample_count: 1,
    dimension: wgpu::TextureDimension::D2,
    format: FORMAT,
    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
    texture_binding_view_dimension: None,
    view_formats: &[],
  });
  texture.create_view(&Default::default())
}

/// Sorted render + GPU wait times of `n` frames, panning a few pixels each frame as during scrolling.
fn frame_times(
  device: &wgpu::Device,
  queue: &wgpu::Queue,
  canvas: &mut Canvas,
  target: &wgpu::TextureView,
  view: &mut View,
  n: usize,
) -> Vec<Duration> {
  let mut frames = Vec::new();
  for i in 0..n {
    view.pan_px(0.0, -((i % 2) as f32 * 2.0 - 1.0) * 3.0);
    let t = Instant::now();
    canvas.render(device, queue, target, view);
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    frames.push(t.elapsed());
  }
  frames.sort();
  frames
}

#[path = "bench/drags.rs"]
mod drags;
#[path = "bench/matrix.rs"]
mod matrix;
#[path = "bench/motion.rs"]
mod motion;
#[path = "bench/overlays.rs"]
mod overlays;

fn main() {
  let mut args = std::env::args().skip(1);
  let path = args.next().expect(
    "usage: bench <input> [page|all] [zoom] | bench --matrix [--quick] [--against <other>] | bench --synthetic-large | \
     bench --memory | bench --pdf-highlighter | bench --picture-highlighter",
  );
  if path == "--synthetic-large" {
    synthetic_large();
    return;
  }
  if path == "--matrix" {
    matrix::run(args);
    return;
  }
  if path == "--motion" {
    motion::run(args);
    return;
  }
  if path == "--overlays" {
    overlays::run(args);
    return;
  }
  if path == "--drags" {
    drags::run(args);
    return;
  }
  if path == "--pdf-highlighter" {
    pdf_highlighter();
    return;
  }
  if path == "--picture-highlighter" {
    picture_highlighter();
    return;
  }
  if path == "--flat-highlighter" {
    flat_highlighter();
    return;
  }
  if path == "--memory" {
    memory_bench();
    return;
  }
  let page_arg = args.next().unwrap_or_else(|| "1".into());
  let zoom: f32 = args.next().map_or(1.0, |s| s.parse().expect("zoom"));
  let import = oxnote_import_one::import_path(path.as_ref()).expect("import");
  let nb = import.notebook;

  let (device, queue) = gpu();
  let mut canvas = Canvas::new(&device, &queue, FORMAT);

  if page_arg == "all" {
    let mut preparer = canvas.preparer();
    let mut times = Vec::new();
    for (i, page) in nb.pages().enumerate() {
      let t = Instant::now();
      let prepared = preparer.prepare(page, &nb, &import.assets);
      let prepare = t.elapsed();
      canvas.set_prepared(&device, &queue, prepared);
      // write_texture data stays staged until a submit; without one it piles up across pages (out of GPU memory
      // on an iGPU after 16 pages); real hosts submit with every render
      queue.submit([]);
      let _ = device.poll(wgpu::PollType::wait_indefinitely());
      times.push((t.elapsed(), i + 1, page, prepare));
    }
    times.sort_by_key(|t| std::cmp::Reverse(t.0));
    let total: Duration = times.iter().map(|t| t.0).sum();
    let prepared: Duration = times.iter().map(|t| t.3).sum();
    println!(
      "{} pages, set_page total {:.0} ms (prepare {:.0} ms); slowest:",
      times.len(),
      ms(total),
      ms(prepared)
    );
    for (d, i, page, prepare) in times.iter().take(5) {
      println!(
        "  page {i}: {:.1} ms (prepare {:.1} ms, upload {:.1} ms), {} blocks, {} images",
        ms(*d),
        ms(*prepare),
        ms(*d - *prepare),
        page.blocks.len(),
        images(page)
      );
    }
    return;
  }

  let page_no: usize = page_arg.parse().expect("page number or all");
  let page = nb.pages().nth(page_no - 1).expect("page");
  let t = Instant::now();
  canvas.set_page(&device, &queue, page, &nb, &import.assets);
  let upload = t.elapsed();
  let bounds = canvas.page_bounds().expect("bounds");
  let mut view = View::new(SIZE, 1.0);
  view.fit_width(bounds, 18.0);
  view.zoom *= zoom;

  let target = target(&device);
  let frames = frame_times(&device, &queue, &mut canvas, &target, &mut view, 40);
  let mut readbacks: Vec<Duration> = (0..9)
    .map(|_| {
      let t = Instant::now();
      let _ = render_to_rgba(&device, &queue, &mut canvas, &view);
      t.elapsed()
    })
    .collect();
  readbacks.sort();
  let readback = readbacks[readbacks.len() / 2];
  println!(
    "page {page_no}: {} blocks, {} ink segments; upload {:.1} ms; frame p50 {:.2} ms, max {:.2} ms; \
     render + readback p50 {:.1} ms",
    page.blocks.len(),
    ink_segments(page),
    ms(upload),
    ms(frames[frames.len() / 2]),
    ms(*frames.last().unwrap()),
    ms(readback)
  );
}

const WARMUP_FRAMES: usize = 3;
const MEASURED_FRAMES: usize = 30;
const LASSO_POINTS: usize = 400;

fn print_frames(label: &str, name: &str, zoom: f32, frames: &[Duration]) {
  let mean = frames.iter().sum::<Duration>() / frames.len() as u32;
  let p95 = frames[(frames.len() * 95).div_ceil(100) - 1];
  println!(
    "  {label}{name} (zoom {zoom:.3}): frame mean {:.2} ms, p95 {:.2} ms",
    ms(mean),
    ms(p95)
  );
}

/// Sorted `set_wet` + `render` + GPU wait times on a static view as `points` are appended one per frame.
#[allow(clippy::too_many_arguments)]
fn wet_frame_times(
  device: &wgpu::Device,
  queue: &wgpu::Queue,
  canvas: &mut Canvas,
  target: &wgpu::TextureView,
  view: &View,
  template: &Stroke,
  points: &[InkPoint],
  warmup: usize,
) -> Vec<Duration> {
  let mut stroke = Stroke {
    points: oxnote_core::StrokePoints::with_capacity(points.len()),
    ..template.clone()
  };
  for p in points.iter().take(warmup) {
    stroke.points.push(*p);
    canvas.set_wet(device, queue, std::slice::from_ref(&stroke));
    canvas.render(device, queue, target, view);
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
  }
  stroke.points.clear();
  let mut frames = Vec::with_capacity(points.len());
  for p in points {
    stroke.points.push(*p);
    let t = Instant::now();
    canvas.set_wet(device, queue, std::slice::from_ref(&stroke));
    canvas.render(device, queue, target, view);
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    frames.push(t.elapsed());
  }
  canvas.set_wet(device, queue, &[]);
  frames.sort();
  frames
}

fn synthetic_large() {
  let t = Instant::now();
  let page = ink_page(LARGE_STROKES);
  let built = t.elapsed();
  let (device, queue) = gpu();
  let strokes: usize = page
    .blocks
    .iter()
    .map(|b| match &b.content {
      BlockContent::Ink(i) => i.strokes.len(),
      _ => 0,
    })
    .sum();
  println!(
    "synthetic-large: seed {SEED:#x}, {} blocks, {strokes} strokes, {} ink segments; build {:.0} ms; \
     {WARMUP_FRAMES} warm-up + {MEASURED_FRAMES} measured frames per view",
    page.blocks.len(),
    ink_segments(&page),
    ms(built),
  );
  measure_synthetic(&device, &queue, &page, "");
  // imported OneNote ink is mostly fit-to-curve
  let mut curved = page;
  for block in &mut curved.blocks {
    if let BlockContent::Ink(ink) = &mut block.content {
      for s in &mut ink.strokes {
        s.fit_to_curve = true;
      }
    }
  }
  measure_synthetic(&device, &queue, &curved, "fit-to-curve ");
}

fn measure_synthetic(device: &wgpu::Device, queue: &wgpu::Queue, page: &Page, label: &str) {
  let nb = Notebook::new("bench");
  let assets = MemoryAssetStore::default();
  let mut canvas = Canvas::new(device, queue, FORMAT);
  let t = Instant::now();
  canvas.set_page(device, queue, page, &nb, &assets);
  let upload = t.elapsed();
  let drawn: usize = page
    .blocks
    .iter()
    .map(|b| match &b.content {
      BlockContent::Ink(i) => i.strokes.iter().map(drawn_segments).sum(),
      _ => 0,
    })
    .sum();
  println!("  {label}upload {:.0} ms, {drawn} drawn segments", ms(upload));
  let bounds = canvas.page_bounds().expect("bounds");
  let target = target(device);

  let mut full = View::new(SIZE, 1.0);
  full.zoom = (SIZE.0 as f32 / bounds.size.width).min(SIZE.1 as f32 / bounds.size.height) / full.scale;
  full.origin = bounds.origin;
  let mut zoomed = View::new(SIZE, 1.0);
  zoomed.origin = Point::new(bounds.origin.x, bounds.origin.y + bounds.size.height / 2.0);
  let static_view = zoomed;

  for (name, mut view) in [("full page", full), ("zoom 100 %", zoomed)] {
    frame_times(device, queue, &mut canvas, &target, &mut view, WARMUP_FRAMES);
    let frames = frame_times(device, queue, &mut canvas, &target, &mut view, MEASURED_FRAMES);
    print_frames(label, name, view.zoom, &frames);
  }

  let pen_template = Stroke {
    id: StrokeId::new(),
    tool: InkTool::Pen,
    color: Color::BLACK,
    width: 2.0,
    fit_to_curve: false,
    flat_ends: false,
    points: oxnote_core::StrokePoints::new(),
  };
  let pen_points: Vec<InkPoint> = (0..MEASURED_FRAMES)
    .map(|i| {
      let t = i as f32 / (MEASURED_FRAMES - 1) as f32;
      let x = static_view.origin.x + 120.0 + t * 400.0;
      let y = static_view.origin.y + 300.0 + (t * std::f32::consts::TAU).sin() * 24.0;
      InkPoint::with_pressure(x, y, 0.3 + 0.7 * (t * std::f32::consts::PI).sin())
    })
    .collect();
  let write_frames = wet_frame_times(
    device,
    queue,
    &mut canvas,
    &target,
    &static_view,
    &pen_template,
    &pen_points,
    WARMUP_FRAMES,
  );
  print_frames(label, "write 100 %", static_view.zoom, &write_frames);

  let lasso_template = Stroke {
    id: StrokeId::new(),
    tool: InkTool::Pen,
    color: Color::rgba(60, 110, 210, 220),
    width: 1.0,
    fit_to_curve: false,
    flat_ends: false,
    points: oxnote_core::StrokePoints::new(),
  };
  let (cx, cy) = (static_view.origin.x + 500.0, static_view.origin.y + 380.0);
  let lasso_points: Vec<InkPoint> = (0..LASSO_POINTS)
    .map(|i| {
      let a = std::f32::consts::TAU * i as f32 / LASSO_POINTS as f32;
      InkPoint::new(cx + 260.0 * a.cos(), cy + 200.0 * a.sin())
    })
    .collect();
  let lasso_frames = wet_frame_times(
    device,
    queue,
    &mut canvas,
    &target,
    &static_view,
    &lasso_template,
    &lasso_points,
    WARMUP_FRAMES,
  );
  print_frames(label, "lasso 100 %", static_view.zoom, &lasso_frames);
}

fn drawn_segments(s: &Stroke) -> usize {
  let mut curve = Vec::new();
  let n = if s.fit_to_curve {
    oxnote_ink::catmull_rom(&s.points, oxnote_ink::CURVE_TOLERANCE_PT, &mut curve);
    curve.len()
  } else {
    s.points.len()
  };
  n.max(1) - 1
}

fn pct(frames: &[Duration], p: usize) -> Duration {
  frames[(frames.len() * p).div_ceil(100).saturating_sub(1)]
}

fn print_percentiles(name: &str, frames: &[Duration]) {
  let mean = frames.iter().sum::<Duration>() / frames.len() as u32;
  println!(
    "  {name}: n={}, mean {:.2} ms, p50 {:.2} ms, p95 {:.2} ms, p99 {:.2} ms, max {:.2} ms",
    frames.len(),
    ms(mean),
    ms(pct(frames, 50)),
    ms(pct(frames, 95)),
    ms(pct(frames, 99)),
    ms(*frames.last().expect("frames")),
  );
}

fn memory_bench() {
  const SCROLL_FRAMES: usize = 100;
  const FRAME_DT_MS: f64 = 1000.0 / 60.0;

  let t = Instant::now();
  let page = ink_page(LARGE_STROKES);
  let built = t.elapsed();
  let (device, queue) = gpu();
  let nb = Notebook::new("bench");
  let assets = MemoryAssetStore::default();
  let mut canvas = Canvas::new(&device, &queue, FORMAT);
  let t = Instant::now();
  canvas.set_page(&device, &queue, &page, &nb, &assets);
  let upload = t.elapsed();
  let bounds = canvas.page_bounds().expect("bounds");
  let target = target(&device);

  println!(
    "memory-bench: seed {SEED:#x}, {} blocks, {LARGE_STROKES} strokes, {} ink segments; build {:.0} ms, upload {:.0} ms; \
     resident ink (coarse levels, highlighters, other shapes) {:.2} MiB",
    page.blocks.len(),
    ink_segments(&page),
    ms(built),
    ms(upload),
    canvas.ink_gpu_bytes() as f64 / (1024.0 * 1024.0),
  );

  // 100 % scroll across the page height
  let mut view = View::new(SIZE, 1.0);
  view.origin = bounds.origin;
  let mut nav = Navigator::default();
  nav.set_content(Some(bounds));
  for _ in 0..WARMUP_FRAMES {
    nav.pan(&mut view, 0.0, -160.0);
    canvas.render(&device, &queue, &target, &view);
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
  }
  let mut peak_tiles = canvas.ink_tile_gpu_bytes();
  let mut dir = -1.0_f32;
  let mut scroll_frames = Vec::with_capacity(SCROLL_FRAMES);
  for _ in 0..SCROLL_FRAMES {
    let prev_y = view.origin.y;
    nav.pan(&mut view, 0.0, dir * 180.0);
    if (view.origin.y - prev_y).abs() < 1e-3 {
      dir = -dir;
      nav.pan(&mut view, 0.0, dir * 180.0);
    }
    let t = Instant::now();
    canvas.render(&device, &queue, &target, &view);
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    scroll_frames.push(t.elapsed());
    peak_tiles = peak_tiles.max(canvas.ink_tile_gpu_bytes());
  }
  scroll_frames.sort();
  print_percentiles("scroll 100 %", &scroll_frames);

  // 8 px/ms touch fling (FLING_MAX_SPEED) across the page: 2 downward, 1 upward
  view.origin = bounds.origin;
  nav.stop();
  let mut fling_frames = Vec::new();
  let mut clock_ms = 1_000.0_f64;
  for fling_dir in [-1.0_f32, -1.0_f32, 1.0_f32] {
    for _ in 0..12 {
      clock_ms += 8.0;
      nav.touch_pan(&mut view, 0.0, fling_dir * 64.0, clock_ms);
    }
    nav.release(clock_ms);
    if nav.step(&mut view, clock_ms) {
      clock_ms += FRAME_DT_MS;
      while nav.step(&mut view, clock_ms) {
        let t = Instant::now();
        canvas.render(&device, &queue, &target, &view);
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        fling_frames.push(t.elapsed());
        peak_tiles = peak_tiles.max(canvas.ink_tile_gpu_bytes());
        clock_ms += FRAME_DT_MS;
      }
    }
    clock_ms += 100.0;
  }
  fling_frames.sort();
  print_percentiles("fling 8 px/ms", &fling_frames);

  println!(
    "  cache: ink_gpu {:.2} MiB ({} B, {} ink tiles), cpu shapes {} B, ink tile source {:.2} MiB, images {:.2} MiB ({} B), pdf_tiles {:.2} MiB \
     ({} B)",
    canvas.ink_gpu_bytes() as f64 / (1024.0 * 1024.0),
    canvas.ink_gpu_bytes(),
    canvas.ink_tiles_resident(),
    canvas.cpu_shape_bytes(),
    canvas.ink_tile_cpu_bytes() as f64 / (1024.0 * 1024.0),
    canvas.image_cache_bytes() as f64 / (1024.0 * 1024.0),
    canvas.image_cache_bytes(),
    canvas.pdf_cache_bytes() as f64 / (1024.0 * 1024.0),
    canvas.pdf_cache_bytes(),
  );
  println!("  peak full-detail tiles: {peak_tiles} B");
  let budgets = [
    ("full-detail ink tiles", (1..=24 * 1024 * 1024).contains(&peak_tiles)),
    ("images", canvas.image_cache_bytes() <= 64 * 1024 * 1024),
    ("PDF tiles", canvas.pdf_cache_bytes() <= oxnote_canvas::pdf::MAX_BUDGET),
    (
      "scroll p99",
      !scroll_frames.is_empty() && ms(pct(&scroll_frames, 99)) <= 16.7,
    ),
    (
      "fling p99",
      !fling_frames.is_empty() && ms(pct(&fling_frames, 99)) <= 16.7,
    ),
  ];
  for (name, passed) in budgets {
    println!("  {name}: {}", if passed { "PASS" } else { "FAIL" });
  }
  assert!(budgets.iter().all(|(_, passed)| *passed));
}

/// 40 highlighter strokes on the `page`th of the pages stacked in the highlighter benches.
fn highlighter_rows(page: u32) -> Vec<Stroke> {
  (0..40)
    .map(|i| {
      let y = page as f32 * 854.0 + 60.0 + i as f32 * 18.0;
      Stroke {
        id: StrokeId::new(),
        tool: InkTool::Highlighter,
        color: Color::rgb(255, 235, 0),
        width: 11.0,
        fit_to_curve: false,
        flat_ends: false,
        points: (0..100)
          .map(|k| InkPoint::new(72.0 + k as f32 * 4.0, y + (k as f32 * 0.2).sin()))
          .collect::<Vec<_>>()
          .into(),
      }
    })
    .collect()
}

/// Pan frames, and below 100 % frames that drag one highlighter stroke.
fn pan_and_drag(
  device: &wgpu::Device,
  queue: &wgpu::Queue,
  canvas: &mut Canvas,
  target: &wgpu::TextureView,
  view: &mut View,
  (block, stroke): (oxnote_core::BlockId, &Stroke),
) {
  let report = |what: &str, mut frames: Vec<Duration>| {
    frames.sort();
    let at = |q: usize| ms(frames[frames.len() * q / 100]);
    println!("{what}: p50 {:.3} ms, p95 {:.3} ms", at(50), at(95));
  };
  let zoom = view.zoom * 100.0;
  frame_times(device, queue, canvas, target, view, 50);
  let frames = frame_times(device, queue, canvas, target, view, 400);
  report(&format!("pan at {zoom:.0} %"), frames);
  if view.zoom < 1.0 {
    canvas.lift(device, queue, &[(block, Point::ZERO, stroke.clone())]);
    let mut frames = Vec::new();
    for i in 0..400 {
      canvas.set_lift_offset(queue, Point::new(i as f32 * 0.1, 0.0));
      let t = Instant::now();
      canvas.render(device, queue, target, view);
      let _ = device.poll(wgpu::PollType::wait_indefinitely());
      frames.push(t.elapsed());
    }
    report(&format!("drag of a highlighter stroke at {zoom:.0} %"), frames);
  }
}

fn picture_highlighter() {
  use oxnote_core::{AssetSource, AssetStore, Block, ImageContent, InkContent, Size};
  let mut nb = Notebook::new("bench");
  let mut store = MemoryAssetStore::new();
  let mut page = Page::new("");
  let mut lifted = None;
  for n in 0..100u32 {
    // a printout of text at 150 dpi, another one on each page
    let img = image::GrayImage::from_fn(1240, 1754, |x, y| {
      let text = y % 37 < 15 && (150..1090).contains(&x) && (x / 7 + y / 5 + n) % 3 > 0;
      image::Luma([if text { 20 } else { 255 }])
    });
    let mut png = Vec::new();
    img
      .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
      .expect("png");
    let len = png.len() as u64;
    let asset = nb.add_asset(store.put(png), len, "image/png".into(), None);
    let content = BlockContent::Image(ImageContent {
      asset: Some(asset),
      size: Some(Size::new(595.0, 842.0)),
      ..Default::default()
    });
    page.blocks.push(Block::new(Point::new(0.0, n as f32 * 854.0), content));
    let strokes = highlighter_rows(n);
    let stroke = strokes[25].clone();
    let ink = Block::new(Point::ZERO, BlockContent::Ink(InkContent { strokes }));
    if n == 50 {
      lifted = Some((ink.id, stroke));
    }
    page.blocks.push(ink);
  }
  let (block, stroke) = lifted.expect("page 50");

  let (device, queue) = gpu();
  let target = target(&device);
  let options = CanvasOptions {
    async_images: true,
    ..Default::default()
  };
  let mut canvas = Canvas::with_options(&device, &queue, FORMAT, options);
  canvas.set_page(&device, &queue, &page, &nb, &store);
  for zoom in [1.0, 0.5, 0.1] {
    let mut view = View {
      zoom,
      origin: Point::new(-100.0, 50.0 * 854.0 + 300.0),
      ..View::new(SIZE, 1.0)
    };
    loop {
      canvas.render(&device, &queue, &target, &view);
      let requests = canvas.take_image_requests();
      if requests.is_empty() && !canvas.is_loading() {
        break;
      }
      for r in requests {
        let bytes = store.asset_bytes(&r.key.hash).expect("asset");
        canvas.set_image(r.key, decode_image(&bytes, r.key.max_side, r.srgb).expect("image"));
      }
    }
    pan_and_drag(&device, &queue, &mut canvas, &target, &mut view, (block, &stroke));
    canvas.unlift(&device, &queue, true);
  }
  println!(
    "images {:.1} MiB, ink {:.1} MiB",
    canvas.image_cache_bytes() as f64 / (1 << 20) as f64,
    canvas.ink_gpu_bytes() as f64 / (1 << 20) as f64
  );
}

fn pdf_highlighter() {
  use oxnote_core::{AssetStore, Block, InkContent, PdfDocument, PdfPageContent, Size};
  let bytes = oxnote_pdf::testpdf::lecture_v1();
  let file = oxnote_pdf::open(bytes.clone()).expect("pdf");
  let mut nb = Notebook::new("bench");
  let mut store = MemoryAssetStore::new();
  let hash = store.put(bytes.clone());
  let asset = nb.add_asset(hash, bytes.len() as u64, "application/pdf".into(), None);
  let doc = PdfDocument::new(asset, file.page_count());
  let mut page = Page::new("");
  let pages = file.page_count().min(5);
  for i in 0..pages {
    let content = BlockContent::PdfPage(PdfPageContent {
      page: doc.page_ref(i).expect("page"),
      size: Some(Size::new(595.0, 842.0)),
      preview: None,
      text: None,
    });
    page.blocks.push(Block::new(Point::new(0.0, i as f32 * 854.0), content));
  }
  nb.documents.push(doc);
  let strokes: Vec<Stroke> = (0..pages).flat_map(highlighter_rows).collect();
  let ink = Block::new(
    Point::ZERO,
    BlockContent::Ink(InkContent {
      strokes: strokes.clone(),
    }),
  );
  page.blocks.push(ink.clone());

  let (device, queue) = gpu();
  let target = target(&device);
  let mut canvas = Canvas::new(&device, &queue, FORMAT);
  canvas.set_page(&device, &queue, &page, &nb, &store);
  for zoom in [1.0, 0.5] {
    let mut view = View {
      zoom,
      origin: Point::new(-100.0, 300.0),
      ..View::new(SIZE, 1.0)
    };
    for _ in 0..3 {
      canvas.render(&device, &queue, &target, &view);
      for r in canvas.take_pdf_requests() {
        let request = oxnote_pdf::RenderRequest {
          scale: r.scale,
          region: Some(r.region),
          background: [255; 4],
        };
        let b = file.render(r.index, &request).expect("tile");
        canvas.set_pdf_tile(r.key, (b.width, b.height), b.rgba);
      }
    }
    pan_and_drag(&device, &queue, &mut canvas, &target, &mut view, (ink.id, &strokes[25]));
  }
}

/// 4,000 two-point highlights on one page (200 rows x 20 marks): compares round ends against flat ends (M18-10).
fn flat_highlighter() {
  use oxnote_core::{Block, InkContent};
  let make_page = |flat_ends: bool| {
    let mut page = Page::new("");
    let strokes: Vec<Stroke> = (0..4000u32)
      .map(|i| {
        let (row, col) = (i / 20, i % 20);
        let x = 40.0 + col as f32 * 45.0;
        let y = 60.0 + row as f32 * 16.0;
        Stroke {
          id: StrokeId::new(),
          tool: InkTool::Highlighter,
          color: Color::rgb(255, 235, 0),
          width: 11.74,
          fit_to_curve: false,
          flat_ends,
          points: vec![InkPoint::new(x, y), InkPoint::new(x + 38.0, y)].into(),
        }
      })
      .collect();
    page
      .blocks
      .push(Block::new(Point::ZERO, BlockContent::Ink(InkContent { strokes })));
    page
  };
  let nb = Notebook::new("bench");
  let store = MemoryAssetStore::new();
  let (device, queue) = gpu();
  let target = target(&device);
  for (label, flat) in [("round", false), ("flat", true)] {
    let page = make_page(flat);
    let mut canvas = Canvas::new(&device, &queue, FORMAT);
    let t = Instant::now();
    canvas.set_page(&device, &queue, &page, &nb, &store);
    let upload = t.elapsed();
    println!("{label}: upload {:.2} ms, ink {} B", ms(upload), canvas.ink_gpu_bytes());
    for zoom in [1.0, 0.5, 0.2] {
      let mut view = View {
        zoom,
        origin: Point::new(0.0, 200.0),
        ..View::new(SIZE, 1.0)
      };
      frame_times(&device, &queue, &mut canvas, &target, &mut view, 30);
      let frames = frame_times(&device, &queue, &mut canvas, &target, &mut view, 300);
      let at = |q: usize| ms(frames[frames.len() * q / 100]);
      println!(
        "  {label} pan at {:.0} %: p50 {:.3} ms, p95 {:.3} ms",
        zoom * 100.0,
        at(50),
        at(95)
      );
    }
  }
}
