//! Undo steps: what an item looked like before and after an edit.

use std::collections::HashMap;
use std::sync::Arc;

use oxnote_core::{Anchor, Block, BlockId, DocumentId, PageId, PdfDocument, Stroke, StrokeId};

/// A block with its order key, as the store keeps it.
#[derive(Clone, Debug, PartialEq)]
pub struct Placed {
  pub pos: String,
  pub block: Block,
}

#[derive(Clone, Debug, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum Change {
  Block {
    id: BlockId,
    page: PageId,
    from: Option<Arc<Placed>>,
    to: Option<Arc<Placed>>,
  },
  Stroke {
    block: BlockId,
    id: StrokeId,
    from: Option<Stroke>,
    to: Option<Stroke>,
    /// The stroke before it in its block (`None`: first), where it goes back when it is added again.
    anchor: Option<StrokeId>,
  },
  /// The stroke as drawn and the strokes in its place, all in one ink block: never both
  /// (see `Editor::swap_in_batch`).
  Swap(Vec<Change>),
  /// A PDF document; documents cannot be deleted, so `to: None` (undo of an insert) leaves it in place.
  Document {
    id: DocumentId,
    from: Option<PdfDocument>,
    to: Option<PdfDocument>,
  },
}

impl Change {
  pub fn into_inverse(self) -> Change {
    match self {
      Change::Block { id, page, from, to } => Change::Block {
        id,
        page,
        from: to,
        to: from,
      },
      Change::Stroke {
        block,
        id,
        from,
        to,
        anchor,
      } => Change::Stroke {
        block,
        id,
        from: to,
        to: from,
        anchor,
      },
      Change::Swap(changes) => Change::Swap(into_inverse_group(changes)),
      Change::Document { id, from, to } => Change::Document { id, from: to, to: from },
    }
  }

  pub fn inverse(&self) -> Change {
    self.clone().into_inverse()
  }

  pub fn remap(&mut self, map: &HashMap<BlockId, BlockId>) {
    let fix = |id: &mut BlockId| {
      if let Some(n) = map.get(id) {
        *id = *n;
      }
    };
    match self {
      Change::Block { id, from, to, .. } => {
        fix(id);
        for p in [from, to].into_iter().flatten() {
          let anchor = match p.block.anchor {
            Some(Anchor::Block { block }) => map.contains_key(&block),
            _ => false,
          };
          if !anchor && !map.contains_key(&p.block.id) {
            continue;
          }
          let p = Arc::make_mut(p);
          fix(&mut p.block.id);
          if let Some(Anchor::Block { block }) = &mut p.block.anchor {
            fix(block);
          }
        }
      }
      Change::Stroke { block, .. } => fix(block),
      Change::Swap(changes) => changes.iter_mut().for_each(|c| c.remap(map)),
      Change::Document { .. } => {}
    }
  }
}

/// The inverse of a whole step: inverse changes in reverse order.
pub fn inverse(group: &[Change]) -> Vec<Change> {
  group.iter().rev().map(Change::inverse).collect()
}

/// Consuming version of [`inverse`], avoiding deep clones of strokes and blocks.
pub fn into_inverse_group(group: Vec<Change>) -> Vec<Change> {
  group.into_iter().rev().map(Change::into_inverse).collect()
}
