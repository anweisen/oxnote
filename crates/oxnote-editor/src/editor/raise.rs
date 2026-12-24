//! A selection of more than ink that something above it would hide where it is dropped goes on top as a whole (M18-6).

use std::cmp::Ordering;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use oxnote_core::{Anchor, BlockContent, BlockId, PageId, PdfPageRef, Point, Rect, Stroke, StrokeId};
use oxnote_ink::{FastMap, FastSet};
use oxnote_store::{Storage, key_above, key_between};

use super::lift::{Moving, inside, moved};
use super::{Editor, EditorError, Item};
use crate::change::{Change, Placed};
use crate::geom;

/// Raising makes keys longer; before one gets longer than this they begin with short ones again.
const LONGEST_KEY: usize = 48;

/// A block of the selection, or one that is anchored to such a block.
struct Member {
  place: usize,
  id: BlockId,
  /// Where it was; `None` for an empty ink block.
  rect: Option<Rect>,
  /// The selected block that takes it along.
  carrier: Option<BlockId>,
  selected: bool,
  goes: bool,
}

/// What goes on top, from below.
enum Step {
  Block(usize),
  /// Strokes that stay with each other and one anchor.
  Ink(Range<usize>),
}

/// A block and its place in the drawing order.
type At = (usize, Rect);

fn above(at: &[At], place: usize) -> impl Iterator<Item = &Rect> {
  at.iter().filter(move |h| h.0 > place).map(|h| &h.1)
}

/// Whether they share more than an edge.
fn covers(a: &Rect, b: &Rect) -> bool {
  a.origin.x < b.right() && b.origin.x < a.right() && a.origin.y < b.bottom() && b.origin.y < a.bottom()
}

