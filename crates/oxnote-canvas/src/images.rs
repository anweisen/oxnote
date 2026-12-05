//! Image decoding for textures: decode, downscale above the texture limit, build a mip chain.

use std::sync::{Arc, OnceLock};

use image::{GenericImageView, ImageBuffer, Pixel, Rgba, RgbaImage};

/// Largest texture side; bigger images are downscaled on load.
pub const MAX_TEXTURE_SIDE: u32 = 4096;

/// Most pixels of an image the web decodes or inserts (64 Mpx, 8192 x 8192): a 50 MP photo still fits.
pub const MAX_IMAGE_PIXELS: u64 = 64 * 1024 * 1024;

/// Most bytes the image decoder may allocate on the web: a failed allocation aborts a wasm module, so bigger
/// decodes fail before they start (64 Mpx of RGBA8; 16-bit images over 32 Mpx).
const WASM_MAX_ALLOC: u64 = 256 * 1024 * 1024;

#[derive(Clone)]
pub struct Decoded {
  /// Size of the source image in pixels before any downscale.
  pub source_size: (u32, u32),
  /// Mip levels, the first one at most `max_side` on each side; shared with the decode cache.
  pub levels: Arc<Vec<RgbaImage>>,
}

/// Limits for [`decode`] where memory is short: images over `pixels` are not decoded, the decoder allocates at most
/// `alloc` bytes.
#[derive(Clone, Copy)]
struct Limits {
  pixels: u64,
  alloc: u64,
}

const LIMITS: Option<Limits> = if cfg!(target_arch = "wasm32") {
  Some(Limits {
    pixels: MAX_IMAGE_PIXELS,
    alloc: WASM_MAX_ALLOC,
  })
} else {
  None
};

/// Decodes `bytes` into premultiplied RGBA levels. With `srgb` (the texture is sampled as sRGB) images with alpha are
/// premultiplied, downscaled and mipmapped in linear light, then stored sRGB-encoded. On wasm32 images over
/// [`MAX_IMAGE_PIXELS`] or needing more than 256 MiB to decode are not decoded (they draw as missing).
pub fn decode(bytes: &[u8], max_side: u32, srgb: bool) -> Option<Decoded> {
  decode_limited(bytes, max_side, srgb, LIMITS)
}

fn decode_limited(bytes: &[u8], max_side: u32, srgb: bool, limits: Option<Limits>) -> Option<Decoded> {
  let img = match limits {
    None => image::load_from_memory(bytes).ok()?,
    Some(l) => {
      let (w, h) = image_size(bytes)?;
      if u64::from(w) * u64::from(h) > l.pixels {
        return None;
      }
      let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
      let mut limits = image::Limits::default();
      limits.max_alloc = Some(l.alloc);
      reader.limits(limits);
      reader.decode().ok()?
    }
  };
  let source_size = img.dimensions();
  if source_size.0 == 0 || source_size.1 == 0 {
    return None;
  }
  let (w, h) = fit(source_size, max_side.max(1));
  let alpha = img.color().has_alpha();
  let mut base = img.into_rgba8();
  // area averaging: several times faster than a filtered resize on camera photos, and as good for downscaling
  let levels = if alpha && srgb {
    let mut lin = to_linear(&base);
    if (w, h) != source_size {
      lin = image::imageops::thumbnail(&lin, w, h);
    }
    mips(lin).iter().map(to_srgb).collect()
  } else {
    if alpha {
      premultiply(&mut base);
    }
    if (w, h) != source_size {
      base = image::imageops::thumbnail(&base, w, h);
    }
    mips(base)
  };
  Some(Decoded {
    source_size,
    levels: Arc::new(levels),
  })
}

/// Multiplies colour by alpha as stored, so filtering and blending do not pull in the colour of transparent pixels.
fn premultiply(img: &mut RgbaImage) {
  for px in img.as_chunks_mut::<4>().0 {
    let a = px[3] as u32;
    if a < 255 {
      for c in &mut px[..3] {
        *c = ((*c as u32 * a + 127) / 255) as u8;
      }
    }
  }
}

type Rgba16 = ImageBuffer<Rgba<u16>, Vec<u16>>;

/// sRGB to linear light, premultiplied, 16 bits per channel.
fn to_linear(img: &RgbaImage) -> Rgba16 {
  let lin: Vec<f32> = (0..256)
    .map(|c| {
      let c = c as f32 / 255.0;
      if c <= 0.04045 {
        c / 12.92
      } else {
        ((c + 0.055) / 1.055).powf(2.4)
      }
    })
    .collect();
  let mut out = Vec::with_capacity(img.as_raw().len());
  for px in img.as_raw().as_chunks::<4>().0 {
    let a = px[3] as f32 / 255.0;
    out.extend(px[..3].iter().map(|&c| (lin[c as usize] * a * 65535.0).round() as u16));
    out.push(px[3] as u16 * 257);
  }
  Rgba16::from_raw(img.width(), img.height(), out).expect("same size")
}

/// Linear 16-bit back to sRGB-encoded 8-bit, alpha unchanged.
fn to_srgb(img: &Rgba16) -> RgbaImage {
  static TABLE: OnceLock<Vec<u8>> = OnceLock::new();
  let table = TABLE.get_or_init(|| {
    (0..=u16::MAX)
      .map(|v| {
        let v = v as f32 / 65535.0;
        let s = if v <= 0.003_130_8 {
          v * 12.92
        } else {
          1.055 * v.powf(1.0 / 2.4) - 0.055
        };
        (s * 255.0).round() as u8
      })
      .collect()
  });
  let mut out = Vec::with_capacity(img.as_raw().len());
  for px in img.as_raw().as_chunks::<4>().0 {
    out.extend(px[..3].iter().map(|&v| table[v as usize]));
    out.push(((px[3] as u32 + 128) / 257) as u8);
  }
  RgbaImage::from_raw(img.width(), img.height(), out).expect("same size")
}

