//! A uniform grid over stroke bounds, so erasing and lasso selection only look at strokes near the pointer. Strokes
//! are filed whole: the first erase on a page builds the index, and filing every segment stalled it for 0.1 to 0.3 s
//! on huge pages.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::ops::Range;

use oxnote_core::{Point, Rect, Stroke};

use crate::hit::segment_segment;
use crate::style::radius;

/// Cell edge in points: a few handwritten letters per cell, an eraser sample touches 1 to 4 cells.
pub const CELL: f32 = 16.0;

/// Strokes over more cells than this are not filed but looked at by every query.
const MAX_CELLS: i64 = 256;

#[derive(Clone, Debug)]
struct Entry<K> {
  key: K,
  /// Slice in `StrokeIndex::pts` (page coordinates and radius per point).
  range: Range<u32>,
  /// Bounds of the points; the ink reaches up to `reach` further.
  bounds: Rect,
  reach: f32,
}

impl<K> Entry<K> {
  /// Whether the ink may touch `x0, y0, x1, y1`.
  fn near(&self, [x0, y0, x1, y1]: [f32; 4]) -> bool {
    let (b, r) = (&self.bounds, self.reach);
    !(b.origin.x - r > x1 || b.right() + r < x0 || b.origin.y - r > y1 || b.bottom() + r < y0)
  }
}

/// Strokes of one page (or ink block) by key, each filed under every grid cell its bounds touch.
#[derive(Clone, Debug)]
pub struct StrokeIndex<K> {
  /// Flat arena of `[x, y, radius]` points for all indexed strokes.
  pts: Vec<[f32; 3]>,
  cells: HashMap<(i32, i32), Vec<u32>>,
  /// Slots of strokes too large to file.
  large: Vec<u32>,
  entries: Vec<Option<Entry<K>>>,
  slots: HashMap<K, u32>,
  dead: usize,
  dead_pts: usize,
  segments: usize,
}

impl<K> Default for StrokeIndex<K> {
  fn default() -> Self {
    Self {
      pts: Vec::new(),
      cells: HashMap::new(),
      large: Vec::new(),
      entries: Vec::new(),
      slots: HashMap::new(),
      dead: 0,
      dead_pts: 0,
      segments: 0,
    }
  }
}

fn cell_of(v: f32) -> i32 {
  (v / CELL).floor().clamp(-1e9, 1e9) as i32
}

fn cell_range(x0: f32, y0: f32, x1: f32, y1: f32) -> (i32, i32, i32, i32) {
  (cell_of(x0), cell_of(y0), cell_of(x1), cell_of(y1))
}

fn segs(n: usize) -> usize {
  n.saturating_sub(1).max(usize::from(n > 0))
}

/// Cells `x0, y0, x1, y1` covers: the range and how many.
fn covered([x0, y0, x1, y1]: [f32; 4]) -> ((i32, i32, i32, i32), i64) {
  let r = cell_range(x0, y0, x1, y1);
  (r, (r.2 as i64 - r.0 as i64 + 1) * (r.3 as i64 - r.1 as i64 + 1))
}

impl<K: Copy + Eq + Hash> StrokeIndex<K> {
  pub fn new() -> Self {
    Self::default()
  }

