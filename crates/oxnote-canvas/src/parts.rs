//! What each block has in the draw lists of a [`Scene`], so that a changed block is laid out alone and takes the place
//! of what it had before.

use std::collections::HashMap;
use std::ops::Range;

use glyphon::{Buffer, Metrics};
use oxnote_core::{Anchor, AssetId, Block, BlockId, Point, Rect};

use crate::blocks::PlacedBlock;
use crate::places::InkAt;
use crate::scene::{Cmd, Run, Scene, TextBox, shape_runs};
use crate::shape::Shape;

/// The smallest rectangle around others, kept as edges: the same whatever the order they are added in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Edges([f32; 4]);

impl Default for Edges {
  fn default() -> Self {
    Self([f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY])
  }
}

impl Edges {
  /// Adds `r` unless it is not finite.
  pub fn add(&mut self, r: Rect) {
    if [r.origin.x, r.origin.y, r.size.width, r.size.height]
      .iter()
      .all(|v| v.is_finite())
    {
      self.join(Self([r.origin.x, r.origin.y, r.right(), r.bottom()]));
    }
  }

  pub fn join(&mut self, other: Self) {
    let ([a, b, c, d], [e, f, g, h]) = (self.0, other.0);
    self.0 = [a.min(e), b.min(f), c.max(g), d.max(h)];
  }

  pub fn rect(&self) -> Option<Rect> {
    let [x0, y0, x1, y1] = self.0;
    (x0 <= x1).then(|| Rect::new(x0, y0, x1 - x0, y1 - y0))
  }

  /// Whether `r`, which is within, reaches an edge: without it they may be closer.
  pub fn touched_by(&self, r: Rect) -> bool {
    let [x0, y0, x1, y1] = self.0;
    r.origin.x <= x0 || r.origin.y <= y0 || r.right() >= x1 || r.bottom() >= y1
  }
}

/// How many entries of each list are a part's; those of the parts before it come before them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Counts {
  pub cmds: usize,
  pub texts: usize,
  pub images: usize,
  pub boxes: usize,
}

impl Counts {
  fn add(self, o: Self) -> Self {
    Self {
      cmds: self.cmds + o.cmds,
      texts: self.texts + o.texts,
      images: self.images + o.images,
      boxes: self.boxes + o.boxes,
    }
  }
}

/// The header (no block) or one block of the page.
#[derive(Clone, Debug, Default)]
pub struct Part {
  pub block: Option<BlockId>,
  /// The ink block it was: its commands stay, those of other ink may go on with them, and it may come back.
  pub gone: Option<BlockId>,
  pub counts: Counts,
  /// Its room in `Scene::flat`; it may use less.
  pub flat: Range<u32>,
  /// The end of `Scene::highlighter` after it.
  pub highlighter_end: u32,
  /// The end of the ink in `Scene::shapes` after it.
  pub ink_end: InkAt,
  pub bounds: Edges,
  pub kind: PartKind,
  /// A stroke at the edge of `bounds` is gone.
  pub shrunk: bool,
  pub origin: Point,
  /// The block it is anchored to.
  pub anchor: Option<BlockId>,
  /// Pictures in it with the longest side they are shown at, see `image_assets`.
  pub pictures: Vec<(AssetId, Option<f32>)>,
  /// Top-level paragraphs: item index and main buffer, counted from the part's first text.
  pub paragraphs: Vec<(usize, usize)>,
  /// [`oxnote_core::text_layout`] of the text it shows.
  pub layout: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PartKind {
  /// Laid out alone whenever it changes.
  #[default]
  Loose,
  /// An ink block. `joined`: it goes on with the ink command of the part before it.
  Ink { joined: bool },
  /// Only laid out with the whole page: a PDF page, or ink within text.
  Fixed,
}

impl Part {
  pub fn anchor_of(block: &Block) -> Option<BlockId> {
    match block.anchor {
      Some(Anchor::Block { block }) => Some(block),
      _ => None,
    }
  }

  pub fn is_ink(&self) -> bool {
    matches!(self.kind, PartKind::Ink { .. })
  }
}

/// What the GPU has to follow after blocks were replaced.
#[derive(Debug, Default)]
pub struct Followup {
  /// Ranges of `Scene::flat` that hold something else now.
  pub flat: Vec<Range<u32>>,
  /// `Scene::flat` was put together anew.
  pub flat_all: bool,
  /// In order: these pictures went, and so many came in their place.
  pub images: Vec<(Range<usize>, usize)>,
}

/// The text a block had, by the fingerprint of what it was shaped from: what did not change is used again.
#[derive(Default)]
pub struct Pool<'a> {
  old: &'a mut [TextBox],
  by_print: HashMap<u64, Vec<usize>>,
  taken: Vec<usize>,
}

