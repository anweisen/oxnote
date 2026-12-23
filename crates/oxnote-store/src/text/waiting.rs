//! Text updates that wait for others (M12-8): one applies once all that it builds on is there.
//!
//! Yrs would keep them itself, but of a chain of them it only notes what the last one waits for and can leave them out
//! for good, it goes through all of them again for each update that comes, and where one fails nothing says which.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::ops::Range;

use yrs::block::{
  BLOCK_GC_REF_NUMBER, BLOCK_ITEM_STRING_REF_NUMBER, BLOCK_SKIP_REF_NUMBER, HAS_ORIGIN, HAS_PARENT_SUB,
  HAS_RIGHT_ORIGIN, ItemContent,
};
use yrs::encoding::read::Read;
use yrs::updates::decoder::{Decode, Decoder, DecoderV1};
use yrs::updates::encoder::Encode;
use yrs::{ClientID, ID, IdSet, ReadTxn, StateVector, TransactionMut, Update, WriteTxn};

/// An update and what decides whether it can apply.
#[derive(Clone)]
pub(super) struct Incoming<'a> {
  bytes: Cow<'a, [u8]>,
  /// Of its characters.
  pub(super) new: Vec<(ClientID, Range<u32>)>,
  /// The characters of others that they stand next to.
  origins: Vec<ID>,
}

impl<'a> Incoming<'a> {
  /// `None` if it is damaged: it does not decode, it has something with one character on both sides, or it puts
  /// something inside of a character, which Yrs refuses only once that is there and maybe after a part of the update.
  pub(super) fn read(bytes: Cow<'a, [u8]>) -> Option<Self> {
    let mut d = DecoderV1::from(&*bytes);
    let mut new: Vec<(ClientID, Range<u32>)> = Vec::new();
    let mut origins = Vec::new();
    for _ in 0..d.read_var::<u32>().ok()? {
      let blocks: u32 = d.read_var().ok()?;
      let client = d.read_client().ok()?;
      let mut clock: u32 = d.read_var().ok()?;
      for _ in 0..blocks {
        let info = d.read_info().ok()?;
        let len = match info {
          BLOCK_GC_REF_NUMBER | BLOCK_SKIP_REF_NUMBER => d.read_len().ok()?,
          _ => {
            let left = (info & HAS_ORIGIN != 0).then(|| d.read_left_id()).transpose().ok()?;
            let right = (info & HAS_RIGHT_ORIGIN != 0)
              .then(|| d.read_right_id())
              .transpose()
              .ok()?;
            if left.is_some() && left == right {
              return None;
            }
            origins.extend(left.into_iter().chain(right));
            if info & (HAS_ORIGIN | HAS_RIGHT_ORIGIN) == 0 {
              if !d.read_parent_info().ok()? {
                return None;
              }
              d.read_string().ok()?;
              if info & HAS_PARENT_SUB != 0 {
                d.read_string().ok()?;
              }
            }
            if info & 0b1111 == BLOCK_ITEM_STRING_REF_NUMBER {
              d.read_string().ok()?.encode_utf16().count() as u32
            } else {
              ItemContent::decode(&mut d, info).ok()?.len_utf16()
            }
          }
        };
        let end = clock.checked_add(len)?;
        if info != BLOCK_SKIP_REF_NUMBER {
          match new.last_mut().filter(|(c, range)| *c == client && range.end == clock) {
            Some((_, range)) => range.end = end,
            None => new.push((client, clock..end)),
          }
        }
        clock = end;
      }
    }
    for _ in 0..d.read_var::<u32>().ok()? {
      d.read_client().ok()?;
      for _ in 0..d.read_var::<u32>().ok()? {
        d.read_ds_clock().ok()?;
        d.read_ds_len().ok()?;
      }
    }
    if new.len() > 8 {
      // a whole document: most of them are its own
      let mut own = IdSet::new();
      for (client, range) in &new {
        own.insert(ID::new(*client, range.start), range.end - range.start);
      }
      origins.retain(|id| !own.contains(id));
    } else {
      origins.retain(|id| !new.iter().any(|(c, r)| *c == id.client && r.contains(&id.clock)));
    }
    Some(Self { bytes, new, origins })
  }

  fn into_owned(self) -> Incoming<'static> {
    Incoming {
      bytes: self.bytes.into_owned().into(),
      new: self.new,
      origins: self.origins,
    }
  }
}

fn overlap(a: &IdSet, client: &ClientID, range: &Range<u32>) -> bool {
  let ranges = a.get(client);
  ranges.is_some_and(|r| r.ranges().any(|r| r.start < range.end && range.start < r.end))
}

fn keys(client: &ClientID, range: &Range<u32>) -> Range<(u64, u32)> {
  (client.get(), range.start)..(client.get(), range.end)
}

/// An update without characters.
fn deletion(of: &IdSet) -> Vec<u8> {
  let mut update = vec![0];
  update.extend(of.encode_v1());
  update
}

/// What a document has not applied yet, and what it has behind a gap.
#[derive(Clone, Default)]
pub(super) struct Waiting {
  /// By a character that each of them builds on and that is not there.
  updates: BTreeMap<(u64, u32), Vec<Incoming<'static>>>,
  /// Characters to delete that are not there: the rest of those updates is.
  deletes: IdSet,
  /// The least that is there of each client, from its first character on.
  known: StateVector,
  /// Characters that are there though one before them of the same client is not. `None` until it matters.
  beyond: Option<IdSet>,
}

