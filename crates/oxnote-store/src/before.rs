//! What a page was like before the store read something new, see [`crate::Store::watch_page`].

use std::collections::HashMap;
use std::sync::{Arc, Weak};

use oxnote_core::{Anchor, Block, BlockContent, BlockId, PageBackground, PageId, PdfDocument, Point};

use crate::state::{BlockState, MetaState, State};

pub struct PageBefore {
  pub page: PageId,
  pub blocks: HashMap<BlockId, BlockBefore>,
  pub frame: PageFrame,
}

pub struct BlockBefore {
  /// Weak, so that a block that changes is still not copied for it.
  state: Weak<BlockState>,
  pub place: (Point, Option<Anchor>),
  pub ink: bool,
  pub pdf: bool,
}

/// What a page shows besides its blocks, or that is not part of them.
#[derive(PartialEq)]
pub struct PageFrame {
  title: String,
  created_ms: Option<i64>,
  background: Option<PageBackground>,
  documents: Vec<PdfDocument>,
  assets: usize,
}

impl PageBefore {
  /// `None` if the page is not in memory.
  pub(crate) fn of(state: &State, page: PageId) -> Option<Self> {
    let blocks = &state.pages.get(&page)?.blocks;
    Some(Self {
      page,
      blocks: blocks.iter().map(|(id, b)| (*id, BlockBefore::of(b))).collect(),
      frame: PageFrame::of(&state.meta, page)?,
    })
  }
}

impl BlockBefore {
  fn of(b: &Arc<BlockState>) -> Self {
    Self {
      state: Arc::downgrade(b),
      place: Self::place(&b.block),
      ink: matches!(b.block.content, BlockContent::Ink(_)),
      pdf: matches!(b.block.content, BlockContent::PdfPage(_)),
    }
  }

  pub fn place(b: &Block) -> (Point, Option<Anchor>) {
    (b.position, b.anchor)
  }

  /// Whether `now` is the block as it was.
  pub fn is(&self, now: &Arc<BlockState>) -> bool {
    std::ptr::eq(self.state.as_ptr(), Arc::as_ptr(now)) && self.state.strong_count() > 0
  }
}

impl PageFrame {
  pub fn of(meta: &MetaState, page: PageId) -> Option<Self> {
    let state = meta.pages.get(&page)?;
    Some(Self {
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
}
