//! Full-detail ink of huge pages in spatial tiles: each stroke goes whole into the tile of its centre, a tile keeps
//! its strokes in a compact CPU form and expands them into a GPU buffer only while it is in view, under a byte budget.
//! Coarse levels stay one resident buffer per level ([`crate::detail`]).

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use bytemuck::Zeroable;
use oxnote_core::ink::packed;
use oxnote_core::{BlockId, Point, Rect, Stroke, StrokeId, StrokePoints};

use crate::scene::StrokeLevels;
use crate::shape::Shape;

/// Side of a tile in page points.
pub const INK_TILE_PT: f32 = 1024.0;
/// Pages with at most this many full-detail ink segments (about 3 MiB of instances) keep one full-detail buffer.
pub const INK_TILE_THRESHOLD_SHAPES: usize = 65_536;
/// GPU memory for uploaded tiles; tiles drawn in the current frame stay even above it.
pub const DEFAULT_INK_GPU_BUDGET: u64 = 24 * 1024 * 1024;
/// Tile bytes uploaded per frame (at least one tile unless 0): about 1-2 ms of expanding and copying on an iGPU.
pub const DEFAULT_INK_UPLOAD_BUDGET: u64 = 4 * 1024 * 1024;

const SHAPE_BYTES: u64 = std::mem::size_of::<Shape>() as u64;

/// A stroke of a tile, with its points packed where that is lossless (always for strokes read from a notebook folder).
pub struct TileStroke {
  pub key: Option<(BlockId, StrokeId)>,
  pub offset: Point,
  /// Without points while `packed` holds them.
  stroke: Stroke,
  packed: Option<Box<[u8]>>,
  /// Its instances in the tile.
  pub range: Range<u32>,
}

impl TileStroke {
  pub fn new(key: Option<(BlockId, StrokeId)>, offset: Point, stroke: &Stroke) -> Self {
    let bytes = packed::encode_raw(&stroke.points);
    let exact = packed::decode_raw(&bytes).is_ok_and(|p| same_drawn_points(&p, &stroke.points));
    let (points, packed) = if exact {
      (StrokePoints::new(), Some(bytes.into_boxed_slice()))
    } else {
      (stroke.points.clone(), None)
    };
    Self {
      key,
      offset,
      stroke: Stroke {
        points,
        ..stroke.clone_without_points()
      },
      packed,
      range: 0..0,
    }
  }

  /// Appends the full-detail instances, as `Scene::build` makes them.
  fn expand(&self, levels: &mut StrokeLevels, out: &mut Vec<Shape>) {
    match self.packed.as_deref().map(packed::decode_raw) {
      Some(Ok(points)) => {
        let stroke = Stroke {
          points,
          ..self.stroke.clone_without_points()
        };
        levels.expand(&stroke, self.offset, false);
      }
      Some(Err(_)) => {
        // encoded by this process a moment ago; keep the instance count so the ranges stay right
        out.resize(out.len() + self.range.len(), Shape::zeroed());
        return;
      }
      None => levels.expand(&self.stroke, self.offset, false),
    }
    out.extend_from_slice(&levels.out[0]);
  }

  fn cpu_bytes(&self) -> usize {
    std::mem::size_of::<Self>() + self.packed.as_ref().map_or(0, |p| p.len()) + self.stroke.points.heap_bytes()
  }
}

/// Whether `a` draws exactly like `b`: the same coordinates and width factors, bit for bit.
fn same_drawn_points(a: &StrokePoints, b: &StrokePoints) -> bool {
  a.len() == b.len()
    && a
      .xy()
      .iter()
      .zip(b.xy())
      .all(|(p, q)| p[0].to_bits() == q[0].to_bits() && p[1].to_bits() == q[1].to_bits())
    && (0..a.len())
      .all(|i| a.get(i).as_ref().map(oxnote_ink::point_factor) == b.get(i).as_ref().map(oxnote_ink::point_factor))
}

trait WithoutPoints {
  fn clone_without_points(&self) -> Stroke;
}

impl WithoutPoints for Stroke {
  fn clone_without_points(&self) -> Stroke {
    Stroke {
      id: self.id,
      tool: self.tool,
      color: self.color,
      width: self.width,
      fit_to_curve: self.fit_to_curve,
      points: StrokePoints::new(),
    }
  }
}

