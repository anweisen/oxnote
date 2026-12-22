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
use std::sync::Arc;

use oxnote_core::{BlockId, Paragraph, TextContent, TextItem, TextRun, TextStyle};
use serde::{Deserialize, Serialize};
use yrs::types::text::{Diff, YChange};
use yrs::updates::decoder::Decode;
use yrs::{Any, Doc, GetString, Out, ReadTxn, StateVector, Text, TextRef, Transact, Update};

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

/// The content as chunks, or `None` if it holds anything but paragraphs.
fn flatten(content: &TextContent) -> Option<Vec<Chunk>> {
  let mut out = Vec::new();
  for item in &content.items {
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
  flatten(content).is_some()
}

fn read(text: &TextRef, txn: &impl ReadTxn) -> TextContent {
  let mut items = Vec::new();
  let mut runs: Vec<TextRun> = Vec::new();
  for Diff { insert, attributes, .. } in text.diff(txn, YChange::identity) {
    let Out::Any(Any::String(s)) = insert else { continue };
    let attr = |k: &str| match attributes.as_ref().and_then(|a| a.get(k)) {
      Some(Any::String(v)) => Some(v.clone()),
      _ => None,
    };
    let mut rest: &str = &s;
    while !rest.is_empty() {
      let (piece, newline) = match rest.find('\n') {
        Some(i) => (&rest[..i], true),
        None => (rest, false),
      };
      if !piece.is_empty() {
        let run: RunAttr = attr("s")
          .and_then(|v| serde_json::from_str(&v).ok())
          .unwrap_or(RunAttr {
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
        let mut p: Paragraph = attr("p")
          .and_then(|v| serde_json::from_str(&v).ok())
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

fn base_client(block: BlockId, generation: u32) -> u64 {
  // FNV-1a over the block id and generation; only has to differ between bases and from device ids
  let mut h: u64 = 0xcbf2_9ce4_8422_2325;
  for b in block.0.as_bytes().iter().chain(&generation.to_le_bytes()) {
    h = (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3);
  }
  h & ((1 << 53) - 1)
}

/// A device's client id in text documents.
pub fn device_client(device: uuid::Uuid) -> u64 {
  (device.as_u64_pair().1 & ((1 << 53) - 1)) | 1
}

/// The text document of one block.
pub struct TextDoc {
  doc: Doc,
  generation: u32,
}

impl TextDoc {
  /// The deterministic base for `content` (which must be mergeable).
  fn base(block: BlockId, generation: u32, content: &TextContent) -> Option<Self> {
    let chunks = flatten(content)?;
    let doc = Doc::with_client_id(base_client(block, generation));
    let text = doc.get_or_insert_text(TEXT);
    {
      let mut txn = doc.transact_mut();
      for c in &chunks {
        let at = text.len(&txn);
        text.insert_with_attributes(&mut txn, at, &c.text, attrs(c));
      }
    }
    Some(Self { doc, generation })
  }

  fn content(&self) -> TextContent {
    let text = self.doc.get_or_insert_text(TEXT);
    read(&text, &self.doc.transact())
  }

  fn encode(&self) -> Vec<u8> {
    self.doc.transact().encode_state_as_update_v1(&StateVector::default())
  }

  fn decode(state: &[u8], generation: u32) -> Option<Self> {
    let doc = Doc::new();
    doc.get_or_insert_text(TEXT);
    doc.transact_mut().apply_update(Update::decode_v1(state).ok()?).ok()?;
    Some(Self { doc, generation })
  }
}

impl Clone for TextDoc {
  #[expect(
    clippy::expect_used,
    reason = "a document always decodes the state it encoded itself"
  )]
  fn clone(&self) -> Self {
    Self::decode(&self.encode(), self.generation).expect("a document decodes its own state")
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

impl TextDocs {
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
    // yrs panics on some malformed updates (found by the garbage test); a log line from another device must not take
    // the app down, and a half-applied update must not stay. wasm32 cannot catch panics: there it aborts.
    let before = doc.encode();
    let applied = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
      let update = Update::decode_v1(update).ok()?;
      doc.doc.transact_mut().apply_update(update).ok()
    }));
    match applied {
      Ok(Some(())) => Some(doc.content()),
      Ok(None) => None,
      Err(_) => {
        let generation = doc.generation;
        *doc = TextDoc::decode(&before, generation)?;
        None
      }
    }
  }

  /// The update that turns `block`'s text (now `old`) into `new`, written as `client`; `None` if either content
  /// cannot merge (the caller replaces the content as a whole then) or nothing changed.
  pub fn update(&self, block: BlockId, old: &TextContent, new: &TextContent, client: u64) -> Option<Vec<u8>> {
    let (from, to) = (flatten(old)?, flatten(new)?);
    let generation = self.generations.get(&block).copied().unwrap_or(0);
    let current = match self.docs.get(&block) {
      Some(d) => d.encode(),
      None => TextDoc::base(block, generation, old)?.encode(),
    };
    let doc = Doc::with_client_id(client);
    let text = doc.get_or_insert_text(TEXT);
    doc
      .transact_mut()
      .apply_update(Update::decode_v1(&current).ok()?)
      .ok()?;
    let before = doc.transact().state_vector();
    if text.get_string(&doc.transact()) != chars(&from).iter().map(|c| c.0).collect::<String>() {
      // the document and `old` disagree (should not happen): replace as a whole
      return None;
    }
    let (a, b) = (chars(&from), chars(&to));
    // a character matches when it and its attribute match; which chunk it came from does not matter
    let same = |x: &(char, &Chunk), y: &(char, &Chunk)| x.0 == y.0 && x.1.key == y.1.key && x.1.value == y.1.value;
    let prefix = a.iter().zip(&b).take_while(|(x, y)| same(x, y)).count();
    let max_suffix = a.len().min(b.len()) - prefix;
    let suffix = a
      .iter()
      .rev()
      .zip(b.iter().rev())
      .take(max_suffix)
      .take_while(|(x, y)| same(x, y))
      .count();
    if prefix == a.len() && prefix == b.len() {
      return None;
    }
    let byte_at = |cs: &[(char, &Chunk)], n: usize| cs.iter().take(n).map(|c| c.0.len_utf8()).sum::<usize>() as u32;
    {
      let mut txn = doc.transact_mut();
      let start = byte_at(&a, prefix);
      let removed = byte_at(&a, a.len() - suffix) - start;
      if removed > 0 {
        text.remove_range(&mut txn, start, removed);
      }
      let mut at = start;
      let mut i = prefix;
      let end = b.len() - suffix;
      while let Some(&(_, chunk)) = b.get(i).filter(|_| i < end) {
        let mut s = String::new();
        while let Some(&(c, _)) = b.get(i).filter(|x| i < end && std::ptr::eq(x.1, chunk)) {
          s.push(c);
          i += 1;
        }
        text.insert_with_attributes(&mut txn, at, &s, attrs(chunk));
        at += s.len() as u32;
      }
    }
    Some(doc.transact().encode_state_as_update_v1(&before))
  }

  /// Encoded documents for a snapshot.
  pub fn to_saved(&self) -> SavedTextDocs {
    SavedTextDocs {
      docs: self
        .docs
        .iter()
        .map(|(b, d)| (*b, crate::points::base64(&d.encode())))
        .collect(),
      generations: self.generations.iter().map(|(b, g)| (*b, *g)).collect(),
    }
  }

  pub fn from_saved(saved: SavedTextDocs) -> Self {
    let docs = saved
      .docs
      .into_iter()
      .filter_map(|(b, s)| {
        let g = saved.generations.get(&b).copied().unwrap_or(0);
        Some((b, Arc::new(TextDoc::decode(&crate::points::unbase64(&s)?, g)?)))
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
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  generations: BTreeMap<BlockId, u32>,
}

fn chars(chunks: &[Chunk]) -> Vec<(char, &Chunk)> {
  chunks
    .iter()
    .flat_map(|c| c.text.chars().map(move |ch| (ch, c)))
    .collect()
}

#[cfg(test)]
mod tests {
  use super::*;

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
}
