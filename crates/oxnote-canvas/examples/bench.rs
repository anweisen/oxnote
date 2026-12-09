//! Frame times of one page in a 1920x1080 view: `cargo run --release -p oxnote-canvas --example bench -- <.one or dir>
//! [page number] [zoom]`. Prints upload time, frame time (render + wait for the GPU) and readback time.
//!
//! With `all` as the page number it loads every page (prepare, then upload) and prints the slowest instead.
//!
//! `bench -- --synthetic-large` builds a large ink page in code instead (fixed seed, same page on every run) and prints
//! mean and p95 frame time for the whole page in view and for a 100 % zoom view in its middle, then the same for the
//! page with every stroke fit-to-curve.
//!
//! `WGPU_BACKEND` and `WGPU_ADAPTER_NAME` (substring, e.g. `llvmpipe`) pick the adapter.

use std::time::{Duration, Instant};

use oxnote_canvas::{Canvas, View, render_to_rgba};
use oxnote_core::{
  Block, BlockContent, Color, InkContent, InkPoint, InkTool, MemoryAssetStore, Notebook, Page, Point, Stroke, StrokeId,
};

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

fn main() {
  let mut args = std::env::args().skip(1);
  let path = args
    .next()
    .expect("usage: bench <input> [page|all] [zoom] | bench --synthetic-large");
  if path == "--synthetic-large" {
    synthetic_large();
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

const SYNTH_SEED: u64 = 0x0A11_CE5E_ED00_0009;
const SYNTH_PAGE: (f32, f32) = (1500.0, 20000.0);
const SYNTH_STROKES: usize = 20_000;
/// Strokes are grouped into horizontal bands of this height, one ink block each, as a long handwritten page is.
const SYNTH_BAND: f32 = 100.0;
const WARMUP_FRAMES: usize = 3;
const MEASURED_FRAMES: usize = 30;

/// SplitMix64: a fixed, dependency-free generator, so the synthetic page is identical on every machine.
struct Rng(u64);

impl Rng {
  fn next_u64(&mut self) -> u64 {
    self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = self.0;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
  }

  /// Uniform in `[0, 1)`.
  fn unit(&mut self) -> f32 {
    (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
  }

  fn range(&mut self, lo: f32, hi: f32) -> f32 {
    lo + (hi - lo) * self.unit()
  }
}

/// About 20 000 strokes of 50-200 points over a 1500 x 20000 pt page: pens of 0.5-3 pt (half with pressure), a few
/// highlighters, smooth curvy paths like handwriting.
fn synthetic_page() -> Page {
  let mut rng = Rng(SYNTH_SEED);
  let colors = [
    Color::BLACK,
    Color::rgb(20, 40, 160),
    Color::rgb(200, 30, 30),
    Color::rgb(30, 120, 40),
  ];
  let bands = (SYNTH_PAGE.1 / SYNTH_BAND) as usize;
  let mut blocks: Vec<Vec<Stroke>> = vec![Vec::new(); bands];
  for _ in 0..SYNTH_STROKES {
    let n = 50 + (rng.next_u64() % 151) as usize;
    let highlighter = rng.unit() < 0.05;
    let pressure = rng.unit() < 0.5;
    let (tool, color, width) = if highlighter {
      (InkTool::Highlighter, Color::rgb(255, 235, 0), rng.range(8.0, 14.0))
    } else {
      let c = colors[(rng.next_u64() % colors.len() as u64) as usize];
      (InkTool::Pen, c, rng.range(0.5, 3.0))
    };
    let (mut x, mut y) = (
      rng.range(20.0, SYNTH_PAGE.0 - 20.0),
      rng.range(20.0, SYNTH_PAGE.1 - 20.0),
    );
    let mut heading = rng.range(0.0, std::f32::consts::TAU);
    let mut points = Vec::with_capacity(n);
    for i in 0..n {
      heading += rng.range(-0.35, 0.35);
      x = (x + heading.cos() * rng.range(0.4, 1.6)).clamp(0.0, SYNTH_PAGE.0);
      y = (y + heading.sin() * rng.range(0.4, 1.6)).clamp(0.0, SYNTH_PAGE.1);
      points.push(if pressure {
        let t = i as f32 / (n - 1) as f32;
        InkPoint::with_pressure(x, y, 0.3 + 0.7 * (t * std::f32::consts::PI).sin())
      } else {
        InkPoint::new(x, y)
      });
    }
    let band = ((points[0].y / SYNTH_BAND) as usize).min(bands - 1);
    blocks[band].push(Stroke {
      id: StrokeId::new(),
      tool,
      color,
      width,
      fit_to_curve: false,
      points,
    });
  }
  let mut page = Page::new("");
  page.blocks = blocks
    .into_iter()
    .filter(|s| !s.is_empty())
    .map(|strokes| Block::new(Point::new(0.0, 0.0), BlockContent::Ink(InkContent { strokes })))
    .collect();
  page
}

fn synthetic_large() {
  let t = Instant::now();
  let page = synthetic_page();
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
    "synthetic-large: seed {SYNTH_SEED:#x}, {} blocks, {strokes} strokes, {} ink segments; build {:.0} ms; \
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

  for (name, mut view) in [("full page", full), ("zoom 100 %", zoomed)] {
    frame_times(device, queue, &mut canvas, &target, &mut view, WARMUP_FRAMES);
    let frames = frame_times(device, queue, &mut canvas, &target, &mut view, MEASURED_FRAMES);
    let mean = frames.iter().sum::<Duration>() / frames.len() as u32;
    let p95 = frames[(frames.len() * 95).div_ceil(100) - 1];
    println!(
      "  {label}{name} (zoom {:.3}): frame mean {:.2} ms, p95 {:.2} ms",
      view.zoom,
      ms(mean),
      ms(p95)
    );
  }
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
