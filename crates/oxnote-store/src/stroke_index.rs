//! Where the strokes of an ink block are, and where the erased ones were. Every stroke the block ever had has a label
//! that sorts it among all others. Erasing one leaves its label, so it comes back to its place, whoever erased or
//! brought back its neighbours meanwhile, and no other stroke has to be touched.
#![cfg_attr(
  not(test),
  deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)
)]

use std::sync::Arc;

use oxnote_core::{Stroke, StrokeId};

use crate::conflict::IdMap;
use crate::op::Patch;

/// Labels are even; this bit beside one says that the stroke is erased.
const GONE: u64 = 1;
/// Between labels given in order.
const STEP: u64 = 1 << 40;
/// Between a stroke that goes in between others and the one before it, as more often follow behind it.
const NEAR: u64 = 1 << 20;

/// What an operation changed.
#[derive(Default)]
pub(crate) struct InkStatsDelta {
  pub(crate) strokes: isize,
  pub(crate) points: isize,
  pub(crate) bytes: isize,
}

impl InkStatsDelta {
  fn add(&mut self, s: &Stroke) {
    self.strokes += 1;
    self.points += s.points.len() as isize;
    self.bytes += stroke_bytes(s) as isize;
  }

  fn sub(&mut self, s: &Stroke) {
    self.strokes -= 1;
    self.points -= s.points.len() as isize;
    self.bytes -= stroke_bytes(s) as isize;
  }
}

/// Rough heap size.
pub(crate) fn stroke_bytes(s: &Stroke) -> usize {
  64 + s.points.len() * 10
}

#[derive(Clone, Debug, Default)]
pub(crate) struct StrokeIndex {
  /// Label of every stroke, with [`GONE`]. While a snapshot being written shares it, changes go to `recent`.
  at: Arc<IdMap<StrokeId, u64>>,
  recent: IdMap<StrokeId, u64>,
  /// Of the strokes that are there, in the order of the list.
  labels: Arc<Vec<u64>>,
  /// Whether `at` has the strokes that are there: only editing needs them.
  filled: bool,
  /// Whether the list holds an id twice (a damaged log).
  twice: bool,
  gone: usize,
  /// The last of all strokes and its label.
  last: Option<(u64, StrokeId)>,
  /// Labels of the strokes that went in between two others last, each with the one that follows it: what another device
  /// drew meanwhile comes one behind the other, and two others may do so by turns.
  gaps: [(u64, u64); 2],
}

impl StrokeIndex {
  /// `gone`: the erased strokes in order, each with the number of strokes of `list` before it.
  pub(crate) fn new(list: &[Stroke], gone: &[(usize, StrokeId)]) -> Self {
    let mut at = IdMap::default();
    at.reserve(if gone.is_empty() { 0 } else { list.len() + gone.len() });
    let mut labels = Vec::with_capacity(list.len());
    let step = step_for(list.len() + gone.len());
    let (mut label, mut last) = (0, None);
    let mut rest = gone.iter().peekable();
    for i in 0..=list.len() {
      while let Some((_, id)) = rest.next_if(|g| g.0 <= i) {
        label += step;
        at.insert(*id, label | GONE);
        last = Some((label, *id));
      }
      if let Some(s) = list.get(i) {
        label += step;
        labels.push(label);
        last = Some((label, s.id));
      }
    }
    Self {
      gone: at.len(),
      at: Arc::new(at),
      recent: IdMap::default(),
      labels: Arc::new(labels),
      filled: false,
      twice: false,
      last,
      gaps: Default::default(),
    }
  }

  /// For `list`, with the strokes of `order` it does not have as erased ones, each behind the one before it there.
  pub(crate) fn with_order(list: &[Stroke], order: &[StrokeId]) -> Self {
    let mut gone = Vec::new();
    let mut next = 0;
    for id in order {
      match list.get(next) {
        Some(s) if s.id == *id => next += 1,
        _ => gone.push((next, *id)),
      }
    }
    if next < list.len() {
      // not all of `list`, or in another order
      let places: IdMap<StrokeId, usize> = list.iter().enumerate().map(|(i, s)| (s.id, i + 1)).collect();
      let mut place = 0;
      gone.clear();
      for id in order {
        match places.get(id) {
          Some(i) => place = *i,
          None => gone.push((place, *id)),
        }
      }
      gone.sort_by_key(|g| g.0);
    }
    Self::new(list, &gone)
  }

