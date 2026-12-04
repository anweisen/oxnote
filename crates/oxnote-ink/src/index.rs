//! A uniform grid over stroke segments, so erasing and lasso selection only look at strokes near the pointer.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;

use oxnote_core::{Point, Rect, Stroke};

use crate::hit::segment_segment;
use crate::style::radius;

/// Cell edge in points: a few handwriting segments per cell, an eraser sample touches 1 to 4 cells.
pub const CELL: f32 = 16.0;

#[derive(Clone, Debug)]
struct Entry<K> {
  key: K,
  /// Page coordinates and radius per point.
  pts: Vec<[f32; 3]>,
  bounds: Rect,
}

/// Strokes of one page (or ink block) by key, each segment filed under every grid cell its capsule touches.
#[derive(Clone, Debug)]
pub struct StrokeIndex<K> {
  cells: HashMap<(i32, i32), Vec<(u32, u32)>>,
  entries: Vec<Option<Entry<K>>>,
  slots: HashMap<K, u32>,
  dead: usize,
  segments: usize,
}

impl<K> Default for StrokeIndex<K> {
  fn default() -> Self {
    Self {
      cells: HashMap::new(),
      entries: Vec::new(),
      slots: HashMap::new(),
      dead: 0,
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

impl<K: Copy + Eq + Hash> StrokeIndex<K> {
  pub fn new() -> Self {
    Self::default()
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
    let pts: Vec<[f32; 3]> = stroke
      .points
      .iter()
      .map(|p| [p.x + origin.x, p.y + origin.y, radius(stroke.width, p.pressure)])
      .collect();
    let bounds = Rect::bounding(pts.iter().map(|p| Point::new(p[0], p[1]))).unwrap_or_default();
    let slot = self.entries.len() as u32;
    self.file(slot, &pts);
    self.segments += segs(pts.len());
    self.entries.push(Some(Entry { key, pts, bounds }));
    self.slots.insert(key, slot);
  }

  fn file(&mut self, slot: u32, pts: &[[f32; 3]]) {
    let n = pts.len();
    for i in 0..segs(n) {
      let (a, b) = (pts[i], pts[(i + 1).min(n - 1)]);
      let r = a[2].max(b[2]);
      let (x0, y0, x1, y1) = cell_range(
        a[0].min(b[0]) - r,
        a[1].min(b[1]) - r,
        a[0].max(b[0]) + r,
        a[1].max(b[1]) + r,
      );
      if (x1 as i64 - x0 as i64 + 1) * (y1 as i64 - y0 as i64 + 1) > 1 << 16 {
        // absurdly long segment (corrupt data): one cell, found by the full scan of huge queries only
        self.cells.entry((x0, y0)).or_default().push((slot, i as u32));
        continue;
      }
      for cy in y0..=y1 {
        for cx in x0..=x1 {
          self.cells.entry((cx, cy)).or_default().push((slot, i as u32));
        }
      }
    }
  }

  pub fn remove(&mut self, key: K) -> bool {
    let Some(slot) = self.slots.remove(&key) else {
      return false;
    };
    if let Some(e) = self.entries[slot as usize].take() {
      self.segments -= segs(e.pts.len());
    }
    self.dead += 1;
    if self.dead > 64 && self.dead > self.slots.len() {
      self.compact();
    }
    true
  }

  /// Drop stale cell entries of removed strokes.
  fn compact(&mut self) {
    let entries: Vec<Entry<K>> = std::mem::take(&mut self.entries).into_iter().flatten().collect();
    self.cells.clear();
    self.slots.clear();
    self.dead = 0;
    for (slot, e) in entries.iter().enumerate() {
      self.file(slot as u32, &e.pts);
      self.slots.insert(e.key, slot as u32);
    }
    self.entries = entries.into_iter().map(Some).collect();
  }

  pub fn clear(&mut self) {
    *self = Self::default();
  }

  fn candidates(&self, x0: f32, y0: f32, x1: f32, y1: f32, mut f: impl FnMut(u32, u32)) {
    let (cx0, cy0, cx1, cy1) = cell_range(x0, y0, x1, y1);
    let area = (cx1 as i64 - cx0 as i64 + 1) * (cy1 as i64 - cy0 as i64 + 1);
    if area > self.cells.len() as i64 {
      for list in self.cells.values() {
        list.iter().for_each(|&(s, i)| f(s, i));
      }
      return;
    }
    for cy in cy0..=cy1 {
      for cx in cx0..=cx1 {
        if let Some(list) = self.cells.get(&(cx, cy)) {
          list.iter().for_each(|&(s, i)| f(s, i));
        }
      }
    }
  }

  /// Keys of strokes touched by a capsule of `radius_pt` around `a..b` (page points), in no particular order.
  pub fn hit_segment(&self, a: Point, b: Point, radius_pt: f32) -> Vec<K> {
    let r = radius_pt.max(0.0);
    let mut hit = HashSet::new();
    let mut out = Vec::new();
    self.candidates(
      a.x.min(b.x) - r,
      a.y.min(b.y) - r,
      a.x.max(b.x) + r,
      a.y.max(b.y) + r,
      |slot, i| {
        if hit.contains(&slot) {
          return;
        }
        let Some(e) = &self.entries[slot as usize] else { return };
        let i = i as usize;
        let (p, q) = (e.pts[i], e.pts[(i + 1).min(e.pts.len() - 1)]);
        let (d, s, _) = segment_segment((p[0], p[1]), (q[0], q[1]), (a.x, a.y), (b.x, b.y));
        if d <= p[2] + s * (q[2] - p[2]) + r {
          hit.insert(slot);
          out.push(e.key);
        }
      },
    );
    out
  }

  pub fn hit_point(&self, p: Point, radius_pt: f32) -> Vec<K> {
    self.hit_segment(p, p, radius_pt)
  }

  /// Keys of strokes whose bounds intersect `rect` (candidates for a lasso).
  pub fn in_rect(&self, rect: Rect) -> Vec<K> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    self.candidates(rect.origin.x, rect.origin.y, rect.right(), rect.bottom(), |slot, _| {
      if seen.insert(slot)
        && let Some(e) = &self.entries[slot as usize]
        && e.bounds.origin.x <= rect.right()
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
