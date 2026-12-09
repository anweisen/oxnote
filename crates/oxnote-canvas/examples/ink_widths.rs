//! Measures ink widths in a screenshot, to compare OneNote's rendering with oxnote's:
//! `cargo run --release -p oxnote-canvas --example ink_widths -- <png> [--blobs] [--threshold 0.5]`.
//!
//! A pixel is ink when it is darker than `threshold` on the scale from the background (the most common colour, 0) to
//! the darkest colour in the image (1). Default output, one row per pixel column: `x,width_px`, the longest vertical
//! run of ink pixels in that column. With `--blobs`, one row per connected ink area (8-neighbourhood):
//! `cx,cy,width_px,height_px`, centroid and bounding box size.

use std::collections::HashMap;
use std::process::ExitCode;

use image::RgbaImage;

fn main() -> ExitCode {
  let mut path = None;
  let mut blobs_mode = false;
  let mut threshold = 0.5f32;
  let mut args = std::env::args().skip(1);
  while let Some(a) = args.next() {
    match a.as_str() {
      "--blobs" => blobs_mode = true,
      "--threshold" => match args.next().and_then(|t| t.parse().ok()) {
        Some(t) => threshold = t,
        None => return usage(),
      },
      _ if path.is_none() && !a.starts_with("--") => path = Some(a),
      _ => return usage(),
    }
  }
  let Some(path) = path else { return usage() };
  let img = match image::open(&path) {
    Ok(i) => i.to_rgba8(),
    Err(e) => {
      eprintln!("{path}: {e}");
      return ExitCode::FAILURE;
    }
  };
  let ink = Darkness::of(&img);
  if blobs_mode {
    println!("cx,cy,width_px,height_px");
    for b in blobs(&ink, threshold) {
      println!("{:.1},{:.1},{},{}", b.cx, b.cy, b.width, b.height);
    }
  } else {
    println!("x,width_px");
    for (x, w) in column_widths(&ink, threshold).iter().enumerate() {
      println!("{x},{w}");
    }
  }
  ExitCode::SUCCESS
}

fn usage() -> ExitCode {
  eprintln!("usage: ink_widths <png> [--blobs] [--threshold 0.5]");
  ExitCode::FAILURE
}

/// Per pixel: 0 = background colour, 1 = darkest colour in the image.
struct Darkness {
  width: u32,
  height: u32,
  values: Vec<f32>,
}

impl Darkness {
  fn of(img: &RgbaImage) -> Self {
    let mut counts: HashMap<[u8; 4], u32> = HashMap::new();
    for p in img.pixels() {
      *counts.entry(p.0).or_default() += 1;
    }
    let background = counts
      .into_iter()
      .max_by_key(|(c, n)| (*n, *c))
      .map_or(1.0, |(c, _)| luma(c));
    let darkest = img.pixels().map(|p| luma(p.0)).fold(background, f32::min);
    let range = background - darkest;
    let values = img
      .pixels()
      .map(|p| {
        if range > 0.0 {
          ((background - luma(p.0)) / range).clamp(0.0, 1.0)
        } else {
          0.0
        }
      })
      .collect();
    Self {
      width: img.width(),
      height: img.height(),
      values,
    }
  }

  fn is_ink(&self, x: u32, y: u32, threshold: f32) -> bool {
    self.values[self.index(x, y)] > threshold
  }

  fn index(&self, x: u32, y: u32) -> usize {
    (y * self.width + x) as usize
  }
}

/// Relative luminance of the sRGB values, alpha composited over white.
fn luma(c: [u8; 4]) -> f32 {
  let a = f32::from(c[3]) / 255.0;
  let ch = |v: u8| f32::from(v) / 255.0 * a + (1.0 - a);
  0.2126 * ch(c[0]) + 0.7152 * ch(c[1]) + 0.0722 * ch(c[2])
}

struct Blob {
  cx: f32,
  cy: f32,
  width: u32,
  height: u32,
}

fn column_widths(ink: &Darkness, threshold: f32) -> Vec<u32> {
  (0..ink.width)
    .map(|x| {
      let (mut run, mut best) = (0, 0);
      for y in 0..ink.height {
        run = if ink.is_ink(x, y, threshold) { run + 1 } else { 0 };
        best = best.max(run);
      }
      best
    })
    .collect()
}