  /// Makes strokes that are there known by id.
  pub(crate) fn fill(&mut self, list: &[Stroke]) {
    if self.filled {
      return;
    }
    self.filled = true;
    let (at, labels) = (changing(&mut self.at, &mut self.recent), &self.labels);
    at.reserve(list.len());
    let before = at.len();
    for (s, label) in list.iter().zip(labels.iter()) {
      let known = at.entry(s.id).or_insert(*label);
      if *known & GONE == 0 {
        *known = *label;
      }
    }
    self.twice = at.len() - before < list.len();
  }

  /// For a snapshot of the block, without what can be worked out from the strokes.
  #[cfg(not(target_arch = "wasm32"))]
  pub(crate) fn snapshot(&self) -> Self {
    Self {
      at: Arc::clone(&self.at),
      recent: self.recent.clone(),
      labels: match self.filled && !self.twice {
        true => Arc::default(),
        false => Arc::clone(&self.labels),
      },
      ..*self
    }
  }

  pub(crate) fn filled(&self) -> bool {
    self.filled
  }

  pub(crate) fn gone(&self) -> usize {
    self.gone
  }

  /// The last of all strokes, erased or not.
  pub(crate) fn last(&self) -> Option<StrokeId> {
    self.last.map(|l| l.1)
  }

  pub(crate) fn knows(&self, id: StrokeId) -> bool {
    self.get(id).is_some()
  }

  /// Whether the stroke is there; for a filled index.
  pub(crate) fn has(&self, id: StrokeId) -> bool {
    self.get(id).is_some_and(|v| v & GONE == 0)
  }

  fn get(&self, id: StrokeId) -> Option<u64> {
    let recent = match self.recent.is_empty() {
      true => None,
      false => self.recent.get(&id),
    };
    recent.or_else(|| self.at.get(&id)).copied()
  }

  /// Index in the list.
  pub(crate) fn position(&self, id: StrokeId) -> Option<usize> {
    self.get(id).filter(|v| v & GONE == 0).and_then(|v| self.find(v))
  }

  fn find(&self, label: u64) -> Option<usize> {
    match self.labels.last() {
      Some(last) if *last == label => Some(self.labels.len() - 1),
      _ => self.labels.binary_search(&label).ok(),
    }
  }

  /// Marks a stroke as erased or as there again; its label if that is new.
  fn set_gone(&mut self, id: StrokeId, gone: bool) -> Option<u64> {
    let flag = u64::from(gone);
    if self.recent.is_empty()
      && let Some(at) = Arc::get_mut(&mut self.at)
    {
      let v = at.get_mut(&id).filter(|v| **v & GONE != flag)?;
      *v ^= GONE;
      return Some(*v & !GONE);
    }
    let v = self.get(id).filter(|v| v & GONE != flag)?;
    changing(&mut self.at, &mut self.recent).insert(id, v ^ GONE);
    Some(v & !GONE)
  }

  /// The erased strokes in order, each with the number of strokes of `list` before it.
  pub(crate) fn gone_in(&self, list: &[Stroke]) -> Vec<(usize, StrokeId)> {
    if self.gone == 0 {
      return Vec::new();
    }
    let mut gone = Vec::with_capacity(self.gone);
    let old = self.at.iter().filter(|(id, _)| !self.recent.contains_key(id));
    gone.extend(
      old
        .chain(&self.recent)
        .filter(|(_, v)| **v & GONE != 0)
        .map(|(id, v)| (*v, *id)),
    );
    gone.sort_unstable();
    let label = |i: usize| match self.labels.get(i) {
      Some(l) => Some(*l),
      None => self.get(list.get(i)?.id),
    };
    let mut i = 0;
    let places = gone.into_iter().map(|(v, id)| {
      while label(i).is_some_and(|l| l < v) {
        i += 1;
      }
      (i, id)
    });
    places.collect()
  }

