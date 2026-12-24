//! Where the erased strokes of an ink block were. A stroke keeps its place among the others for as long as the block is
//! there, so one that comes back is drawn where it was, whoever erased or brought back its neighbours meanwhile.
#![cfg_attr(
  not(test),
  deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)
)]

use std::collections::{HashSet, VecDeque};

use oxnote_core::{Stroke, StrokeId};

use crate::conflict::IdMap;

/// A stroke that is there, or `None` for the start of the block.
pub(crate) type Place = Option<StrokeId>;

/// Erased strokes next to each other, in order. Mostly it is one, which then needs no memory of its own.
#[derive(Clone, Debug)]
enum Run {
  One(StrokeId),
  More(VecDeque<StrokeId>),
}

impl From<Run> for VecDeque<StrokeId> {
  fn from(run: Run) -> Self {
    match run {
      Run::One(id) => VecDeque::from([id]),
      Run::More(ids) => ids,
    }
  }
}

/// The erased strokes of one ink block.
#[derive(Clone, Debug, Default)]
pub struct Erased {
  /// The erased strokes between a stroke that is there and the next one that is.
  runs: IdMap<Place, Run>,
  /// For each erased stroke one that comes before it, erased or not: the one its run hung on at some time.
  before: IdMap<StrokeId, Place>,
}

impl Erased {
  pub fn is_empty(&self) -> bool {
    self.before.is_empty()
  }

  pub(crate) fn with_capacity(strokes: usize, runs: usize) -> Self {
    let mut out = Self::default();
    out.before.reserve(strokes);
    out.runs.reserve(runs);
    out
  }

  pub(crate) fn len(&self) -> usize {
    self.before.len()
  }

  pub(crate) fn runs(&self) -> usize {
    self.runs.len()
  }

  pub fn contains(&self, id: StrokeId) -> bool {
    self.before.contains_key(&id)
  }

  /// Rough heap size.
  pub(crate) fn bytes(&self) -> usize {
    self.before.len() * 128
  }

  /// How many erased strokes there are behind `place`, and which.
  pub(crate) fn run(&self, place: Place) -> (usize, impl Iterator<Item = StrokeId>) {
    let (one, more) = match self.runs.get(&place) {
      None => (None, None),
      Some(Run::One(id)) => (Some(*id), None),
      Some(Run::More(ids)) => (None, Some(ids)),
    };
    let len = more.map_or(usize::from(one.is_some()), VecDeque::len);
    (len, one.into_iter().chain(more.into_iter().flatten().copied()))
  }

  /// Makes `run` the strokes behind `place`, which has none.
  pub(crate) fn attach(&mut self, place: Place, run: VecDeque<StrokeId>) {
    let run = match run.len() {
      0 => return,
      1 => run.front().copied().map(Run::One),
      _ => Some(Run::More(run)),
    };
    self.runs.extend(run.map(|r| (place, r)));
  }

  /// Takes the strokes behind `place` out.
  pub(crate) fn detach(&mut self, place: Place) -> VecDeque<StrokeId> {
    self.runs.remove(&place).map(Into::into).unwrap_or_default()
  }

  /// Takes the stroke at `index` behind `place` out; what is behind it there.
  pub(crate) fn take(&mut self, place: Place, index: usize) -> VecDeque<StrokeId> {
    let Some(Run::More(run)) = self.runs.remove(&place) else {
      return VecDeque::new();
    };
    let (mut head, tail) = split(run, index + 1);
    head.pop_back();
    self.attach(place, head);
    tail
  }

  /// `id`, which came right after `place` and its erased strokes `run`, is erased.
  pub(crate) fn erase(&mut self, place: Place, run: &mut VecDeque<StrokeId>, id: StrokeId) {
    self.before.insert(id, place);
    let own = match self.runs.is_empty() {
      true => None,
      false => self.runs.remove(&Some(id)),
    };
    match own {
      None => run.push_back(id),
      Some(Run::One(next)) => run.extend([id, next]),
      Some(Run::More(mut own)) => {
        own.push_front(id);
        if own.len() > run.len() {
          std::mem::swap(run, &mut own);
          own.into_iter().rev().for_each(|s| run.push_front(s));
        } else {
          run.extend(own);
        }
      }
    }
  }

  /// [`Erased::erase`] of one stroke.
  pub(crate) fn erase_one(&mut self, place: Place, id: StrokeId) {
    if self.runs.contains_key(&place) || self.runs.contains_key(&Some(id)) {
      let mut run = self.detach(place);
      self.erase(place, &mut run, id);
      self.attach(place, run);
    } else {
      self.put_one(place, id);
    }
  }

