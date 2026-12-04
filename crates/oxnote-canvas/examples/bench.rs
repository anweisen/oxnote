//! Frame times of one page in a 1920x1080 view: `cargo run --release -p oxnote-canvas --example bench -- <.one or dir>
//! [page number] [zoom]`. Prints upload time, frame time (render + wait for the GPU) and readback time.
//!
//! With `all` as the page number it loads every page (prepare, then upload) and prints the slowest instead.

use std::time::{Duration, Instant};

use oxnote_canvas::{Canvas, View, render_to_rgba};
use oxnote_core::{BlockContent, Page};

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

fn main() {
  let mut args = std::env::args().skip(1);
  let path = args.next().expect("usage: bench <input> [page|all] [zoom]");
  let page_arg = args.next().unwrap_or_else(|| "1".into());
  let zoom: f32 = args.next().map_or(1.0, |s| s.parse().expect("zoom"));
  let import = oxnote_import_one::import_path(path.as_ref()).expect("import");
  let nb = import.notebook;

  let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
    backends: wgpu::Backends::from_env().unwrap_or_default(),
    ..wgpu::InstanceDescriptor::new_without_display_handle()
  });
  let adapter = pollster::block_on(instance.request_adapter(&Default::default())).expect("adapter");
  println!("adapter: {}", adapter.get_info().name);
  let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).expect("device");
  let format = wgpu::TextureFormat::Rgba8Unorm;
  let mut canvas = Canvas::new(&device, &queue, format);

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
  let strokes: usize = page
    .blocks
    .iter()
    .map(|b| match &b.content {
      BlockContent::Ink(i) => i.strokes.iter().map(|s| s.points.len().max(1) - 1).sum(),
      _ => 0,
    })
    .sum();
  let t = Instant::now();
  canvas.set_page(&device, &queue, page, &nb, &import.assets);
  let upload = t.elapsed();
  let bounds = canvas.page_bounds().expect("bounds");
  let mut view = View::new((1920, 1080), 1.0);
  view.fit_width(bounds, 18.0);
  view.zoom *= zoom;

  let texture = device.create_texture(&wgpu::TextureDescriptor {
    label: None,
    size: wgpu::Extent3d {
      width: 1920,
      height: 1080,
      depth_or_array_layers: 1,
    },
    mip_level_count: 1,
    sample_count: 1,
    dimension: wgpu::TextureDimension::D2,
    format,
    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
    view_formats: &[],
  });
  let target = texture.create_view(&Default::default());
  let mut frames = Vec::new();
  for i in 0..40 {
    // pan a little each frame, as during scrolling
    view.pan_px(0.0, -((i % 2) as f32 * 2.0 - 1.0) * 3.0);
    let t = Instant::now();
    canvas.render(&device, &queue, &target, &view);
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    frames.push(t.elapsed());
  }
  frames.sort();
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
    "page {page_no}: {} blocks, {strokes} ink segments; upload {:.1} ms; frame p50 {:.2} ms, max {:.2} ms; \
     render + readback p50 {:.1} ms",
    page.blocks.len(),
    ms(upload),
    ms(frames[frames.len() / 2]),
    ms(*frames.last().unwrap()),
    ms(readback)
  );
}
