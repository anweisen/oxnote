//! Which ops lost to, or were merged with, a concurrent op from another device. Rules:
//! `docs/superpowers/specs/2026-12-05-m6-sync-status-design.md` (Decisions) and
//! `docs/superpowers/specs/2026-12-22-m12-sync-follow-ups-design.md` ("Deletes report every lost edit").
//!
//! What meets while replaying (overwritten, merged, a block deleted from a page that is there) is recorded then. What
//! deleted pages, sections and groups took depends on where things end up, as a page can still be moved out of a deleted
//! section or into one: it is kept up to date with each operation that hides, shows or writes something hidden
//! ([`AllLost`]).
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
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::convert::Infallible;
use std::hash::{BuildHasherDefault, Hash, Hasher};
use std::sync::Arc;

use oxnote_core::{Block, BlockContent, BlockId, PageId, StrokeId};
use serde::{Deserialize, Serialize, Serializer};
use uuid::Uuid;

use crate::op::{Frontier, Op, OrderKey, Patch, Stamp};
use crate::state::{MetaState, State};
use crate::status::{Conflict, ConflictId, ConflictKind};
use crate::text::{TextId, TextRef};

/// Conflicts kept for the status; older ones are only counted.
pub(crate) const KEPT: usize = 200;

#[cfg(test)]
thread_local! {
  /// Ids looked up on this thread, for tests on how much work something is.
  pub(crate) static LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
  /// Times the writers of all blocks of a page were looked through for the newest.
  static PAGE_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Hashes ids, which are random already: each operation looks up several, and the standard hash was most of their time.
#[derive(Clone, Copy, Default)]
pub struct IdHasher(u64);

impl Hasher for IdHasher {
  fn write(&mut self, bytes: &[u8]) {
    for part in bytes.chunks(8) {
      let mut word = [0; 8];
      word.iter_mut().zip(part).for_each(|(to, from)| *to = *from);
      self.write_u64(u64::from_le_bytes(word));
    }
  }

  fn write_u64(&mut self, n: u64) {
    let wide = u128::from(self.0 ^ n ^ 0x9e37_79b9_7f4a_7c15) * 0xd6e8_feb8_6659_fd93;
    self.0 = (wide as u64) ^ (wide >> 64) as u64;
  }

  fn write_usize(&mut self, n: usize) {
    self.write_u64(n as u64);
  }

  fn finish(&self) -> u64 {
    #[cfg(test)]
    LOOKUPS.set(LOOKUPS.get() + 1);
    self.0
  }
}

pub(crate) type IdMap<K, V> = HashMap<K, V, BuildHasherDefault<IdHasher>>;
pub(crate) type IdSet<K> = HashSet<K, BuildHasherDefault<IdHasher>>;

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

/// The seq that each segment of a device begins with, without the first. What a device has not read of another
/// ([`crate::Envelope::missing`]) is whole files that are late, or the end of one: of the operations in one segment it
/// has read all up to some place. So the newest write to an item in each segment stands for those before it in there,
/// whatever anybody turns out to have missed, and nothing has to be looked up again when that becomes known.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Segments(BTreeMap<Uuid, Vec<u64>>);

impl Segments {
  /// Whether the newer of two writes of one device stands for both.
  fn together(&self, a: OrderKey, b: OrderKey) -> bool {
    let Some(starts) = self.0.get(&a.device) else {
      return true;
    };
    let of = |k: OrderKey| starts.partition_point(|s| *s <= k.seq);
    // nearly always both are in the last one
    starts.last().is_some_and(|s| a.seq.min(b.seq) >= *s) || of(a) == of(b)
  }

  /// Whether it is new.
  fn add(&mut self, device: Uuid, start: u64) -> bool {
    if start > 1 {
      let starts = self.0.entry(device).or_default();
      if let Err(at) = starts.binary_search(&start) {
        starts.insert(at, start);
        return true;
      }
    }
    false
  }
}

/// The newest write of each device in each of its [`Segments`], sorted.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(from = "Vec<ShortKey>", into = "Vec<ShortKey>")]
struct Writers(Vec<OrderKey>);

impl From<Vec<ShortKey>> for Writers {
  fn from(keys: Vec<ShortKey>) -> Self {
    let mut keys: Vec<OrderKey> = keys.into_iter().map(Into::into).collect();
    keys.sort_unstable_by_key(|k| (k.device, *k));
    Self(keys)
  }
}

impl From<Writers> for Vec<ShortKey> {
  fn from(writers: Writers) -> Self {
    writers.0.into_iter().map(Into::into).collect()
  }
}

impl Writers {
  fn all(&self) -> &[OrderKey] {
    &self.0
  }

  fn is_empty(&self) -> bool {
    self.0.is_empty()
  }

  /// The newest of all.
  fn last(&self) -> Option<OrderKey> {
    self.0.iter().max().copied()
  }

  fn note(&mut self, key: OrderKey, segments: &Segments) {
    let end = self.0.partition_point(|k| k.device <= key.device);
    // from the last segment back
    let of_device = self.0.iter_mut().take(end).rev().take_while(|k| k.device == key.device);
    for k in of_device {
      if segments.together(*k, key) {
        *k = key.max(*k);
        return;
      }
    }
    self.0.insert(end, key);
  }

  fn note_all(&mut self, other: &Self, segments: &Segments) {
    other.0.iter().for_each(|k| self.note(*k, segments));
  }

  fn filtered(&self, keep: impl Fn(OrderKey) -> bool) -> Self {
    Self(self.0.iter().filter(|k| keep(**k)).copied().collect())
  }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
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

/// Of each key the [`Writers`]. Nearly all have one writer: those are plain data, which a snapshot
/// copies at once.
#[derive(Clone, Debug, PartialEq)]
struct WriterMap<K: Eq + Hash> {
  one: IdMap<K, OrderKey>,
  /// Those with several writers, with all of them.
  more: IdMap<K, Writers>,
}

impl<K: Eq + Hash> Default for WriterMap<K> {
  fn default() -> Self {
    Self {
      one: IdMap::default(),
      more: IdMap::default(),
    }
  }
}

impl<K: Copy + Eq + Hash> WriterMap<K> {
  fn is_empty(&self) -> bool {
    self.one.is_empty() && self.more.is_empty()
  }

  fn get(&self, k: K) -> &[OrderKey] {
    match self.one.get(&k) {
      Some(one) => std::slice::from_ref(one),
      None if self.more.is_empty() => &[],
      None => self.more.get(&k).map_or(&[], Writers::all),
    }
  }

  fn note(&mut self, k: K, key: OrderKey, segments: &Segments) {
    if !self.more.is_empty()
      && let Some(writers) = self.more.get_mut(&k)
    {
      return writers.note(key, segments);
    }
    let one = self.one.entry(k).or_insert(key);
    if one.device == key.device && segments.together(*one, key) {
      *one = key.max(*one);
      return;
    }
    let mut writers = Writers::default();
    writers.note(*one, segments);
    writers.note(key, segments);
    self.one.remove(&k);
    self.more.insert(k, writers);
  }

  /// All of `k`, as they were saved.
  fn load(&mut self, k: K, keys: &[OrderKey]) {
    match keys {
      [one] => _ = self.one.insert(k, *one),
      _ => {
        let mut keys = keys.to_vec();
        keys.sort_unstable_by_key(|k| (k.device, *k));
        self.more.insert(k, Writers(keys));
      }
    }
  }

  fn remove(&mut self, k: K) -> Writers {
    match self.one.remove(&k) {
      Some(one) => Writers(vec![one]),
      None => self.more.remove(&k).unwrap_or_default(),
    }
  }

  fn put(&mut self, k: K, writers: Writers) {
    self.one.remove(&k);
    self.more.remove(&k);
    match writers.all() {
      [] => {}
      [one] => _ = self.one.insert(k, *one),
      _ => _ = self.more.insert(k, writers),
    }
  }

  fn iter(&self) -> impl Iterator<Item = (K, OrderKey)> {
    let more = self.more.iter().flat_map(|(k, w)| w.all().iter().map(|w| (*k, *w)));
    self.one.iter().map(|(k, w)| (*k, *w)).chain(more)
  }
}

const SHARDS: usize = 16;

/// The newest writes in parts, which a snapshot shares: while it is written, the first write to a part copies that part.
#[derive(Clone, Debug, Default)]
struct SharedWrites([Option<Arc<Part>>; SHARDS]);

#[derive(Clone, Debug, Default)]
struct Part {
  /// Of the notebook (under its id), groups, sections and pages that are not deleted.
  items: WriterMap<Uuid>,
  /// Per page, the newest writes to the blocks on it. Of a deleted page those that its delete did not know.
  blocks: WriterMap<Uuid>,
}

impl SharedWrites {
  /// Ids are random, also in their last byte.
  fn shard(id: Uuid) -> usize {
    usize::from(id.as_bytes()[15]) % SHARDS
  }

  fn part(&self, id: Uuid) -> Option<&Part> {
    self.0.get(Self::shard(id))?.as_deref()
  }

  fn part_mut(&mut self, id: Uuid) -> Option<&mut Part> {
    let part = self.0.get_mut(Self::shard(id))?;
    Some(Arc::make_mut(part.get_or_insert_default()))
  }

  fn item(&self, id: Uuid) -> &[OrderKey] {
    self.part(id).map_or(&[], |p| p.items.get(id))
  }

  fn blocks(&self, page: Uuid) -> &[OrderKey] {
    self.part(page).map_or(&[], |p| p.blocks.get(page))
  }

  fn note_item(&mut self, id: Uuid, key: OrderKey, segments: &Segments) {
    if let Some(p) = self.part_mut(id) {
      p.items.note(id, key, segments);
    }
  }

  fn note_block(&mut self, page: Uuid, key: OrderKey, segments: &Segments) {
    if let Some(p) = self.part_mut(page) {
      p.blocks.note(page, key, segments);
    }
  }

  fn remove_item(&mut self, id: Uuid) -> Writers {
    self.part_mut(id).map(|p| p.items.remove(id)).unwrap_or_default()
  }

  fn remove_blocks(&mut self, page: Uuid) -> Writers {
    self.part_mut(page).map(|p| p.blocks.remove(page)).unwrap_or_default()
  }

  fn put_blocks(&mut self, page: Uuid, writers: Writers) {
    if let Some(p) = self.part_mut(page) {
      p.blocks.put(page, writers);
    }
  }

  fn parts(&self) -> impl Iterator<Item = &Part> {
    self.0.iter().flatten().map(Arc::as_ref)
  }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Gone {
  Container,
  /// A block whose page was gone already.
  Hidden,
  /// A block whose page was there: the delete took its edits, wherever the page goes later.
  Shown,
}

/// The first delete of an item in the common order; of a block that was brought back the first one after that.
#[derive(Clone, Copy, Debug)]
struct Deleted {
  key: OrderKey,
  gone: Gone,
  /// What the item was in then; `None` of [`Gone::Shown`].
  of: Option<Uuid>,
}

impl Deleted {
  fn container(&self) -> bool {
    self.gone == Gone::Container
  }
}

/// The conflicts of an item that are counted, each once however often it repeats: field (none for merged typing) and the
/// two devices.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Counted(Vec<(Option<Field>, Uuid, Uuid)>);

impl Counted {
  /// Whether it is new.
  fn add(&mut self, field: Option<Field>, a: OrderKey, b: OrderKey) -> bool {
    let one = (field, a.device.min(b.device), a.device.max(b.device));
    let new = !self.0.contains(&one);
    if new {
      self.0.push(one);
    }
    new
  }
}

/// A field of a block that was overwritten, or merged typing (no field), of two devices that did not know each other.
#[derive(Clone, Debug, PartialEq)]
struct Overlap {
  field: Option<Field>,
  winner: OrderKey,
  loser: OrderKey,
  /// Not reported while the block is deleted: made since then, or the delete took the edit, which is reported as that.
  waits: bool,
}

impl Overlap {
  fn kind(&self) -> ConflictKind {
    match self.field {
      Some(_) => ConflictKind::Overwritten,
      None => ConflictKind::TextMerged,
    }
  }

  /// Two of the same are one conflict, the newest.
  fn repeats(&self, other: &Self) -> bool {
    let pair = |o: &Self| {
      let (a, b) = (o.winner.device, o.loser.device);
      (o.field, a.min(b), a.max(b))
    };
    pair(self) == pair(other)
  }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(
  from = "Vec<(Option<Field>, ShortKey, ShortKey, bool)>",
  into = "Vec<(Option<Field>, ShortKey, ShortKey, bool)>"
)]
struct Overlaps(Vec<Overlap>);

impl From<Vec<(Option<Field>, ShortKey, ShortKey, bool)>> for Overlaps {
  fn from(saved: Vec<(Option<Field>, ShortKey, ShortKey, bool)>) -> Self {
    let load = |(field, winner, loser, waits): (_, ShortKey, ShortKey, _)| Overlap {
      field,
      winner: winner.into(),
      loser: loser.into(),
      waits,
    };
    Self(saved.into_iter().map(load).collect())
  }
}

impl From<Overlaps> for Vec<(Option<Field>, ShortKey, ShortKey, bool)> {
  fn from(overlaps: Overlaps) -> Self {
    let save = |o: Overlap| (o.field, o.winner.into(), o.loser.into(), o.waits);
    overlaps.0.into_iter().map(save).collect()
  }
}

impl Overlaps {
  /// Whether it is new.
  fn add(&mut self, new: Overlap) -> bool {
    match self.0.iter_mut().find(|o| o.waits == new.waits && o.repeats(&new)) {
      Some(before) => {
        *before = new;
        false
      }
      None => {
        self.0.push(new);
        true
      }
    }
  }
}

/// A write whose fate depends on where its page, group or section is in the end, beyond what [`Lost`] needs. Made while
/// that was gone, and rare: apps show nothing of it then.
#[derive(Clone, Debug, PartialEq)]
struct Held {
  write: OrderKey,
  /// The block written, if this is kept for its page. Kept for the block itself it waits for a restore: nothing is lost
  /// with it before that.
  block: Option<BlockId>,
  /// What its device had read is deleted, of what the item was in: nothing is lost there.
  knew: Vec<Uuid>,
  /// Typed into the text that the block still has.
  typed: bool,
  /// What replaced the text it was typed into.
  replaced: Option<OrderKey>,
}

/// An edit that a delete took, or typing whose text was replaced. Only the last of a group is listed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Lost {
  group: Group,
  /// The later of the two.
  at: OrderKey,
  loser: OrderKey,
  winner: OrderKey,
  /// What it is kept for in [`ConflictTracker`]; nil if nothing can change it.
  source: Uuid,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Group {
  /// Else a delete.
  replaced: bool,
  item: Uuid,
  loser: Uuid,
  winner: Uuid,
}

impl Lost {
  fn new(replaced: bool, item: Uuid, winner: OrderKey, loser: OrderKey, source: Uuid) -> Self {
    let group = Group {
      replaced,
      item,
      loser: loser.device,
      winner: winner.device,
    };
    Self {
      group,
      at: winner.max(loser),
      loser,
      winner,
      source,
    }
  }

  fn conflict(&self) -> Conflict {
    Conflict {
      kind: match self.group.replaced {
        true => ConflictKind::TextReplaced,
        false => ConflictKind::DeleteWon,
      },
      item: self.group.item,
      field: None,
      winner: self.winner,
      loser: self.loser,
    }
  }
}

/// Every [`Lost`], and the last of each group from the newest to the oldest.
#[derive(Clone, Debug, Default)]
struct AllLost {
  all: BTreeSet<Lost>,
  listed: BTreeMap<(Reverse<OrderKey>, Group), Lost>,
  by_source: IdMap<Uuid, Vec<Lost>>,
}

impl AllLost {
  fn from(all: Vec<Lost>) -> Self {
    let mut out = Self::default();
    for l in all.iter().filter(|l| !l.source.is_nil()) {
      out.by_source.entry(l.source).or_default().push(*l);
    }
    out.all = all.into_iter().collect();
    let mut last: Vec<Lost> = Vec::new();
    for l in &out.all {
      match last.last_mut() {
        Some(before) if before.group == l.group => *before = *l,
        _ => last.push(*l),
      }
    }
    out.listed = last.into_iter().map(|l| ((Reverse(l.at), l.group), l)).collect();
    out
  }

  fn last(&self, group: Group) -> Option<Lost> {
    let end = |device| OrderKey {
      clock: if device == Uuid::nil() { 0 } else { u64::MAX },
      device,
      seq: if device == Uuid::nil() { 0 } else { u64::MAX },
    };
    let bound = |device| Lost {
      group,
      at: end(device),
      loser: end(device),
      winner: end(device),
      source: device,
    };
    let range = bound(Uuid::nil())..=bound(Uuid::max());
    self.all.range(range).next_back().copied()
  }

  /// Whether the list is another one now.
  fn change(&mut self, group: Group, change: impl FnOnce(&mut BTreeSet<Lost>)) -> bool {
    let before = self.last(group);
    change(&mut self.all);
    let after = self.last(group);
    if before.map(|l| (l.winner, l.loser)) == after.map(|l| (l.winner, l.loser)) {
      return false;
    }
    if let Some(l) = before {
      self.listed.remove(&(Reverse(l.at), group));
    }
    if let Some(l) = after {
      self.listed.insert((Reverse(l.at), group), l);
    }
    true
  }

  /// Replaces what `source` has lost.
  fn set(&mut self, source: Uuid, lost: Vec<Lost>) -> bool {
    let before = self.by_source.get(&source).map_or(&[][..], Vec::as_slice);
    if before == lost {
      return false;
    }
    let before = self.by_source.remove(&source).unwrap_or_default();
    let mut changed = false;
    for l in &lost {
      changed |= self.change(l.group, |all| _ = all.insert(*l));
    }
    for l in before.iter().filter(|l| !lost.contains(l)) {
      changed |= self.change(l.group, |all| _ = all.remove(l));
    }
    if !lost.is_empty() {
      self.by_source.insert(source, lost);
    }
    changed
  }

  /// One that nothing can change any more.
  fn add_final(&mut self, lost: Lost) -> bool {
    self.change(lost.group, |all| {
      let before = all.range(..lost).next_back().copied();
      if let Some(before) = before.filter(|b| b.group == lost.group && b.source.is_nil()) {
        all.remove(&before);
      }
      all.insert(lost);
    })
  }

  fn finals(&self) -> impl Iterator<Item = &Lost> {
    self.all.iter().filter(|l| l.source.is_nil())
  }
}

/// Per device, what it had read each time it wrote that down, by the seq of the op that carried it.
type Seen = BTreeMap<Uuid, BTreeMap<u64, Frontier>>;

/// Saved in the snapshot, so that a notebook opened from one reports what a full replay does.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(try_from = "SavedTracker")]
pub(crate) struct ConflictTracker {
  notebook: Uuid,
  seen: Seen,
  /// Of all that was read, also of what is still to be applied.
  segments: Segments,
  writes: SharedWrites,
  fields: IdMap<Uuid, Fields>,
  deletes: IdMap<Uuid, Deleted>,
  /// Whether `deletes` has more than blocks: only then can anything be hidden that is not deleted itself.
  containers: bool,
  /// The newest of those deletes.
  last_delete: Option<OrderKey>,
  /// Writes that are gone with an item, or with a block that left the page, and that a delete can have taken.
  gone: IdMap<Uuid, Writers>,
  held: IdMap<Uuid, Vec<Held>>,
  /// Of the fields of groups, sections and pages that are not deleted, and of the notebook.
  counted: IdMap<Uuid, Counted>,
  /// Per page the deleted blocks that `gone` or `held` has something of.
  gone_blocks: IdMap<Uuid, Vec<Uuid>>,
  /// What was recorded while replaying, newest first, at most [`KEPT`].
  conflicts: VecDeque<Conflict>,
  /// The newest that was dropped from `conflicts` for the limit. Those before it are only counted, also when there is
  /// room again: the list has no gaps.
  dropped: Option<OrderKey>,
  /// All of these, also those no longer kept, and how many of them are merged texts.
  count: u64,
  merged: u64,
  /// Stable identity of every active `Overwritten` conflict, unbounded (not capped at [`KEPT`]).
  active_ids: std::sync::OnceLock<std::sync::Arc<Vec<ConflictId>>>,
  overwritten: BTreeMap<(Uuid, Field, Uuid, Uuid), ConflictId>,
  lost: AllLost,
  /// The list for the status: `conflicts` and `lost`, newest first, at most [`KEPT`].
  list: VecDeque<Conflict>,
  /// `list` is not up to date.
  stale: bool,
  /// `lost` is not up to date: everything is worked out at the end ([`Self::finish`]).
  rebuild: bool,
  /// What the operation being applied can have hidden, shown or lost.
  touched: Vec<Uuid>,
  /// Shown pages that a block with the newest write left: `writes` has it until [`Self::settle`].
  unsettled: IdSet<PageId>,
  /// Instead of [`KEPT`].
  #[cfg(test)]
  limit: Option<usize>,
}

/// A key in the snapshot: index of the device, clock, seq. A notebook has tens of thousands of them.
type SavedKey = (usize, u64, u64);

/// [`Held`] in the snapshot.
#[derive(Serialize, Deserialize)]
struct SavedHeld {
  item: Uuid,
  write: SavedKey,
  block: Option<BlockId>,
  knew: Vec<Uuid>,
  typed: bool,
  replaced: Option<SavedKey>,
}

/// [`ConflictTracker`] in the snapshot.
#[derive(Default, Serialize, Deserialize)]
struct SavedTracker<'a> {
  seen: Cow<'a, Seen>,
  segments: Cow<'a, Segments>,
  devices: Vec<Uuid>,
  writes: SavedWrites<Uuid, SavedKey>,
  fields: Vec<(Uuid, Field, SavedKey)>,
  page_writes: SavedWrites<Uuid, SavedKey>,
  /// What the item was in, and whether it is a [`Gone::Container`]; without those of [`Gone::Shown`].
  deletes: Vec<(Uuid, SavedKey, Option<Uuid>, bool)>,
  /// Of [`Gone::Shown`].
  shown_deletes: Vec<(Uuid, SavedKey)>,
  containers: bool,
  gone: Vec<(Uuid, SavedKey)>,
  held: Vec<SavedHeld>,
  counted: Vec<(Uuid, Cow<'a, Counted>)>,
  /// Of [`AllLost`] what nothing can change: block, replacement, typing.
  replaced: Vec<(Uuid, SavedKey, SavedKey)>,
  conflicts: Cow<'a, VecDeque<Conflict>>,
  dropped: Option<ShortKey>,
  count: u64,
  merged: u64,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  overwritten: Vec<(Uuid, Field, Uuid, Uuid, ConflictId)>,
}

impl Serialize for ConflictTracker {
  fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
    debug_assert!(self.unsettled.is_empty());
    let mut devices = Vec::new();
    let mut save = |key: OrderKey| {
      let known = devices.iter().position(|d| *d == key.device);
      let device = known.unwrap_or_else(|| {
        devices.push(key.device);
        devices.len() - 1
      });
      (device, key.clock, key.seq)
    };
    let mut saved = SavedTracker {
      seen: Cow::Borrowed(&self.seen),
      segments: Cow::Borrowed(&self.segments),
      containers: self.containers,
      conflicts: Cow::Borrowed(&self.conflicts),
      dropped: self.dropped.map(ShortKey::from),
      count: self.count,
      merged: self.merged,
      overwritten: self
        .overwritten
        .iter()
        .map(|(&(item, field, a, b), &id)| (item, field, a, b, id))
        .collect(),
      ..SavedTracker::default()
    };
    for part in self.writes.parts() {
      saved.writes.extend(save_writes(part.items.iter(), &mut save));
      saved.page_writes.extend(save_writes(part.blocks.iter(), &mut save));
    }
    for (id, fields) in &self.fields {
      saved.fields.extend(fields.0.iter().map(|(f, k)| (*id, *f, save(*k))));
    }
    for (id, writes) in &self.gone {
      saved.gone.extend(writes.all().iter().map(|k| (*id, save(*k))));
    }
    for (item, held) in &self.held {
      saved.held.extend(held.iter().map(|h| SavedHeld {
        item: *item,
        write: save(h.write),
        block: h.block,
        knew: h.knew.clone(),
        typed: h.typed,
        replaced: h.replaced.map(&mut save),
      }));
    }
    let counted = self.counted.iter();
    saved.counted.extend(counted.map(|(id, c)| (*id, Cow::Borrowed(c))));
    let replaced = self.lost.finals();
    saved
      .replaced
      .extend(replaced.map(|l| (l.group.item, save(l.winner), save(l.loser))));
    for (id, d) in &self.deletes {
      let key = save(d.key);
      if d.gone == Gone::Shown {
        saved.shown_deletes.push((*id, key));
      } else {
        saved.deletes.push((*id, key, d.of, d.container()));
      }
    }
    saved.devices = devices;
    saved.serialize(serializer)
  }
}

/// Writes in a snapshot: those of one item follow each other, and only the first names it.
type SavedWrites<K, T> = Vec<(Option<K>, T)>;

fn save_writes<K: Copy + PartialEq, T>(
  all: impl IntoIterator<Item = (K, OrderKey)>,
  mut save: impl FnMut(OrderKey) -> T,
) -> impl Iterator<Item = (Option<K>, T)> {
  let mut last = None;
  all.into_iter().map(move |(k, key)| {
    let same = last.replace(k) == Some(k);
    ((!same).then_some(k), save(key))
  })
}

/// Calls `each` with every item and its writes.
fn load_writes<K, T, E>(
  saved: SavedWrites<K, T>,
  load: impl Fn(T) -> Result<OrderKey, E>,
  mut each: impl FnMut(K, &[OrderKey]),
) -> Result<(), E> {
  let mut saved = saved.into_iter().peekable();
  let mut keys = Vec::new();
  while let Some((id, key)) = saved.next() {
    keys.clear();
    keys.push(load(key)?);
    while let Some((_, key)) = saved.next_if(|w| w.0.is_none()) {
      keys.push(load(key)?);
    }
    if let Some(id) = id {
      each(id, &keys);
    }
  }
  Ok(())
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
      segments: saved.segments.into_owned(),
      containers: saved.containers,
      conflicts: saved.conflicts.into_owned(),
      dropped: saved.dropped.map(OrderKey::from),
      count: saved.count,
      merged: saved.merged,
      overwritten: saved
        .overwritten
        .into_iter()
        .map(|(item, field, a, b, id)| ((item, field, a, b), id))
        .collect(),
      rebuild: true,
      ..Self::default()
    };
    load_writes(saved.writes, load, |id, keys| {
      let part = out.writes.part_mut(id);
      part.into_iter().for_each(|p| p.items.load(id, keys));
    })?;
    for (id, field, key) in saved.fields {
      out.fields.entry(id).or_default().set(field, load(key)?);
    }
    load_writes(saved.page_writes, load, |id, keys| {
      let part = out.writes.part_mut(id);
      part.into_iter().for_each(|p| p.blocks.load(id, keys));
    })?;
    for (id, key) in saved.gone {
      out.gone.entry(id).or_default().note(load(key)?, &out.segments);
    }
    for h in saved.held {
      let held = Held {
        write: load(h.write)?,
        block: h.block,
        knew: h.knew,
        typed: h.typed,
        replaced: h.replaced.map(load).transpose()?,
      };
      out.held.entry(h.item).or_default().push(held);
    }
    for (block, by, typed) in saved.replaced {
      let lost = Lost::new(true, block, load(by)?, load(typed)?, Uuid::nil());
      out.lost.all.insert(lost);
    }
    let counted = saved.counted.into_iter();
    out.counted = counted.map(|(id, c)| (id, c.into_owned())).collect();
    out.deletes.reserve(saved.deletes.len() + saved.shown_deletes.len());
    for (id, key, of, container) in saved.deletes {
      let key = load(key)?;
      let gone = if container { Gone::Container } else { Gone::Hidden };
      if container {
        out.last_delete = out.last_delete.max(Some(key));
      }
      out.deletes.insert(id, Deleted { key, gone, of });
    }
    for (id, key) in saved.shown_deletes {
      let (key, gone, of) = (load(key)?, Gone::Shown, None);
      out.deletes.insert(id, Deleted { key, gone, of });
    }
    let blocks = |id: &&Uuid| out.deletes.get(id).is_some_and(|d| !d.container());
    let mut gone: Vec<Uuid> = out.gone.keys().chain(out.held.keys()).filter(blocks).copied().collect();
    gone.sort_unstable();
    gone.dedup();
    for id in gone {
      if let Some(page) = out.deletes.get(&id).and_then(|d| d.of) {
        out.gone_blocks.entry(page).or_default().push(id);
      }
    }
    Ok(out)
  }
}

