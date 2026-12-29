//! The local snapshot cache (format 4): little-endian binary files, each starting with a 4-byte magic and the format
//! and ending with the SHA-256 of everything before it. Ink points use the packed point codec, other block contents
//! and bookkeeping are length-prefixed JSON. Any truncation, unknown value or hash mismatch makes a file unusable;
//! nothing here panics on bad input.
//!
//! ```text
//! v4/<device>/
//!   index.bin                       notebook state without blocks, written last
//!   blocks.<hash16>.bin             (block, page) pairs sorted by block
//!   pages/<page>.<hash16>.bin       blocks, text documents and conflict bookkeeping of one page, or of deleted blocks
//!   staged/<time>-<id>/<page>.bin   a changed page one process moved out of memory before the next snapshot
//! ```
#![cfg_attr(
  not(test),
  deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)
)]

use oxnote_core::hash::Sha256;
use oxnote_core::ink::packed;
use oxnote_core::{BlockContent, BlockId, Color, ContentHash, InkContent, InkTool, PageId, Point, Stroke, StrokeId};
use uuid::Uuid;

use crate::conflict::{IdMap, PageConflicts};
use crate::state::{BlockState, PageData};
use crate::stroke_index::StrokeIndex;
use crate::text::{SavedTextDocs, TextDocs};

