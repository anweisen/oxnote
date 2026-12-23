//! Blocks of the open page as they are now, for a canvas that shows them without preparing the page again.

use std::collections::HashSet;
use std::ops::Deref;
use std::sync::Arc;

use oxnote_core::{Asset, AssetId, Block, BlockId, DocumentId, PageContext, PdfDocument, Point, Rect};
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
  /// shared, not copied: drop it before the next edit.
  pub fn shown_blocks(&mut self, ids: &[BlockId]) -> Vec<(BlockId, Option<ShownBlock>)> {
    let mut seen = HashSet::new();
    let ids: Vec<_> = ids.iter().copied().filter(|b| seen.insert(*b)).collect();
    ids.into_iter().map(|b| (b, self.shown_block(b))).collect()
  }

  fn shown_block(&mut self, id: BlockId) -> Option<ShownBlock> {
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
    Some(ShownBlock {
      below: below.map(|i| order[i]),
      block,
      origin,
    })
  }

  pub fn page_context(&self) -> Context<'_> {
    Context(self.meta())
  }

  /// As [`Editor::set_block_bounds`], only for blocks that were laid out again; `None` if they are gone.
  pub fn update_block_bounds(&mut self, rects: impl IntoIterator<Item = (BlockId, Option<Rect>)>) {
    for (id, rect) in rects {
      match rect {
        Some(r) => self.bounds.insert(id, r),
        None => self.bounds.remove(&id),
      };
    }
    self.selection_rect = None;
  }
}
