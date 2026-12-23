//! Per-character merging of text blocks with Yrs (M6, `docs/research/text-crdt.md`).
//!
//! A text block whose items are all paragraphs gets a Yrs document once the first `text_update` reaches it. Its
//! base content is written from the block's content by one fixed client id, so every device builds the identical base
//! and the updates of all devices apply on top of it. The text is one plain string with styles and paragraph fields as
//! marks inside it (`text/marked.rs`).
//!
//! Replacing a block's content as a whole (`update_block` with content, re-creating the block) starts a new text with
//! an id of its own: updates made for the old one do not apply (last writer wins for whole-content changes). Blocks
//! with tables, images, ink or files inside the text stay last-writer-wins.
#![cfg_attr(
  not(test),
  deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)
)]

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use oxnote_core::{BlockContent, BlockId, NodeId, TextContent, TextItem};
use serde::{Deserialize, Serialize};
use yrs::updates::decoder::Decode;
use yrs::{ClientID, Doc, GetString, Options, ReadTxn, StateVector, Text, Transact, Update, WriteTxn};

use crate::state::BlockState;

mod marked;
mod reading;
mod waiting;
mod writer;

#[cfg(feature = "fuzzing")]
pub use marked::fuzz_marked_text;

use marked::Piece;
use reading::Journal;
use waiting::{Incoming, Waiting};
use writer::TextWriter;
pub(crate) use writer::WriterSlot;

const TEXT: &str = "t";

/// Which text a block has: random, made whenever its content is written as a whole, and in the log with it. An update
/// names the text it was made for and applies to no other: the numbers of its characters mean others there, or none.
pub type TextId = u64;

/// The text `id` of `block`. One string in the log, shorter than the block's id alone would be: there is one with each
/// key typed, and the time to open or refresh goes with the length of the logs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextRef {
  pub block: BlockId,
  pub id: TextId,
}

impl Serialize for TextRef {
  fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
    let mut bytes = [0; 24];
    let (block, id) = bytes.split_at_mut(16);
    block.copy_from_slice(self.block.0.as_bytes());
    id.copy_from_slice(&self.id.to_le_bytes());
    s.serialize_str(&crate::points::base64(&bytes))
  }
}

impl<'de> Deserialize<'de> for TextRef {
  fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
    let bytes = crate::points::bytes64::deserialize(d)?;
    let (Some((block, id)), 24) = (bytes.split_first_chunk(), bytes.len()) else {
      return Err(serde::de::Error::custom("a text is named by 24 bytes"));
    };
    let mut le = [0; 8];
    le.copy_from_slice(id);
    Ok(Self {
      block: BlockId(uuid::Uuid::from_bytes(*block)),
      id: u64::from_le_bytes(le),
    })
  }
}

/// Whether a block's content can merge per character.
pub fn mergeable(content: &TextContent) -> bool {
  content.items.iter().all(|i| matches!(i, TextItem::Paragraph(_)))
}

/// `content` with another id for each paragraph that repeats one, the id that its document shows; `None` if none does.
/// With the repeated ones a block would change with its first update, and undo leaves alone what is not as it left it.
pub(crate) fn with_unique_ids(content: &BlockContent) -> Option<BlockContent> {
  let BlockContent::Text(text) = content else {
    return None;
  };
  if !mergeable(text) {
    return None;
  }
  match unique_ids(&text.items) {
    Cow::Owned(items) => Some(BlockContent::Text(TextContent { items })),
    Cow::Borrowed(_) => None,
  }
}

/// Paragraphs, and what comes in their place.
type ChangedText = Vec<(Range<usize>, Vec<TextItem>)>;

/// The whole text of a document whose raw text is `raw`, and where its paragraphs are there.
fn read(raw: &str, tail: NodeId) -> (TextContent, Vec<Piece>) {
  #[cfg(test)]
  tests::count(|c| c.read += 1);
  let (pieces, mut items) = marked::read(raw, tail);
  if let Some(shown) = marked::shown_ids(pieces.iter().map(|p| p.id)) {
    items.iter_mut().zip(shown).for_each(|(item, id)| set_id(item, id));
  }
  (TextContent { items }, pieces)
}

fn id_of(item: &TextItem) -> Option<NodeId> {
  match item {
    TextItem::Paragraph(p) => Some(p.id),
    _ => None,
  }
}

fn set_id(item: &mut TextItem, id: NodeId) {
  if let TextItem::Paragraph(p) = item {
    p.id = id;
  }
}

