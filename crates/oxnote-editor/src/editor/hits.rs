//! What the eraser and the lasso look strokes up in. It is built in steps that the host fits in between input and
//! frames: first where every stroke lies, then the strokes themselves. A touch never waits for them: it takes in the
//! strokes near it first, so it finds what it would find later.

use std::collections::{HashMap, HashSet};

use oxnote_core::{BlockContent, BlockId, InkTool, Point, Rect, Stroke, StrokeId};
use oxnote_ink::{StrokeIndex, hit::ink_area};
use oxnote_store::Storage;

use super::{Editor, EditorError, PageCache};
use crate::geom;

/// Points taken in before the clock is read again.
const POINTS: usize = 2048;
/// The same while only the areas are noted, which is several times faster.
const POINTS_NOTED: usize = 16 * 1024;

type Key = (BlockId, StrokeId);
type Area = [f32; 4];

pub(super) struct Hits {
  index: StrokeIndex<Key>,
  /// Ink blocks that are not or only partly in it, the next one last.
  rest: Vec<BlockId>,
  /// The strokes before this one of the next block are in it.
  from: usize,
  /// Where the strokes lie, until all are in it. Some may be in it already, or gone; no others are missing once
  /// `unseen` is empty, as edits put theirs in.
  areas: Vec<(Key, Area)>,
  /// Ink blocks whose strokes are not or only partly in `areas`, the next one last.
  unseen: Vec<BlockId>,
  /// The strokes before this one of the next unseen block are in `areas`, from `areas_from` on.
  seen: usize,
  areas_from: usize,
}

impl Hits {
  pub fn insert(&mut self, key: Key, stroke: &Stroke, origin: Point) {
    self.index.insert(key, stroke, origin);
  }

  pub fn remove(&mut self, key: Key) {
    self.index.remove(key);
  }

  #[cfg(test)]
  pub fn all_noted(&self) -> bool {
    self.unseen.is_empty()
  }

  #[cfg(test)]
  pub fn len(&self) -> usize {
    self.index.len()
  }

  /// Strokes that are not in it and may reach into `area`.
  fn waiting_in(&self, area: Area) -> impl Iterator<Item = (Key, Area)> {
    let near = self.areas.iter().filter(move |(_, ink)| meet(*ink, area));
    near.filter(|(key, _)| !self.index.contains(*key)).copied()
  }

  /// Strokes of `block` came, went or changed places.
  pub fn reordered(&mut self, block: BlockId) {
    if self.rest.last() == Some(&block) {
      self.from = 0;
    }
    if self.unseen.last() == Some(&block) {
      self.seen = 0;
      self.areas.truncate(self.areas_from);
    }
  }
}

fn meet(a: Area, b: Area) -> bool {
  a[0] <= b[2] && a[2] >= b[0] && a[1] <= b[3] && a[3] >= b[1]
}

fn around(a: Point, b: Point, r: f32) -> Area {
  [a.x.min(b.x) - r, a.y.min(b.y) - r, a.x.max(b.x) + r, a.y.max(b.y) + r]
}

impl<S: Storage, C: Storage> Editor<S, C> {
  /// Whether [`Editor::start_hits`] was done for the open page and nothing has dropped its work since.
  pub fn has_hit_index(&self) -> bool {
    self.hits.is_some()
  }

  /// The user reaches for the eraser or the lasso: from now on [`Editor::go_on_hits`] makes its touches cheaper.
  pub fn start_hits(&mut self) -> Result<(), EditorError> {
    if self.page.is_none() || self.hits.is_some() {
      return Ok(());
    }
    self.cache()?;
    let order = &self.cache.as_ref().expect("built above").order;
    let (mut rest, mut strokes, mut points) = (Vec::new(), 0, 0);
    for id in order.iter().rev() {
      if let Some(BlockContent::Ink(ink)) = self.loaded(*id).map(|b| &b.block.content)
        && !ink.strokes.is_empty()
      {
        rest.push(*id);
        strokes += ink.strokes.len();
        points += ink.strokes.iter().map(|s| s.points.len()).sum::<usize>();
      }
    }
    self.hits = Some(Hits {
      index: StrokeIndex::with_capacity(strokes, points),
      unseen: rest.clone(),
      rest,
      from: 0,
      areas: Vec::with_capacity(strokes),
      seen: 0,
      areas_from: 0,
    });
    Ok(())
  }

