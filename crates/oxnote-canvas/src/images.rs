//! Image decoding for textures: decode, downscale above the texture limit, build a mip chain.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use image::{GenericImageView, ImageBuffer, Pixel, Rgba, RgbaImage};
use oxnote_core::ContentHash;

/// Largest texture side; bigger images are downscaled on load.
pub const MAX_TEXTURE_SIDE: u32 = 4096;

/// Most pixels of an image the web decodes or inserts (64 Mpx, 8192 x 8192): a 50 MP photo still fits.
pub const MAX_IMAGE_PIXELS: u64 = 64 * 1024 * 1024;

/// Most bytes the image decoder may allocate on the web: a failed allocation aborts a wasm module, so bigger
/// decodes fail before they start (64 Mpx of RGBA8; 16-bit images over 32 Mpx).
const WASM_MAX_ALLOC: u64 = 256 * 1024 * 1024;

/// Longest sides images loaded on demand are decoded at: the smallest one at least as large as shown.
pub const IMAGE_TIERS: [u32; 5] = [256, 512, 1024, 2048, 4096];

/// Side of the thumbnail an image loaded on demand shows until its sharp tier arrives.
pub const IMAGE_THUMB_SIDE: u32 = IMAGE_TIERS[0];

/// Decoded pixels a host keeps for images it may hand to the canvas again (mainly thumbnails).
pub const DEFAULT_IMAGE_CPU_BUDGET: u64 = 16 * 1024 * 1024;

/// Images over this many pixels decode at most [`LARGE_DECODES`] at a time, so a page of photos does not hold eight
/// full-size decode buffers at once.
const LARGE_DECODE_PIXELS: u64 = 4 * 1024 * 1024;
const LARGE_DECODES: usize = 2;

#[derive(Clone)]
pub struct Decoded {
  /// Size of the source image in pixels before any downscale.
  pub source_size: (u32, u32),
  /// Mip levels, the first one at most `max_side` on each side; shared with the decode cache.
  pub levels: Arc<Vec<RgbaImage>>,
  /// No pixel lets anything through.
  pub opaque: bool,
}

impl Decoded {
  /// RGBA bytes of all levels.
  pub fn bytes(&self) -> u64 {
    self.levels.iter().map(|l| l.as_raw().len() as u64).sum()
  }
}

/// An image decoded to fit `max_side`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ImageKey {
  pub hash: ContentHash,
  pub max_side: u32,
}

/// The decode side for an image shown `displayed_px` device pixels long: the next tier up, at most `max_side`.
pub fn tier_side_for(displayed_px: f32, max_side: u32) -> u32 {
  let want = if displayed_px.is_finite() {
    displayed_px.max(0.0).ceil()
  } else {
    0.0
  };
  let tier = IMAGE_TIERS
    .iter()
    .copied()
    .find(|&t| t as f32 >= want)
    .unwrap_or(IMAGE_TIERS[IMAGE_TIERS.len() - 1]);
  tier.min(max_side.max(1))
}

/// Decoded images (and failed decodes) by key, least recently used dropped beyond a byte budget.
pub struct ImageCpuCache {
  budget: u64,
  bytes: u64,
  tick: u64,
  entries: HashMap<ImageKey, CpuEntry>,
}

struct CpuEntry {
  decoded: Option<Decoded>,
  bytes: u64,
  used: u64,
}

/// Failed decodes cost no bytes; this caps how many are remembered.
const MAX_CPU_ENTRIES: usize = 4096;

impl Default for ImageCpuCache {
  fn default() -> Self {
    Self::new(DEFAULT_IMAGE_CPU_BUDGET)
  }
}

impl ImageCpuCache {
  pub fn new(budget: u64) -> Self {
    Self {
      budget,
      bytes: 0,
      tick: 0,
      entries: HashMap::new(),
    }
  }

  /// `Some(None)` for a decode that failed.
  pub fn get(&mut self, key: &ImageKey) -> Option<Option<Decoded>> {
    self.tick += 1;
    let e = self.entries.get_mut(key)?;
    e.used = self.tick;
    Some(e.decoded.clone())
  }

