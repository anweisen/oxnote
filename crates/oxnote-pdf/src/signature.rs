//! Per-page signatures for matching the pages of two versions of a PDF (research: `docs/research/pdf-rendering.md`,
//! "Page matching"). Text bigrams are the robust signal; the rendered-thumbnail hash covers pages with little text;
//! the content-stream hash is only an exact-match shortcut.

use oxnote_core::Size;

use crate::{PdfError, PdfFile, RenderRequest, fnv1a};

/// Pages with fewer words than this also compare by their thumbnail hash.
pub const FEW_WORDS: u32 = 20;
/// Width in pixels of the thumbnail the dHash is computed from.
const THUMB_PX: f32 = 72.0;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PageSignature {
  /// Visible page size in points.
  pub size: Size,
  pub words: u32,
  /// Sorted, deduplicated FNV-1a hashes of consecutive word pairs (the single word on a one-word page).
  pub shingles: Vec<u64>,
  pub content_hash: u64,
  /// 64-bit difference hash of a 9 x 8 greyscale thumbnail.
  pub dhash: u64,
}

impl PageSignature {
  /// A signature from page text, without a render (thumbnail hash 0).
  pub fn from_text(size: Size, text: &str, content_hash: u64) -> Self {
    let words = normalized_words(text);
    let mut shingles: Vec<u64> = match words.as_slice() {
      [] => Vec::new(),
      [one] => vec![fnv1a(one.as_bytes())],
      _ => words
        .windows(2)
        .filter_map(|w| match w {
          [first, second] => {
            let mut b = Vec::with_capacity(first.len() + second.len() + 1);
            b.extend_from_slice(first.as_bytes());
            b.push(0);
            b.extend_from_slice(second.as_bytes());
            Some(fnv1a(&b))
          }
          _ => None,
        })
        .collect(),
    };
    shingles.sort_unstable();
    shingles.dedup();
    Self {
      size,
      words: words.len() as u32,
      shingles,
      content_hash,
      dhash: 0,
    }
  }
}

/// Lower-cased words of letters and digits; punctuation splits words, so hyphenation and quotes do not matter.
fn normalized_words(text: &str) -> Vec<String> {
  text
    .split(|c: char| !c.is_alphanumeric())
    .filter(|w| !w.is_empty())
    .map(str::to_lowercase)
    .collect()
}

/// The signature of one page. A page hayro cannot interpret gets what could be read (size, maybe nothing else).
pub fn signature(file: &dyn PdfFile, index: u32) -> Result<PageSignature, PdfError> {
  let size = file.page_size(index)?;
  let text = file.text(index).unwrap_or_default();
  let mut sig = PageSignature::from_text(size, &text, file.content_hash(index).unwrap_or(0));
  sig.dhash = thumbnail_hash(file, index, size).unwrap_or(0);
  Ok(sig)
}

/// Signatures of every page in order (batched, so font caches are shared). A page that cannot be read gets what
/// could be read, at worst an empty signature.
pub fn signatures(file: &dyn PdfFile) -> Vec<PageSignature> {
  const CHUNK: u32 = 32;
  let n = file.page_count();
  let mut out = Vec::with_capacity(n as usize);
  for start in (0..n).step_by(CHUNK as usize) {
    let range = start..(start + CHUNK).min(n);
    let texts = file.text_batch(range.clone());
    let sizes: Vec<Size> = range.clone().map(|i| file.page_size(i).unwrap_or_default()).collect();
    let jobs: Vec<(u32, RenderRequest)> = range
      .clone()
      .zip(&sizes)
      .map(|(i, s)| (i, RenderRequest::page(THUMB_PX / s.width.max(s.height).max(1.0))))
      .collect();
    let thumbs = file.render_batch(&jobs);
    for (k, (i, size)) in range.zip(&sizes).enumerate() {
      let text = texts.get(k).and_then(|t| t.as_ref().ok()).map_or("", String::as_str);
      let mut sig = PageSignature::from_text(*size, text, file.content_hash(i).unwrap_or(0));
      if let Some(Ok(b)) = thumbs.get(k) {
        sig.dhash = dhash(&b.rgba, b.width as usize, b.height as usize);
      }
      out.push(sig);
    }
  }
  out
}

fn thumbnail_hash(file: &dyn PdfFile, index: u32, size: Size) -> Result<u64, PdfError> {
  if !(size.width > 0.0 && size.height > 0.0) {
    return Ok(0);
  }
  let scale = THUMB_PX / size.width.max(size.height);
  let bmp = file.render(index, &RenderRequest::page(scale))?;
  Ok(dhash(&bmp.rgba, bmp.width as usize, bmp.height as usize))
}