/// Puts `now`, the paragraphs that were read again, into `pieces`, and the ids to show into `changed`, which has their
/// content. Where one with a repeated id comes or goes, others can get another id: they are added to `changed`.
fn put_pieces(
  old: &[TextItem],
  pieces: &mut Vec<Piece>,
  now: Vec<(Range<usize>, Vec<Piece>)>,
  changed: ChangedText,
) -> ChangedText {
  let ids = |p: &[Piece]| p.iter().map(|p| p.id).collect::<Vec<_>>();
  let same = |(range, new): &(Range<usize>, Vec<Piece>)| pieces.get(range.clone()).is_some_and(|o| ids(o) == ids(new));
  let same_ids = now.iter().all(same);
  for (range, new) in now.into_iter().rev() {
    pieces.splice(range, new);
  }
  if same_ids {
    let mut changed = changed;
    for (range, items) in &mut changed {
      let shown = old.get(range.clone()).unwrap_or_default().iter().filter_map(id_of);
      items.iter_mut().zip(shown).for_each(|(item, id)| set_id(item, id));
    }
    return changed;
  }
  put_ids(old, pieces, changed)
}

/// [`put_pieces`] with `pieces` as they are now, whatever ids there were.
fn put_ids(old: &[TextItem], pieces: &[Piece], changed: ChangedText) -> ChangedText {
  let ids = || pieces.iter().map(|p| p.id);
  let shown = marked::shown_ids(ids()).unwrap_or_else(|| ids().collect());
  let mut shown = shown.into_iter();
  let mut out = ChangedText::new();
  let mut at = 0;
  for (range, mut items) in changed.into_iter().chain([(old.len()..old.len(), Vec::new())]) {
    for (i, item) in (at..range.start).zip(old.get(at..range.start).unwrap_or_default()) {
      if let Some(id) = shown.next()
        && id_of(item) != Some(id)
      {
        let mut item = item.clone();
        set_id(&mut item, id);
        out.push((i..i + 1, vec![item]));
      }
    }
    items.iter_mut().zip(&mut shown).for_each(|(item, id)| set_id(item, id));
    at = range.end;
    if !(range.is_empty() && items.is_empty()) {
      out.push((range, items));
    }
  }
  out
}

/// `items`, in which no two have the same id.
fn unique_ids(items: &[TextItem]) -> Cow<'_, [TextItem]> {
  let Some(shown) = marked::shown_ids(items.iter().filter_map(id_of)) else {
    return items.into();
  };
  let mut items = items.to_vec();
  items.iter_mut().zip(shown).for_each(|(item, id)| set_id(item, id));
  items.into()
}

/// The longest ascending run of the second numbers, which are all different; the first ones ascend.
fn ascending(pairs: &[(usize, usize)]) -> Vec<(usize, usize)> {
  // the pair that a run of each length ends with, the smallest there is
  let mut ends: Vec<usize> = Vec::new();
  let mut before: Vec<Option<usize>> = Vec::with_capacity(pairs.len());
  let to = |k: &usize| pairs.get(*k).map_or(0, |p| p.1);
  for (k, (_, j)) in pairs.iter().enumerate() {
    let len = ends.partition_point(|e| to(e) < *j);
    before.push(len.checked_sub(1).and_then(|n| ends.get(n).copied()));
    match ends.get_mut(len) {
      Some(e) => *e = k,
      None => ends.push(k),
    }
  }
  let mut out = Vec::with_capacity(ends.len());
  let mut at = ends.last().copied();
  while let Some(k) = at {
    out.extend(pairs.get(k));
    at = before.get(k).copied().flatten();
  }
  out.reverse();
  out
}

/// Where `old` and `new` differ, in order. A paragraph that is in both is compared with itself, together with those
/// that came or went behind it; most of a text can change, and still no more than that is looked at at once.
fn changed_ranges(old: &[TextItem], new: &[TextItem]) -> Vec<(Range<usize>, Range<usize>)> {
  let start = old.iter().zip(new).take_while(|(a, b)| a == b).count();
  let rest = old.len().min(new.len()) - start;
  let backward = old.iter().rev().zip(new.iter().rev()).take(rest);
  let same_end = backward.take_while(|(a, b)| a == b).count();
  let (old_end, new_end) = (old.len() - same_end, new.len() - same_end);
  let ids = |items: &[TextItem], range: Range<usize>| -> Vec<Option<NodeId>> {
    items.get(range).unwrap_or_default().iter().map(id_of).collect()
  };
  let (from, to) = (ids(old, start..old_end), ids(new, start..new_end));
  let pairs = if from == to {
    (start..old_end).map(|i| (i, i)).collect()
  } else {
    let places: HashMap<NodeId, usize> = to.iter().zip(start..).filter_map(|(id, j)| Some(((*id)?, j))).collect();
    let pair = |(id, i): (&Option<NodeId>, usize)| Some((i, *places.get(&(*id)?)?));
    ascending(&from.iter().zip(start..).filter_map(pair).collect::<Vec<_>>())
  };
  let mut out = Vec::new();
  let (mut o, mut n) = (start, start);
  for (i, j) in pairs.into_iter().chain([(old_end, new_end)]) {
    if o < i || n < j {
      out.push((o..i, n..j));
    }
    let same = i < old_end && old.get(i) == new.get(j);
    (o, n) = (i + usize::from(same), j + usize::from(same));
  }
  out
}