  /// Keeps `decoded` as the most recent entry, dropping the least recently used others beyond the budget. The most
  /// recent stays even when it alone is over the budget, so preparing a page again does not decode it again.
  pub fn insert(&mut self, key: ImageKey, decoded: Option<Decoded>) {
    if let Some(old) = self.entries.remove(&key) {
      self.bytes -= old.bytes;
    }
    let bytes = decoded.as_ref().map_or(0, Decoded::bytes);
    self.tick += 1;
    self.bytes += bytes;
    let used = self.tick;
    self.entries.insert(key, CpuEntry { decoded, bytes, used });
    while self.bytes > self.budget || self.entries.len() > MAX_CPU_ENTRIES {
      let Some(oldest) = self
        .entries
        .iter()
        .filter(|(k, _)| **k != key)
        .min_by_key(|(_, e)| e.used)
        .map(|(k, _)| *k)
      else {
        break;
      };
      let e = self.entries.remove(&oldest).expect("present");
      self.bytes -= e.bytes;
    }
  }

  pub fn bytes(&self) -> u64 {
    self.bytes
  }
}

/// A slot among the [`LARGE_DECODES`] decodes of large images running at once; held until dropped.
struct LargeDecode(bool);

static LARGE: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());

impl LargeDecode {
  /// Waits for a free slot when `pixels` is over [`LARGE_DECODE_PIXELS`]; never on wasm32 (one thread).
  fn begin(pixels: u64) -> Self {
    if pixels <= LARGE_DECODE_PIXELS || cfg!(target_arch = "wasm32") {
      return Self(false);
    }
    let (busy, free) = &LARGE;
    let mut n = busy.lock().unwrap_or_else(|e| e.into_inner());
    while *n >= LARGE_DECODES {
      n = free.wait(n).unwrap_or_else(|e| e.into_inner());
    }
    *n += 1;
    Self(true)
  }
}

