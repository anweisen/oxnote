//! Updates from the logs: applied to a block's document, and what they changed read back from it (M19-8).
//!
//! Both a way back from an update that Yrs panics on and reading the text take time for all of the text, so neither is
//! done per update: the way back is a [`Journal`], the text is read once after all updates of a run, and after a single
//! one only the paragraphs it changed.

use std::ops::Range;
use std::sync::{Arc, Mutex, PoisonError};

use oxnote_core::{BlockId, TextContent, TextItem};
use yrs::types::Delta;
use yrs::types::text::TextEvent;
use yrs::updates::decoder::Decode;
use yrs::{Any, Observable, Out, ReadTxn, Text, Transact, TransactionMut, Update};

use super::writer::{ChangedText, item_len, items_len};
use super::{Chunk, Saved, TEXT, TextDoc, TextDocs, assemble, flatten, new_doc, new_version, random_client};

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
        let complete = TextDoc::load(complete, 0, new_doc(random_client()))?;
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
enum Step {
  Keep(usize),
  Remove(usize),
  /// With its attributes `s` and `p`.
  Insert(String, Option<String>, Option<String>),
}

/// `None` if more than characters changed: attributes of text that was there already.
fn steps(event: &TextEvent, txn: &TransactionMut) -> Option<Vec<Step>> {
  let step = |d: &Delta| match d {
    Delta::Retain(n, None) => Some(Step::Keep(*n as usize)),
    Delta::Deleted(n) => Some(Step::Remove(*n as usize)),
    Delta::Inserted(Out::Any(Any::String(s)), attributes) => {
      let attr = |k: &str| match attributes.as_ref()?.get(k)? {
        Any::String(v) => Some(v.to_string()),
        _ => None,
      };
      Some(Step::Insert(s.to_string(), attr("s"), attr("p")))
    }
    _ => None,
  };
  event.delta(txn).iter().map(step).collect()
}

/// What `steps` make of `old`, which gives a text of `len` bytes; `None` if that cannot be said without reading it all.
fn changed_parts(old: &[TextItem], steps: &[Step], len: usize) -> Option<ChangedText> {
  let mut out = Vec::new();
  let mut total = 0;
  // `at`: bytes before the step; `item` starts at `start`
  let (mut at, mut item, mut start) = (0, 0, 0);
  let mut steps = steps.iter().peekable();
  while let Some(step) = steps.peek() {
    if let Step::Keep(n) = step {
      at += n;
      steps.next();
      continue;
    }
    while let Some(size) = old.get(item).map(item_len)
      && start + size <= at
    {
      total += size;
      start += size;
      item += 1;
    }
    // paragraphs `first..item`, up to `end`: the one the change starts in, to the one that what is kept goes on in
    let (first, mut end) = (item, start);
    let mut cuts = Vec::new();
    while let Some(step) = steps.next_if(|s| !matches!(s, Step::Keep(n) if at + n >= end)) {
      match step {
        Step::Keep(n) => at += n,
        Step::Remove(n) => {
          cuts.push((at, *n, None));
          at += n;
        }
        Step::Insert(text, s, p) => cuts.push((at, 0, Some((text.as_str(), s.as_deref(), p.as_deref())))),
      }
      while end <= at
        && let Some(size) = old.get(item).map(item_len)
      {
        end += size;
        item += 1;
      }
    }
    let chunks = flatten(old.get(first..item)?)?;
    let mut stretches = Vec::new();
    let mut from = start;
    for (cut, removed, inserted) in cuts {
      stretches.extend(slice(&chunks, from - start..cut - start)?);
      stretches.extend(inserted);
      from = cut + removed;
    }
    stretches.extend(slice(&chunks, from - start..end - start)?);
    let new = assemble(stretches.into_iter()).items;
    total += items_len(&new);
    out.push((first..item, new));
    start = end;
  }
  total += items_len(old.get(item..)?);
  (total == len).then_some(out)
}

/// Text with its attributes `s` and `p`.
type Stretch<'a> = (&'a str, Option<&'a str>, Option<&'a str>);

/// Bytes `range` of the text of `chunks`; `None` if that cuts through a character.
fn slice(chunks: &[Chunk], range: Range<usize>) -> Option<Vec<Stretch<'_>>> {
  let mut out = Vec::new();
  let mut start = 0;
  for c in chunks {
    let (from, to) = (range.start.max(start), range.end.min(start + c.text.len()));
    if from < to {
      let text = c.text.get(from - start..to - start)?;
      let value = Some(c.value.as_str());
      out.push(if c.key == "s" {
        (text, value, None)
      } else {
        (text, None, value)
      });
    }
    start += c.text.len();
  }
  Some(out)
}

impl TextDoc {
  /// Bytes of the text.
  fn len(&self) -> usize {
    self.doc.get_or_insert_text(TEXT).len(&self.doc.transact()) as usize
  }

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
      if let Some(before) = Self::load(journal.saved.clone(), self.generation, new_doc(random_client())) {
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
    let whole = |doc: &Self| Some(Reading::All(doc.content()));
    for update in updates {
      let watched =
        updates.len() == 1 && self.as_read && !journal.is_missing() && items_len(&content.items) == self.len();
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
            let before = Self::load(journal.saved.clone(), self.generation, new_doc(random_client()));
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
      let parts = only.and_then(|steps| changed_parts(&content.items, &steps, self.len()));
      reading = parts.map(Reading::Parts).or_else(|| whole(self));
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