/// Client id of the base of each document. Never a [`random_client`] (which has bit 52 set), and one byte in each Yrs
/// origin that names the base.
const BASE_CLIENT: u64 = 1;

/// Id of every paragraph without a start, the same on every device: what one typed into a paragraph that another deleted.
fn tail(block: BlockId, text: TextId) -> NodeId {
  let mut name = *b"tail\0\0\0\0\0\0\0\0";
  name[4..].copy_from_slice(&text.to_le_bytes());
  NodeId::derived(block.0, &name)
}

/// A client id for one writer. Never derived from the device id: two installations with one device id would give the
/// same ids to different characters, and Yrs drops what it takes for a repeat. Bit 52 is always set so it never
/// collides with [`BASE_CLIENT`].
pub(crate) fn random_client() -> u64 {
  (uuid::Uuid::new_v4().as_u64_pair().1 & ((1 << 52) - 1)) | (1 << 52)
}

/// How many numbers `client` has used in `doc`.
fn clock(doc: &Doc, client: u64) -> u32 {
  doc.transact().state_vector().get(&ClientID::new(client))
}

/// A number that no document had before.
fn new_version() -> u64 {
  static NEXT: AtomicU64 = AtomicU64::new(0);
  NEXT.fetch_add(1, Ordering::Relaxed)
}

/// An empty document that writes as `client`.
fn new_doc(client: u64) -> Doc {
  Doc::with_options(Options {
    // It drops marks that show nothing whenever an update is applied. Which ones depends on how the updates came, one
    // by one or as one saved document, and later updates build on them: the same log then gives different texts.
    cleanup_formatting: false,
    ..Options::with_client_id(ClientID::new(client))
  })
}

fn raw(doc: &Doc) -> String {
  doc.get_or_insert_text(TEXT).get_string(&doc.transact())
}

/// The text document of one block.
pub struct TextDoc {
  doc: Doc,
  /// Replaced with every change: documents with the same version hold the same.
  version: u64,
  /// `None` for a document made here until an update from the logs needs it.
  journal: Option<Journal>,
  waiting: Arc<Waiting>,
  /// Whether the block shows the text as [`TextDoc::content`] gives it, not as it was before its first update.
  as_read: bool,
  /// See [`tail`].
  tail: NodeId,
  /// Where the paragraphs are in the text, if known.
  pieces: Option<Vec<Piece>>,
}

/// An encoded document and the updates applied to it since.
#[derive(Clone)]
struct Saved {
  state: Vec<u8>,
  updates: Vec<Vec<u8>>,
}

impl TextDoc {
  /// The deterministic base for `content` (which must be mergeable).
  fn base(block: BlockId, text_id: TextId, content: &TextContent) -> Option<Self> {
    if !mergeable(content) {
      return None;
    }
    let doc = new_doc(BASE_CLIENT);
    let text = doc.get_or_insert_text(TEXT);
    {
      // one piece per paragraph, from the last to the first: Yrs then keeps them apart, and an edit splits a short one
      let mut txn = doc.transact_mut();
      for item in unique_ids(&content.items).iter().rev() {
        let TextItem::Paragraph(p) = item else { return None };
        let mut raw = String::new();
        marked::encode(p, p.id, &mut raw);
        text.insert(&mut txn, 0, &raw);
      }
    }
    Some(Self {
      doc,
      version: new_version(),
      journal: None,
      waiting: Arc::default(),
      as_read: false,
      tail: tail(block, text_id),
      pieces: None,
    })
  }

  fn raw(&self) -> String {
    raw(&self.doc)
  }

  /// Whether places in `raw`, its text, are places for Yrs. An embedded item, which only another program can have put
  /// there, counts there but is no text.
  fn is_plain(&self, raw: &str) -> bool {
    self.doc.get_or_insert_text(TEXT).len(&self.doc.transact()) as usize == raw.len()
  }

  #[cfg(test)]
  fn content(&self) -> TextContent {
    read(&self.raw(), self.tail).0
  }

  fn saved(&self) -> Saved {
    let journal = self.journal.as_ref().and_then(Journal::to_saved);
    journal.unwrap_or_else(|| self.to_saved())
  }

  fn to_saved(&self) -> Saved {
    Saved {
      state: self.encode(),
      updates: Vec::new(),
    }
  }

  /// All of it as updates.
  fn updates(&self) -> Vec<Vec<u8>> {
    let mut updates = vec![self.encode()];
    updates.extend(self.waiting.updates());
    updates
  }

  fn encode(&self) -> Vec<u8> {
    #[cfg(test)]
    tests::count(|c| c.encoded += 1);
    self.doc.transact().encode_state_as_update_v1(&StateVector::default())
  }

  #[cfg(test)]
  fn is_missing_updates(&self) -> bool {
    !self.waiting.is_empty()
  }

