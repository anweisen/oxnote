//! Per-character merging of text blocks with Yrs (M6, `docs/research/text-crdt.md`).
//!
//! A text block whose items are all paragraphs gets a Yrs document once the first `text_update` reaches it. Its
//! base content is written from the block's content by a client id derived from the block and a generation number,
//! so every device builds the identical base and the updates of all devices apply on top of it. The text is the
//! paragraphs' runs, each paragraph ended by `\n`; a run's style is the attribute `s` (JSON of style and link) on its
//! characters, a paragraph's other fields (id, level, list, alignment, tags) the attribute `p` on its `\n`.
//!
//! Replacing a block's content as a whole (`update_block` with content, re-creating the block) starts a new
//! generation: updates made against the old one no longer apply (last writer wins for whole-content changes, as
//! before M6). Blocks with tables, images, ink or files inside the text stay last-writer-wins.
#![cfg_attr(
  not(test),
  deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)
)]

use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use oxnote_core::{BlockContent, BlockId, NodeId, Paragraph, TextContent, TextItem, TextRun, TextStyle};
use serde::{Deserialize, Serialize};
use yrs::types::text::{Diff, YChange};
use yrs::updates::decoder::Decode;
use yrs::{Any, ClientID, Doc, Options, Out, ReadTxn, StateVector, Text, TextRef, Transact, TransactionMut, Update};

use crate::state::BlockState;

mod writer;

use writer::TextWriter;
pub(crate) use writer::WriterSlot;

const TEXT: &str = "t";

/// One stretch of text with its attribute (`s` on run text, `p` on a paragraph's `\n`).
#[derive(Clone, Debug, PartialEq)]
struct Chunk {
  text: String,
  key: &'static str,
  value: String,
}

#[derive(Serialize, Deserialize)]
struct RunAttr {
  #[serde(default, skip_serializing_if = "TextStyle::is_plain")]
  style: TextStyle,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  link: Option<String>,
}

/// `items` as chunks, or `None` if they hold anything but paragraphs.
fn flatten(items: &[TextItem]) -> Option<Vec<Chunk>> {
  #[cfg(test)]
  tests::count(|c| c.flattened += items.len());
  let mut out = Vec::new();
  for item in items {
    let TextItem::Paragraph(p) = item else { return None };
    for run in p.runs.iter().filter(|r| !r.text.is_empty()) {
      let attr = RunAttr {
        style: run.style.clone(),
        link: run.link.clone(),
      };
      out.push(Chunk {
        text: run.text.replace('\n', " "),
        key: "s",
        value: serde_json::to_string(&attr).ok()?,
      });
    }
    let mut shell = p.clone();
    shell.runs.clear();
    out.push(Chunk {
      text: "\n".into(),
      key: "p",
      value: serde_json::to_string(&shell).ok()?,
    });
  }
  Some(out)
}

/// Whether a block's content can merge per character.
pub fn mergeable(content: &TextContent) -> bool {
  content.items.iter().all(|i| matches!(i, TextItem::Paragraph(_)))
}

fn read(text: &TextRef, txn: &impl ReadTxn) -> TextContent {
  #[cfg(test)]
  tests::count(|c| c.read += 1);
  let diffs = text.diff(txn, YChange::identity);
  assemble(diffs.iter().filter_map(|Diff { insert, attributes, .. }| {
    let Out::Any(Any::String(s)) = insert else { return None };
    let attr = |k: &str| match attributes.as_ref().and_then(|a| a.get(k)) {
      Some(Any::String(v)) => Some(&**v),
      _ => None,
    };
    Some((&**s, attr("s"), attr("p")))
  }))
}

