//! Blocks of the open page as they are now, for a canvas that shows them without preparing the page again.

use std::collections::HashSet;
use std::ops::Deref;
use std::sync::Arc;

use oxnote_core::{
  Asset, AssetId, Block, BlockContent, BlockId, DocumentId, PageContext, PdfDocument, Point, Rect, StrokeId,
};
use oxnote_store::{BlockState, MetaState, Storage};

use super::{Editor, PageSnapshotBlock};

/// A block of the open page where it is shown.
pub struct ShownBlock {
  block: PageSnapshotBlock,
  /// Its position plus the origin of what it is anchored to.
  pub origin: Point,
  /// The block drawn right before it.
  pub below: Option<BlockId>,
}

impl Deref for ShownBlock {
  type Target = Block;

  fn deref(&self) -> &Block {
    match &self.block {
      PageSnapshotBlock::Shared(s) => &s.block,
      PageSnapshotBlock::Owned(b) => b,
    }
  }
}

/// What laying out a block reads from the notebook.
pub struct Context<'a>(&'a MetaState);

impl PageContext for Context<'_> {
  fn asset(&self, id: AssetId) -> Option<&Asset> {
    self.0.assets.get(&id)
  }

  fn document(&self, id: DocumentId) -> Option<&PdfDocument> {
    self.0.documents.iter().find(|d| d.id == id)
  }
}

impl<S: Storage, C: Storage> Editor<S, C> {
  /// Each of `ids` once, as [`Editor::page`] has it now (with unwritten text); `None` if it is not shown. Ink is
  /// shared, not copied: drop it before the next edit. From below, so that each goes right on one that is in its place
  /// already.
  pub fn shown_blocks(&mut self, ids: &[BlockId]) -> Vec<(BlockId, Option<ShownBlock>)> {
    let mut seen = HashSet::new();
    let ids: Vec<_> = ids.iter().copied().filter(|b| seen.insert(*b)).collect();
    let mut blocks: Vec<_> = ids.into_iter().map(|b| (b, self.shown_block(b))).collect();
    // a new box, not written yet, is above what it lies on
    blocks.sort_by_key(|(_, b)| b.as_ref().map_or(usize::MAX, |(at, _)| *at));
    blocks.into_iter().map(|(id, b)| (id, b.map(|(_, b)| b))).collect()
  }

  /// With where in the drawing order it is, twice that for one between two.
  fn shown_block(&mut self, id: BlockId) -> Option<(usize, ShownBlock)> {
    let page = self.page?;
    let origin = self.origin(id).ok()?;
    let at = self.cache.as_ref()?.order.iter().rposition(|b| *b == id);
    let open = self.text.as_ref().filter(|t| t.block == id && t.page == page);
    let block = match (open, at) {
      (Some(_), _) => PageSnapshotBlock::Owned(self.block(id)?),
      (None, Some(_)) => PageSnapshotBlock::Shared(Arc::clone(self.loaded_page(page)?.blocks.get(&id)?)),
      (None, None) => return None,
    };
    let order = &self.cache.as_ref()?.order;
    let below = match (at, open) {
      (Some(i), _) => i.checked_sub(1),
      // a new box, not written yet
      (None, Some(t)) => order.iter().rposition(|b| {
        let pos = self.loaded(*b).map(|s: &BlockState| s.pos.as_str());
        (pos, *b) < (Some(t.pos.as_str()), t.block)
      }),
      (None, None) => None,
    };
    let place = at.map_or_else(|| below.map_or(0, |i| 2 * i + 2), |i| 2 * i + 1);
    let shown = ShownBlock {
      below: below.map(|i| order[i]),
      block,
      origin,
    };
    Some((place, shown))
  }

  /// Tells for strokes of `blocks` which one is right below in the block now (`Some(None)`: it is the lowest; `None`: it
  /// is not there), at a cost that does not depend on the page.
  pub fn stroke_below(
    &mut self,
    blocks: impl IntoIterator<Item = BlockId>,
  ) -> impl Fn(BlockId, StrokeId) -> Option<Option<StrokeId>> + '_ {
    let mut last = None;
    for block in blocks {
      if last.replace(block) != Some(block) {
        self.ensure_stroke_index(block);
      }
    }
    |block, id| self.stroke_of(block, id).map(|(below, _)| below)
  }

  pub fn page_context(&self) -> Context<'_> {
    Context(self.meta())
  }

  /// As [`Editor::set_block_bounds`], only for blocks that were laid out again; `None` if they are gone.
  pub fn update_block_bounds(&mut self, rects: impl IntoIterator<Item = (BlockId, Option<Rect>)>) {
    for (id, rect) in rects {
      // ink hides nothing
      let is_ink = |b: &BlockState| matches!(b.block.content, BlockContent::Ink(_));
      if self.bounds.get(&id) != rect.as_ref() && !self.loaded(id).is_some_and(is_ink) {
        self.typed.moved(id, rect);
      }
      match rect {
        Some(r) => self.bounds.insert(id, r),
        None => self.bounds.remove(&id),
      };
    }
    self.selection_rect = None;
  }
}
