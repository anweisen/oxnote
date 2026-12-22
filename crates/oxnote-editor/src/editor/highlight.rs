//! Highlighter strokes on PDF text (M18-2): the text lines of the pages in view, which the host reads off the UI
//! thread, and the strokes that replace one drawn along them.

use std::collections::{HashMap, HashSet};

use oxnote_core::{AssetId, BlockContent, BlockId, InkPoint, PdfPageRef, Rect, Stroke, StrokeId};
use oxnote_pdf::PageLines;
use oxnote_store::Storage;

use super::{Editor, EditorError, Tool};
use crate::hold::Finished;
use crate::textline;

/// Memory for text lines, enough for [`MAX_PAGES_IN_VIEW`] pages with the most glyphs a page can have lines for.
const BUDGET: usize = 4 * 1024 * 1024;
/// With more PDF pages in view their text is too small to mark, and no lines are asked for.
const MAX_PAGES_IN_VIEW: usize = 16;

/// Text lines by PDF asset and page index. Assets never change, so what is here never gets stale: a replaced PDF has
/// another asset, and the pages of the old one go as the least recently used.
#[derive(Default)]
pub(super) struct LineCache {
  pages: HashMap<(AssetId, u32), (PageLines, u64)>,
  bytes: usize,
  /// Asked of the host and not answered.
  asked: HashSet<(AssetId, u32)>,
  clock: u64,
}

impl LineCache {
  fn insert(&mut self, key: (AssetId, u32), lines: PageLines) {
    self.asked.remove(&key);
    self.clock += 1;
    self.bytes += lines.bytes();
    if let Some((old, _)) = self.pages.insert(key, (lines, self.clock)) {
      self.bytes -= old.bytes();
    }
    while self.bytes > BUDGET && self.pages.len() > 1 {
      let Some(oldest) = self.pages.iter().min_by_key(|(_, (_, used))| *used).map(|(k, _)| *k) else {
        break;
      };
      if let Some((old, _)) = self.pages.remove(&oldest) {
        self.bytes -= old.bytes();
      }
    }
  }
}

impl<S: Storage, C: Storage> Editor<S, C> {
  /// PDF pages (asset, page index) in `visible` (page points) whose text lines a highlighter stroke would need and
  /// that are not here: the host reads them with [`oxnote_pdf::PdfFile::lines`] off the UI thread and answers each
  /// once, with [`Editor::set_pdf_lines`] or [`Editor::pdf_lines_later`]. Empty for the other tools. Until a page's
  /// lines are here, strokes on it stay as drawn.
  pub fn pdf_lines_wanted(&mut self, visible: Rect) -> Result<Vec<(AssetId, u32)>, EditorError> {
    if self.tool != Tool::Highlighter || self.is_read_only() || self.page.is_none() {
      return Ok(Vec::new());
    }
    let mut keys = Vec::new();
    for id in self.cache()?.order.clone() {
      let Some(BlockContent::PdfPage(c)) = self.loaded(id).map(|b| &b.block.content) else {
        continue;
      };
      let page = c.page;
      let Some(r) = self.block_rect(id)? else { continue };
      let seen = r.origin.x < visible.right()
        && r.right() > visible.origin.x
        && r.origin.y < visible.bottom()
        && r.bottom() > visible.origin.y;
      if let Some(key) = seen.then(|| self.pdf_source(page)).flatten()
        && !keys.contains(&key)
      {
        if keys.len() == MAX_PAGES_IN_VIEW {
          return Ok(Vec::new());
        }
        keys.push(key);
      }
    }
    let cache = &mut self.lines;
    cache.clock += 1;
    keys.retain(|k| match cache.pages.get_mut(k) {
      Some((_, used)) => {
        *used = cache.clock;
        false
      }
      None => cache.asked.insert(*k),
    });
    Ok(keys)
  }

  /// The text lines of page `index` of PDF `asset`; empty ones for a page that cannot be read.
  pub fn set_pdf_lines(&mut self, asset: AssetId, index: u32, lines: PageLines) {
    self.lines.insert((asset, index), lines);
  }

  /// The PDF cannot be read now (not synced yet): the page is asked for again.
  pub fn pdf_lines_later(&mut self, asset: AssetId, index: u32) {
    self.lines.asked.remove(&(asset, index));
  }

  /// What was asked for and not answered is lost: it is asked for again.
  pub fn pdf_lines_lost(&mut self) {
    self.lines.asked.clear();
  }