/// The content made of stretches of text with their attributes `s` and `p`.
fn assemble<'a>(stretches: impl Iterator<Item = (&'a str, Option<&'a str>, Option<&'a str>)>) -> TextContent {
  let mut items = Vec::new();
  let mut runs: Vec<TextRun> = Vec::new();
  for (mut rest, run_attr, paragraph_attr) in stretches {
    while !rest.is_empty() {
      let (piece, newline) = match rest.find('\n') {
        Some(i) => (&rest[..i], true),
        None => (rest, false),
      };
      if !piece.is_empty() {
        let run: RunAttr = run_attr.and_then(|v| serde_json::from_str(v).ok()).unwrap_or(RunAttr {
          style: TextStyle::default(),
          link: None,
        });
        match runs.last_mut() {
          Some(last) if last.style == run.style && last.link == run.link => last.text.push_str(piece),
          _ => runs.push(TextRun {
            text: piece.to_string(),
            style: run.style,
            link: run.link,
          }),
        }
      }
      if newline {
        let mut p: Paragraph = paragraph_attr
          .and_then(|v| serde_json::from_str(v).ok())
          .unwrap_or_default();
        p.runs = std::mem::take(&mut runs);
        items.push(TextItem::Paragraph(p));
        rest = &rest[piece.len() + 1..];
      } else {
        rest = "";
      }
    }
  }
  if !runs.is_empty() {
    items.push(TextItem::Paragraph(Paragraph {
      runs,
      ..Default::default()
    }));
  }
  TextContent { items }
}

fn attrs(chunk: &Chunk) -> yrs::types::Attrs {
  HashMap::from([(Arc::from(chunk.key), Any::String(Arc::from(chunk.value.as_str())))])
}

/// `chunks` as a document that holds them gives them back.
fn read_back(chunks: &[Chunk]) -> Vec<TextItem> {
  let stretches = chunks.iter().map(|c| match c.key {
    "s" => (c.text.as_str(), Some(c.value.as_str()), None),
    _ => (c.text.as_str(), None, Some(c.value.as_str())),
  });
  assemble(stretches).items
}

fn text_len(chunks: &[Chunk]) -> usize {
  chunks.iter().map(|c| c.text.len()).sum()
}

/// Changes the text `from`, which starts at byte `at`, into `to`. False if they are the same.
fn edit(text: &TextRef, txn: &mut TransactionMut, at: usize, from: &[Chunk], to: &[Chunk]) -> bool {
  // a character matches when it and its attribute match; which chunk it came from does not matter
  let same = |x: &(char, &Chunk), y: &(char, &Chunk)| x.0 == y.0 && x.1.key == y.1.key && x.1.value == y.1.value;
  let matching = chars(from).zip(chars(to)).take_while(|(x, y)| same(x, y));
  let prefix: usize = matching.map(|(x, _)| x.0.len_utf8()).sum();
  let mut left = text_len(from).min(text_len(to)) - prefix;
  let matching = chars(from).rev().zip(chars(to).rev()).take_while(|(x, y)| {
    let fits = x.0.len_utf8() <= left && same(x, y);
    left -= if fits { x.0.len_utf8() } else { 0 };
    fits
  });
  let suffix: usize = matching.map(|(x, _)| x.0.len_utf8()).sum();
  let (removed, end) = (text_len(from) - suffix - prefix, text_len(to) - suffix);
  if removed > 0 {
    text.remove_range(txn, (at + prefix) as u32, removed as u32);
  }
  let mut start = 0;
  for chunk in to {
    let (first, last) = (prefix.max(start), end.min(start + chunk.text.len()));
    if first < last
      && let Some(s) = chunk.text.get(first - start..last - start)
    {
      text.insert_with_attributes(txn, (at + first) as u32, s, attrs(chunk));
    }
    start += chunk.text.len();
  }
  removed > 0 || prefix < end
}

