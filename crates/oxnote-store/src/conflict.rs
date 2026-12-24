//! Which ops lost to, or were merged with, a concurrent op from another device. Rules:
//! `docs/superpowers/specs/2026-12-05-m6-sync-status-design.md` (Decisions) and
//! `docs/superpowers/specs/2026-12-22-m12-sync-follow-ups-design.md` ("Deletes report every lost edit").
//!
//! What meets while replaying (overwritten, merged, replaced) is recorded then. What deletes took is worked out from the
//! state when somebody asks: a page can still be moved out of a deleted section, or into one.
//!
//! Partitioned like the state: [`ConflictTracker`] keeps what concerns the notebook, groups, sections and pages (plus,
//! per page, the newest writes to its blocks), [`PageConflicts`] the writers of the blocks of one page, stored with that
//! page.
#![cfg_attr(
  not(test),
  deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)
)]

use std::borrow::Cow;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::OnceLock;

use oxnote_core::{BlockId, PageId};
use serde::{Deserialize, Serialize, Serializer};
use uuid::Uuid;

use crate::op::{Op, OrderKey, Patch};
use crate::state::{MetaState, State};
use crate::status::{Conflict, ConflictKind};
use crate::text::{TextId, TextRef};

/// Conflicts kept for the status; older ones are only counted.
pub(crate) const KEPT: usize = 200;

/// Levels looked at above an item: more than groups can show.
const MAX_LEVELS: usize = 80;

/// An [`OrderKey`] in few bytes: a snapshot has one or more for each block and page.
#[derive(Serialize, Deserialize)]
struct ShortKey(u64, Uuid, u64);

impl From<OrderKey> for ShortKey {
  fn from(k: OrderKey) -> Self {
    Self(k.clock, k.device, k.seq)
  }
}

impl From<ShortKey> for OrderKey {
  fn from(ShortKey(clock, device, seq): ShortKey) -> Self {
    Self { clock, device, seq }
  }
}

/// The newest write of each device. An item has nearly always one writer, which takes no allocation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(from = "Vec<ShortKey>", into = "Vec<ShortKey>")]
enum Writers {
  One(OrderKey),
  /// None, or several, sorted by device.
  Many(Vec<OrderKey>),
}

impl Default for Writers {
  fn default() -> Self {
    Self::Many(Vec::new())
  }
}

impl From<Vec<ShortKey>> for Writers {
  fn from(keys: Vec<ShortKey>) -> Self {
    let mut out = Self::default();
    keys.into_iter().for_each(|k| out.note(k.into()));
    out
  }
}

impl From<Writers> for Vec<ShortKey> {
  fn from(writers: Writers) -> Self {
    writers.all().iter().map(|k| (*k).into()).collect()
  }
}

impl Writers {
  fn all(&self) -> &[OrderKey] {
    match self {
      Self::One(key) => std::slice::from_ref(key),
      Self::Many(keys) => keys,
    }
  }

  fn is_empty(&self) -> bool {
    self.all().is_empty()
  }

  /// The newest of all.
  fn last(&self) -> Option<OrderKey> {
    self.all().iter().max().copied()
  }

  fn note(&mut self, key: OrderKey) {
    match self {
      Self::One(one) if one.device == key.device => *one = key.max(*one),
      Self::One(one) => {
        let mut both = vec![*one, key];
        both.sort_unstable_by_key(|k| k.device);
        *self = Self::Many(both);
      }
      Self::Many(keys) if keys.is_empty() => *self = Self::One(key),
      Self::Many(keys) => match keys.binary_search_by_key(&key.device, |k| k.device) {
        Ok(i) => {
          if let Some(k) = keys.get_mut(i) {
            *k = key.max(*k);
          }
        }
        Err(i) => keys.insert(i, key),
      },
    }
  }

  fn note_all(&mut self, other: &Self) {
    other.all().iter().for_each(|k| self.note(*k));
  }