fn blobs(ink: &Darkness, threshold: f32) -> Vec<Blob> {
  let (w, h) = (ink.width, ink.height);
  let mut seen = vec![false; ink.values.len()];
  let mut out = Vec::new();
  for y0 in 0..h {
    for x0 in 0..w {
      if seen[ink.index(x0, y0)] || !ink.is_ink(x0, y0, threshold) {
        continue;
      }
      seen[ink.index(x0, y0)] = true;
      let mut stack = vec![(x0, y0)];
      let (mut n, mut sx, mut sy) = (0u64, 0u64, 0u64);
      let (mut min_x, mut max_x, mut min_y, mut max_y) = (x0, x0, y0, y0);
      while let Some((x, y)) = stack.pop() {
        n += 1;
        sx += u64::from(x);
        sy += u64::from(y);
        min_x = min_x.min(x);
        max_x = max_x.max(x);
        min_y = min_y.min(y);
        max_y = max_y.max(y);
        for ny in y.saturating_sub(1)..=(y + 1).min(h - 1) {
          for nx in x.saturating_sub(1)..=(x + 1).min(w - 1) {
            let i = ink.index(nx, ny);
            if !seen[i] && ink.is_ink(nx, ny, threshold) {
              seen[i] = true;
              stack.push((nx, ny));
            }
          }
        }
      }
      out.push(Blob {
        cx: sx as f32 / n as f32,
        cy: sy as f32 / n as f32,
        width: max_x - min_x + 1,
        height: max_y - min_y + 1,
      });
    }
  }
  out
}

#[cfg(test)]
mod tests {
  use super::*;
  use image::Rgba;

  const WHITE: Rgba<u8> = Rgba([255, 255, 255, 255]);
  const BLACK: Rgba<u8> = Rgba([0, 0, 0, 255]);
  const GREY: Rgba<u8> = Rgba([128, 128, 128, 255]);

  fn canvas(w: u32, h: u32) -> RgbaImage {
    RgbaImage::from_pixel(w, h, WHITE)
  }

  fn fill(img: &mut RgbaImage, x: std::ops::Range<u32>, y: std::ops::Range<u32>, c: Rgba<u8>) {
    for yy in y {
      for xx in x.clone() {
        img.put_pixel(xx, yy, c);
      }
    }
  }

  #[test]
  fn column_width_of_a_band() {
    let mut img = canvas(30, 40);
    fill(&mut img, 0..30, 10..17, BLACK);
    let widths = column_widths(&Darkness::of(&img), 0.5);
    assert_eq!(widths, vec![7; 30]);
  }

  #[test]
  fn half_covered_edge_counts_by_threshold() {
    // A 5 px black band with a half-dark pixel row on each side.
    let mut img = canvas(20, 30);
    fill(&mut img, 0..20, 10..11, GREY);
    fill(&mut img, 0..20, 11..16, BLACK);
    fill(&mut img, 0..20, 16..17, GREY);
    let ink = Darkness::of(&img);
    assert_eq!(column_widths(&ink, 0.4), vec![7; 20]);
    assert_eq!(column_widths(&ink, 0.6), vec![5; 20]);
  }

  #[test]
  fn longest_run_wins_over_a_second_stroke() {
    let mut img = canvas(4, 40);
    fill(&mut img, 0..4, 2..5, BLACK);
    fill(&mut img, 0..4, 20..28, BLACK);
    assert_eq!(column_widths(&Darkness::of(&img), 0.5), vec![8; 4]);
  }

  #[test]
  fn blobs_find_each_dot() {
    let mut img = canvas(60, 40);
    fill(&mut img, 5..10, 5..10, BLACK);
    fill(&mut img, 30..33, 20..26, BLACK);
    // diagonal neighbours join one blob
    fill(&mut img, 50..52, 30..32, BLACK);
    fill(&mut img, 52..54, 32..34, BLACK);
    let found = blobs(&Darkness::of(&img), 0.5);
    let got: Vec<_> = found.iter().map(|b| (b.cx, b.cy, b.width, b.height)).collect();
    assert_eq!(got, vec![(7.0, 7.0, 5, 5), (31.0, 22.5, 3, 6), (51.5, 31.5, 4, 4)]);
  }

  #[test]
  fn blank_image_has_no_ink() {
    let ink = Darkness::of(&canvas(5, 5));
    assert_eq!(column_widths(&ink, 0.5), vec![0; 5]);
    assert!(blobs(&ink, 0.5).is_empty());
  }
}