  /// Bulk-build an index from an iterator of `(key, stroke, origin)` and shrink cell vectors to fit.
  pub fn from_strokes<'a>(iter: impl IntoIterator<Item = (K, &'a Stroke, Point)>) -> Self {
    let iter = iter.into_iter();
    let cap = iter.size_hint().0;
    let mut index = Self {
      pts: Vec::new(),
      cells: HashMap::new(),
      large: Vec::new(),
      entries: Vec::with_capacity(cap),
      slots: HashMap::with_capacity(cap),
      dead: 0,
      dead_pts: 0,
      segments: 0,
    };
    for (key, stroke, origin) in iter {
      index.insert(key, stroke, origin);
    }
    if index.dead > 0 {
      index.compact();
    }
    for list in index.cells.values_mut() {
      list.shrink_to_fit();
    }
    index.pts.shrink_to_fit();
    index.entries.shrink_to_fit();
    index.cells.shrink_to_fit();
    index.slots.shrink_to_fit();
    index
  }

  pub fn len(&self) -> usize {
    self.slots.len()
  }

  pub fn is_empty(&self) -> bool {
    self.slots.is_empty()
  }

  /// Live segments indexed.
  pub fn segment_count(&self) -> usize {
    self.segments
  }

  pub fn contains(&self, key: K) -> bool {
    self.slots.contains_key(&key)
  }

  /// Index `stroke` drawn at `origin` (its block's page position) under `key`, replacing an earlier one.
  pub fn insert(&mut self, key: K, stroke: &Stroke, origin: Point) {
    self.remove(key);
    let start = u32::try_from(self.pts.len()).expect("StrokeIndex point arena exceeds u32::MAX");
    let xy = stroke.points.xy();
    self.pts.reserve(xy.len());
    for (i, &[x, y]) in xy.iter().enumerate() {
      self.pts.push([
        x + origin.x,
        y + origin.y,
        radius(stroke.width, stroke.points.pressure_at(i)),
      ]);
    }
    let end = u32::try_from(self.pts.len()).expect("StrokeIndex point arena exceeds u32::MAX");
    let range = start..end;
    let slice = &self.pts[start as usize..end as usize];
    let bounds = Rect::bounding(slice.iter().map(|p| Point::new(p[0], p[1]))).unwrap_or_default();
    let slot = u32::try_from(self.entries.len()).expect("StrokeIndex entries exceed u32::MAX");
    let reach = slice.iter().fold(0.0, |r: f32, p| r.max(p[2]));
    self.segments += segs(slice.len());
    let entry = Entry {
      key,
      range,
      bounds,
      reach,
    };
    self.file(slot, &entry);
    self.entries.push(Some(entry));
    self.slots.insert(key, slot);
  }

  fn file(&mut self, slot: u32, e: &Entry<K>) {
    let (b, r) = (&e.bounds, e.reach);
    let ((x0, y0, x1, y1), n) = covered([b.origin.x - r, b.origin.y - r, b.right() + r, b.bottom() + r]);
    if n > MAX_CELLS {
      self.large.push(slot);
      return;
    }
    for cy in y0..=y1 {
      for cx in x0..=x1 {
        self.cells.entry((cx, cy)).or_default().push(slot);
      }
    }
  }

  /// Remove `key` from the index. Automatically compacts once dead strokes exceed both 64 and live strokes, or dead
  /// points exceed both 4096 and live points, bounding arena overhead to at most ~2x live points plus 4096 points.
  pub fn remove(&mut self, key: K) -> bool {
    let Some(slot) = self.slots.remove(&key) else {
      return false;
    };
    if let Some(e) = self.entries[slot as usize].take() {
      let n = e.range.len();
      self.segments -= segs(n);
      self.dead_pts += n;
    }
    self.dead += 1;
    let live_pts = self.pts.len() - self.dead_pts;
    if (self.dead > 64 && self.dead > self.slots.len()) || (self.dead_pts > 4096 && self.dead_pts > live_pts) {
      self.compact();
    }
    true
  }

  /// Drop stale cell entries, rebuild the flat point arena from live entries, and shrink internal tables to fit.
  pub fn compact(&mut self) {
    let old_pts = std::mem::take(&mut self.pts);
    let old_entries = std::mem::take(&mut self.entries);
    let live_entries = self.slots.len();
    let live_pts: usize = old_entries.iter().flatten().map(|e| e.range.len()).sum();
    self.pts = Vec::with_capacity(live_pts);
    self.entries = Vec::with_capacity(live_entries);
    self.cells.clear();
    self.large.clear();
    self.slots.clear();
    self.dead = 0;
    self.dead_pts = 0;
    for mut e in old_entries.into_iter().flatten() {
      debug_assert!(self.pts.len() <= u32::MAX as usize);
      let start = self.pts.len() as u32;
      self
        .pts
        .extend_from_slice(&old_pts[e.range.start as usize..e.range.end as usize]);
      debug_assert!(self.pts.len() <= u32::MAX as usize);
      let end = self.pts.len() as u32;
      e.range = start..end;
      debug_assert!(self.entries.len() <= u32::MAX as usize);
      let slot = self.entries.len() as u32;
      self.file(slot, &e);
      self.slots.insert(e.key, slot);
      self.entries.push(Some(e));
    }
    for list in self.cells.values_mut() {
      list.shrink_to_fit();
    }
    self.entries.shrink_to_fit();
    self.slots.shrink_to_fit();
    self.cells.shrink_to_fit();
  }

  pub fn clear(&mut self) {
    *self = Self::default();
  }

  /// Every stroke whose ink may touch `area` (`x0, y0, x1, y1`), once.
  fn candidates(&self, area: [f32; 4], mut f: impl FnMut(&Entry<K>)) {
    let ((x0, y0, x1, y1), n) = covered(area);
    let mut look = |e: &Entry<K>| {
      if e.near(area) {
        f(e);
      }
    };
    if n > self.entries.len() as i64 {
      self.entries.iter().flatten().for_each(look);
      return;
    }
    let mut seen = HashSet::new();
    let filed = (y0..=y1)
      .flat_map(|cy| (x0..=x1).map(move |cx| (cx, cy)))
      .filter_map(|cell| self.cells.get(&cell))
      .flatten();
    for &slot in filed.chain(&self.large) {
      if let Some(e) = &self.entries[slot as usize]
        && seen.insert(slot)
      {
        look(e);
      }
    }
  }

  /// Keys of strokes touched by a capsule of `radius_pt` around `a..b` (page points), in no particular order.
  pub fn hit_segment(&self, a: Point, b: Point, radius_pt: f32) -> Vec<K> {
    let r = radius_pt.max(0.0);
    let area = [a.x.min(b.x) - r, a.y.min(b.y) - r, a.x.max(b.x) + r, a.y.max(b.y) + r];
    let mut out = Vec::new();
    self.candidates(area, |e| {
      let pts = &self.pts[e.range.start as usize..e.range.end as usize];
      let hit = (0..segs(pts.len())).any(|i| {
        let (p, q) = (pts[i], pts[(i + 1).min(pts.len() - 1)]);
        let w = p[2].max(q[2]);
        if p[0].min(q[0]) - w > area[2]
          || p[0].max(q[0]) + w < area[0]
          || p[1].min(q[1]) - w > area[3]
          || p[1].max(q[1]) + w < area[1]
        {
          return false;
        }
        let (d, s, _) = segment_segment((p[0], p[1]), (q[0], q[1]), (a.x, a.y), (b.x, b.y));
        d <= p[2] + s * (q[2] - p[2]) + r
      });
      if hit {
        out.push(e.key);
      }
    });
    out
  }

  pub fn hit_point(&self, p: Point, radius_pt: f32) -> Vec<K> {
    self.hit_segment(p, p, radius_pt)
  }

  /// Keys of strokes whose bounds intersect `rect` (candidates for a lasso).
  pub fn in_rect(&self, rect: Rect) -> Vec<K> {
    let mut out = Vec::new();
    self.candidates([rect.origin.x, rect.origin.y, rect.right(), rect.bottom()], |e| {
      if e.bounds.origin.x <= rect.right()
        && e.bounds.right() >= rect.origin.x
        && e.bounds.origin.y <= rect.bottom()
        && e.bounds.bottom() >= rect.origin.y
      {
        out.push(e.key);
      }
    });
    out
  }

  /// Bounds of an indexed stroke's points in page coordinates.
  pub fn bounds(&self, key: K) -> Option<Rect> {
    let slot = *self.slots.get(&key)?;
    self.entries[slot as usize].as_ref().map(|e| e.bounds)
  }
}