  /// Every stroke, erased or not, in order.
  pub(crate) fn order(&self, list: &[Stroke]) -> Vec<StrokeId> {
    let gone = self.gone_in(list);
    let mut out = Vec::with_capacity(list.len() + gone.len());
    let mut gone = gone.into_iter().peekable();
    for i in 0..=list.len() {
      while let Some((_, id)) = gone.next_if(|g| g.0 <= i) {
        out.push(id);
      }
      out.extend(list.get(i).map(|s| s.id));
    }
    out
  }

  /// See [`crate::Op::AddStrokes`].
  pub(crate) fn add(
    &mut self,
    list: &mut Vec<Stroke>,
    mut strokes: Vec<Stroke>,
    after: Patch<StrokeId>,
  ) -> InkStatsDelta {
    self.fill(list);
    let mut delta = InkStatsDelta::default();
    // mostly all of them were erased, and go back as they come
    let mut labels = Vec::with_capacity(strokes.len());
    labels.extend(strokes.iter().map_while(|s| self.set_gone(s.id, false)));
    self.gone -= labels.len();
    let rest = strokes.split_off(labels.len());
    strokes.iter().for_each(|s| delta.add(s));
    if !rest.is_empty() {
      self.add_rest(list, (&mut labels, &mut strokes), rest, after, &mut delta);
    }
    self.put(list, labels, strokes);
    delta
  }

  /// `coming`: labels and strokes that go into the list after this.
  fn add_rest(
    &mut self,
    list: &mut [Stroke],
    coming: (&mut Vec<u64>, &mut Vec<Stroke>),
    strokes: Vec<Stroke>,
    after: Patch<StrokeId>,
    delta: &mut InkStatsDelta,
  ) {
    let (labels, coming) = coming;
    // the label that the next new stroke goes behind, and the one after that if it is known
    let mut before: Option<u64> = labels.last().copied();
    let mut next: Option<u64> = None;
    for s in strokes {
      let known = self.get(s.id);
      if let Some(v) = known.filter(|v| v & GONE == 0) {
        let slot = match self.find(v) {
          Some(i) => list.get_mut(i),
          None => labels.iter().position(|l| *l == v).and_then(|i| coming.get_mut(i)),
        };
        if let Some(slot) = slot {
          delta.sub(slot);
          delta.add(&s);
          *slot = s;
        }
        continue;
      }
      delta.add(&s);
      if known.is_some() {
        let Some(label) = self.set_gone(s.id, false) else {
          continue;
        };
        self.gone -= 1;
        (before, next) = (Some(label), None);
        labels.push(label);
        coming.push(s);
        continue;
      }
      let mut low = before.unwrap_or_else(|| self.label_of(after));
      let mut high = next.unwrap_or_else(|| self.after(low, !coming.is_empty()));
      let label = between(low, high).unwrap_or_else(|| {
        let new = self.spread();
        labels.iter_mut().for_each(|l| *l = new(*l));
        low = new(low);
        high = self.after(low, !coming.is_empty());
        between(low, high).unwrap_or(low)
      });
      changing(&mut self.at, &mut self.recent).insert(s.id, label);
      if self.last.is_none_or(|l| l.0 < label) {
        self.last = Some((label, s.id));
      }
      (before, next) = (Some(label), Some(high));
      if high != u64::MAX {
        // the oldest one goes, but one that ends here now would be wrong
        let [first, second] = self.gaps;
        self.gaps = [(label, high), if first.0 == low { second } else { first }];
      }
      labels.push(label);
      coming.push(s);
    }
  }

  /// The label that a new stroke with `after` goes behind.
  fn label_of(&self, after: Patch<StrokeId>) -> u64 {
    match after {
      Some(None) => 0,
      after => {
        let known = after.flatten().and_then(|id| self.get(id));
        known.map_or(self.last.map_or(0, |l| l.0), |v| v & !GONE)
      }
    }
  }