/// Writers of the blocks of one page.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(from = "SavedPage")]
pub(crate) struct PageConflicts {
  /// Writes of any kind, also those that were overwritten since, but not what was typed into the text a block has now.
  writes: WriterMap<BlockId>,
  /// Most blocks are never changed after they were made.
  changes: IdMap<BlockId, Box<BlockChanges>>,
}

/// [`PageConflicts`] in the snapshot, sorted.
#[derive(Serialize, Deserialize)]
struct SavedPage<'a> {
  #[serde(rename = "w")]
  writes: SavedWrites<BlockId, ShortKey>,
  #[serde(rename = "c", default, skip_serializing_if = "Vec::is_empty")]
  changes: Vec<(BlockId, Cow<'a, BlockChanges>)>,
}

impl Serialize for PageConflicts {
  fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
    let mut writes: Vec<_> = self.writes.iter().collect();
    writes.sort_unstable();
    let mut changes: Vec<_> = self
      .changes
      .iter()
      .map(|(b, c)| (*b, Cow::Borrowed(c.as_ref())))
      .collect();
    changes.sort_unstable_by_key(|c| c.0);
    let writes = save_writes(writes, ShortKey::from).collect();
    SavedPage { writes, changes }.serialize(serializer)
  }
}

impl From<SavedPage<'_>> for PageConflicts {
  fn from(saved: SavedPage) -> Self {
    let mut out = Self::default();
    out.writes.one.reserve(saved.writes.len());
    let load = |k: ShortKey| Ok::<_, Infallible>(k.into());
    let Ok(()) = load_writes(saved.writes, load, |block, keys| out.writes.load(block, keys));
    let changes = saved.changes.into_iter();
    out.changes = changes.map(|(b, c)| (b, Box::new(c.into_owned()))).collect();
    out
  }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct BlockChanges {
  #[serde(rename = "f", default, skip_serializing_if = "Fields::is_empty")]
  fields: Fields,
  #[serde(rename = "n", default, skip_serializing_if = "Option::is_none")]
  overlaps: Option<Box<Overlaps>>,
  /// Text updates of the text that the block has now, apart from those in [`Held`].
  #[serde(rename = "t", default, skip_serializing_if = "Writers::is_empty")]
  typed: Writers,
  /// The texts it had before, each with what replaced it: updates made for them can still arrive.
  #[serde(rename = "r", default, skip_serializing_if = "Vec::is_empty")]
  replaced: Vec<(TextId, OrderKey)>,
}

