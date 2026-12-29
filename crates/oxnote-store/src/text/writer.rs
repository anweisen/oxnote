//! The live second document that makes repeated edits of one text cheap (M19-8).

use std::borrow::Cow;
use std::sync::Arc;

use oxnote_core::{BlockContent, BlockId, NodeId, TextContent, TextItem};
use yrs::types::Delta;
use yrs::updates::decoder::Decode;
use yrs::{Any, ClientID, Doc, ReadTxn, StateVector, Text, Transact, Update};

use super::diff;
use super::marked::{self, Piece};
use super::{
  ChangedText, Saved, TEXT, TextDoc, TextDocs, changed_ranges, clock, id_of, mergeable, new_doc, new_version,
  put_pieces, random_client, read, unique_ids,
};
use crate::state::BlockState;

/// A second live document of the text block edited last, with the client id that typed text gets, so that an edit takes
/// the time of what it changes and not of all the text: the store's own document has to stay as the log has it until
/// the edit is written. [`crate::state::State`] keeps one, until another block is edited or the page leaves memory.
pub(crate) struct TextWriter {
  block: BlockId,
  client: u64,
  /// How many numbers `client` has used in `doc`.
  clock: u32,
  doc: Doc,
  /// [`TextDoc::version`] of the document that `doc` was taken from or kept in step with.
  version: u64,
  /// That document, if the store has none yet: the block's first update creates it.
  base: Option<Arc<TextDoc>>,
  /// Its text, if the block shows another one: as it was imported.
  as_read: Option<TextContent>,
  edit: Option<PendingEdit>,
  tail: NodeId,
  /// Bytes of the text in `doc`.
  len: usize,
  /// The paragraphs as they are in `doc`.
  pieces: Vec<Piece>,
  /// Their text there, where that is not what [`marked::encode`] gives.
  others: Vec<Option<Box<str>>>,
  /// As [`LONG_TEXT`] counts: what freeing it costs.
  size: usize,
}

/// What a [`TextWriter`] did.
pub(super) struct Edited {
  pub(super) update: Vec<u8>,
  changed: ChangedText,
}

/// The same, while the store has not applied it yet.
struct PendingEdit {
  edited: Edited,
  /// The block it was worked out from.
  of: Arc<BlockState>,
}

/// `raw`, a paragraph as it is in a document, if [`marked::encode`] gives another text for it.
fn other(raw: &str, piece: &Piece, item: &TextItem) -> Option<Box<str>> {
  let mut plain = String::new();
  if let TextItem::Paragraph(p) = item {
    marked::encode(p, piece.id, &mut plain);
  }
  (plain != raw).then(|| raw.into())
}

/// Takes what a text begins with that no paragraph shows out of the first one, so that a new one can come before it.
fn take_lead(raw: &mut Option<Box<str>>, piece: &mut Piece, item: &TextItem, tail: NodeId) -> String {
  let mut lead = raw.as_deref().unwrap_or_default().to_string();
  let rest = lead.split_off(marked::lead(&lead, tail));
  if !lead.is_empty() {
    piece.len -= lead.len() as u32;
    *raw = other(&rest, piece, item);
  }
  lead
}

/// The [`TextWriter::others`] of all paragraphs.
fn others(raw: &str, pieces: &[Piece], items: &[TextItem]) -> Option<Vec<Option<Box<str>>>> {
  let mut at = 0;
  let one = |(piece, item): (&Piece, &TextItem)| {
    let from = at;
    at += piece.len as usize;
    Some(other(raw.get(from..at)?, piece, item))
  };
  pieces.iter().zip(items).map(one).collect()
}

fn len(pieces: &[Piece]) -> usize {
  pieces.iter().map(|p| p.len as usize).sum()
}

