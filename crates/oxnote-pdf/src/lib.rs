//! PDF pages for oxnote: open a PDF from bytes, read page count and sizes, render pages or page regions to RGBA on
//! the CPU, extract page text, compute page signatures and align two versions of a document for a replace.
//! The PDF is never rewritten. Design: `docs/superpowers/specs/2026-12-04-m5-pdf-design.md`.
#![cfg_attr(
  not(test),
  deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)
)]

pub mod align;
mod hayro_backend;
mod lines;
mod open_files;
pub mod signature;
#[doc(hidden)]
pub mod testpdf;
mod text;

use oxnote_core::{Rect, Size};

pub use align::{Applied, PlanEntry, ReplacePlan, align};
pub use hayro_backend::Hayro;
pub use lines::{GLYPH_BREAK, GLYPH_WORD, PageLines, TextLine, glyph_flags, join_words};
pub use open_files::{DEFAULT_PDF_FILE_BUDGET, MAX_OPEN_PDFS, OpenFiles};
pub use signature::{PageSignature, signature, signatures, similarity};

/// Largest bitmap side and pixel count a render may produce.
pub const MAX_SIDE_PX: u32 = 16384;
pub const MAX_PIXELS: u64 = 64 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PdfError {
  #[error("not a readable PDF file")]
  Invalid,
  #[error("the PDF is encrypted")]
  Encrypted,
  #[error("page {index} does not exist (the PDF has {count} page{})", if *.count == 1 { "" } else { "s" })]
  NoSuchPage { index: u32, count: u32 },
  #[error("page {index} has no usable size")]
  BadPageSize { index: u32 },
  #[error("a {width} x {height} px bitmap is too large")]
  TooLarge { width: u64, height: u64 },
  #[error("invalid render request: {0}")]
  BadRequest(&'static str),
  #[error("the PDF library failed on this file: {0}")]
  Panicked(String),
}

/// What to render: `region` (page points, y down, origin at the top left of the visible page) at `scale` pixels per
/// point, on `background` (straight RGBA). Without a region the whole page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RenderRequest {
  pub scale: f32,
  pub region: Option<Rect>,
  pub background: [u8; 4],
}

impl RenderRequest {
  pub fn page(scale: f32) -> Self {
    Self {
      scale,
      region: None,
      background: [255, 255, 255, 255],
    }
  }
}

/// Premultiplied RGBA8, rows top to bottom, tightly packed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bitmap {
  pub width: u32,
  pub height: u32,
  pub rgba: Vec<u8>,
}

pub type RenderResult = Result<Bitmap, PdfError>;

/// A PDF library. hayro ([`Hayro`]) is the only one; a pdfium backend could implement this on desktop later.
pub trait PdfBackend: Send + Sync {
  fn open(&self, bytes: Vec<u8>) -> Result<Box<dyn PdfFile>, PdfError>;
}

/// An open PDF. `Send + Sync`: hosts open it once and render from worker threads.
pub trait PdfFile: Send + Sync {
  fn page_count(&self) -> u32;
  /// Visible page size in points, after the crop box and rotation.
  fn page_size(&self, index: u32) -> Result<Size, PdfError>;
  fn render(&self, index: u32, request: &RenderRequest) -> Result<Bitmap, PdfError>;
  /// The page's text in reading order of the content stream, words separated by spaces, lines by `\n`.
  fn text(&self, index: u32) -> Result<String, PdfError>;
  /// The page's horizontal text lines as boxes in page points, for snapping to them.
  fn lines(&self, index: u32) -> Result<PageLines, PdfError>;
  /// Hash of the decoded content stream (0 when the page has none). Changes on every recompile of a LaTeX PDF, so
  /// only an exact-match shortcut.
  fn content_hash(&self, index: u32) -> Result<u64, PdfError>;
  /// Several renders sharing font and glyph caches (about 1.5 ms less per page than single calls with hayro), e.g. the
  /// tiles of one page or a run of thumbnails.
  fn render_batch(&self, jobs: &[(u32, RenderRequest)]) -> Vec<Result<Bitmap, PdfError>> {
    jobs.iter().map(|(i, r)| self.render(*i, r)).collect()
  }
  /// Renders what `next` hands out until it has nothing more, passing each result to `done`: a worker's run on one
  /// file, sharing font and glyph caches (about a third of the time of single calls with hayro).
  fn render_each(&self, next: &mut dyn FnMut() -> Option<(u32, RenderRequest)>, done: &mut dyn FnMut(RenderResult)) {
    while let Some((index, request)) = next() {
      done(self.render(index, &request));
    }
  }
  /// Text of several pages sharing font caches.
  fn text_batch(&self, pages: std::ops::Range<u32>) -> Vec<Result<String, PdfError>> {
    pages.map(|i| self.text(i)).collect()
  }
}

/// Opens `bytes` with the default backend.
pub fn open(bytes: Vec<u8>) -> Result<Box<dyn PdfFile>, PdfError> {
  Hayro.open(bytes)
}

/// Runs `f`, turning a panic into [`PdfError::Panicked`] on targets that unwind (not wasm32, which aborts).
pub(crate) fn guarded<T>(f: impl FnOnce() -> Result<T, PdfError>) -> Result<T, PdfError> {
  match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
    Ok(r) => r,
    Err(e) => {
      let msg = e
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| e.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "panic".to_string());
      Err(PdfError::Panicked(msg))
    }
  }
}

/// 64-bit FNV-1a: stable across platforms and versions, for signatures.
pub(crate) fn fnv1a(bytes: &[u8]) -> u64 {
  let mut h: u64 = 0xcbf2_9ce4_8422_2325;
  for b in bytes {
    h ^= u64::from(*b);
    h = h.wrapping_mul(0x0000_0100_0000_01b3);
  }
  h
}