impl Drop for LargeDecode {
  fn drop(&mut self) {
    if self.0 {
      let (busy, free) = &LARGE;
      *busy.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
      free.notify_one();
    }
  }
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
  let _slot = LargeDecode::begin(image_size(bytes).map_or(0, |(w, h)| u64::from(w) * u64::from(h)));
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
  let has_alpha = img.color().has_alpha();
  let mut base = img.into_rgba8();
  // an opaque image with an alpha channel (most screenshots and printouts) takes the 8-bit path like RGB
  let alpha = has_alpha && base.as_raw().as_chunks::<4>().0.iter().any(|px| px[3] < 255);
  // area averaging: several times faster than a filtered resize on camera photos, and as good for downscaling
  let levels = if alpha && srgb {
    let mut lin = to_linear(&base);
    drop(base);
    if (w, h) != source_size {
      lin = image::imageops::thumbnail(&lin, w, h);
    }
    srgb_mips(lin)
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
    opaque: !alpha,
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

/// The mip chain of linear `cur` as sRGB levels, one 16-bit level in memory at a time.
fn srgb_mips(mut cur: Rgba16) -> Vec<RgbaImage> {
  let mut out = Vec::new();
  loop {
    out.push(to_srgb(&cur));
    if cur.dimensions() == (1, 1) {
      break;
    }
    cur = half(&cur);
  }
  out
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
  fn png(img: &RgbaImage) -> Vec<u8> {
    let mut out = Vec::new();
    img
      .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
      .unwrap();
    out
  }

  #[test]
  fn opaque_rgba_png_takes_fast_path_losslessly() {
    let img = RgbaImage::from_fn(37, 23, |x, y| {
      image::Rgba([(x * 7) as u8, (y * 11) as u8, (x * y) as u8, 255])
    });
    let rgba = png(&img);
    let rgb = {
      let mut out = Vec::new();
      image::DynamicImage::ImageRgba8(img.clone())
        .to_rgb8()
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .unwrap();
      out
    };
    // unscaled level 0: what the linear path gives, which for opaque pixels is the source
    let d = decode(&rgba, MAX_TEXTURE_SIDE, true).unwrap();
    assert_eq!(d.levels[0], to_srgb(&to_linear(&img)));
    assert_eq!(d.levels[0], img);
    // every downscale and mip level: what an opaque RGB PNG gives
    for side in [MAX_TEXTURE_SIDE, 30, 16, 5] {
      let (a, b) = (decode(&rgba, side, true).unwrap(), decode(&rgb, side, true).unwrap());
      assert_eq!(a.levels, b.levels, "side {side}");
    }
  }

  #[test]
  fn transparent_rgba_srgb_premultiplies_linearly() {
    let img = RgbaImage::from_fn(4, 2, |x, _| match x {
      0 => image::Rgba([255, 128, 0, 128]),
      _ => image::Rgba([40, 80, 120, 255]),
    });
    let d = decode(&png(&img), MAX_TEXTURE_SIDE, true).unwrap();
    // half of full red in linear light is sRGB 188
    assert_eq!(d.levels[0].get_pixel(0, 0).0, [188, 93, 0, 128]);
    assert_eq!(d.levels[0].get_pixel(1, 0).0, [40, 80, 120, 255]);
    // one level at a time gives the same pyramid as converting a whole linear one
    let lin = image::imageops::thumbnail(&to_linear(&img), 3, 2);
    let whole: Vec<RgbaImage> = mips(lin).iter().map(to_srgb).collect();
    assert_eq!(*decode(&png(&img), 3, true).unwrap().levels, whole);
  }

  #[test]
  fn tier_side_selection_rounds_up_and_clamps() {
    assert_eq!(tier_side_for(1.0, MAX_TEXTURE_SIDE), 256);
    assert_eq!(tier_side_for(256.0, MAX_TEXTURE_SIDE), 256);
    assert_eq!(tier_side_for(256.5, MAX_TEXTURE_SIDE), 512);
    assert_eq!(tier_side_for(1500.0, MAX_TEXTURE_SIDE), 2048);
    assert_eq!(tier_side_for(9000.0, MAX_TEXTURE_SIDE), 4096);
    assert_eq!(tier_side_for(1500.0, 1800), 1800);
    assert_eq!(tier_side_for(100.0, 192), 192);
    assert_eq!(tier_side_for(f32::NAN, 0), 1);
  }

  #[test]
  fn image_cpu_cache_evicts_to_budget() {
    let decoded = |side: u32| Decoded {
      source_size: (side, side),
      levels: Arc::new(vec![RgbaImage::new(side, side)]),
      opaque: false,
    };
    let key = |n: u8| ImageKey {
      hash: oxnote_core::ContentHash([n; 32]),
      max_side: 256,
    };
    // 4 KiB each
    let mut cache = ImageCpuCache::new(10 * 1024);
    cache.insert(key(1), Some(decoded(32)));
    cache.insert(key(2), Some(decoded(32)));
    assert!(cache.get(&key(1)).is_some(), "touched: now the most recent");
    cache.insert(key(3), Some(decoded(32)));
    assert!(cache.bytes() <= 10 * 1024);
    assert!(cache.get(&key(2)).is_none(), "least recently used goes first");
    assert!(cache.get(&key(1)).is_some() && cache.get(&key(3)).is_some());
    cache.insert(key(4), None);
    assert!(
      matches!(cache.get(&key(4)), Some(None)),
      "a failed decode is remembered"
    );
    cache.insert(key(5), Some(decoded(64)));
    assert!(
      cache.get(&key(5)).is_some(),
      "the most recent stays, even over the budget"
    );
    assert!(cache.get(&key(1)).is_none() && cache.get(&key(3)).is_none(), "alone");
    cache.insert(key(6), Some(decoded(32)));
    assert!(cache.get(&key(5)).is_none() && cache.bytes() <= 10 * 1024);
  }

  #[test]
  fn large_decodes_run_two_at_a_time() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let (now, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
    std::thread::scope(|s| {
      for _ in 0..6 {
        s.spawn(|| {
          let _slot = LargeDecode::begin(LARGE_DECODE_PIXELS + 1);
          let n = now.fetch_add(1, Ordering::SeqCst) + 1;
          most.fetch_max(n, Ordering::SeqCst);
          std::thread::sleep(std::time::Duration::from_millis(20));
          now.fetch_sub(1, Ordering::SeqCst);
        });
      }
    });
    assert_eq!(most.load(Ordering::SeqCst), LARGE_DECODES);
  }
}
