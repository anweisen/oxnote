//! Which ops lost to, or were merged with, a concurrent op from another device, found during replay. Rules:
//! `docs/superpowers/specs/2026-12-05-m6-sync-status-design.md` (Decisions) and
//! `docs/superpowers/specs/2026-12-04-m2-store-design.md` (Operation log).
//!
//! Partitioned like the state: [`ConflictTracker`] keeps what concerns the notebook, groups, sections and pages
//! (plus, per page, the last write to any of its blocks), [`PageConflicts`] the last writers of the blocks of one
//! page, stored with that page.
#![cfg_attr(
  not(test),
  deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)
)]

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use oxnote_core::{BlockContent, BlockId, PageId};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::op::{Op, OrderKey};
use crate::state::State;
use crate::status::{Conflict, ConflictKind};
use crate::text::TextRef;

/// Conflicts kept for the status; older ones are only counted.
pub(crate) const KEPT: usize = 200;

/// Saved in the snapshot without the conflict list, so ops after a snapshot still meet the writers before it.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct ConflictTracker {
  #[serde(skip)]
  notebook: Uuid,
  /// Per device, the `seen` maps it wrote, by the seq of the op that carried them.
  #[serde(default)]
  seen: BTreeMap<Uuid, BTreeMap<u64, BTreeMap<Uuid, u64>>>,
  /// Last writer of each field of the notebook (under its id), a group, section or page.
  #[serde(default)]
  fields: HashMap<Uuid, BTreeMap<String, OrderKey>>,
  /// First delete of an item.
  #[serde(default)]
  deletes: HashMap<Uuid, OrderKey>,
  /// Per page, the last write to any block on it: a delete of the page loses that content too.
  #[serde(default)]
  page_last_write: HashMap<PageId, OrderKey>,
  /// Deleted pages whose block bookkeeping is dropped the next time the page is loaded.
  #[serde(default)]
  pub(crate) forget_pending: HashSet<PageId>,
  #[serde(skip)]
  conflicts: VecDeque<Conflict>,
  #[serde(skip)]
  count: u64,
}

/// Last writers of the blocks of one page.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct PageConflicts {
  /// Last writer of each field of a block.
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  fields: BTreeMap<BlockId, BTreeMap<String, OrderKey>>,
  /// Last `text_update` of a block.
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  texts: BTreeMap<BlockId, OrderKey>,
  /// Last create or stroke op of a block: these never overwrite each other but lose to a concurrent delete.
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  writes: BTreeMap<BlockId, OrderKey>,
}

/// What [`PageConflicts`] keeps for one block, moved with the block to another page.
#[derive(Debug, Default)]
pub(crate) struct BlockConflicts {
  fields: Option<BTreeMap<String, OrderKey>>,
  text: Option<OrderKey>,
  write: Option<OrderKey>,
}

impl PageConflicts {
  pub(crate) fn is_empty(&self) -> bool {
    self.fields.is_empty() && self.texts.is_empty() && self.writes.is_empty()
  }

  pub(crate) fn clear(&mut self) {
    *self = Self::default();
  }

  /// The last write of any kind to `block`.
  fn last_write(&self, block: BlockId) -> Option<OrderKey> {
    let fields = self.fields.get(&block).into_iter().flat_map(|f| f.values().copied());
    fields
      .chain(self.texts.get(&block).copied())
      .chain(self.writes.get(&block).copied())
      .max()
  }

  pub(crate) fn take(&mut self, block: BlockId) -> BlockConflicts {
    BlockConflicts {
      fields: self.fields.remove(&block),
      text: self.texts.remove(&block),
      write: self.writes.remove(&block),
    }
  }

  pub(crate) fn put(&mut self, block: BlockId, c: BlockConflicts) {
    if let Some(f) = c.fields {
      self.fields.insert(block, f);
    }
    if let Some(t) = c.text {
      self.texts.insert(block, t);
    }
    if let Some(w) = c.write {
      self.writes.insert(block, w);
    }
  }
}

impl ConflictTracker {
  pub(crate) fn new(notebook: Uuid) -> Self {
    Self {
      notebook,
      ..Self::default()
    }
  }

