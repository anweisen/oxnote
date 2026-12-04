//! Timings of `oxnote-pdf` on one PDF: open, sizes, text, signatures, renders at 1x (single thread and on all
//! cores), and an alignment of the file against itself.
//! `cargo run --release -p oxnote-pdf --example pdf_bench -- <file.pdf> [max pages to render]`

use std::sync::Arc;
use std::time::Instant;

use oxnote_pdf::{PdfFile, RenderRequest, align, open, signatures};

fn pct(v: &mut [f64], p: f64) -> f64 {
  v.sort_by(f64::total_cmp);
  v[((v.len() - 1) as f64 * p).round() as usize]
}

fn main() {
  let mut args = std::env::args().skip(1);
  let path = args.next().expect("usage: pdf_bench <file.pdf> [max pages to render]");
  let max: u32 = args.next().map_or(200, |s| s.parse().expect("a number"));
  let bytes = std::fs::read(&path).expect("read");
  let t = Instant::now();
  let file: Arc<dyn PdfFile> = Arc::from(open(bytes).expect("open"));
  let n = file.page_count();
  println!("{n} pages, open {:.1} ms", t.elapsed().as_secs_f64() * 1e3);

  if let Some(i) = std::env::var("PDF_BENCH_TEXT").ok().and_then(|s| s.parse().ok()) {
    println!("--- text of page {i}:\n{}\n---", file.text(i).unwrap_or_default());
  }

  let t = Instant::now();
  for i in 0..n {
    let _ = file.page_size(i);
  }
  println!("page sizes: {:.1} ms", t.elapsed().as_secs_f64() * 1e3);

  let t = Instant::now();
  let chars: usize = (0..n).map(|i| file.text(i).map_or(0, |s| s.len())).sum();
  println!("text: {:.0} ms, {chars} bytes", t.elapsed().as_secs_f64() * 1e3);

  let t = Instant::now();
  let batched: usize = file
    .text_batch(0..n)
    .iter()
    .map(|s| s.as_ref().map_or(0, |s| s.len()))
    .sum();
  println!(
    "text, batched: {:.0} ms, {batched} bytes",
    t.elapsed().as_secs_f64() * 1e3
  );

  let t = Instant::now();
  let sigs = signatures(&*file);
  println!(
    "signatures (text + content hash + dHash render): {:.0} ms",
    t.elapsed().as_secs_f64() * 1e3
  );

  let t = Instant::now();
  let plan = align(&sigs, &sigs);
  println!(
    "align with itself: {:.0} ms, counts {:?}",
    t.elapsed().as_secs_f64() * 1e3,
    plan.counts()
  );

  let pages: Vec<u32> = (0..n)
    .step_by((n / max.max(1)).max(1) as usize)
    .take(max as usize)
    .collect();
  let mut times = Vec::new();
  let t = Instant::now();
  for &i in &pages {
    let s = Instant::now();
    let _ = file.render(i, &RenderRequest::page(1.0));
    times.push(s.elapsed().as_secs_f64() * 1e3);
  }
  let total = t.elapsed().as_secs_f64();
  println!(
    "render 1x, {} pages, 1 thread: p50 {:.1} / p90 {:.1} / max {:.1} ms, {:.0} pages/s",
    pages.len(),
    pct(&mut times, 0.5),
    pct(&mut times, 0.9),
    pct(&mut times, 1.0),
    pages.len() as f64 / total
  );

  let t = Instant::now();
  for chunk in pages.chunks(16) {
    let jobs: Vec<(u32, RenderRequest)> = chunk.iter().map(|i| (*i, RenderRequest::page(1.0))).collect();
    let _ = file.render_batch(&jobs);
  }
  println!(
    "render 1x in batches of 16, 1 thread: {:.0} pages/s",
    pages.len() as f64 / t.elapsed().as_secs_f64()
  );

  let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
  let t = Instant::now();
  let chunks: Vec<Vec<u32>> = (0..threads)
    .map(|k| pages.iter().copied().skip(k).step_by(threads).collect())
    .collect();
  let handles: Vec<_> = chunks
    .into_iter()
    .map(|c| {
      let f = file.clone();
      std::thread::spawn(move || {
        for i in c {
          let _ = f.render(i, &RenderRequest::page(1.0));
        }
      })
    })
    .collect();
  for h in handles {
    h.join().unwrap();
  }
  println!(
    "render 1x on {threads} threads: {:.0} pages/s",
    pages.len() as f64 / t.elapsed().as_secs_f64()
  );
}