  /// Whether [`Editor::go_on_hits`] has something to do.
  pub fn hits_waiting(&self) -> bool {
    self.hits.as_ref().is_some_and(|h| !h.rest.is_empty())
  }

  /// Takes in more strokes until `stop` says so, or all.
  pub fn go_on_hits(&mut self, stop: &mut dyn FnMut() -> bool) -> Result<(), EditorError> {
    if !self.hits_waiting() {
      return Ok(());
    }
    self.cache()?;
    let Some(mut hits) = self.hits.take() else {
      return Ok(());
    };
    if self.note_more(&mut hits, stop) {
      self.take_in_more(&mut hits, stop);
    }
    self.hits = Some(hits);
    Ok(())
  }

  /// Notes where more strokes lie; true once that is known of all.
  fn note_more(&self, hits: &mut Hits, stop: &mut dyn FnMut() -> bool) -> bool {
    let mut points = 0;
    while let Some(&id) = hits.unseen.last() {
      if let Some(BlockContent::Ink(ink)) = self.loaded(id).map(|b| &b.block.content) {
        let origin = origin_of(self.cache.as_ref(), id);
        for s in ink.strokes.iter().skip(hits.seen) {
          if points >= POINTS_NOTED {
            points = 0;
            if stop() {
              return false;
            }
          }
          hits.seen += 1;
          hits.areas.extend(ink_area(s, origin).map(|area| ((id, s.id), area)));
          // a dot costs more than its one point
          points += s.points.len() + 16;
        }
      }
      hits.unseen.pop();
      hits.seen = 0;
      hits.areas_from = hits.areas.len();
    }
    true
  }

  fn take_in_more(&self, hits: &mut Hits, stop: &mut dyn FnMut() -> bool) {
    let mut points = 0;
    while let Some(&id) = hits.rest.last() {
      if let Some(BlockContent::Ink(ink)) = self.loaded(id).map(|b| &b.block.content) {
        let origin = origin_of(self.cache.as_ref(), id);
        for s in ink.strokes.iter().skip(hits.from) {
          if points >= POINTS {
            points = 0;
            if stop() {
              return;
            }
          }
          hits.from += 1;
          if !hits.index.contains((id, s.id)) {
            hits.index.insert((id, s.id), s, origin);
            points += s.points.len();
          } else {
            points += 1;
          }
        }
      }
      hits.rest.pop();
      hits.from = 0;
    }
    hits.areas = Vec::new();
  }

  /// All of it at once, for tools and tests that have no input to keep waiting.
  pub fn prepare_hits(&mut self) -> Result<(), EditorError> {
    self.start_hits()?;
    self.go_on_hits(&mut || false)
  }

  /// Notes where the rest of the strokes lie, for a touch that comes before the steps did.
  fn look_over(&mut self) -> Result<(), EditorError> {
    self.start_hits()?;
    if self.hits.as_ref().is_none_or(|h| h.unseen.is_empty()) {
      return Ok(());
    }
    self.cache()?;
    if let Some(mut hits) = self.hits.take() {
      self.note_more(&mut hits, &mut || false);
      self.hits = Some(hits);
    }
    Ok(())
  }

