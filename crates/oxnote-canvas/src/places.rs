//! Where strokes added since the page was prepared are drawn: among its ink, each at the place it has in its block, so
//! that the page looks as one prepared now would.

use std::collections::HashMap;
use std::ops::Range;

use oxnote_core::{BlockId, Rect, StrokeId};
use oxnote_ink::index::FastMap;

use crate::detail::LEVELS;
use crate::ink_tiles::TileRun;
use crate::render::union;
use crate::scene::{Cmd, Scene, StrokeShapes};
use crate::{Added, Canvas};

/// The stroke right below another one in its block, `Some(None)` for the lowest, `None` for one that is not there.
pub type StrokeBelow<'a> = dyn Fn(BlockId, StrokeId) -> Option<Option<StrokeId>> + 'a;

type Key = (BlockId, StrokeId);

/// More places than this in the ink of the page are worth a new page in the background, with the strokes on top until
/// then: each splits a draw, and frames never wait for that.
const MOST_PLACES: usize = 8;
/// Strokes to pass at most in search of ones that the canvas knows: highlighter ink, or what others wrote.
const MOST_STEPS: usize = 20_000;

/// A place in the ink of a page: how many instances of `Scene::shapes` are below it, per level. A tiled page has none at
/// level 0: there it is this far in the tile of the stroke right below, if there is one.
#[derive(Clone, Copy, Debug, Default)]
pub struct InkAt(pub [u32; LEVELS], pub Option<u32>);

impl PartialEq for InkAt {
  fn eq(&self, other: &Self) -> bool {
    self.0 == other.0
  }
}

impl InkAt {
  fn below(s: &StrokeShapes) -> Self {
    Self::new(s, |r| r.start)
  }

  fn above(s: &StrokeShapes) -> Self {
    Self::new(s, |r| r.end)
  }

  fn new(s: &StrokeShapes, at: impl Fn(&Range<u32>) -> u32) -> Self {
    let mut levels = std::array::from_fn(|l| at(&s.ranges[l]));
    let tile = s.tile.map(|_| std::mem::take(&mut levels[0]));
    Self(levels, tile)
  }

  /// Orders places. Not every page has the last level.
  fn key(self) -> (u32, u32) {
    (self.0[1], self.0[0])
  }
}

/// Added pen strokes that lie at one place in the page.
#[derive(Debug, PartialEq)]
pub struct Insert {
  /// Within the ink of this command, or before it without `at`.
  pub cmd: usize,
  pub at: Option<InkAt>,
  /// With full detail in tiles: before this run of the layer, or in it before this instance of its tile.
  pub run: usize,
  pub cut: Option<u32>,
  /// Of the added ink.
  pub shapes: Range<u32>,
  pub bounds: Option<Rect>,
}

/// Which added strokes the page draws; the ones after them are above all of it. In drawing order.
#[derive(Debug, Default)]
pub struct Places {
  pub ink: Vec<Insert>,
  pub ink_top: u32,
  /// Highlighter ink that something hides from this command on.
  pub highlighter: Vec<(usize, Range<u32>, Option<Rect>)>,
  pub highlighter_top: u32,
}

/// What a stroke lies right above.
#[derive(Clone, Copy)]
enum On {
  /// The ink of the page up to there.
  Page(InkAt),
  /// An added stroke placed before.
  Added(usize),
  New(usize),
}

struct New {
  /// Where the strokes that it came with begin: all of them are below what was placed there while they were away.
  from: InkAt,
  slot: Option<usize>,
  part: usize,
  at: InkAt,
  /// The page draws it, and its end.
  restored: Option<InkAt>,
  /// The one right above it.
  next: Option<usize>,
}

