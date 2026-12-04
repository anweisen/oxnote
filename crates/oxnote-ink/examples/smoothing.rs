//! Compares position filters on synthetic pen streams: 240 Hz samples of known paths plus Gaussian digitizer noise.
//! Prints the RMS error to the true path (noise left plus lag) and roughness (RMS second difference) per filter.
//! `cargo run --release -p oxnote-ink --example smoothing`

use oxnote_ink::{InkStyle, Sample, Smoothing, StrokeBuilder};

struct Rng(u64);

impl Rng {
  fn uniform(&mut self) -> f64 {
    self.0 ^= self.0 << 13;
    self.0 ^= self.0 >> 7;
    self.0 ^= self.0 << 17;
    (self.0 >> 11) as f64 / (1u64 << 53) as f64
  }

  fn gauss(&mut self) -> f32 {
    let (u, v) = (self.uniform().max(1e-12), self.uniform());
    ((-2.0 * u.ln()).sqrt() * (std::f64::consts::TAU * v).cos()) as f32
  }
}

type Path = fn(f32) -> (f32, f32);

fn main() {
  let paths: [(&str, Path, f32); 4] = [
    (
      "slow loops 40 pt/s",
      |t| (t * 25.0 + (t * 9.0).sin() * 6.0, (t * 9.0).cos() * 8.0),
      2.0,
    ),
    (
      "fast loops 300 pt/s",
      |t| (t * 120.0 + (t * 30.0).sin() * 8.0, (t * 30.0).cos() * 10.0),
      0.6,
    ),
    ("line 100 pt/s", |t| (t * 100.0, t * 20.0), 1.0),
    (
      "tiny letters 15 pt/s",
      |t| (t * 8.0 + (t * 12.0).sin() * 1.5, (t * 17.0).sin() * 2.0),
      2.0,
    ),
  ];
  let filters = [
    ("none", Smoothing::None),
    ("ema 0.5", Smoothing::Ema { alpha: 0.5 }),
    ("ema 0.3", Smoothing::Ema { alpha: 0.3 }),
    (
      "1euro 1/0.05",
      Smoothing::OneEuro {
        min_cutoff: 1.0,
        beta: 0.05,
        d_cutoff: 1.0,
      },
    ),
    (
      "1euro 4/0.05",
      Smoothing::OneEuro {
        min_cutoff: 4.0,
        beta: 0.05,
        d_cutoff: 1.0,
      },
    ),
    (
      "1euro 8/0.05",
      Smoothing::OneEuro {
        min_cutoff: 8.0,
        beta: 0.05,
        d_cutoff: 1.0,
      },
    ),
    (
      "1euro 15/0.1",
      Smoothing::OneEuro {
        min_cutoff: 15.0,
        beta: 0.1,
        d_cutoff: 1.0,
      },
    ),
  ];
  for sigma in [0.02f32, 0.1, -0.75] {
    match sigma < 0.0 {
      true => println!("\nmouse: positions rounded to {} pt (1 px at 100 %)", -sigma),
      false => println!("\nnoise sigma {sigma} pt"),
    }
    println!("{:<22} {}", "path", filters.map(|f| format!("{:>18}", f.0)).join(""));
    for (name, path, secs) in paths {
      let mut cells = Vec::new();
      for (_, smoothing) in filters {
        let mut rng = Rng(0x9e3779b97f4a7c15);
        let n = (secs * 240.0) as u32;
        let mut b = StrokeBuilder::with_smoothing(InkStyle::pen(), smoothing);
        let (mut err2, mut rough2, mut lag, mut truth) = (0.0f64, 0.0f64, 0.0f64, Vec::new());
        let mut last = None;
        for i in 0..n {
          let t = i as f32 / 240.0;
          let (x, y) = path(t);
          let (sx, sy) = match sigma < 0.0 {
            true => ((x / -sigma).round() * -sigma, (y / -sigma).round() * -sigma),
            false => (x + rng.gauss() * sigma, y + rng.gauss() * sigma),
          };
          if last == Some((sx, sy)) {
            continue;
          }
          last = Some((sx, sy));
          truth.push((x, y));
          b.push(&[Sample::new(sx, sy, (t * 1000.0) as u32)]);
        }
        let pts = &b.wet().points;
        for (i, p) in pts.iter().enumerate() {
          let (x, y) = truth[i];
          let lo = i.saturating_sub(12);
          let shape = (lo..i.min(truth.len() - 1).max(lo + 1))
            .map(|j| oxnote_ink::hit::point_segment_distance((p.x, p.y), truth[j], truth[(j + 1).min(truth.len() - 1)]))
            .fold(f32::INFINITY, f32::min);
          err2 += (shape * shape) as f64;
          lag += ((p.x - x).powi(2) + (p.y - y).powi(2)).sqrt() as f64;
          if i >= 2 {
            let (q, r) = (pts[i - 1], pts[i - 2]);
            let (tx, ty) = (
              x - 2.0 * truth[i - 1].0 + truth[i - 2].0,
              y - 2.0 * truth[i - 1].1 + truth[i - 2].1,
            );
            let (ax, ay) = (p.x - 2.0 * q.x + r.x, p.y - 2.0 * q.y + r.y);
            rough2 += ((ax - tx).powi(2) + (ay - ty).powi(2)) as f64;
          }
        }
        let n = pts.len() as f64;
        cells.push(format!(
          "{:>6.3}/{:.3}/{:<5.2}",
          (err2 / n).sqrt(),
          (rough2 / n).sqrt(),
          lag / n
        ));
      }
      println!("{name:<22} {}", cells.join(""));
    }
  }
  println!(
    "\ncells: RMS distance to the true curve / RMS roughness (second difference minus the true one) / mean distance to the true position at that time (noise + lag), pt"
  );
}
