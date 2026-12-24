//! Moved ink that a picture or PDF page above its layer would hide goes above it, like ink drawn there (M18-5).

use std::collections::HashSet;
use std::sync::Arc;

use oxnote_core::{Anchor, Block, BlockContent, BlockId, InkContent, PageId, Point, Rect, Stroke, StrokeId};
use oxnote_ink::{FastMap, FastSet};
use oxnote_store::{Storage, key_between};

use super::pdf::layers_in;
use super::{Editor, EditorError};
use crate::change::{Change, Placed, Spot};
use crate::geom;

pub(super) fn moved(r: Rect, by: Point) -> Rect {
  Rect::new(r.origin.x + by.x, r.origin.y + by.y, r.size.width, r.size.height)
}

pub(super) fn inside(outer: &Rect, r: &Rect) -> bool {
  outer.origin.x <= r.origin.x
    && outer.origin.y <= r.origin.y
    && outer.right() >= r.right()
    && outer.bottom() >= r.bottom()
}

/// An ink block that takes strokes of others.
pub(super) struct Layer {
  pub id: BlockId,
  anchor: Option<Anchor>,
  origin: Point,
  last: Option<StrokeId>,
}

/// The blocks that a drag moves.
pub(super) type Moving = HashSet<BlockId>;

impl<S: Storage, C: Storage> Editor<S, C> {
  /// The one of `moving` that a block moves along with because it is anchored to it.
  pub(super) fn carrier(&self, moving: &Moving, id: BlockId) -> Option<BlockId> {
    if moving.is_empty() {
      return None;
    }
    let anchor = |id: BlockId| self.loaded(id).and_then(|b| b.block.anchor);
    let mut at = id;
    for _ in 0..=32 {
      let on = match anchor(at) {
        Some(Anchor::Block { block }) => Some(block),
        Some(Anchor::PdfPage { page }) => self.cache.as_ref().and_then(|c| c.printouts.get(&page).copied()),
        None => None,
      };
      match on.filter(|on| *on != at) {
        Some(on) if moving.contains(&on) => return Some(on),
        Some(on) => at = on,
        None => return None,
      }
    }
    None
  }

  pub(super) fn is_empty_ink(&self, id: BlockId) -> bool {
    let content = self.loaded(id).map(|b| &b.block.content);
    matches!(content, Some(BlockContent::Ink(ink)) if ink.strokes.is_empty())
  }

  /// An ink block that is there.
  pub(super) fn layer(&mut self, id: BlockId) -> Result<Layer, EditorError> {
    Ok(Layer {
      id,
      anchor: self.loaded(id).and_then(|b| b.block.anchor),
      origin: self.origin(id)?,
      last: self.last_stroke(id),
    })
  }

  /// A new ink block for strokes of block `like`, which is at `origin`: with the same anchor.
  pub(super) fn new_layer(&self, page: PageId, like: BlockId, origin: Point, pos: String) -> (Layer, Change) {
    let like = self.loaded(like).map(|b| (b.block.anchor, b.block.position));
    let (anchor, position) = like.unwrap_or((None, origin));
    let mut block = Block::new(Point::ZERO, BlockContent::Ink(InkContent::default()));
    block.anchor = anchor;
    let layer = Layer {
      id: block.id,
      anchor,
      origin: Point::new(origin.x - position.x, origin.y - position.y),
      last: None,
    };
    let change = Change::Block {
      id: block.id,
      page,
      from: None,
      to: Some(Arc::new(Placed { pos, block })),
    };
    (layer, change)
  }

  /// Puts `stroke` of `block`, which is at `origin`, on top of `layer`, moved by `by`.
  pub(super) fn send(
    &self,
    layer: &mut Layer,
    block: BlockId,
    origin: Point,
    stroke: Stroke,
    by: Point,
  ) -> Option<Change> {
    let (anchor, _) = self.stroke_of(block, stroke.id)?;
    let mut there = stroke.clone();
    let on = layer.origin;
    there.points.translate(origin.x + by.x - on.x, origin.y + by.y - on.y);
    let to = Spot {
      block: layer.id,
      stroke: there,
      anchor: layer.last.replace(stroke.id),
    };
    let from = Spot { block, stroke, anchor };
    Some(Change::Move { from, to })
  }

  /// Where in the drawing order a block of the open page is.
  pub(super) fn place(&self, id: BlockId) -> Option<usize> {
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
    let empty = |b: &BlockId| self.is_empty_ink(*b);
    let order = self.cache.iter().flat_map(|c| c.order.iter().rev());
    let mut spare: Vec<BlockId> = order.copied().take_while(empty).collect();
    spare.reverse();

    let mut changes = Vec::with_capacity(strokes.len() + 1);
    let mut key = self.key_on_top()?;
    // the layer that takes them
    let mut layer = top.map(|t| self.layer(t)).transpose()?;
    let mut source = None;
    for (block, origin, stroke) in strokes {
      if source != Some(block) {
        source = Some(block);
        self.ensure_stroke_index(block);
        if self.loaded(block).is_none() {
          continue;
        }
        let anchor = anchor_of(self, block);
        if layer.as_ref().is_none_or(|l| l.anchor != anchor) {
          let new = match spare.iter().position(|b| anchor_of(self, *b) == anchor) {
            Some(i) => {
              let id = spare.drain(..=i).next_back().expect("found");
              self.layer(id)?
            }
            None => {
              spare.clear();
              let next = key_between(Some(&key), None)?;
              let (new, change) = self.new_layer(page, block, origin, std::mem::replace(&mut key, next));
              changes.push(change);
              new
            }
          };
          if anchor.is_none() {
            self.ink_layers.insert(page, new.id);
          }
          layer = Some(new);
        }
      }
      if let Some(layer) = &mut layer {
        changes.extend(self.send(layer, block, origin, stroke, by));
      }
    }
    Ok(changes)
  }
}
