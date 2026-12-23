//! The live second document that makes repeated edits of one text cheap (M19-8).

use std::ops::Range;
use std::sync::Arc;

use oxnote_core::{BlockContent, BlockId, TextContent, TextItem};
use yrs::updates::decoder::Decode;
use yrs::{Doc, GetString, ReadTxn, StateVector, Transact, Update};

use super::{
  Saved, TEXT, TextDoc, TextDocs, changed_ranges, edit, flatten, mergeable, new_doc, new_version, random_client,
  read_back, string, text_len,
};
use crate::state::BlockState;

/// A second live document of the text block edited last, with the client id that typed text gets, so that an edit takes
/// the time of what it changes and not of all the text: the store's own document has to stay as the log has it until
/// the edit is written. [`crate::state::State`] keeps one, until another block is edited or the page leaves memory.
pub(crate) struct TextWriter {
  block: BlockId,
  client: u64,
  doc: Doc,
  /// [`TextDoc::version`] of the document that `doc` was taken from or kept in step with.
  version: u64,
  /// That document and the text as it gives it back, if the store has none yet: the block's first update creates it.
  base: Option<(Arc<TextDoc>, TextContent)>,
  edit: Option<PendingEdit>,
  /// As [`LONG_TEXT`] counts: what freeing it costs.
  size: usize,
}

/// What a [`TextWriter`] did that the store has not applied yet.
struct PendingEdit {
  update: Vec<u8>,
  /// The block it was worked out from.
  of: Arc<BlockState>,
  changed: ChangedText,
}

/// Paragraphs, and what comes in their place.
pub(super) type ChangedText = Vec<(Range<usize>, Vec<TextItem>)>;

impl TextWriter {
  /// For text block `block` of `docs`, now `old`; `None` if it cannot merge.
  pub(super) fn new(docs: &TextDocs, block: BlockId, old: &TextContent, client: u64) -> Option<Self> {
    let (stored, base) = match docs.docs.get(&block) {
      Some(d) => (Arc::clone(d), None),
      None => {
        let generation = docs.generations.get(&block).copied().unwrap_or(0);
        let doc = Arc::new(TextDoc::base(block, generation, old)?);
        let content = doc.content();
        (Arc::clone(&doc), Some((doc, content)))
      }
    };
    let doc = TextDoc::load(stored.saved(), stored.generation, new_doc(client))?.doc;
    if base.is_none() && doc.get_or_insert_text(TEXT).get_string(&doc.transact()) != string(&flatten(&old.items)?) {
      // the document and `old` disagree (should not happen): replace as a whole
      return None;
    }
    Some(Self {
      block,
      client,
      doc,
      version: stored.version,
      base,
      edit: None,
      size: size(&old.items),
    })
  }

  /// Whether this still is what [`TextWriter::new`] would make.
  fn fits(&self, docs: &TextDocs, block: BlockId, client: u64) -> bool {
    let same = |d: &Arc<TextDoc>| d.version == self.version && !d.is_missing_updates();
    (self.block, self.client) == (block, client) && self.edit.is_none() && docs.docs.get(&block).is_some_and(same)
  }

  /// Changes the text from `old` to `new`; the update with what that did, `None` if nothing or if `new` cannot merge.
  pub(super) fn write(&mut self, old: &TextContent, new: &TextContent) -> Option<(Vec<u8>, ChangedText)> {
    let mut parts = Vec::new();
    let (mut at, mut seen) = (0, 0);
    for (from, to) in changed_ranges(&old.items, &new.items) {
      at += items_len(old.items.get(seen..from.start)?);
      let chunks = flatten(old.items.get(from.clone())?)?;
      let len = text_len(&chunks);
      let to = flatten(new.items.get(to)?)?;
      self.size += to.len();
      parts.push((at, from.clone(), chunks, to));
      at += len;
      seen = from.end;
    }
    let text = self.doc.get_or_insert_text(TEXT);
    let mut txn = self.doc.transact_mut();
    let mut any = false;
    // from the end, where nothing moves what is still to be changed
    for (at, _, from, to) in parts.iter().rev() {
      any |= edit(&text, &mut txn, *at, from, to);
    }
    // only what this edit did: a diff would repeat every deletion the block has seen
    any.then(|| {
      let changed = parts.iter().map(|(_, range, _, to)| (range.clone(), read_back(to)));
      (txn.encode_update_v1(), changed.collect())
    })
  }
}

impl Drop for TextWriter {
  /// Frees a long one on another thread: the next key in some text can be what drops it.
  fn drop(&mut self) {
    let documents = (std::mem::replace(&mut self.doc, new_doc(0)), self.base.take());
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

  /// Makes the writer for the next edit of a long text ahead, on another thread.
  #[cfg(not(target_arch = "wasm32"))]
  pub(crate) fn prepare(&mut self, docs: &TextDocs, block: &Arc<BlockState>, client: u64) {
    let id = block.block.id;
    let there = match self {
      WriterSlot::Empty => false,
      WriterSlot::Making(of, _) => Arc::ptr_eq(of, block),
      WriterSlot::Ready(w) => w.fits(docs, id, client),
    };
    let BlockContent::Text(text) = &block.block.content else {
      return;
    };
    if there || !mergeable(text) || size(&text.items) < LONG_TEXT {
      return;
    }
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

/// Bytes of a paragraph in a document.
pub(super) fn item_len(item: &TextItem) -> usize {
  match item {
    TextItem::Paragraph(p) => p.runs.iter().map(|r| r.text.len()).sum::<usize>() + 1,
    _ => 0,
  }
}

pub(super) fn items_len(items: &[TextItem]) -> usize {
  items.iter().map(item_len).sum()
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
    let (update, changed) = writer.write(old, new)?;
    writer.edit = Some(PendingEdit {
      update: update.clone(),
      of: Arc::clone(block),
      changed,
    });
    Some(update)
  }

  /// [`TextDocs::apply`] of the update that `writer` just worked out from `block`: it is known to apply, and what it
  /// changed to be all that changed. False, with nothing done, if `update` is another one or either changed since.
  pub(crate) fn apply_own(&mut self, writer: &mut WriterSlot, block: &mut Arc<BlockState>, update: &[u8]) -> bool {
    let WriterSlot::Ready(w) = writer else { return false };
    let fits = match self.docs.get(&w.block) {
      Some(d) => w.base.is_none() && d.version == w.version && d.as_read && !d.is_missing_updates(),
      None => w.base.is_some(),
    };
    let own = |e: &mut PendingEdit| fits && e.update == update && Arc::ptr_eq(&e.of, block);
    let Some(PendingEdit { of, changed, .. }) = w.edit.take_if(own) else {
      return false;
    };
    drop(of);
    let BlockContent::Text(text) = &mut Arc::make_mut(block).block.content else {
      return false;
    };
    let first = w.base.is_some();
    if let Some((base, as_read)) = w.base.take() {
      self.generations.entry(w.block).or_insert(base.generation);
      self.docs.insert(w.block, base);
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
        journal.push(update, false);
      }
      doc.journal.take_if(|j| j.is_long());
    } else {
      // Should not happen. The writer's document has all of it, this one maybe a part.
      let state = w.doc.transact().encode_state_as_update_v1(&StateVector::default());
      let whole = Saved {
        state,
        updates: Vec::new(),
      };
      if let Some(whole) = TextDoc::load(whole, doc.generation, new_doc(random_client())) {
        *doc = whole;
      }
    }
    doc.version = new_version();
    w.version = doc.version;
    for (range, items) in changed.into_iter().rev() {
      text.items.splice(range, items);
    }
    true
  }
}

#[cfg(test)]
pub(super) mod tests;