pub struct InkTile {
  /// Union of its strokes' instance bounds, so strokes reaching over the tile's edge are culled correctly.
  pub bounds: Rect,
  /// Instances of all its strokes.
  pub shapes: u32,
  pub strokes: Vec<TileStroke>,
}

impl InkTile {
  pub fn gpu_bytes(&self) -> u64 {
    u64::from(self.shapes) * SHAPE_BYTES
  }

  /// Full-detail instances of its stroke at `range`.
  pub fn stroke_shapes(&self, range: &Range<u32>) -> Option<Vec<Shape>> {
    let i = self
      .strokes
      .binary_search_by_key(&range.start, |s| s.range.start)
      .ok()?;
    let mut out = Vec::new();
    self.strokes[i].expand(&mut StrokeLevels::default(), &mut out);
    Some(out)
  }

  /// Every stroke's instances in order; `hidden` strokes (erased, lifted) as empty instances, which draw nothing.
  pub fn expand(&self, hidden: &HashSet<(BlockId, StrokeId)>, out: &mut Vec<Shape>) {
    out.clear();
    out.reserve(self.shapes as usize);
    let mut levels = StrokeLevels::default();
    for s in &self.strokes {
      if s.key.is_some_and(|k| hidden.contains(&k)) {
        out.resize(out.len() + s.range.len(), Shape::zeroed());
      } else {
        s.expand(&mut levels, out);
      }
    }
  }
}

/// Consecutive strokes of a layer (in page order) that lie in one tile: a layer draws its runs in order, so strokes
/// overlap exactly as with one buffer.
#[derive(Clone, Debug, PartialEq)]
pub struct TileRun {
  pub tile: u32,
  pub range: Range<u32>,
  /// The same strokes at level 1 in `Scene::shapes[1]`, drawn while the tile is not uploaded.
  pub coarse: Range<u32>,
  pub bounds: Rect,
}

/// The ink of one `Cmd::InkTiles`: a run of ink between other content.
#[derive(Default)]
pub struct InkLayer {
  pub runs: Vec<TileRun>,
  /// Tiles holding its strokes.
  pub tiles: Vec<u32>,
  /// Its instances in `Scene::shapes[level]` for the coarse levels (index 0 unused).
  pub coarse: [Range<u32>; crate::detail::LEVELS],
}

#[derive(Default)]
pub struct InkTiles {
  pub tiles: Vec<InkTile>,
  pub layers: Vec<InkLayer>,
  /// Tile of each (layer, cell) while the page is built.
  cells: HashMap<(usize, i32, i32), u32>,
}

/// Tile cell of a stroke with instance bounds `b`: the cell of its centre.
pub fn cell(b: Rect) -> (i32, i32) {
  let c = |v: f32| (v / INK_TILE_PT).floor().clamp(i32::MIN as f32, i32::MAX as f32) as i32;
  (c(b.origin.x + b.size.width * 0.5), c(b.origin.y + b.size.height * 0.5))
}

impl InkTiles {
  /// Adds `stroke` (`shapes` instances within `bounds`, `coarse` its level 1 instances) at the end of `layer`;
  /// returns its tile and instance range.
  pub fn add(
    &mut self,
    layer: usize,
    mut stroke: TileStroke,
    shapes: u32,
    coarse: Range<u32>,
    bounds: Rect,
  ) -> (u32, Range<u32>) {
    let (cx, cy) = cell(bounds);
    let next = self.tiles.len() as u32;
    let tile = *self.cells.entry((layer, cx, cy)).or_insert(next);
    if tile == next {
      self.tiles.push(InkTile {
        bounds,
        shapes: 0,
        strokes: Vec::new(),
      });
      self.layers[layer].tiles.push(tile);
    }
    let t = &mut self.tiles[tile as usize];
    let range = t.shapes..t.shapes + shapes;
    t.shapes += shapes;
    t.bounds = t.bounds.union(&bounds);
    stroke.range = range.clone();
    t.strokes.push(stroke);
    let runs = &mut self.layers[layer].runs;
    match runs.last_mut() {
      Some(r) if r.tile == tile && r.range.end == range.start && r.coarse.end == coarse.start => {
        r.range.end = range.end;
        r.coarse.end = coarse.end;
        r.bounds = r.bounds.union(&bounds);
      }
      _ => runs.push(TileRun {
        tile,
        range: range.clone(),
        coarse,
        bounds,
      }),
    }
    (tile, range)
  }

  /// Done adding strokes.
  pub fn finish(&mut self) {
    self.cells = HashMap::new();
  }