/// dHash: area-average to 9 x 8 grey cells, one bit per horizontal neighbour pair (left brighter than right).
pub fn dhash(rgba: &[u8], width: usize, height: usize) -> u64 {
  if width == 0 || height == 0 || rgba.len() < width * height * 4 {
    return 0;
  }
  let mut cells = [[0f64; 9]; 8];
  for (cy, row) in cells.iter_mut().enumerate() {
    let (y0, y1) = (
      cy * height / 8,
      ((cy + 1) * height / 8).max(cy * height / 8 + 1).min(height),
    );
    for (cx, cell) in row.iter_mut().enumerate() {
      let (x0, x1) = (
        cx * width / 9,
        ((cx + 1) * width / 9).max(cx * width / 9 + 1).min(width),
      );
      let (mut sum, mut n) = (0.0, 0.0);
      for y in y0..y1 {
        for x in x0..x1 {
          let at = (y * width + x) * 4;
          if let Some(&[r, g, b, _]) = rgba.get(at..at + 4) {
            sum += 0.299 * f64::from(r) + 0.587 * f64::from(g) + 0.114 * f64::from(b);
            n += 1.0;
          }
        }
      }
      *cell = if n > 0.0 { sum / n } else { 0.0 };
    }
  }
  let mut h = 0u64;
  for row in &cells {
    for pair in row.windows(2) {
      if let &[left, right] = pair {
        h = (h << 1) | u64::from(left > right + 1.0);
      }
    }
  }
  h
}

/// Jaccard index of two sorted, deduplicated sets.
pub fn jaccard(a: &[u64], b: &[u64]) -> f32 {
  if a.is_empty() && b.is_empty() {
    return 0.0;
  }
  let (mut i, mut j, mut common) = (0, 0, 0usize);
  while let (Some(x), Some(y)) = (a.get(i), b.get(j)) {
    match x.cmp(y) {
      std::cmp::Ordering::Less => i += 1,
      std::cmp::Ordering::Greater => j += 1,
      std::cmp::Ordering::Equal => {
        common += 1;
        i += 1;
        j += 1;
      }
    }
  }
  common as f32 / (a.len() + b.len() - common) as f32
}

/// How alike two pages are, 0 to 1. See the spec for the rule.
pub fn similarity(a: &PageSignature, b: &PageSignature) -> f32 {
  let same_size = (a.size.width - b.size.width).abs() <= 2.0 && (a.size.height - b.size.height).abs() <= 2.0;
  if a.content_hash != 0 && a.content_hash == b.content_hash && same_size {
    return 1.0;
  }
  let text = jaccard(&a.shingles, &b.shingles);
  let image = 1.0 - (a.dhash ^ b.dhash).count_ones() as f32 / 64.0;
  let s = match (a.words.min(b.words) < FEW_WORDS, a.words > 0 && b.words > 0) {
    (false, _) => text,
    (true, true) => (text + image) / 2.0,
    (true, false) if a.words.max(b.words) < FEW_WORDS => image,
    (true, false) => 0.0,
  };
  if same_size { s } else { s * 0.8 }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn dhash_of_a_short_or_tiny_bitmap() {
    assert_eq!(dhash(&[255; 15], 2, 2), 0);
    assert_eq!(dhash(&[], 0, 5), 0);
    assert_eq!(dhash(&[255, 255, 255, 255], 1, 1), 0);
    let ramp: Vec<u8> = (0..20u8).flat_map(|x| [255 - x * 12; 4]).collect();
    assert_eq!(dhash(&ramp, 20, 1), u64::MAX);
  }

  #[test]
  fn shingles_ignore_case_and_punctuation() {
    let size = Size::new(100.0, 100.0);
    let a = PageSignature::from_text(size, "Hello, World! Hello world.", 1);
    let b = PageSignature::from_text(size, "hello world hello WORLD", 2);
    assert_eq!(a.shingles, b.shingles);
    assert_eq!(a.words, 4);
    assert_eq!(similarity(&a, &b), (1.0 + 1.0) / 2.0);
  }

  #[test]
  fn jaccard_counts_common() {
    assert_eq!(jaccard(&[1, 2, 3], &[2, 3, 4]), 0.5);
    assert_eq!(jaccard(&[], &[]), 0.0);
    assert_eq!(jaccard(&[1], &[]), 0.0);
  }

  #[test]
  fn many_words_use_text_only() {
    let size = Size::new(100.0, 100.0);
    let words: Vec<String> = (0..40).map(|i| format!("w{i}")).collect();
    let mut a = PageSignature::from_text(size, &words.join(" "), 0);
    let mut b = a.clone();
    a.dhash = 0;
    b.dhash = u64::MAX;
    assert_eq!(similarity(&a, &b), 1.0);
    b.size = Size::new(200.0, 100.0);
    assert_eq!(similarity(&a, &b), 0.8);
  }

  #[test]
  fn dhash_of_gradient() {
    let (w, h) = (18, 8);
    let mut px = Vec::new();
    for _ in 0..h {
      for x in 0..w {
        let v = 255 - (x * 14) as u8;
        px.extend_from_slice(&[v, v, v, 255]);
      }
    }
    assert_eq!(dhash(&px, w, h), u64::MAX);
    assert_eq!(dhash(&[255; 4 * 9 * 8], 9, 8), 0);
    assert_eq!(dhash(&[], 0, 0), 0);
  }
}