  fn load(saved: Saved, tail: NodeId, doc: Doc) -> Option<Self> {
    doc.get_or_insert_text(TEXT);
    for update in std::iter::once(&saved.state).chain(&saved.updates) {
      #[cfg(test)]
      tests::count(|c| c.tried += 1);
      let mut txn = doc.transact_mut();
      txn.apply_update(Update::decode_v1(update).ok()?).ok()?;
      // what is deleted before it is there waits in the document that this is saved of
      txn.prune_pending();
    }
    Some(Self {
      doc,
      version: new_version(),
      journal: Some(Journal::new(saved)),
      waiting: Arc::default(),
      as_read: true,
      tail,
      pieces: None,
    })
  }
}

impl Clone for TextDoc {
  #[expect(
    clippy::expect_used,
    reason = "a document always decodes the state it encoded itself"
  )]
  fn clone(&self) -> Self {
    let mut copy =
      Self::load(self.saved(), self.tail, new_doc(random_client())).expect("a document decodes its own state");
    copy.version = self.version;
    copy.as_read = self.as_read;
    copy.waiting = Arc::clone(&self.waiting);
    copy
  }
}

impl std::fmt::Debug for TextDoc {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(f, "TextDoc(version {})", self.version)
  }
}

/// The text documents of a notebook's blocks, and the id of each block's text. Part of the state; equality is the
/// blocks' content, so it never makes two states unequal by itself.
#[derive(Clone, Debug, Default)]
pub struct TextDocs {
  docs: HashMap<BlockId, Arc<TextDoc>>,
  /// Of the texts that can merge.
  ids: HashMap<BlockId, TextId>,
}

impl PartialEq for TextDocs {
  fn eq(&self, _: &Self) -> bool {
    true
  }
}

/// A block's text document and the id of its text, moved with the block to another page.
#[derive(Debug, Default)]
pub(crate) struct BlockText {
  doc: Option<Arc<TextDoc>>,
  id: Option<TextId>,
}

/// A block's text at one moment: what is typed into it can be merged with what the block holds later
/// ([`crate::Store::rebase_text`]).
#[derive(Clone, Debug)]
pub struct TextBase {
  content: BaseText,
  doc: Option<Arc<TextDoc>>,
  id: Option<TextId>,
  /// The characters typed here and not known to be in the logs: of each client, from a number on.
  own: Vec<(ClientID, u32)>,
}

#[derive(Clone, Debug)]
enum BaseText {
  /// The text block as the store had it, not copied.
  Of(Arc<BlockState>),
  Own(TextContent),
}

impl TextBase {
  /// The text `id` as it was written, with `content`.
  pub(crate) fn written(id: Option<TextId>, content: TextContent) -> Self {
    Self {
      content: BaseText::Own(content),
      doc: None,
      id,
      own: Vec::new(),
    }
  }

  pub fn content(&self) -> &TextContent {
    static NONE: TextContent = TextContent { items: Vec::new() };
    match &self.content {
      BaseText::Own(content) => content,
      BaseText::Of(block) => match &block.block.content {
        BlockContent::Text(content) => content,
        _ => &NONE,
      },
    }
  }

  fn to_docs(&self, block: BlockId) -> TextDocs {
    let mut docs = TextDocs::default();
    if let Some(doc) = &self.doc {
      docs.docs.insert(block, doc.clone());
    }
    docs.ids.extend(self.id.map(|id| (block, id)));
    docs
  }

  /// With `updates` in it, [`Op::TextUpdate`](crate::Op::TextUpdate)s of `block` that failed to be written. They may
  /// still have reached the log: merging adds them once either way.
  pub fn with_updates(mut self, block: BlockId, updates: &[Vec<u8>]) -> Self {
    if updates.is_empty() {
      return self;
    }
    let mut docs = self.to_docs(block);
    for update in updates {
      let new = Incoming::read(update.into()).map(|u| u.new).unwrap_or_default();
      let typed = |(client, range): &(ClientID, Range<u32>)| {
        let known = docs.clock(block, client.get());
        (range.start >= known).then_some((*client, range.start))
      };
      self.own.extend(new.iter().filter_map(typed));
      if let Some(edited) = docs.apply(block, self.content(), update) {
        self.content = BaseText::Own(edited);
      }
    }
    self.doc = docs.docs.remove(&block);
    self
  }
}

impl TextDocs {
  /// The id of the text of `block`; `None` if it cannot merge.
  pub(crate) fn id(&self, block: BlockId) -> Option<TextId> {
    self.ids.get(&block).copied()
  }

  /// How many numbers `client` has used in the text of `block`.
  pub(crate) fn clock(&self, block: BlockId, client: u64) -> u32 {
    let doc = self.docs.get(&block);
    doc.map_or(0, |d| clock(&d.doc, client))
  }

  /// `block` alone, whose text is `content`.
  fn only(&self, block: BlockId) -> Self {
    Self {
      docs: self.docs.get(&block).map(|d| (block, d.clone())).into_iter().collect(),
      ids: self.id(block).map(|id| (block, id)).into_iter().collect(),
    }
  }

  /// The text of `block`, a text block.
  pub(crate) fn base(&self, block: &Arc<BlockState>) -> TextBase {
    self.base_with(block.block.id, BaseText::Of(Arc::clone(block)))
  }