pub(crate) const INDEX_MAGIC: &[u8; 4] = b"OXNI";
pub(crate) const BLOCKS_MAGIC: &[u8; 4] = b"OXNB";
pub(crate) const PAGE_MAGIC: &[u8; 4] = b"OXNP";
const HASH_LEN: usize = 32;
const BLOCK_ENTRY: usize = 32;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub(crate) enum CodecError {
  #[error("truncated")]
  Truncated,
  #[error("not a {0} file")]
  Magic(&'static str),
  #[error("cache format {0}")]
  Format(u32),
  #[error("checksum mismatch")]
  Checksum,
  #[error("bad value: {0}")]
  Value(String),
  #[error("{0} bytes left over")]
  Trailing(usize),
}

/// The first 16 hex digits of a hash, used in file names.
pub(crate) fn hash16(hash: &ContentHash) -> String {
  hash.0.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

struct Writer(Vec<u8>);

impl Writer {
  fn new(magic: &[u8; 4]) -> Self {
    let mut w = Writer(Vec::new());
    w.0.extend_from_slice(magic);
    w.u32(crate::store::SNAPSHOT_FORMAT);
    w
  }

  fn u8(&mut self, v: u8) {
    self.0.push(v);
  }

  fn u32(&mut self, v: u32) {
    self.0.extend_from_slice(&v.to_le_bytes());
  }

  fn len(&mut self, n: usize) {
    self.u32(u32::try_from(n).unwrap_or(u32::MAX));
  }

  fn f32(&mut self, v: f32) {
    self.0.extend_from_slice(&v.to_le_bytes());
  }

  fn id(&mut self, id: Uuid) {
    self.0.extend_from_slice(id.as_bytes());
  }

  fn bytes(&mut self, b: &[u8]) {
    self.len(b.len());
    self.0.extend_from_slice(b);
  }

  fn json<T: serde::Serialize>(&mut self, v: &T) -> Result<(), CodecError> {
    let b = serde_json::to_vec(v).map_err(|e| CodecError::Value(e.to_string()))?;
    self.bytes(&b);
    Ok(())
  }

  fn finish(self) -> Vec<u8> {
    self.finish_hashed().0
  }

  /// With the hash of the whole file.
  fn finish_hashed(mut self) -> (Vec<u8>, ContentHash) {
    let mut hash = Sha256::default();
    let own = hash.finish(&self.0);
    self.0.extend_from_slice(&own);
    let all = ContentHash(hash.finish(&self.0));
    (self.0, all)
  }
}

struct Reader<'a> {
  data: &'a [u8],
  pos: usize,
}

impl<'a> Reader<'a> {
  /// Checks magic, format and checksum; reads the payload after the header.
  fn open(bytes: &'a [u8], magic: &[u8; 4], what: &'static str) -> Result<Self, CodecError> {
    let r = Self::open_known(bytes, magic, what)?;
    if ContentHash::of(r.data).0 != bytes.get(r.data.len()..).unwrap_or_default() {
      return Err(CodecError::Checksum);
    }
    Ok(r)
  }

  /// [`Reader::open`] of a file whose own hash was compared already.
  fn open_known(bytes: &'a [u8], magic: &[u8; 4], what: &'static str) -> Result<Self, CodecError> {
    let split = bytes.len().checked_sub(HASH_LEN).ok_or(CodecError::Truncated)?;
    let (payload, _) = bytes.split_at(split);
    if payload.get(..4) != Some(&magic[..]) {
      return Err(CodecError::Magic(what));
    }
    let mut r = Reader { data: payload, pos: 4 };
    let format = r.u32()?;
    if format != crate::store::SNAPSHOT_FORMAT {
      return Err(CodecError::Format(format));
    }
    Ok(r)
  }

  fn take(&mut self, n: usize) -> Result<&'a [u8], CodecError> {
    let end = self.pos.checked_add(n).ok_or(CodecError::Truncated)?;
    let out = self.data.get(self.pos..end).ok_or(CodecError::Truncated)?;
    self.pos = end;
    Ok(out)
  }

  fn u8(&mut self) -> Result<u8, CodecError> {
    Ok(self.take(1)?.first().copied().unwrap_or(0))
  }

  fn flag(&mut self, what: &str) -> Result<bool, CodecError> {
    match self.u8()? {
      0 => Ok(false),
      1 => Ok(true),
      v => Err(CodecError::Value(format!("{what} {v}"))),
    }
  }

  fn u32(&mut self) -> Result<u32, CodecError> {
    let b: [u8; 4] = self.take(4)?.try_into().map_err(|_| CodecError::Truncated)?;
    Ok(u32::from_le_bytes(b))
  }

  /// A count of items that take at least `min` bytes each, checked against what is left.
  fn count(&mut self, min: usize) -> Result<usize, CodecError> {
    let n = self.u32()? as usize;
    if n.saturating_mul(min.max(1)) > self.data.len() - self.pos {
      return Err(CodecError::Truncated);
    }
    Ok(n)
  }

  fn f32(&mut self) -> Result<f32, CodecError> {
    let b: [u8; 4] = self.take(4)?.try_into().map_err(|_| CodecError::Truncated)?;
    Ok(f32::from_le_bytes(b))
  }

  fn id(&mut self) -> Result<Uuid, CodecError> {
    let b: [u8; 16] = self.take(16)?.try_into().map_err(|_| CodecError::Truncated)?;
    Ok(Uuid::from_bytes(b))
  }

  fn hash(&mut self) -> Result<ContentHash, CodecError> {
    let b: [u8; 32] = self.take(32)?.try_into().map_err(|_| CodecError::Truncated)?;
    Ok(ContentHash(b))
  }

  fn bytes(&mut self) -> Result<&'a [u8], CodecError> {
    let n = self.u32()? as usize;
    self.take(n)
  }

  fn str(&mut self) -> Result<String, CodecError> {
    let b = self.bytes()?;
    String::from_utf8(b.to_vec()).map_err(|e| CodecError::Value(e.to_string()))
  }

  fn json<T: serde::de::DeserializeOwned>(&mut self) -> Result<T, CodecError> {
    let b = self.bytes()?;
    serde_json::from_slice(b).map_err(|e| CodecError::Value(e.to_string()))
  }

  fn end(&self) -> Result<(), CodecError> {
    match self.data.len() - self.pos {
      0 => Ok(()),
      n => Err(CodecError::Trailing(n)),
    }
  }
}

/// Ink blocks get the binary form, every other block the store's JSON.
const KIND_INK: u8 = 0;
const KIND_JSON: u8 = 1;

