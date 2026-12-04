//! Image decoding for textures: decode, downscale above the texture limit, build a mip chain.

use image::imageops::FilterType;
use image::{GenericImageView, RgbaImage};

/// Largest texture side; bigger images are downscaled on load.
pub const MAX_TEXTURE_SIDE: u32 = 4096;

pub struct Decoded {
  /// Size of the source image in pixels before any downscale.
  pub source_size: (u32, u32),
  /// Mip levels, the first one at most `max_side` on each side.
  pub levels: Vec<RgbaImage>,
}

pub fn decode(bytes: &[u8], max_side: u32) -> Option<Decoded> {
  let img = image::load_from_memory(bytes).ok()?;
  let source_size = img.dimensions();
  if source_size.0 == 0 || source_size.1 == 0 {
    return None;
  }
  let (w, h) = fit(source_size, max_side.max(1));
  let base = if (w, h) == source_size {
    img.into_rgba8()
  } else {
    img.resize_exact(w, h, FilterType::Triangle).into_rgba8()
  };
  Some(Decoded {
    source_size,
    levels: mips(base),
  })
}

/// `size` scaled down to fit `max` on both sides, keeping the aspect ratio; never upscaled, never 0.
pub fn fit(size: (u32, u32), max: u32) -> (u32, u32) {
  let (w, h) = size;
  if w <= max && h <= max {
    return size;
  }
  let f = max as f64 / w.max(h) as f64;
  (
    ((w as f64 * f).round() as u32).clamp(1, max),
    ((h as f64 * f).round() as u32).clamp(1, max),
  )
}

fn mips(base: RgbaImage) -> Vec<RgbaImage> {
  let mut levels = vec![base];
  loop {
    let last = levels.last().expect("base level");
    let (w, h) = last.dimensions();
    if w == 1 && h == 1 {
      break;
    }
    let next = image::imageops::resize(last, (w / 2).max(1), (h / 2).max(1), FilterType::Triangle);
    levels.push(next);
  }
  levels
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn fit_keeps_aspect() {
    assert_eq!(fit((100, 50), 4096), (100, 50));
    assert_eq!(fit((8192, 4096), 4096), (4096, 2048));
    assert_eq!(fit((10000, 3), 4096), (4096, 1));
  }

  #[test]
  fn decodes_png_with_mips() {
    let mut png = Vec::new();
    let img = RgbaImage::from_pixel(5, 3, image::Rgba([10, 20, 30, 255]));
    img
      .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
      .unwrap();
    let d = decode(&png, MAX_TEXTURE_SIDE).unwrap();
    assert_eq!(d.source_size, (5, 3));
    let sizes: Vec<_> = d.levels.iter().map(|l| l.dimensions()).collect();
    assert_eq!(sizes, vec![(5, 3), (2, 1), (1, 1)]);
    assert!(decode(b"not an image", MAX_TEXTURE_SIDE).is_none());
  }
}