  fn base_with(&self, block: BlockId, content: BaseText) -> TextBase {
    TextBase {
      content,
      doc: self.docs.get(&block).cloned(),
      id: self.id(block),
      own: Vec::new(),
    }
  }

  /// Whether `base` is what [`TextDocs::base`] would give.
  pub(crate) fn same_base(&self, block: &Arc<BlockState>, base: &TextBase) -> bool {
    if !matches!(&base.content, BaseText::Of(b) if Arc::ptr_eq(b, block)) {
      return false;
    }
    let block = block.block.id;
    let same_doc = match (self.docs.get(&block), &base.doc) {
      (Some(a), Some(b)) => Arc::ptr_eq(a, b),
      (None, None) => true,
      _ => false,
    };
    same_doc && self.id(block) == base.id
  }

  /// `typed`, an edit of `base`, merged with the text of `block`, now `content`. `None` if they cannot merge: other
  /// items than paragraphs, or the text was replaced as a whole.
  pub(crate) fn rebase(
    &self,
    block: BlockId,
    content: &TextContent,
    base: &TextBase,
    typed: &TextContent,
  ) -> Option<TextBase> {
    if self.id(block) != base.id {
      return None;
    }
    let mut ours = base.to_docs(block);
    let mut own = base.own.clone();
    let client = random_client();
    if let Some(update) = ours.update(block, base.content(), typed, client) {
      own.push((ClientID::new(client), 0));
      ours.apply(block, base.content(), &update)?;
    } else if base.content() != typed {
      return None;
    }
    let ours = match ours.docs.get(&block) {
      Some(d) => d.updates(),
      None => TextDoc::base(block, base.id.unwrap_or_default(), base.content())?.updates(),
    };
    let mut docs = self.only(block);
    let mut merged = content.clone();
    for update in &ours {
      merged = docs.apply(block, &merged, update).unwrap_or(merged);
    }
    Some(TextBase {
      own,
      ..docs.base_with(block, BaseText::Own(merged))
    })
  }

  pub fn is_empty(&self) -> bool {
    self.docs.is_empty() && self.ids.is_empty()
  }

  /// Removes and returns what is kept for `block`.
  pub(crate) fn take(&mut self, block: BlockId) -> BlockText {
    BlockText {
      doc: self.docs.remove(&block),
      id: self.ids.remove(&block),
    }
  }

  pub(crate) fn put(&mut self, block: BlockId, text: BlockText) {
    if let Some(doc) = text.doc {
      self.docs.insert(block, doc);
    }
    if let Some(id) = text.id {
      self.ids.insert(block, id);
    }
  }

  /// The content of `block` was written as a whole, as text `id` if it can merge. Updates of another text do not apply.
  pub(crate) fn replaced(&mut self, block: BlockId, id: Option<TextId>) {
    self.docs.remove(&block);
    match id {
      Some(id) => self.ids.insert(block, id),
      None => self.ids.remove(&block),
    };
  }

  /// The update that turns `block`'s text (now `old`) into `new`, written as `client`; `None` if either content
  /// cannot merge (the caller replaces the content as a whole then) or nothing changed.
  pub fn update(&self, block: BlockId, old: &TextContent, new: &TextContent, client: u64) -> Option<Vec<u8>> {
    Some(TextWriter::new(self, block, old, client)?.write(old, new)?.update)
  }

  /// Whether an edit of `base` is one of `block`, now `now`, without anything to add or to merge.
  pub(crate) fn is_base(&self, block: BlockId, now: &TextContent, base: &TextBase) -> bool {
    base.content() == now || self.id(block) != base.id
  }

  /// [`TextDocs::update`] for `new` typed into `base`, which holds everything of `block`, now `now`, and maybe text
  /// that is missing there: that goes along as the same characters, so it is there once if it arrives after all.
  /// Several updates to apply one after the other, none if [`TextDocs::update`] has none.
  pub(crate) fn update_from(
    &self,
    block: BlockId,
    now: &TextContent,
    base: &TextBase,
    new: &TextContent,
    client: u64,
  ) -> Vec<Vec<u8>> {
    if self.is_base(block, now, base) {
      return self.update(block, now, new, client).into_iter().collect();
    }
    let text_id = base.id.unwrap_or_default();
    let typed_here = |(client, range): &(ClientID, Range<u32>)| {
      let mut own = base.own.iter();
      own.any(|(c, from)| c == client && *from <= range.start)
    };
    let ahead = |whole: bool| {
      let ours = base.doc.as_ref()?;
      let typed = TextWriter::new(&base.to_docs(block), block, base.content(), client)?.write(base.content(), new);
      let known = match self.docs.get(&block) {
        Some(d) => d.doc.transact().state_vector(),
        None => TextDoc::base(block, text_id, now)?.doc.transact().state_vector(),
      };
      let state = if whole {
        ours.encode()
      } else {
        // what others typed there builds on more than this box can tell, and that can wait for this update in turn
        let missing = ours.doc.transact().encode_diff_v1(&known);
        let read = Incoming::read((&missing).into())?;
        read.new.iter().all(typed_here).then_some(missing)?
      };
      let mut parts = vec![state];
      parts.extend(typed.map(|e| e.update));
      if !whole {
        parts = vec![yrs::merge_updates_v1(&parts).ok()?];
      }
      parts.extend(ours.waiting.updates());
      let (mut docs, mut written) = (self.only(block), now.clone());
      for update in &parts {
        written = docs.apply(block, &written, update).unwrap_or(written);
      }
      marked::same_items(&written.items, &new.items).then_some(parts)
    };
    // The whole text builds on nothing else. It goes along if others typed some of what is missing, which happens once
    // after files of a log went away, or if the difference does not give the text: it leaves out what a client wrote
    // behind a gap.
    ahead(false)
      .or_else(|| ahead(true))
      .unwrap_or_else(|| self.update(block, now, new, client).into_iter().collect())
  }