impl TextWriter {
  /// For text block `block` of `docs`, now `old`; `None` if it cannot merge.
  pub(super) fn new(docs: &TextDocs, block: BlockId, old: &TextContent, client: u64) -> Option<Self> {
    let (stored, base) = match docs.docs.get(&block) {
      Some(d) => (Arc::clone(d), None),
      None => {
        let id = docs.id(block).unwrap_or_default();
        let doc = Arc::new(TextDoc::base(block, id, old)?);
        (Arc::clone(&doc), Some(doc))
      }
    };
    #[cfg(test)]
    super::tests::count(|c| c.flattened += old.items.len());
    let loaded = TextDoc::load(stored.saved(), stored.tail, new_doc(client))?;
    let raw = loaded.raw();
    if !loaded.is_plain(&raw) {
      return None;
    }
    let mut as_read = base.as_ref().map(|_| read(&raw, stored.tail).0);
    let old = as_read.as_ref().unwrap_or(old);
    let pieces = marked::pieces(&raw, stored.tail);
    let mut others_of = others(&raw, &pieces, &old.items)?;
    let same_ids = || {
      let ids = pieces.iter().map(|p| p.id);
      match marked::shown_ids(ids.clone()) {
        Some(shown) => shown.into_iter().map(Some).eq(old.items.iter().map(id_of)),
        None => ids.map(Some).eq(old.items.iter().map(id_of)),
      }
    };
    let same_text =
      || others_of.iter().all(Option::is_none) || marked::same_items(&read(&raw, stored.tail).0.items, &old.items);
    let mut size = size(&old.items);
    if pieces.len() != old.items.len() || !same_ids() || !same_text() {
      let held = read(&raw, stored.tail).0;
      others_of = others(&raw, &pieces, &held.items)?;
      size = self::size(&held.items);
      as_read = Some(held);
    }
    Some(Self {
      block,
      client,
      clock: clock(&loaded.doc, client),
      doc: loaded.doc,
      version: stored.version,
      base,
      as_read,
      edit: None,
      tail: stored.tail,
      len: raw.len(),
      pieces,
      others: others_of,
      size,
    })
  }

  /// Whether this still is what [`TextWriter::new`] would make.
  fn fits(&self, docs: &TextDocs, block: BlockId, client: u64) -> bool {
    let same = |d: &Arc<TextDoc>| d.version == self.version;
    (self.block, self.client) == (block, client) && self.edit.is_none() && docs.docs.get(&block).is_some_and(same)
  }