/// Where `old` and `new` differ, in order. Paragraphs that are in both, in the same order, stay out of it.
fn changed_ranges(old: &[TextItem], new: &[TextItem]) -> Vec<(Range<usize>, Range<usize>)> {
  let start = old.iter().zip(new).take_while(|(a, b)| a == b).count();
  let rest = old.len().min(new.len()) - start;
  let backward = old.iter().rev().zip(new.iter().rev()).take(rest);
  let same_end = backward.take_while(|(a, b)| a == b).count();
  let (old_end, new_end) = (old.len() - same_end, new.len() - same_end);
  let id = |items: &[TextItem], i: usize| match items.get(i) {
    Some(TextItem::Paragraph(p)) => Some(p.id),
    _ => None,
  };
  let places: HashMap<NodeId, usize> = (start..new_end).filter_map(|j| Some((id(new, j)?, j))).collect();
  let mut out = Vec::new();
  let (mut o, mut n) = (start, start);
  for i in start..old_end {
    let Some(&j) = id(old, i).and_then(|id| places.get(&id)) else {
      continue;
    };
    if j >= n && old.get(i) == new.get(j) {
      if o < i || n < j {
        out.push((o..i, n..j));
      }
      (o, n) = (i + 1, j + 1);
    }
  }
  if o < old_end || n < new_end {
    out.push((o..old_end, n..new_end));
  }
  out
}

fn string(chunks: &[Chunk]) -> String {
  chunks.iter().map(|c| c.text.as_str()).collect()
}

fn base_client(block: BlockId, generation: u32) -> u64 {
  // FNV-1a over the block id and generation; only has to differ between bases and from the writers' ids
  let mut h: u64 = 0xcbf2_9ce4_8422_2325;
  for b in block.0.as_bytes().iter().chain(&generation.to_le_bytes()) {
    h = (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3);
  }
  h & ((1 << 53) - 1)
}

