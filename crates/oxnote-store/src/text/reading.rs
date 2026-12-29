//! Updates from the logs: applied to a block's document, and what they changed read back from it (M19-8).
//!
//! Both a way back from an update that fails half way and reading the text take time for all of the text, so neither is
//! done per update: the way back is a [`Journal`], the text is read once after all updates of a run, and after a single
//! one only the paragraphs it changed.

use std::ops::Range;
use std::sync::{Arc, Mutex, PoisonError};

use oxnote_core::{BlockId, NodeId, TextContent};
use yrs::types::Delta;
use yrs::types::text::TextEvent;
use yrs::{Any, Doc, Observable, Out, Transact, TransactionMut};

use super::marked::{self, Piece};
use super::waiting::{Applied, Incoming};
use super::{
  ChangedText, Saved, TEXT, TextDoc, TextDocs, new_doc, new_version, put_ids, put_pieces, random_client, read,
};

/// What a document is made of: an encoded state and the updates applied since. Kept with it from its first update from
/// the logs or from its snapshot on, for as long as its page is in memory, so that an update costs no encoding. It
/// takes 13 % of the document's memory with many styles, half of it with plain prose.
#[derive(Clone)]
pub(super) struct Journal {
  pub(super) saved: Saved,
  /// Of the updates.
  bytes: usize,
}

/// Bytes of updates, beside a quarter of the state, from which on a new state is encoded.
const JOURNAL_BYTES: usize = 16 * 1024;

impl Journal {
  /// Of a document that was just loaded from `saved`.
  pub(super) fn new(saved: Saved) -> Self {
    Self {
      bytes: saved.updates.iter().map(Vec::len).sum(),
      saved,
    }
  }

  pub(super) fn push(&mut self, update: Vec<u8>) {
    self.bytes += update.len();
    self.saved.updates.push(update);
  }

  /// Forgets all but the first `updates`.
  fn back_to(&mut self, updates: usize) {
    let gone = self.saved.updates.drain(updates..);
    self.bytes -= gone.map(|u| u.len()).sum::<usize>();
  }

  /// Whether going on with it costs more than a new one.
  pub(super) fn is_long(&self) -> bool {
    self.bytes > self.saved.state.len() / 4 + JOURNAL_BYTES
  }

  /// The state, if it is all.
  pub(super) fn to_saved(&self) -> Option<Saved> {
    self.saved.updates.is_empty().then(|| self.saved.clone())
  }
}

/// What updates did to a text.
pub(crate) enum Reading {
  All(TextContent),
  Parts(ChangedText),
}

impl Reading {
  pub(crate) fn put(self, text: &mut TextContent) {
    match self {
      Reading::All(new) => *text = new,
      Reading::Parts(parts) => {
        for (range, items) in parts.into_iter().rev() {
          text.items.splice(range, items);
        }
      }
    }
  }
}

/// A step through the text before an update, in bytes, to the text after it.
#[derive(Clone, Copy, Debug)]
enum Step {
  Keep(usize),
  Remove(usize),
  Insert(usize),
}

fn steps(event: &TextEvent, txn: &TransactionMut) -> Option<Vec<Step>> {
  let step = |d: &Delta| match d {
    Delta::Retain(n, None) => Some(Step::Keep(*n as usize)),
    Delta::Deleted(n) => Some(Step::Remove(*n as usize)),
    Delta::Inserted(Out::Any(Any::String(s)), None) => Some(Step::Insert(s.len())),
    _ => None,
  };
  event.delta(txn).iter().map(step).collect()
}

/// Paragraphs `items` before an update are bytes `text` after it.
struct Place {
  items: Range<usize>,
  text: Range<usize>,
}