  /// Changes the text from `shown` to `typed`; `None` if they are the same or if `typed` cannot merge. If they only say the
  /// same in other words, the update changes nothing: the block is not to be replaced as a whole for that.
  pub(super) fn write(&mut self, shown: &TextContent, typed: &TextContent) -> Option<Edited> {
    if !mergeable(typed) {
      return None;
    }
    let (old, new) = match &self.as_read {
      Some(held) => (held, unique_ids(&typed.items)),
      None => (shown, Cow::Borrowed(&*typed.items)),
    };
    let mut budget = diff::Budget::new();
    let mut edits = Vec::new();
    let mut changed = ChangedText::new();
    let (mut pieces, mut others) = (Vec::new(), Vec::new());
    let (mut at, mut seen) = (0, 0);
    for (mut from, mut to) in changed_ranges(&old.items, &new) {
      #[cfg(test)]
      super::tests::count(|c| c.flattened += from.len() + to.len());
      let fence = self.pieces.get(from.end).is_some_and(|p| !p.started);
      let before = from.start.checked_sub(1).filter(|_| fence && to.is_empty());
      if before.and_then(|i| self.pieces.get(i)).is_some_and(|p| !p.closed) {
        // what follows would go on in the paragraph before, which gets a fence then
        (from.start, to.start) = (from.start - 1, to.start - 1);
      }
      at += len(self.pieces.get(seen..from.start)?);
      seen = from.end;
      let mut raw = String::new();
      if from == (0..0) {
        let first = self
          .others
          .first_mut()
          .zip(self.pieces.first_mut())
          .zip(old.items.first());
        raw = match first {
          Some(((raw, piece), item)) => take_lead(raw, piece, item, self.tail),
          None => super::raw(&self.doc),
        };
      }
      let here = self.pieces.get(from.clone())?;
      let items = old.items.get(from.clone())?;
      for ((piece, other), item) in here.iter().zip(self.others.get(from.clone())?).zip(items) {
        match (other, item) {
          (Some(other), _) => raw.push_str(other),
          (None, TextItem::Paragraph(p)) => marked::encode(p, piece.id, &mut raw),
          _ => return None,
        }
      }
      let new = new.get(to)?;
      let paired = items.first().zip(new.first()).filter(|(a, b)| id_of(a) == id_of(b));
      let first = paired.and(here.first()).map(|p| p.id);
      let change = marked::change(&raw, first, new, self.tail, fence, &mut budget)?;
      let start = at;
      at += raw.len();
      if change.edits.is_empty() {
        continue;
      }
      edits.extend(change.edits.into_iter().map(|e| marked::Edit { at: e.at + start, ..e }));
      let mut part = 0;
      let mut other = |(piece, item): (&Piece, &TextItem)| {
        let raw = change.raw.get(part..part + piece.len as usize).unwrap_or_default();
        part += raw.len();
        other(raw, piece, item)
      };
      others.push((
        from.clone(),
        change
          .pieces
          .iter()
          .zip(&change.items)
          .map(&mut other)
          .collect::<Vec<_>>(),
      ));
      pieces.push((from.clone(), change.pieces));
      self.size += size(&change.items);
      changed.push((from, change.items));
    }
    if edits.is_empty() && shown == typed {
      return None;
    }
    let changed = put_pieces(&old.items, &mut self.pieces, pieces, changed);
    for (range, others) in others.into_iter().rev() {
      self.others.splice(range, others);
    }
    #[cfg(test)]
    super::tests::count(|c| c.ranges += edits.len());
    let text = self.doc.get_or_insert_text(TEXT);
    let mut txn = self.doc.transact_mut();
    text.apply_delta(&mut txn, delta(edits));
    self.len = text.len(&txn) as usize;
    // only what this edit did: a diff would repeat every deletion the block has seen
    let update = txn.encode_update_v1();
    let new = txn.insert_set().get(&ClientID::new(self.client));
    if let Some(last) = new.and_then(|ids| ids.ranges().map(|r| r.end).max()) {
      self.clock = last;
    }
    drop(txn);
    debug_assert_eq!(self.clock, clock(&self.doc, self.client));
    debug_assert_eq!(self.pieces, marked::pieces(&super::raw(&self.doc), self.tail));
    Some(Edited { update, changed })
  }
}

/// All edits in one go through the text: Yrs looks for the place of a single one from the start.
fn delta(edits: Vec<marked::Edit>) -> impl Iterator<Item = Delta<Any>> {
  let mut seen = 0;
  edits.into_iter().flat_map(move |e| {
    let kept = e.at - seen;
    seen = e.at + e.remove;
    let keep = (kept > 0).then_some(Delta::Retain(kept as u32, None));
    let insert = (!e.insert.is_empty()).then(|| Delta::Inserted(e.insert.into(), None));
    let remove = (e.remove > 0).then_some(Delta::Deleted(e.remove as u32));
    [keep, insert, remove].into_iter().flatten()
  })
}

impl Drop for TextWriter {
  /// Frees a long one on another thread: the next key in some text can be what drops it.
  fn drop(&mut self) {
    let documents = (
      std::mem::replace(&mut self.doc, new_doc(0)),
      self.base.take(),
      self.as_read.take(),
    );
    let free = move || {
      #[cfg(test)]
      crate::text::tests::count(|c| c.freed += 1);
      drop(documents);
    };
    if self.size < LONG_TEXT {
      free();
    } else {
      // where no thread starts, as on the web, `free` is dropped here with all it holds
      let _ = std::thread::Builder::new().name("text-writer".into()).spawn(free);
    }
  }
}