  /// Makes sure that strokes within `radius` of `path` are found.
  pub(super) fn reach_hits(&mut self, path: &[Point], radius: f32) -> Result<(), EditorError> {
    self.look_over()?;
    let Some(hits) = self.hits.as_ref().filter(|h| !h.areas.is_empty()) else {
      return Ok(());
    };
    let areas: Vec<Area> = path.windows(2).map(|w| around(w[0], w[1], radius)).collect();
    let all = areas
      .iter()
      .copied()
      .reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]);
    let Some(all) = all else { return Ok(()) };
    let near: Vec<Key> = hits
      .waiting_in(all)
      .filter(|(_, ink)| areas.iter().any(|a| meet(*ink, *a)))
      .map(|(key, _)| key)
      .collect();
    for (block, id) in near {
      // looking a stroke up is slow without it
      self.ensure_stroke_index(block);
      let origin = self.origin(block)?;
      let Some((_, stroke)) = self.stroke_of(block, id) else {
        continue;
      };
      let stroke = stroke.clone();
      if let Some(hits) = &mut self.hits {
        hits.insert((block, id), &stroke, origin);
      }
    }
    Ok(())
  }

  /// Strokes touched by a capsule of `radius` around `a..b`, in no particular order: of those that
  /// [`Editor::reach_hits`] was asked for.
  pub(super) fn strokes_at(&self, a: Point, b: Point, radius: f32) -> Vec<Key> {
    let hits = self.hits.as_ref();
    hits.map_or_else(Vec::new, |h| h.index.hit_segment(a, b, radius))
  }

  /// Strokes that may lie in `rect`, each once, in no particular order.
  pub(super) fn strokes_in(&mut self, rect: Rect) -> Result<Vec<Key>, EditorError> {
    self.look_over()?;
    let hits = self.hits.as_ref().ok_or(EditorError::NoPage)?;
    let mut found = hits.index.in_rect(rect);
    let waiting = hits.waiting_in([rect.origin.x, rect.origin.y, rect.right(), rect.bottom()]);
    // a block may have gone meanwhile; so may a stroke, which the caller sees when it looks it up
    found.extend(waiting.map(|(key, _)| key).filter(|(b, _)| self.loaded(*b).is_some()));
    Ok(found)
  }

  /// Whether `f` is true for a stroke that may paint in `rect`; it gets where that paints at most. It may see one more
  /// than once.
  pub(super) fn any_stroke_in(
    &mut self,
    rect: Rect,
    mut f: impl FnMut(&Self, Key, Rect) -> bool,
  ) -> Result<bool, EditorError> {
    self.look_over()?;
    let hits = self.hits.as_ref().ok_or(EditorError::NoPage)?;
    let mut waiting = hits.waiting_in([rect.origin.x, rect.origin.y, rect.right(), rect.bottom()]);
    Ok(
      hits.index.any_in_rect(rect, |key, ink| f(self, key, ink))
        || waiting.any(|(key, [x0, y0, x1, y1])| f(self, key, Rect::new(x0, y0, x1 - x0, y1 - y0))),
    )
  }

  /// The one of `strokes`, all of them at `p`, that lies on top as drawn: the last one of the page, and highlighters
  /// below all other ink, unless a picture or PDF page hides that ink.
  pub(super) fn topmost(&mut self, strokes: Vec<Key>, p: Point) -> Result<Option<Key>, EditorError> {
    if strokes.len() < 2 {
      return Ok(strokes.first().copied());
    }
    let mut left: HashMap<BlockId, HashSet<StrokeId>> = HashMap::new();
    for (block, id) in strokes {
      left.entry(block).or_default().insert(id);
    }
    let mut marker = None;
    for id in self.cache()?.order.clone().into_iter().rev() {
      if left.is_empty() {
        break;
      }
      let hides = match self.loaded(id).map(|b| &b.block.content) {
        Some(BlockContent::Ink(ink)) => {
          let mut hits = left.remove(&id).unwrap_or_default();
          let mut strokes = ink.strokes.iter().rev();
          while !hits.is_empty()
            && let Some(s) = strokes.next()
          {
            if !hits.remove(&s.id) {
              continue;
            }
            if s.tool != InkTool::Highlighter {
              return Ok(Some((id, s.id)));
            }
            marker.get_or_insert((id, s.id));
          }
          false
        }
        Some(content) => marker.is_some() && geom::hides_ink(content),
        None => false,
      };
      if hides && self.block_rect(id)?.is_some_and(|r| geom::contains(&r, p)) {
        break;
      }
    }
    Ok(marker)
  }
}

fn origin_of(cache: Option<&PageCache>, block: BlockId) -> Point {
  cache
    .and_then(|c| c.origins.get(&block))
    .copied()
    .unwrap_or(Point::ZERO)
}