/// A client id for one writer. Never derived from the device id: two installations with one device id would give the
/// same ids to different characters, and Yrs drops what it takes for a repeat.
pub(crate) fn random_client() -> u64 {
  uuid::Uuid::new_v4().as_u64_pair().1 & ((1 << 53) - 1)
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

/// The text document of one block.
pub struct TextDoc {
  doc: Doc,
  /// Replaced with every change: documents with the same version hold the same.
  version: u64,
  generation: u32,
  waiting: Option<Waiting>,
}

/// While updates that others build on are missing, Yrs does not read back what it encodes, so the document is kept as
/// its last complete state and the updates since then.
#[derive(Clone)]
struct Waiting {
  state: Vec<u8>,
  updates: Vec<Vec<u8>>,
}

impl TextDoc {
  /// The deterministic base for `content` (which must be mergeable).
  fn base(block: BlockId, generation: u32, content: &TextContent) -> Option<Self> {
    let chunks = flatten(&content.items)?;
    let doc = new_doc(base_client(block, generation));
    let text = doc.get_or_insert_text(TEXT);
    {
      // prepend each chunk at 0, then set its single attribute: O(K + B) with no splits, and only one attribute is
      // ever set at a time so yrs never iterates a multi-key hash map
      let mut txn = doc.transact_mut();
      for c in chunks.iter().rev() {
        let len = c.text.len() as u32;
        text.insert(&mut txn, 0, &c.text);
        text.format(&mut txn, 0, len, attrs(c));
      }
    }
    Some(Self {
      doc,
      version: new_version(),
      generation,
      waiting: None,
    })
  }

  fn content(&self) -> TextContent {
    let text = self.doc.get_or_insert_text(TEXT);
    read(&text, &self.doc.transact())
  }

  fn saved(&self) -> Waiting {
    self.waiting.clone().unwrap_or_else(|| {
      #[cfg(test)]
      tests::count(|c| c.encoded += 1);
      Waiting {
        state: self.doc.transact().encode_state_as_update_v1(&StateVector::default()),
        updates: Vec::new(),
      }
    })
  }

  fn load(saved: Waiting, generation: u32, doc: Doc) -> Option<Self> {
    doc.get_or_insert_text(TEXT);
    for update in std::iter::once(&saved.state).chain(&saved.updates) {
      doc.transact_mut().apply_update(Update::decode_v1(update).ok()?).ok()?;
    }
    let waiting = doc.transact().has_missing_updates().then_some(saved);
    Some(Self {
      doc,
      version: new_version(),
      generation,
      waiting,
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
      Self::load(self.saved(), self.generation, new_doc(random_client())).expect("a document decodes its own state");
    copy.version = self.version;
    copy
  }
}

impl std::fmt::Debug for TextDoc {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(f, "TextDoc(generation {})", self.generation)
  }
}

/// The text documents of a notebook's blocks, plus each block's generation (bumped when its content is replaced as a
/// whole). Part of the state; equality is the blocks' content, so it never makes two states unequal by itself.
#[derive(Clone, Debug, Default)]
pub struct TextDocs {
  docs: HashMap<BlockId, Arc<TextDoc>>,
  generations: HashMap<BlockId, u32>,
}

impl PartialEq for TextDocs {
  fn eq(&self, _: &Self) -> bool {
    true
  }
}

/// A block's text document and generation, moved with the block to another page.
#[derive(Debug, Default)]
pub(crate) struct BlockText {
  doc: Option<Arc<TextDoc>>,
  generation: Option<u32>,
}

/// A block's text at one moment: what is typed into it can be merged with what the block holds later
/// ([`crate::Store::rebase_text`]).
#[derive(Clone, Debug)]
pub struct TextBase {
  content: BaseText,
  doc: Option<Arc<TextDoc>>,
  generation: u32,
}

#[derive(Clone, Debug)]
enum BaseText {
  /// The text block as the store had it, not copied.
  Of(Arc<BlockState>),
  Own(TextContent),
}

impl TextBase {
  /// The text of a block that is only being created with `content`.
  pub fn created(content: TextContent) -> Self {
    Self {
      content: BaseText::Own(content),
      doc: None,
      generation: 0,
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
    if self.generation != 0 {
      docs.generations.insert(block, self.generation);
    }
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
      if let Some(edited) = docs.apply(block, self.content(), update) {
        self.content = BaseText::Own(edited);
      }
    }
    self.doc = docs.docs.remove(&block);
    self.generation = docs.generations.get(&block).copied().unwrap_or(0);
    self
  }
}

impl TextDocs {
  /// `block` alone, whose text is `content`.
  fn only(&self, block: BlockId) -> Self {
    Self {
      docs: self.docs.get(&block).map(|d| (block, d.clone())).into_iter().collect(),
      generations: self.generations.get(&block).map(|g| (block, *g)).into_iter().collect(),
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
      generation: self.generations.get(&block).copied().unwrap_or(0),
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
    same_doc && self.generations.get(&block).copied().unwrap_or(0) == base.generation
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
    let current = self.generations.get(&block).copied().unwrap_or(0);
    if current != base.generation {
      return None;
    }
    let mut ours = base.to_docs(block);
    if let Some(update) = ours.update(block, base.content(), typed, random_client()) {
      ours.apply(block, base.content(), &update)?;
    } else if base.content() != typed {
      return None;
    }
    let ours = match ours.docs.get(&block) {
      Some(d) => d.saved(),
      None => TextDoc::base(block, current, base.content())?.saved(),
    };
    let mut docs = self.only(block);
    let mut merged = content.clone();
    for update in std::iter::once(&ours.state).chain(&ours.updates) {
      merged = docs.apply(block, &merged, update)?;
    }
    Some(docs.base_with(block, BaseText::Own(merged)))
  }

  pub fn is_empty(&self) -> bool {
    self.docs.is_empty() && self.generations.is_empty()
  }

  /// Removes and returns what is kept for `block`.
  pub(crate) fn take(&mut self, block: BlockId) -> BlockText {
    BlockText {
      doc: self.docs.remove(&block),
      generation: self.generations.remove(&block),
    }
  }

  pub(crate) fn put(&mut self, block: BlockId, text: BlockText) {
    if let Some(doc) = text.doc {
      self.docs.insert(block, doc);
    }
    if let Some(generation) = text.generation {
      self.generations.insert(block, generation);
    }
  }

  /// The block's content was replaced as a whole: updates of the old text no longer apply.
  pub fn replaced(&mut self, block: BlockId) {
    if self.docs.remove(&block).is_some() || self.generations.contains_key(&block) {
      *self.generations.entry(block).or_default() += 1;
    }
  }

  /// Applies a Yrs update to `block` whose content is `content`; returns the merged content, or `None` if the block
  /// cannot merge or the update does not decode.
  pub fn apply(&mut self, block: BlockId, content: &TextContent, update: &[u8]) -> Option<TextContent> {
    let generation = *self.generations.entry(block).or_default();
    let doc = match self.docs.entry(block) {
      std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
      std::collections::hash_map::Entry::Vacant(e) => e.insert(Arc::new(TextDoc::base(block, generation, content)?)),
    };
    let doc = Arc::make_mut(doc);
    doc.version = new_version();
    // yrs panics on some malformed updates (found by the garbage test); a log line from another device must not take
    // the app down, and a half-applied update must not stay. wasm32 cannot catch panics: there it aborts.
    let was_waiting = doc.waiting.take();
    let missed = was_waiting.is_some();
    let mut before = was_waiting.unwrap_or_else(|| doc.saved());
    let applied = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
      let update = Update::decode_v1(update).ok()?;
      let mut txn = doc.doc.transact_mut();
      txn.apply_update(update).ok()?;
      Some(txn.has_missing_updates())
    }));
    match applied {
      Ok(Some(missing)) => {
        doc.waiting = missing.then(|| {
          before.updates.push(update.to_vec());
          before
        });
        Some(doc.content())
      }
      Ok(None) => {
        doc.waiting = missed.then_some(before);
        None
      }
      Err(_) => {
        let generation = doc.generation;
        *doc = TextDoc::load(before, generation, new_doc(random_client()))?;
        None
      }
    }
  }

  /// The update that turns `block`'s text (now `old`) into `new`, written as `client`; `None` if either content
  /// cannot merge (the caller replaces the content as a whole then) or nothing changed.
  pub fn update(&self, block: BlockId, old: &TextContent, new: &TextContent, client: u64) -> Option<Vec<u8>> {
    Some(TextWriter::new(self, block, old, client)?.write(old, new)?.0)
  }

  /// Whether an edit of `base` is one of `block`, now `now`, without anything to add or to merge.
  pub(crate) fn is_base(&self, block: BlockId, now: &TextContent, base: &TextBase) -> bool {
    base.content() == now || self.generations.get(&block).copied().unwrap_or(0) != base.generation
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
    let current = base.generation;
    let ahead = |whole: bool| {
      let to = flatten(&new.items)?;
      let saved = base.doc.as_ref()?.saved();
      let typed = TextWriter::new(&base.to_docs(block), block, base.content(), client)?.write(base.content(), new);
      let known = match self.docs.get(&block) {
        Some(d) => d.doc.transact().state_vector(),
        None => TextDoc::base(block, current, now)?.doc.transact().state_vector(),
      };
      let complete = Waiting {
        state: saved.state,
        updates: Vec::new(),
      };
      let state = if whole {
        complete.state
      } else {
        let complete = TextDoc::load(complete, current, new_doc(random_client()))?.doc;
        complete.transact().encode_diff_v1(&known)
      };
      let mut parts = vec![state];
      parts.extend(saved.updates);
      parts.extend(typed.map(|(update, _)| update));
      if !whole {
        parts = vec![yrs::merge_updates_v1(&parts).ok()?];
      }
      let (mut docs, mut written) = (self.only(block), now.clone());
      for update in &parts {
        written = docs.apply(block, &written, update)?;
      }
      (flatten(&written.items)? == to).then_some(parts)
    };
    // Where something is missing, the difference leaves out what its writer wrote after it, and one update for all can
    // wait as a whole for what only a part of it builds on.
    ahead(false)
      .or_else(|| ahead(true))
      .unwrap_or_else(|| self.update(block, now, new, client).into_iter().collect())
  }

  /// Encoded documents for a snapshot.
  pub fn to_saved(&self) -> SavedTextDocs {
    let mut docs = BTreeMap::new();
    let mut waiting = BTreeMap::new();
    for (b, d) in &self.docs {
      let saved = d.saved();
      docs.insert(*b, crate::points::base64(&saved.state));
      if !saved.updates.is_empty() {
        waiting.insert(*b, saved.updates.iter().map(|u| crate::points::base64(u)).collect());
      }
    }
    SavedTextDocs {
      docs,
      waiting,
      generations: self.generations.iter().map(|(b, g)| (*b, *g)).collect(),
    }
  }

  pub fn from_saved(saved: SavedTextDocs) -> Self {
    let docs = saved
      .docs
      .into_iter()
      .filter_map(|(b, s)| {
        let g = saved.generations.get(&b).copied().unwrap_or(0);
        let updates = saved.waiting.get(&b).into_iter().flatten();
        let doc = Waiting {
          state: crate::points::unbase64(&s)?,
          updates: updates.map(|u| crate::points::unbase64(u)).collect::<Option<_>>()?,
        };
        Some((b, Arc::new(TextDoc::load(doc, g, new_doc(random_client()))?)))
      })
      .collect();
    Self {
      docs,
      generations: saved.generations.into_iter().collect(),
    }
  }
}