  /// Encoded documents for a snapshot.
  pub fn to_saved(&self) -> SavedTextDocs {
    let mut docs = BTreeMap::new();
    let mut waiting = BTreeMap::new();
    let mut unread = BTreeSet::new();
    for (b, d) in &self.docs {
      let saved = d.saved();
      docs.insert(*b, crate::points::base64(&saved.state));
      if !d.waiting.is_empty() {
        waiting.insert(
          *b,
          d.waiting.updates().iter().map(|u| crate::points::base64(u)).collect(),
        );
      }
      if !d.as_read {
        unread.insert(*b);
      }
    }
    SavedTextDocs {
      docs,
      waiting,
      unread,
      ids: self.ids.iter().map(|(b, id)| (*b, *id)).collect(),
    }
  }

  pub fn from_saved(saved: SavedTextDocs) -> Self {
    let docs = saved
      .docs
      .into_iter()
      .filter_map(|(b, s)| {
        let id = saved.ids.get(&b).copied().unwrap_or_default();
        let updates = saved.waiting.get(&b).into_iter().flatten();
        let updates: Vec<_> = updates.map(|u| crate::points::unbase64(u)).collect::<Option<_>>()?;
        let state = Saved {
          state: crate::points::unbase64(&s)?,
          updates: Vec::new(),
        };
        let mut doc = TextDoc::load(state, tail(b, id), new_doc(random_client()))?;
        if let Some(mut journal) = doc.journal.take() {
          doc.take(&updates, &mut journal);
          doc.journal = Some(journal);
        }
        doc.as_read = !saved.unread.contains(&b);
        Some((b, Arc::new(doc)))
      })
      .collect();
    Self {
      docs,
      ids: saved.ids.into_iter().collect(),
    }
  }
}

/// [`TextDocs`] as stored in a snapshot.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SavedTextDocs {
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  docs: BTreeMap<BlockId, String>,
  /// Updates that wait for others.
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  waiting: BTreeMap<BlockId, Vec<String>>,
  /// Blocks that do not show the text of their document yet, as no update applied.
  #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
  unread: BTreeSet<BlockId>,
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  ids: BTreeMap<BlockId, TextId>,
}

#[cfg(test)]
mod cases;

#[cfg(test)]
mod testing;

#[cfg(test)]
mod tests {
  use oxnote_core::{Paragraph, TextRun};

  use super::*;

  /// Work whose size is that of the whole text.
  #[derive(Clone, Copy, Debug, Default, PartialEq)]
  pub(super) struct Counts {
    pub(super) encoded: usize,
    pub(super) read: usize,
    /// Paragraphs.
    pub(super) flattened: usize,
    /// Updates given to a document.
    pub(super) tried: usize,
    /// Writers, short ones too.
    pub(super) freed: usize,
  }

  thread_local! {
    static COUNTS: std::cell::Cell<Counts> = const { std::cell::Cell::new(Counts { encoded: 0, read: 0, flattened: 0, tried: 0, freed: 0 }) };
  }

  pub(super) fn count(f: impl FnOnce(&mut Counts)) {
    let mut counts = COUNTS.get();
    f(&mut counts);
    COUNTS.set(counts);
  }

  /// What `f` did of it on this thread.
  pub(super) fn counted<T>(f: impl FnOnce() -> T) -> (T, Counts) {
    COUNTS.set(Counts::default());
    let out = f();
    (out, COUNTS.get())
  }

  fn content(s: &str, id: oxnote_core::NodeId) -> TextContent {
    TextContent {
      items: vec![TextItem::Paragraph(Paragraph {
        id,
        runs: vec![TextRun::plain(s)],
        ..Default::default()
      })],
    }
  }

