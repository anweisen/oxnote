//! Changed blocks shown without preparing the page again ([`Canvas::update_blocks`]).

use std::collections::{HashMap, HashSet};

use oxnote_core::{
  AssetId, Block, BlockContent, BlockId, PageContext, PageId, Point, Rect, Stroke, StrokeId, TextItem,
};

use crate::parts::{Edges, Followup, Part, PartKind};
use crate::scene::Scene;
use crate::{Canvas, render};

/// Strokes above the page beyond which it is worth preparing it again: each new one sends all of them.
const MOST_ADDED: usize = 256;

/// A block of the page shown as it is now; without `now` it is gone.
#[derive(Clone, Copy, Debug)]
pub struct BlockChange<'a> {
  pub id: BlockId,
  pub now: Option<PlacedBlock<'a>>,
}

#[derive(Clone, Copy, Debug)]
pub struct PlacedBlock<'a> {
  pub block: &'a Block,
  /// Where it is on the page: its position plus what it is anchored to.
  pub origin: Point,
  /// The block drawn right before it.
  pub below: Option<BlockId>,
}

/// How far a change is shown.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Shown {
  /// As a page prepared now would.
  Exactly,
  /// Not, or not quite: the page has to be prepared again.
  Roughly,
  /// It lies on a block that the canvas does not know yet.
  Unplaced,
}