impl<S: Storage, C: Storage> Editor<S, C> {
  /// What moves the selection by `by` onto the top of the page, in the order it has, if a block above it that does not
  /// move with it newly lies on a part of it there, or hides all of a part, and if nothing that lay on it and stays
  /// gets hidden by that. What is anchored to a selected block goes with it. Pictures set as background stay in their
  /// places, as does what a picture that stays hides completely, unless it lies on something that goes. Empty if all
  /// keep their places.
  pub(super) fn raise_selection(
    &mut self,
    page: PageId,
    by: Point,
    moving: &Moving,
  ) -> Result<Vec<Change>, EditorError> {
    let Some(mut before) = self.selection_bounds()? else {
      return Ok(Vec::new());
    };
    let cache = self.cache()?;
    let at = |places: &[usize]| places.iter().map(|i| (*i, cache.order[*i])).collect::<Vec<_>>();
    let (hiding, anchored) = (at(&cache.hiding), at(&cache.anchored));
    let selected = self.places(moving.iter().copied());
    // most drops are beside all pictures above: no more than a look at the rectangles
    let mut pictures: Vec<At> = Vec::with_capacity(hiding.len());
    for (i, id) in &hiding {
      if !moving.contains(id) {
        pictures.extend(self.block_rect(*id)?.map(|r| (*i, r)));
      }
    }
    let below_one = |place: usize, r: Rect| above(&pictures, place).any(|p| covers(p, &moved(r, by)));
    let mut near = below_one(self.lowest(&selected), before);
    for (i, id) in &anchored {
      if near || pictures.is_empty() {
        break;
      }
      near = self.block_rect(*id)?.is_some_and(|r| below_one(*i, r));
    }
    if !near {
      return Ok(Vec::new());
    }
    let mut group = Vec::new();
    for (place, id) in selected {
      group.push(self.member(place, id, self.carrier(moving, id), true)?);
    }
    for (place, id) in anchored {
      if !moving.contains(&id)
        && let Some(carrier) = self.carrier(moving, id)
      {
        let m = self.member(place, id, Some(carrier), false)?;
        before = m.rect.map_or(before, |r| before.union(&r));
        group.push(m);
      }
    }
    let members: FastMap<BlockId, usize> = group.iter().enumerate().map(|(i, m)| (m.id, i)).collect();

    // what may hide some of it now, and then
    let after = moved(before, by);
    let (mut now, mut then): (Vec<At>, Vec<At>) = (Vec::new(), Vec::new());
    for (i, id) in hiding {
      if !members.contains_key(&id)
        && let Some(r) = self.block_rect(id)?
      {
        now.extend(covers(&r, &before).then_some((i, r)));
        then.extend(covers(&r, &after).then_some((i, r)));
      }
    }

    let background = |ed: &Self, id: BlockId| {
      let content = ed.loaded(id).map(|b| &b.block.content);
      matches!(content, Some(BlockContent::Image(i)) if i.background)
    };
    let hides = |ed: &Self, id: BlockId| ed.loaded(id).is_some_and(|b| geom::hides_ink(&b.block.content));
    let mut own: Vec<At> = Vec::new();
    for m in &group {
      if let Some(r) = m.rect.filter(|_| hides(self, m.id)) {
        // one in the background stays below, and with it what it hides
        if background(self, m.id) { &mut now } else { &mut own }.push((m.place, r));
      }
    }
    // the selected blocks come first, from below
    let lies_on = |group: &[Member], place: usize, r: &Rect| {
      let on = |m: &Member| m.goes && m.place < place && m.rect.is_some_and(|b| covers(&b, r));
      group.iter().any(on)
    };
    for i in 0..group.len() {
      let m = &group[i];
      let goes = match m.carrier.filter(|_| !m.selected) {
        Some(carrier) => group[members[&carrier]].goes,
        None => m
          .rect
          .is_none_or(|r| !above(&now, m.place).any(|h| inside(h, &r)) || lies_on(&group[..i], m.place, &r)),
      };
      group[i].goes = goes && !background(self, m.id);
    }

    let hidden_now = |place: usize, r: &Rect| above(&now, place).chain(above(&own, place)).any(|h| inside(h, r));
    // one that lay on a part before and still shows some of it changes nothing
    let runs_into = |place: usize, r: &Rect| {
      let there = moved(*r, by);
      let mut new = above(&then, place).filter(|h| covers(h, &there) && (!covers(h, r) || inside(h, &there)));
      new.next().is_some() && !hidden_now(place, r)
    };
    let stroke_goes = |place: usize, r: &Rect| !above(&now, place).any(|h| inside(h, r)) || lies_on(&group, place, r);
    let selected = self.selection.iter().filter_map(|i| match i {
      Item::Stroke(b, s) if !members.contains_key(b) => Some(*s),
      _ => None,
    });
    let selected: FastSet<StrokeId> = selected.collect();
    let visible = group.iter().filter(|m| m.goes);
    let mut raise = visible
      .filter_map(|m| Some((m.place, m.rect?)))
      .any(|(i, r)| runs_into(i, &r));
    if !raise && !selected.is_empty() {
      // only those that end up below a picture are looked at
      let back = Point::new(-by.x, -by.y);
      let mut below = FastSet::default();
      for (_, h) in &then {
        self.any_stroke_in(moved(*h, back), |_, (block, id), _| {
          if selected.contains(&id) {
            below.insert((block, id));
          }
          false
        })?;
      }
      for (block, id) in below {
        self.ensure_stroke_index(block);
        let origin = self.origin(block)?;
        let painted = self.stroke_of(block, id).and_then(|(_, s)| geom::painted(s));
        if let Some((place, r)) = self.place(block).zip(painted.map(|r| moved(r, origin)))
          && stroke_goes(place, &r)
          && runs_into(place, &r)
        {
          raise = true;
          break;
        }
      }
    }
    if !raise || self.hides_what_lies_on(&group, &selected, &now, &own, by)? {
      return Ok(Vec::new());
    }

    let (at, mut strokes) = self.selected_at()?;
    let at: FastMap<BlockId, usize> = at.into_iter().map(|(i, b)| (b, i)).collect();
    strokes.retain(|(b, origin, s)| {
      if members.contains_key(b) {
        return false;
      }
      let painted = (!now.is_empty()).then(|| geom::painted(s)).flatten();
      let place = at.get(b).copied().unwrap_or(usize::MAX);
      painted.is_none_or(|r| stroke_goes(place, &moved(r, *origin)))
    });
    group.sort_unstable_by_key(|m| m.place);
    self.put_on_top(page, by, &group, strokes, &at)
  }