  fn filtered(&self, keep: impl Fn(OrderKey) -> bool) -> Self {
    let mut out = Self::default();
    self.all().iter().filter(|k| keep(**k)).for_each(|k| out.note(*k));
    out
  }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Field {
  Name,
  Color,
  Parent,
  Pos,
  Title,
  Level,
  Section,
  Background,
  Position,
  Size,
  Anchor,
  Content,
}

impl Field {
  /// As in the operations.
  fn name(self) -> &'static str {
    match self {
      Self::Name => "name",
      Self::Color => "color",
      Self::Parent => "parent",
      Self::Pos => "pos",
      Self::Title => "title",
      Self::Level => "level",
      Self::Section => "section",
      Self::Background => "background",
      Self::Position => "position",
      Self::Size => "size",
      Self::Anchor => "anchor",
      Self::Content => "content",
    }
  }
}

/// Last writer of each field of an item that was set after it was made.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(from = "Vec<(Field, ShortKey)>", into = "Vec<(Field, ShortKey)>")]
struct Fields(Vec<(Field, OrderKey)>);

impl From<Vec<(Field, ShortKey)>> for Fields {
  fn from(fields: Vec<(Field, ShortKey)>) -> Self {
    Self(fields.into_iter().map(|(f, k)| (f, k.into())).collect())
  }
}

impl From<Fields> for Vec<(Field, ShortKey)> {
  fn from(fields: Fields) -> Self {
    fields.0.into_iter().map(|(f, k)| (f, k.into())).collect()
  }
}

impl Fields {
  fn is_empty(&self) -> bool {
    self.0.is_empty()
  }

  /// Returns the writer before.
  fn set(&mut self, field: Field, key: OrderKey) -> Option<OrderKey> {
    match self.0.iter_mut().find(|(f, _)| *f == field) {
      Some((_, k)) => Some(std::mem::replace(k, key)),
      None => {
        self.0.push((field, key));
        None
      }
    }
  }
}

/// A group, section or page (without its blocks), or the notebook.
#[derive(Clone, Debug, Default)]
struct ItemConflicts {
  writes: Writers,
  fields: Fields,
}

/// The first delete of an item in the common order, and what it was in then.
#[derive(Clone, Copy, Debug)]
struct Deleted {
  key: OrderKey,
  parent: Option<Uuid>,
  /// Not a block.
  container: bool,
}

/// Per device, the `seen` maps it wrote, by the seq of the op that carried them.
type Seen = BTreeMap<Uuid, BTreeMap<u64, BTreeMap<Uuid, u64>>>;

/// Saved in the snapshot, so that a notebook opened from one reports what a full replay does.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(try_from = "SavedTracker")]
pub(crate) struct ConflictTracker {
  notebook: Uuid,
  seen: Seen,
  /// Of the notebook (under its id), groups, sections and pages that are not deleted.
  items: HashMap<Uuid, ItemConflicts>,
  /// Per page, the newest writes to the blocks on it. Of a deleted page those that its delete did not know.
  page_writes: HashMap<PageId, Writers>,
  deletes: HashMap<Uuid, Deleted>,
  /// Whether `deletes` has more than blocks: only then can anything be hidden that is not deleted itself.
  containers: bool,
  /// Writes that are gone with an item, or no longer the newest there, and that a delete took unknowingly.
  lost: HashMap<Uuid, Writers>,
  /// What was recorded while replaying, newest first, at most [`KEPT`].
  conflicts: VecDeque<Conflict>,
  /// All of these, also those no longer kept.
  count: u64,
  /// What [`Self::lost_to_deletes`] found, until an operation can change it.
  lost_now: OnceLock<Vec<Conflict>>,
}

/// A key in the snapshot: index of the device, clock, seq. A notebook has tens of thousands of them.
type SavedKey = (usize, u64, u64);