#[cfg(test)]
mod tests {
  use std::collections::HashSet;

  use oxnote_core::{Color, InkPoint, InkTool, StrokeId};

  use super::*;
  use crate::hit::stroke_hits_segment;

  fn make_stroke(seed: u32, n: usize) -> Stroke {
    let bx = (seed % 20) as f32 * 25.0;
    let by = (seed / 20) as f32 * 25.0;
    let points = (0..n)
      .map(|i| InkPoint::with_pressure(bx + i as f32 * 2.0, by + (i as f32 * 0.5).sin() * 4.0, 0.5))
      .collect();
    Stroke {
      id: StrokeId::new(),
      tool: InkTool::Pen,
      color: Color::BLACK,
      width: 2.0,
      fit_to_curve: false,
      points,
    }
  }

  #[test]
  fn from_strokes_matches_incremental_insert() {
    let strokes: Vec<(u32, Stroke, Point)> = (0..60u32)
      .map(|k| (k, make_stroke(k, 8 + (k as usize % 7)), Point::new(5.0, -3.0)))
      .collect();
    let bulk = StrokeIndex::from_strokes(strokes.iter().map(|(k, s, o)| (*k, s, *o)));
    let mut inc = StrokeIndex::new();
    for (k, s, o) in &strokes {
      inc.insert(*k, s, *o);
    }
    assert_eq!(bulk.len(), inc.len());
    assert_eq!(bulk.segment_count(), inc.segment_count());
    for (k, _, _) in &strokes {
      assert_eq!(bulk.bounds(*k), inc.bounds(*k));
    }
    let rect = Rect::new(20.0, 10.0, 180.0, 120.0);
    let bulk_rect: HashSet<u32> = bulk.in_rect(rect).into_iter().collect();
    let inc_rect: HashSet<u32> = inc.in_rect(rect).into_iter().collect();
    assert_eq!(bulk_rect, inc_rect);
    let a = Point::new(0.0, 0.0);
    let b = Point::new(300.0, 80.0);
    let bulk_hit: HashSet<u32> = bulk.hit_segment(a, b, 3.0).into_iter().collect();
    let inc_hit: HashSet<u32> = inc.hit_segment(a, b, 3.0).into_iter().collect();
    assert_eq!(bulk_hit, inc_hit);
  }