  /// Whether `group`, moved by `by`, would hide on top something that stays, lay on a part of it and was in sight. A
  /// picture that would hide all of such a part does not count: one of the two has to be below. `now` and `own` are
  /// what hides something before the move.
  fn hides_what_lies_on(
    &mut self,
    group: &[Member],
    selected: &FastSet<StrokeId>,
    now: &[At],
    own: &[At],
    by: Point,
  ) -> Result<bool, EditorError> {
    let (mut on, mut over): (Vec<At>, Vec<At>) = (Vec::new(), Vec::new());
    for m in group {
      if let Some((r, b)) = m.rect.zip(self.loaded(m.id))
        && !matches!(b.block.content, BlockContent::Ink(_))
      {
        on.push((m.place, r));
        over.extend((m.goes && geom::hides_ink(&b.block.content)).then(|| (m.place, moved(r, by))));
      }
    }
    if over.is_empty() {
      return Ok(false);
    }
    let vanishes = |place: usize, r: &Rect, hides: bool| {
      let mut below = on.iter().filter(|m| m.0 < place);
      let mut hidden = over.iter().filter(|m| m.0 < place && covers(&m.1, r));
      below.any(|m| covers(&m.1, r))
        && hidden.any(|m| !(hides && inside(r, &m.1)))
        && !above(now, place).chain(above(own, place)).any(|h| inside(h, r))
        // hidden without going on top
        && !above(&over, place).any(|h| inside(h, r))
    };
    let members: FastSet<BlockId> = group.iter().map(|m| m.id).collect();
    let cache = self.cache()?;
    let solid: Vec<(usize, BlockId)> = cache.solid.iter().map(|i| (*i, cache.order[*i])).collect();
    for (place, id) in solid {
      if !members.contains(&id)
        && let Some(r) = self.block_rect(id)?
        && vanishes(
          place,
          &r,
          self.loaded(id).is_some_and(|b| geom::hides_ink(&b.block.content)),
        )
      {
        return Ok(true);
      }
    }
    let mut places: FastMap<BlockId, Option<usize>> = FastMap::default();
    for (_, r) in &over {
      let found = self.any_stroke_in(*r, |ed, (block, id), ink| {
        let place = *places.entry(block).or_insert_with(|| ed.place(block));
        let near = place.is_some_and(|place| vanishes(place, &ink, false));
        // that may be a little too large, and the stroke may be gone
        let painted = || {
          let origin = ed.cache.as_ref()?.origins.get(&block)?;
          geom::painted(ed.stroke_of(block, id)?.1).map(|r| moved(r, *origin))
        };
        near
          && !members.contains(&block)
          && !selected.contains(&id)
          && place
            .zip(painted())
            .is_some_and(|(place, r)| vanishes(place, &r, false))
      })?;
      if found {
        return Ok(true);
      }
    }
    Ok(false)
  }

  fn member(
    &mut self,
    place: usize,
    id: BlockId,
    carrier: Option<BlockId>,
    selected: bool,
  ) -> Result<Member, EditorError> {
    let rect = if self.is_empty_ink(id) {
      None
    } else {
      self.block_rect(id)?
    };
    Ok(Member {
      place,
      id,
      rect,
      carrier,
      selected,
      goes: false,
    })
  }

  /// The place of the lowest thing selected.
  fn lowest(&self, blocks: &[(usize, BlockId)]) -> usize {
    let mut lowest: Option<(&str, BlockId)> = None;
    let mut last = None;
    for item in &self.selection {
      if let Item::Stroke(b, _) = *item
        && last.replace(b) != Some(b)
        && let Some(state) = self.loaded(b)
      {
        let key = (state.pos.as_str(), b);
        lowest = Some(lowest.map_or(key, |l| l.min(key)));
      }
    }
    let ink = lowest.and_then(|(_, b)| self.place(b));
    blocks.iter().map(|b| b.0).chain(ink).min().unwrap_or(0)
  }

  /// Puts what goes of `group`, in drawing order, and `strokes` on top of the page, moved by `by`.
  fn put_on_top(
    &mut self,
    page: PageId,
    by: Point,
    group: &[Member],
    strokes: Vec<(BlockId, Point, Stroke)>,
    at: &FastMap<BlockId, usize>,
  ) -> Result<Vec<Change>, EditorError> {
    let anchor_of = |ed: &Self, b: BlockId| ed.loaded(b).and_then(|b| b.block.anchor);
    let mut steps = Vec::new();
    let mut blocks = (0..group.len()).filter(|i| group[*i].goes).peekable();
    let mut i = 0;
    while i < strokes.len() || blocks.peek().is_some() {
      let next = strokes.get(i).map_or(usize::MAX, |s| at[&s.0]);
      if let Some(b) = blocks.next_if(|b| group[*b].place < next) {
        steps.push(Step::Block(b));
        continue;
      }
      let (start, anchor) = (i, anchor_of(self, strokes[i].0));
      let end = blocks.peek().map_or(usize::MAX, |b| group[*b].place);
      let mut last = None;
      while let Some((b, ..)) = strokes.get(i)
        && (last == Some(*b) || (at[b] < end && anchor_of(self, *b) == anchor))
      {
        last = Some(*b);
        i += 1;
      }
      steps.push(Step::Ink(start..i));
    }

    // empty layers on top, which undo leaves, are used again
    let mut spare = Vec::new();
    let mut top = String::new();
    for b in self.cache()?.order.clone().into_iter().rev() {
      let Some(state) = self.loaded(b) else { continue };
      if !self.is_empty_ink(b) {
        top.clone_from(&state.pos);
        break;
      }
      if group.iter().all(|m| m.id != b) {
        spare.push((state.pos.clone(), b));
      }
    }
    spare.reverse();
    let keys = self.keys_on_top(&top, &steps, group, &strokes);
    let anchors = self.anchors_kept(group);

    let mut changes = Vec::with_capacity(group.len() + strokes.len() + steps.len());
    for m in group.iter().filter(|m| !m.goes) {
      if let Some(anchor) = anchors.get(&m.id) {
        changes.extend(self.place_member(page, m, None, Some(*anchor), by));
      }
    }
    let mut below = top;
    for (n, step) in steps.iter().enumerate() {
      let later = steps[n + 1..].iter().position(|s| matches!(s, Step::Block(_)));
      let next = keys.as_ref().and_then(|k| Some(k[n + 1 + later?].as_str()));
      let key = match &keys {
        Some(keys) if keys[n] > below => keys[n].clone(),
        Some(_) => key_between(Some(&below), next)?,
        None => key_between(Some(&below), None)?,
      };
      let range = match step {
        Step::Block(i) => {
          let anchor = anchors.get(&group[*i].id).copied();
          changes.extend(self.place_member(page, &group[*i], Some(key.clone()), anchor, by));
          below = key;
          continue;
        }
        Step::Ink(range) => range.clone(),
      };
      let (first, origin, _) = strokes[range.start];
      let anchor = anchor_of(self, first);
      let fits = |(pos, b): &(String, BlockId)| {
        let end = next.map_or(later.is_none(), |n| pos.as_str() < n);
        *pos > below && end && anchor_of(self, *b) == anchor
      };
      let mut layer = match spare.iter().position(fits) {
        Some(i) => {
          let (pos, id) = spare.swap_remove(i);
          below = pos;
          self.layer(id)?
        }
        None => {
          let (layer, change) = self.new_layer(page, first, origin, key.clone());
          changes.push(change);
          below = key;
          layer
        }
      };
      if anchor.is_none() {
        self.ink_layers.insert(page, layer.id);
      }
      let mut source = None;
      for (block, origin, stroke) in &strokes[range] {
        if source.replace(*block) != Some(*block) {
          self.ensure_stroke_index(*block);
        }
        changes.extend(self.send(&mut layer, *block, *origin, stroke.clone(), by));
      }
    }
    Ok(changes)
  }