impl Canvas {
  /// Finds the places of `new` strokes: added ones without a place yet, and ones that the page draws again, which may
  /// belong below added ones. Returns whether that changed the order of the added strokes. Once a page is asked for none
  /// get a place any more: they are on top until it is there. `slots` has the index of each added stroke.
  pub(crate) fn place_strokes(&mut self, new: &[Key], slots: &FastMap<Key, usize>, below: &StrokeBelow<'_>) -> bool {
    if self.added.is_empty() || new.is_empty() || self.places_asked {
      return false;
    }
    if let Some(moved) = self.place_simply(new, slots, below) {
      return moved;
    }
    let Some(scene) = &self.scene else { return false };
    let mut parts: HashMap<BlockId, Option<usize>> = HashMap::new();
    let mut part_of = |b: BlockId| *parts.entry(b).or_insert_with(|| scene.part_of(b));
    // the new stroke that each is, by slot, and for those that the page draws again
    let mut found: Vec<Option<usize>> = vec![None; self.added.len()];
    let mut back: FastMap<Key, Option<usize>> = FastMap::default();
    back.extend(new.iter().filter(|k| !slots.contains_key(k)).map(|k| (*k, None)));
    let mut news: Vec<New> = Vec::with_capacity(new.len());
    // what comes first at its place of the page, and right above an added stroke
    let mut lowest = Vec::new();
    let mut above: FastMap<usize, usize> = FastMap::default();
    let mut spots: Vec<InkAt> = Vec::new();
    let mut chain: Vec<(Key, Option<usize>)> = Vec::new();
    let (mut steps, mut lost, mut misplaced) = (0, false, false);
    for key in new {
      let slot = slots.get(key).copied();
      let (highlighter, done) = match slot {
        Some(i) => (self.added[i].highlighter, found[i]),
        None => (scene.strokes.get(key).is_none_or(|s| s.highlighter), back[key]),
      };
      if highlighter || done.is_some() {
        continue;
      }
      let Some(part) = part_of(key.0) else { continue };
      // down to one whose place is known, then up again
      chain.clear();
      chain.push((*key, slot));
      let mut at = *key;
      let on = loop {
        steps += 1;
        let Some(down) = below(at.0, at.1).filter(|_| steps <= MOST_STEPS) else {
          break None;
        };
        let Some(down) = down else {
          break Some(On::Page(scene.ink_before(part)));
        };
        at = (key.0, down);
        let slot = slots.get(&at).copied();
        let on = match slot {
          Some(i) if self.added[i].highlighter => continue,
          Some(i) => found[i].map(On::New).or(self.added[i].at.map(|_| On::Added(i))),
          None => match (back.get(&at), scene.strokes.get(&at)) {
            (_, Some(s)) if s.highlighter => continue,
            (Some(Some(n)), _) => Some(On::New(*n)),
            (Some(None), Some(_)) => None,
            (_, Some(s)) => Some(On::Page(InkAt::above(s))),
            (_, None) => break None,
          },
        };
        if on.is_some() {
          break on;
        }
        chain.push((at, slot));
      };
      let Some(mut on) = on else {
        lost = true;
        continue;
      };
      let from = match on {
        On::Page(at) => at,
        On::Added(slot) => self.added[slot].at.unwrap_or_default(),
        On::New(n) => news[n].from,
      };
      if let On::Page(at) = on
        && chain.iter().any(|c| c.1.is_some())
        && !spots.contains(&at)
      {
        spots.push(at);
        // one of them may be above the whole page
        if spots.len() > MOST_PLACES + 1 {
          self.ask_for_page();
          return false;
        }
      }
      for (key, slot) in chain.drain(..).rev() {
        let i = news.len();
        let at = match on {
          On::Page(at) => {
            lowest.push(i);
            at
          }
          On::Added(slot) => {
            above.insert(slot, i);
            self.added[slot].at.unwrap_or_default()
          }
          On::New(n) => {
            news[n].next = Some(i);
            news[n].restored.unwrap_or(news[n].at)
          }
        };
        match slot {
          Some(s) => found[s] = Some(i),
          None => drop(back.insert(key, Some(i))),
        }
        let page = scene.strokes.get(&key).filter(|_| slot.is_none());
        misplaced |= page.is_some_and(|s| InkAt::below(s).key() < at.key());
        news.push(New {
          from,
          slot,
          part,
          at,
          restored: page.map(InkAt::above),
          next: None,
        });
        on = On::New(i);
      }
    }

    // at one place first what lies right on the page there, then the others as they were, each with what lies on it
    struct Entry {
      part: usize,
      from: InkAt,
      at: InkAt,
      slot: Option<usize>,
      restored: Option<InkAt>,
    }
    let mut order: Vec<Entry> = Vec::with_capacity(self.added.len());
    let with_chain = |order: &mut Vec<Entry>, first: Option<usize>| {
      let mut next = first;
      while let Some(n) = next.map(|i| &news[i]) {
        order.push(Entry {
          part: n.part,
          from: n.from,
          at: n.at,
          slot: n.slot,
          restored: n.restored,
        });
        next = n.next;
      }
    };
    lowest.into_iter().for_each(|i| with_chain(&mut order, Some(i)));
    for (slot, a) in self.added.iter().enumerate().filter(|(i, _)| found[*i].is_none()) {
      let part = part_of(a.key.0).filter(|_| a.at.is_some() || a.highlighter);
      let at = a.at.unwrap_or_default();
      order.push(Entry {
        part: part.unwrap_or(usize::MAX),
        from: at,
        at,
        slot: Some(slot),
        restored: None,
      });
      with_chain(&mut order, above.get(&slot).copied());
    }
    order.sort_by_key(|e| (e.part, e.from.key()));
    // what lies above a stroke that the page draws again is above it there, too
    let mut floor = (usize::MAX, InkAt::default());
    for e in &mut order {
      if e.part != floor.0 {
        floor = (e.part, InkAt::default());
      }
      if e.at.key() < floor.1.key() && e.slot.is_none_or(|s| !self.added[s].highlighter) {
        e.at = floor.1;
      }
      if let Some(end) = e.restored.filter(|end| end.key() > floor.1.key()) {
        floor.1 = end;
      }
    }
    let mut last = None;
    let mut moved = false;
    for e in &order {
      if let Some(slot) = e.slot {
        moved |= last.replace(slot).is_some_and(|l| l > slot);
        self.added[slot].at = (e.part != usize::MAX).then_some(e.at);
      }
    }
    if moved {
      let mut all: Vec<Option<Added>> = std::mem::take(&mut self.added).into_iter().map(Some).collect();
      self.added = order.iter().filter_map(|e| all[e.slot?].take()).collect();
    }
    if lost || misplaced {
      self.ask_for_page();
    }
    moved
  }

