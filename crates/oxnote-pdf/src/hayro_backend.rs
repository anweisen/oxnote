use hayro::hayro_interpret::hayro_syntax::page::Page;
use hayro::hayro_interpret::hayro_syntax::{LoadPdfError, Pdf};
use hayro::hayro_interpret::util::TransformExt;
use hayro::hayro_interpret::{InterpreterCache, InterpreterSettings};
use hayro::kurbo::Affine;
use hayro::vello_cpu::color::AlphaColor;
use hayro::vello_cpu::{Pixmap, RasterizerSettings, RenderContext, Resources, TargetInit};
use hayro::{RenderCache, RenderSettings, render_into};
use oxnote_core::{Rect, Size};

use crate::{
  Bitmap, MAX_PIXELS, MAX_SIDE_PX, PageLines, PdfBackend, PdfError, PdfFile, RenderRequest, RenderResult, fnv1a,
  guarded, text,
};

/// The pure-Rust hayro renderer (`MIT OR Apache-2.0`, builds for wasm32).
#[derive(Clone, Copy, Debug, Default)]
pub struct Hayro;

impl PdfBackend for Hayro {
  fn open(&self, bytes: Vec<u8>) -> Result<Box<dyn PdfFile>, PdfError> {
    guarded(|| {
      let pdf = Pdf::new(bytes).map_err(|e| match e {
        LoadPdfError::Decryption(_) => PdfError::Encrypted,
        _ => PdfError::Invalid,
      })?;
      let count = u32::try_from(pdf.pages().len()).map_err(|_| PdfError::Invalid)?;
      Ok(Box::new(HayroFile { pdf, count }) as Box<dyn PdfFile>)
    })
  }
}

/// Renders that share one font and glyph cache in [`PdfFile::render_each`].
const RENDERS_PER_CACHE: usize = 256;

struct HayroFile {
  pdf: Pdf,
  count: u32,
}

impl HayroFile {
  fn page(&self, index: u32) -> Result<&Page<'_>, PdfError> {
    self.pdf.pages().get(index as usize).ok_or(PdfError::NoSuchPage {
      index,
      count: self.count,
    })
  }
}

/// The visible page size; a box that gives no finite, positive size (e.g. a huge `MediaBox` number) is an error.
fn size_of(page: &Page<'_>, index: u32) -> Result<Size, PdfError> {
  let (w, h) = page.render_dimensions();
  if w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0 {
    Ok(Size::new(w, h))
  } else {
    Err(PdfError::BadPageSize { index })
  }
}

impl PdfFile for HayroFile {
  fn page_count(&self) -> u32 {
    self.count
  }

  fn page_size(&self, index: u32) -> Result<Size, PdfError> {
    guarded(|| size_of(self.page(index)?, index))
  }

  fn render(&self, index: u32, request: &RenderRequest) -> Result<Bitmap, PdfError> {
    self
      .render_batch(&[(index, *request)])
      .pop()
      .unwrap_or(Err(PdfError::Invalid))
  }

  fn render_batch(&self, jobs: &[(u32, RenderRequest)]) -> Vec<Result<Bitmap, PdfError>> {
    let cache = RenderCache::new();
    jobs
      .iter()
      .map(|(index, request)| guarded(|| self.render_with(&cache, *index, request)))
      .collect()
  }

  fn render_each(&self, next: &mut dyn FnMut() -> Option<(u32, RenderRequest)>, done: &mut dyn FnMut(RenderResult)) {
    let mut cache = RenderCache::new();
    let mut used = 0;
    while let Some((index, request)) = next() {
      let result = guarded(|| self.render_with(&cache, index, &request));
      used += 1;
      // hayro never frees what it cached, and a panic may have left it half filled
      if used == RENDERS_PER_CACHE || matches!(result, Err(PdfError::Panicked(_))) {
        cache = RenderCache::new();
        used = 0;
      }
      done(result);
    }
  }

  fn text(&self, index: u32) -> Result<String, PdfError> {
    let cache = InterpreterCache::new();
    guarded(|| Ok(text::page_text(self.page(index)?, &cache)))
  }

  fn text_batch(&self, pages: std::ops::Range<u32>) -> Vec<Result<String, PdfError>> {
    let cache = InterpreterCache::new();
    pages
      .map(|i| guarded(|| Ok(text::page_text(self.page(i)?, &cache))))
      .collect()
  }

  fn lines(&self, index: u32) -> Result<PageLines, PdfError> {
    let cache = InterpreterCache::new();
    guarded(|| {
      let page = self.page(index)?;
      Ok(text::page_lines(page, size_of(page, index)?, &cache))
    })
  }

  fn content_hash(&self, index: u32) -> Result<u64, PdfError> {
    guarded(|| Ok(self.page(index)?.page_stream().map_or(0, fnv1a)))
  }
}

impl HayroFile {
  fn render_with<'a>(
    &'a self,
    cache: &RenderCache<'a>,
    index: u32,
    request: &RenderRequest,
  ) -> Result<Bitmap, PdfError> {
    let page = self.page(index)?;
    let scale = request.scale;
    if !(scale.is_finite() && scale > 0.0) {
      return Err(PdfError::BadRequest("scale must be positive"));
    }
    let size = size_of(page, index)?;
    let region = request.region.unwrap_or(Rect::new(0.0, 0.0, size.width, size.height));
    let r = region;
    if ![r.origin.x, r.origin.y, r.size.width, r.size.height]
      .iter()
      .all(|v| v.is_finite())
      || r.size.width <= 0.0
      || r.size.height <= 0.0
    {
      return Err(PdfError::BadRequest("region must be finite and not empty"));
    }
    let width = (f64::from(r.size.width) * f64::from(scale)).ceil().max(1.0);
    let height = (f64::from(r.size.height) * f64::from(scale)).ceil().max(1.0);
    let too_large = PdfError::TooLarge {
      width: width.min(u64::MAX as f64) as u64,
      height: height.min(u64::MAX as f64) as u64,
    };
    if width > f64::from(MAX_SIDE_PX) || height > f64::from(MAX_SIDE_PX) || width * height > MAX_PIXELS as f64 {
      return Err(too_large);
    }
    let (width, height) = (width as u16, height as u16);
    let transform = Affine::scale(f64::from(scale))
      * Affine::translate((-f64::from(r.origin.x), -f64::from(r.origin.y)))
      * page.initial_transform(true).to_kurbo();
    let mut ctx = RenderContext::new(width, height);
    render_into(
      page,
      cache,
      &InterpreterSettings::default(),
      &RenderSettings::default(),
      &mut ctx,
      transform,
    );
    ctx.flush();
    let mut pixmap = Pixmap::new(width, height);
    let [cr, cg, cb, ca] = request.background;
    ctx.render_with(
      &mut pixmap,
      &mut Resources::default(),
      RasterizerSettings {
        target_init: TargetInit::Clear(AlphaColor::from_rgba8(cr, cg, cb, ca)),
        ..Default::default()
      },
    );
    Ok(Bitmap {
      width: u32::from(width),
      height: u32::from(height),
      rgba: pixmap.data_as_u8_slice().to_vec(),
    })
  }
}
