//! Eraser hit test on a synthetic page with 600k ink segments (handwriting-sized strokes in lines of text).
//! `cargo run --release -p oxnote-ink --example erase_bench`

use std::time::Instant;

use oxnote_core::{Color, InkPoint, InkTool, Point, Stroke, StrokeId};
use oxnote_ink::{StrokeIndex, stroke_hits_segment};

fn main() {
  let mut seed = 0x2545_f491_4f6c_dd1du64;
  let mut rnd = move || {
    seed ^= seed << 13;
    seed ^= seed >> 7;
    seed ^= seed << 17;
    (seed >> 40) as f32 / (1u64 << 24) as f32
  };
  // letters of 30 segments, 6 pt apart, 90 per 560 pt line, lines 24 pt apart
  let mut strokes = Vec::new();
  for i in 0..20_000 {
    let (x0, y0) = (20.0 + (i % 90) as f32 * 6.0, 40.0 + (i / 90) as f32 * 24.0);
    let points = (0..31)
      .map(|j| {
        let a = j as f32 * 0.4 + rnd();
        InkPoint::with_pressure(
          x0 + a.cos() * 3.0 + j as f32 * 0.1,
          y0 + a.sin() * 6.0,
          0.3 + rnd() * 0.7,
        )
        .canonical()
      })
      .collect();
    strokes.push(Stroke {
      id: StrokeId::new(),
      tool: InkTool::Pen,
      color: Color::BLACK,
      width: 1.5,
      fit_to_curve: false,
      flat_ends: false,
      points,
    });
  }
  let t = Instant::now();
  let mut index = StrokeIndex::new();
  for (i, s) in strokes.iter().enumerate() {
    index.insert(i, s, Point::ZERO);
  }
  println!(
    "{} strokes, {} segments, index built in {:.1} ms",
    index.len(),
    index.segment_count(),
    t.elapsed().as_secs_f64() * 1e3
  );

  // eraser of radius 4 pt sweeping across the page in 3 pt steps (one sample per step)
  let mut times = Vec::new();
  let mut hits = 0;
  let mut prev = Point::new(0.0, 30.0);
  for k in 0..20_000 {
    let p = Point::new(
      (k % 200) as f32 * 3.0,
      30.0 + (k / 200) as f32 * 52.0 + (k as f32 * 0.3).sin() * 10.0,
    );
    let t = Instant::now();
    let hit = index.hit_segment(prev, p, 4.0);
    times.push(t.elapsed().as_secs_f64() * 1e6);
    hits += hit.len();
    prev = p;
  }
  times.sort_by(f64::total_cmp);
  let pct = |q: f64| times[((times.len() - 1) as f64 * q) as usize];
  println!(
    "index:  per eraser sample p50 {:.1} us, p99 {:.1} us, max {:.1} us ({hits} hits)",
    pct(0.5),
    pct(0.99),
    pct(1.0)
  );

  let t = Instant::now();
  let n = 20;
  let mut brute_hits = 0;
  for k in 0..n {
    let p = Point::new(k as f32 * 3.0, 40.0);
    brute_hits += strokes
      .iter()
      .filter(|s| stroke_hits_segment(s, Point::ZERO, p, p, 4.0))
      .count();
  }
  println!(
    "brute force: {:.1} ms per eraser sample ({brute_hits} hits)",
    t.elapsed().as_secs_f64() * 1e3 / n as f64
  );
}
