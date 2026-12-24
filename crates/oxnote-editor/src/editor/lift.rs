//! Moved ink that a picture or PDF page above its layer would hide goes above it, like ink drawn there (M18-5).

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use oxnote_core::{Anchor, Block, BlockContent, BlockId, InkContent, PageId, PdfPageRef, Point, Rect};
use oxnote_ink::FastMap;
use oxnote_store::{Storage, key_between};

use super::pdf::{first_printouts, layers_in};
use super::{Editor, EditorError, Item};
use crate::change::{Change, Placed, Spot};
use crate::geom;

fn moved(r: Rect, by: Point) -> Rect {
  Rect::new(r.origin.x + by.x, r.origin.y + by.y, r.size.width, r.size.height)
}

/// The blocks that a drag moves.
#[derive(Default)]
pub(super) struct Moving {
  pub blocks: HashSet<BlockId>,
  /// The block an anchor to a PDF page means, once one was asked for.
  printouts: OnceCell<HashMap<PdfPageRef, BlockId>>,
}

impl Moving {
  pub fn new(blocks: HashSet<BlockId>) -> Self {
    Moving {
      blocks,
      ..Default::default()
    }
  }
}

impl<S: Storage, C: Storage> Editor<S, C> {
  /// Whether a block moves along with one of `moving` because it is anchored to it.
  pub(super) fn carried(&self, moving: &Moving, id: BlockId) -> bool {
    if moving.blocks.is_empty() {
      return false;
    }
    let anchor = |id: BlockId| self.loaded(id).and_then(|b| b.block.anchor);
    let mut at = id;
    for _ in 0..=32 {
      let on = match anchor(at) {
        Some(Anchor::Block { block }) => Some(block),
        Some(Anchor::PdfPage { page }) => {
          let find = || {
            let order = self.cache.iter().flat_map(|c| &c.order);
            let blocks: Vec<&Block> = order.filter_map(|b| Some(&self.loaded(*b)?.block)).collect();
            first_printouts(&blocks)
          };
          moving.printouts.get_or_init(find).get(&page).copied()
        }
        None => None,
      };
      match on.filter(|on| *on != at) {
        Some(on) if moving.blocks.contains(&on) => return true,
        Some(on) => at = on,
        None => return false,
      }
    }
    false
  }

  /// Where in the drawing order a block of the open page is.
  fn place(&self, id: BlockId) -> Option<usize> {
    let key = |b: BlockId| Some((self.loaded(b)?.pos.as_str(), b));
    let order = &self.cache.as_ref()?.order;
    order.binary_search_by(|b| key(*b).cmp(&key(id))).ok()
  }

  /// What moves the selected strokes by `by` if one of them would be hidden there: all of them go into the topmost
  /// layer, or a new one, in the order they are drawn in and with the anchor they have. Empty if they stay in their
  /// layers. The blocks in `moving` move as well, with those they carry.
  pub(super) fn lift_selection(
    &mut self,
    page: PageId,
    moving: &Moving,
    by: Point,
  ) -> Result<Vec<Change>, EditorError> {
    let layers = self.selection.iter().filter_map(|i| match i {
      Item::Stroke(b, _) => Some(*b),
      Item::Block(_) => None,
    });
    let layers: HashSet<BlockId> = layers.collect();
    if layers.is_empty() {
      return Ok(Vec::new());
    }
    let Some(area) = self.selection_bounds()?.map(|r| moved(r, by)) else {
      return Ok(Vec::new());
    };
    let cache = self.cache()?;
    let above: Vec<(usize, BlockId)> = cache.hiding.iter().map(|i| (*i, cache.order[*i])).collect();
    let mut hiding = Vec::new();
    for (i, id) in above {
      if let Some(mut r) = self.block_rect(id)? {
        if moving.blocks.contains(&id) || self.carried(moving, id) {
          r = moved(r, by);
        }
        if geom::overlap(&r, &area) {
          hiding.push((i, r));
        }
      }
    }
    if hiding.is_empty() {
      return Ok(Vec::new());
    }

    let at: FastMap<BlockId, usize> = layers.iter().filter_map(|b| Some((*b, self.place(*b)?))).collect();
    let strokes = self.selected_strokes()?;
    let mut painted = Vec::with_capacity(strokes.len());
    for (block, origin, s) in &strokes {
      if let (Some(i), Some(r)) = (at.get(block), geom::painted(s)) {
        painted.push((*i, moved(moved(r, *origin), by)));
      }
    }
    let hidden = |layer: usize, r: &Rect| hiding.iter().any(|(i, h)| *i > layer && geom::overlap(h, r));
    if !painted.iter().any(|(i, r)| hidden(*i, r)) {
      return Ok(Vec::new());
    }

    let anchor_of = |ed: &Self, b: BlockId| ed.loaded(b).and_then(|b| b.block.anchor);
    let first = layers.iter().next().and_then(|b| anchor_of(self, *b));
    let top = match first {
      _ if layers.iter().any(|b| anchor_of(self, *b) != first) => None,
      Some(anchor) => self.loaded_page(page).and_then(|d| layers_in(d, anchor).pop()),
      None => self.ink_layers.get(&page).copied(),
    };
    // above all of them, or they would change places among themselves
    let highest = painted.iter().map(|p| p.0).max();
    let top = top.filter(|t| {
      let place = self.place(*t);
      let ink = self
        .loaded(*t)
        .is_some_and(|b| matches!(b.block.content, BlockContent::Ink(_)));
      ink && place.is_some_and(|t| Some(t) > highest && !painted.iter().any(|(_, r)| hidden(t, r)))
    });

    let mut changes = Vec::with_capacity(strokes.len() + 1);
    let mut key = self.key_on_top()?;
    // the layer that takes them, its anchor, origin and last stroke
    let mut layer = None;
    if let Some(t) = top {
      let mut origin = self.origin(t)?;
      if self.carried(moving, t) {
        origin = Point::new(origin.x + by.x, origin.y + by.y);
      }
      layer = Some((t, anchor_of(self, t), origin, self.last_stroke(t)));
    }
    let mut source = None;
    for (block, origin, stroke) in strokes {
      if source != Some(block) {
        source = Some(block);
        self.ensure_stroke_index(block);
        let Some(from) = self.loaded(block).map(|b| &b.block) else {
          continue;
        };
        if layer.is_none_or(|(_, anchor, ..)| anchor != from.anchor) {
          let mut on = Point::new(origin.x - from.position.x, origin.y - from.position.y);
          if self.carried(moving, block) {
            on = Point::new(on.x + by.x, on.y + by.y);
          }
          let mut new = Block::new(Point::ZERO, BlockContent::Ink(InkContent::default()));
          new.anchor = from.anchor;
          layer = Some((new.id, new.anchor, on, None));
          if new.anchor.is_none() {
            self.ink_layers.insert(page, new.id);
          }
          let next = key_between(Some(&key), None)?;
          let pos = std::mem::replace(&mut key, next);
          changes.push(Change::Block {
            id: new.id,
            page,
            from: None,
            to: Some(Arc::new(Placed { pos, block: new })),
          });
        }
      }
      let (Some((to, _, on, last)), Some((anchor, _))) = (&mut layer, self.stroke_of(block, stroke.id)) else {
        continue;
      };
      let mut there = stroke.clone();
      let (x, y) = (origin.x + by.x - on.x, origin.y + by.y - on.y);
      there.points.translate(x, y);
      let to = Spot {
        block: *to,
        stroke: there,
        anchor: last.replace(stroke.id),
      };
      let from = Spot { block, stroke, anchor };
      changes.push(Change::Move { from, to });
    }
    Ok(changes)
  }
}