/// [`ConflictTracker`] in the snapshot.
#[derive(Default, Serialize, Deserialize)]
struct SavedTracker<'a> {
  seen: Cow<'a, Seen>,
  devices: Vec<Uuid>,
  writes: Vec<(Uuid, SavedKey)>,
  fields: Vec<(Uuid, Field, SavedKey)>,
  page_writes: Vec<(PageId, SavedKey)>,
  deletes: Vec<(Uuid, SavedKey, Option<Uuid>, bool)>,
  containers: bool,
  lost: Vec<(Uuid, SavedKey)>,
  conflicts: Cow<'a, VecDeque<Conflict>>,
  count: u64,
}

impl Serialize for ConflictTracker {
  fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
    let mut devices = Vec::new();
    let mut save = |key: &OrderKey| {
      let known = devices.iter().position(|d| *d == key.device);
      let device = known.unwrap_or_else(|| {
        devices.push(key.device);
        devices.len() - 1
      });
      (device, key.clock, key.seq)
    };
    let mut saved = SavedTracker {
      seen: Cow::Borrowed(&self.seen),
      containers: self.containers,
      conflicts: Cow::Borrowed(&self.conflicts),
      count: self.count,
      ..SavedTracker::default()
    };
    for (id, item) in &self.items {
      saved.writes.extend(item.writes.all().iter().map(|k| (*id, save(k))));
      saved
        .fields
        .extend(item.fields.0.iter().map(|(f, k)| (*id, *f, save(k))));
    }
    for (id, writes) in &self.page_writes {
      saved.page_writes.extend(writes.all().iter().map(|k| (*id, save(k))));
    }
    for (id, writes) in &self.lost {
      saved.lost.extend(writes.all().iter().map(|k| (*id, save(k))));
    }
    let deletes = self
      .deletes
      .iter()
      .map(|(id, d)| (*id, save(&d.key), d.parent, d.container));
    saved.deletes.extend(deletes);
    saved.devices = devices;
    saved.serialize(serializer)
  }
}

impl TryFrom<SavedTracker<'_>> for ConflictTracker {
  type Error = &'static str;

  fn try_from(saved: SavedTracker) -> Result<Self, Self::Error> {
    let devices = saved.devices;
    let load = |(device, clock, seq): SavedKey| {
      let device = *devices.get(device).ok_or("a key of an unknown device")?;
      Ok::<_, Self::Error>(OrderKey { clock, device, seq })
    };
    let mut out = Self {
      seen: saved.seen.into_owned(),
      containers: saved.containers,
      conflicts: saved.conflicts.into_owned(),
      count: saved.count,
      ..Self::default()
    };
    out.items.reserve(saved.writes.len());
    for (id, key) in saved.writes {
      out.items.entry(id).or_default().writes.note(load(key)?);
    }
    for (id, field, key) in saved.fields {
      out.items.entry(id).or_default().fields.set(field, load(key)?);
    }
    out.page_writes.reserve(saved.page_writes.len());
    for (id, key) in saved.page_writes {
      out.page_writes.entry(id).or_default().note(load(key)?);
    }
    for (id, key) in saved.lost {
      out.lost.entry(id).or_default().note(load(key)?);
    }
    out.deletes.reserve(saved.deletes.len());
    for (id, key, parent, container) in saved.deletes {
      let key = load(key)?;
      let deleted = Deleted { key, parent, container };
      out.deletes.insert(id, deleted);
    }
    Ok(out)
  }
}

