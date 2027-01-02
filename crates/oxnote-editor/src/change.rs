//! Undo steps: what an item looked like before and after an edit.

use std::collections::HashMap;
use std::sync::Arc;

use oxnote_core::{
  Anchor, Block, BlockContent, BlockId, DocumentId, PageId, PdfDocument, Point, Stroke, StrokeId, TextItem,
};

use crate::marks::Marks;

/// A block with its order key, as the store keeps it.
#[derive(Clone, Debug, PartialEq)]
pub struct Placed {
  pub pos: String,
  pub block: Block,
}

/// A stroke in an ink block, behind `anchor` (`None`: first).
#[derive(Clone, Debug, PartialEq)]
pub struct Spot {
  pub block: BlockId,
  pub stroke: Stroke,
  pub anchor: Option<StrokeId>,
}

#[derive(Clone, Debug, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum Change {
  Title {
    page: PageId,
    from: String,
    to: String,
  },
  Block {
    id: BlockId,
    page: PageId,
    from: Option<Arc<Placed>>,
    to: Option<Arc<Placed>>,
  },
  /// A [`Change::Block`] of nothing but text, as the history keeps it (see [`compact`]).
  Text(TextEdit),
  /// A [`Change::Block`] that only puts an ink block elsewhere, as the history keeps it: it holds no strokes, and undo
  /// does not mind if some came or went.
  Place(Move),
  Stroke {
    block: BlockId,
    id: StrokeId,
    from: Option<Stroke>,
    to: Option<Stroke>,
    /// The stroke before it in its block (`None`: first), where it goes back when it is added again.
    anchor: Option<StrokeId>,
  },
  /// A stroke that goes to another ink block and keeps its id.
  Move {
    from: Spot,
    to: Spot,
  },
  /// The stroke as drawn and the strokes in its place, all in one ink block: never both
  /// (see `Editor::swap_in_batch`).
  Swap(Vec<Change>),
  /// Highlights put on or taken from typed text.
  Marks(Marks),
  /// A highlighter stroke and the marks on typed text in its place: never both.
  TextSwap(Box<TextSwap>),
  /// A PDF document; documents cannot be deleted, so `to: None` (undo of an insert) leaves it in place.
  Document {
    id: DocumentId,
    from: Option<PdfDocument>,
    to: Option<PdfDocument>,
  },
}

/// Does `marks` and takes `stroke` out of `ink_block`, or the inverse, which makes that block if there is none.
#[derive(Clone, Debug, PartialEq)]
pub struct TextSwap {
  pub marks: Marks,
  pub ink_block: BlockId,
  pub stroke: Stroke,
  /// See [`Change::Stroke`].
  pub anchor: Option<StrokeId>,
  pub to_text: bool,
}

/// Where an ink block goes.
#[derive(Clone, Debug, PartialEq)]
pub struct Move {
  pub id: BlockId,
  pub page: PageId,
  from: Place,
  to: Place,
}

#[derive(Clone, Debug, PartialEq)]
struct Place {
  pos: String,
  position: Point,
  anchor: Option<Anchor>,
}

impl Place {
  fn of(p: &Placed) -> Self {
    Self {
      pos: p.pos.clone(),
      position: p.block.position,
      anchor: p.block.anchor,
    }
  }
}

impl Move {
  /// `None` if it is no ink or more than its place changed.
  fn new(id: BlockId, page: PageId, from: &Placed, to: &Placed) -> Option<Self> {
    let ink = matches!(from.block.content, BlockContent::Ink(_));
    let same = from.block.size == to.block.size && from.block.id == to.block.id;
    (ink && same && from.block.content == to.block.content).then(|| Self {
      id,
      page,
      from: Place::of(from),
      to: Place::of(to),
    })
  }

  /// `block` with this done to it; `None` if it is elsewhere now.
  pub fn on(&self, block: &Placed) -> Option<Placed> {
    (Place::of(block) == self.from).then(|| {
      let mut done = block.clone();
      done.pos.clone_from(&self.to.pos);
      (done.block.position, done.block.anchor) = (self.to.position, self.to.anchor);
      done
    })
  }
}