/// Where `steps` changed a text of `pieces`; `raw` is the text after it. All that is outside of the places is read as
/// before. `None` if the pieces are not those of the text before.
fn changed_places(pieces: &[Piece], steps: &[Step], raw: &str) -> Option<Vec<Place>> {
  let len = |item: usize| pieces.get(item).map(|p| p.len as usize);
  let mut places: Vec<Place> = Vec::new();
  // bytes before the step, before and after the update; `item` starts at `start` before it
  let (mut was, mut at, mut item, mut start) = (0, 0, 0, 0);
  let mut steps = steps.iter().copied().peekable();
  while let Some(step) = steps.next() {
    if let Step::Keep(n) = step {
      (was, at) = (was + n, at + n);
      continue;
    }
    while let Some(len) = len(item).filter(|len| start + len <= was) {
      (start, item) = (start + len, item + 1);
    }
    let mut place = Place {
      items: item..item,
      text: at.checked_sub(was - start)?..0,
    };
    let inside = was > start;
    let mut change = Some(step);
    while let Some(step) = change {
      match step {
        Step::Keep(_) => {}
        Step::Remove(n) => was += n,
        Step::Insert(n) => at += n,
      }
      change = steps.next_if(|s| !matches!(s, Step::Keep(_)));
    }
    let mut end = start;
    while end < was || inside && place.items.is_empty() {
      end += len(place.items.end)?;
      place.items.end += 1;
    }
    place.text.end = at + (end - was);
    match places.last_mut().filter(|last| last.items.end > item) {
      // the same paragraph again
      Some(last) => (last.items.end, last.text.end) = (place.items.end.max(last.items.end), place.text.end),
      None => places.push(place),
    }
  }
  // as many paragraphs around them as it takes for each place to begin and to end where one does
  let mut out: Vec<Place> = Vec::new();
  let end = Place {
    items: pieces.len()..pieces.len(),
    text: raw.len()..raw.len(),
  };
  for mut place in places.into_iter().chain([end]) {
    if let Some(last) = out.last_mut() {
      while last.items.end < place.items.start && !marked::is_boundary(raw, last.text.end) {
        last.text.end += len(last.items.end)?;
        last.items.end += 1;
      }
    }
    while !marked::is_boundary(raw, place.text.start) {
      match out.pop_if(|last| last.items.end == place.items.start) {
        Some(last) => (place.items.start, place.text.start) = (last.items.start, last.text.start),
        None => {
          place.items.start = place.items.start.checked_sub(1)?;
          place.text.start = place.text.start.checked_sub(len(place.items.start)?)?;
        }
      }
    }
    if !(place.items.is_empty() && place.text.is_empty()) {
      out.push(place);
    }
  }
  Some(out)
}

/// Whether `update` can be read. Yrs can panic on others.
pub(crate) fn is_update(update: &[u8]) -> bool {
  std::panic::catch_unwind(|| Incoming::read(update.into()).is_some()).unwrap_or(false)
}

impl TextDoc {
  /// Applies `updates` in order, each once all is there that it builds on; how many were applied.
  /// Yrs panics on some malformed updates (found by the garbage test) and can refuse others half way: a log line from
  /// another device must not take the app down, and a half-applied update must not stay. wasm32 cannot catch panics:
  /// there it aborts.
  pub(super) fn take(&mut self, updates: &[Vec<u8>], journal: &mut Journal) -> usize {
    let before = journal.saved.updates.len();
    if updates.len() > 1 {
      let waiting = Arc::clone(&self.waiting);
      if self.take_run(updates, journal) {
        return journal.saved.updates.len() - before;
      }
      journal.back_to(before);
      self.waiting = waiting;
      self.go_back(journal);
    }
    let mut applied = 0;
    for update in updates {
      let mut next: Vec<_> = std::panic::catch_unwind(|| Incoming::read(update.into()))
        .ok()
        .flatten()
        .into_iter()
        .collect();
      while let Some(one) = next.pop() {
        applied += self.take_one(one, &mut next, journal);
      }
    }
    applied
  }