/// Writers of the blocks of one page.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct PageConflicts(BTreeMap<BlockId, BlockConflicts>);

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct BlockConflicts {
  /// Of any kind, also those that were overwritten since.
  #[serde(rename = "w")]
  writes: Writers,
  /// Most blocks are never changed after they were made.
  #[serde(rename = "c", default, skip_serializing_if = "Option::is_none")]
  changes: Option<Box<BlockChanges>>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct BlockChanges {
  #[serde(rename = "f", default, skip_serializing_if = "Fields::is_empty")]
  fields: Fields,
  /// Text updates of the text that the block has now.
  #[serde(rename = "t", default, skip_serializing_if = "Writers::is_empty")]
  typed: Writers,
  /// The texts it had before, each with what replaced it: updates made for them can still arrive.
  #[serde(rename = "r", default, skip_serializing_if = "Vec::is_empty")]
  replaced: Vec<(TextId, OrderKey)>,
}

impl BlockConflicts {
  fn changes(&mut self) -> &mut BlockChanges {
    self.changes.get_or_insert_default()
  }
}

impl PageConflicts {
  pub(crate) fn is_empty(&self) -> bool {
    self.0.is_empty()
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

  /// Newest first, at most [`KEPT`], and how many there are in all.
  pub(crate) fn list(&self, meta: &MetaState) -> (Vec<Conflict>, u64) {
    let lost = self.lost_now.get_or_init(|| self.lost_to_deletes(meta));
    let count = self.count + lost.len() as u64;
    let mut out: Vec<_> = self.conflicts.iter().cloned().chain(lost.iter().cloned()).collect();
    // by the op that met the other one
    out.sort_by_key(|c| Reverse(c.winner.max(c.loser)));
    out.truncate(KEPT);
    (out, count)
  }

  /// The `seen` map `device` wrote last (with the highest seq).
  pub(crate) fn last_seen_of(&self, device: Uuid) -> Option<&BTreeMap<Uuid, u64>> {
    self.seen.get(&device)?.values().next_back()
  }

  /// Remember the `seen` an op carried (also for ops that are skipped).
  pub(crate) fn note_seen(&mut self, key: OrderKey, seen: Option<&BTreeMap<Uuid, u64>>) {
    let Some(seen) = seen else { return };
    let of_device = self.seen.entry(key.device).or_default();
    if of_device.range(key.seq..).next().is_some() {
      // says more about ops that were already compared
      self.lost_now.take();
    }
    of_device.entry(key.seq).or_insert_with(|| seen.clone());
  }

  /// Called with each op in total order, before `state` applies it; the pages the op touches are loaded.
  pub(crate) fn observe(&mut self, key: OrderKey, seen: Option<&BTreeMap<Uuid, u64>>, op: &Op, state: &mut State) {
    self.note_seen(key, seen);
    let meta = &state.meta;
    match op {
      Op::SetNotebook { name, color } => {
        let fields = [(Field::Name, name.is_some()), (Field::Color, color.is_some())];
        self.update(key, self.notebook, true, &fields, None, meta);
      }
      Op::CreateGroup { id, parent, .. } => self.write(key, id.0, Some(parent.map(|p| p.0)), meta),
      Op::CreateSection { id, parent, .. } => self.write(key, id.0, Some(parent.map(|p| p.0)), meta),
      Op::CreatePage { id, section, .. } => self.write(key, id.0, Some(Some(section.0)), meta),
      Op::UpdateEntry {
        id,
        name,
        color,
        parent,
        pos,
      } => {
        let fields = [
          (Field::Name, name.is_some()),
          (Field::Color, color.is_some()),
          (Field::Parent, parent.is_some()),
          (Field::Pos, pos.is_some()),
        ];
        let to = parent.map(|p| p.map(|p| p.0));
        self.update(key, *id, meta.entries.contains_key(id), &fields, to, meta);
      }
      Op::UpdatePage {
        id,
        title,
        level,
        section,
        pos,
        modified_ms: _,
      } => {
        let fields = [
          (Field::Title, title.is_some()),
          (Field::Level, level.is_some()),
          (Field::Section, section.is_some()),
          (Field::Pos, pos.is_some()),
        ];
        let to = section.map(|s| Some(s.0));
        self.update(key, id.0, meta.pages.contains_key(id), &fields, to, meta);
      }
      Op::SetPageBackground { page, .. } => {
        let exists = meta.pages.contains_key(page);
        self.update(key, page.0, exists, &[(Field::Background, true)], None, meta);
      }
      Op::UpdateBlock {
        id,
        position,
        size,
        anchor,
        pos,
        content,
      } => {
        let fields = [
          (Field::Position, position.is_some()),
          (Field::Size, size.is_some()),
          (Field::Anchor, anchor.is_some()),
          (Field::Pos, pos.is_some()),
          (Field::Content, content.is_some()),
        ];
        let Some((page, counts)) = fields
          .iter()
          .any(|f| f.1)
          .then(|| self.write_block(key, *id, state))
          .flatten()
        else {
          return;
        };
        let text = state.text_id(*id);
        let block = state.conflicts_mut(page).0.entry(*id).or_default();
        if counts {
          block.writes.note(key);
        }
        let shown = !self.is_deleted(page);
        for (field, _) in fields.into_iter().filter(|f| f.1) {
          if let Some(prev) = block.changes().fields.set(field, key)
            && shown
          {
            self.report(ConflictKind::Overwritten, id.0, Some(field), key, prev);
          }
        }
        if content.is_some() {
          self.replace_text(key, *id, text, block, shown);
        }
      }
      Op::DeleteEntry { id } => {
        let parent = meta.entries.get(id).and_then(|e| e.parent);
        self.delete_container(key, *id, parent);
      }
      Op::DeletePage { id } => {
        let section = meta.pages.get(id).map(|p| p.section.0);
        self.delete_container(key, id.0, section);
        if let Some(writes) = self.page_writes.remove(id) {
          let unknown = self.unknown_to_delete(*id, &writes);
          if !unknown.is_empty() {
            self.page_writes.insert(*id, unknown);
          }
        }
      }
      Op::DeleteBlock { id } => {
        self.lost_now.take();
        let page = state.block_page(*id);
        if let Some(page) = page
          && let Some(block) = state.conflicts_mut(page).0.remove(id)
        {
          let unknown = block.writes.filtered(|w| self.is_lost(w, key));
          if !unknown.is_empty() {
            self.lost.insert(id.0, unknown);
          }
          self.block_left(page, &block.writes, state);
        }
        let parent = page.map(|p| p.0);
        let deleted = Deleted {
          key,
          parent,
          container: false,
        };
        self.deletes.entry(id.0).or_insert(deleted);
      }
      Op::CreateBlock { page, block, .. } => self.create_block(key, *page, block.id, state),
      Op::TextUpdate { text, .. } => self.type_text(key, *text, state),
      Op::AddStrokes { block, .. } | Op::RemoveStrokes { block, .. } => {
        if let Some((page, true)) = self.write_block(key, *block, state) {
          state.conflicts_mut(page).0.entry(*block).or_default().writes.note(key);
        }
      }
      Op::AddAsset { .. } | Op::PutDocument { .. } => {}
    }
  }

  fn create_block(&mut self, key: OrderKey, page: PageId, id: BlockId, state: &mut State) {
    if self.deletes.contains_key(&id.0) {
      return self.late(key, id.0, &state.meta);
    }
    let Some(old) = state.block_page(id) else {
      let counts = self.write_on_page(key, page, &state.meta);
      let block = state.conflicts_mut(page).0.entry(id).or_default();
      if counts {
        block.writes.note(key);
      }
      return;
    };
    // made again, maybe on another page: what is kept for it goes along
    let text = state.text_id(id);
    let mut block = state.conflicts_mut(old).0.remove(&id).unwrap_or_default();
    if old != page {
      self.lost_now.take();
      let before = block.writes.clone();
      let deletes = self.deletes_of(Some(old.0), &state.meta);
      if !deletes.is_empty() {
        // it comes out of a deleted page without the edits its writer did not know; typing is reported below
        let typed = block.changes.as_ref().map(|c| c.typed.clone()).unwrap_or_default();
        let gone = |w| self.unknown(w, key) && self.is_lost_to_all(w, &deletes) && !typed.all().contains(&w);
        let gone = before.filtered(gone);
        if !gone.is_empty() {
          self.lost.entry(old.0).or_default().note_all(&gone);
        }
        block.writes = before.filtered(|w| !self.unknown(w, key));
      }
      self.block_left(old, &before, state);
      for w in block.writes.all() {
        self.write_on_page(*w, page, &state.meta);
      }
    }
    if self.write_on_page(key, page, &state.meta) {
      block.writes.note(key);
    }
    self.replace_text(key, id, text, &mut block, !self.is_deleted(page));
    state.conflicts_mut(page).0.insert(id, block);
  }

  fn type_text(
    &mut self,
    key: OrderKey,
    TextRef {
      block: id,
      id: made_for,
    }: TextRef,
    state: &mut State,
  ) {
    let Some((page, counts)) = self.write_block(key, id, state) else {
      return;
    };
    let now = state.text_id(id);
    let block = state.conflicts_mut(page).0.entry(id).or_default();
    if counts {
      block.writes.note(key);
    }
    let changes = block.changes();
    let met = if now == Some(made_for) {
      let last = changes.typed.last();
      changes.typed.note(key);
      last.map(|last| (ConflictKind::TextMerged, key, last))
    } else {
      let by = changes.replaced.iter().find(|(text, _)| *text == made_for);
      by.map(|(_, by)| (ConflictKind::TextReplaced, *by, key))
    };
    if let Some((kind, winner, loser)) = met
      && !self.is_deleted(page)
    {
      self.report(kind, id.0, None, winner, loser);
    }
  }

  /// `key` writes the content of `block` as a whole, whose text was `text`.
  fn replace_text(
    &mut self,
    key: OrderKey,
    id: BlockId,
    text: Option<TextId>,
    block: &mut BlockConflicts,
    shown: bool,
  ) {
    let Some(text) = text else { return };
    let changes = block.changes();
    changes.replaced.push((text, key));
    let typed = std::mem::take(&mut changes.typed);
    for typed in typed.all().iter().filter(|_| shown) {
      self.report(ConflictKind::TextReplaced, id.0, None, key, *typed);
    }
  }

  /// Of two writes the later one was made without knowing the earlier one.
  fn unknown(&self, a: OrderKey, b: OrderKey) -> bool {
    self.concurrent(a.max(b), a.min(b))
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
  fn report(&mut self, kind: ConflictKind, item: Uuid, field: Option<Field>, winner: OrderKey, loser: OrderKey) {
    if !self.unknown(winner, loser) {
      return;
    }
    let conflict = Conflict {
      kind,
      item,
      field: field.map(|f| f.name().to_string()),
      winner,
      loser,
    };
    // repeats of one conflict between the same two devices (typing back and forth) are one entry, the newest; of
    // replaced texts each device can have lost one
    let pair = |c: &Conflict| {
      let (x, y) = (c.winner.device, c.loser.device);
      match c.kind {
        ConflictKind::TextReplaced => (x, y),
        _ => (x.min(y), x.max(y)),
      }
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

  /// `to`: see [`Self::write`].
  fn update(
    &mut self,
    key: OrderKey,
    item: Uuid,
    exists: bool,
    fields: &[(Field, bool)],
    to: Patch<Uuid>,
    meta: &MetaState,
  ) {
    let mut set = fields.iter().filter(|f| f.1).peekable();
    if set.peek().is_none() || !(exists || self.deletes.contains_key(&item)) {
      return;
    }
    self.write(key, item, to, meta);
    if self.deletes.contains_key(&item) {
      return;
    }
    for (field, _) in set {
      let kept = self.items.entry(item).or_default();
      if let Some(prev) = kept.fields.set(*field, key) {
        self.report(ConflictKind::Overwritten, item, Some(*field), key, prev);
      }
    }
  }

  /// A write to a group, section or page itself, or to the notebook. `to`: what it puts the item in.
  fn write(&mut self, key: OrderKey, item: Uuid, to: Patch<Uuid>, meta: &MetaState) {
    if self.deletes.contains_key(&item) {
      return self.late(key, item, meta);
    }
    if to.is_some() {
      self.lost_now.take();
    }
    if self.counts(key, to.unwrap_or(Some(item)), meta) {
      self.items.entry(item).or_default().writes.note(key);
    }
  }

  /// A write to an item that is deleted.
  fn late(&mut self, key: OrderKey, item: Uuid, meta: &MetaState) {
    if self.deletes.contains_key(&item) && self.counts(key, Some(item), meta) {
      self.lost.entry(item).or_default().note(key);
    }
  }

  /// A write to a block, unless it is deleted or not there: its page, and whether the write counts there.
  fn write_block(&mut self, key: OrderKey, id: BlockId, state: &State) -> Option<(PageId, bool)> {
    let Some(page) = state.block_page(id) else {
      self.late(key, id.0, &state.meta);
      return None;
    };
    Some((page, self.write_on_page(key, page, &state.meta)))
  }

  fn write_on_page(&mut self, key: OrderKey, page: PageId, meta: &MetaState) -> bool {
    let counts = self.counts(key, Some(page.0), meta);
    if counts {
      self.page_writes.entry(page).or_default().note(key);
    }
    counts
  }

  /// Whether a write to `item` is noted. Not if its device had read that the item is gone: nothing is lost then, and the
  /// write must not take the place of one from before, which is.
  fn counts(&mut self, key: OrderKey, item: Option<Uuid>, meta: &MetaState) -> bool {
    if !self.containers && item.is_none_or(|id| !self.deletes.contains_key(&id)) {
      return true;
    }
    let deletes = self.deletes_of(item, meta);
    if !deletes.is_empty() {
      self.lost_now.take();
    }
    deletes.iter().all(|(delete, _)| self.unknown(key, *delete))
  }

  /// Whether `write`, which is gone with `delete`, was not known to it. A write after the delete was made while the item
  /// was still there for its device ([`Self::counts`]), or before somebody moved it to where it is gone.
  fn is_lost(&self, write: OrderKey, delete: OrderKey) -> bool {
    write.device != delete.device && (write > delete || self.concurrent(delete, write))
  }

  fn is_lost_to_all(&self, write: OrderKey, deletes: &[(OrderKey, Uuid)]) -> bool {
    deletes.iter().all(|(delete, _)| self.is_lost(write, *delete))
  }

  fn is_deleted(&self, page: PageId) -> bool {
    self.containers && self.deletes.contains_key(&page.0)
  }

  /// A block with `writes` is no longer on `page`: neither are they.
  fn block_left(&mut self, page: PageId, writes: &Writers, state: &State) {
    let newest = |w: &Writers| writes.all().iter().any(|k| w.all().contains(k));
    if !self.page_writes.get(&page).is_some_and(newest) {
      return;
    }
    let mut left = Writers::default();
    for block in state.pages.get(&page).into_iter().flat_map(|p| p.conflicts.0.values()) {
      left.note_all(&block.writes);
    }
    let left = self.unknown_to_delete(page, &left);
    match left.is_empty() {
      true => self.page_writes.remove(&page),
      false => self.page_writes.insert(page, left),
    };
  }

  /// All of `writes` if `page` is not deleted.
  fn unknown_to_delete(&self, page: PageId, writes: &Writers) -> Writers {
    match self.deletes.get(&page.0) {
      Some(delete) => writes.filtered(|w| self.is_lost(w, delete.key)),
      None => writes.clone(),
    }
  }

  fn delete_container(&mut self, key: OrderKey, item: Uuid, parent: Option<Uuid>) {
    self.lost_now.take();
    self.containers = true;
    if let Some(kept) = self.items.remove(&item) {
      let unknown = kept.writes.filtered(|w| self.is_lost(w, key));
      if !unknown.is_empty() {
        self.lost.entry(item).or_default().note_all(&unknown);
      }
    }
    let deleted = Deleted {
      key,
      parent,
      container: true,
    };
    self.deletes.entry(item).or_insert(deleted);
  }

  /// The deletes that took `item`: of itself and of what it is in, up to the first one in the common order, which is the
  /// last here. Those after that found it gone.
  fn deletes_of(&self, item: Option<Uuid>, meta: &MetaState) -> Vec<(OrderKey, Uuid)> {
    let mut out: Vec<(OrderKey, Uuid)> = Vec::new();
    let mut first = 0;
    let mut at = item;
    for _ in 0..MAX_LEVELS {
      let Some(id) = at else { break };
      at = if let Some(d) = self.deletes.get(&id) {
        if out.iter().all(|before| (d.key, id) < *before) {
          first = out.len();
        }
        out.push((d.key, id));
        d.parent
      } else if let Some(entry) = meta.entries.get(&id) {
        entry.parent
      } else {
        meta.pages.get(&PageId(id)).map(|p| p.section.0)
      };
    }
    out.truncate(first + 1);
    out
  }

  /// The groups and sections in nothing that was deleted.
  fn shown_entries(&self, meta: &MetaState) -> BTreeSet<Uuid> {
    let shown = |id: &&Uuid| self.deletes_of(Some(**id), meta).is_empty();
    meta.entries.keys().filter(shown).copied().collect()
  }

  /// Of each device the newest write that a delete took without knowing it, under the item that was deleted.
  fn lost_to_deletes(&self, meta: &MetaState) -> Vec<Conflict> {
    let mut newest: BTreeMap<(Uuid, Uuid), (OrderKey, OrderKey)> = BTreeMap::new();
    let mut note = |item: Uuid, writes: &Writers| {
      let deletes = self.deletes_of(Some(item), meta);
      let Some(&(delete, item)) = deletes.last() else { return };
      for w in writes.all().iter().filter(|w| self.is_lost_to_all(**w, &deletes)) {
        let (_, edit) = newest.entry((item, w.device)).or_insert((delete, *w));
        *edit = (*edit).max(*w);
      }
    };
    for (item, writes) in &self.lost {
      note(*item, writes);
    }
    if self.containers {
      // nearly all is in sections that are still there: those are not looked up one by one
      let shown = self.shown_entries(meta);
      for item in meta.entries.keys().filter(|id| !shown.contains(id)) {
        self.items.get(item).into_iter().for_each(|i| note(*item, &i.writes));
      }
      let pages = meta.pages.iter().filter(|(_, p)| !shown.contains(&p.section.0));
      for (page, _) in pages {
        self
          .items
          .get(&page.0)
          .into_iter()
          .for_each(|i| note(page.0, &i.writes));
        self.page_writes.get(page).into_iter().for_each(|w| note(page.0, w));
      }
      for (item, _) in self.deletes.iter().filter(|(_, d)| d.container) {
        self
          .page_writes
          .get(&PageId(*item))
          .into_iter()
          .for_each(|w| note(*item, w));
      }
    }
    let conflict = |((item, _), (winner, loser))| Conflict {
      kind: ConflictKind::DeleteWon,
      item,
      field: None,
      winner,
      loser,
    };
    newest.into_iter().map(conflict).collect()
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
    let (kept, count) = t.list(&MetaState::default());
    assert_eq!((kept.len(), count), (KEPT, 250));
    assert_eq!(kept[0].winner, key(250, 500, 1));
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
    let (kept, count) = t.list(&MetaState::default());
    assert_eq!(count, 2);
    let pairs: Vec<_> = kept.iter().map(|c| (c.winner, c.loser)).collect();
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
