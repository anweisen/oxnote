//! Block placement on a page: anchors resolved to page coordinates, and estimated bounds when the host has not
//! reported the laid-out ones.

use std::collections::HashMap;

use oxnote_core::{Anchor, Block, BlockContent, BlockId, PdfPageRef, Point, Rect, Stroke, TextItem};

/// Page origin of every block: its position plus the origin of what it is anchored to (as the canvas resolves it). Also
/// the block that an anchor to a PDF page means.
pub fn origins(blocks: &[&Block]) -> (HashMap<BlockId, Point>, HashMap<PdfPageRef, BlockId>) {
  let on_blocks = blocks.iter().any(|b| matches!(b.anchor, Some(Anchor::Block { .. })));
  let targets = if on_blocks { blocks } else { &[] };
  let by_id: HashMap<BlockId, &Block> = targets.iter().map(|b| (b.id, *b)).collect();
  let mut pdf_pages: HashMap<PdfPageRef, &Block> = HashMap::new();
  for &b in blocks {
    if let BlockContent::PdfPage(p) = &b.content {
      pdf_pages.entry(p.page).or_insert(b);
    }
  }
  let mut out = HashMap::with_capacity(blocks.len());
  for b in blocks {
    resolve(b, &by_id, &pdf_pages, &mut out, 0);
  }
  (out, pdf_pages.into_iter().map(|(page, b)| (page, b.id)).collect())
}

fn resolve(
  block: &Block,
  by_id: &HashMap<BlockId, &Block>,
  pdf_pages: &HashMap<PdfPageRef, &Block>,
  out: &mut HashMap<BlockId, Point>,
  depth: usize,
) -> Point {
  if let Some(p) = out.get(&block.id) {
    return *p;
  }
  let target = match block.anchor {
    _ if depth > 32 => None,
    None => None,
    Some(Anchor::Block { block: id }) => by_id.get(&id).copied().filter(|b| b.id != block.id),
    Some(Anchor::PdfPage { page: r }) => pdf_pages.get(&r).copied().filter(|b| b.id != block.id),
  };
  let base = target.map_or(Point::ZERO, |t| resolve(t, by_id, pdf_pages, out, depth + 1));
  let p = Point::new(base.x + block.position.x, base.y + block.position.y);
  out.insert(block.id, p);
  p
}

/// Rough bounds of a block at `origin`, for hit testing until the host reports real ones.
pub fn estimate(block: &Block, origin: Point) -> Rect {
  let at = |w: f32, h: f32| Rect::new(origin.x, origin.y, w.max(1.0), h.max(1.0));
  match &block.content {
    BlockContent::Ink(ink) => match ink.bounds() {
      Some(r) => {
        let m = ink.strokes.iter().map(oxnote_ink::max_radius).fold(0.0, f32::max);
        Rect::new(
          r.origin.x + origin.x - m,
          r.origin.y + origin.y - m,
          r.size.width + 2.0 * m,
          r.size.height + 2.0 * m,
        )
      }
      None => at(0.0, 0.0),
    },
    BlockContent::Image(i) => {
      let s = i.size.or(block.size);
      at(s.map_or(100.0, |s| s.width), s.map_or(100.0, |s| s.height))
    }
    BlockContent::Text(t) => {
      let (mut lines, mut chars) = (0usize, 0usize);
      t.walk(&mut |item| {
        if let TextItem::Paragraph(p) = item {
          lines += 1;
          chars = chars.max(p.plain_text().chars().count());
        }
      });
      let width = block.size.map_or(chars as f32 * 6.5 + 8.0, |s| s.width).max(20.0);
      at(width, lines.max(1) as f32 * 17.0)
    }
    BlockContent::File(_) => at(160.0, 24.0),
    BlockContent::PdfPage(p) => {
      let s = p.size.or(block.size);
      at(s.map_or(612.0, |s| s.width), s.map_or(792.0, |s| s.height))
    }
  }
}

/// What `stroke` paints: its bounds and half its width around them.
pub fn painted(stroke: &Stroke) -> Option<Rect> {
  let (r, m) = (stroke.bounds()?, oxnote_ink::max_radius(stroke));
  Some(Rect::new(
    r.origin.x - m,
    r.origin.y - m,
    r.size.width + 2.0 * m,
    r.size.height + 2.0 * m,
  ))
}

/// Whether a block hides ink below it: pictures, PDF pages, and text boxes with a picture (the whole box, where in it
/// the picture is only the host knows).
pub fn hides_ink(content: &BlockContent) -> bool {
  match content {
    BlockContent::Image(_) | BlockContent::PdfPage(_) => true,
    BlockContent::Text(t) => {
      let mut found = false;
      t.walk(&mut |item| found |= matches!(item, TextItem::Image(_)));
      found
    }
    BlockContent::Ink(_) | BlockContent::File(_) => false,
  }
}

pub fn overlap(a: &Rect, b: &Rect) -> bool {
  a.origin.x <= b.right() && b.origin.x <= a.right() && a.origin.y <= b.bottom() && b.origin.y <= a.bottom()
}

pub fn contains(r: &Rect, p: Point) -> bool {
  p.x >= r.origin.x && p.x <= r.right() && p.y >= r.origin.y && p.y <= r.bottom()
}

/// Whether the lasso touching at `p` picks up the selection, which has these bounds, instead of drawing a line.
pub fn picks_up(selection: Option<Rect>, p: Point) -> bool {
  selection.is_some_and(|r| contains(&r, p))
}

#[cfg(test)]
mod tests {
  use oxnote_core::{InkContent, InkPoint, InkTool, StrokeId};

  use super::*;

  #[test]
  fn ink_estimate_covers_hard_pressure() {
    let stroke = Stroke {
      id: StrokeId::new(),
      tool: InkTool::Pen,
      color: oxnote_core::Color::BLACK,
      width: 2.0,
      fit_to_curve: false,
      points: vec![
        InkPoint::with_pressure(0.0, 0.0, 1.0),
        InkPoint::with_pressure(10.0, 0.0, 1.0),
      ]
      .into(),
    };
    let block = Block::new(Point::ZERO, BlockContent::Ink(InkContent { strokes: vec![stroke] }));
    let r = estimate(&block, Point::new(5.0, 5.0));
    // drawn 2 pt x 1.75 = 3.5 pt wide
    assert_eq!((r.origin.y, r.size.height), (3.25, 3.5));
  }
}