  /// Asks for a new page because of the added strokes, once until it is there: a host drops the page on its way for one
  /// asked for later.
  pub(crate) fn ask_for_page(&mut self) {
    self.places_wanted |= !self.places_asked;
    self.places_asked = true;
  }

  /// Asks for a new page if one of `restored`, which the page draws where they were, now belongs above ink that it draws
  /// above them.
  pub(crate) fn check_restored(&mut self, restored: &[Key], slots: &FastMap<Key, usize>, below: &StrokeBelow<'_>) {
    let Some(scene) = &self.scene else { return };
    let mut steps = 0;
    let moved_up = restored.iter().any(|key| {
      let Some(shapes) = scene.strokes.get(key).filter(|s| !s.highlighter) else {
        return false;
      };
      let mut at = *key;
      while let Some(Some(down)) = below(at.0, at.1) {
        at.1 = down;
        let (highlighter, end) = match (slots.get(&at), scene.strokes.get(&at)) {
          (Some(i), _) => (self.added[*i].highlighter, self.added[*i].at),
          (None, Some(s)) => (s.highlighter, Some(InkAt::above(s))),
          (None, None) => return false,
        };
        if !highlighter {
          return end.is_none_or(|end| InkAt::below(shapes).key() < end.key());
        }
        steps += 1;
        if steps > MOST_STEPS {
          return false;
        }
      }
      false
    });
    if moved_up {
      self.ask_for_page();
    }
  }

