//! Updates from the logs: applied to a block's document, and what they changed read back from it (M19-8).
//!
//! Both a way back from an update that Yrs panics on and reading the text take time for all of the text, so neither is
//! done per update: the way back is a [`Journal`], the text is read once after all updates of a run, and after a single
//! one only the paragraphs it changed.

use std::ops::Range;
use std::sync::{Arc, Mutex, PoisonError};

use oxnote_core::{BlockId, NodeId, TextContent};
use yrs::types::Delta;
use yrs::types::text::TextEvent;
use yrs::updates::decoder::Decode;
use yrs::{Any, Observable, Out, ReadTxn, Transact, TransactionMut, Update};

use super::marked::{self, Piece};
use super::{
  ChangedText, Saved, TEXT, TextDoc, TextDocs, new_doc, new_version, put_ids, put_pieces, random_client, read,
};

/// What a document is made of: an encoded state and the updates since. Kept with it from its first update from the logs
/// or from its snapshot on, for as long as its page is in memory, so that an update costs no encoding. It takes 13 % of
/// the document's memory with many styles, half of it with plain prose.
#[derive(Clone)]
pub(super) struct Journal {
  pub(super) saved: Saved,
  /// Of the updates.
  bytes: usize,
  /// The first update since which one that others build on is missing.
  gap: Option<usize>,
  /// Whether the document also holds a part of an update that failed after the gap.
  torn: bool,
}

/// Bytes of updates, beside a quarter of the state, from which on a new state is encoded.
const JOURNAL_BYTES: usize = 16 * 1024;

impl Journal {
  /// Of a document that was just loaded from `saved`.
  pub(super) fn new(saved: Saved, missing: bool) -> Self {
    Self {
      bytes: saved.updates.iter().map(Vec::len).sum(),
      gap: missing.then_some(0),
      torn: false,
      saved,
    }
  }

  pub(super) fn push(&mut self, update: &[u8], missing: bool) {
    let n = self.saved.updates.len();
    self.saved.updates.push(update.to_vec());
    self.bytes += update.len();
    self.gap = missing.then(|| self.gap.unwrap_or(n));
  }

  pub(super) fn is_missing(&self) -> bool {
    self.gap.is_some()
  }

  pub(super) fn is_torn(&self) -> bool {
    self.torn
  }

  /// Whether going on with it costs more than a new one. One with a gap has to stay.
  pub(super) fn is_long(&self) -> bool {
    self.gap.is_none() && self.bytes > self.saved.state.len() / 4 + JOURNAL_BYTES
  }

  /// The last complete state and the updates since; `None` if the document has to be encoded for that.
  pub(super) fn to_saved(&self) -> Option<Saved> {
    let updates = &self.saved.updates;
    match self.gap {
      None if updates.is_empty() => Some(self.saved.clone()),
      None => None,
      Some(gap) => {
        let (before, since) = updates.split_at_checked(gap)?;
        if before.is_empty() {
          return Some(self.saved.clone());
        }
        let complete = Saved {
          state: self.saved.state.clone(),
          updates: before.to_vec(),
        };
        let complete = TextDoc::load(complete, 0, NodeId(uuid::Uuid::nil()), new_doc(random_client()))?;
        Some(Saved {
          state: complete.encode(),
          updates: since.to_vec(),
        })
      }
    }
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

enum Taken {
  /// Whether an update that others build on is missing now.
  Whole(bool),
  Not,
  /// It failed on the way.
  Partly,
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

impl TextDoc {
  /// Yrs panics on some malformed updates (found by the garbage test); a log line from another device must not take the
  /// app down, and a half-applied update must not stay. wasm32 cannot catch panics: there it aborts.
  fn take(&mut self, update: &[u8], journal: &mut Journal) -> Taken {
    let taken = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
      let Ok(update) = Update::decode_v1(update) else {
        return Taken::Not;
      };
      let mut txn = self.doc.transact_mut();
      match txn.apply_update(update) {
        Ok(()) => Taken::Whole(txn.has_missing_updates()),
        Err(_) => Taken::Partly,
      }
    }));
    let taken = taken.unwrap_or_else(|_| {
      if let Some(before) = Self::load(
        journal.saved.clone(),
        self.generation,
        self.tail,
        new_doc(random_client()),
      ) {
        self.doc = before.doc;
        self.as_read &= !journal.torn;
      }
      Taken::Not
    });
    if let Taken::Whole(missing) = taken {
      journal.push(update, missing);
    }
    taken
  }

  /// [`TextDoc::take`] with the steps from the text before to the one after, if they say all that changed.
  fn take_watched(&mut self, update: &[u8], journal: &mut Journal) -> (Taken, Option<Vec<Step>>) {
    const KEY: &str = "reading";
    let seen = Arc::new(Mutex::new(None));
    let text = self.doc.get_or_insert_text(TEXT);
    let slot = Arc::clone(&seen);
    text.observe(KEY, move |txn, event| {
      *slot.lock().unwrap_or_else(PoisonError::into_inner) = steps(event, txn);
    });
    let taken = self.take(update, journal);
    self.doc.get_or_insert_text(TEXT).unobserve(KEY);
    let steps = seen.lock().unwrap_or_else(PoisonError::into_inner).take();
    (taken, steps)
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
      None => Journal::new(self.to_saved(), false),
    };
    let mut reading = None;
    let mut unread = false;
    let mut only = None;
    // where the paragraphs are, if the text is to be read in part
    let pieces = self.pieces.take();
    let whole = |doc: &Self| Some(Reading::All(doc.content()));
    for update in updates {
      let watched = updates.len() == 1 && self.as_read && !journal.is_missing();
      let taken = if watched {
        let (taken, steps) = self.take_watched(update, &mut journal);
        only = steps;
        taken
      } else {
        self.take(update, &mut journal)
      };
      match taken {
        Taken::Whole(missing) if journal.torn => {
          reading = whole(self);
          self.as_read = true;
          if !missing {
            journal = Journal::new(self.to_saved(), false);
          }
        }
        Taken::Whole(_) => unread = true,
        Taken::Not => {}
        Taken::Partly => {
          // What is there of it stays, and shows with the next update that applies.
          if unread {
            let before = Self::load(
              journal.saved.clone(),
              self.generation,
              self.tail,
              new_doc(random_client()),
            );
            reading = before.as_ref().map_or_else(|| whole(self), whole);
            unread = false;
          }
          self.as_read = false;
          if journal.is_missing() {
            journal.torn = true;
          } else {
            journal = Journal::new(self.to_saved(), false);
          }
        }
      }
    }
    if unread {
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
    }
    if journal.is_long() {
      journal = Journal::new(self.to_saved(), false);
    }
    self.journal = Some(journal);
    reading
  }
}

impl TextDocs {
  /// Applies Yrs updates to `block`, whose content is `content`, in order. Any that do not decode are left out. `None`
  /// if the block cannot merge, or if its text stays as it is.
  pub(crate) fn apply_all(&mut self, block: BlockId, content: &TextContent, updates: &[Vec<u8>]) -> Option<Reading> {
    let generation = *self.generations.entry(block).or_default();
    let doc = match self.docs.entry(block) {
      std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
      std::collections::hash_map::Entry::Vacant(e) => e.insert(Arc::new(TextDoc::base(block, generation, content)?)),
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