  /// The order keys of `steps`, made from the ones they have: whatever another device puts on top at the same time is
  /// above them, and if it raises some of the same things, too, those keep their order. `None` if one gets too long.
  fn keys_on_top(
    &self,
    top: &str,
    steps: &[Step],
    group: &[Member],
    strokes: &[(BlockId, Point, Stroke)],
  ) -> Option<Vec<String>> {
    let key = |step: &Step| {
      let from = match step {
        Step::Block(i) => group[*i].id,
        Step::Ink(range) => strokes[range.end - 1].0,
      };
      let key = key_above(top, &self.loaded(from)?.pos).ok()?;
      (key.len() <= LONGEST_KEY).then_some(key)
    };
    let keys: Vec<String> = steps.iter().map(key).collect::<Option<_>>()?;
    keys.is_sorted_by(|a, b| a.cmp(b) == Ordering::Less).then_some(keys)
  }

  /// An anchor to a PDF page means the lowest block that shows the page. If that one goes above another one, what is
  /// anchored to it gets it as its anchor instead.
  fn anchors_kept(&self, group: &[Member]) -> HashMap<BlockId, Anchor> {
    let page_of = |id: BlockId| match self.loaded(id).map(|b| &b.block.content) {
      Some(BlockContent::PdfPage(p)) => Some(p.page),
      _ => None,
    };
    let going: HashMap<BlockId, PdfPageRef> = group
      .iter()
      .filter(|m| m.goes)
      .filter_map(|m| Some((m.id, page_of(m.id)?)))
      .collect();
    if going.is_empty() {
      return HashMap::new();
    }
    let mut stays: HashMap<PdfPageRef, bool> = HashMap::new();
    for id in self.cache.iter().flat_map(|c| &c.order) {
      if let Some(page) = page_of(*id) {
        *stays.entry(page).or_default() |= !going.contains_key(id);
      }
    }
    let kept = group.iter().filter_map(|m| {
      let Some(Anchor::PdfPage { page }) = self.loaded(m.id)?.block.anchor else {
        return None;
      };
      let block = *self.cache.as_ref()?.printouts.get(&page)?;
      (going.contains_key(&block) && stays[&page]).then_some((m.id, Anchor::Block { block }))
    });
    kept.collect()
  }

  fn place_member(
    &self,
    page: PageId,
    m: &Member,
    pos: Option<String>,
    anchor: Option<Anchor>,
    by: Point,
  ) -> Option<Change> {
    let from = self.placed(m.id)?;
    let mut to = Placed::clone(&from);
    to.pos = pos.unwrap_or(to.pos);
    to.block.anchor = anchor.or(to.block.anchor);
    if m.carrier.is_none() {
      let at = to.block.position;
      to.block.position = Point::new(at.x + by.x, at.y + by.y);
    }
    Some(Change::Block {
      id: m.id,
      page,
      from: Some(from),
      to: Some(Arc::new(to)),
    })
  }
}