  pub(crate) fn reserve(&mut self, more: usize) {
    self.before.reserve(more);
  }

  /// Erased `id` behind `place`, which has none.
  pub(crate) fn put_one(&mut self, place: Place, id: StrokeId) {
    self.before.insert(id, place);
    self.runs.insert(place, Run::One(id));
  }

  /// Erased `run` behind `place`, which has none.
  pub(crate) fn put(&mut self, place: Place, run: VecDeque<StrokeId>) {
    self.before.extend(run.iter().map(|id| (*id, place)));
    self.attach(place, run);
  }

  /// `id` is no longer erased; whether it was, and then a stroke before it.
  pub(crate) fn revive(&mut self, id: StrokeId) -> Option<Place> {
    self.before.remove(&id)
  }

  /// Index of `id` in the run of `place`.
  fn index_in(&self, place: Place, id: StrokeId) -> Option<usize> {
    match self.runs.get(&place)? {
      Run::One(s) => (*s == id).then_some(0),
      Run::More(run) => index_in(run, id),
    }
  }

  /// `place`, or if that is erased an earlier stroke that is not.
  fn there(&self, mut place: Place) -> Place {
    // no more steps than strokes, should a damaged log hold a stroke twice
    for _ in 0..=self.before.len() {
      match place.and_then(|id| self.before.get(&id)) {
        Some(earlier) => place = *earlier,
        None => return place,
      }
    }
    None
  }

  /// The place whose run has `id`, and its index there. `before`: a stroke that comes before it, `hint`: a place to try
  /// first. `at` gives the index in `list` of a stroke that is there.
  pub(crate) fn find(
    &self,
    id: StrokeId,
    before: Place,
    hint: Option<Place>,
    list: &[Stroke],
    at: impl Fn(StrokeId) -> Option<usize>,
  ) -> Option<(Place, usize)> {
    if let Some(place) = hint
      && let Some(i) = self.index_in(place, id)
    {
      return Some((place, i));
    }
    let first = self.there(before);
    if let Some(i) = self.index_in(first, id) {
      return Some((first, i));
    }
    // strokes between them came back or are new
    let next = first.and_then(at).map_or(0, |i| i + 1);
    let mut later = list.iter().skip(next).map(|s| Some(s.id));
    later.find_map(|place| Some((place, self.index_in(place, id)?)))
  }

  pub(crate) fn before(&self, id: StrokeId) -> Option<Place> {
    self.before.get(&id).copied()
  }

  /// Every stroke of `list` and every erased one, in order.
  pub fn order_with(&self, list: &[Stroke]) -> Vec<StrokeId> {
    let mut out = Vec::with_capacity(list.len() + self.before.len());
    out.extend(self.run(None).1);
    for s in list {
      out.push(s.id);
      if !self.is_empty() {
        out.extend(self.run(Some(s.id)).1);
      }
    }
    out
  }

  /// The strokes `old` were replaced as a whole by `new`: what is missing there counts as erased.
  pub fn replaced(&mut self, old: &[Stroke], new: &[Stroke]) {
    let same = old.len() == new.len() && old.iter().zip(new).all(|(a, b)| a.id == b.id);
    if same {
      return;
    }
    let there: HashSet<StrokeId> = new.iter().map(|s| s.id).collect();
    let order = self.order_with(old);
    *self = Self::default();
    let (mut place, mut run) = (None, VecDeque::new());
    for id in order {
      if there.contains(&id) {
        self.put(place, std::mem::take(&mut run));
        place = Some(id);
      } else {
        run.push_back(id);
      }
    }
    self.put(place, run);
  }
}

/// Index of `id` in `run`: mostly at one of the ends.
pub(crate) fn index_in(run: &VecDeque<StrokeId>, id: StrokeId) -> Option<usize> {
  if run.back() == Some(&id) {
    return Some(run.len() - 1);
  }
  run.iter().position(|s| *s == id)
}

/// `run` up to `end` and from there on, moving the shorter part.
pub(crate) fn split(mut run: VecDeque<StrokeId>, end: usize) -> (VecDeque<StrokeId>, VecDeque<StrokeId>) {
  let end = end.min(run.len());
  if end < run.len() / 2 {
    let head = run.drain(..end).collect();
    (head, run)
  } else {
    let tail = run.split_off(end);
    (run, tail)
  }
}
