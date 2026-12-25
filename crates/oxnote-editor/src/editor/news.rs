//! Which blocks of the open page others changed, so that the host shows those and not the whole page again.

use oxnote_core::{BlockContent, BlockId};
use oxnote_store::{BlockBefore, PageBefore, PageFrame, Storage};

use super::Editor;

/// More changed blocks than this are shown sooner by preparing the page again, beside the drawing.
const MOST_ALONE: usize = 16;

/// What [`Editor::changed_since`] found.
pub(super) struct Changed {
  pub blocks: Vec<BlockId>,
  /// Strokes are gone or lie elsewhere.
  pub ink: bool,
}

impl<S: Storage, C: Storage> Editor<S, C> {
  /// The blocks that are not as they were; `None` if more than a few blocks other than ink changed.
  pub(super) fn changed_since(&self, before: &PageBefore) -> Option<Changed> {
    let page = self.page.filter(|p| *p == before.page)?;
    if PageFrame::of(self.meta(), page)? != before.frame {
      return None;
    }
    let now = &self.loaded_page(page)?.blocks;
    let mut changed: Vec<_> = before.blocks.keys().filter(|b| !now.contains_key(b)).copied().collect();
    let mut ink = changed.iter().any(|id| before.blocks[id].ink);
    let mut moved: Vec<_> = changed.iter().map(|id| (*id, before.blocks[id].pdf)).collect();
    for (id, b) in now {
      let was = before.blocks.get(id);
      if was.is_some_and(|w| w.is(b)) {
        continue;
      }
      if matches!(b.block.content, BlockContent::Ink(_) | BlockContent::PdfPage(_)) {
        return None;
      }
      changed.push(*id);
      if was.is_none_or(|w| w.place != BlockBefore::place(&b.block)) {
        moved.push((*id, was.is_some_and(|w| w.pdf)));
      }
    }
    if changed.len() > MOST_ALONE {
      return None;
    }
    ink |= self.carry_ink(page, &moved);
    Some(Changed { blocks: changed, ink })
  }
}