/// The one [`TextWriter`] of a state.
#[derive(Default)]
pub(crate) enum WriterSlot {
  #[default]
  Empty,
  /// Being made on another thread for the block as it was then.
  #[cfg(not(target_arch = "wasm32"))]
  Making(Arc<BlockState>, std::thread::JoinHandle<Option<TextWriter>>),
  Ready(Box<TextWriter>),
}

/// Runs and paragraphs from which on making a [`TextWriter`] takes longer (about a millisecond) than is worth waiting
/// for.
const LONG_TEXT: usize = 500;

impl WriterSlot {
  /// Whether `update` is what [`TextDocs::update_with`] made last.
  pub(crate) fn made(&self, update: &[u8]) -> bool {
    matches!(self, WriterSlot::Ready(w) if w.edit.as_ref().is_some_and(|e| e.edited.update == update))
  }

  /// Drops what is kept for the blocks that `gone` names.
  pub(crate) fn forget(&mut self, gone: impl Fn(&BlockId) -> bool) {
    let block = match self {
      WriterSlot::Empty => return,
      #[cfg(not(target_arch = "wasm32"))]
      WriterSlot::Making(of, _) => of.block.id,
      WriterSlot::Ready(w) => w.block,
    };
    if gone(&block) {
      *self = WriterSlot::Empty;
    }
  }

  /// The client that goes on with `block`, if its text is just what that wrote. Looking that up in the document takes
  /// longer.
  pub(crate) fn client(&self, docs: &TextDocs, block: BlockId) -> Option<u64> {
    match self {
      WriterSlot::Ready(w) => w.fits(docs, block, w.client).then_some(w.client),
      _ => None,
    }
  }

  /// How many numbers the client of the last edit has used with it.
  pub(crate) fn clock(&self) -> u32 {
    match self {
      WriterSlot::Ready(w) => w.clock,
      _ => 0,
    }
  }

  /// Whether [`WriterSlot::prepare`] is worth it for `block`: a long text whose writer is not there or on its way. Asked
  /// with every key, so before anything is worked out for it.
  #[cfg(not(target_arch = "wasm32"))]
  pub(crate) fn is_due(&self, docs: &TextDocs, block: &Arc<BlockState>) -> bool {
    let there = match self {
      WriterSlot::Making(of, _) => Arc::ptr_eq(of, block),
      _ => self.client(docs, block.block.id).is_some(),
    };
    match &block.block.content {
      BlockContent::Text(text) => !there && mergeable(text) && size(&text.items) >= LONG_TEXT,
      _ => false,
    }
  }

  /// Makes the writer for the next edit of a long text ahead, on another thread.
  #[cfg(not(target_arch = "wasm32"))]
  pub(crate) fn prepare(&mut self, docs: &TextDocs, block: &Arc<BlockState>, client: u64) {
    let id = block.block.id;
    let mut old = std::mem::take(self);
    let (docs, of) = (docs.only(id), Arc::clone(block));
    let make = move || {
      // before the new one is made: only one is in memory, and this thread can free it itself
      if let WriterSlot::Ready(w) = &mut old {
        w.size = 0;
      }
      drop(old);
      match &of.block.content {
        BlockContent::Text(text) => TextWriter::new(&docs, id, text, client),
        _ => None,
      }
    };
    if let Ok(thread) = std::thread::Builder::new().name("text-writer".into()).spawn(make) {
      *self = WriterSlot::Making(Arc::clone(block), thread);
    }
  }

  /// The writer for `block`, whose text is `old`.
  fn ready(
    &mut self,
    docs: &TextDocs,
    block: &Arc<BlockState>,
    old: &TextContent,
    client: u64,
  ) -> Option<&mut TextWriter> {
    let id = block.block.id;
    // one that does not fit goes before another is made
    let made = match std::mem::take(self) {
      WriterSlot::Ready(w) if w.fits(docs, id, client) => Some(w),
      #[cfg(not(target_arch = "wasm32"))]
      WriterSlot::Making(of, thread) if Arc::ptr_eq(&of, block) => {
        let w = thread.join().ok().flatten();
        w.filter(|w| w.client == client && (w.base.is_some() || w.fits(docs, id, client)))
          .map(Box::new)
      }
      _ => None,
    };
    let writer = match made {
      Some(w) => w,
      None => Box::new(TextWriter::new(docs, id, old, client)?),
    };
    *self = WriterSlot::Ready(writer);
    match self {
      WriterSlot::Ready(w) => Some(w),
      _ => None,
    }
  }
}

