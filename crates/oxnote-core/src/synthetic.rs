//! Deterministic synthetic pages for benchmarks and latency tests.

use crate::{Block, BlockContent, Color, InkContent, InkPoint, InkTool, Page, Point, Stroke, StrokeId, StrokePoints};

pub const SEED: u64 = 0x0A11_CE5E_ED00_0009;
pub const LARGE_STROKES: usize = 20_000;

const PAGE_SIZE: (f32, f32) = (1500.0, 20000.0);
/// Strokes are grouped into horizontal bands of this height, one ink block each, as a long handwritten page is.
const BAND_HEIGHT: f32 = 100.0;

/// SplitMix64: a fixed, dependency-free generator, so the synthetic page is identical on every machine.
pub struct Rng(u64);

impl Rng {
  pub fn new(seed: u64) -> Self {
    Self(seed)
  }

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

  pub fn range(&mut self, lo: f32, hi: f32) -> f32 {
    lo + (hi - lo) * self.unit()
  }
}

/// `strokes` strokes of 50-200 points over a 1500 x 20000 pt page: pens of 0.5-3 pt (half with pressure), a few
/// highlighters, smooth curvy paths like handwriting.
pub fn ink_page(strokes: usize) -> Page {
  let mut rng = Rng::new(SEED);
  let colors = [
    Color::BLACK,
    Color::rgb(20, 40, 160),
    Color::rgb(200, 30, 30),
    Color::rgb(30, 120, 40),
  ];
  let bands = (PAGE_SIZE.1 / BAND_HEIGHT) as usize;
  let mut blocks: Vec<Vec<Stroke>> = vec![Vec::new(); bands];
  for _ in 0..strokes {
    let n = 50 + (rng.next_u64() % 151) as usize;
    let highlighter = rng.unit() < 0.05;
    let pressure = rng.unit() < 0.5;
    let (tool, color, width) = if highlighter {
      (InkTool::Highlighter, Color::rgb(255, 235, 0), rng.range(8.0, 14.0))
    } else {
      let c = colors[(rng.next_u64() % colors.len() as u64) as usize];
      (InkTool::Pen, c, rng.range(0.5, 3.0))
    };
    let (mut x, mut y) = (rng.range(20.0, PAGE_SIZE.0 - 20.0), rng.range(20.0, PAGE_SIZE.1 - 20.0));
    let mut heading = rng.range(0.0, std::f32::consts::TAU);
    let mut points = StrokePoints::with_capacity(n);
    for i in 0..n {
      heading += rng.range(-0.35, 0.35);
      x = (x + heading.cos() * rng.range(0.4, 1.6)).clamp(0.0, PAGE_SIZE.0);
      y = (y + heading.sin() * rng.range(0.4, 1.6)).clamp(0.0, PAGE_SIZE.1);
      points.push(if pressure {
        let t = i as f32 / (n - 1) as f32;
        InkPoint::with_pressure(x, y, 0.3 + 0.7 * (t * std::f32::consts::PI).sin())
      } else {
        InkPoint::new(x, y)
      });
    }
    let band = ((points.xy()[0][1] / BAND_HEIGHT) as usize).min(bands - 1);
    blocks[band].push(Stroke {
      id: StrokeId::new(),
      tool,
      color,
      width,
      fit_to_curve: false,
      flat_ends: false,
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

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn stable_page() {
    let page = ink_page(LARGE_STROKES);
    let strokes: usize = page
      .blocks
      .iter()
      .map(|b| match &b.content {
        BlockContent::Ink(i) => i.strokes.len(),
        _ => 0,
      })
      .sum();
    let segments: usize = page
      .blocks
      .iter()
      .map(|b| match &b.content {
        BlockContent::Ink(i) => i.strokes.iter().map(|s| s.points.len().max(1) - 1).sum(),
        _ => 0,
      })
      .sum();
    assert_eq!(page.blocks.len(), 200);
    assert_eq!(strokes, LARGE_STROKES);
    assert_eq!(segments, 2_487_406);
  }
}