impl Waiting {
  pub(super) fn is_empty(&self) -> bool {
    self.updates.is_empty() && self.deletes.is_empty()
  }

  /// As updates.
  pub(super) fn updates(&self) -> Vec<Vec<u8>> {
    let mut out: Vec<_> = self.updates.values().flatten().map(|u| u.bytes.to_vec()).collect();
    if !self.deletes.is_empty() {
      out.push(deletion(&self.deletes));
    }
    out
  }

  /// Those that lack nothing but what others of them have: no update to come shows them.
  #[cfg(test)]
  pub(super) fn for_each_other(&mut self, txn: &TransactionMut) -> usize {
    let mut all: Vec<_> = self.updates.values().flatten().cloned().collect();
    loop {
      let before = all.len();
      let waiting = all.clone();
      let has = |id: &ID| {
        waiting
          .iter()
          .any(|u| u.new.iter().any(|(c, r)| *c == id.client && r.contains(&id.clock)))
      };
      all.retain(|u| u.origins.iter().all(|id| has(id) || self.is_there(txn, id)));
      if all.len() == before {
        return before;
      }
    }
  }

  /// For a document that was made again.
  pub(super) fn forget_known(&mut self) {
    (self.known, self.beyond) = (StateVector::default(), None);
  }

  /// See [`Waiting::beyond`].
  fn beyond(&mut self, txn: &TransactionMut) -> &IdSet {
    self.beyond.get_or_insert_with(|| {
      let all = Update::decode_v1(&txn.encode_diff_v1(&StateVector::default()));
      all.map(|u| u.insertions(true)).unwrap_or_default()
    })
  }

  fn is_there(&mut self, txn: &TransactionMut, id: &ID) -> bool {
    if self.known.get(&id.client) > id.clock {
      return true;
    }
    self.known = txn.state_vector();
    self.known.get(&id.client) > id.clock || self.beyond(txn).contains(id)
  }

  /// Those of `ids` that are not there.
  fn missing(&mut self, txn: &TransactionMut, ids: &IdSet) -> IdSet {
    let known = txn.state_vector();
    let mut out = IdSet::new();
    for (client, ranges) in ids.iter() {
      for range in ranges.iter() {
        let start = range.start.max(known.get(client));
        if start < range.end {
          out.insert(ID::new(*client, start), range.end - start);
        }
      }
    }
    if !out.is_empty() {
      out.diff_with(self.beyond(txn));
    }
    out
  }

  /// Applies `update` to a document, or keeps it until all is there that it builds on. The updates that waited for it,
  /// to apply next; `None` if it fails, maybe half way.
  pub(super) fn apply(&mut self, txn: &mut TransactionMut, update: Incoming) -> Option<Applied> {
    #[cfg(test)]
    super::tests::count(|c| c.tried += 1);
    if let Some(id) = update.origins.iter().find(|id| !self.is_there(txn, id)) {
      let key = (id.client.get(), id.clock);
      self.updates.entry(key).or_default().push(update.into_owned());
      return Some(Applied::Not);
    }
    let Ok(decoded) = Update::decode_v1(&update.bytes) else {
      return Some(Applied::Not);
    };
    txn.apply_update(decoded).ok()?;
    for (client, range) in &update.new {
      if range.start <= self.known.get(client) {
        self.known.set_max(*client, range.end);
      } else if let Some(beyond) = &mut self.beyond {
        beyond.insert(ID::new(*client, range.start), range.end - range.start);
      }
    }
    if txn.has_missing_updates() {
      // its own blocks can only wait for each other
      if txn.store().pending_update().is_some() {
        return None;
      }
      if let Some(rest) = txn.prune_pending() {
        // Yrs can name more than that
        let rest = self.missing(txn, rest.delete_set());
        self.deletes.merge_with(rest);
      }
    }
    let next = self.take_for(&update.new);
    Some(Applied::Done(update.bytes.into_owned(), next))
  }

  /// Takes out what waits for the characters `new`.
  fn take_for(&mut self, new: &[(ClientID, Range<u32>)]) -> Vec<Incoming<'static>> {
    let mut out = Vec::new();
    if self.is_empty() {
      return out;
    }
    let mut late = IdSet::new();
    for (client, range) in new {
      while let Some(key) = self.updates.range(keys(client, range)).next().map(|(k, _)| *k) {
        out.extend(self.updates.remove(&key).unwrap_or_default());
      }
      if overlap(&self.deletes, client, range) {
        late.insert(ID::new(*client, range.start), range.end - range.start);
      }
    }
    if !late.is_empty() {
      out.extend(Incoming::read(deletion(&self.deletes.intersect(&late)).into()));
      self.deletes.diff_with(&late);
    }
    out
  }
}

/// What became of an update.
pub(super) enum Applied {
  /// It is in the document. What waited for it is next.
  Done(Vec<u8>, Vec<Incoming<'static>>),
  /// Nothing of it is: it waits, or it is damaged.
  Not,
}
