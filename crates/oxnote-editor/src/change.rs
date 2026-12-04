//! Undo steps: what an item looked like before and after an edit.

use std::collections::HashMap;

use oxnote_core::{Block, BlockId, PageId, Stroke, StrokeId};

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
    from: Option<Placed>,
    to: Option<Placed>,
  },
  Stroke {
    block: BlockId,
    id: StrokeId,
    from: Option<Stroke>,
    to: Option<Stroke>,
    /// The stroke before it in its block (`None`: first), where it goes back when it is added again.
    anchor: Option<StrokeId>,
  },
}

impl Change {
  pub fn inverse(&self) -> Change {
    match self.clone() {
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
    }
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
          fix(&mut p.block.id);
        }
      }
      Change::Stroke { block, .. } => fix(block),
    }
  }
}

/// The inverse of a whole step: inverse changes in reverse order.
pub fn inverse(group: &[Change]) -> Vec<Change> {
  group.iter().rev().map(Change::inverse).collect()
}
