//! A uniform grid over stroke bounds, so erasing and lasso selection only look at strokes near the pointer. Strokes
//! are filed whole: filing every segment took 0.1 to 0.3 s on huge pages.

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, Hash, Hasher};
use std::ops::Range;

use oxnote_core::{Point, Rect, Stroke};

use crate::hit::span_hits_curved;
use crate::hit::{segment_hits, stroke_bounds};
use crate::style::radius_at;

/// Fast non-cryptographic hasher for grid cell coordinates and random ids (no external crates).
#[derive(Clone, Copy, Debug, Default)]
pub struct FastBuildHasher;

pub struct FastHasher(u64);

impl BuildHasher for FastBuildHasher {
  type Hasher = FastHasher;
  fn build_hasher(&self) -> FastHasher {
    FastHasher(0)
  }
}

impl Hasher for FastHasher {
  #[inline]
  fn finish(&self) -> u64 {
    self.0
  }

  #[inline]
  fn write(&mut self, bytes: &[u8]) {
    let mut h = self.0;
    let (chunks, rem) = bytes.as_chunks::<8>();
    for &c in chunks {
      let v = u64::from_ne_bytes(c);
      h = (h.rotate_left(5) ^ v).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    if !rem.is_empty() {
      let mut tail = 0u64;
      for &b in rem {
        tail = (tail << 8) | u64::from(b);
      }
      h = (h.rotate_left(5) ^ tail).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    self.0 = h;
  }

  #[inline]
  fn write_i32(&mut self, i: i32) {
    self.0 = (self.0.rotate_left(5) ^ (i as u32 as u64)).wrapping_mul(0x517c_c1b7_2722_0a95);
  }

  #[inline]
  fn write_u32(&mut self, i: u32) {
    self.0 = (self.0.rotate_left(5) ^ u64::from(i)).wrapping_mul(0x517c_c1b7_2722_0a95);
  }

  #[inline]
  fn write_u64(&mut self, i: u64) {
    self.0 = (self.0.rotate_left(5) ^ i).wrapping_mul(0x517c_c1b7_2722_0a95);
  }

  #[inline]
  fn write_u128(&mut self, i: u128) {
    self.write_u64(i as u64);
    self.write_u64((i >> 64) as u64);
  }
}

pub type FastMap<K, V> = HashMap<K, V, FastBuildHasher>;
pub type FastSet<K> = HashSet<K, FastBuildHasher>;

/// Cell edge in points: a few handwritten letters per cell, an eraser sample touches 1 to 4 cells.
pub const CELL: f32 = 16.0;

/// Strokes over more cells than this are not filed but looked at by every query.
const MAX_CELLS: i64 = 256;

#[derive(Clone, Debug)]
struct Entry<K> {
  key: K,
  /// Slice in `StrokeIndex::pts` (page coordinates and radius per point).
  range: Range<u32>,
  /// Bounds of the points (or painted box for `flat_ends`); the ink reaches up to `reach` further.
  bounds: Rect,
  reach: f32,
  flat_ends: bool,
  /// Drawn as a curve through its points.
  curved: bool,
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
  cells: FastMap<(i32, i32), Vec<u32>>,
  /// Slots of strokes too large to file.
  large: Vec<u32>,
  entries: Vec<Option<Entry<K>>>,
  slots: FastMap<K, u32>,
  /// Recently removed `(slot, range)` pairs available for reuse so undo of an erase avoids growing `pts`.
  free: Vec<(u32, Range<u32>)>,
  dead: usize,
  dead_pts: usize,
  segments: usize,
  /// Strokes and points it was made for: as long as most of them are still to come, few are left without being dead.
  room: [usize; 2],
}

impl<K> Default for StrokeIndex<K> {
  fn default() -> Self {
    Self {
      pts: Vec::new(),
      cells: FastMap::default(),
      large: Vec::new(),
      entries: Vec::new(),
      slots: FastMap::default(),
      free: Vec::new(),
      dead: 0,
      dead_pts: 0,
      segments: 0,
      room: [0, 0],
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

fn fill_points(
  dst: &mut [[f32; 3]],
  stroke: &Stroke,
  xy: &[[f32; 2]],
  origin: Point,
  variable: bool,
  const_r: f32,
) -> (Rect, f32) {
  let (mut min_x, mut min_y, mut max_x, mut max_y) =
    (f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);
  let mut reach: f32 = 0.0;
  let (mut ex0, mut ey0, mut ex1, mut ey1) = (f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);
  // A nonzero offset can change the curve through rounding in page coordinates.
  let measured = if stroke.is_curved() && origin == Point::ZERO {
    stroke.points.measured_curve_bounds()
  } else {
    None
  };
  let curved = stroke.is_curved() && measured.is_none();
  let mut prev: Option<[f32; 2]> = None;
  if variable {
    for (i, (&[x, y], out)) in xy.iter().zip(dst.iter_mut()).enumerate() {
      let px = x + origin.x;
      let py = y + origin.y;
      let r = radius_at(stroke.width, &stroke.points, i);
      *out = [px, py, r];
      reach = reach.max(r);
      min_x = min_x.min(px);
      min_y = min_y.min(py);
      max_x = max_x.max(px);
      max_y = max_y.max(py);
      if curved {
        if let Some([ax, ay]) = prev {
          let far = oxnote_core::curve::chord_reach(px - ax, py - ay);
          ex0 = ex0.min(ax.min(px) - far);
          ey0 = ey0.min(ay.min(py) - far);
          ex1 = ex1.max(ax.max(px) + far);
          ey1 = ey1.max(ay.max(py) + far);
        }
        prev = Some([px, py]);
      }
    }
  } else {
    reach = const_r;
    for (&[x, y], out) in xy.iter().zip(dst.iter_mut()) {
      let px = x + origin.x;
      let py = y + origin.y;
      *out = [px, py, const_r];
      min_x = min_x.min(px);
      min_y = min_y.min(py);
      max_x = max_x.max(px);
      max_y = max_y.max(py);
      if curved {
        if let Some([ax, ay]) = prev {
          let far = oxnote_core::curve::chord_reach(px - ax, py - ay);
          ex0 = ex0.min(ax.min(px) - far);
          ey0 = ey0.min(ay.min(py) - far);
          ex1 = ex1.max(ax.max(px) + far);
          ey1 = ey1.max(ay.max(py) + far);
        }
        prev = Some([px, py]);
      }
    }
  }
  let bounds = if stroke.flat_ends {
    reach = 0.0;
    stroke_bounds(stroke, origin).unwrap_or_default()
  } else if xy.is_empty() {
    Rect::default()
  } else {
    Rect::new(min_x, min_y, max_x - min_x, max_y - min_y)
  };
  if let Some(b) = measured {
    (ex0, ey0, ex1, ey1) = (b.origin.x, b.origin.y, b.right(), b.bottom());
  }
  if stroke.is_curved() && xy.len() >= 3 {
    reach += (min_x - ex0)
      .max(min_y - ey0)
      .max(ex1 - max_x)
      .max(ey1 - max_y)
      .max(0.0);
  }
  (bounds, reach)
}

impl<K: Copy + Eq + Hash> StrokeIndex<K> {
  pub fn new() -> Self {
    Self::default()
  }

  /// Room for `strokes` strokes with `points` points, so that taking them in one by one never copies what is there.
  pub fn with_capacity(strokes: usize, points: usize) -> Self {
    Self {
      pts: Vec::with_capacity(points),
      entries: Vec::with_capacity(strokes),
      slots: FastMap::with_capacity_and_hasher(strokes, FastBuildHasher),
      room: [strokes, points],
      ..Self::default()
    }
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
    let xy = stroke.points.xy();
    let variable = stroke.has_variable_width();
    let const_r = (stroke.width * 0.5).max(0.0);
    // Moving or recolouring an existing stroke with the same point count updates its arena slice and slot in place,
    // avoiding point-arena growth and dead-slot churn on large pages.
    if let Some(&slot) = self.slots.get(&key)
      && let Some(old) = self.entries[slot as usize].as_ref()
      && old.range.len() == xy.len()
    {
      let range = old.range.clone();
      let old_area = [
        old.bounds.origin.x - old.reach,
        old.bounds.origin.y - old.reach,
        old.bounds.right() + old.reach,
        old.bounds.bottom() + old.reach,
      ];
      let slice = &mut self.pts[range.start as usize..range.end as usize];
      let (bounds, reach) = fill_points(slice, stroke, xy, origin, variable, const_r);
      let new_area = [
        bounds.origin.x - reach,
        bounds.origin.y - reach,
        bounds.right() + reach,
        bounds.bottom() + reach,
      ];
      let entry = Entry {
        key,
        range,
        bounds,
        reach,
        flat_ends: stroke.flat_ends,
        curved: stroke.is_curved(),
      };
      if covered(old_area) != covered(new_area) {
        self.refile(slot, old_area, new_area);
      }
      self.entries[slot as usize] = Some(entry);
      return;
    }
    self.remove(key);
    // Reuse a recently removed slot whose arena slice is large enough (e.g. undoing an erase) so `pts` never
    // reallocates the whole 20 000-stroke arena on a single undo.
    if let Some(pos) = self.free.iter().rposition(|(_, r)| r.len() >= xy.len()) {
      let (slot, old_range) = self.free.swap_remove(pos);
      let start = old_range.start;
      let end = start + xy.len() as u32;
      let range = start..end;
      self.dead = self.dead.saturating_sub(1);
      self.dead_pts = self.dead_pts.saturating_sub(xy.len());
      let slice = &mut self.pts[start as usize..end as usize];
      let (bounds, reach) = fill_points(slice, stroke, xy, origin, variable, const_r);
      self.segments += segs(xy.len());
      let entry = Entry {
        key,
        range,
        bounds,
        reach,
        flat_ends: stroke.flat_ends,
        curved: stroke.is_curved(),
      };
      self.file(slot, &entry);
      self.entries[slot as usize] = Some(entry);
      self.slots.insert(key, slot);
      return;
    }
    let start = u32::try_from(self.pts.len()).expect("StrokeIndex point arena exceeds u32::MAX");
    self.pts.resize(self.pts.len() + xy.len(), [0.0; 3]);
    let end = u32::try_from(self.pts.len()).expect("StrokeIndex point arena exceeds u32::MAX");
    let range = start..end;
    let slice = &mut self.pts[start as usize..end as usize];
    let (bounds, reach) = fill_points(slice, stroke, xy, origin, variable, const_r);
    let slot = u32::try_from(self.entries.len()).expect("StrokeIndex entries exceed u32::MAX");
    self.segments += segs(xy.len());
    let entry = Entry {
      key,
      range,
      bounds,
      reach,
      flat_ends: stroke.flat_ends,
      curved: stroke.is_curved(),
    };
    self.file(slot, &entry);
    self.entries.push(Some(entry));
    self.slots.insert(key, slot);
  }

  fn unfile(&mut self, slot: u32, area: [f32; 4]) {
    let ((x0, y0, x1, y1), n) = covered(area);
    if n > MAX_CELLS {
      if let Some(i) = self.large.iter().position(|&s| s == slot) {
        self.large.swap_remove(i);
      }
      return;
    }
    for cy in y0..=y1 {
      for cx in x0..=x1 {
        if let Some(list) = self.cells.get_mut(&(cx, cy))
          && let Some(i) = list.iter().position(|&s| s == slot)
        {
          list.swap_remove(i);
        }
      }
    }
  }

  fn refile(&mut self, slot: u32, old_area: [f32; 4], new_area: [f32; 4]) {
    let ((ox0, oy0, ox1, oy1), on) = covered(old_area);
    let ((nx0, ny0, nx1, ny1), nn) = covered(new_area);
    let old_large = on > MAX_CELLS;
    let new_large = nn > MAX_CELLS;
    if old_large && new_large {
      return;
    }
    if old_large {
      if let Some(i) = self.large.iter().position(|&s| s == slot) {
        self.large.swap_remove(i);
      }
    } else {
      for cy in oy0..=oy1 {
        for cx in ox0..=ox1 {
          if !new_large && cx >= nx0 && cx <= nx1 && cy >= ny0 && cy <= ny1 {
            continue;
          }
          if let Some(list) = self.cells.get_mut(&(cx, cy))
            && let Some(i) = list.iter().position(|&s| s == slot)
          {
            list.swap_remove(i);
          }
        }
      }
    }
    if new_large {
      self.large.push(slot);
    } else {
      for cy in ny0..=ny1 {
        for cx in nx0..=nx1 {
          if !old_large && cx >= ox0 && cx <= ox1 && cy >= oy0 && cy <= oy1 {
            continue;
          }
          self.cells.entry((cx, cy)).or_default().push(slot);
        }
      }
    }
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
  /// points exceed both 4096 and live points (or half of what it was made for). That keeps the arena below about twice
  /// the larger of its live points and what it was made for, plus 4096 points.
  pub fn remove(&mut self, key: K) -> bool {
    let Some(slot) = self.slots.remove(&key) else {
      return false;
    };
    if let Some(e) = self.entries[slot as usize].take() {
      let n = e.range.len();
      self.segments -= segs(n);
      self.dead_pts += n;
      // Unfile old cell references so reusing `slot` later leaves no stale cell entries.
      let area = [
        e.bounds.origin.x - e.reach,
        e.bounds.origin.y - e.reach,
        e.bounds.right() + e.reach,
        e.bounds.bottom() + e.reach,
      ];
      self.unfile(slot, area);
      self.free.push((slot, e.range));
    }
    self.dead += 1;
    // an index that is still being filled keeps its room, or the rest would grow it copy by copy
    let live = self.slots.len().max(self.room[0].saturating_sub(self.dead));
    let live_pts = (self.pts.len() - self.dead_pts).max(self.room[1].saturating_sub(self.dead_pts));
    if (self.dead > 64 && self.dead > live) || (self.dead_pts > 4096 && self.dead_pts > live_pts) {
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
    self.free.clear();
    self.dead = 0;
    self.dead_pts = 0;
    self.room = [0, 0];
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
    if n > self.entries.len() as i64 {
      for e in self.entries.iter().flatten() {
        if e.near(area) {
          f(e);
        }
      }
      return;
    }
    if n == 1 && self.large.is_empty() {
      if let Some(list) = self.cells.get(&(x0, y0)) {
        for &slot in list {
          if let Some(e) = &self.entries[slot as usize]
            && e.near(area)
          {
            f(e);
          }
        }
      }
      return;
    }
    // Most eraser queries match only a handful of strokes across 1 to 4 cells; deduplicate on the stack first.
    let mut small = [0u32; 32];
    let mut small_len = 0usize;
    let mut overflow: Option<FastSet<u32>> = None;
    let mut visit = |slot: u32| {
      let Some(e) = &self.entries[slot as usize] else {
        return;
      };
      if !e.near(area) {
        return;
      }
      if let Some(set) = overflow.as_mut() {
        if set.insert(slot) {
          f(e);
        }
        return;
      }
      if small[..small_len].contains(&slot) {
        return;
      }
      if small_len < small.len() {
        small[small_len] = slot;
        small_len += 1;
      } else {
        let mut set = FastSet::with_capacity_and_hasher(64, FastBuildHasher);
        set.extend(small);
        set.insert(slot);
        overflow = Some(set);
      }
      f(e);
    };
    for cy in y0..=y1 {
      for cx in x0..=x1 {
        if let Some(list) = self.cells.get(&(cx, cy)) {
          for &slot in list {
            visit(slot);
          }
        }
      }
    }
    for &slot in &self.large {
      visit(slot);
    }
  }

  /// Keys of strokes touched by a capsule of `radius_pt` around `a..b` (page points), in no particular order.
  pub fn hit_segment(&self, a: Point, b: Point, radius_pt: f32) -> Vec<K> {
    let r = radius_pt.max(0.0);
    let area = [a.x.min(b.x) - r, a.y.min(b.y) - r, a.x.max(b.x) + r, a.y.max(b.y) + r];
    let (pa, pb) = ((a.x, a.y), (b.x, b.y));
    let is_point = pa == pb;
    let mut out = Vec::new();
    let mut grey_overflow = Vec::new();
    self.candidates(area, |e| {
      let pts = &self.pts[e.range.start as usize..e.range.end as usize];
      let n = pts.len();
      let count = segs(n);
      if !e.curved {
        let hit = (0..count).any(|i| {
          let (p, q) = (pts[i], pts[(i + 1).min(n - 1)]);
          let w = p[2].max(q[2]);
          if p[0].min(q[0]) - w > area[2]
            || p[0].max(q[0]) + w < area[0]
            || p[1].min(q[1]) - w > area[3]
            || p[1].max(q[1]) + w < area[1]
          {
            return false;
          }
          segment_hits(
            [p[0], p[1]],
            [q[0], q[1]],
            p[2],
            q[2],
            e.flat_ends && i == 0,
            e.flat_ends && i + 1 == count,
            pa,
            pb,
            r,
          )
        });
        if hit {
          out.push(e.key);
        }
        return;
      }
      // Pass 1: check every span with squared chord distance (no `sqrt`, no `curve::span`). Only strokes that neither
      // hit a guaranteed interior span nor miss every span enter pass 2 on the few grazing spans.
      let mut grey = [(0u32, 0.0f32, 0.0f32); 8];
      let mut grey_len = 0usize;
      grey_overflow.clear();
      let mut hit = false;
      for i in 0..count {
        let (p, q) = (pts[i], pts[(i + 1).min(n - 1)]);
        let far = oxnote_core::curve::chord_reach(q[0] - p[0], q[1] - p[1]);
        let wide = p[2].max(q[2]);
        let w = wide + far;
        if p[0].min(q[0]) - w > area[2]
          || p[0].max(q[0]) + w < area[0]
          || p[1].min(q[1]) - w > area[3]
          || p[1].max(q[1]) + w < area[1]
        {
          continue;
        }
        if (p[0] == q[0] && p[1] == q[1])
          || !p[0].is_finite()
          || !p[1].is_finite()
          || !q[0].is_finite()
          || !q[1].is_finite()
        {
          if crate::hit::capsule_hits([p[0], p[1]], [q[0], q[1]], p[2], q[2], pa, pb, r) {
            hit = true;
            break;
          }
          continue;
        }
        let (d2, chord_s) = if is_point {
          (
            crate::hit::point_segment_distance_sq(pa, (p[0], p[1]), (q[0], q[1])),
            -1.0,
          )
        } else {
          let (d2, s, _) = crate::hit::segment_segment_sq((p[0], p[1]), (q[0], q[1]), pa, pb);
          (d2, s)
        };
        let hi = wide + r + far;
        if d2 > hi * hi {
          continue;
        }
        // The spline passes through every knot (`chord_s == 0.0` at `p`, `1.0` at `q`), so a hit at either endpoint is
        // exact without subtracting `far`.
        if (chord_s == 0.0 && d2 <= (p[2] + r) * (p[2] + r)) || (chord_s == 1.0 && d2 <= (q[2] + r) * (q[2] + r)) {
          hit = true;
          break;
        }
        let lo = p[2].min(q[2]) + r - far;
        if lo >= 0.0 && d2 <= lo * lo {
          hit = true;
          break;
        }
        if grey_len < grey.len() {
          grey[grey_len] = (i as u32, d2, chord_s);
          grey_len += 1;
        } else {
          grey_overflow.push((i as u32, d2, chord_s));
        }
      }
      if !hit {
        hit = grey[..grey_len].iter().chain(&grey_overflow).any(|&(i, d2, chord_s)| {
          let i = i as usize;
          let (p, q) = (pts[i], pts[(i + 1).min(n - 1)]);
          span_hits_curved(
            |k| pts[k],
            [i, n],
            [[p[0], p[1]], [q[0], q[1]]],
            [p[2], q[2]],
            [pa, pb],
            r,
            [d2, chord_s],
          )
        });
      }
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

  /// Whether `f` is true for a stroke whose ink may touch `rect`; it gets the key and what the ink does not leave, and
  /// is not asked further then. It may see a stroke more than once.
  pub fn any_in_rect(&self, rect: Rect, mut f: impl FnMut(K, Rect) -> bool) -> bool {
    let area = [rect.origin.x, rect.origin.y, rect.right(), rect.bottom()];
    let mut look = |e: &Entry<K>| {
      let (b, r) = (e.bounds, e.reach);
      e.near(area)
        && f(
          e.key,
          Rect::new(
            b.origin.x - r,
            b.origin.y - r,
            b.size.width + 2.0 * r,
            b.size.height + 2.0 * r,
          ),
        )
    };
    let ((x0, y0, x1, y1), n) = covered(area);
    if n > self.entries.len() as i64 {
      return self.entries.iter().flatten().any(look);
    }
    let cells = (y0..=y1).flat_map(|cy| (x0..=x1).map(move |cx| (cx, cy)));
    let filed = cells.filter_map(|cell| self.cells.get(&cell)).flatten();
    let mut slots = filed.chain(&self.large);
    slots.any(|&slot| self.entries[slot as usize].as_ref().is_some_and(&mut look))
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

  fn from_strokes<'a, K: Copy + Eq + Hash>(strokes: impl Iterator<Item = (K, &'a Stroke, Point)>) -> StrokeIndex<K> {
    let mut index = StrokeIndex::with_capacity(strokes.size_hint().0, 0);
    strokes.for_each(|(k, s, o)| index.insert(k, s, o));
    index
  }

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
      flat_ends: false,
      points,
    }
  }

  #[test]
  fn cached_curve_bounds_keep_hits_outside_the_knots() {
    let mut stroke = make_stroke(0, 0);
    stroke.fit_to_curve = true;
    stroke.width = 0.1;
    stroke.points = [(0., 40.), (20., 0.), (60., 0.), (80., 40.)]
      .map(|(x, y)| InkPoint::new(x, y))
      .into_iter()
      .collect();
    let mut index = StrokeIndex::new();
    index.insert(0, &stroke, Point::ZERO);
    let bounds = stroke.bounds().unwrap();
    assert!(bounds.origin.y < -1.0);
    stroke.canonicalize();
    assert_eq!(stroke.points.measured_curve_bounds(), Some(bounds));
    index.insert(1, &stroke, Point::ZERO);
    let mut hits = index.hit_point(Point::new(40.0, bounds.origin.y), 0.1);
    hits.sort_unstable();
    assert_eq!(hits, [0, 1]);
  }

  #[test]
  fn any_in_rect_sees_all_ink_there() {
    let strokes: Vec<Stroke> = (0..200).map(|i| make_stroke(i, 12)).collect();
    let index = from_strokes(strokes.iter().map(|s| (s.id, s, Point::ZERO)));
    for rect in [
      Rect::new(30.0, 40.0, 60.0, 50.0),
      Rect::new(-9.0, -9.0, 2000.0, 2000.0),
      Rect::new(800.0, 0.0, 9.0, 9.0),
      Rect::new(24.0, 29.5, 0.1, 0.1),
    ] {
      let mut seen = HashSet::new();
      assert!(!index.any_in_rect(rect, |k, _| {
        seen.insert(k);
        false
      }));
      let [x0, y0, x1, y1] = [rect.origin.x, rect.origin.y, rect.right(), rect.bottom()];
      let there = strokes.iter().filter(|s| {
        let a = crate::hit::ink_area(s, Point::ZERO).unwrap();
        a[0] <= x1 && a[2] >= x0 && a[1] <= y1 && a[3] >= y0
      });
      assert_eq!(seen, there.map(|s| s.id).collect());
      let mut asked = 0;
      let found = index.any_in_rect(rect, |_, _| {
        asked += 1;
        true
      });
      assert_eq!((found, asked), (!seen.is_empty(), usize::from(!seen.is_empty())));
    }
  }

  #[test]
  fn strokes_are_filed_whole() {
    // a page of handwriting costs a few cells per stroke, not one per segment
    let strokes: Vec<Stroke> = (0..60).map(|k| make_stroke(k, 400)).collect();
    let filed = |s: &[Stroke]| {
      let index = from_strokes(s.iter().enumerate().map(|(k, s)| (k, s, Point::ZERO)));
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
    let mut idx = from_strokes(strokes.iter().map(|(k, s, o)| (*k, s, *o)));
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

  /// Erasing on a page whose strokes have only begun to come in (M19-10).
  #[test]
  fn an_index_that_is_being_filled_keeps_its_room() {
    let mut idx = StrokeIndex::with_capacity(1000, 100_000);
    for k in 0..100u32 {
      idx.insert(k, &make_stroke(k, 100), Point::ZERO);
    }
    for k in 0..90u32 {
      idx.remove(k);
    }
    assert!(idx.pts.capacity() >= 100_000 && idx.entries.capacity() >= 1000);
    for k in 100..1000u32 {
      idx.insert(k, &make_stroke(k, 100), Point::ZERO);
    }
    for k in 100..700u32 {
      idx.remove(k);
    }
    assert!(idx.pts.capacity() < 60_000, "{}", idx.pts.capacity());
  }

  #[test]
  fn replacing_existing_stroke_reuses_arena_in_place() {
    let strokes: Vec<(u32, Stroke, Point)> = (0..200u32).map(|k| (k, make_stroke(k, 20), Point::ZERO)).collect();
    let mut idx = from_strokes(strokes.iter().map(|(k, s, o)| (*k, s, *o)));
    let pts_before = idx.pts.len();
    let entries_before = idx.entries.len();
    for (k, s, _) in strokes.iter().take(20) {
      let mut moved = s.clone();
      moved.points.translate(40.0, 25.0);
      idx.insert(*k, &moved, Point::ZERO);
    }
    assert_eq!(idx.pts.len(), pts_before, "in-place update must not grow point arena");
    assert_eq!(idx.entries.len(), entries_before, "in-place update must reuse slots");
    assert_eq!(idx.dead, 0);
    assert_eq!(idx.dead_pts, 0);
    // Verify hit testing matches the moved positions, not the old ones
    let moved_first = {
      let mut m = strokes[0].1.clone();
      m.points.translate(40.0, 25.0);
      m
    };
    let p = moved_first.points.xy()[0];
    assert!(idx.hit_point(Point::new(p[0], p[1]), 2.0).contains(&0));
    let old_p = strokes[0].1.points.xy()[0];
    assert!(!idx.hit_point(Point::new(old_p[0], old_p[1]), 1.0).contains(&0));
  }

  #[test]
  fn flat_ends_indexed_hits_match_direct() {
    let flat = Stroke {
      id: StrokeId::new(),
      tool: InkTool::Highlighter,
      color: Color::rgb(255, 235, 0),
      width: 14.0,
      fit_to_curve: false,
      flat_ends: true,
      points: vec![InkPoint::new(10.0, 27.0), InkPoint::new(50.0, 27.0)].into(),
    };
    let mut idx = StrokeIndex::new();
    idx.insert(7u32, &flat, Point::ZERO);
    // inside flat corner hits, just past flat end misses
    assert_eq!(idx.hit_point(Point::new(10.2, 20.2), 0.0), vec![7]);
    assert_eq!(idx.hit_point(Point::new(49.8, 33.8), 0.0), vec![7]);
    assert!(idx.hit_point(Point::new(9.5, 27.0), 0.0).is_empty());
    assert!(idx.hit_point(Point::new(50.5, 27.0), 0.0).is_empty());
    // eraser segment near flat corner hits, past flat end misses
    assert_eq!(
      idx.hit_segment(Point::new(9.2, 19.2), Point::new(9.2, 19.2), 1.2),
      vec![7]
    );
    assert!(
      idx
        .hit_segment(Point::new(8.0, 20.0), Point::new(8.0, 34.0), 1.0)
        .is_empty()
    );
    // in_rect finds the flat highlight when touching its corner band
    assert_eq!(idx.in_rect(Rect::new(10.0, 20.0, 4.0, 4.0)), vec![7]);
    // any_in_rect reports exact flat bounds (no horizontal overhang)
    assert!(!idx.any_in_rect(Rect::new(5.0, 20.0, 4.5, 14.0), |_, _| true));
  }
}