  /// The label that follows `label`. `coming`: there may be some that are neither erased nor in the list yet.
  fn after(&self, label: u64, coming: bool) -> u64 {
    if self.last.is_none_or(|l| l.0 <= label) {
      return u64::MAX;
    }
    if let Some(gap) = self.gaps.iter().find(|g| g.0 == label && g.1 > label && !coming) {
      return gap.1;
    }
    let there = self.labels.get(self.labels.partition_point(|l| *l <= label));
    let there = there.copied().unwrap_or(u64::MAX);
    if self.gone == 0 && !coming {
      return there;
    }
    #[cfg(test)]
    crate::conflict::LOOKUPS.set(crate::conflict::LOOKUPS.get() + self.at.len());
    let all = self.at.values().chain(self.recent.values()).map(|v| v & !GONE);
    all.filter(|v| *v > label).fold(there, u64::min)
  }

  /// Gives all strokes new labels with room between them; what became of an old one.
  fn spread(&mut self) -> impl Fn(u64) -> u64 + use<> {
    let mut old: Vec<u64> = self
      .at
      .values()
      .chain(self.recent.values())
      .map(|v| v & !GONE)
      .collect();
    old.extend(self.labels.iter());
    old.sort_unstable();
    old.dedup();
    let step = step_for(old.len());
    let new = move |label: u64| old.partition_point(|l| *l < label) as u64 * step + if label == 0 { 0 } else { step };
    let entries = self.at.iter().chain(&self.recent);
    self.at = Arc::new(entries.map(|(id, v)| (*id, new(v & !GONE) | (v & GONE))).collect());
    self.recent = IdMap::default();
    self.labels = Arc::new(self.labels.iter().map(|l| new(*l)).collect());
    self.last = self.last.map(|(l, id)| (new(l), id));
    self.gaps = Default::default();
    new
  }

  /// Puts strokes, each with its label, where they belong in the list.
  fn put(&mut self, list: &mut Vec<Stroke>, mut new: Vec<u64>, mut strokes: Vec<Stroke>) {
    let labels = Arc::make_mut(&mut self.labels);
    if !new.is_sorted() {
      let mut both: Vec<_> = new.into_iter().zip(strokes).collect();
      both.sort_by_key(|b| b.0);
      (new, strokes) = both.into_iter().unzip();
    }
    let (Some(first), Some(last)) = (new.first(), new.last()) else {
      return;
    };
    let at = match labels.last().is_none_or(|l| l < first) {
      true => labels.len(),
      false => labels.partition_point(|l| l < first),
    };
    if labels.get(at).is_none_or(|l| l > last) {
      if at == labels.len() {
        labels.append(&mut new);
        list.append(&mut strokes);
      } else if new.len() == 1 {
        labels.insert(at, *first);
        strokes.pop().into_iter().for_each(|s| list.insert(at, s));
      } else {
        labels.splice(at..at, new);
        list.splice(at..at, strokes);
      }
      return;
    }
    let (rest, rest_labels) = (list.split_off(at), labels.split_off(at));
    list.reserve(rest.len() + strokes.len());
    let mut new = new.into_iter().zip(strokes).peekable();
    let mut push = |(label, s)| {
      labels.push(label);
      list.push(s);
    };
    for (label, s) in rest_labels.into_iter().zip(rest) {
      while let Some(n) = new.next_if(|n| n.0 < label) {
        push(n);
      }
      push((label, s));
    }
    new.for_each(push);
  }

  /// See [`crate::Op::RemoveStrokes`].
  pub(crate) fn remove(&mut self, list: &mut Vec<Stroke>, ids: &[StrokeId]) -> InkStatsDelta {
    self.remove_some(list, ids, &mut Vec::new())
  }

