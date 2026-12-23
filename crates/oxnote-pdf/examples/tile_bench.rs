//! Where the time of a PDF tile goes: opening, interpreting the page (a region off the page draws nothing), 512 px
//! tiles with a cold and a shared cache, and tiles per second by thread count.
//! `cargo run --release -p oxnote-pdf --example tile_bench -- <file.pdf>...` (about 5 s per file)

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use oxnote_core::Rect;
use oxnote_pdf::{PdfFile, RenderRequest, open};

const PAGES: u32 = 6;
/// Pixels per point and tile side.
const SIZES: [(f32, f32); 7] = [
  (0.25, 512.0),
  (1.0, 512.0),
  (1.0, 1024.0),
  (2.83, 512.0),
  (2.83, 1024.0),
  (4.0, 512.0),
  (4.0, 1024.0),
];

fn ms(t: Instant) -> f64 {
  t.elapsed().as_secs_f64() * 1e3
}

/// The tiles of `page` at `scale`, as the canvas asks for them.
fn tiles(file: &dyn PdfFile, page: u32, scale: f32, side: f32) -> Vec<(u32, RenderRequest)> {
  let Ok(size) = file.page_size(page) else {
    return Vec::new();
  };
  let step = side / scale;
  let count = |v: f32| (v / step).ceil() as u32;
  let mut out = Vec::new();
  for y in 0..count(size.height) {
    for x in 0..count(size.width) {
      let (x, y) = (x as f32 * step, y as f32 * step);
      let region = Rect::new(x, y, step.min(size.width - x), step.min(size.height - y));
      out.push((
        page,
        RenderRequest {
          region: Some(region),
          ..RenderRequest::page(scale)
        },
      ));
    }
  }
  out
}

fn main() {
  for path in std::env::args().skip(1) {
    let bytes = std::fs::read(&path).expect("read");
    let len = bytes.len();
    let t = Instant::now();
    let file: Arc<dyn PdfFile> = Arc::from(open(bytes).expect("open"));
    let n = file.page_count();
    println!("{n} pages, {} KiB, open {:.1} ms", len / 1024, ms(t));
    let pages: Vec<u32> = (0..n)
      .step_by((n / PAGES).max(1) as usize)
      .take(PAGES as usize)
      .collect();
    let off = |p: u32| {
      let region = Rect::new(-1e4, -1e4, 8.0, 8.0);
      (
        p,
        RenderRequest {
          region: Some(region),
          ..RenderRequest::page(1.0)
        },
      )
    };
    let per = |total: f64, n: usize| total / n.max(1) as f64;
    let t = Instant::now();
    for &p in &pages {
      let _ = file.render(p, &off(p).1);
    }
    let cold = per(ms(t), pages.len());
    let jobs: Vec<_> = pages.iter().map(|p| off(*p)).collect();
    let _ = file.render_batch(&jobs);
    let twice: Vec<_> = jobs.iter().chain(&jobs).copied().collect();
    let t = Instant::now();
    let _ = file.render_batch(&twice);
    println!(
      "  interpret only: cold {cold:.2} ms, shared cache {:.2} ms per page",
      per(ms(t), twice.len())
    );
    for (scale, side) in SIZES {
      let jobs: Vec<_> = pages.iter().flat_map(|p| tiles(&*file, *p, scale, side)).collect();
      let t = Instant::now();
      for (p, r) in &jobs {
        let _ = file.render(*p, r);
      }
      let cold = ms(t);
      let t = Instant::now();
      let _ = file.render_batch(&jobs);
      let shared = ms(t);
      println!(
        "  {scale:>4} px/pt, {side:>4} px: {:>2} tiles a page; cold {:.2} ms a tile, {:.1} a page; shared {:.2} ms a tile, {:.1} a page",
        jobs.len() / pages.len(),
        per(cold, jobs.len()),
        per(cold, pages.len()),
        per(shared, jobs.len()),
        per(shared, pages.len()),
      );
    }
    let jobs: Vec<_> = pages.iter().flat_map(|p| tiles(&*file, *p, 2.83, 1024.0)).collect();
    for threads in [1usize, 2, 4, 8] {
      let next = AtomicUsize::new(0);
      let t = Instant::now();
      std::thread::scope(|s| {
        for _ in 0..threads {
          s.spawn(|| {
            while let Some(batch) = jobs.chunks(4).nth(next.fetch_add(1, Ordering::Relaxed)) {
              let _ = file.render_batch(batch);
            }
          });
        }
      });
      println!(
        "  {threads} threads: {:.0} tiles/s",
        jobs.len() as f64 / t.elapsed().as_secs_f64()
      );
    }
  }
}