impl PageConflicts {
  pub(crate) fn is_empty(&self) -> bool {
    self.writes.is_empty() && self.changes.is_empty()
  }

  fn changes(&mut self, block: BlockId) -> &mut BlockChanges {
    self.changes.entry(block).or_default()
  }

  /// What is kept for `block`, removed.
  fn take(&mut self, block: BlockId) -> OfBlock {
    OfBlock {
      writes: self.writes.remove(block),
      changes: self.changes.remove(&block),
    }
  }

  fn put(&mut self, block: BlockId, of: OfBlock) {
    self.writes.put(block, of.writes);
    self.changes.extend(of.changes.map(|c| (block, c)));
  }
}

/// What [`PageConflicts`] has of one block.
struct OfBlock {
  writes: Writers,
  changes: Option<Box<BlockChanges>>,
}

impl OfBlock {
  fn overlaps(&mut self) -> Option<&mut Overlaps> {
    self.changes.as_mut()?.overlaps.as_deref_mut()
  }

  /// All writes to the block.
  fn all(&self, segments: &Segments) -> Cow<'_, Writers> {
    match &self.changes {
      Some(changes) if !changes.typed.is_empty() => {
        let mut out = self.writes.clone();
        out.note_all(&changes.typed, segments);
        Cow::Owned(out)
      }
      _ => Cow::Borrowed(&self.writes),
    }
  }
}

/// Where a write to a block lands.
struct Place {
  page: PageId,
  /// See [`State::home`].
  home: PageId,
  /// The block, if it is deleted: what is kept is kept as if it were not, but apart from its page.
  hidden: Option<BlockId>,
  /// The deletes that hide the page ([`ConflictTracker::deletes_of`]).
  deletes: Vec<(OrderKey, Uuid)>,
  /// Those of them that the writer had read.
  knew: Vec<Uuid>,
}