  /// [`Self::remove`]; those that are not there go into `absent`.
  pub(crate) fn remove_some(
    &mut self,
    list: &mut Vec<Stroke>,
    ids: &[StrokeId],
    absent: &mut Vec<StrokeId>,
  ) -> InkStatsDelta {
    self.fill(list);
    let mut delta = InkStatsDelta::default();
    let mut gone: Vec<u64> = Vec::with_capacity(ids.len());
    for id in ids {
      match self.set_gone(*id, true) {
        Some(label) => gone.push(label),
        None => absent.push(*id),
      }
    }
    self.gone += gone.len();
    if !gone.is_sorted() {
      gone.sort_unstable();
    }
    let (Some(first), Some(last)) = (gone.first(), gone.last()) else {
      return delta;
    };
    let (Some(first), Some(last)) = (self.find(*first), self.find(*last)) else {
      return delta;
    };
    let labels = Arc::make_mut(&mut self.labels);
    if last - first + 1 == gone.len() {
      if gone.len() == 1 {
        labels.remove(first);
        delta.sub(&list.remove(first));
      } else {
        labels.drain(first..=last);
        list.drain(first..=last).for_each(|s| delta.sub(&s));
      }
      return delta;
    }
    let mut next = gone.iter().peekable();
    let mut to = first;
    for from in first..labels.len() {
      if let Some(label) = labels.get(from)
        && next.next_if_eq(&label).is_some()
      {
        list.get(from).into_iter().for_each(|s| delta.sub(s));
        continue;
      }
      labels.swap(to, from);
      list.swap(to, from);
      to += 1;
    }
    labels.truncate(to);
    list.truncate(to);
    delta
  }
}

fn step_for(strokes: usize) -> u64 {
  STEP.min(u64::MAX / (strokes as u64 + 2)) & !GONE
}

/// The map to change: `at` with what waits in `recent`, or as long as a snapshot has that, `recent`.
fn changing<'a>(
  at: &'a mut Arc<IdMap<StrokeId, u64>>,
  recent: &'a mut IdMap<StrokeId, u64>,
) -> &'a mut IdMap<StrokeId, u64> {
  match Arc::get_mut(at) {
    Some(at) => {
      if !recent.is_empty() {
        at.extend(std::mem::take(recent));
      }
      at
    }
    None => recent,
  }
}

/// A label between two others, if there is one; `u64::MAX`: there is none after `low`.
fn between(low: u64, high: u64) -> Option<u64> {
  if high == u64::MAX {
    return low.checked_add(STEP).filter(|l| *l < u64::MAX - 1);
  }
  let step = ((high - low) / 2).min(NEAR) & !GONE;
  (step > 0).then_some(low + step)
}

/// [`StrokeIndex::add`] for a block of few strokes, none of them erased, that has no index.
pub(crate) fn add_to_few(list: &mut Vec<Stroke>, strokes: Vec<Stroke>, after: Patch<StrokeId>) -> InkStatsDelta {
  let mut delta = InkStatsDelta::default();
  let find = |list: &[Stroke], id| list.iter().position(|s| s.id == id);
  let mut at = match after {
    None => list.len(),
    Some(None) => 0,
    Some(Some(id)) => find(list, id).map_or(list.len(), |i| i + 1),
  };
  for s in strokes {
    delta.add(&s);
    if let Some(slot) = find(list, s.id).and_then(|i| list.get_mut(i)) {
      delta.sub(slot);
      *slot = s;
    } else {
      list.insert(at, s);
      at += 1;
    }
  }
  delta
}