  /// A tracker read from a snapshot, for `notebook`.
  pub(crate) fn with_notebook(self, notebook: Uuid) -> Self {
    Self { notebook, ..self }
  }

  /// Forget everything (before a full replay).
  pub(crate) fn reset(&mut self) {
    *self = Self::new(self.notebook);
  }

  /// Newest first, at most [`KEPT`].
  pub(crate) fn conflicts(&self) -> &VecDeque<Conflict> {
    &self.conflicts
  }

  /// All conflicts seen, also those no longer kept.
  pub(crate) fn count(&self) -> u64 {
    self.count
  }

  /// The `seen` map `device` wrote last (with the highest seq).
  pub(crate) fn last_seen_of(&self, device: Uuid) -> Option<&BTreeMap<Uuid, u64>> {
    self.seen.get(&device)?.values().next_back()
  }

  /// Remember the `seen` an op carried (also for ops that are skipped).
  pub(crate) fn note_seen(&mut self, key: OrderKey, seen: Option<&BTreeMap<Uuid, u64>>) {
    if let Some(seen) = seen {
      self
        .seen
        .entry(key.device)
        .or_default()
        .entry(key.seq)
        .or_insert_with(|| seen.clone());
    }
  }

  /// Called with each op in total order, before `state` applies it; the pages the op touches are loaded.
  pub(crate) fn observe(&mut self, key: OrderKey, seen: Option<&BTreeMap<Uuid, u64>>, op: &Op, state: &mut State) {
    self.note_seen(key, seen);
    match op {
      Op::SetNotebook { name, color } => {
        self.update(
          key,
          self.notebook,
          true,
          &[("name", name.is_some()), ("color", color.is_some())],
        );
      }
      Op::UpdateEntry {
        id,
        name,
        color,
        parent,
        pos,
      } => self.update(
        key,
        *id,
        state.meta.entries.contains_key(id),
        &[
          ("name", name.is_some()),
          ("color", color.is_some()),
          ("parent", parent.is_some()),
          ("pos", pos.is_some()),
        ],
      ),
      Op::UpdatePage {
        id,
        title,
        level,
        section,
        pos,
        modified_ms: _,
      } => self.update(
        key,
        id.0,
        state.meta.pages.contains_key(id),
        &[
          ("title", title.is_some()),
          ("level", level.is_some()),
          ("section", section.is_some()),
          ("pos", pos.is_some()),
        ],
      ),
      Op::SetPageBackground { page, .. } => self.update(
        key,
        page.0,
        state.meta.pages.contains_key(page),
        &[("background", true)],
      ),
      Op::UpdateBlock {
        id,
        position,
        size,
        anchor,
        pos,
        content,
      } => {
        let page = state.block_page(*id);
        if self.page_lost(key, page) || self.lost_to_delete(key, id.0) {
          return;
        }
        let Some(page) = page else { return };
        for (field, set) in [
          ("position", position.is_some()),
          ("size", size.is_some()),
          ("anchor", anchor.is_some()),
          ("pos", pos.is_some()),
          ("content", content.is_some()),
        ] {
          if !set {
            continue;
          }
          let c = state.conflicts_mut(page);
          let prev = c.fields.entry(*id).or_default().insert(field.to_string(), key);
          if let Some(prev) = prev {
            self.report(ConflictKind::Overwritten, id.0, Some(field), key, prev);
          }
        }
      }
      Op::DeleteEntry { id } => self.delete_with(key, *id, state.meta.entries.contains_key(id), None),
      Op::DeletePage { id } => {
        // ink and text on the page are lost with it: their last write counts as an edit of the page
        let last = self.page_last_write.remove(id);
        match state.pages.get_mut(id) {
          Some(data) => data.conflicts.clear(),
          None => {
            self.forget_pending.insert(*id);
          }
        }
        self.delete_with(key, id.0, state.meta.pages.contains_key(id), last);
      }
      Op::DeleteBlock { id } => {
        let page = state.block_page(*id);
        let last = page.and_then(|p| {
          let c = state.conflicts_mut(p);
          let last = c.last_write(*id);
          c.take(*id);
          last
        });
        if page.is_some()
          && let Some(last) = last
        {
          self.report(ConflictKind::DeleteWon, id.0, None, key, last);
        }
        self.deletes.entry(id.0).or_insert(key);
      }
      Op::CreateBlock { page, block, .. } => {
        if !self.lost_to_delete(key, page.0) && !self.deletes.contains_key(&block.id.0) {
          // kept where the block is now; a block re-created on another page takes it along
          let at = state.block_page(block.id).unwrap_or(*page);
          state.conflicts_mut(at).writes.insert(block.id, key);
        }
      }
      Op::TextUpdate {
        text: TextRef { block, .. },
        ..
      } => {
        let page = state.block_page(*block);
        if self.lost_to_delete(key, block.0) || self.page_lost(key, page) {
          return;
        }
        let is_text = state
          .block(*block)
          .is_some_and(|b| matches!(b.block.content, BlockContent::Text(_)));
        if is_text
          && let Some(page) = page
          && let Some(prev) = state.conflicts_mut(page).texts.insert(*block, key)
        {
          self.report(ConflictKind::TextMerged, block.0, None, key, prev);
        }
      }
      Op::AddStrokes { block, .. } | Op::RemoveStrokes { block, .. } => {
        let page = state.block_page(*block);
        if !self.lost_to_delete(key, block.0)
          && !self.page_lost(key, page)
          && let Some(page) = page
        {
          state.conflicts_mut(page).writes.insert(*block, key);
        }
      }
      _ => {}
    }
  }