impl Place {
  /// What a [`Held`] write to `block` is kept for.
  fn holder(&self) -> Uuid {
    self.hidden.map_or(self.page.0, |b| b.0)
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

  fn limit(&self) -> usize {
    #[cfg(test)]
    if let Some(limit) = self.limit {
      return limit;
    }
    KEPT
  }

  /// Forget everything (before a full replay).
  pub(crate) fn reset(&mut self) {
    *self = Self {
      rebuild: true,
      ..Self::new(self.notebook)
    };
  }

  /// A copy to write: without what is worked out when it is read.
  #[cfg(not(target_arch = "wasm32"))]
  pub(crate) fn snapshot(&self) -> Self {
    debug_assert!(self.unsettled.is_empty());
    Self {
      notebook: self.notebook,
      seen: self.seen.clone(),
      segments: self.segments.clone(),
      writes: self.writes.clone(),
      fields: self.fields.clone(),
      deletes: self.deletes.clone(),
      containers: self.containers,
      gone: self.gone.clone(),
      held: self.held.clone(),
      counted: self.counted.clone(),
      conflicts: self.conflicts.clone(),
      dropped: self.dropped,
      count: self.count,
      merged: self.merged,
      overwritten: self.overwritten.clone(),
      lost: AllLost {
        all: self.lost.finals().copied().collect(),
        ..AllLost::default()
      },
      ..Self::default()
    }
  }

  /// Newest first, at most [`KEPT`]; how many edits were merged, and how many conflicts there are in all. As of the last
  /// [`Self::finish`].
  pub(crate) fn list(&self) -> (Vec<Conflict>, u64, u64) {
    let all = self.total();
    let (newer, older) = self.list.as_slices();
    ([newer, older].concat(), self.merged, all)
  }

  pub(crate) fn total(&self) -> u64 {
    self.count + self.lost.listed.len() as u64
  }

  pub(crate) fn merged_count(&self) -> u64 {
    self.merged
  }

  /// Stable identities of every active lost conflict (Overwritten, DeleteWon, TextReplaced), unbounded.
  pub(crate) fn lost_ids(&self) -> std::sync::Arc<Vec<ConflictId>> {
    self
      .active_ids
      .get_or_init(|| {
        let mut ids: Vec<ConflictId> = self
          .overwritten
          .values()
          .copied()
          .chain(
            self
              .lost
              .listed
              .values()
              .map(|l| ConflictId::of_conflict(&l.conflict())),
          )
          .collect();
        ids.sort_unstable();
        ids.dedup();
        std::sync::Arc::new(ids)
      })
      .clone()
  }

  /// Brings the list up to date, after each batch of operations: reading it is on the way of input.
  pub(crate) fn finish(&mut self, state: &State) {
    self.settle(state);
    let meta = &state.meta;
    if self.rebuild {
      self.rebuild = false;
      self.stale = true;
      let mut all: Vec<Lost> = self.lost.finals().copied().collect();
      // the pages of a section are gone with the same deletes
      let mut sections: IdMap<Uuid, Vec<(OrderKey, Uuid)>> = IdMap::default();
      for source in self.sources(meta) {
        match meta.pages.get(&PageId(source)) {
          Some(p) => {
            let of_section = || self.deletes_of(Some(p.section.0), meta);
            let deletes = sections.entry(p.section.0).or_insert_with(of_section);
            self.lost_to(source, deletes, &mut all);
          }
          None => self.lost_to(source, &self.deletes_of(Some(source), meta), &mut all),
        }
      }
      self.lost = AllLost::from(all);
    }
    if !self.stale {
      return;
    }
    self.active_ids.take();
    self.stale = false;
    self.list.clear();
    let mut lost = self.lost.listed.values().peekable();
    let mut recorded = self.conflicts.iter().peekable();
    while self.list.len() < self.limit() {
      if recorded.peek().is_none() && lost.peek().is_some_and(|l| self.dropped >= Some(l.at)) {
        break;
      }
      let first = match (recorded.peek(), lost.peek()) {
        (Some(c), Some(l)) => c.winner.max(c.loser) >= l.at,
        (c, _) => c.is_some(),
      };
      let next = match first {
        true => recorded.next().cloned(),
        false => lost.next().map(Lost::conflict),
      };
      let Some(next) = next else { break };
      self.list.push_back(next);
    }
  }

  /// Everything that can have lost something, for a delete or a replaced text.
  fn sources(&self, meta: &MetaState) -> Vec<Uuid> {
    let mut out: Vec<Uuid> = self.gone.keys().chain(self.held.keys()).copied().collect();
    if self.containers {
      let shown: BTreeSet<Uuid> = {
        let shown = |id: &&Uuid| self.deletes_of(Some(**id), meta).is_empty();
        meta.entries.keys().filter(shown).copied().collect()
      };
      out.extend(meta.entries.keys().filter(|id| !shown.contains(id)));
      // nearly all pages are in sections that are still there: those are not looked up one by one
      let hidden = meta.pages.iter().filter(|(_, p)| !shown.contains(&p.section.0));
      out.extend(hidden.map(|(id, _)| id.0));
      out.extend(self.deletes.iter().filter(|(_, d)| d.container()).map(|(id, _)| *id));
    }
    out.sort_unstable();
    out.dedup();
    out
  }

  /// What was lost of what is kept for `source`: a group, section, page or deleted block.
  fn lost_of(&self, source: Uuid, meta: &MetaState) -> Vec<Lost> {
    let mut out = Vec::new();
    self.lost_to(source, &self.deletes_of(Some(source), meta), &mut out);
    out
  }

  fn lost_to(&self, source: Uuid, deletes: &[(OrderKey, Uuid)], out: &mut Vec<Lost>) {
    let delete_took = |write: OrderKey, out: &mut Vec<Lost>| {
      if let Some((delete, item)) = deletes.last()
        && deletes.iter().all(|(delete, _)| self.is_lost(write, *delete))
      {
        out.push(Lost::new(false, *item, *delete, write, source));
      }
    };
    if !deletes.is_empty() {
      let writes = self.writes.item(source).iter();
      let writes = writes.chain(self.writes.blocks(source));
      let writes = writes.chain(self.gone.get(&source).map_or(&[][..], Writers::all));
      writes.for_each(|w| delete_took(*w, out));
    }
    let held = self.held.get(&source).into_iter().flatten();
    for h in held.filter(|h| h.block.is_none_or(|b| b.0 != source)) {
      match (h.replaced, h.block, deletes.last()) {
        // what came first took it
        (Some(by), Some(block), first) if first.is_none_or(|(delete, _)| *delete > by.max(h.write)) => {
          out.push(Lost::new(true, block.0, by, h.write, source));
        }
        _ if deletes.iter().any(|(_, item)| h.knew.contains(item)) => {}
        _ => delete_took(h.write, out),
      }
    }
  }

  /// Called after the state applied the operation that was observed.
  pub(crate) fn applied(&mut self, meta: &MetaState) {
    for source in std::mem::take(&mut self.touched) {
      if self.rebuild {
        return;
      }
      let blocks = self.gone_blocks.get(&source).cloned().unwrap_or_default();
      for source in blocks.into_iter().chain([source]) {
        let lost = self.lost_of(source, meta);
        self.stale |= self.lost.set(source, lost);
      }
    }
  }

  fn touch(&mut self, source: Uuid) {
    if !self.rebuild && !self.touched.contains(&source) {
      self.touched.push(source);
    }
  }

  /// A segment of `device` begins with its operation `seq`. Called before that is applied. Whether that is new.
  pub(crate) fn note_segment(&mut self, device: Uuid, seq: u64) -> bool {
    self.segments.add(device, seq)
  }

  /// What `device` had read when it last wrote that down (with the highest seq).
  pub(crate) fn last_seen_of(&self, device: Uuid) -> Option<&Frontier> {
    self.seen.get(&device)?.values().next_back()
  }

  /// What `device` had seen when it wrote its operation `seq`.
  pub(crate) fn seen_at(&self, device: Uuid, seq: u64) -> Option<&Frontier> {
    let (_, seen) = self.seen.get(&device)?.range(..=seq).next_back()?;
    Some(seen)
  }

  /// The next op has a `seen`, and its seq is not after all of its device that were applied: it says more about those,
  /// which were already compared.
  pub(crate) fn seen_again(&mut self) {
    self.rebuild = true;
  }

  /// Remember the `seen` an op carried (also for ops that are skipped).
  pub(crate) fn note_seen(&mut self, key: OrderKey, seen: Option<&Frontier>) {
    let Some(seen) = seen else { return };
    let of_device = self.seen.entry(key.device).or_default();
    of_device.entry(key.seq).or_insert_with(|| seen.clone());
  }

  /// Called with each op in total order (those of one step share their key), before `state` applies it ([`Self::applied`] after that); the pages the op
  /// touches are loaded.
  pub(crate) fn observe(
    &mut self,
    key: OrderKey,
    seen: Option<&Frontier>,
    (op, stamp): (&Op, Stamp),
    state: &mut State,
  ) {
    self.note_seen(key, seen);
    if !op.changes_a_block() {
      // it can hide a page, and what a page lost is worked out from its newest writes
      self.settle(state);
    }
    let meta = &state.meta;
    let group_of = |id: Uuid| meta.entries.get(&id).map(|e| e.parent);
    let section_of = |id: &PageId| meta.pages.get(id).map(|p| Some(p.section.0));
    match op {
      Op::SetNotebook { name, color } => {
        let fields = [(Field::Name, name.is_some()), (Field::Color, color.is_some())];
        self.update(key, self.notebook, Some(None), &fields, None, meta);
      }
      Op::CreateGroup { id, parent, .. } => {
        self.rebuild |= self.write(key, id.0, group_of(id.0).flatten(), Some(parent.map(|p| p.0)), meta);
      }
      Op::CreateSection { id, parent, .. } => {
        self.rebuild |= self.write(key, id.0, group_of(id.0).flatten(), Some(parent.map(|p| p.0)), meta);
      }
      Op::CreatePage { id, section, .. } => {
        self.write(key, id.0, section_of(id).flatten(), Some(Some(section.0)), meta);
      }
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
        self.rebuild |= self.update(key, *id, group_of(*id), &fields, to, meta);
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
        self.update(key, id.0, section_of(id), &fields, to, meta);
      }
      Op::SetPageBackground { page, .. } => {
        self.update(key, page.0, section_of(page), &[(Field::Background, true)], None, meta);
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
        if !fields.iter().any(|f| f.1) {
          return;
        }
        let Some(place) = self.place(key, *id, state) else {
          return;
        };
        self.write_block(key, *id, &place, state);
        let changes = state.conflicts_mut(place.home).changes(*id);
        // a move writes the order with the position: that is one lost edit
        let mut moved = None;
        for (field, _) in fields.into_iter().filter(|f| f.1) {
          let prev = changes.fields.set(field, key);
          if field == Field::Position {
            moved = prev;
          }
          if let Some(prev) = prev
            && !(field == Field::Pos && moved == Some(prev))
          {
            self.overlap(key, prev, Some(field), *id, &place, changes);
          }
        }
        if let Some(BlockContent::Ink(ink)) = content {
          self.sent_on(key, *id, None, ink.strokes.iter().map(|s| s.id), state);
        }
        if content.is_some() {
          self.replace_text(key, *id, &place, state);
        }
      }
      Op::DeleteEntry { id } => {
        let parent = meta.entries.get(id).and_then(|e| e.parent);
        self.delete_container(key, *id, parent);
        // with all that is in it
        self.rebuild = true;
      }
      Op::DeletePage { id } => {
        let section = meta.pages.get(id).map(|p| p.section.0);
        self.delete_container(key, id.0, section);
        let writes = self.writes.remove_blocks(id.0);
        self.writes.put_blocks(id.0, self.unknown_to_delete(*id, writes));
        self.touch(id.0);
      }
      Op::DeleteBlock { id } => {
        if meta.turned(op, stamp.turn).is_some() {
          self.delete_block(key, *id, state);
        }
      }
      Op::RestoreBlock { id } => self.restore_block(key, *id, meta.turned(op, stamp.turn).is_some(), state),
      Op::CreateBlock { page, block, .. } => self.create_block(key, *page, block, state),
      Op::TextUpdate { text, .. } => self.type_text(key, *text, state),
      Op::AddStrokes { block, strokes, .. }
        if state.is_deleted_ink(*block) && self.sent_on(key, *block, None, strokes.iter().map(|s| s.id), state) => {}
      Op::RemoveStrokes { block, ids }
        if state.is_deleted_ink(*block) && self.sent_on(key, *block, None, ids.iter().copied(), state) => {}
      Op::AddStrokes { block, .. } | Op::RemoveStrokes { block, .. } => {
        if let Some(place) = self.place(key, *block, state) {
          self.write_block(key, *block, &place, state);
        }
      }
      Op::MoveStrokes { to, .. } => {
        for t in to {
          if let Some(place) = self.place(key, t.block, state) {
            self.write_block(key, t.block, &place, state);
          }
        }
      }
      Op::AddAsset { .. } | Op::PutDocument { .. } => {}
    }
  }