/// Whether the two hold the same strokes in the same order, by id.
pub(crate) fn same_ids(a: &[Stroke], b: &[Stroke]) -> bool {
  a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.id == b.id)
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::Op;
  use crate::conflict::LOOKUPS;
  use crate::state::State;
  use oxnote_core::{Block, BlockContent, BlockId, Color, InkContent, InkPoint, InkTool, PageId, Point};

  fn strokes(n: usize) -> Vec<Stroke> {
    let points = vec![InkPoint::new(0.0, 0.0), InkPoint::new(1.0, 1.0)];
    let stroke = |_| Stroke {
      id: StrokeId::new(),
      tool: InkTool::Pen,
      color: Color::BLACK,
      width: 1.0,
      fit_to_curve: false,
      points: points.clone().into(),
    };
    (0..n).map(stroke).collect()
  }

  fn ids(list: &[Stroke]) -> Vec<StrokeId> {
    list.iter().map(|s| s.id).collect()
  }

  /// Every other stroke erased, the last one first, as by two devices that take turns, and all brought back.
  #[test]
  fn undo_beside_erased_neighbours_looks_at_few_strokes() {
    let all = strokes(4000);
    let (page, mut state) = (PageId::new(), State::default());
    let block = Block::new(Point::ZERO, BlockContent::Ink(InkContent { strokes: all.clone() }));
    let id: BlockId = block.id;
    state.apply(
      Op::CreateBlock {
        page,
        pos: "a0".into(),
        block,
      },
      None,
    );
    for i in (0..4000).rev() {
      // even and odd ones by turns, so that at the end all are erased in one run
      let ids = vec![all[i ^ 1].id];
      state.apply(Op::RemoveStrokes { block: id, ids }, None);
    }
    LOOKUPS.set(0);
    for i in (0..4000).step_by(2) {
      let back = Op::AddStrokes {
        block: id,
        strokes: vec![all[i].clone()],
        after: Some(i.checked_sub(1).map(|i| all[i].id)),
        revive: true,
      };
      state.apply(back, None);
    }
    assert!(LOOKUPS.get() < 2000 * 20, "{} for 2000 strokes", LOOKUPS.get());
    let BlockContent::Ink(ink) = &state.block(id).unwrap().block.content else {
      panic!()
    };
    let even: Vec<_> = all.iter().step_by(2).map(|s| s.id).collect();
    assert_eq!(ids(&ink.strokes), even);
  }

  /// Two devices, and three, that drew on the same page without contact: their strokes come by turns.
  #[test]
  fn strokes_of_several_devices_look_at_few_strokes() {
    for devices in [2, 3] {
      let base = strokes(1000);
      let mut list = base.clone();
      let mut index = StrokeIndex::new(&list, &[]);
      index.remove(&mut list, &[base[3].id]);
      let mut last = vec![base[999].id; devices];
      let mut drawn = vec![Vec::new(); devices];
      LOOKUPS.set(0);
      for i in 0..1500 {
        let device = i % devices;
        let stroke = strokes(1).remove(0);
        drawn[device].push(stroke.id);
        index.add(&mut list, vec![stroke.clone()], Some(Some(last[device])));
        last[device] = stroke.id;
      }
      assert!(LOOKUPS.get() < 1500 * 20, "{devices} devices: {}", LOOKUPS.get());
      // whole runs, the last device first
      let want: Vec<_> = drawn.into_iter().rev().flatten().collect();
      assert_eq!(ids(&list)[999..], want);
    }
  }

  #[test]
  fn an_edit_while_a_snapshot_is_written_copies_nothing() {
    let mut list = strokes(300);
    let gone: Vec<_> = strokes(5000).iter().map(|s| (7, s.id)).collect();
    let mut index = StrokeIndex::new(&list, &gone);
    index.fill(&list);
    let before = index.order(&list);
    let (job, kept) = (index.snapshot(), list.clone());
    let map = Arc::as_ptr(&index.at);
    let [new] = &strokes(1)[..] else { panic!() };
    index.add(&mut list, vec![new.clone()], Some(index.last()));
    index.remove(&mut list, &[kept[3].id]);
    assert_eq!(Arc::as_ptr(&index.at), map);
    assert_eq!(index.recent.len(), 2);
    assert_eq!(job.order(&kept), before);
    let mut now = before.clone();
    now.push(new.id);
    assert_eq!(index.order(&list), now);
    drop(job);
    index.remove(&mut list, &[kept[4].id]);
    assert!(index.recent.is_empty());
    assert_eq!(index.order(&list), now);
    assert_eq!(list.len(), 299);
  }

  #[test]
  fn there_is_always_room_between_two_strokes() {
    let first = strokes(3);
    let mut list = first.clone();
    let mut index = StrokeIndex::new(&list, &[]);
    index.remove(&mut list, &[first[1].id]);
    let mut expected = ids(&first);
    // always right behind the same one, erased or not, which halves the room each time
    for (n, s) in strokes(500).into_iter().enumerate() {
      let after = first[n % 2].id;
      let at = expected.iter().position(|id| *id == after).unwrap();
      expected.insert(at + 1, s.id);
      index.add(&mut list, vec![s], Some(Some(after)));
      assert_eq!(index.order(&list), expected, "stroke {n}");
    }
    let new = strokes(50);
    expected.splice(0..0, ids(&new));
    index.add(&mut list, new, Some(None));
    index.add(&mut list, vec![first[1].clone()], None);
    assert_eq!(index.order(&list), expected);
    assert_eq!(ids(&list), expected);
  }
}