impl Canvas {
  /// Shows blocks of `page` as they are now, each laid out alone: what that costs depends on the block, not on the page.
  /// Strokes that came or went are told first ([`Canvas::update_strokes`]), and `changes` also has the blocks of
  /// [`Canvas::added_blocks`]: whether what was drawn above the page lies there in its block depends on their strokes.
  ///
  /// Returns whether the page has to be prepared again to look as it should: a change of one block cannot show
  /// everything (ink that moves with its block, a picture the page did not have, PDF pages, content above strokes that
  /// are drawn on top until then). While another page is shown nothing happens; the host tells the blocks changed since
  /// a page was handed to a [`crate::PagePreparer`] again once that is shown.
  pub fn update_blocks(
    &mut self,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    page: PageId,
    context: &dyn PageContext,
    changes: &[BlockChange<'_>],
  ) -> bool {
    if self.scene.as_ref().and_then(|s| s.page) != Some(page) {
      return false;
    }
    let mut todo = Followup::default();
    let mut exact = true;
    for c in changes.iter().filter(|c| c.now.is_none()) {
      exact &= self.remove_block(device, queue, c.id, &mut todo);
    }
    let mut reordered = false;
    let mut in_order = HashSet::new();
    for (id, now) in changes.iter().filter_map(|c| Some((c.id, c.now?))) {
      if let BlockContent::Ink(ink) = &now.block.content
        && let Some(moved) = self.order_added(id, &ink.strokes)
      {
        in_order.insert(id);
        reordered |= moved;
      }
    }
    if reordered {
      self.upload_added(device, queue, None);
    }
    let mut waiting: Vec<_> = changes.iter().filter_map(|c| Some((c.id, c.now?))).collect();
    loop {
      let before = waiting.len();
      waiting.retain(|(id, now)| match self.place_block(*id, now, context, &mut todo) {
        Shown::Unplaced => true,
        shown => {
          exact &= shown == Shown::Exactly;
          false
        }
      });
      if waiting.is_empty() || waiting.len() == before {
        break;
      }
    }
    self.refit();
    if let Some(scene) = &self.scene {
      self.renderer.update_blocks(device, queue, scene, &todo);
    }
    self.plan = None;
    !(exact && waiting.is_empty() && self.added_in_place(&in_order))
  }

  /// The blocks of strokes drawn above the page until it is prepared again.
  pub fn added_blocks(&self) -> Vec<BlockId> {
    let blocks: HashSet<_> = self.added.iter().map(|a| a.key.0).collect();
    blocks.into_iter().collect()
  }

  /// Puts the strokes of ink block `id` that are drawn above the page in the order of `strokes`; whether that moved
  /// any, or `None` if others of the block belong above them.
  fn order_added(&mut self, id: BlockId, strokes: &[Stroke]) -> Option<bool> {
    let own: Vec<usize> = (0..self.added.len()).filter(|i| self.added[*i].key.0 == id).collect();
    let last = &strokes[strokes.len().checked_sub(own.len())?..];
    let place: HashMap<StrokeId, usize> = last.iter().enumerate().map(|(i, s)| (s.id, i)).collect();
    let mut places = own.iter().map(|i| place.get(&self.added[*i].key.1).copied());
    let places: Vec<usize> = places.by_ref().collect::<Option<_>>()?;
    if places.is_sorted() {
      return Some(false);
    }
    let mut all: Vec<_> = std::mem::take(&mut self.added).into_iter().map(Some).collect();
    let mut sorted: Vec<_> = own.iter().zip(places).map(|(i, p)| (p, all[*i].take())).collect();
    sorted.sort_by_key(|s| s.0);
    for (i, (_, a)) in own.into_iter().zip(sorted) {
      all[i] = a;
    }
    self.added = all.into_iter().flatten().collect();
    Some(true)
  }

  fn remove_block(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, id: BlockId, todo: &mut Followup) -> bool {
    let Some(scene) = &mut self.scene else { return false };
    let Some(at) = scene.part_of(id) else { return true };
    let free = !scene.anchors(id);
    match scene.parts[at].kind {
      PartKind::Fixed => return false,
      PartKind::Loose => {
        scene.take_part(at, todo);
      }
      PartKind::Ink { .. } => {
        let keys: Vec<_> = scene.strokes.keys().filter(|k| k.0 == id).copied().collect();
        let gone: Vec<_> = keys.iter().filter_map(|k| scene.strokes.remove(k)).collect();
        scene.hidden_strokes.extend(&keys);
        scene.erased.extend(keys.into_iter().zip(gone.iter().cloned()));
        scene.ink_origins.remove(&id);
        scene.blocks.remove(&id);
        // its commands stay: ink blocks after it may go on with them
        let part = &mut scene.parts[at];
        (part.gone, part.block, part.bounds) = (part.block, None, Edges::default());
        part.anchor = None;
        self.renderer.hide(queue, &gone, None);
        let n = self.added.len();
        self.added.retain(|a| a.key.0 != id);
        if self.added.len() != n {
          self.upload_added(device, queue, None);
        }
      }
    }
    free
  }

  fn place_block(
    &mut self,
    id: BlockId,
    now: &PlacedBlock<'_>,
    context: &dyn PageContext,
    todo: &mut Followup,
  ) -> Shown {
    let Some(scene) = &mut self.scene else {
      return Shown::Roughly;
    };
    let old = scene.part_of(id);
    let is_ink = matches!(now.block.content, BlockContent::Ink(_));
    let fixed = |p: &Part| p.kind == PartKind::Fixed || p.is_ink() != is_ink;
    if holds_fixed(&now.block.content) || old.is_some_and(|i| fixed(&scene.parts[i])) {
      return Shown::Roughly;
    }
    if now.below.is_some_and(|b| scene.part_of(b).is_none()) {
      return Shown::Unplaced;
    }
    let moved = old.is_none_or(|i| scene.parts[i].origin != now.origin);
    if moved && scene.anchors(id) {
      return Shown::Roughly;
    }
    let in_place = old.filter(|i| {
      let below = scene.parts[..*i].iter().rev().find_map(|p| p.block);
      below == now.below
    });
    if let BlockContent::Ink(ink) = &now.block.content {
      if old.is_some() {
        return match in_place {
          Some(_) if !moved => Shown::Exactly,
          _ => Shown::Roughly,
        };
      }
      // one that was taken away and is back
      let gone = scene.parts.iter().position(|p| p.gone == Some(id));
      if let Some(i) = gone {
        let part = &scene.parts[i];
        let below = scene.parts[..i].iter().rev().find_map(|p| p.block);
        if part.origin != now.origin || below != now.below {
          return Shown::Roughly;
        }
        let own = self.added.iter().filter(|a| a.key.0 == id).count();
        let below = ink.strokes.len().saturating_sub(own);
        let shown = |s: &Stroke| scene.strokes.contains_key(&(id, s.id));
        if !ink.strokes[..below].iter().all(shown) {
          return Shown::Roughly;
        }
        let part = &mut scene.parts[i];
        (part.block, part.gone, part.shrunk) = (Some(id), None, true);
        part.anchor = Part::anchor_of(now.block);
        scene.ink_origins.insert(id, now.origin);
        return Shown::Exactly;
      }
      // a layer that began since the page was prepared: all its strokes are drawn above the page
      let own = || self.added.iter().filter(|a| a.key.0 == id);
      if own().count() != ink.strokes.len() {
        return Shown::Roughly;
      }
      let Some(at) = scene.after(now.below) else {
        return Shown::Roughly;
      };
      let mut bounds = Edges::default();
      own().filter_map(|a| a.bounds).for_each(|b| bounds.add(b));
      scene.put_ink(at, now, bounds);
      return Shown::Exactly;
    }

    let mut pictures = Vec::new();
    crate::block_images(now.block, &|_| true, &mut pictures);
    let known = |a: &AssetId| {
      scene.image_infos.contains_key(a) || scene.images_missing.contains(a) || context.asset(*a).is_none()
    };
    if !pictures.iter().all(|(a, _)| known(a)) {
      return Shown::Roughly;
    }
    if in_place.is_none() && scene.after(now.below).is_none() {
      return Shown::Roughly;
    }
    let Some(laid) = scene.lay_out(old, now, context, &mut self.fonts) else {
      return Shown::Roughly;
    };
    let mut changed: HashSet<AssetId> = HashSet::new();
    let before = old.map_or(&[][..], |i| &scene.parts[i].pictures);
    if before != pictures {
      changed.extend(before.iter().chain(&pictures).map(|p| p.0));
    }
    if let Some(i) = old {
      scene.take_part(i, todo);
    }
    let at = in_place.or_else(|| scene.after(now.below));
    scene.put_part(at.expect("looked for above"), laid, todo);
    // pictures are decoded for the largest size the page shows them at
    let same_side = |a: &AssetId| {
      let sides = scene.parts.iter().flat_map(|p| &p.pictures).filter(|p| p.0 == *a);
      let largest = sides.map(|p| p.1).reduce(|a, b| a.zip(b).map(|(a, b)| a.max(b)));
      let info = scene.image_infos.get(a);
      largest.is_none_or(|side| info.is_none_or(|i| i.max_side == self.prep.cap(side)))
    };
    match changed.iter().all(same_side) {
      true => Shown::Exactly,
      false => Shown::Roughly,
    }
  }

  /// The bounds of the page again, those of ink that lost strokes at its edge from what is left.
  fn refit(&mut self) {
    let Some(scene) = &mut self.scene else { return };
    let mut shrunk: HashMap<BlockId, Edges> = HashMap::new();
    for p in scene.parts.iter_mut().filter(|p| p.shrunk) {
      p.shrunk = false;
      shrunk.extend(p.block.map(|b| (b, Edges::default())));
    }
    if !shrunk.is_empty() {
      let mut add = |key: &(BlockId, StrokeId), bounds: Option<Rect>| {
        if let (Some(e), Some(b)) = (shrunk.get_mut(&key.0), bounds) {
          e.add(b);
        }
      };
      scene.strokes.iter().for_each(|(k, s)| add(k, s.bounds));
      self.added.iter().for_each(|a| add(&a.key, a.bounds));
      for p in &mut scene.parts {
        if let Some(e) = p.block.and_then(|b| shrunk.get(&b)) {
          p.bounds = *e;
        }
      }
    }
    scene.fit();
    // of a layer that waits for the page to be prepared again
    let known: HashSet<BlockId> = scene.parts.iter().filter_map(|p| p.block).collect();
    for b in self
      .added
      .iter()
      .filter(|a| !known.contains(&a.key.0))
      .filter_map(|a| a.bounds)
    {
      scene.edges.add(b);
    }
    scene.bounds = scene.edges.rect();
  }

  /// Whether the strokes drawn above the page would look the same in their blocks.
  fn added_in_place(&self, in_order: &HashSet<BlockId>) -> bool {
    let Some(scene) = &self.scene else { return true };
    if self.added.len() > MOST_ADDED || self.added.iter().any(|a| !in_order.contains(&a.key.0)) {
      return false;
    }
    let mut blocks: HashMap<BlockId, Vec<(Rect, bool)>> = HashMap::new();
    for a in &self.added {
      let strokes = blocks.entry(a.key.0).or_default();
      strokes.extend(a.bounds.map(|b| (b, a.highlighter)));
    }
    blocks.into_iter().all(|(block, strokes)| {
      let Some(at) = scene.part_of(block) else { return false };
      let mut all = Edges::default();
      strokes.iter().for_each(|s| all.add(s.0));
      let Some(all) = all.rect() else { return true };
      scene.parts[at + 1..].iter().all(|p| {
        let Some(above) = p.bounds.rect().filter(|r| render::intersects(*r, all)) else {
          return true;
        };
        // highlighter ink lies below all ink and text anyway
        let covers = |s: &(Rect, bool)| (!s.1 || p.hides_highlighter()) && render::intersects(above, s.0);
        !strokes.iter().any(covers)
      })
    })
  }
}

/// Whether a block is only laid out with the page.
fn holds_fixed(content: &BlockContent) -> bool {
  match content {
    BlockContent::PdfPage(_) => true,
    BlockContent::Text(t) => {
      let mut found = false;
      t.walk(&mut |item| found |= matches!(item, TextItem::Ink(_)));
      found
    }
    BlockContent::Image(_) | BlockContent::Ink(_) | BlockContent::File(_) => false,
  }
}

impl Scene {
  /// Whether another block is anchored to `id`.
  fn anchors(&self, id: BlockId) -> bool {
    self.parts.iter().any(|p| p.anchor == Some(id))
  }

  /// Where a part right above `below` goes in; `None` between ink that is drawn at once.
  fn after(&self, below: Option<BlockId>) -> Option<usize> {
    let first = below.map_or(Some(0), |b| self.part_of(b))? + 1;
    // ink blocks that are gone left theirs behind
    let gone = self.parts[first..].iter().take_while(|p| p.block.is_none()).count();
    (first..=first + gone).find(|at| self.opens(*at))
  }
}