  /// [`Self::place_strokes`] without looking at each added stroke, for the common steps: strokes of the page come back
  /// below all added ones, or one stroke is added to a block that has all the others. `None` if it is neither.
  fn place_simply(&mut self, new: &[Key], slots: &FastMap<Key, usize>, below: &StrokeBelow<'_>) -> Option<bool> {
    let scene = self.scene.as_ref()?;
    let (last, before) = self.added.split_last()?;
    if last.at.is_some() {
      let ink = self.added.iter().filter(|a| !a.highlighter);
      let lowest = ink.map(|a| a.at.map_or((0, 0), InkAt::key)).min();
      let clear = |s: &StrokeShapes| s.highlighter || lowest.is_none_or(|l| InkAt::above(s).key() <= l);
      if !new.iter().all(|k| scene.strokes.get(k).is_some_and(clear)) {
        return None;
      }
      self.check_restored(new, slots, below);
      return Some(false);
    }
    let [key] = new else { return None };
    if last.key != *key || before.iter().any(|a| a.key.0 != key.0 || a.at.is_none()) {
      return None;
    }
    let part = scene.part_of(key.0)?;
    let top = before.len();
    let (at, slot) = if last.highlighter {
      (InkAt::default(), top)
    } else {
      let down = below(key.0, key.1)?.map(|s| (key.0, s));
      match before.iter().rposition(|a| Some(a.key) == down) {
        Some(i) if before[i].highlighter => return None,
        Some(i) => (before[i].at?, i + 1),
        None => {
          let at = match down {
            None => scene.ink_before(part),
            Some(down) => InkAt::above(scene.strokes.get(&down).filter(|s| !s.highlighter)?),
          };
          let above = |a: &Added| !a.highlighter && a.at.is_some_and(|a| a.key() >= at.key());
          (at, before.iter().position(above).unwrap_or(top))
        }
      }
    };
    self.added[top].at = Some(at);
    self.added[slot..].rotate_right(1);
    Some(slot < top)
  }

  /// Where the page draws the added strokes. Asks for a new page if that takes many draws.
  pub(crate) fn places(&mut self) -> Places {
    self.places_found += 1;
    let mut out = Places::default();
    let (mut ink, mut highlighter) = (0, 0);
    let (mut ink_top, mut highlighter_top) = (None, None);
    if let Some(scene) = &self.scene {
      let mut place = Placing::new(scene);
      let mut last: Option<(Key, InkAt)> = None;
      for a in self.added.iter().filter(|a| !a.hidden) {
        let n = a.shapes.len() as u32;
        if a.highlighter {
          let shapes = highlighter..highlighter + n;
          highlighter += n;
          let cmd = a
            .at
            .filter(|_| highlighter_top.is_none())
            .and_then(|_| place.hidden_from(a.key.0));
          match (cmd, out.highlighter.last_mut()) {
            (None, _) => drop(highlighter_top.get_or_insert(shapes.start)),
            (Some(cmd), Some(l)) if l.0 == cmd => (l.1.end, l.2) = (shapes.end, union(l.2, a.bounds)),
            (Some(cmd), _) => out.highlighter.push((cmd, shapes, a.bounds)),
          }
          continue;
        }
        let shapes = ink..ink + n;
        ink += n;
        let Some(at) = a.at.filter(|_| ink_top.is_none()) else {
          ink_top.get_or_insert(shapes.start);
          continue;
        };
        let same = last.is_some_and(|(key, l)| key.0 == a.key.0 && l == at);
        last = Some((a.key, at));
        let new = if same { None } else { place.insert(a.key.0, at) };
        match (new, out.ink.last_mut()) {
          (None, _) if !same => ink_top = Some(shapes.start),
          (Some(i), l) if l.as_ref().is_none_or(|l| (l.cmd, l.at) != (i.cmd, i.at)) => out.ink.push(Insert {
            shapes,
            bounds: a.bounds,
            ..i
          }),
          (_, Some(l)) => (l.shapes.end, l.bounds) = (shapes.end, union(l.bounds, a.bounds)),
          (_, None) => {}
        }
      }
    }
    out.ink_top = ink_top.unwrap_or(ink);
    out.highlighter_top = highlighter_top.unwrap_or(highlighter);
    if out.ink.len() > MOST_PLACES {
      out.ink.clear();
      out.ink_top = 0;
      self.ask_for_page();
    }
    out
  }
}

/// Finds the commands of places.
struct Placing<'a> {
  scene: &'a Scene,
  parts: HashMap<BlockId, Option<usize>>,
  /// The first command of each part, and the end.
  starts: Vec<usize>,
  /// The last part with a command, and the last command that hides highlighter ink.
  last: Option<usize>,
  hides: Option<usize>,
}