/// The items that an edit of a text block replaced, so that the history does not hold all of a long text twice per step.
#[derive(Clone, Debug, PartialEq)]
pub struct TextEdit {
  pub id: BlockId,
  pub page: PageId,
  /// The first item replaced.
  start: usize,
  /// Items after the last one replaced.
  rest: usize,
  from: Vec<TextItem>,
  to: Vec<TextItem>,
}

/// Items from which on a text is kept as [`TextEdit`]s. Undoing one copies the text, a shorter one is faster kept twice.
const LONG_TEXT: usize = 64;

impl TextEdit {
  /// `None` if more than the text changed.
  pub fn new(id: BlockId, page: PageId, from: &Placed, to: &Placed) -> Option<Self> {
    let place = |p: &Placed| (p.block.id, p.block.position, p.block.size, p.block.anchor);
    let (BlockContent::Text(a), BlockContent::Text(b)) = (&from.block.content, &to.block.content) else {
      return None;
    };
    if place(from) != place(to) || from.pos != to.pos {
      return None;
    }
    let (a, b) = (&a.items, &b.items);
    let mut start = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let most = a.len().min(b.len()) - start;
    let backward = a.iter().rev().zip(b.iter().rev()).take(most);
    let mut rest = backward.take_while(|(x, y)| x == y).count();
    // what is put in or taken out needs an item beside it, or nothing says that it is still the right place
    if a.len().min(b.len()) == start + rest {
      if start > 0 {
        start -= 1;
      } else {
        rest = rest.saturating_sub(1);
      }
    }
    Some(Self {
      id,
      page,
      start,
      rest,
      from: a[start..a.len() - rest].to_vec(),
      to: b[start..b.len() - rest].to_vec(),
    })
  }

  /// Items of the text it was made from.
  pub fn items(&self) -> usize {
    self.start + self.from.len() + self.rest
  }

  /// `block` with this done to it; `None` if it is not there or its text is another one now.
  pub fn on(&self, block: &Placed) -> Option<Placed> {
    let BlockContent::Text(text) = &block.block.content else {
      return None;
    };
    let range = self.start..self.start + self.from.len();
    if text.items.len() != self.items() || text.items[range.clone()] != self.from {
      return None;
    }
    let mut done = block.clone();
    if let BlockContent::Text(text) = &mut done.block.content {
      text.items.splice(range, self.to.iter().cloned());
    }
    Some(done)
  }
}