/// `JSON` wrapper for a block through the store's compact mirror types.
#[derive(serde::Serialize, serde::Deserialize)]
struct JsonBlock(#[serde(with = "crate::compact::BlockDef")] oxnote_core::Block);

fn tool_byte(t: InkTool) -> u8 {
  match t {
    InkTool::Pen => 0,
    InkTool::Pencil => 1,
    InkTool::Highlighter => 2,
  }
}

fn tool_of(b: u8) -> Result<InkTool, CodecError> {
  match b {
    0 => Ok(InkTool::Pen),
    1 => Ok(InkTool::Pencil),
    2 => Ok(InkTool::Highlighter),
    _ => Err(CodecError::Value(format!("ink tool {b}"))),
  }
}

/// The erased strokes in order, each with how many of the block's strokes are between it and the one before.
fn encode_gone(w: &mut Writer, index: Option<&StrokeIndex>, strokes: &[Stroke]) {
  let gone = index.map(|i| i.gone_in(strokes)).unwrap_or_default();
  w.len(gone.len());
  let mut before = 0;
  for (at, id) in gone {
    w.len(at - before);
    w.id(id.0);
    before = at;
  }
}

fn decode_gone(r: &mut Reader, strokes: &[Stroke]) -> Result<Option<StrokeIndex>, CodecError> {
  let n = r.count(17)?;
  let mut gone = Vec::with_capacity(n);
  let mut at = 0usize;
  for _ in 0..n {
    at = at.saturating_add(r.u32()? as usize);
    if at > strokes.len() {
      return Err(CodecError::Value("place of an erased stroke".into()));
    }
    gone.push((at, StrokeId(r.id()?)));
  }
  Ok((n > 0).then(|| StrokeIndex::new(strokes, &gone)))
}

/// A page file (also the form of a staged page) and its hash.
pub(crate) fn encode_page(id: PageId, data: &PageData) -> Result<(Vec<u8>, ContentHash), CodecError> {
  let mut w = Writer::new(PAGE_MAGIC);
  w.id(id.0);
  w.u8(u8::from(data.trash));
  let mut blocks: Vec<_> = data.blocks.iter().collect();
  blocks.sort_unstable_by_key(|(b, _)| **b);
  w.len(blocks.len());
  for (bid, b) in blocks {
    w.id(bid.0);
    w.bytes(b.page.0.as_bytes());
    w.bytes(b.pos.as_bytes());
    match &b.block.content {
      BlockContent::Ink(ink) => {
        w.u8(KIND_INK);
        w.f32(b.block.position.x);
        w.f32(b.block.position.y);
        w.json(&b.block.size)?;
        w.json(&b.block.anchor)?;
        w.len(ink.strokes.len());
        for s in &ink.strokes {
          w.id(s.id.0);
          w.u8(tool_byte(s.tool));
          w.0.extend_from_slice(&[s.color.r, s.color.g, s.color.b, s.color.a]);
          w.f32(s.width);
          w.u8(u8::from(s.fit_to_curve) | (u8::from(s.flat_ends) << 1));
          w.bytes(&packed::encode_raw(&s.points));
        }
        encode_gone(&mut w, data.stroke_index(*bid), &ink.strokes);
      }
      _ => {
        w.u8(KIND_JSON);
        w.json(&JsonBlock(b.block.clone()))?;
      }
    }
  }
  let mut moved: Vec<_> = data.moved().iter().collect();
  moved.sort_unstable();
  w.len(moved.len());
  for (stroke, block) in moved {
    w.id(stroke.0);
    w.id(block.0);
  }
  w.json(&data.texts.to_saved())?;
  w.json(&data.conflicts)?;
  Ok(w.finish_hashed())
}

/// A page file whose hash was compared already.
pub(crate) fn decode_page(bytes: &[u8]) -> Result<(PageId, PageData), CodecError> {
  let mut r = Reader::open_known(bytes, PAGE_MAGIC, "page")?;
  let page = PageId(r.id()?);
  let trash = r.flag("trash")?;
  let n = r.count(16)?;
  let mut blocks = IdMap::with_capacity_and_hasher(n, Default::default());
  let mut indexes = IdMap::default();
  for _ in 0..n {
    let id = BlockId(r.id()?);
    let on: [u8; 16] = r
      .bytes()?
      .try_into()
      .map_err(|_| CodecError::Value("block page".into()))?;
    let on = PageId(Uuid::from_bytes(on));
    let pos = r.str()?;
    let block = match r.u8()? {
      KIND_INK => {
        let position = Point::new(r.f32()?, r.f32()?);
        let size = r.json()?;
        let anchor = r.json()?;
        let count = r.count(16)?;
        let mut strokes = Vec::with_capacity(count);
        for _ in 0..count {
          let sid = StrokeId(r.id()?);
          let tool = tool_of(r.u8()?)?;
          let c = r.take(4)?;
          let color = match c {
            [r, g, b, a] => Color {
              r: *r,
              g: *g,
              b: *b,
              a: *a,
            },
            _ => return Err(CodecError::Truncated),
          };
          let width = r.f32()?;
          let flags = r.u8()?;
          if flags & !0b11 != 0 {
            return Err(CodecError::Value(format!("stroke flags {flags}")));
          }
          let fit_to_curve = flags & 1 != 0;
          let flat_ends = flags & 2 != 0;
          let points = packed::decode_raw(r.bytes()?).map_err(|e| CodecError::Value(e.to_string()))?;
          strokes.push(Stroke {
            id: sid,
            tool,
            color,
            width,
            fit_to_curve,
            flat_ends,
            points,
          });
        }
        indexes.extend(decode_gone(&mut r, &strokes)?.map(|i| (id, i)));
        oxnote_core::Block {
          id,
          position,
          size,
          anchor,
          content: BlockContent::Ink(InkContent { strokes }),
        }
      }
      KIND_JSON => {
        let JsonBlock(block) = r.json()?;
        if block.id != id || matches!(block.content, BlockContent::Ink(_)) {
          return Err(CodecError::Value("block id or kind".into()));
        }
        block
      }
      k => return Err(CodecError::Value(format!("block kind {k}"))),
    };
    if (on != page && !trash) || blocks.insert(id, BlockState { page: on, pos, block }).is_some() {
      return Err(CodecError::Value("block page or duplicate block".into()));
    }
  }
  let n = r.count(32)?;
  let moved = (0..n).map(|_| Ok((StrokeId(r.id()?), BlockId(r.id()?))));
  let moved: IdMap<StrokeId, BlockId> = moved.collect::<Result<_, CodecError>>()?;
  let texts: SavedTextDocs = r.json()?;
  let conflicts: PageConflicts = r.json()?;
  r.end()?;
  let mut data = PageData::from_parts(blocks, indexes, moved, TextDocs::from_saved(texts), conflicts);
  data.trash = trash;
  Ok((page, data))
}

/// `blocks.<hash16>.bin`: every block's page, sorted by block.
pub(crate) fn encode_blocks(entries: &mut [(BlockId, PageId)]) -> Vec<u8> {
  entries.sort_unstable_by_key(|(b, _)| *b);
  let mut w = Writer::new(BLOCKS_MAGIC);
  w.len(entries.len());
  for (b, p) in entries.iter() {
    w.id(b.0);
    w.id(p.0);
  }
  w.finish()
}

/// A checked blocks file, searched in place.
pub(crate) struct BlockIndex {
  bytes: Vec<u8>,
  count: usize,
}

const BLOCKS_START: usize = 12;

impl BlockIndex {
  pub(crate) fn decode(bytes: Vec<u8>) -> Result<Self, CodecError> {
    let mut r = Reader::open(&bytes, BLOCKS_MAGIC, "blocks")?;
    let count = r.count(BLOCK_ENTRY)?;
    r.take(count * BLOCK_ENTRY)?;
    r.end()?;
    let index = BlockIndex { bytes, count };
    // sorted and without duplicates, so the binary search is sound
    let mut prev: Option<BlockId> = None;
    for (b, _) in index.iter() {
      if prev.is_some_and(|p| p >= b) {
        return Err(CodecError::Value("blocks not sorted".into()));
      }
      prev = Some(b);
    }
    Ok(index)
  }

  fn entry(&self, i: usize) -> Option<(BlockId, PageId)> {
    let start = BLOCKS_START + i * BLOCK_ENTRY;
    let e = self.bytes.get(start..start + BLOCK_ENTRY)?;
    let (b, p) = e.split_at(16);
    Some((
      BlockId(Uuid::from_bytes(b.try_into().ok()?)),
      PageId(Uuid::from_bytes(p.try_into().ok()?)),
    ))
  }

  pub(crate) fn iter(&self) -> impl Iterator<Item = (BlockId, PageId)> + '_ {
    (0..self.count).filter_map(|i| self.entry(i))
  }

  pub(crate) fn get(&self, id: BlockId) -> Option<PageId> {
    let (mut lo, mut hi) = (0, self.count);
    while lo < hi {
      let mid = lo + (hi - lo) / 2;
      let (b, p) = self.entry(mid)?;
      match b.cmp(&id) {
        std::cmp::Ordering::Less => lo = mid + 1,
        std::cmp::Ordering::Greater => hi = mid,
        std::cmp::Ordering::Equal => return Some(p),
      }
    }
    None
  }
}