  #[test]
  fn two_documents_merge_concurrent_inserts() {
    let block = BlockId::new();
    let id = oxnote_core::NodeId::new();
    let base = content("abc", id);
    let (mut a, mut b) = (TextDocs::default(), TextDocs::default());
    let ua = a.update(block, &base, &content("abcX", id), 11).unwrap();
    let ub = b.update(block, &base, &content("Yabc", id), 13).unwrap();
    let ra = a.apply(block, &base, &ua).unwrap();
    let rb = b.apply(block, &base, &ub).unwrap();
    assert_eq!(ra.plain_text(), "abcX");
    assert_eq!(rb.plain_text(), "Yabc");
    let ma = a.apply(block, &ra, &ub).unwrap();
    let mb = b.apply(block, &rb, &ua).unwrap();
    assert_eq!(ma.plain_text(), "YabcX");
    assert_eq!(mb.plain_text(), "YabcX");
  }

  /// A device's log can miss a segment for a while. A snapshot taken then must not change what later updates do.
  #[test]
  fn saving_while_updates_are_missing_changes_nothing() {
    let block = BlockId::new();
    let id = oxnote_core::NodeId::new();
    let base = content("hello", id);
    let mut writer = TextDocs::default();
    let mut texts = vec![base.clone()];
    let mut updates = Vec::new();
    for text in ["hA0ello", "hAA10ello", "hAA10eA2llo", "hAAA310eA2llo"] {
      let old = texts.last().unwrap();
      let new = content(text, id);
      updates.push(writer.update(block, old, &new, 7).unwrap());
      assert_eq!(writer.apply(block, old, updates.last().unwrap()).unwrap(), new);
      texts.push(new);
    }
    // the first update is missing
    let run = |save: bool| {
      let (mut docs, mut now) = (TextDocs::default(), base.clone());
      for update in &updates[1..] {
        now = docs.apply(block, &now, update).unwrap_or(now);
        if save {
          docs = TextDocs::from_saved(docs.clone().to_saved());
        }
      }
      // typing goes on from the text as it is shown
      let typed = content(&format!("{}!", now.plain_text()), id);
      let update = docs.update(block, &now, &typed, 9).unwrap();
      assert_eq!(docs.apply(block, &now, &update).unwrap(), typed);
      // and the missing one arrives after all
      (now, docs.apply(block, &typed, &updates[0]).unwrap())
    };
    assert_eq!(run(true), run(false));
    assert_eq!(run(true).1.plain_text(), "hAAA310eA2llo!");
  }

  /// One file of a log can arrive before the one it continues: the text read then has a hole in its writer's ids, and
  /// what others typed next to the hole waits for it.
  #[test]
  fn text_behind_a_hole_goes_along_with_what_was_typed() {
    let block = BlockId::new();
    let id = oxnote_core::NodeId::new();
    let start = content("hello", id);
    let mut writer = TextDocs::default();
    let mut now = start.clone();
    let updates = ["hello1", "hello12", "Xhello12"].map(|text| {
      let update = writer.update(block, &now, &content(text, id), 7).unwrap();
      now = writer.apply(block, &now, &update).unwrap();
      update
    });
    let mut docs = TextDocs::default();
    let one = docs.apply(block, &start, &updates[0]).unwrap();
    let mut ahead = docs.clone();
    let behind = ahead.apply(block, &one, &updates[2]).unwrap();
    assert_eq!(behind.plain_text(), "Xhello1");
    // another writer had the whole text: its first edit waits for the hole, its second one does not
    let mut whole = writer.clone();
    let mut text = now;
    let others = ["Xhello123", "ZXhello123"].map(|t| {
      let update = whole.update(block, &text, &content(t, id), 8).unwrap();
      text = whole.apply(block, &text, &update).unwrap();
      update
    });
    let mut behind = behind;
    for (others, shown, typed, end) in [
      (&others[..0], "Xhello1", "YXhello1", "YXhello12"),
      (&others[..], "ZXhello1", "YZXhello1", "YZXhello123"),
    ] {
      for update in others {
        behind = ahead.apply(block, &behind, update).unwrap_or(behind);
      }
      assert_eq!(behind.plain_text(), shown);
      // all but the first file is gone again when this is written
      let typed = content(typed, id);
      let base = ahead.base_with(block, BaseText::Own(behind.clone()));
      let (mut docs, mut now) = (docs.clone(), one.clone());
      for update in docs.update_from(block, &one, &base, &typed, 9) {
        now = docs.apply(block, &now, &update).unwrap_or(now);
      }
      assert_eq!(now, typed);
      for update in updates[1..].iter().chain(others) {
        now = docs.apply(block, &now, update).unwrap_or(now);
      }
      assert_eq!(now.plain_text(), end);
    }
  }

  /// Logs are never rewritten, and every session writes as a new client.
  #[test]
  fn an_edit_costs_the_same_however_many_sessions_came_before() {
    let block = BlockId::new();
    let id = oxnote_core::NodeId::new();
    let mut now = content("hello", id);
    let mut docs = TextDocs::default();
    for client in 1..=100 {
      let text = format!("{} {client}", now.plain_text().split_once(' ').map_or("hello", |t| t.0));
      let update = docs.update(block, &now, &content(&text, id), client).unwrap();
      assert!(update.len() < 120, "session {client}: {} bytes", update.len());
      now = docs.apply(block, &now, &update).unwrap();
      assert_eq!(now.plain_text(), text);
    }
  }