/// Pixel size of an image from its header (format guessed from the bytes, nothing decoded); `None` for anything that
/// is not a readable image or has no pixels.
pub fn image_size(bytes: &[u8]) -> Option<(u32, u32)> {
  let (w, h) = image::ImageReader::new(std::io::Cursor::new(bytes))
    .with_guessed_format()
    .ok()?
    .into_dimensions()
    .ok()?;
  (w > 0 && h > 0).then_some((w, h))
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

fn mips<S: Channel>(base: ImageBuffer<Rgba<S>, Vec<S>>) -> Vec<ImageBuffer<Rgba<S>, Vec<S>>>
where
  Rgba<S>: Pixel<Subpixel = S>,
{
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

trait Channel: image::Primitive + Into<u32> + TryFrom<u32> {}
impl Channel for u8 {}
impl Channel for u16 {}

/// The next mip level: each pixel the mean of a 2x2 block; an odd last row or column is dropped.
fn half<S: Channel>(src: &ImageBuffer<Rgba<S>, Vec<S>>) -> ImageBuffer<Rgba<S>, Vec<S>>
where
  Rgba<S>: Pixel<Subpixel = S>,
{
  let (w, h) = src.dimensions();
  let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
  let raw = src.as_raw();
  let stride = w as usize * 4;
  let mut out = vec![S::DEFAULT_MIN_VALUE; nw as usize * nh as usize * 4];
  for (y, row) in out.chunks_exact_mut(nw as usize * 4).enumerate() {
    let y0 = (2 * y).min(h as usize - 1);
    let y1 = (2 * y + 1).min(h as usize - 1);
    let (r0, r1) = (&raw[y0 * stride..][..stride], &raw[y1 * stride..][..stride]);
    for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
      let x0 = (2 * x).min(w as usize - 1) * 4;
      let x1 = (2 * x + 1).min(w as usize - 1) * 4;
      for c in 0..4 {
        let sum: u32 = r0[x0 + c].into() + r0[x1 + c].into() + r1[x0 + c].into() + r1[x1 + c].into();
        px[c] = S::try_from((sum + 2) / 4).unwrap_or(S::DEFAULT_MAX_VALUE);
      }
    }
  }
  ImageBuffer::from_raw(nw, nh, out).expect("mip size")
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
  fn image_size_reads_the_header() {
    let mut png = Vec::new();
    RgbaImage::from_pixel(3, 2, image::Rgba([0, 0, 0, 255]))
      .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
      .unwrap();
    assert_eq!(image_size(&png), Some((3, 2)));
    assert_eq!(image_size(b"%PDF-1.7"), None);
    assert_eq!(image_size(b""), None);
  }

  #[test]
  fn decodes_png_with_mips() {
    let mut png = Vec::new();
    let img = RgbaImage::from_pixel(5, 3, image::Rgba([10, 20, 30, 255]));
    img
      .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
      .unwrap();
    let d = decode(&png, MAX_TEXTURE_SIDE, false).unwrap();
    assert_eq!(d.source_size, (5, 3));
    let sizes: Vec<_> = d.levels.iter().map(|l| l.dimensions()).collect();
    assert_eq!(sizes, vec![(5, 3), (2, 1), (1, 1)]);
    assert!(decode(b"not an image", MAX_TEXTURE_SIDE, false).is_none());
  }

  #[test]
  fn limits_refuse_big_images_before_decoding() {
    let mut png = Vec::new();
    RgbaImage::from_pixel(40, 30, image::Rgba([1, 2, 3, 255]))
      .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
      .unwrap();
    let roomy = Limits {
      pixels: 1200,
      alloc: 1 << 20,
    };
    assert!(decode_limited(&png, MAX_TEXTURE_SIDE, true, Some(roomy)).is_some());
    let few_pixels = Limits { pixels: 1199, ..roomy };
    assert!(decode_limited(&png, MAX_TEXTURE_SIDE, true, Some(few_pixels)).is_none());
    let little_memory = Limits { alloc: 1000, ..roomy };
    assert!(decode_limited(&png, MAX_TEXTURE_SIDE, true, Some(little_memory)).is_none());
  }

  #[test]
  fn downscales_to_the_limit_and_halves_by_box_filter() {
    let mut png = Vec::new();
    let img = RgbaImage::from_fn(10, 6, |x, _| image::Rgba([if x < 5 { 0 } else { 200 }, 0, 0, 255]));
    img
      .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
      .unwrap();
    let d = decode(&png, 4, false).unwrap();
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
  #[test]
  fn premultiplies_as_stored_or_in_linear_light() {
    let px = |img: &RgbaImage| img.get_pixel(0, 0).0;
    let src = RgbaImage::from_raw(2, 1, vec![255, 128, 0, 128, 10, 20, 30, 0]).unwrap();
    let mut stored = src.clone();
    premultiply(&mut stored);
    assert_eq!(px(&stored), [128, 64, 0, 128]);
    assert_eq!(stored.get_pixel(1, 0).0, [0, 0, 0, 0]);
    // half of full red in linear light is sRGB 188
    let lin = to_srgb(&to_linear(&src));
    assert_eq!(px(&lin), [188, 93, 0, 128]);
    let opaque = RgbaImage::from_fn(16, 1, |x, _| image::Rgba([x as u8 * 17, 3, 250, 255]));
    assert_eq!(to_srgb(&to_linear(&opaque)), opaque, "round trip is lossless");
  }
}