  fn delete_block(&mut self, key: OrderKey, id: BlockId, state: &mut State) {
    let page = state.block_page(id);
    let hidden = page.is_some_and(|p| !self.hidden_by(Some(p.0), &state.meta).is_empty());
    let deleted = Deleted {
      key,
      gone: if hidden { Gone::Hidden } else { Gone::Shown },
      of: page.filter(|_| hidden).map(|p| p.0),
    };
    self.deletes.entry(id.0).or_insert(deleted);
    let Some(page) = page else { return };
    let mut of_block = state.conflicts_mut(page).take(id);
    if let Some(overlaps) = of_block.overlaps() {
      for o in &mut overlaps.0 {
        if !o.waits && (self.is_lost(o.loser, key) || o.field.is_none() && self.is_lost(o.winner, key)) {
          o.waits = true;
          self.withdraw(id, o);
        }
      }
    }
    let writes = of_block.all(&self.segments);
    let mut unknown = writes.filtered(|w| self.is_lost(w, key));
    self.left(page, &writes, state);
    let trash = state.trash();
    state.conflicts_mut(trash).put(id, of_block);
    for h in self.take_held(page.0, |h| h.block == Some(id) && h.replaced.is_none()) {
      if hidden {
        self.hold(
          id.0,
          Held {
            block: None,
            ..h.clone()
          },
        );
      } else if self.is_lost(h.write, key) {
        unknown.note(h.write, &self.segments);
      }
      self.hold(id.0, h);
    }
    if !unknown.is_empty() || self.held.contains_key(&id.0) {
      if hidden {
        self.gone_blocks.entry(page.0).or_default().push(id.0);
      }
      self.touch(id.0);
    }
    if !unknown.is_empty() {
      self.gone.insert(id.0, unknown);
    }
    if hidden {
      self.touch(page.0);
    }
  }

  /// `shows`: it takes back all deletes so far. Then nothing is lost to them any more, and all is as if they had never
  /// been.
  fn restore_block(&mut self, key: OrderKey, id: BlockId, shows: bool, state: &mut State) {
    let deleted = if shows { self.deletes.remove(&id.0) } else { None };
    if let Some(deleted) = deleted {
      self.gone.remove(&id.0);
      if let Some(blocks) = deleted.of.and_then(|p| self.gone_blocks.get_mut(&p)) {
        blocks.retain(|b| *b != id.0);
      }
      self.touch(id.0);
      let held = self.held.remove(&id.0).unwrap_or_default();
      if let (Some(home), Some(page)) = (state.home(id), state.page_of(id)) {
        let mut of_block = state.conflicts_mut(home).take(id);
        if let Some(overlaps) = of_block.overlaps() {
          self.list_again(id, overlaps);
        }
        let writes = of_block.all(&self.segments);
        let writes = writes.all().iter();
        writes.for_each(|w| self.writes.note_block(page.0, *w, &self.segments));
        state.conflicts_mut(page).put(id, of_block);
        for h in held.into_iter().filter(|h| h.block.is_some()) {
          let Some(by) = h.replaced else {
            self.hold(page.0, h);
            continue;
          };
          let place = self.place_on(h.write, page, &state.meta);
          self.typing_lost(h.write, by, id, &place, h.knew);
        }
        let place = self.place_on(key, page, &state.meta);
        self.touch_place(&place);
        return self.write_block(key, id, &place, state);
      }
    }
    if let Some(place) = self.place(key, id, state) {
      self.write_block(key, id, &place, state);
    }
  }

  /// No longer reports a conflict of a block, as it is deleted.
  fn withdraw(&mut self, id: BlockId, o: &Overlap) {
    let same = |c: &Conflict| {
      (c.item, c.kind, c.winner, c.loser) == (id.0, o.kind(), o.winner, o.loser)
        && c.field.as_deref() == o.field.map(|f| f.name())
    };
    if let Some(i) = self.conflicts.iter().position(same) {
      self.conflicts.remove(i);
      self.stale = true;
    }
    if let Some(field) = o.field {
      let (a, b) = (o.winner.device, o.loser.device);
      self.active_ids.take();
      self.overwritten.remove(&(id.0, field, a.min(b), a.max(b)));
    }
    self.count = self.count.saturating_sub(1);
    self.merged = self.merged.saturating_sub(u64::from(o.field.is_none()));
  }

  /// Reports what waited while the block was deleted.
  fn list_again(&mut self, id: BlockId, overlaps: &mut Overlaps) {
    let (waited, listed) = std::mem::take(&mut overlaps.0).into_iter().partition(|o| o.waits);
    overlaps.0 = listed;
    // not the newest: they go into the list where they belong
    self.stale = true;
    for o in waited {
      let o = Overlap { waits: false, ..o };
      let new = overlaps.add(o.clone());
      self.report_overlap(id, &o, new);
    }
  }

  fn create_block(&mut self, key: OrderKey, page: PageId, block: &Block, state: &mut State) {
    let id = block.id;
    let deleted = self.deletes.contains_key(&id.0);
    if let (true, BlockContent::Ink(ink)) = (deleted, &block.content) {
      self.sent_on(key, id, Some(page), ink.strokes.iter().map(|s| s.id), state);
    }
    let Some(old) = self.place(key, id, state) else {
      let mut place = self.place_on(key, page, &state.meta);
      if deleted {
        (place.home, place.hidden) = (state.trash(), Some(id));
      }
      return self.write_block(key, id, &place, state);
    };
    self.replace_text(key, id, &old, state);
    if deleted {
      return self.write_block(key, id, &old, state);
    }
    if old.page != page {
      self.move_block(key, id, &old, page, state);
    }
    let place = self.place_on(key, page, &state.meta);
    self.write_block(key, id, &place, state);
  }

  /// `key` makes `block` again on another page: what is kept for it goes along, wherever that page is. Out of a page
  /// that is gone it comes without the edits its writer did not know.
  fn move_block(&mut self, key: OrderKey, id: BlockId, old: &Place, page: PageId, state: &mut State) {
    let of_block = state.conflicts_mut(old.page).take(id);
    let writes = of_block.all(&self.segments);
    let hidden = !old.deletes.is_empty();
    let stays = |t: &Self, w| hidden && t.unknown(w, key);
    let left = writes.filtered(|w| stays(self, w));
    if !left.is_empty() {
      self.gone.entry(old.page.0).or_default().note_all(&left, &self.segments);
    }
    self.left(old.page, &writes, state);
    for h in self.take_held(old.page.0, |h| h.block == Some(id) && h.replaced.is_none()) {
      match stays(self, h.write) {
        true => self.hold(old.page.0, Held { block: None, ..h }),
        false => self.hold(page.0, h),
      }
    }
    let to = state.conflicts_mut(page);
    for w in writes.filtered(|w| !stays(self, w)).all() {
      to.writes.note(id, *w, &self.segments);
      self.writes.note_block(page.0, *w, &self.segments);
    }
    if let Some(changes) = of_block.changes {
      to.changes.insert(id, changes);
    }
    self.touch(old.page.0);
    self.touch(page.0);
  }

  fn type_text(&mut self, key: OrderKey, text: TextRef, state: &mut State) {
    let id = text.block;
    let Some(place) = self.place(key, id, state) else {
      return;
    };
    let current = state.text_id(id) == Some(text.id);
    let changes = state.conflicts_mut(place.home).changes(id);
    if !current {
      let by = changes.replaced.iter().find(|(before, _)| *before == text.id);
      match by.map(|(_, by)| *by).filter(|by| self.unknown(key, *by)) {
        Some(by) => self.typing_lost(key, by, id, &place, place.knew.clone()),
        None => self.write_block(key, id, &place, state),
      }
      return;
    }
    let held = self.held.get(&place.holder()).into_iter().flatten();
    let held = held.filter(|h| h.typed && h.block == Some(id)).map(|h| h.write);
    let last = held.chain(changes.typed.last()).max();
    if place.knew.is_empty() {
      changes.typed.note(key, &self.segments);
      self.note_on_page(key, &place);
    } else {
      self.hold_block(key, id, &place, true);
    }
    if let Some(last) = last {
      let changes = state.conflicts_mut(place.home).changes(id);
      self.overlap(key, last, None, id, &place, changes);
    }
  }

  /// `key` overwrote `field` of a block, which `prev` had written, or typed (no field) into the text that `prev` typed
  /// into. A conflict if they did not know each other.
  fn overlap(
    &mut self,
    key: OrderKey,
    prev: OrderKey,
    field: Option<Field>,
    id: BlockId,
    place: &Place,
    changes: &mut BlockChanges,
  ) {
    if self.is_deleted(place.page) || !self.unknown(key, prev) {
      return;
    }
    let overlap = Overlap {
      field,
      winner: key,
      loser: prev,
      waits: place.hidden.is_some(),
    };
    let new = changes.overlaps.get_or_insert_default().add(overlap.clone());
    if !overlap.waits {
      self.report_overlap(id, &overlap, new);
    }
  }

  fn report_overlap(&mut self, id: BlockId, o: &Overlap, new: bool) {
    self.report(o.kind(), id.0, o.field, o.winner, o.loser, new);
  }