  /// After an op changed `block` (now on `after`, before on `before`): keeps [`Self::page_last_write`] the latest
  /// write to a block that is on the page.
  pub(crate) fn block_changed(&mut self, block: BlockId, before: Option<PageId>, after: Option<PageId>, state: &State) {
    if let Some(before) = before
      && Some(before) != after
    {
      let last = state
        .pages
        .get(&before)
        .and_then(|data| data.blocks.keys().filter_map(|b| data.conflicts.last_write(*b)).max());
      match last {
        Some(last) => self.page_last_write.insert(before, last),
        None => self.page_last_write.remove(&before),
      };
    }
    if let Some(after) = after
      && let Some(data) = state.pages.get(&after)
      && data.blocks.contains_key(&block)
      && let Some(last) = data.conflicts.last_write(block)
    {
      let entry = self.page_last_write.entry(after).or_insert(last);
      *entry = (*entry).max(last);
    }
  }

  /// Whether `b` was written without knowing `a` (`a` sorts before `b`).
  fn concurrent(&self, b: OrderKey, a: OrderKey) -> bool {
    if a.device == b.device {
      return false;
    }
    match self.seen.get(&b.device).and_then(|m| m.range(..=b.seq).next_back()) {
      Some((_, seen)) => seen.get(&a.device).is_none_or(|&s| s < a.seq),
      // certain under Lamport clocks; a higher clock may or may not have seen `a`, so it is not reported
      None => b.clock <= a.clock,
    }
  }

  /// Records a conflict if `winner` did not know `loser`.
  fn report(&mut self, kind: ConflictKind, item: Uuid, field: Option<&str>, winner: OrderKey, loser: OrderKey) {
    let (later, earlier) = if winner > loser {
      (winner, loser)
    } else {
      (loser, winner)
    };
    if !self.concurrent(later, earlier) {
      return;
    }
    let conflict = Conflict {
      kind,
      item,
      field: field.map(str::to_string),
      winner,
      loser,
    };
    // repeats of one conflict between the same two devices (typing back and forth) are one entry, the newest
    let pair = |c: &Conflict| {
      let (x, y) = (c.winner.device, c.loser.device);
      (x.min(y), x.max(y))
    };
    let repeat = self.conflicts.iter().position(|c| {
      c.kind == conflict.kind && c.item == conflict.item && c.field == conflict.field && pair(c) == pair(&conflict)
    });
    match repeat {
      Some(i) => {
        self.conflicts.remove(i);
      }
      None => self.count += 1,
    }
    self.conflicts.push_front(conflict);
    self.conflicts.truncate(KEPT);
  }