impl<'a> Pool<'a> {
  pub fn new(old: &'a mut [TextBox]) -> Self {
    let mut by_print: HashMap<u64, Vec<usize>> = HashMap::new();
    for (i, t) in old.iter().enumerate().rev() {
      by_print.entry(t.print).or_default().push(i);
    }
    Self {
      old,
      by_print,
      taken: Vec::new(),
    }
  }

  pub fn take(&mut self, print: u64) -> Option<Buffer> {
    let i = self.by_print.get_mut(&print)?.pop()?;
    self.taken.push(i);
    Some(std::mem::replace(&mut self.old[i].buffer, no_text()))
  }

  /// Gives back what was taken and is in `texts` now.
  pub fn put_back(self, texts: Vec<TextBox>) {
    let mut taken: HashMap<u64, Vec<usize>> = HashMap::new();
    for i in self.taken.into_iter().rev() {
      taken.entry(self.old[i].print).or_default().push(i);
    }
    for t in texts {
      if let Some(i) = taken.get_mut(&t.print).and_then(Vec::pop) {
        self.old[i].buffer = t.buffer;
      }
    }
  }
}

pub fn no_text() -> Buffer {
  Buffer::new_empty(Metrics::new(1.0, 1.0))
}

/// A block laid out alone, with indices and ranges from 0 on.
pub struct Laid {
  pub scene: Scene,
  pub rect: Rect,
}

/// Unused room in `Scene::flat` beyond which it is put together anew.
pub const FLAT_WASTE: usize = 1024;

impl Scene {
  pub fn part_of(&self, block: BlockId) -> Option<usize> {
    self.parts.iter().position(|p| p.block == Some(block))
  }

  /// What the parts before `at` have.
  pub fn before(&self, at: usize) -> Counts {
    self.parts[..at].iter().fold(Counts::default(), |c, p| c.add(p.counts))
  }

  /// The bounds of the page from those of its parts.
  pub fn fit(&mut self) {
    let mut all = Edges::default();
    self.parts.iter().for_each(|p| all.join(p.bounds));
    self.edges = all;
    self.bounds = all.rect();
  }

  /// Whether a part can go in at `at` without coming between ink drawn at once.
  pub fn opens(&self, at: usize) -> bool {
    // layers that draw nothing do not keep the ones around them apart
    let silent = |p: &&Part| p.kind == PartKind::Ink { joined: false } && p.counts.cmds == 0;
    let next = self.parts[at..].iter().find(|p| !silent(p));
    next.is_none_or(|p| p.kind != PartKind::Ink { joined: true })
  }

  /// Takes a part that is not ink off the page.
  pub fn take_part(&mut self, at: usize, todo: &mut Followup) {
    let start = self.before(at);
    let part = self.parts.remove(at);
    let n = part.counts;
    if let Some(block) = part.block {
      self.blocks.remove(&block);
    }
    self.cmds.drain(start.cmds..start.cmds + n.cmds);
    for runs in &mut self.runs {
      runs.drain(start.cmds..start.cmds + n.cmds);
    }
    self.images.drain(start.images..start.images + n.images);
    self.boxes.drain(start.boxes..start.boxes + n.boxes);
    self.shift(start, |i, by| i - by, n);
    if n.images > 0 {
      todo.images.push((start.images..start.images + n.images, 0));
    }
    self.flat_waste += part.flat.len();
    self.texts.drain(start.texts..start.texts + n.texts);
  }