  #[test]
  fn garbage_updates_are_ignored_not_fatal() {
    // other devices' logs are input: random and truncated bytes must neither panic nor change the text
    let block = BlockId::new();
    let id = oxnote_core::NodeId::new();
    let base = content("abc", id);
    let mut docs = TextDocs::default();
    let good = docs.update(block, &base, &content("abcd", id), 7).unwrap();
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut next = || {
      seed ^= seed << 13;
      seed ^= seed >> 7;
      seed ^= seed << 17;
      seed
    };
    for n in 0..300 {
      let mut bytes = if n % 2 == 0 {
        (0..next() % 64).map(|_| next() as u8).collect::<Vec<_>>()
      } else {
        let mut b = good.clone();
        b.truncate((next() as usize) % b.len());
        b
      };
      if n % 3 == 0 && !bytes.is_empty() {
        let i = (next() as usize) % bytes.len();
        bytes[i] ^= next() as u8;
      }
      if let Some(c) = docs.apply(block, &base, &bytes) {
        assert!(c.plain_text().starts_with("abc"), "{c:?}");
      }
    }
  }

  /// The text is `new` after every edit, for whichever client wrote it, also when its attributes changed.
  #[test]
  fn an_edit_of_formatted_text_gives_the_new_text() {
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = move |n: u64| {
      seed ^= seed << 13;
      seed ^= seed >> 7;
      seed ^= seed << 17;
      seed % n
    };
    let ids: Vec<_> = (0..4).map(|_| oxnote_core::NodeId::new()).collect();
    let mut wrong = Vec::new();
    for round in 0..300 {
      let mut random = || TextContent {
        items: (0..1 + next(3))
          .map(|i| {
            let runs = (0..next(3)).map(|_| {
              let mut run = TextRun::plain(["a", "bb", "abä"][next(3) as usize]);
              run.style.bold = next(2) == 0;
              run
            });
            TextItem::Paragraph(Paragraph {
              id: ids[i as usize],
              runs: runs.collect(),
              ..Default::default()
            })
          })
          .collect(),
      };
      let block = BlockId::new();
      let mut docs = TextDocs::default();
      let initial = random();
      let mut now = initial.clone();
      let mut updates = Vec::new();
      let mut failed = false;
      for step in 0..6 {
        let new = random();
        let Some(update) = docs.update(block, &now, &new, random_client()) else {
          continue;
        };
        let got = docs.apply(block, &now, &update).unwrap();
        if !marked::same_items(&got.items, &new.items) {
          wrong.push((round, step, now.clone(), new, got));
          failed = true;
          break;
        }
        updates.push(update);
        now = got;
      }
      if !failed && !updates.is_empty() {
        let mut peer = TextDocs::default();
        let mut peer_now = initial;
        for u in &updates {
          peer_now = peer.apply(block, &peer_now, u).unwrap();
        }
        assert!(
          marked::same_items(&peer_now.items, &now.items),
          "round {round} peer replay diverged"
        );
      }
    }
    let first = wrong.iter().min_by_key(|w| w.2.items.len() + w.3.items.len());
    assert!(
      wrong.is_empty(),
      "{} of 300 wrong, one of them: {first:#?}",
      wrong.len()
    );
  }

  /// Updates name characters by their place in the base, so every device has to build the same one.
  #[test]
  fn the_base_is_the_same_every_time() {
    let run = |s: &str, bold: bool| {
      let mut run = TextRun::plain(s);
      run.style.bold = bold;
      run
    };
    let paragraph = |id, runs| {
      TextItem::Paragraph(Paragraph {
        id,
        runs,
        ..Default::default()
      })
    };
    let (p0, p1, p2) = (
      oxnote_core::NodeId::new(),
      oxnote_core::NodeId::new(),
      oxnote_core::NodeId::new(),
    );
    let content = TextContent {
      items: vec![
        paragraph(
          p0,
          vec![
            run("one", true),
            run("two", false),
            run("k\u{e4}se", true),
            run(" \u{1d453}(x)", true),
          ],
        ),
        paragraph(p1, vec![]),
        paragraph(p2, vec![run("four", false), run("five", true)]),
      ],
    };
    let expected = TextContent {
      items: vec![
        paragraph(
          p0,
          vec![run("one", true), run("two", false), run("k\u{e4}se \u{1d453}(x)", true)],
        ),
        paragraph(p1, vec![]),
        paragraph(p2, vec![run("four", false), run("five", true)]),
      ],
    };
    let block = BlockId::new();
    let base = || TextDoc::base(block, 0, &content).unwrap();
    assert_eq!(base().content(), expected);
    let first = base().saved().state;
    assert!((0..40).all(|_| base().saved().state == first));
  }
}