  /// True if `item` is deleted (the op is ignored); reports it when the delete was concurrent to the op.
  fn lost_to_delete(&mut self, key: OrderKey, item: Uuid) -> bool {
    let Some(&delete) = self.deletes.get(&item) else {
      return false;
    };
    self.report(ConflictKind::DeleteWon, item, None, delete, key);
    true
  }

  fn update(&mut self, key: OrderKey, item: Uuid, exists: bool, fields: &[(&str, bool)]) {
    if self.lost_to_delete(key, item) || !exists {
      return;
    }
    for &(field, set) in fields {
      if !set {
        continue;
      }
      let prev = self.fields.entry(item).or_default().insert(field.to_string(), key);
      if let Some(prev) = prev {
        self.report(ConflictKind::Overwritten, item, Some(field), key, prev);
      }
    }
  }

  /// True if the block's `page` is deleted (the op only changes hidden content); reports it on the page when the
  /// delete was concurrent to the op.
  fn page_lost(&mut self, key: OrderKey, page: Option<PageId>) -> bool {
    page.is_some_and(|p| self.lost_to_delete(key, p.0))
  }

  /// The last write to a field of `item`.
  fn last_write(&self, item: Uuid) -> Option<OrderKey> {
    self
      .fields
      .get(&item)
      .into_iter()
      .flat_map(|f| f.values().copied())
      .max()
  }

  /// `also`: a last write that counts as an edit of `item` (the content of a page).
  fn delete_with(&mut self, key: OrderKey, item: Uuid, exists: bool, also: Option<OrderKey>) {
    let last = self.last_write(item).max(also);
    self.fields.remove(&item);
    if exists && let Some(last) = last {
      self.report(ConflictKind::DeleteWon, item, None, key, last);
    }
    self.deletes.entry(item).or_insert(key);
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn key(clock: u64, device: u128, seq: u64) -> OrderKey {
    OrderKey {
      clock,
      device: Uuid::from_u128(device),
      seq,
    }
  }

  #[test]
  fn keeps_the_newest_200_and_counts_all() {
    let mut t = ConflictTracker::new(Uuid::from_u128(9));
    let rename = |n: u64| Op::SetNotebook {
      name: Some(format!("n{n}")),
      color: None,
    };
    for n in 0..250u64 {
      // a new pair of devices each round (repeats within one pair are one entry); equal clocks, no `seen`:
      // concurrent under the Lamport rule
      let d = u128::from(n) * 2;
      t.observe(key(n + 1, d + 1, 1), None, &rename(n), &mut State::default());
      t.observe(key(n + 1, d + 2, 1), None, &rename(n), &mut State::default());
    }
    assert_eq!(t.count(), 250);
    assert_eq!(t.conflicts().len(), KEPT);
    assert_eq!(t.conflicts()[0].winner, key(250, 500, 1));
  }

  #[test]
  fn repeats_between_one_pair_are_one_entry() {
    let mut t = ConflictTracker::new(Uuid::from_u128(9));
    let rename = Op::SetNotebook {
      name: Some("n".into()),
      color: None,
    };
    for n in 1..=5 {
      t.observe(key(n, 1, n), None, &rename, &mut State::default());
      t.observe(key(n, 2, n), None, &rename, &mut State::default());
    }
    t.observe(key(5, 3, 1), None, &rename, &mut State::default());
    assert_eq!(t.count(), 2);
    let pairs: Vec<_> = t.conflicts().iter().map(|c| (c.winner, c.loser)).collect();
    assert_eq!(pairs, [(key(5, 3, 1), key(5, 2, 5)), (key(5, 2, 5), key(5, 1, 5))]);
  }

  #[test]
  fn seen_decides_over_the_clock() {
    let mut t = ConflictTracker::new(Uuid::nil());
    let a = key(1, 1, 1);
    let b = key(5, 2, 3);
    t.note_seen(key(2, 2, 1), Some(&BTreeMap::new()));
    assert!(t.concurrent(b, a));
    t.note_seen(key(4, 2, 3), Some(&BTreeMap::from([(a.device, 1)])));
    assert!(!t.concurrent(b, a));
    // a `seen` written after b does not count for b
    assert!(t.concurrent(key(3, 2, 2), a));
    assert_eq!(t.last_seen_of(b.device), Some(&BTreeMap::from([(a.device, 1)])));
  }
}