  /// Puts a block laid out alone in as part `at`.
  pub fn put_part(&mut self, at: usize, laid: Laid, todo: &mut Followup) {
    let Laid { mut scene, rect } = laid;
    let mut part = scene.parts.pop().expect("one block");
    let start = self.before(at);
    let n = part.counts;
    let below = at.checked_sub(1).map_or(0, |i| self.parts[i].highlighter_end);
    part.highlighter_end = below;
    part.ink_end = self.ink_before(at);
    let flat = self.room(scene.flat.len());
    self.flat[flat.start as usize..][..scene.flat.len()].copy_from_slice(&scene.flat);
    if !scene.flat.is_empty() {
      todo.flat.push(flat.start..flat.start + scene.flat.len() as u32);
    }
    let move_flat = |r: &mut Range<u32>| *r = r.start + flat.start..r.end + flat.start;
    for cmd in &mut scene.cmds {
      match cmd {
        Cmd::Flat(r) => move_flat(r),
        Cmd::Text(r) => *r = r.start + start.texts..r.end + start.texts,
        Cmd::Image(i) => *i += start.images,
        Cmd::Box(i) => *i += start.boxes,
        Cmd::Shapes(_) | Cmd::InkTiles(_) | Cmd::Pdf(_) => unreachable!("only laid out with the page"),
      }
    }
    for i in &mut scene.images {
      i.highlighter_below = below;
      i.placeholder.iter_mut().for_each(|p| move_flat(&mut p.range));
    }
    for b in &mut scene.boxes {
      b.highlighter_below = below;
      b.image.iter_mut().for_each(|i| *i += start.images);
    }
    self.shift(start, |i, by| i + by, n);
    if n.images > 0 {
      todo.images.push((start.images..start.images, n.images));
    }
    let runs: Vec<Vec<Run>> = scene.cmds.iter().map(|c| flat_runs(&self.flat, c)).collect();
    for (level, all) in self.runs.iter_mut().enumerate() {
      let new = if level == 0 {
        runs.clone()
      } else {
        vec![Vec::new(); n.cmds]
      };
      all.splice(start.cmds..start.cmds, new);
    }
    self.cmds.splice(start.cmds..start.cmds, scene.cmds);
    self.texts.splice(start.texts..start.texts, scene.texts);
    self.images.splice(start.images..start.images, scene.images);
    self.boxes.splice(start.boxes..start.boxes, scene.boxes);
    if let Some(block) = part.block {
      self.blocks.insert(block, rect);
    }
    part.flat = flat;
    self.parts.insert(at, part);
    if self.flat_waste > FLAT_WASTE.max(self.flat.len() / 2) {
      self.pack_flat();
      todo.flat.clear();
      todo.flat_all = true;
    }
  }

  /// Room for `n` shapes at the end of `flat`.
  fn room(&mut self, n: usize) -> Range<u32> {
    let start = self.flat.len() as u32;
    self.flat.resize(self.flat.len() + n, bytemuck::Zeroable::zeroed());
    start..self.flat.len() as u32
  }

  /// Leaves out the room of parts that are gone.
  fn pack_flat(&mut self) {
    let old = std::mem::take(&mut self.flat);
    let (mut cmd, mut image) = (0, 0);
    for part in &mut self.parts {
      let start = self.flat.len() as u32;
      let moved = |r: &mut Range<u32>| *r = r.start - part.flat.start + start..r.end - part.flat.start + start;
      self
        .flat
        .extend_from_slice(&old[part.flat.start as usize..part.flat.end as usize]);
      for ci in cmd..cmd + part.counts.cmds {
        if let Cmd::Flat(r) = &mut self.cmds[ci] {
          moved(r);
          self.runs[0][ci].iter_mut().for_each(|r| moved(&mut r.range));
        }
      }
      for i in &mut self.images[image..image + part.counts.images] {
        i.placeholder.iter_mut().for_each(|p| moved(&mut p.range));
      }
      cmd += part.counts.cmds;
      image += part.counts.images;
      part.flat = start..self.flat.len() as u32;
    }
    self.flat_waste = 0;
  }

  /// Moves the indices in what comes after `at` by `n`.
  fn shift(&mut self, at: Counts, by: impl Fn(usize, usize) -> usize, n: Counts) {
    if n.texts + n.images + n.boxes > 0 {
      for cmd in &mut self.cmds[at.cmds..] {
        match cmd {
          Cmd::Text(r) => *r = by(r.start, n.texts)..by(r.end, n.texts),
          Cmd::Image(i) => *i = by(*i, n.images),
          Cmd::Box(i) => *i = by(*i, n.boxes),
          Cmd::Flat(_) | Cmd::Shapes(_) | Cmd::InkTiles(_) | Cmd::Pdf(_) => {}
        }
      }
    }
    if n.images > 0 {
      for b in &mut self.boxes[at.boxes..] {
        b.image.iter_mut().for_each(|i| *i = by(*i, n.images));
      }
    }
  }

  /// An ink block whose strokes are all in the overlay of the canvas.
  pub fn put_ink(&mut self, at: usize, now: &PlacedBlock<'_>, bounds: Edges) {
    let end = self.flat.len() as u32;
    let part = Part {
      block: Some(now.block.id),
      flat: end..end,
      highlighter_end: at.checked_sub(1).map_or(0, |i| self.parts[i].highlighter_end),
      ink_end: self.ink_before(at),
      bounds,
      kind: PartKind::Ink { joined: false },
      origin: now.origin,
      anchor: Part::anchor_of(now.block),
      ..Default::default()
    };
    self.parts.insert(at, part);
    self.ink_origins.insert(now.block.id, now.origin);
  }
}

/// `cmd` cut into runs if it draws from `flat`.
pub fn flat_runs(flat: &[Shape], cmd: &Cmd) -> Vec<Run> {
  match cmd {
    Cmd::Flat(r) => shape_runs(flat, r.clone()),
    _ => Vec::new(),
  }
}