  /// `key` writes strokes to `block`, or erases them: those that were moved out of it are written where they are, see
  /// [`State::moved_away`]. Whether that is all of them.
  fn sent_on(
    &mut self,
    key: OrderKey,
    block: BlockId,
    page: Option<PageId>,
    strokes: impl ExactSizeIterator<Item = StrokeId>,
    state: &mut State,
  ) -> bool {
    let all = strokes.len();
    let away = state.moved_away(block, page, strokes);
    for to in away.keys() {
      if let Some(place) = self.place(key, *to, state) {
        self.write_block(key, *to, &place, state);
      }
    }
    all > 0 && away.values().map(Vec::len).sum::<usize>() == all
  }

  /// `key` writes the content of `block` as a whole. What was typed before that and is unknown to it is lost.
  fn replace_text(&mut self, key: OrderKey, id: BlockId, place: &Place, state: &mut State) {
    let Some(text) = state.text_id(id) else { return };
    let of_page = state.conflicts_mut(place.home);
    let changes = of_page.changes(id);
    changes.replaced.push((text, key));
    let typed = std::mem::take(&mut changes.typed);
    let lost = typed.filtered(|w| self.unknown(w, key));
    for w in typed.filtered(|w| !self.unknown(w, key)).all() {
      of_page.writes.note(id, *w, &self.segments);
    }
    if !lost.is_empty() {
      if place.hidden.is_none() {
        self.left(place.page, &lost, state);
      }
      let typed = lost.all().iter();
      typed.for_each(|w| self.typing_lost(*w, key, id, place, Vec::new()));
    }
    let holder = place.holder();
    if self.held.contains_key(&holder) {
      for h in self.take_held(holder, |h| h.typed && h.block == Some(id)) {
        match self.unknown(h.write, key) {
          true => self.typing_lost(h.write, key, id, place, h.knew),
          false => self.hold(holder, Held { typed: false, ..h }),
        }
      }
      self.touch(holder);
    }
  }

  /// What `typed` typed into `block` was lost when `by` replaced the text. On a page that is gone that depends on
  /// whether the page comes back, and in a deleted block on whether that does. `knew`: see [`Held::knew`].
  fn typing_lost(&mut self, typed: OrderKey, by: OrderKey, block: BlockId, place: &Place, knew: Vec<Uuid>) {
    if place.deletes.is_empty() && place.hidden.is_none() {
      let lost = Lost::new(true, block.0, by, typed, Uuid::nil());
      self.stale |= self.lost.add_final(lost);
      return;
    }
    let held = Held {
      write: typed,
      block: Some(block),
      knew,
      typed: false,
      replaced: Some(by),
    };
    self.hold(place.holder(), held);
    self.touch(place.holder());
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
      Some((_, seen)) => !seen.has(a),
      // certain under Lamport clocks; a higher clock may or may not have seen `a`, so it is not reported
      None => b.clock <= a.clock,
    }
  }

  /// Records a conflict of two operations that did not know each other. `new`: not a repeat, which is not counted.
  fn report(
    &mut self,
    kind: ConflictKind,
    item: Uuid,
    field: Option<Field>,
    winner: OrderKey,
    loser: OrderKey,
    new: bool,
  ) {
    let conflict = Conflict {
      kind,
      item,
      field: field.map(|f| f.name().to_string()),
      winner,
      loser,
    };
    if kind == ConflictKind::Overwritten
      && let Some(f) = field
    {
      let (a, b) = (winner.device, loser.device);
      self.active_ids.take();
      self
        .overwritten
        .insert((item, f, a.min(b), a.max(b)), ConflictId::of_conflict(&conflict));
    }
    // repeats of one conflict between the same two devices (typing back and forth) are one entry, the newest
    let pair = |c: &Conflict| {
      let (x, y) = (c.winner.device, c.loser.device);
      (x.min(y), x.max(y))
    };
    let repeats = |c: &Conflict| {
      c.kind == conflict.kind && c.item == conflict.item && c.field == conflict.field && pair(c) == pair(&conflict)
    };
    if let Some(i) = self.conflicts.iter().position(repeats) {
      self.conflicts.remove(i);
      if !self.stale
        && let Some(i) = self.list.iter().position(repeats)
      {
        self.list.remove(i);
      }
    }
    self.count += u64::from(new);
    self.merged += u64::from(new && kind == ConflictKind::TextMerged);
    if !self.stale && !self.rebuild {
      self.list.push_front(conflict.clone());
      self.list.truncate(self.limit());
    }
    let at = |c: &Conflict| c.winner.max(c.loser);
    if self.dropped > Some(at(&conflict)) {
      return;
    }
    let newer = self.conflicts.iter().take_while(|c| at(c) > at(&conflict)).count();
    self.conflicts.insert(newer, conflict);
    if self.conflicts.len() > self.limit() {
      self.dropped = self.conflicts.pop_back().map(|c| at(&c)).max(self.dropped);
    }
  }

  /// `from`, `to`: see [`Self::write`]; `from` is `None` if there is no such item.
  fn update(
    &mut self,
    key: OrderKey,
    item: Uuid,
    from: Option<Option<Uuid>>,
    fields: &[(Field, bool)],
    to: Patch<Uuid>,
    meta: &MetaState,
  ) -> bool {
    let mut set = fields.iter().filter(|f| f.1).peekable();
    if set.peek().is_none() {
      return false;
    }
    // what is there is not deleted
    let Some(from) = from else {
      self.late(key, item, meta);
      return false;
    };
    let moved = self.write_live(key, item, from, to, meta);
    for (field, _) in set {
      if let Some(prev) = self.fields.entry(item).or_default().set(*field, key)
        && self.unknown(key, prev)
      {
        let new = self.counted.entry(item).or_default().add(Some(*field), key, prev);
        self.report(ConflictKind::Overwritten, item, Some(*field), key, prev, new);
      }
    }
    moved
  }

  /// [`Self::write_live`], also to what is deleted or new.
  fn write(&mut self, key: OrderKey, item: Uuid, from: Option<Uuid>, to: Patch<Uuid>, meta: &MetaState) -> bool {
    match self.deletes.contains_key(&item) {
      true => {
        self.late(key, item, meta);
        false
      }
      false => self.write_live(key, item, from, to, meta),
    }
  }

  /// A write to a group, section or page itself, or to the notebook. `from`: what the item is in, `to`: what the write
  /// puts it in. Returns whether that is into what is gone or out of it: of a group or section with all that is in it,
  /// also if that came before it.
  fn write_live(&mut self, key: OrderKey, item: Uuid, from: Option<Uuid>, to: Patch<Uuid>, meta: &MetaState) -> bool {
    let to = to.unwrap_or(from);
    let deletes = self.hidden_by(to, meta);
    let moved = to != from && !(deletes.is_empty() && self.hidden_by(from, meta).is_empty());
    if moved || !deletes.is_empty() {
      self.touch(item);
    }
    let knew = self.knew(key, &deletes);
    if knew.is_empty() {
      self.writes.note_item(item, key, &self.segments);
    } else {
      let held = Held {
        write: key,
        block: None,
        knew,
        typed: false,
        replaced: None,
      };
      self.hold(item, held);
    }
    moved
  }

  /// A write to an item that is deleted.
  fn late(&mut self, key: OrderKey, item: Uuid, meta: &MetaState) {
    let Some(deleted) = self.deletes.get(&item).copied() else {
      return;
    };
    if let Some(page) = deleted.of.filter(|_| deleted.gone == Gone::Hidden) {
      let known = self.gone_blocks.entry(page).or_default();
      if !known.contains(&item) {
        known.push(item);
      }
    }
    let knew = self.knew(key, &self.deletes_of(Some(item), meta));
    if knew.is_empty() {
      self.gone.entry(item).or_default().note(key, &self.segments);
    } else if !knew.contains(&item) {
      let held = Held {
        write: key,
        block: None,
        knew,
        typed: false,
        replaced: None,
      };
      self.hold(item, held);
    }
    self.touch(item);
  }

  /// Where `key` writes to a block. `None` if that is not there. The write to a deleted one is noted.
  fn place(&mut self, key: OrderKey, id: BlockId, state: &State) -> Option<Place> {
    if let Some(page) = state.block_page(id) {
      return Some(self.place_on(key, page, &state.meta));
    }
    self.late(key, id.0, &state.meta);
    let home = state.home(id)?;
    let place = self.place_on(key, state.page_of(id)?, &state.meta);
    let hidden = self.deletes.contains_key(&id.0).then_some(id);
    Some(Place { home, hidden, ..place })
  }

  fn place_on(&self, key: OrderKey, page: PageId, meta: &MetaState) -> Place {
    let deletes = self.hidden_by(Some(page.0), meta);
    let knew = self.knew(key, &deletes);
    Place {
      page,
      home: page,
      hidden: None,
      deletes,
      knew,
    }
  }

  fn write_block(&mut self, key: OrderKey, id: BlockId, place: &Place, state: &mut State) {
    if !place.knew.is_empty() {
      return self.hold_block(key, id, place, false);
    }
    state.conflicts_mut(place.home).writes.note(id, key, &self.segments);
    self.note_on_page(key, place);
  }

  fn note_on_page(&mut self, key: OrderKey, place: &Place) {
    if place.hidden.is_none() {
      self.writes.note_block(place.page.0, key, &self.segments);
      self.touch_place(place);
    }
  }

  fn hold_block(&mut self, key: OrderKey, id: BlockId, place: &Place, typed: bool) {
    let held = Held {
      write: key,
      block: Some(id),
      knew: place.knew.clone(),
      typed,
      replaced: None,
    };
    self.hold(place.holder(), held);
    self.touch(place.holder());
  }

  /// Keeps the newest of those that differ in nothing else. For replaced typing it matters which deletes came later.
  fn hold(&mut self, item: Uuid, held: Held) {
    let (last_delete, segments) = (self.last_delete, &self.segments);
    let all = self.held.entry(item).or_default();
    let same = |h: &&mut Held| {
      h.write.device == held.write.device
        && segments.together(h.write, held.write)
        && (h.block, h.typed, h.replaced) == (held.block, held.typed, held.replaced)
        && h.knew == held.knew
        && h.replaced.is_none_or(|by| Some(by.max(h.write)) > last_delete)
    };
    match all.iter_mut().find(same) {
      Some(h) => h.write = h.write.max(held.write),
      None => all.push(held),
    }
  }

  fn take_held(&mut self, of: Uuid, which: impl Fn(&Held) -> bool) -> Vec<Held> {
    let Some(all) = self.held.get_mut(&of) else {
      return Vec::new();
    };
    let (out, left) = std::mem::take(all).into_iter().partition(|h| which(h));
    *all = left;
    if all.is_empty() {
      self.held.remove(&of);
    }
    out
  }

  fn touch_place(&mut self, place: &Place) {
    if !place.deletes.is_empty() {
      self.touch(place.page.0);
    }
  }

  /// [`Self::deletes_of`] what is not a deleted block.
  fn hidden_by(&self, item: Option<Uuid>, meta: &MetaState) -> Vec<(OrderKey, Uuid)> {
    match self.containers {
      true => self.deletes_of(item, meta),
      false => Vec::new(),
    }
  }

  fn knew(&self, key: OrderKey, deletes: &[(OrderKey, Uuid)]) -> Vec<Uuid> {
    let known = deletes.iter().filter(|(delete, _)| !self.unknown(key, *delete));
    known.map(|(_, item)| *item).collect()
  }

  /// Whether `write`, which is gone with `delete`, was not known to it. A write after the delete was made while the item
  /// was still there for its device ([`Held`] otherwise), or before somebody moved it to where it is gone.
  fn is_lost(&self, write: OrderKey, delete: OrderKey) -> bool {
    write.device != delete.device && (write > delete || self.concurrent(delete, write))
  }

  fn is_deleted(&self, page: PageId) -> bool {
    self.containers && self.deletes.contains_key(&page.0)
  }

  /// `writes` are no longer on `page`: the newest there are others. Those of a page that is shown are not read before it
  /// is hidden, so they are looked for once however many blocks leave it.
  fn left(&mut self, page: PageId, writes: &Writers, state: &State) {
    let newest = self.writes.blocks(page.0);
    if !writes.all().iter().any(|k| newest.contains(k)) {
      return;
    }
    self.unsettled.insert(page);
    if !self.hidden_by(Some(page.0), &state.meta).is_empty() {
      self.settle_page(page, state);
    }
  }

  /// Looks for the newest writes of the pages that blocks left.
  fn settle(&mut self, state: &State) {
    for page in std::mem::take(&mut self.unsettled) {
      self.unsettled.insert(page);
      self.settle_page(page, state);
    }
  }

  /// [`Self::settle`] for one page, which has to be loaded: also before it moves out of memory.
  pub(crate) fn settle_page(&mut self, page: PageId, state: &State) {
    if !self.unsettled.remove(&page) {
      return;
    }
    #[cfg(test)]
    PAGE_SCANS.set(PAGE_SCANS.get() + 1);
    let mut left = Writers::default();
    if let Some(p) = state.pages.get(&page) {
      p.conflicts
        .writes
        .iter()
        .for_each(|(_, w)| left.note(w, &self.segments));
      let typed = p.conflicts.changes.values().map(|c| &c.typed);
      typed.for_each(|t| left.note_all(t, &self.segments));
    }
    self.writes.put_blocks(page.0, self.unknown_to_delete(page, left));
  }

  /// All of `writes` if `page` is not deleted.
  fn unknown_to_delete(&self, page: PageId, writes: Writers) -> Writers {
    match self.deletes.get(&page.0) {
      Some(delete) => writes.filtered(|w| self.is_lost(w, delete.key)),
      None => writes,
    }
  }

  fn delete_container(&mut self, key: OrderKey, item: Uuid, parent: Option<Uuid>) {
    self.containers = true;
    self.last_delete = self.last_delete.max(Some(key));
    self.fields.remove(&item);
    self.counted.remove(&item);
    let unknown = self.writes.remove_item(item).filtered(|w| self.is_lost(w, key));
    if !unknown.is_empty() {
      self.gone.entry(item).or_default().note_all(&unknown, &self.segments);
    }
    let deleted = Deleted {
      key,
      gone: Gone::Container,
      of: parent,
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
        d.of
      } else if let Some(entry) = meta.entries.get(&id) {
        entry.parent
      } else {
        meta.pages.get(&PageId(id)).map(|p| p.section.0)
      };
    }
    out.truncate(first + 1);
    out
  }
}

