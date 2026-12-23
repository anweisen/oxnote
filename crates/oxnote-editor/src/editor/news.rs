//! Which blocks of the open page others changed, so that the host shows those and not the whole page again.

use std::collections::HashMap;
use std::sync::{Arc, Weak};

use oxnote_core::{BlockContent, BlockId, PageId, PdfDocument};
use oxnote_store::{BlockState, Storage};

use super::Editor;

/// More changed blocks than this are shown sooner by preparing the page again, beside the drawing.
const MOST_ALONE: usize = 16;

/// The open page before the store reads.
pub(super) struct Before {
  page: PageId,
  /// Weak, so that a block that changes is still not copied for it.
  blocks: HashMap<BlockId, Weak<BlockState>>,
  frame: Frame,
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
      blocks: blocks.iter().map(|(id, b)| (*id, Arc::downgrade(b))).collect(),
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
  pub(super) fn changed_since(&self, before: &Before) -> Option<Vec<BlockId>> {
    let page = self.page.filter(|p| *p == before.page)?;
    if self.frame(page)? != before.frame {
      return None;
    }
    let now = &self.loaded_page(page)?.blocks;
    let mut changed: Vec<_> = before.blocks.keys().filter(|b| !now.contains_key(b)).copied().collect();
    for (id, b) in now {
      if before
        .blocks
        .get(id)
        .is_some_and(|w| std::ptr::eq(w.as_ptr(), Arc::as_ptr(b)) && w.strong_count() > 0)
      {
        continue;
      }
      if matches!(b.block.content, BlockContent::Ink(_) | BlockContent::PdfPage(_)) {
        return None;
      }
      changed.push(*id);
    }
    (changed.len() <= MOST_ALONE).then_some(changed)
  }
}
