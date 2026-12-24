//! Moved ink that a picture or PDF page above its layer would hide goes above it, like ink drawn there (M18-5).

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use oxnote_core::{Anchor, Block, BlockContent, BlockId, InkContent, PageId, PdfPageRef, Point, Rect, Stroke};
use oxnote_ink::{FastMap, FastSet};
use oxnote_store::{Storage, key_between};

use super::pdf::{first_printouts, layers_in};
use super::{Editor, EditorError};
use crate::change::{Change, Placed, Spot};
use crate::geom;

fn moved(r: Rect, by: Point) -> Rect {
  Rect::new(r.origin.x + by.x, r.origin.y + by.y, r.size.width, r.size.height)
}

fn inside(outer: &Rect, r: &Rect) -> bool {
  outer.origin.x <= r.origin.x
    && outer.origin.y <= r.origin.y
    && outer.right() >= r.right()
    && outer.bottom() >= r.bottom()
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
    let blocks = &self.loaded_page(self.page?)?.blocks;
    let key = |b: BlockId| Some((blocks.get(&b)?.pos.as_str(), b));
    let (order, at) = (&self.cache.as_ref()?.order, key(id));
    order.binary_search_by(|b| key(*b).cmp(&at)).ok()
  }

  /// `blocks` of the open page in drawing order, with their places in it.
  pub(super) fn places(&self, blocks: impl Iterator<Item = BlockId>) -> Vec<(usize, BlockId)> {
    let blocks: FastSet<BlockId> = blocks.collect();
    let Some(cache) = &self.cache else { return Vec::new() };
    // a look at every block is cheaper than a search for each of many: 24 ns and 0.7 us
    if blocks.len() * 28 > cache.order.len() {
      let all = cache.order.iter().copied().enumerate();
      return all.filter(|(_, b)| blocks.contains(b)).collect();
    }
    let mut places: Vec<_> = blocks.iter().filter_map(|b| Some((self.place(*b)?, *b))).collect();
    places.sort_unstable();
    places
  }

  /// What moves the selected strokes by `by` if one of them would be hidden there: they go into the topmost layer, or
  /// new ones, in the order they are drawn in and with the anchor they have. Those that a picture hides already stay
  /// where they are. Empty if all stay in their layers.
  pub(super) fn lift_selection(&mut self, page: PageId, by: Point) -> Result<Vec<Change>, EditorError> {
    let Some(before) = self.selection_bounds()? else {
      return Ok(Vec::new());
    };
    let after = moved(before, by);
    let cache = self.cache()?;
    let above: Vec<(usize, BlockId)> = cache.hiding.iter().map(|i| (*i, cache.order[*i])).collect();
    // what may hide some of the strokes now, and then
    let (mut now, mut then) = (Vec::new(), Vec::new());
    for (i, id) in above {
      if let Some(r) = self.block_rect(id)? {
        now.extend(geom::overlap(&r, &before).then_some((i, r)));
        then.extend(geom::overlap(&r, &after).then_some((i, r)));
      }
    }
    if then.is_empty() {
      return Ok(Vec::new());
    }

    let (at, mut strokes) = self.selected_at()?;
    let at: FastMap<BlockId, usize> = at.into_iter().map(|(i, b)| (b, i)).collect();
    let place = |b: &BlockId| at.get(b).copied().unwrap_or(usize::MAX);
    let painted = |origin: &Point, s: &Stroke| geom::painted(s).map(|r| moved(r, *origin));
    let hidden = |(b, origin, s): &(BlockId, Point, Stroke)| {
      let Some([x, y]) = s.points.xy().first().filter(|_| !now.is_empty()) else {
        return false;
      };
      // one point tells most of them without their bounds
      let start = Point::new(x + origin.x, y + origin.y);
      let mut over = now.iter().filter(|(i, h)| *i > place(b) && geom::contains(h, start));
      over.any(|(_, h)| painted(origin, s).is_some_and(|r| inside(h, &r)))
    };
    // whether they would be hidden in the layer at `layer`, or in their own
    let covered = |(b, origin, s): &(BlockId, Point, Stroke), layer: Option<usize>| {
      let layer = layer.unwrap_or_else(|| place(b));
      let r = painted(origin, s).map(|r| moved(r, by));
      r.is_some_and(|r| then.iter().any(|(i, h)| *i > layer && geom::overlap(h, &r)))
    };
    if !strokes.iter().any(|s| covered(s, None) && !hidden(s)) {
      return Ok(Vec::new());
    }
    strokes.retain(|s| !hidden(s));

    let mut layers: Vec<BlockId> = strokes.iter().map(|s| s.0).collect();
    layers.dedup();
    let anchor_of = |ed: &Self, b: BlockId| ed.loaded(b).and_then(|b| b.block.anchor);
    let first = layers.first().and_then(|b| anchor_of(self, *b));
    let top = match first {
      _ if layers.iter().any(|b| anchor_of(self, *b) != first) => None,
      Some(anchor) => self.loaded_page(page).and_then(|d| layers_in(d, anchor).pop()),
      None => self.ink_layers.get(&page).copied(),
    };
    // above all of them, or they would change places among themselves
    let highest = layers.iter().map(place).max();
    let top = top.filter(|t| {
      let ink = self
        .loaded(*t)
        .is_some_and(|b| matches!(b.block.content, BlockContent::Ink(_)));
      let clear = |t: usize| then.iter().all(|h| h.0 < t) || !strokes.iter().any(|s| covered(s, Some(t)));
      ink && self.place(*t).is_some_and(|t| Some(t) > highest && clear(t))
    });
    // the empty layers above everything else, which undo leaves
    let empty = |b: &BlockId| {
      let content = self.loaded(*b).map(|b| &b.block.content);
      matches!(content, Some(BlockContent::Ink(ink)) if ink.strokes.is_empty())
    };
    let order = self.cache.iter().flat_map(|c| c.order.iter().rev());
    let mut spare: Vec<BlockId> = order.copied().take_while(empty).collect();
    spare.reverse();

    let mut changes = Vec::with_capacity(strokes.len() + 1);
    let mut key = self.key_on_top()?;
    // the layer that takes them, its anchor, origin and last stroke
    let mut layer = None;
    if let Some(t) = top {
      layer = Some((t, anchor_of(self, t), self.origin(t)?, self.last_stroke(t)));
    }
    let mut source = None;
    for (block, origin, stroke) in strokes {
      if source != Some(block) {
        source = Some(block);
        self.ensure_stroke_index(block);
        let Some(from) = self.loaded(block).map(|b| &b.block) else {
          continue;
        };
        let anchor = from.anchor;
        if layer.is_none_or(|(_, a, ..)| a != anchor) {
          let new = match spare.iter().position(|b| anchor_of(self, *b) == anchor) {
            Some(i) => {
              let id = spare.drain(..=i).next_back().expect("found");
              (id, anchor, self.origin(id)?, self.last_stroke(id))
            }
            None => {
              spare.clear();
              let on = Point::new(origin.x - from.position.x, origin.y - from.position.y);
              let mut new = Block::new(Point::ZERO, BlockContent::Ink(InkContent::default()));
              new.anchor = anchor;
              let id = new.id;
              let next = key_between(Some(&key), None)?;
              let pos = std::mem::replace(&mut key, next);
              changes.push(Change::Block {
                id,
                page,
                from: None,
                to: Some(Arc::new(Placed { pos, block: new })),
              });
              (id, anchor, on, None)
            }
          };
          if anchor.is_none() {
            self.ink_layers.insert(page, new.0);
          }
          layer = Some(new);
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