/// [`TextDocs`] as stored in a snapshot.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SavedTextDocs {
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  docs: BTreeMap<BlockId, String>,
  /// Updates after the state in `docs`, of documents that miss an update between them.
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  waiting: BTreeMap<BlockId, Vec<String>>,
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  generations: BTreeMap<BlockId, u32>,
}

fn chars(chunks: &[Chunk]) -> impl DoubleEndedIterator<Item = (char, &Chunk)> {
  chunks.iter().flat_map(|c| c.text.chars().map(move |ch| (ch, c)))
}

#[cfg(test)]
mod tests {
  use super::*;

  /// Work whose size is that of the whole text.
  #[derive(Clone, Copy, Debug, Default, PartialEq)]
  pub(super) struct Counts {
    pub(super) encoded: usize,
    pub(super) read: usize,
    /// Paragraphs.
    pub(super) flattened: usize,
    /// Writers, short ones too.
    pub(super) freed: usize,
  }

  thread_local! {
    static COUNTS: std::cell::Cell<Counts> = const { std::cell::Cell::new(Counts { encoded: 0, read: 0, flattened: 0, freed: 0 }) };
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
        now = docs.apply(block, &now, update).unwrap();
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
        behind = ahead.apply(block, &behind, update).unwrap();
      }
      assert_eq!(behind.plain_text(), shown);
      // all but the first file is gone again when this is written
      let typed = content(typed, id);
      let base = ahead.base_with(block, BaseText::Own(behind.clone()));
      let (mut docs, mut now) = (docs.clone(), one.clone());
      for update in docs.update_from(block, &one, &base, &typed, 9) {
        now = docs.apply(block, &now, &update).unwrap();
      }
      assert_eq!(now, typed);
      for update in updates[1..].iter().chain(others) {
        now = docs.apply(block, &now, update).unwrap();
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
        if flatten(&got.items).map(|c| styled(&c)) != flatten(&new.items).map(|c| styled(&c)) {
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
        assert_eq!(
          flatten(&peer_now.items).map(|c| styled(&c)),
          flatten(&now.items).map(|c| styled(&c)),
          "round {round} peer replay diverged"
        );
      }
    }
    let first = wrong
      .iter()
      .min_by_key(|w| flatten(&w.2.items).unwrap().len() + flatten(&w.3.items).unwrap().len());
    assert!(
      wrong.is_empty(),
      "{} of 300 wrong, one of them: {first:#?}",
      wrong.len()
    );
  }

  fn styled(chunks: &[Chunk]) -> Vec<(char, String)> {
    chars(chunks).map(|(c, chunk)| (c, chunk.value.clone())).collect()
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
