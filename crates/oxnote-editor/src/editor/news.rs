//! Which blocks of the open page others changed, so that the host shows those and not the whole page again.

use std::collections::HashMap;
use std::sync::{Arc, Weak};

use oxnote_core::{Anchor, Block, BlockContent, BlockId, PageId, PdfDocument, Point};
use oxnote_store::{BlockState, Storage};

use super::Editor;

/// More changed blocks than this are shown sooner by preparing the page again, beside the drawing.
const MOST_ALONE: usize = 16;

/// The open page before the store reads.
pub(super) struct Before {
  page: PageId,
  blocks: HashMap<BlockId, Was>,
  frame: Frame,
}

struct Was {
  /// Weak, so that a block that changes is still not copied for it.
  state: Weak<BlockState>,
  place: (Point, Option<Anchor>),
  ink: bool,
  pdf: bool,
}

/// What [`Editor::changed_since`] found.
pub(super) struct Changed {
  pub blocks: Vec<BlockId>,
  /// Strokes are gone or lie elsewhere.
  pub ink: bool,
}

fn place(b: &Block) -> (Point, Option<Anchor>) {
  (b.position, b.anchor)
}

/// What a page shows besides its blocks, or that is not part of them.
#[derive(PartialEq)]
struct Frame {
  title: String,
  created_ms: Option<i64>,
  background: Option<oxnote_core::PageBackground>,
  documents: Vec<PdfDocument>,
  assets: usize,
}

impl<S: Storage, C: Storage> Editor<S, C> {
  pub(super) fn before_news(&self) -> Option<Before> {
    let page = self.page?;
    let blocks = &self.loaded_page(page)?.blocks;
    Some(Before {
      page,
      blocks: blocks
        .iter()
        .map(|(id, b)| {
          let was = Was {
            state: Arc::downgrade(b),
            place: place(&b.block),
            ink: matches!(b.block.content, BlockContent::Ink(_)),
            pdf: matches!(b.block.content, BlockContent::PdfPage(_)),
          };
          (*id, was)
        })
        .collect(),
      frame: self.frame(page)?,
    })
  }

  fn frame(&self, page: PageId) -> Option<Frame> {
    let meta = self.meta();
    let state = meta.pages.get(&page)?;
    Some(Frame {
      title: state.title.clone(),
      created_ms: state.created_ms,
      background: state.background.clone(),
      documents: match state.has_pdf() {
        true => meta.documents.clone(),
        false => Vec::new(),
      },
      assets: meta.assets.len(),
    })
  }

  /// The blocks that are not as they were; `None` if more than a few blocks other than ink changed.
  pub(super) fn changed_since(&self, before: &Before) -> Option<Changed> {
    let page = self.page.filter(|p| *p == before.page)?;
    if self.frame(page)? != before.frame {
      return None;
    }
    let now = &self.loaded_page(page)?.blocks;
    let mut changed: Vec<_> = before.blocks.keys().filter(|b| !now.contains_key(b)).copied().collect();
    let mut ink = changed.iter().any(|id| before.blocks[id].ink);
    let mut moved: Vec<_> = changed.iter().map(|id| (*id, before.blocks[id].pdf)).collect();
    for (id, b) in now {
      let was = before.blocks.get(id);
      if was.is_some_and(|w| std::ptr::eq(w.state.as_ptr(), Arc::as_ptr(b)) && w.state.strong_count() > 0) {
        continue;
      }
      if matches!(b.block.content, BlockContent::Ink(_) | BlockContent::PdfPage(_)) {
        return None;
      }
      changed.push(*id);
      if was.is_none_or(|w| w.place != place(&b.block)) {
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