  pub fn cpu_bytes(&self) -> usize {
    self
      .tiles
      .iter()
      .map(|t| std::mem::size_of::<InkTile>() + t.strokes.iter().map(TileStroke::cpu_bytes).sum::<usize>())
      .sum::<usize>()
      + self
        .layers
        .iter()
        .map(|l| l.runs.len() * std::mem::size_of::<TileRun>() + l.tiles.len() * 4)
        .sum::<usize>()
  }
}

/// How many of `sizes` (bytes, in upload order) fit in one frame's `budget`: the first always does unless the budget
/// is 0, so a tile larger than the budget still arrives.
pub fn uploads_within(budget: u64, sizes: impl IntoIterator<Item = u64>) -> usize {
  let mut sent = 0u64;
  let mut n = 0;
  for bytes in sizes {
    if budget == 0 || (n > 0 && sent.saturating_add(bytes) > budget) {
      break;
    }
    sent = sent.saturating_add(bytes);
    n += 1;
  }
  n
}

struct Cached<T> {
  value: T,
  bytes: u64,
  last_frame: u64,
}

/// Uploaded tiles, least recently drawn evicted first.
pub struct InkTileCache<T> {
  tiles: HashMap<u32, Cached<T>>,
  bytes: u64,
  pub budget: u64,
  frame: u64,
}

impl<T> InkTileCache<T> {
  pub fn new(budget: u64) -> Self {
    Self {
      tiles: HashMap::new(),
      bytes: 0,
      budget,
      frame: 0,
    }
  }

  pub fn begin_frame(&mut self) {
    self.frame += 1;
  }

  /// Whether `tile` is uploaded; marks it drawn this frame.
  pub fn touch(&mut self, tile: u32) -> bool {
    let frame = self.frame;
    self.tiles.get_mut(&tile).map(|t| t.last_frame = frame).is_some()
  }

  pub fn get(&self, tile: u32) -> Option<&T> {
    self.tiles.get(&tile).map(|t| &t.value)
  }

  pub fn insert(&mut self, tile: u32, value: T, bytes: u64) {
    let cached = Cached {
      value,
      bytes,
      last_frame: self.frame,
    };
    if let Some(old) = self.tiles.insert(tile, cached) {
      self.bytes -= old.bytes;
    }
    self.bytes += bytes;
  }

  /// Drops least recently drawn tiles until the cache fits its budget; tiles drawn this frame stay.
  pub fn evict(&mut self) {
    if self.bytes <= self.budget {
      return;
    }
    let mut old: Vec<(u64, u32)> = self
      .tiles
      .iter()
      .filter(|(_, t)| t.last_frame < self.frame)
      .map(|(k, t)| (t.last_frame, *k))
      .collect();
    old.sort_unstable();
    for (_, k) in old {
      if self.bytes <= self.budget {
        break;
      }
      if let Some(t) = self.tiles.remove(&k) {
        self.bytes -= t.bytes;
      }
    }
  }

  pub fn bytes(&self) -> u64 {
    self.bytes
  }