  /// Bytes the text lines take.
  pub fn pdf_lines_bytes(&self) -> usize {
    self.lines.bytes
  }

  /// The asset and page index a PDF page is shown from.
  fn pdf_source(&self, page: PdfPageRef) -> Option<(AssetId, u32)> {
    let doc = self.document(page.document)?;
    Some((doc.asset, doc.page(page.page)?.source_index))
  }

  /// The strokes that replace `stroke` on PDF page `page` shown by `block`, the first with its id; empty if it stays.
  pub(super) fn text_marks(
    &mut self,
    block: BlockId,
    page: PdfPageRef,
    stroke: &Finished,
  ) -> Result<Vec<Stroke>, EditorError> {
    let drawn = &stroke.drawn;
    let Some(rect) = self.block_rect(block)? else {
      return Ok(Vec::new());
    };
    let Some((lines, _)) = self.pdf_source(page).and_then(|key| self.lines.pages.get(&key)) else {
      return Ok(Vec::new());
    };
    // the canvas shows a page scaled by its width
    let scale = rect.size.width / lines.size.width;
    if !(scale.is_finite() && scale > 0.0) {
      return Ok(Vec::new());
    }
    let path: Vec<[f32; 2]> = (stroke.path.iter())
      .map(|[x, y]| [(x - rect.origin.x) / scale, (y - rect.origin.y) / scale])
      .collect();
    let mut widths: Vec<f32> = (0..drawn.points.len()).map(|i| drawn.points.factor_at(i)).collect();
    widths.sort_by(f32::total_cmp);
    let width = drawn.width * widths.get(widths.len() / 2).copied().unwrap_or(1.0) / scale;
    let marks = textline::marks(&path, width, lines);
    Ok(
      (marks.iter().enumerate())
        .map(|(i, m)| {
          let on_page = Rect::new(
            rect.origin.x + m.origin.x * scale,
            rect.origin.y + m.origin.y * scale,
            m.size.width * scale,
            m.size.height * scale,
          );
          let id = if i == 0 { drawn.id } else { StrokeId::new() };
          filling(on_page, drawn, id)
        })
        .collect(),
    )
  }
}

/// A stroke like `drawn` that fills `r`. Strokes end in half discs, so it runs from the middle of one to the middle of
/// the other, along the longer side.
fn filling(r: Rect, drawn: &Stroke, id: StrokeId) -> Stroke {
  let width = r.size.width.min(r.size.height);
  let h = 0.5 * width;
  let (cx, cy) = (r.origin.x + 0.5 * r.size.width, r.origin.y + 0.5 * r.size.height);
  let points = match r.size.width >= r.size.height {
    true => [InkPoint::new(r.origin.x + h, cy), InkPoint::new(r.right() - h, cy)],
    false => [InkPoint::new(cx, r.origin.y + h), InkPoint::new(cx, r.bottom() - h)],
  };
  Stroke {
    id,
    tool: drawn.tool,
    color: drawn.color,
    width,
    fit_to_curve: false,
    points: points.to_vec().into(),
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use oxnote_core::Size;
  use oxnote_pdf::TextLine;

  #[test]
  fn text_lines_stay_within_their_budget() {
    let page = |glyphs: usize| PageLines {
      size: Size::new(595.0, 842.0),
      lines: vec![TextLine {
        baseline: 1.0,
        ascent: 1.0,
        descent: 1.0,
        glyphs: vec![[0.0, 1.0]; glyphs].into(),
      }],
    };
    let asset = AssetId::new();
    let mut c = LineCache::default();
    // every page in view can have the most glyphs a page gets lines for
    for i in 0..MAX_PAGES_IN_VIEW as u32 {
      c.insert((asset, i), page(30_000));
    }
    assert_eq!(c.pages.len(), MAX_PAGES_IN_VIEW);
    for i in 0..100 {
      c.insert((asset, 100 + i), page(30_000));
      assert!(c.bytes <= BUDGET);
    }
    assert!(!c.pages.contains_key(&(asset, 0)) && c.pages.contains_key(&(asset, 199)));
    // the same page again counts once
    let before = c.bytes;
    c.insert((asset, 199), page(30_000));
    assert_eq!(c.bytes, before);
    c.insert((asset, 500), page(1_000_000));
    assert_eq!(c.pages.len(), 1, "the newest stays whatever its size");
  }
}