impl<'a> Placing<'a> {
  fn new(scene: &'a Scene) -> Self {
    let hides = |c: &Cmd| matches!(c, Cmd::Image(_) | Cmd::Pdf(_) | Cmd::Box(_));
    let any = !(scene.images.is_empty() && scene.pdf.is_empty() && scene.boxes.is_empty());
    Self {
      scene,
      parts: HashMap::new(),
      starts: Vec::new(),
      last: scene.parts.iter().rposition(|p| p.counts.cmds > 0),
      hides: any.then(|| scene.cmds.iter().rposition(hides)).flatten(),
    }
  }

  fn part_of(&mut self, block: BlockId) -> Option<usize> {
    let scene = self.scene;
    *self.parts.entry(block).or_insert_with(|| scene.part_of(block))
  }

  fn start(&mut self, part: usize) -> usize {
    if self.starts.is_empty() {
      let mut n = 0;
      self.starts.push(0);
      self.starts.extend(self.scene.parts.iter().map(|p| {
        n += p.counts.cmds;
        n
      }));
    }
    self.starts[part]
  }

  /// The command from which on something may hide highlighter ink of `block`; `None` if nothing above it does.
  fn hidden_from(&mut self, block: BlockId) -> Option<usize> {
    let hides = self.hides?;
    let part = self.part_of(block)?;
    Some(self.start(part + 1)).filter(|cmd| *cmd <= hides)
  }

  /// Where `at` in `block` is drawn; `None` above the whole page.
  fn insert(&mut self, block: BlockId, at: InkAt) -> Option<Insert> {
    let part = self.part_of(block)?;
    let parts = &self.scene.parts;
    let end = parts.last().map_or(InkAt::default(), |p| p.ink_end);
    if self.last.is_none_or(|l| l <= part) && at.key() >= end.key() {
      return None;
    }
    let within = |cmd| Insert {
      cmd,
      at: Some(at),
      run: 0,
      cut: None,
      shapes: 0..0,
      bounds: None,
    };
    let cmds = parts[part].counts.cmds;
    let start = self.start(part);
    if cmds > 0 && at.key() > self.scene.ink_before(part).key() {
      return Some(self.in_tiles(within(start), at));
    }
    // ink goes on with the command of the ink before it, across layers that have none
    let before = parts[..part].iter().rposition(|p| !p.is_ink() || p.counts.cmds > 0);
    match before.filter(|p| cmds == 0 && parts[*p].is_ink()) {
      Some(p) => Some(self.start(p)).map(|cmd| self.in_tiles(within(cmd), at)),
      None => Some(Insert {
        at: None,
        ..within(start)
      }),
    }
  }

  fn in_tiles(&self, mut insert: Insert, at: InkAt) -> Insert {
    let Cmd::InkTiles(layer) = &self.scene.cmds[insert.cmd] else {
      return insert;
    };
    let runs = &self.scene.ink.layers[*layer].runs;
    insert.run = runs.partition_point(|r| r.coarse.end <= at.0[1]);
    let Some(run) = runs.get(insert.run).filter(|r| r.coarse.start < at.0[1]) else {
      return insert;
    };
    insert.cut = at.1.or_else(|| Some(self.cut_in(run, at)));
    debug_assert_eq!(insert.cut, Some(self.cut_in(run, at)));
    insert
  }

  /// How far the ink below `at` goes in the tile of `run`.
  fn cut_in(&self, run: &TileRun, at: InkAt) -> u32 {
    let strokes = &self.scene.ink.tiles[run.tile as usize].strokes;
    let first = strokes.partition_point(|s| s.range.start < run.range.start);
    let below = |key: &Option<Key>| {
      let shapes = key.and_then(|k| self.scene.strokes.get(&k).or_else(|| self.scene.erased.get(&k)));
      shapes.is_some_and(|s| s.ranges[1].start < at.0[1])
    };
    let n = strokes[first..].partition_point(|s| s.range.start < run.range.end && below(&s.key));
    strokes.get(first + n).map_or(run.range.end, |s| s.range.start)
  }
}

impl Scene {
  /// The place below the ink of part `at`.
  pub fn ink_before(&self, at: usize) -> InkAt {
    at.checked_sub(1).map_or(InkAt::default(), |i| self.parts[i].ink_end)
  }
}