  /// Applies `updates` in one transaction, which takes less time. False if one fails:
  /// then the document is of no use.
  fn take_run(&mut self, updates: &[Vec<u8>], journal: &mut Journal) -> bool {
    let (doc, waiting) = (&self.doc, Arc::make_mut(&mut self.waiting));
    let taken = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
      let mut txn = doc.transact_mut();
      let mut next = Vec::new();
      for update in updates {
        next.extend(Incoming::read(update.into()));
        while let Some(one) = next.pop() {
          if let Applied::Done(update, more) = waiting.apply(&mut txn, one)? {
            journal.push(update);
            next.extend(more);
          }
        }
      }
      Some(())
    }));
    matches!(taken, Ok(Some(())))
  }

  /// Applies `update`, or leaves the document as it was. How many were applied; adds those that waited for it to
  /// `next`.
  fn take_one(&mut self, update: Incoming, next: &mut Vec<Incoming>, journal: &mut Journal) -> usize {
    let (doc, waiting) = (&self.doc, Arc::make_mut(&mut self.waiting));
    let taken = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
      waiting.apply(&mut doc.transact_mut(), update)
    }));
    match taken {
      Ok(Some(Applied::Done(update, more))) => {
        journal.push(update);
        next.extend(more);
        1
      }
      Ok(Some(Applied::Not)) => 0,
      Ok(None) | Err(_) => {
        self.go_back(journal);
        0
      }
    }
  }

  /// Makes the document again, without what was applied of an update that failed.
  fn go_back(&mut self, journal: &Journal) {
    let saved = journal.saved.clone();
    let before = std::panic::catch_unwind(|| Self::load(saved, NodeId(uuid::Uuid::nil()), new_doc(random_client())));
    match before {
      Ok(Some(before)) => {
        self.doc = before.doc;
        Arc::make_mut(&mut self.waiting).forget_known();
      }
      // All of it was applied before, in the same order. If it happens all the same, a part of the update stays until the
      // page is loaded again.
      _ => debug_assert!(false, "a document did not take its own updates again"),
    }
  }

  /// [`TextDoc::take`] of one update, with the steps from the text before to the one after, if they say all that
  /// changed.
  fn take_watched(&mut self, update: &[Vec<u8>], journal: &mut Journal) -> Option<Vec<Step>> {
    const KEY: &str = "reading";
    let seen = Arc::new(Mutex::new(None));
    let text = self.doc.get_or_insert_text(TEXT);
    let slot = Arc::clone(&seen);
    text.observe(KEY, move |txn, event| {
      *slot.lock().unwrap_or_else(PoisonError::into_inner) = steps(event, txn);
    });
    let before = self.doc.clone();
    let applied = self.take(update, journal);
    self.doc.get_or_insert_text(TEXT).unobserve(KEY);
    let steps = seen.lock().unwrap_or_else(PoisonError::into_inner).take();
    // a document that was made again does not have all that was seen
    steps.filter(|_| applied == 1 && Doc::ptr_eq(&before, &self.doc))
  }

  /// What `steps` made of `old`, whose text had `pieces`; `None` if that takes reading it all.
  fn parts(&mut self, old: &TextContent, mut pieces: Vec<Piece>, steps: &[Step], raw: &str) -> Option<ChangedText> {
    if pieces.len() != old.items.len() {
      return None;
    }
    let mut changed = ChangedText::new();
    let mut now = Vec::new();
    for Place { items, text } in changed_places(&pieces, steps, raw)? {
      let (pieces, new) = marked::read(raw.get(text)?, self.tail);
      now.push((items.clone(), pieces));
      changed.push((items, new));
    }
    let changed = put_pieces(&old.items, &mut pieces, now, changed);
    if pieces.iter().map(|p| p.len as usize).sum::<usize>() != raw.len() {
      return None;
    }
    self.pieces = Some(pieces);
    Some(changed)
  }

  /// [`TextDoc::parts`] where the paragraphs were is not known: all from the first change to the last one.
  fn part(&mut self, old: &TextContent, steps: &[Step], raw: &str) -> Option<ChangedText> {
    let pieces = marked::pieces(raw, self.tail);
    let same = match steps.first()? {
      Step::Keep(n) => *n,
      _ => 0,
    };
    let kept = |step: &Step| match step {
      Step::Keep(n) | Step::Insert(n) => *n,
      Step::Remove(_) => 0,
    };
    let seen: usize = steps.iter().map(kept).sum();
    // The paragraphs around it are as they were, if what shows where they end or begin is so too.
    let (mut text, mut before, mut behind) = (0..raw.len(), 0, 0);
    for piece in &pieces {
      let end = text.start + piece.len as usize;
      if end + marked::START_LEN > same {
        break;
      }
      (text.start, before) = (end, before + 1);
    }
    for piece in pieces.iter().rev() {
      let start = text.end - piece.len as usize;
      if start <= seen {
        break;
      }
      (text.end, behind) = (start, behind + 1);
    }
    let items = before..old.items.len().checked_sub(behind)?;
    let (now, new) = marked::read(raw.get(text)?, self.tail);
    if items.start > items.end || before + now.len() + behind != pieces.len() {
      return None;
    }
    let changed = put_ids(&old.items, &pieces, vec![(items, new)]);
    self.pieces = Some(pieces);
    Some(changed)
  }

  /// Applies `updates` to the document of a block that shows `content`. `None` if they do not change what it shows.
  fn take_all(&mut self, content: &TextContent, updates: &[Vec<u8>]) -> Option<Reading> {
    self.version = new_version();
    let mut journal = match self.journal.take() {
      Some(journal) => journal,
      None => Journal::new(self.to_saved()),
    };
    let before = journal.saved.updates.len();
    let mut only = None;
    // where the paragraphs are, if the text is to be read in part
    let pieces = self.pieces.take();
    if updates.len() == 1 && self.as_read {
      only = self.take_watched(updates, &mut journal);
    } else {
      self.take(updates, &mut journal);
    }
    let mut reading = None;
    if journal.saved.updates.len() != before {
      let raw = self.raw();
      let plain = self.is_plain(&raw);
      let parts = only.filter(|_| plain).and_then(|steps| match pieces {
        Some(pieces) => self.parts(content, pieces, &steps, &raw),
        None => self.part(content, &steps, &raw),
      });
      reading = Some(match parts {
        Some(parts) => Reading::Parts(parts),
        None => {
          let (now, pieces) = read(&raw, self.tail);
          self.pieces = Some(pieces);
          Reading::All(now)
        }
      });
      self.as_read = true;
    } else {
      self.pieces = pieces;
    }
    if journal.is_long() {
      journal = Journal::new(self.to_saved());
    }
    self.journal = Some(journal);
    reading
  }
}

impl TextDocs {
  /// Applies Yrs updates to `block`, whose content is `content`, in order. Any that are damaged are left out. `None`
  /// if the block cannot merge, or if its text stays as it is.
  pub(crate) fn apply_all(&mut self, block: BlockId, content: &TextContent, updates: &[Vec<u8>]) -> Option<Reading> {
    let id = self.id(block).unwrap_or_default();
    let doc = match self.docs.entry(block) {
      std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
      std::collections::hash_map::Entry::Vacant(e) => e.insert(Arc::new(TextDoc::base(block, id, content)?)),
    };
    Arc::make_mut(doc).take_all(content, updates)
  }

  /// [`TextDocs::apply_all`] of one update; returns the merged content.
  pub fn apply(&mut self, block: BlockId, content: &TextContent, update: &[u8]) -> Option<TextContent> {
    let mut merged = content.clone();
    self.apply_all(block, content, &[update.to_vec()])?.put(&mut merged);
    Some(merged)
  }
}

#[cfg(test)]
pub(super) mod tests;