  #[test]
  fn strokes_are_filed_whole() {
    // a page of handwriting costs a few cells per stroke, not one per segment
    let strokes: Vec<Stroke> = (0..60).map(|k| make_stroke(k, 400)).collect();
    let filed = |s: &[Stroke]| {
      let index = StrokeIndex::from_strokes(s.iter().enumerate().map(|(k, s)| (k, s, Point::ZERO)));
      (index.cells.values().map(Vec::len).sum::<usize>(), index)
    };
    let (n, index) = filed(&strokes);
    assert!(
      n < index.segment_count() / 2,
      "{n} entries for {} segments",
      index.segment_count()
    );
    // a stroke over the whole page is found through none of its cells
    let mut huge = make_stroke(0, 2);
    huge.points = [InkPoint::new(0.0, 0.0), InkPoint::new(5000.0, 5000.0)]
      .into_iter()
      .collect();
    let (n, mut index) = filed(&[huge]);
    assert_eq!(n, 0);
    assert_eq!(index.hit_point(Point::new(2500.0, 2501.0), 2.0), vec![0]);
    assert!(index.hit_point(Point::new(2500.0, 2600.0), 2.0).is_empty());
    assert!(index.remove(0));
    assert!(index.hit_point(Point::new(2500.0, 2501.0), 2.0).is_empty());
  }

  #[test]
  fn compact_rebuilds_flat_point_arena() {
    let strokes: Vec<(u32, Stroke, Point)> = (0..200u32)
      .map(|k| (k, make_stroke(k, 5 + (k as usize % 12)), Point::new(10.0, 20.0)))
      .collect();
    let mut idx = StrokeIndex::from_strokes(strokes.iter().map(|(k, s, o)| (*k, s, *o)));
    // Removing 101 of 200 triggers auto-compact (dead 101 > 64 and 101 > 99).
    for k in 0..101u32 {
      assert!(idx.remove(k));
    }
    let expected_101: usize = strokes[101..].iter().map(|(_, s, _)| s.points.len()).sum();
    assert_eq!(idx.pts.len(), expected_101);

    // Removing 65 more (total 166 removed, 34 left) triggers a second auto-compact (dead 65 > 64 and 65 > 34).
    for k in 101..166u32 {
      assert!(idx.remove(k));
    }
    let remaining = &strokes[166..];
    let expected_pts: usize = remaining.iter().map(|(_, s, _)| s.points.len()).sum();
    assert_eq!(idx.len(), remaining.len());
    assert_eq!(idx.pts.len(), expected_pts);

    for (k, s, o) in remaining {
      let expected_bounds = Rect::bounding(s.points.iter().map(|p| Point::new(p.x + o.x, p.y + o.y))).unwrap();
      assert_eq!(idx.bounds(*k), Some(expected_bounds));
    }
    for k in 0..166u32 {
      assert_eq!(idx.bounds(k), None);
    }

    // Verify hit_segment and in_rect match brute force over surviving strokes
    let a = Point::new(10.0, 180.0);
    let b = Point::new(500.0, 260.0);
    let r = 4.0;
    let got_hit: HashSet<u32> = idx.hit_segment(a, b, r).into_iter().collect();
    let expected_hit: HashSet<u32> = remaining
      .iter()
      .filter(|(_, s, o)| stroke_hits_segment(s, *o, a, b, r))
      .map(|(k, _, _)| *k)
      .collect();
    assert_eq!(got_hit, expected_hit);

    let rect = Rect::new(50.0, 150.0, 300.0, 150.0);
    let got_rect: HashSet<u32> = idx.in_rect(rect).into_iter().collect();
    let expected_rect: HashSet<u32> = remaining
      .iter()
      .filter(|(_, s, o)| {
        let b = Rect::bounding(s.points.iter().map(|p| Point::new(p.x + o.x, p.y + o.y))).unwrap();
        b.origin.x <= rect.right()
          && b.right() >= rect.origin.x
          && b.origin.y <= rect.bottom()
          && b.bottom() >= rect.origin.y
      })
      .map(|(k, _, _)| *k)
      .collect();
    assert_eq!(got_rect, expected_rect);
  }

  #[test]
  fn dead_points_trigger_compaction_and_shrink_tables() {
    let mut idx = StrokeIndex::new();
    // 10 strokes of 1000 points each: removing 6 leaves 4000 live vs 6000 dead (> 4096), while dead strokes (6 <= 64).
    for k in 0..10u32 {
      idx.insert(k, &make_stroke(k, 1000), Point::ZERO);
    }
    assert_eq!(idx.pts.len(), 10_000);
    for k in 0..6u32 {
      assert!(idx.remove(k));
    }
    assert_eq!(idx.len(), 4);
    assert_eq!(idx.pts.len(), 4_000);
    assert_eq!(idx.dead_pts, 0);
    assert_eq!(idx.entries.capacity(), 4);
    assert!(idx.slots.capacity() <= 8);
  }
}