/// The parts of `index.bin`: the JSON head (the store's own struct), deleted ids, page file hashes and the hash of
/// the blocks file.
pub(crate) struct IndexParts {
  pub(crate) head: Vec<u8>,
  pub(crate) deleted: Vec<Uuid>,
  /// Of the blocks that were brought back once ([`crate::Envelope::turn`]).
  pub(crate) turns: Vec<(Uuid, u32)>,
  pub(crate) pages: Vec<(PageId, ContentHash)>,
  pub(crate) blocks: Option<ContentHash>,
}

pub(crate) fn encode_index(parts: &IndexParts) -> Vec<u8> {
  let mut w = Writer::new(INDEX_MAGIC);
  w.bytes(&parts.head);
  w.len(parts.deleted.len());
  for id in &parts.deleted {
    w.id(*id);
  }
  w.len(parts.turns.len());
  for (id, turn) in &parts.turns {
    w.id(*id);
    w.u32(*turn);
  }
  w.len(parts.pages.len());
  for (p, h) in &parts.pages {
    w.id(p.0);
    w.0.extend_from_slice(&h.0);
  }
  match &parts.blocks {
    Some(h) => {
      w.u8(1);
      w.0.extend_from_slice(&h.0);
    }
    None => w.u8(0),
  }
  w.finish()
}