/// Makes a step small enough to be kept: the history can hold hundreds that edit the same long text or move a page with
/// all its ink.
pub fn compact(step: &mut [Change]) {
  let long = |p: &Placed| matches!(&p.block.content, BlockContent::Text(t) if t.items.len() >= LONG_TEXT);
  for c in step {
    if let Change::Block {
      id,
      page,
      from: Some(from),
      to: Some(to),
    } = c
    {
      if let Some(place) = Move::new(*id, *page, from, to) {
        *c = Change::Place(place);
      } else if (long(from) || long(to))
        && let Some(edit) = TextEdit::new(*id, *page, from, to)
      {
        *c = Change::Text(edit);
      }
    }
  }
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
      Change::Text(edit) => Change::Text(TextEdit {
        from: edit.to,
        to: edit.from,
        ..edit
      }),
      Change::Place(place) => Change::Place(Move {
        from: place.to,
        to: place.from,
        ..place
      }),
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
      Change::Move { from, to } => Change::Move { from: to, to: from },
      Change::Swap(changes) => Change::Swap(into_inverse_group(changes)),
      Change::Marks(marks) => Change::Marks(marks.into_inverse()),
      Change::TextSwap(swap) => Change::TextSwap(Box::new(TextSwap {
        marks: swap.marks.into_inverse(),
        to_text: !swap.to_text,
        ..*swap
      })),
      Change::Title { page, from, to } => Change::Title {
        page,
        from: to,
        to: from,
      },
      Change::Document { id, from, to } => Change::Document { id, from: to, to: from },
    }
  }

  /// The marks on typed text in it.
  pub fn marks(&self) -> Option<&Marks> {
    match self {
      Change::Marks(marks) => Some(marks),
      Change::TextSwap(swap) => Some(&swap.marks),
      _ => None,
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
      Change::Text(edit) => fix(&mut edit.id),
      Change::Marks(marks) => fix(&mut marks.id),
      Change::Place(place) => {
        fix(&mut place.id);
        for p in [&mut place.from, &mut place.to] {
          if let Some(Anchor::Block { block }) = &mut p.anchor {
            fix(block);
          }
        }
      }
      Change::Stroke { block, .. } => fix(block),
      Change::Move { from, to } => {
        fix(&mut from.block);
        fix(&mut to.block);
      }
      Change::Swap(changes) => changes.iter_mut().for_each(|c| c.remap(map)),
      Change::TextSwap(swap) => {
        fix(&mut swap.marks.id);
        fix(&mut swap.ink_block);
      }
      Change::Title { .. } | Change::Document { .. } => {}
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

#[cfg(test)]
mod tests {
  use oxnote_core::{NodeId, Paragraph, Point, TextContent, TextRun};

  use super::*;

  fn placed(id: BlockId, items: &[TextItem], x: f32) -> Arc<Placed> {
    let content = BlockContent::Text(TextContent { items: items.to_vec() });
    let mut block = Block::new(Point::new(x, 0.0), content);
    block.id = id;
    Arc::new(Placed { pos: "a".into(), block })
  }

  fn step(from: &Arc<Placed>, to: &Arc<Placed>) -> Change {
    let mut step = [Change::Block {
      id: from.block.id,
      page: PageId::new(),
      from: Some(from.clone()),
      to: Some(to.clone()),
    }];
    compact(&mut step);
    let [change] = step;
    change
  }

  #[test]
  fn a_text_edit_applies_only_where_it_was_made() {
    let id = BlockId::new();
    let item = |s: &str| {
      TextItem::Paragraph(Paragraph {
        id: NodeId::new(),
        runs: vec![TextRun::plain(s)],
        ..Default::default()
      })
    };
    let [a, b, c, d, e] = ["a", "b", "c", "d", "e"].map(item);
    let rest: Vec<TextItem> = (0..LONG_TEXT).map(|_| item("rest")).collect();
    let text = |items: &[&TextItem], x: f32| {
      let items: Vec<_> = items.iter().copied().chain(&rest).cloned().collect();
      placed(id, &items, x)
    };

    // put in: `b` and what is before it
    let Change::Text(put_in) = step(&text(&[&a, &c, &d], 0.0), &text(&[&a, &b, &c, &d], 0.0)) else {
      panic!("kept as a whole");
    };
    let done = |edit: &TextEdit, now: &Arc<Placed>| edit.on(now).map(Arc::new);
    // elsewhere now, and with another end
    assert_eq!(
      done(&put_in, &text(&[&a, &c, &e], 7.0)),
      Some(text(&[&a, &b, &c, &e], 7.0))
    );
    assert_eq!(done(&put_in, &text(&[&e, &c, &d], 0.0)), None);
    assert_eq!(done(&put_in, &text(&[&a, &c], 0.0)), None);
    let Change::Text(taken_out) = Change::Text(put_in).into_inverse() else {
      panic!("kept as a whole");
    };
    assert_eq!(
      done(&taken_out, &text(&[&a, &b, &c, &e], 0.0)),
      Some(text(&[&a, &c, &e], 0.0))
    );
    assert_eq!(done(&taken_out, &text(&[&a, &e, &c, &d], 0.0)), None);

    // short, or more than the text
    let short = step(
      &placed(id, std::slice::from_ref(&a), 0.0),
      &placed(id, std::slice::from_ref(&b), 0.0),
    );
    assert!(matches!(short, Change::Block { .. }));
    let moved = step(&text(&[&a], 0.0), &text(&[&b], 1.0));
    assert!(matches!(moved, Change::Block { .. }));
  }
}