impl std::fmt::Debug for WriterSlot {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str("WriterSlot")
  }
}

/// Runs and paragraphs of `items`.
fn size(items: &[TextItem]) -> usize {
  let size = |i: &TextItem| match i {
    TextItem::Paragraph(p) => p.runs.len() + 1,
    _ => 0,
  };
  items.iter().map(size).sum()
}

impl TextDocs {
  /// [`TextDocs::update`] of a stored block. `writer` goes on from the block's last edit if it can, and is left ready
  /// for [`TextDocs::apply_own`].
  pub(crate) fn update_with(
    &self,
    writer: &mut WriterSlot,
    block: &Arc<BlockState>,
    new: &TextContent,
    client: u64,
  ) -> Option<Vec<u8>> {
    let BlockContent::Text(old) = &block.block.content else {
      return None;
    };
    let writer = writer.ready(self, block, old, client)?;
    let edited = writer.write(old, new)?;
    let update = edited.update.clone();
    writer.edit = Some(PendingEdit {
      edited,
      of: Arc::clone(block),
    });
    Some(update)
  }

  /// [`TextDocs::apply`] of the update that `writer` just worked out from `block`: it is known to apply, and what it
  /// changed to be all that changed. False, with nothing done, if `update` is another one or either changed since.
  pub(crate) fn apply_own(&mut self, writer: &mut WriterSlot, block: &mut Arc<BlockState>, update: &[u8]) -> bool {
    let WriterSlot::Ready(w) = writer else { return false };
    // nothing waits for it: what builds on it came later, and changed the version
    let fits = match self.docs.get(&w.block) {
      Some(d) => w.base.is_none() && d.version == w.version && d.as_read,
      None => w.base.is_some(),
    };
    let own = |e: &mut PendingEdit| fits && e.edited.update == update && Arc::ptr_eq(&e.of, block);
    let Some(PendingEdit { edited, of }) = w.edit.take_if(own) else {
      return false;
    };
    drop(of);
    let BlockContent::Text(text) = &mut Arc::make_mut(block).block.content else {
      return false;
    };
    let first = w.base.is_some();
    if let Some(base) = w.base.take() {
      self.docs.insert(w.block, base);
    }
    if let Some(as_read) = w.as_read.take() {
      *text = as_read;
    }
    let Some(doc) = self.docs.get_mut(&w.block) else {
      return false;
    };
    // a copy always comes with a journal
    let kept = doc.journal.is_some();
    let doc = Arc::make_mut(doc);
    doc.journal.take_if(|_| !kept);
    doc.as_read |= first;
    let applied = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
      let update = Update::decode_v1(update).ok()?;
      doc.doc.transact_mut().apply_update(update).ok()
    }));
    if matches!(applied, Ok(Some(()))) {
      // a new one is made when an update from the logs needs it
      if let Some(journal) = &mut doc.journal {
        journal.push(update.to_vec());
      }
      doc.journal.take_if(|j| j.is_long());
    } else {
      // Should not happen. The writer's document has all of it, this one maybe a part.
      let state = w.doc.transact().encode_state_as_update_v1(&StateVector::default());
      let whole = Saved {
        state,
        updates: Vec::new(),
      };
      if let Some(whole) = TextDoc::load(whole, doc.tail, new_doc(random_client())) {
        doc.doc = whole.doc;
        doc.journal = whole.journal;
      }
    }
    doc.pieces = Some(w.pieces.clone());
    doc.version = new_version();
    w.version = doc.version;
    for (range, items) in edited.changed.into_iter().rev() {
      text.items.splice(range, items);
    }
    true
  }
}

#[cfg(test)]
pub(super) mod tests;