#[cfg(test)]
mod tests {
  use oxnote_core::{
    Block, BlockContent, InkContent, NotebookId, Paragraph, Point, SectionGroupId, SectionId, TextContent, TextItem,
    TextRun,
  };

  use super::*;
  use crate::{MemoryStorage, Store};

  #[test]
  fn many_losses_are_collected_once_until_the_next_conflict() {
    let mut t = ConflictTracker::default();
    let add = |t: &mut ConflictTracker, i| {
      t.report(
        ConflictKind::Overwritten,
        Uuid::from_u128(i),
        Some(Field::Title),
        key(2, 1, 1),
        key(1, 2, 1),
        true,
      )
    };
    for i in 0..4096 {
      add(&mut t, i);
    }
    let ids = t.lost_ids();
    assert_eq!(ids.len(), 4096);
    for _ in 0..100 {
      assert!(std::ptr::eq(ids.as_ptr(), t.lost_ids().as_ptr()));
    }
    add(&mut t, 4096);
    assert_eq!(t.lost_ids().len(), 4097);
  }

  fn key(clock: u64, device: u128, seq: u64) -> OrderKey {
    OrderKey {
      clock,
      device: Uuid::from_u128(device),
      seq,
    }
  }

  fn plain(op: &Op) -> (&Op, Stamp) {
    (op, Stamp::default())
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
      t.observe(key(n + 1, d + 1, 1), None, plain(&rename(n)), &mut State::default());
      t.observe(key(n + 1, d + 2, 1), None, plain(&rename(n)), &mut State::default());
    }
    t.finish(&State::default());
    let (kept, _, count) = t.list();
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
      t.observe(key(n, 1, n), None, plain(&rename), &mut State::default());
      t.observe(key(n, 2, n), None, plain(&rename), &mut State::default());
    }
    t.observe(key(5, 3, 1), None, plain(&rename), &mut State::default());
    t.finish(&State::default());
    let (kept, _, count) = t.list();
    assert_eq!(count, 2);
    let pairs: Vec<_> = kept.iter().map(|c| (c.winner, c.loser)).collect();
    assert_eq!(pairs, [(key(5, 3, 1), key(5, 2, 5)), (key(5, 2, 5), key(5, 1, 5))]);
  }

  #[test]
  fn seen_decides_over_the_clock() {
    let mut t = ConflictTracker::new(Uuid::nil());
    let a = key(1, 1, 1);
    let b = key(5, 2, 3);
    t.note_seen(key(2, 2, 1), Some(&Frontier::default()));
    assert!(t.concurrent(b, a));
    let read = Frontier {
      seen: BTreeMap::from([(a.device, 1)]),
      ..Default::default()
    };
    t.note_seen(key(4, 2, 3), Some(&read));
    assert!(!t.concurrent(b, a));
    // a `seen` written after b does not count for b
    assert!(t.concurrent(key(3, 2, 2), a));
    assert_eq!(t.last_seen_of(b.device), Some(&read));
  }

  /// Deleting a PDF page deletes the ink blocks on it one by one. Those that one operation moved were all written last,
  /// and redo deletes the newest first: neither looks through what is left of the page for every block (M19-11).
  #[test]
  fn deleting_many_blocks_scans_the_page_once() {
    let page = PageId::new();
    for newest_first in [false, true] {
      let store = Store::create(MemoryStorage::default(), NotebookId::new(), Uuid::from_u128(1));
      let mut store = store.unwrap();
      let ink = || Block::new(Point::ZERO, BlockContent::Ink(InkContent::default()));
      let mut ids = Vec::new();
      let create = |block: Block| Op::CreateBlock {
        page,
        pos: "a0".into(),
        block,
      };
      let kept = ink();
      let kept_id = kept.id;
      store.apply(vec![create(kept)], 0).unwrap();
      for _ in 0..50 {
        let block = ink();
        ids.push(block.id);
        store.apply(vec![create(block)], 0).unwrap();
      }
      if newest_first {
        ids.reverse();
      } else {
        let to = ids.iter().map(|id| crate::MovedStrokes {
          block: *id,
          strokes: Vec::new(),
          after: None,
        });
        let op = Op::MoveStrokes {
          from: vec![kept_id],
          to: to.collect(),
        };
        store.apply(vec![op], 0).unwrap();
      }
      PAGE_SCANS.set(0);
      let deletes = ids.iter().map(|id| Op::DeleteBlock { id: *id });
      store.apply(deletes.collect(), 0).unwrap();
      assert_eq!(PAGE_SCANS.get(), 1, "newest first: {newest_first}");
    }
  }

  /// The list is worked out again only by what can change it: reading it is on the way of input.
  #[test]
  fn only_operations_that_lose_or_hide_something_change_the_list() {
    let mut t = ConflictTracker::new(Uuid::nil());
    let mut state = State::default();
    let (page, section) = (PageId::new(), SectionId::new());
    let blocks: Vec<BlockId> = (0..3).map(|_| BlockId::new()).collect();
    let mut clock = 0;
    let mut apply = |device: u128, op: Op| {
      clock += 1;
      let mut op_key = key(clock, device, clock);
      if device == 2 {
        // does not know what the first wrote last
        op_key.clock -= 1;
      }
      t.observe(op_key, None, plain(&op), &mut state);
      state.apply(op, Stamp::default());
      t.applied(&state.meta);
      let work = (t.stale, t.rebuild);
      t.finish(&state);
      (work, t.list().2)
    };
    let quiet = (false, false);
    let draw = |block| Op::AddStrokes {
      block,
      strokes: Vec::new(),
      after: None,
      revive: false,
    };
    apply(
      1,
      Op::CreateSection {
        id: section,
        parent: None,
        pos: "a0".into(),
        name: "S".into(),
        color: None,
      },
    );
    apply(
      1,
      Op::CreatePage {
        id: page,
        section,
        pos: "a0".into(),
        title: "P".into(),
        level: 0,
        created_ms: None,
        modified_ms: None,
        author: None,
        background: None,
      },
    );
    for id in &blocks {
      let mut block = Block::new(Point::ZERO, BlockContent::Ink(InkContent::default()));
      block.id = *id;
      let op = Op::CreateBlock {
        page,
        pos: "a0".into(),
        block,
      };
      apply(1, op);
    }
    assert_eq!(apply(1, draw(blocks[0])), (quiet, 0));
    // took nothing: it is of the same device
    assert_eq!(apply(1, Op::DeleteBlock { id: blocks[0] }), (quiet, 0));
    apply(1, draw(blocks[1]));
    // the list again, but not everything that was lost
    let listed = (true, false);
    assert_eq!(apply(2, Op::DeleteBlock { id: blocks[1] }), (listed, 1));
    assert_eq!(apply(1, draw(blocks[2])), (quiet, 1));
    assert_eq!(apply(1, Op::DeleteBlock { id: blocks[2] }), (quiet, 1));
    assert_eq!(apply(1, Op::RestoreBlock { id: blocks[2] }), (quiet, 1));
    assert_eq!(apply(1, Op::RestoreBlock { id: blocks[1] }), (listed, 0));
    assert_eq!(apply(2, Op::DeleteEntry { id: section.0 }).0, (false, true));
  }

  struct Rng(u64);

  impl Rng {
    fn below(&mut self, n: usize) -> usize {
      self.0 ^= self.0 >> 12;
      self.0 ^= self.0 << 25;
      self.0 ^= self.0 >> 27;
      (self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 33) as usize % n.max(1)
    }

    fn one_in(&mut self, n: usize) -> bool {
      self.below(n) == 0
    }
  }

  fn id(kind: u128, n: usize) -> Uuid {
    Uuid::from_u128((kind << 64) | ((n as u128 + 1) * 0x1_0001))
  }

  /// Any operation on few items, also on some that are deleted or not there yet. `texts`: those that blocks have or had.
  fn random_op(r: &mut Rng, kind: usize, of: [usize; 4], texts: &mut Vec<(BlockId, TextId)>) -> (Op, Stamp) {
    let [group, section] = [id(2, r.below(of[0])), id(3, r.below(of[1]))];
    let (page, block) = (PageId(id(4, r.below(of[2]))), BlockId(id(5, r.below(of[3]))));
    let entry = if r.one_in(2) { group } else { section };
    let parent = (!r.one_in(4)).then(|| SectionGroupId(id(2, r.below(of[0]))));
    let (pos, name) = ("a0".to_string(), "n".to_string());
    let mut text = None;
    let content = if r.one_in(3) {
      BlockContent::Ink(InkContent::default())
    } else {
      let paragraph = Paragraph {
        runs: vec![TextRun::plain("x")],
        ..Default::default()
      };
      BlockContent::Text(TextContent {
        items: vec![TextItem::Paragraph(paragraph)],
      })
    };
    if matches!(kind, 9..=13 | 23..=25) && matches!(content, BlockContent::Text(_)) {
      text = Some(serde_json::from_value(r.below(1 << 30).into()).unwrap());
      texts.extend(text.map(|t| (block, t)));
    }
    let update = |position, pos, content| Op::UpdateBlock {
      id: block,
      position,
      size: None,
      anchor: None,
      pos,
      content,
    };
    let op = match kind {
      0 => Op::SetNotebook {
        name: r.one_in(2).then_some(name),
        color: r.one_in(2).then_some(None),
      },
      1 => Op::CreateGroup {
        id: SectionGroupId(group),
        parent,
        pos,
        name,
      },
      2 => Op::CreateSection {
        id: SectionId(section),
        parent,
        pos,
        name,
        color: None,
      },
      3 => Op::DeleteEntry { id: entry },
      4 => Op::DeletePage { id: page },
      5 | 6 => Op::CreatePage {
        id: page,
        section: SectionId(section),
        pos,
        title: name,
        level: 0,
        created_ms: None,
        modified_ms: None,
        author: None,
        background: None,
      },
      7 | 8 => Op::UpdateEntry {
        id: entry,
        name: r.one_in(2).then_some(name),
        color: None,
        parent: (!r.one_in(3)).then_some(parent),
        pos: None,
      },
      9..=13 => {
        let mut new = Block::new(Point::ZERO, content);
        new.id = block;
        Op::CreateBlock { page, pos, block: new }
      }
      14..=17 => Op::UpdatePage {
        id: page,
        title: r.one_in(3).then_some(name),
        level: None,
        section: (!r.one_in(3)).then_some(SectionId(section)),
        pos: None,
        modified_ms: r.one_in(2).then_some(4),
      },
      18 => Op::SetPageBackground { page, background: None },
      19 | 20 => Op::DeleteBlock { id: block },
      21 | 22 => update(r.one_in(2).then_some(Point::ZERO), r.one_in(3).then_some(pos), None),
      23..=25 => update(None, None, Some(content)),
      26..=28 => Op::AddStrokes {
        block,
        strokes: Vec::new(),
        after: None,
        revive: false,
      },
      29 => Op::RemoveStrokes { block, ids: Vec::new() },
      30..=32 => Op::MoveStrokes {
        from: vec![block],
        to: vec![crate::MovedStrokes {
          block: BlockId(id(5, r.below(of[3]))),
          strokes: Vec::new(),
          after: None,
        }],
      },
      33 | 34 => Op::RestoreBlock { id: block },
      _ if texts.is_empty() => Op::SetNotebook {
        name: Some(name),
        color: None,
      },
      // damaged, for a text that a block has or had
      _ => {
        let (block, id) = texts[texts.len() - 1 - r.below(texts.len().min(6))];
        Op::TextUpdate {
          text: TextRef { block, id },
          update: vec![1, 2, 3],
        }
      }
    };
    let turn = op.turns().filter(|_| r.one_in(2)).map(|_| r.below(5) as u32);
    (op, Stamp { text, turn })
  }

  /// One history: after each operation the list that is kept up to date is the one worked out anew, also from a
  /// snapshot, and a short list has the same counts as one without a limit. Returns the most lost edits.
  fn kept_list(seed: u64) -> usize {
    const LIMIT: usize = 4;
    let mut r = Rng((seed + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15));
    let devices = 2 + r.below(5);
    let of = [1 + r.below(4), 1 + r.below(4), 1 + r.below(5), 1 + r.below(8)];
    let new = |limit| {
      let mut t = ConflictTracker::new(id(9, 0));
      t.limit = Some(limit);
      (t, State::default())
    };
    let mut both = [new(LIMIT), new(usize::MAX)];
    // what some operations have not read, though they have read what came after it: ends of segments
    let mut gaps: Vec<Vec<(u64, u64)>> = vec![Vec::new(); devices];
    for (d, gaps) in gaps.iter_mut().enumerate() {
      if r.one_in(2) {
        continue;
      }
      let mut at = 1;
      for _ in 0..1 + r.below(3) {
        let start = at + r.below(6) as u64;
        at = start + 1 + r.below(4) as u64;
        gaps.push((start, at - 1));
      }
      for (t, _) in &mut both {
        let device = Uuid::from_u128(d as u128 + 1);
        for (_, end) in gaps.iter() {
          t.note_segment(device, end + 1);
        }
      }
    }
    let mut last = vec![0; devices];
    let mut read = vec![vec![0; devices]; devices];
    let mut texts = Vec::new();
    let (mut clock, mut before, mut most) = (0, None, 0);
    let batches = r.one_in(3);
    for step in 0..20 + r.below(150) {
      let d = r.below(devices);
      // now and then an operation of another installation with this device id
      let clash = last[d] > 0 && r.one_in(20);
      let seq = if clash { 1 + r.below(last[d]) } else { last[d] + 1 };
      let mut key = key(clock, d as u128 + 1, seq as u64);
      if clash || before.is_some_and(|b| key <= b) || r.one_in(3) {
        clock += 1;
        key.clock = clock;
      }
      before = Some(key);
      last[d] = last[d].max(seq);
      let seen = (r.one_in(3) || last[d] == 1).then(|| {
        for o in (0..devices).filter(|o| *o != d) {
          if r.one_in(2) {
            read[d][o] += r.below(last[o] - read[d][o] + 1);
          }
        }
        let mut frontier = Frontier::default();
        for (o, n) in read[d].iter().enumerate().filter(|(_, n)| **n > 0) {
          let (device, n) = (Uuid::from_u128(o as u128 + 1), *n as u64);
          frontier.seen.insert(device, n);
          let missing: Vec<_> = gaps[o].iter().filter(|g| g.1 < n && r.one_in(2)).copied().collect();
          if !missing.is_empty() {
            frontier.missing.insert(device, missing);
          }
        }
        frontier
      });
      let kind = if step < 3 { [2, 5, 9][step] } else { r.below(40) };
      let mut ops = vec![random_op(&mut r, kind, of, &mut texts)];
      // the operations of one step share their key
      while r.one_in(3) {
        let kind = r.below(40);
        ops.push(random_op(&mut r, kind, of, &mut texts));
      }
      let what = format!("seed {seed}, step {step}: {key:?} {ops:?}");
      let (skipped, finish, restart) = (r.one_in(25), !batches || r.one_in(6), r.one_in(30));
      for (t, state) in &mut both {
        if clash && seen.is_some() {
          t.seen_again();
        }
        if skipped {
          t.note_seen(key, seen.as_ref());
          continue;
        }
        for (op, stamp) in &ops {
          t.observe(key, seen.as_ref(), (op, *stamp), state);
          state.apply(op.clone(), *stamp);
          t.applied(&state.meta);
        }
        if finish {
          t.finish(state);
        }
        let mut kept = t.clone();
        kept.finish(state);
        let mut anew = t.clone();
        anew.rebuild = true;
        let mut settled = t.clone();
        settled.settle(state);
        for page in state
          .pages
          .iter()
          .filter(|(p, d)| !d.trash && t.deletes_of(Some(p.0), &state.meta).is_empty())
          .map(|(p, _)| p)
        {
          let mut anew = settled.clone();
          anew.unsettled.insert(*page);
          anew.settle_page(*page, state);
          // several of one device, one for each segment, have no order among themselves
          let newest = |t: &ConflictTracker| {
            t.writes
              .blocks(page.0)
              .iter()
              .copied()
              .collect::<std::collections::BTreeSet<_>>()
          };
          assert_eq!(newest(&settled), newest(&anew), "{what}");
        }
        let json = serde_json::to_vec(&settled.snapshot()).unwrap();
        let mut saved: ConflictTracker = serde_json::from_slice(&json).unwrap();
        (saved.notebook, saved.limit) = (t.notebook, t.limit);
        for (name, other) in [("anew", &mut anew), ("saved", &mut saved)] {
          other.finish(state);
          assert_eq!(kept.list(), other.list(), "{name}, {what}");
          let lost = |t: &ConflictTracker| -> Vec<_> {
            let listed = t.lost.listed.values();
            listed.map(|l| (l.group, l.winner, l.loser)).collect()
          };
          assert_eq!(lost(&kept), lost(other), "{name}, {what}");
          assert_eq!(kept.lost_ids(), other.lost_ids(), "lost_ids {name}, {what}");
          assert_eq!(
            kept.lost_ids().len() as u64,
            kept.count.saturating_sub(kept.merged) + kept.lost.listed.len() as u64,
            "lost_ids count {name}, {what}"
          );
        }
        if restart {
          *t = saved;
        }
        most = most.max(kept.lost.listed.len());
      }
      let [short, all] = both.each_ref().map(|(t, state)| {
        let mut t = t.clone();
        t.finish(state);
        t.list()
      });
      assert_eq!((short.1, short.2), (all.1, all.2), "counts, {what}");
      // shorter if a delete took some of it, see `dropped`
      assert!(all.0.starts_with(&short.0), "short, {what}: {:?} {:?}", short.0, all.0);
      assert_eq!(all.0.len() as u64, all.2, "count, {what}");
    }
    most
  }

  /// `OXNOTE_KEPT_LIST=20000` runs that many histories.
  #[test]
  fn the_kept_list_is_the_one_worked_out_anew() {
    let rounds = std::env::var("OXNOTE_KEPT_LIST").map_or(200, |n| n.parse().unwrap());
    let next = std::sync::atomic::AtomicU64::new(0);
    let run = || {
      let seeds = std::iter::repeat_with(|| next.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
      seeds.take_while(|s| *s < rounds).map(kept_list).max().unwrap_or(0)
    };
    // a delete takes entries out of a full list, and older ones come back (M12-14)
    kept_list(2150);
    let most = std::thread::scope(|s| {
      let threads: Vec<_> = (0..8).map(|_| s.spawn(run)).collect();
      threads.into_iter().map(|t| t.join().unwrap()).max()
    });
    assert!(most > Some(8), "{most:?}");
  }
}
