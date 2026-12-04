//! Image decoding for textures: decode, downscale above the texture limit, build a mip chain.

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
  let mut base = img.into_rgba8();
  if (w, h) != source_size {
    // area averaging: several times faster than a filtered resize on camera photos, and as good for downscaling
    base = image::imageops::thumbnail(&base, w, h);
  }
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
    let next = half(last);
    levels.push(next);
  }
  levels
}

/// The next mip level: each pixel the mean of a 2x2 block; an odd last row or column is dropped.
fn half(src: &RgbaImage) -> RgbaImage {
  let (w, h) = src.dimensions();
  let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
  let raw = src.as_raw();
  let stride = w as usize * 4;
  let mut out = vec![0u8; nw as usize * nh as usize * 4];
  for (y, row) in out.chunks_exact_mut(nw as usize * 4).enumerate() {
    let y0 = (2 * y).min(h as usize - 1);
    let y1 = (2 * y + 1).min(h as usize - 1);
    let (r0, r1) = (&raw[y0 * stride..][..stride], &raw[y1 * stride..][..stride]);
    for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
      let x0 = (2 * x).min(w as usize - 1) * 4;
      let x1 = (2 * x + 1).min(w as usize - 1) * 4;
      for c in 0..4 {
        let sum = r0[x0 + c] as u32 + r0[x1 + c] as u32 + r1[x0 + c] as u32 + r1[x1 + c] as u32;
        px[c] = ((sum + 2) / 4) as u8;
      }
    }
  }
  RgbaImage::from_raw(nw, nh, out).expect("mip size")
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

  #[test]
  fn downscales_to_the_limit_and_halves_by_box_filter() {
    let mut png = Vec::new();
    let img = RgbaImage::from_fn(10, 6, |x, _| image::Rgba([if x < 5 { 0 } else { 200 }, 0, 0, 255]));
    img
      .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
      .unwrap();
    let d = decode(&png, 4).unwrap();
    assert_eq!(d.source_size, (10, 6));
    assert_eq!(d.levels[0].dimensions(), (4, 2));
    assert_eq!(d.levels[0].get_pixel(0, 0)[0], 0);
    assert_eq!(d.levels[0].get_pixel(3, 1)[0], 200);

    let src = RgbaImage::from_raw(
      3,
      2,
      vec![
        0, 0, 0, 255, 100, 0, 0, 255, 9, 9, 9, 9, //
        40, 0, 0, 255, 60, 0, 0, 255, 9, 9, 9, 9,
      ],
    )
    .unwrap();
    let h = half(&src);
    assert_eq!(h.dimensions(), (1, 1));
    assert_eq!(h.get_pixel(0, 0).0, [50, 0, 0, 255]);
  }
}