  pub fn resident(&self) -> usize {
    self.tiles.len()
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::owners::link_strokes;
  use oxnote_core::{Color, InkContent, InkPoint, InkTool};

  fn stroke(x: f32, y: f32, len: f32, color: Color) -> Stroke {
    Stroke {
      id: StrokeId::new(),
      tool: InkTool::Pen,
      color,
      width: 1.5,
      fit_to_curve: false,
      points: (0..40)
        .map(|i| InkPoint::new(x + len * i as f32 / 39.0, y + (i as f32 * 0.4).sin() * 6.0))
        .collect(),
    }
  }

  #[test]
  fn tile_partition_keeps_every_stroke_whole() {
    // strokes inside cells, across cell edges, long ones, and one on a quantization grid (packed)
    let mut strokes = Vec::new();
    for i in 0..30 {
      let x = (i % 6) as f32 * 700.0 - 300.0;
      let y = (i / 6) as f32 * 650.0;
      strokes.push(stroke(
        x,
        y,
        200.0 + (i % 4) as f32 * 400.0,
        Color::rgb(8 * i as u8, 0, 0),
      ));
    }
    strokes.push(Stroke {
      points: (0..10).map(|i| InkPoint::new(i as f32 * 2.0, 1500.25)).collect(),
      ..stroke(0.0, 0.0, 1.0, Color::BLACK)
    });
    let block = BlockId::new();
    let mut page = oxnote_core::Page::new("");
    page.blocks.push(oxnote_core::Block::new(
      Point::new(5.0, 7.0),
      oxnote_core::BlockContent::Ink(InkContent {
        strokes: strokes.clone(),
      }),
    ));
    page.blocks[0].id = block;
    let mut fonts = crate::fonts::Fonts::new(false);
    let nb = oxnote_core::Notebook::new("t");
    let scene = crate::scene::Scene::build(&page, &nb, &mut fonts, &HashMap::new(), crate::format_header_date, 1);
    let ink = &scene.ink;
    assert!(ink.tiles.len() > 4, "{} tiles", ink.tiles.len());
    assert!(ink.tiles.iter().any(|t| t.strokes.iter().any(|s| s.packed.is_some())));
    let mut levels = StrokeLevels::default();
    let mut seen = HashSet::new();
    for (ti, tile) in ink.tiles.iter().enumerate() {
      let mut next = 0;
      for s in &tile.strokes {
        assert_eq!(s.range.start, next, "strokes tile the instances in order");
        next = s.range.end;
        let key = s.key.expect("top-level block");
        assert!(seen.insert(key), "a stroke lives in one tile");
        let original = strokes.iter().find(|o| o.id == key.1).unwrap();
        levels.expand(original, Point::new(5.0, 7.0), false);
        assert_eq!(s.range.len(), levels.out[0].len());
        let shapes = &scene.strokes[&key];
        assert_eq!((shapes.tile, &shapes.ranges[0]), (Some(ti as u32), &s.range));
        for sh in &levels.out[0] {
          let b = sh.bounds();
          assert!(tile.bounds.union(&b) == tile.bounds, "tile bounds hold every instance");
        }
      }
      assert_eq!(next, tile.shapes);
      // the tile's buffer is the strokes' full-detail instances, coverage links intact
      let mut out = Vec::new();
      tile.expand(&HashSet::new(), &mut out);
      let mut relinked = out.clone();
      link_strokes(&mut relinked);
      assert_eq!(out, relinked);
      for s in &tile.strokes {
        let original = strokes.iter().find(|o| o.id == s.key.unwrap().1).unwrap();
        levels.expand(original, Point::new(5.0, 7.0), false);
        assert_eq!(&out[s.range.start as usize..s.range.end as usize], &levels.out[0][..]);
      }
    }
    assert_eq!(seen.len(), strokes.len());
    // runs list every stroke once, in page order
    let mut order = Vec::new();
    for layer in &ink.layers {
      for run in &layer.runs {
        let tile = &ink.tiles[run.tile as usize];
        order.extend(
          tile
            .strokes
            .iter()
            .filter(|s| s.range.start >= run.range.start && s.range.end <= run.range.end)
            .map(|s| s.key.unwrap().1),
        );
      }
    }
    assert_eq!(order, strokes.iter().map(|s| s.id).collect::<Vec<_>>());
  }

  #[test]
  fn tile_lru_evicts_to_budget_protecting_current_frame() {
    let mut cache = InkTileCache::new(100);
    for t in 0..3 {
      cache.begin_frame();
      cache.insert(t, (), 40);
    }
    cache.evict();
    assert_eq!(cache.bytes(), 80, "the oldest goes");
    assert!(cache.get(0).is_none() && cache.get(1).is_some());
    // a frame drawing more than the budget keeps all of it
    cache.begin_frame();
    for t in [1, 2] {
      assert!(cache.touch(t));
    }
    cache.insert(3, (), 40);
    cache.insert(4, (), 40);
    cache.evict();
    assert_eq!(cache.bytes(), 160);
    assert_eq!(cache.resident(), 4);
    // the next frame draws 4 only: least recently drawn first, down to the budget
    cache.begin_frame();
    assert!(cache.touch(4) && !cache.touch(0));
    cache.evict();
    assert!(cache.bytes() <= 100);
    assert!(cache.get(4).is_some());
  }

  #[test]
  fn upload_respects_per_frame_budget() {
    assert_eq!(uploads_within(0, [10, 10]), 0, "no budget, no upload");
    assert_eq!(uploads_within(25, [10, 10, 10]), 2);
    assert_eq!(
      uploads_within(5, [10, 10]),
      1,
      "one tile larger than the budget still goes"
    );
    assert_eq!(uploads_within(u64::MAX, [u64::MAX, 1]), 2);
    assert_eq!(uploads_within(30, []), 0);
  }
}