pub(crate) fn decode_index(bytes: &[u8]) -> Result<IndexParts, CodecError> {
  let mut r = Reader::open(bytes, INDEX_MAGIC, "index")?;
  let head = r.bytes()?.to_vec();
  let n = r.count(16)?;
  let mut deleted = Vec::with_capacity(n);
  for _ in 0..n {
    deleted.push(r.id()?);
  }
  let n = r.count(20)?;
  let mut turns = Vec::with_capacity(n);
  for _ in 0..n {
    turns.push((r.id()?, r.u32()?));
  }
  let n = r.count(48)?;
  let mut pages = Vec::with_capacity(n);
  for _ in 0..n {
    pages.push((PageId(r.id()?), r.hash()?));
  }
  let blocks = match r.u8()? {
    0 => None,
    1 => Some(r.hash()?),
    v => return Err(CodecError::Value(format!("blocks flag {v}"))),
  };
  r.end()?;
  Ok(IndexParts {
    head,
    deleted,
    turns,
    pages,
    blocks,
  })
}

/// Exercise the three binary readers with fresh headers and checksums for every mutated payload.
#[cfg(feature = "fuzzing")]
pub fn fuzz_cache_payload(payload: &[u8]) {
  let file = |magic| {
    let mut w = Writer::new(magic);
    w.0.extend_from_slice(payload);
    w.finish()
  };
  let bytes = file(INDEX_MAGIC);
  if let Ok(parts) = decode_index(&bytes) {
    assert_eq!(encode_index(&parts), bytes);
  }
  if let Ok(index) = BlockIndex::decode(file(BLOCKS_MAGIC)) {
    let mut entries: Vec<_> = index.iter().collect();
    for &(id, page) in &entries {
      assert_eq!(index.get(id), Some(page));
    }
    assert_eq!(encode_blocks(&mut entries), index.bytes);
  }
  if let Ok((id, page)) = decode_page(&file(PAGE_MAGIC)) {
    // Block order and JSON spelling can change on write. Compare the decoded page instead.
    let back = encode_page(id, &page).and_then(|(bytes, _)| decode_page(&bytes));
    assert!(back.is_ok_and(|(other, data)| {
      other == id
        && data.order() == page.order()
        && data.counts() == page.counts()
        && data.ink_points() == page.ink_points()
    }));
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use oxnote_core::{Anchor, Block, InkPoint, Size, StrokePoints};

  fn page_data(page: PageId) -> PageData {
    let ink = Block {
      id: BlockId::new(),
      position: Point::new(1.5, -2.25),
      size: Some(Size::new(3.0, 4.0)),
      anchor: Some(Anchor::Block { block: BlockId::new() }),
      content: BlockContent::Ink(InkContent {
        strokes: vec![Stroke {
          id: StrokeId::new(),
          tool: InkTool::Highlighter,
          color: Color::rgb(1, 2, 3),
          width: 2.5,
          fit_to_curve: true,
          flat_ends: false,
          points: StrokePoints::from(vec![InkPoint::new(0.0, 0.0), InkPoint::with_pressure(1.0, 2.0, 0.5)]),
        }],
      }),
    };
    let (id, BlockContent::Ink(InkContent { strokes })) = (ink.id, ink.content.clone()) else {
      unreachable!()
    };
    let text = Block::new(
      Point::new(9.0, 9.0),
      BlockContent::Text(oxnote_core::TextContent::default()),
    );
    let blocks = [ink, text]
      .into_iter()
      .enumerate()
      .map(|(i, block)| {
        (
          block.id,
          BlockState {
            page,
            pos: format!("a{i}"),
            block,
          },
        )
      })
      .collect();
    let gone = [(0, StrokeId::new()), (0, StrokeId::new()), (1, StrokeId::new())];
    let indexes = IdMap::from_iter([(id, StrokeIndex::new(&strokes, &gone))]);
    let deleted = BlockId::new();
    let moved = IdMap::from_iter([(StrokeId::new(), deleted), (StrokeId::new(), id)]);
    PageData::from_parts(blocks, indexes, moved, TextDocs::default(), PageConflicts::default())
  }

  #[test]
  fn page_round_trips_and_rejects_damage() {
    let page = PageId::new();
    let data = page_data(page);
    let (bytes, hash) = encode_page(page, &data).unwrap();
    assert_eq!(hash, ContentHash::of(&bytes));
    assert_eq!(bytes, encode_page(page, &data).unwrap().0, "deterministic");
    let (id, back) = decode_page(&bytes).unwrap();
    assert_eq!(id, page);
    assert_eq!(back.blocks, data.blocks);
    assert_eq!(back.counts(), data.counts());
    assert_eq!(back.moved(), data.moved());
    let ink = data
      .blocks
      .iter()
      .find(|(_, b)| matches!(b.block.content, BlockContent::Ink(_)));
    let ink = *ink.unwrap().0;
    assert_eq!(back.stroke_order(ink).unwrap().len(), 4);
    assert_eq!(back.stroke_order(ink), data.stroke_order(ink));
    assert!(crate::Store::<crate::MemoryStorage>::decode_cached_page(&bytes, hash).is_some());
    for cut in 0..bytes.len() {
      assert!(decode_page(&bytes[..cut]).is_err(), "cut at {cut}");
    }
    for i in 0..bytes.len() {
      let mut bad = bytes.clone();
      bad[i] ^= 0x10;
      let read = crate::Store::<crate::MemoryStorage>::decode_cached_page(&bad, hash);
      assert!(read.is_none(), "flip at {i}");
      // what no hash protects any more must not panic either
      let _ = decode_page(&bad);
    }
  }

  #[test]
  fn a_trash_page_has_blocks_of_other_pages() {
    let mut data = page_data(PageId::new());
    let id = PageId::new();
    assert!(decode_page(&encode_page(id, &data).unwrap().0).is_err());
    data.trash = true;
    let (_, back) = decode_page(&encode_page(id, &data).unwrap().0).unwrap();
    assert!(back.trash);
    assert_eq!(back.blocks, data.blocks);
  }

  #[test]
  fn blocks_index_finds_every_block() {
    let mut entries: Vec<(BlockId, PageId)> = (0..50).map(|_| (BlockId::new(), PageId::new())).collect();
    let bytes = encode_blocks(&mut entries);
    let index = BlockIndex::decode(bytes.clone()).unwrap();
    for (b, p) in &entries {
      assert_eq!(index.get(*b), Some(*p));
    }
    assert_eq!(index.get(BlockId::new()), None);
    assert_eq!(index.iter().count(), 50);
    for cut in 0..bytes.len() {
      assert!(BlockIndex::decode(bytes[..cut].to_vec()).is_err());
    }
  }

  #[test]
  fn index_round_trips() {
    let parts = IndexParts {
      head: b"{}".to_vec(),
      deleted: vec![Uuid::from_u128(1)],
      turns: vec![(Uuid::from_u128(1), 3), (Uuid::from_u128(4), 2)],
      pages: vec![(PageId(Uuid::from_u128(2)), ContentHash::of(b"x"))],
      blocks: Some(ContentHash::of(b"y")),
    };
    let bytes = encode_index(&parts);
    let back = decode_index(&bytes).unwrap();
    assert_eq!(
      (back.head, back.deleted, back.turns, back.pages, back.blocks),
      (parts.head, parts.deleted, parts.turns, parts.pages, parts.blocks)
    );
    assert!(decode_index(&bytes[..bytes.len() - 1]).is_err());
    assert_eq!(decode_index(b"garbage").err(), Some(CodecError::Truncated));
  }
}
