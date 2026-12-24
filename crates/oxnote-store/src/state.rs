//! Replay state, built by applying operations in total order. Split in two: [`MetaState`] (tree, page metadata,
//! assets, PDF documents, tombstones) is always in memory, [`PageData`] (the blocks of one page with their text
//! documents and conflict bookkeeping) is loaded per page. [`State`] holds the meta state plus the loaded pages; the
//! store loads the pages an operation touches before applying it.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::Arc;

use oxnote_core::{
  Asset, AssetId, Block, BlockContent, BlockCounts, BlockId, Color, FORMAT_VERSION, IndexEntry, IndexGroup,
  IndexSection, Notebook, NotebookId, NotebookIndex, Page, PageBackground, PageId, PageSummary, PdfDocument, Section,
  SectionEntry, SectionGroup, SectionGroupId, SectionId, Stroke, StrokeId, TextContent, TextItem,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::conflict::{IdMap, IdSet, PageConflicts};
use crate::erased::{self, Erased};
use crate::op::{Op, Patch};
use crate::text::{TextBase, TextDocs, TextId, TextRef, WriterSlot, random_client};

/// Deeper group nesting is hidden; protects the recursive walks against hostile logs.
const MAX_DEPTH: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
  Group,
  Section,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EntryState {
  pub kind: EntryKind,
  pub parent: Option<Uuid>,
  pub pos: String,
  pub name: String,
  pub color: Option<Color>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PageState {
  pub section: SectionId,
  pub pos: String,
  pub title: String,
  pub level: u8,
  pub created_ms: Option<i64>,
  pub modified_ms: Option<i64>,
  pub author: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub background: Option<PageBackground>,
  /// Of the page's blocks, kept current while they change, so the tree needs no page loaded.
  #[serde(default)]
  pub counts: BlockCounts,
  #[serde(default)]
  pub ink_points: usize,
  /// No blocks.
  #[serde(default)]
  pub empty: bool,
}

impl PageState {
  pub fn has_pdf(&self) -> bool {
    self.counts.pdf_page > 0
  }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BlockState {
  pub page: PageId,
  pub pos: String,
  #[serde(with = "crate::compact::BlockDef")]
  pub block: Block,
}

/// Everything but the blocks.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MetaState {
  pub name: String,
  pub color: Option<Color>,
  pub entries: HashMap<Uuid, EntryState>,
  pub pages: HashMap<PageId, PageState>,
  pub assets: BTreeMap<AssetId, Asset>,
  /// In order of first appearance.
  pub documents: Vec<PdfDocument>,
  /// Ids of deleted groups, sections, pages, blocks and strokes; any later operation on them is ignored.
  #[serde(skip)]
  pub deleted: IdSet<Uuid>,
}

/// The blocks whose page is one page id: blocks of a page that is deleted or not created yet are kept too, as the
/// full replay keeps them.
#[derive(Clone, Debug, Default)]
pub struct PageData {
  pub blocks: HashMap<BlockId, Arc<BlockState>>,
  /// Yrs documents of text blocks that received a `text_update`.
  pub(crate) texts: TextDocs,
  pub(crate) conflicts: PageConflicts,
  /// Stroke index per ink block, built on first mutation or lookup for blocks with many strokes, so lookup,
  /// replacement, insertion and removal stay O(1) or O(k) instead of scanning every stroke.
  stroke_pos: IdMap<BlockId, StrokePos>,
  /// Of the ink blocks that have any.
  erased: IdMap<BlockId, Arc<Erased>>,
  counts: BlockCounts,
  ink_points: usize,
  bytes: usize,
  /// Hash of the cache file this was decoded from (prefetch checks it is still current).
  pub(crate) source: Option<oxnote_core::ContentHash>,
}

/// Minimum strokes in an ink block before a `HashMap<StrokeId, usize>` lookup table pays off over a linear scan.
const STROKE_INDEX_MIN: usize = 32;

type StrokePos = IdMap<StrokeId, usize>;

fn stroke_bytes(s: &Stroke) -> usize {
  64 + s.points.len() * 10
}

/// Rough heap size of a block, for the page cache budget.
fn block_bytes(b: &BlockState) -> usize {
  let content = match &b.block.content {
    BlockContent::Ink(ink) => ink.strokes.iter().map(stroke_bytes).sum(),
    BlockContent::Text(t) => {
      let mut len = 0;
      t.walk(&mut |item| {
        if let TextItem::Paragraph(p) = item {
          len += p.runs.iter().map(|r| r.text.len()).sum::<usize>() + 1;
        }
      });
      256 + len
    }
    _ => 256,
  };
  160 + b.pos.len() + content
}

impl PageData {
  /// Built from decoded parts, with the derived numbers computed.
  pub(crate) fn from_parts(
    blocks: HashMap<BlockId, BlockState>,
    erased: IdMap<BlockId, Arc<Erased>>,
    texts: TextDocs,
    conflicts: PageConflicts,
  ) -> Self {
    let mut out = PageData {
      blocks: HashMap::new(),
      erased,
      texts,
      conflicts,
      ..Default::default()
    };
    for (id, b) in blocks {
      out.add_stats(&b);
      out.blocks.insert(id, Arc::new(b));
    }
    out
  }

  /// Share block payloads with the writer. Stroke lookup tables are only needed when editing.
  #[cfg(not(target_arch = "wasm32"))]
  pub(crate) fn snapshot(&self) -> Self {
    Self {
      blocks: self.blocks.clone(),
      erased: self.erased.clone(),
      texts: self.texts.clone(),
      conflicts: self.conflicts.clone(),
      ..Default::default()
    }
  }

  pub fn counts(&self) -> BlockCounts {
    self.counts
  }

  pub fn ink_points(&self) -> usize {
    self.ink_points
  }

  /// Approximate memory held by the page.
  pub fn approx_bytes(&self) -> usize {
    256 + self.bytes + self.erased.values().map(|e| e.bytes()).sum::<usize>()
  }

  /// The erased strokes of an ink block, if it has any.
  pub fn erased(&self, block: BlockId) -> Option<&Arc<Erased>> {
    self.erased.get(&block)
  }

  /// Before `content` takes the place of what `block` holds.
  fn replace_strokes(&mut self, block: BlockId, content: &BlockContent) {
    let old = self.blocks.get(&block).map(|b| &b.block.content);
    match (old, content) {
      (Some(BlockContent::Ink(old)), BlockContent::Ink(new)) => {
        let erased = self.erased.entry(block).or_default();
        Arc::make_mut(erased).replaced(&old.strokes, &new.strokes);
        if erased.is_empty() {
          self.erased.remove(&block);
        }
      }
      _ => {
        self.erased.remove(&block);
      }
    }
  }

  /// Nothing worth storing: no blocks, text documents or conflict bookkeeping.
  pub fn is_empty(&self) -> bool {
    self.blocks.is_empty() && self.texts.is_empty() && self.conflicts.is_empty()
  }

  /// Block ids in drawing order (order key, then id).
  pub fn order(&self) -> Vec<(&str, BlockId)> {
    let mut order: Vec<(&str, BlockId)> = self.blocks.iter().map(|(id, b)| (b.pos.as_str(), *id)).collect();
    order.sort_unstable();
    order
  }

  /// The page's blocks in drawing order.
  pub fn ordered_blocks(&self) -> Vec<Block> {
    self
      .order()
      .into_iter()
      .filter_map(|(_, id)| self.blocks.get(&id).map(|b| b.block.clone()))
      .collect()
  }

  fn add_stats(&mut self, b: &BlockState) {
    let (c, p) = b.block.counts_and_points();
    self.counts += c;
    self.ink_points += p;
    self.bytes += block_bytes(b);
  }

  fn sub_stats(&mut self, b: &BlockState) {
    let (c, p) = b.block.counts_and_points();
    self.counts -= c;
    self.ink_points = self.ink_points.saturating_sub(p);
    self.bytes = self.bytes.saturating_sub(block_bytes(b));
  }

  fn insert(&mut self, b: BlockState) {
    self.add_stats(&b);
    if let Some(old) = self.blocks.insert(b.block.id, Arc::new(b)) {
      self.sub_stats(&old);
    }
  }

  fn remove(&mut self, id: BlockId) -> Option<Arc<BlockState>> {
    let b = self.blocks.remove(&id)?;
    self.sub_stats(&b);
    self.stroke_pos.remove(&id);
    self.erased.remove(&id);
    Some(b)
  }

  /// A stroke of ink block `block` and the id of the stroke before it, using `stroke_pos` when built.
  pub fn stroke_at(&self, block: BlockId, id: StrokeId) -> Option<(Option<StrokeId>, &Stroke)> {
    let BlockContent::Ink(ink) = &self.blocks.get(&block)?.block.content else {
      return None;
    };
    let i = match self.stroke_pos.get(&block) {
      Some(map) => *map.get(&id)?,
      None => ink.strokes.iter().position(|s| s.id == id)?,
    };
    let stroke = ink.strokes.get(i)?;
    let prev = i.checked_sub(1).and_then(|j| ink.strokes.get(j)).map(|s| s.id);
    Some((prev, stroke))
  }

  /// Builds the `StrokeId -> index` lookup table for ink block `block` if it holds more than [`STROKE_INDEX_MIN`]
  /// strokes and has none yet.
  pub fn ensure_stroke_index(&mut self, block: BlockId) {
    if self.stroke_pos.contains_key(&block) {
      return;
    }
    if let Some(b) = self.blocks.get(&block)
      && let BlockContent::Ink(ink) = &b.block.content
      && ink.strokes.len() > STROKE_INDEX_MIN
    {
      let map: StrokePos = ink.strokes.iter().enumerate().map(|(i, s)| (s.id, i)).collect();
      self.stroke_pos.insert(block, map);
    }
  }

  /// Runs `f` on a block, keeping the page numbers current.
  fn edit<R>(&mut self, id: BlockId, f: impl FnOnce(&mut BlockState, &mut PageExtras<'_>) -> R) -> Option<R> {
    let mut b = self.blocks.remove(&id)?;
    self.sub_stats(&b);
    let r = f(
      Arc::make_mut(&mut b),
      &mut PageExtras {
        texts: &mut self.texts,
        stroke_pos: &mut self.stroke_pos,
      },
    );
    self.add_stats(&b);
    self.blocks.insert(id, b);
    Some(r)
  }

  /// Applies an `Op::TextUpdate` that `writer` just wrote; false if it did not (see [`TextDocs::apply_own`]).
  fn update_own_text(&mut self, id: BlockId, update: &[u8], writer: &mut WriterSlot) -> bool {
    self.edit_text(id, |texts, b| texts.apply_own(writer, b, update))
  }

  /// Applies the updates of `Op::TextUpdate`s that follow each other.
  fn update_text(&mut self, id: BlockId, updates: &[Vec<u8>]) {
    self.edit_text(id, |texts, b| {
      if let BlockContent::Text(text) = &b.block.content
        && let Some(reading) = texts.apply_all(id, text, updates)
        && let BlockContent::Text(text) = &mut Arc::make_mut(b).block.content
      {
        reading.put(text);
      }
      true
    });
  }

  /// False if there is no such block, or as `f` says.
  fn edit_text(&mut self, id: BlockId, f: impl FnOnce(&mut TextDocs, &mut Arc<BlockState>) -> bool) -> bool {
    let Some(mut b) = self.blocks.remove(&id) else {
      return false;
    };
    self.sub_stats(&b);
    let done = f(&mut self.texts, &mut b);
    self.add_stats(&b);
    self.blocks.insert(id, b);
    done
  }

  /// Updates block metadata without rescanning its content (e.g. moving a block or reflowing PDF pages).
  fn edit_meta(&mut self, id: BlockId, f: impl FnOnce(&mut BlockState)) {
    let Some(b) = self.blocks.get_mut(&id) else { return };
    let old_pos_len = b.pos.len();
    let b = Arc::make_mut(b);
    f(b);
    self.bytes = self.bytes.saturating_sub(old_pos_len) + b.pos.len();
  }

  /// Applies `Op::AddStrokes` incrementally, updating stats and `stroke_pos` without scanning the whole block.
  fn add_strokes_op(&mut self, block: BlockId, strokes: Vec<Stroke>, after: Patch<StrokeId>) {
    let Some(b) = self.blocks.get_mut(&block) else { return };
    let BlockContent::Ink(ink) = &mut Arc::make_mut(b).block.content else {
      return;
    };
    let use_index = self.stroke_pos.contains_key(&block) || ink.strokes.len() + strokes.len() > STROKE_INDEX_MIN;
    let map = if use_index {
      Some(
        self
          .stroke_pos
          .entry(block)
          .or_insert_with(|| ink.strokes.iter().enumerate().map(|(i, s)| (s.id, i)).collect()),
      )
    } else {
      None
    };
    let delta = match self.erased.get_mut(&block) {
      None => add_strokes(&mut ink.strokes, map, &mut Erased::default(), strokes, after),
      Some(erased) => {
        let e = Arc::make_mut(erased);
        let delta = add_strokes(&mut ink.strokes, map, e, strokes, after);
        if e.is_empty() {
          self.erased.remove(&block);
        }
        delta
      }
    };
    self.counts.strokes = self.counts.strokes.saturating_add_signed(delta.strokes);
    self.ink_points = self.ink_points.saturating_add_signed(delta.points);
    self.bytes = self.bytes.saturating_add_signed(delta.bytes);
  }

  /// Applies `Op::RemoveStrokes` incrementally: tail removals are O(k), middle removals touch only the suffix.
  fn remove_strokes_op(&mut self, block: BlockId, ids: Vec<StrokeId>) {
    if ids.is_empty() {
      return;
    }
    let Some(b) = self.blocks.get_mut(&block) else { return };
    let BlockContent::Ink(ink) = &mut Arc::make_mut(b).block.content else {
      return;
    };
    let use_index = self.stroke_pos.contains_key(&block) || ink.strokes.len() > STROKE_INDEX_MIN;
    let map = if use_index {
      Some(
        self
          .stroke_pos
          .entry(block)
          .or_insert_with(|| ink.strokes.iter().enumerate().map(|(i, s)| (s.id, i)).collect()),
      )
    } else {
      None
    };
    let erased = self.erased.entry(block).or_default();
    let delta = remove_strokes(&mut ink.strokes, map, Arc::make_mut(erased), ids);
    if erased.is_empty() {
      self.erased.remove(&block);
    }
    self.counts.strokes = self.counts.strokes.saturating_add_signed(delta.strokes);
    self.ink_points = self.ink_points.saturating_add_signed(delta.points);
    self.bytes = self.bytes.saturating_add_signed(delta.bytes);
  }
}

struct PageExtras<'a> {
  texts: &'a mut TextDocs,
  stroke_pos: &'a mut IdMap<BlockId, StrokePos>,
}

#[derive(Default)]
struct InkStatsDelta {
  strokes: isize,
  points: isize,
  bytes: isize,
}

/// The meta state plus the pages that are in memory.
#[derive(Debug, Default)]
pub struct State {
  pub meta: MetaState,
  pub pages: HashMap<PageId, PageData>,
  /// Page of every block in `pages`.
  block_pages: HashMap<BlockId, PageId>,
  /// For the next edit of the text block edited last.
  writer: WriterSlot,
  /// For each text typed in here the Yrs client that writes it, and its next number there: see [`State::client`].
  numbers: HashMap<TextId, (u64, u32)>,
  /// Updates of text blocks on loaded pages that are not applied yet, in order: see [`State::read_texts`].
  unread: HashMap<BlockId, Vec<Vec<u8>>>,
  /// Bytes in `unread`.
  unread_bytes: usize,
}

/// Bytes of text updates that wait to be applied at most.
const UNREAD_BYTES: usize = 1 << 20;

/// What an operation did to a block: its page before and after (`None`: did not exist, or was deleted).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Touched {
  pub(crate) block: Option<BlockId>,
  pub(crate) before: Option<PageId>,
  pub(crate) after: Option<PageId>,
}

impl State {
  /// Page of a block on a loaded page.
  pub fn block_page(&self, id: BlockId) -> Option<PageId> {
    self.block_pages.get(&id).copied()
  }

  /// Every block of the loaded pages with its page.
  pub(crate) fn loaded_blocks(&self) -> impl Iterator<Item = (BlockId, PageId)> + '_ {
    self.block_pages.iter().map(|(b, p)| (*b, *p))
  }

  /// A block on a loaded page.
  pub fn block(&self, id: BlockId) -> Option<&BlockState> {
    self.pages.get(&self.block_page(id)?)?.blocks.get(&id).map(Arc::as_ref)
  }

  /// The id of the text of a block on a loaded page.
  pub(crate) fn text_id(&self, id: BlockId) -> Option<TextId> {
    self.pages.get(&self.block_page(id)?)?.texts.id(id)
  }

  /// A stroke of a block on a loaded page and the id of the stroke before it.
  pub fn stroke_of(&self, block: BlockId, id: StrokeId) -> Option<(Option<StrokeId>, &Stroke)> {
    self.pages.get(&self.block_page(block)?)?.stroke_at(block, id)
  }

  /// The erased strokes of an ink block on a loaded page, if it has any.
  pub fn erased(&self, block: BlockId) -> Option<&Arc<Erased>> {
    self.pages.get(&self.block_page(block)?)?.erased(block)
  }

  /// Builds the stroke lookup index for `block` if it is loaded and large enough to benefit.
  pub fn ensure_stroke_index(&mut self, block: BlockId) {
    if let Some(page) = self.block_page(block)
      && let Some(data) = self.pages.get_mut(&page)
    {
      data.ensure_stroke_index(block);
    }
  }

  /// Adds a loaded page (replacing one with the same id).
  pub(crate) fn insert_page(&mut self, id: PageId, data: PageData) {
    self.remove_page(id);
    for b in data.blocks.keys() {
      self.block_pages.insert(*b, id);
    }
    self.pages.insert(id, data);
  }

  pub(crate) fn remove_page(&mut self, id: PageId) -> Option<PageData> {
    let data = self.pages.remove(&id)?;
    self.writer.forget(|b| data.blocks.contains_key(b));
    for b in data.blocks.keys() {
      if self.block_pages.get(b) == Some(&id) {
        self.block_pages.remove(b);
      }
    }
    Some(data)
  }

  fn page_mut(&mut self, id: PageId) -> &mut PageData {
    self.pages.entry(id).or_default()
  }

  /// The loaded page's data for `page`, creating empty data (for bookkeeping of a page without blocks yet).
  pub(crate) fn conflicts_mut(&mut self, page: PageId) -> &mut PageConflicts {
    &mut self.page_mut(page).conflicts
  }

  /// Mirrors a page's numbers into its [`PageState`].
  fn sync_stats(&mut self, page: PageId) {
    let (Some(ps), Some(pd)) = (self.meta.pages.get_mut(&page), self.pages.get(&page)) else {
      return;
    };
    ps.counts = pd.counts;
    ps.ink_points = pd.ink_points;
    ps.empty = pd.blocks.is_empty();
  }

  /// The Yrs client that writes to `block`: a new one for the first edit of a text, then the same as long as the text has
  /// just what that wrote. No number of a client may be used twice in a text: Yrs takes the second character for a
  /// repeat of the first. So another one goes on when an edit is not in the text, as it was never written, failed (and
  /// may be in the log all the same) or waits for others.
  fn client(
    numbers: &mut HashMap<TextId, (u64, u32)>,
    writer: &WriterSlot,
    texts: &TextDocs,
    block: BlockId,
  ) -> Option<u64> {
    if let Some(client) = writer.client(texts, block) {
      return Some(client);
    }
    let (client, next) = numbers.entry(texts.id(block)?).or_insert_with(|| (random_client(), 0));
    if texts.clock(block, *client) != *next {
      (*client, *next) = (random_client(), 0);
    }
    Some(*client)
  }

  /// The `text_update` operation that changes text block `block` to `new`; `None` when the block is not loaded or cannot
  /// merge per character (then replace the content with `update_block`) or nothing changed.
  pub fn text_update(&mut self, block: BlockId, new: &TextContent) -> Option<Op> {
    // not `State::text`, which would borrow the writer as well
    let page = self.pages.get(&self.block_page(block)?)?;
    let (old, text) = (page.blocks.get(&block)?, page.texts.id(block)?);
    let client = Self::client(&mut self.numbers, &self.writer, &page.texts, block)?;
    let update = page.texts.update_with(&mut self.writer, old, new, client)?;
    self.numbers.insert(text, (client, self.writer.clock()));
    Some(Op::TextUpdate {
      text: TextRef { block, id: text },
      update,
    })
  }

  /// Gets the next [`State::text_update`] of a long text ready on another thread.
  #[cfg(not(target_arch = "wasm32"))]
  pub(crate) fn prepare_text(&mut self, block: BlockId) {
    if let Some(page) = self.block_page(block).and_then(|p| self.pages.get(&p))
      && let Some(state) = page.blocks.get(&block)
      && self.writer.is_due(&page.texts, state)
      && let Some(client) = Self::client(&mut self.numbers, &self.writer, &page.texts, block)
    {
      self.writer.prepare(&page.texts, state, client);
    }
  }

  fn text(&self, block: BlockId) -> Option<(&TextDocs, &Arc<BlockState>, &TextContent)> {
    let page = self.pages.get(&self.block_page(block)?)?;
    let state = page.blocks.get(&block)?;
    match &state.block.content {
      BlockContent::Text(content) => Some((&page.texts, state, content)),
      _ => None,
    }
  }

  /// [`State::text_update`] for `new` typed into `base`.
  pub(crate) fn text_update_from(&mut self, block: BlockId, base: &TextBase, new: &TextContent) -> Vec<Op> {
    let Some((docs, _, now)) = self.text(block) else {
      return Vec::new();
    };
    if docs.is_base(block, now, base) {
      return self.text_update(block, new).into_iter().collect();
    }
    let Some(id) = docs.id(block) else {
      return Vec::new();
    };
    // `base` can be older than what this store has written since
    let updates = docs.update_from(block, now, base, new, random_client());
    updates
      .into_iter()
      .map(|update| Op::TextUpdate {
        text: TextRef { block, id },
        update,
      })
      .collect()
  }

  pub(crate) fn text_base(&self, block: BlockId) -> Option<TextBase> {
    let (docs, state, _) = self.text(block)?;
    Some(docs.base(state))
  }

  pub(crate) fn same_text_base(&self, block: BlockId, base: &TextBase) -> bool {
    self
      .text(block)
      .is_some_and(|(docs, state, _)| docs.same_base(state, base))
  }

  pub(crate) fn rebase_text(&self, block: BlockId, base: &TextBase, typed: &TextContent) -> Option<TextBase> {
    let (docs, _, content) = self.text(block)?;
    docs.rebase(block, content, base, typed)
  }

  /// Applies the text updates that [`State::apply`] put off.
  pub(crate) fn read_texts(&mut self) {
    for (block, updates) in std::mem::take(&mut self.unread) {
      self.read_text(block, &updates);
    }
    self.unread_bytes = 0;
  }

  pub(crate) fn unread_bytes(&self) -> usize {
    self.unread_bytes
  }

  fn read_text(&mut self, block: BlockId, updates: &[Vec<u8>]) {
    let Some(page) = self.block_page(block) else { return };
    if let Some(data) = self.pages.get_mut(&page) {
      data.update_text(block, updates);
    }
    self.sync_stats(page);
  }

  /// Applies `op`. The pages it touches must be loaded (a page that is not counts as having no blocks). A text update
  /// can be put off, as the next one of the same block costs little more than itself: [`State::read_texts`] before
  /// anything but another operation looks at the text or moves its page out of memory.
  /// `text`: see [`crate::Envelope::text`].
  pub(crate) fn apply(&mut self, op: Op, text: Option<TextId>) -> Touched {
    let mut touched = Touched::default();
    let other_text = match &op {
      Op::CreateBlock { block, .. } => Some(block.id),
      Op::UpdateBlock {
        id, content: Some(_), ..
      }
      | Op::DeleteBlock { id } => Some(*id),
      _ => None,
    };
    if let Some(block) = other_text
      && let Some(updates) = self.unread.remove(&block)
    {
      self.unread_bytes -= updates.iter().map(Vec::len).sum::<usize>();
      self.read_text(block, &updates);
    }
    match op {
      Op::SetNotebook { name, color } => {
        if let Some(name) = name {
          self.meta.name = name;
        }
        if let Some(color) = color {
          self.meta.color = color;
        }
      }
      Op::CreateGroup { id, parent, pos, name } => self.create_entry(
        id.0,
        EntryState {
          kind: EntryKind::Group,
          parent: parent.map(|p| p.0),
          pos,
          name,
          color: None,
        },
      ),
      Op::CreateSection {
        id,
        parent,
        pos,
        name,
        color,
      } => self.create_entry(
        id.0,
        EntryState {
          kind: EntryKind::Section,
          parent: parent.map(|p| p.0),
          pos,
          name,
          color,
        },
      ),
      Op::UpdateEntry {
        id,
        name,
        color,
        parent,
        pos,
      } => {
        if self.meta.deleted.contains(&id) {
          return touched;
        }
        let cycle = match parent {
          Some(Some(p)) => self.would_cycle(id, p.0),
          _ => false,
        };
        let Some(e) = self.meta.entries.get_mut(&id) else {
          return touched;
        };
        if let Some(name) = name {
          e.name = name;
        }
        if let Some(color) = color {
          e.color = color;
        }
        if !cycle {
          if let Some(parent) = parent {
            e.parent = parent.map(|p| p.0);
          }
          if let Some(pos) = pos {
            e.pos = pos;
          }
        }
      }
      Op::DeleteEntry { id } => {
        self.meta.entries.remove(&id);
        self.meta.deleted.insert(id);
      }
      Op::CreatePage {
        id,
        section,
        pos,
        title,
        level,
        created_ms,
        modified_ms,
        author,
        background,
      } => {
        if !self.meta.deleted.contains(&id.0) {
          self.meta.pages.insert(
            id,
            PageState {
              section,
              pos,
              title,
              level,
              created_ms,
              modified_ms,
              author,
              background,
              counts: BlockCounts::default(),
              ink_points: 0,
              empty: true,
            },
          );
          self.sync_stats(id);
        }
      }
      Op::UpdatePage {
        id,
        title,
        level,
        section,
        pos,
        modified_ms,
      } => {
        let Some(p) = self.meta.pages.get_mut(&id) else {
          return touched;
        };
        if let Some(v) = title {
          p.title = v;
        }
        if let Some(v) = level {
          p.level = v;
        }
        if let Some(v) = section {
          p.section = v;
        }
        if let Some(v) = pos {
          p.pos = v;
        }
        if let Some(v) = modified_ms {
          p.modified_ms = Some(v);
        }
      }
      Op::SetPageBackground { page, background } => {
        if let Some(p) = self.meta.pages.get_mut(&page) {
          p.background = background;
        }
      }
      Op::DeletePage { id } => {
        self.meta.pages.remove(&id);
        self.meta.deleted.insert(id.0);
      }
      Op::CreateBlock { page, pos, block } => {
        if self.meta.deleted.contains(&block.id.0) {
          return touched;
        }
        let id = block.id;
        let before = self.block_page(id);
        touched = Touched {
          block: Some(id),
          before,
          after: Some(page),
        };
        let mut moved = None;
        if let Some(data) = before.and_then(|old| self.pages.get_mut(&old)) {
          data.replace_strokes(id, &block.content);
        }
        if let Some(old) = before.filter(|old| *old != page)
          && let Some(data) = self.pages.get_mut(&old)
        {
          // a re-created block on another page moves there, with its text document
          let erased = data.erased.remove(&id);
          data.remove(id);
          moved = Some((data.texts.take(id), erased));
          self.block_pages.remove(&id);
          self.sync_stats(old);
        }
        let data = self.page_mut(page);
        if let Some((text, erased)) = moved {
          data.texts.put(id, text);
          data.erased.extend(erased.map(|e| (id, e)));
        }
        data.stroke_pos.remove(&id);
        data.texts.replaced(id, text);
        data.insert(BlockState { page, pos, block });
        self.block_pages.insert(id, page);
        self.sync_stats(page);
      }
      Op::UpdateBlock {
        id,
        position,
        size,
        anchor,
        pos,
        content,
      } => {
        let Some(page) = self.block_page(id) else {
          return touched;
        };
        touched = Touched {
          block: Some(id),
          before: Some(page),
          after: Some(page),
        };
        if let Some(content) = content {
          self.page_mut(page).replace_strokes(id, &content);
          self.page_mut(page).edit(id, |b, x| {
            if let Some(v) = position {
              b.block.position = v;
            }
            if let Some(v) = size {
              b.block.size = v;
            }
            if let Some(v) = anchor {
              b.block.anchor = v;
            }
            if let Some(v) = pos {
              b.pos = v;
            }
            b.block.content = content;
            x.stroke_pos.remove(&id);
            x.texts.replaced(id, text);
          });
          self.sync_stats(page);
        } else {
          self.page_mut(page).edit_meta(id, |b| {
            if let Some(v) = position {
              b.block.position = v;
            }
            if let Some(v) = size {
              b.block.size = v;
            }
            if let Some(v) = anchor {
              b.block.anchor = v;
            }
            if let Some(v) = pos {
              b.pos = v;
            }
          });
        }
      }
      Op::DeleteBlock { id } => {
        if let Some(page) = self.block_page(id) {
          touched = Touched {
            block: Some(id),
            before: Some(page),
            after: None,
          };
          let data = self.page_mut(page);
          data.remove(id);
          // a deleted id never comes back, so neither does its text
          data.texts.take(id);
          self.block_pages.remove(&id);
          self.sync_stats(page);
        }
        self.meta.deleted.insert(id.0);
      }
      Op::AddStrokes {
        block,
        mut strokes,
        after,
        revive,
      } => {
        if revive {
          strokes.iter().for_each(|s| {
            self.meta.deleted.remove(&s.id.0);
          });
        } else {
          strokes.retain(|s| !self.meta.deleted.contains(&s.id.0));
        }
        let Some(page) = self.block_page(block) else {
          return touched;
        };
        touched = Touched {
          block: Some(block),
          before: Some(page),
          after: Some(page),
        };
        self.page_mut(page).add_strokes_op(block, strokes, after);
        self.sync_stats(page);
      }
      Op::RemoveStrokes { block, ids } => {
        self.meta.deleted.extend(ids.iter().map(|id| id.0));
        let Some(page) = self.block_page(block) else {
          return touched;
        };
        touched = Touched {
          block: Some(block),
          before: Some(page),
          after: Some(page),
        };
        self.page_mut(page).remove_strokes_op(block, ids);
        self.sync_stats(page);
      }
      Op::TextUpdate {
        text: TextRef { block, id: made_for },
        update,
      } => {
        let Some(page) = self.block_page(block) else {
          return touched;
        };
        touched = Touched {
          block: Some(block),
          before: Some(page),
          after: Some(page),
        };
        if self.pages.get(&page).and_then(|p| p.texts.id(block)) != Some(made_for) {
          // the text it changes was replaced as a whole
          return touched;
        }
        if !self.unread.contains_key(&block)
          && let Some(data) = self.pages.get_mut(&page)
          && data.update_own_text(block, &update, &mut self.writer)
        {
          self.sync_stats(page);
        } else {
          self.unread_bytes += update.len();
          self.unread.entry(block).or_default().push(update);
          if self.unread_bytes > UNREAD_BYTES {
            self.read_texts();
          }
        }
      }
      Op::AddAsset { asset } => {
        self.meta.assets.insert(asset.id, asset);
      }
      Op::PutDocument { document } => match self.meta.documents.iter_mut().find(|d| d.id == document.id) {
        Some(d) => *d = document,
        None => self.meta.documents.push(document),
      },
    }
    touched
  }

  /// A create for an existing id replaces its fields (re-imports are idempotent); deleted ids stay deleted.
  fn create_entry(&mut self, id: Uuid, mut entry: EntryState) {
    if self.meta.deleted.contains(&id) {
      return;
    }
    if let Some(parent) = entry.parent
      && self.would_cycle(id, parent)
    {
      match self.meta.entries.get(&id) {
        Some(old) => entry.parent = old.parent,
        None => entry.parent = None,
      }
    }
    self.meta.entries.insert(id, entry);
  }

  /// Whether making `parent` the parent of `id` would put `id` inside itself.
  fn would_cycle(&self, id: Uuid, parent: Uuid) -> bool {
    let mut cur = Some(parent);
    for _ in 0..=self.meta.entries.len() {
      match cur {
        Some(c) if c == id => return true,
        Some(c) => cur = self.meta.entries.get(&c).and_then(|e| e.parent),
        None => return false,
      }
    }
    // the last step may have left the entries: a missing parent is no cycle
    cur.is_some()
  }

  /// Order key of a group, section, page or block on a loaded page.
  pub fn pos(&self, id: Uuid) -> Option<&str> {
    if let Some(e) = self.meta.entries.get(&id) {
      return Some(&e.pos);
    }
    if let Some(p) = self.meta.pages.get(&PageId(id)) {
      return Some(&p.pos);
    }
    self.block(BlockId(id)).map(|b| b.pos.as_str())
  }

  /// The visible notebook, every page loaded (see [`MetaState::materialize`]).
  pub fn materialize(&self, id: NotebookId) -> Notebook {
    self.meta.materialize(id, |p| self.pages.get(&p).map(Cow::Borrowed))
  }
}

/// What the stroke operations of one ink block make of its strokes, for an editor that works out further edits before it
/// writes them. Other operations are ignored.
pub fn apply_stroke_ops(list: &mut Vec<Stroke>, erased: &mut Erased, ops: impl IntoIterator<Item = Op>) {
  let mut pos: StrokePos = list.iter().enumerate().map(|(i, s)| (s.id, i)).collect();
  for op in ops {
    match op {
      Op::AddStrokes { strokes, after, .. } => {
        add_strokes(list, Some(&mut pos), erased, strokes, after);
      }
      Op::RemoveStrokes { ids, .. } => {
        remove_strokes(list, Some(&mut pos), erased, ids);
      }
      _ => {}
    }
  }
}

fn index_of(list: &[Stroke], pos: Option<&StrokePos>, id: StrokeId) -> Option<usize> {
  match pos {
    Some(map) => map.get(&id).copied(),
    None => list.iter().position(|s| s.id == id),
  }
}

/// See [`Op::AddStrokes`]: known ids are replaced in place, erased ones come back where they were, new ones are inserted
/// after `after` in the given order.
fn add_strokes(
  list: &mut Vec<Stroke>,
  mut pos: Option<&mut StrokePos>,
  erased: &mut Erased,
  mut strokes: Vec<Stroke>,
  after: Patch<StrokeId>,
) -> InkStatsDelta {
  let mut delta = InkStatsDelta::default();
  let mut fresh: Vec<Stroke> = Vec::new();
  let mut fresh_pos: IdMap<StrokeId, usize> = IdMap::default();
  if let [s] = strokes.as_slice()
    && index_of(list, pos.as_deref(), s.id).is_none()
  {
    std::mem::swap(&mut fresh, &mut strokes);
  }
  for s in strokes {
    if let Some(i) = index_of(list, pos.as_deref(), s.id) {
      if let Some(slot) = list.get_mut(i) {
        delta.points += s.points.len() as isize - slot.points.len() as isize;
        delta.bytes += stroke_bytes(&s) as isize - stroke_bytes(slot) as isize;
        *slot = s;
      }
    } else if let Some(&fi) = fresh_pos.get(&s.id) {
      if let Some(slot) = fresh.get_mut(fi) {
        *slot = s;
      }
    } else {
      fresh_pos.insert(s.id, fresh.len());
      fresh.push(s);
    }
  }
  if fresh.is_empty() {
    return delta;
  }
  for s in &fresh {
    delta.strokes += 1;
    delta.points += s.points.len() as isize;
    delta.bytes += stroke_bytes(s) as isize;
  }
  // strokes that go in at `at` next to each other, and the erased ones behind the last of them
  let mut at = 0;
  let mut together: Vec<Stroke> = Vec::with_capacity(fresh.len());
  let mut behind = VecDeque::new();
  for s in fresh {
    let last = together.last().map(|l| l.id);
    let was = erased.revive(s.id);
    match (last, was) {
      (None, None) => (at, behind) = new_index(list, pos.as_deref(), erased, after),
      (Some(_), None) => erased.attach(last, std::mem::take(&mut behind)),
      (Some(_), Some(_)) if behind.front() == Some(&s.id) => {
        behind.pop_front();
      }
      (_, Some(before)) => {
        if let Some(i) = erased::index_in(&behind, s.id) {
          let (mut head, tail) = erased::split(std::mem::take(&mut behind), i + 1);
          head.pop_back();
          erased.attach(last, head);
          behind = tail;
        } else {
          erased.attach(last, std::mem::take(&mut behind));
          insert_strokes(list, pos.as_deref_mut(), at, std::mem::take(&mut together));
          let index = |id| index_of(list, pos.as_deref(), id);
          if let Some((place, i)) = erased.find(s.id, before, after, list, index) {
            behind = erased.take(place, i);
            at = place.and_then(index).map_or(0, |i| i + 1);
          } else {
            (at, behind) = new_index(list, pos.as_deref(), erased, after);
          }
        }
      }
    }
    together.push(s);
  }
  erased.attach(together.last().map(|l| l.id), behind);
  insert_strokes(list, pos, at, together);
  delta
}

/// Where a stroke that the block never had goes: behind `after` and what was erased between that and the next stroke,
/// or where `after` was. With the erased strokes that come behind it then.
fn new_index(
  list: &[Stroke],
  pos: Option<&StrokePos>,
  erased: &mut Erased,
  after: Patch<StrokeId>,
) -> (usize, VecDeque<StrokeId>) {
  let index = |id| index_of(list, pos, id);
  let after = match after {
    None => return (list.len(), VecDeque::new()),
    Some(None) => return (0, VecDeque::new()),
    Some(Some(after)) => after,
  };
  if let Some(i) = index(after) {
    return (i + 1, VecDeque::new());
  }
  let found = erased
    .before(after)
    .and_then(|before| erased.find(after, before, None, list, index));
  let Some((place, i)) = found else {
    return (list.len(), VecDeque::new());
  };
  let (head, tail) = erased::split(erased.detach(place), i + 1);
  erased.attach(place, head);
  (place.and_then(index).map_or(0, |i| i + 1), tail)
}

fn insert_strokes(list: &mut Vec<Stroke>, pos: Option<&mut StrokePos>, at: usize, mut strokes: Vec<Stroke>) {
  if strokes.is_empty() {
    return;
  }
  if let Some(map) = pos {
    if at < list.len() {
      for v in map.values_mut() {
        if *v >= at {
          *v += strokes.len();
        }
      }
    }
    map.extend(strokes.iter().enumerate().map(|(i, s)| (s.id, at + i)));
  }
  if at == list.len() {
    list.append(&mut strokes);
  } else if strokes.len() == 1 {
    strokes.pop().into_iter().for_each(|s| list.insert(at, s));
  } else {
    list.splice(at..at, strokes);
  }
}

/// Removes every stroke whose id is in `ids`, returning the incremental stats change.
fn remove_strokes(
  list: &mut Vec<Stroke>,
  pos: Option<&mut StrokePos>,
  erased: &mut Erased,
  ids: Vec<StrokeId>,
) -> InkStatsDelta {
  let mut delta = InkStatsDelta::default();
  let mut count = |s: &Stroke| {
    delta.strokes -= 1;
    delta.points -= s.points.len() as isize;
    delta.bytes -= stroke_bytes(s) as isize;
  };
  let Some(map) = pos else {
    let gone: HashSet<StrokeId> = ids.into_iter().collect();
    let mut place = None;
    list.retain(|s| {
      if gone.contains(&s.id) {
        count(s);
        erased.erase_one(place, s.id);
        false
      } else {
        place = Some(s.id);
        true
      }
    });
    return delta;
  };
  // without repeats, as each leaves the map
  let mut indices: Vec<usize> = ids.iter().filter_map(|id| map.remove(id)).collect();
  indices.sort_unstable();
  let Some(&min_idx) = indices.first() else {
    return delta;
  };
  let place_at = |i: usize| i.checked_sub(1).and_then(|i| list.get(i)).map(|s| s.id);
  erased.reserve(indices.len());
  for next_to in indices.chunk_by(|a, b| a + 1 == *b) {
    let place = next_to.first().and_then(|i| place_at(*i));
    let strokes = next_to.iter().filter_map(|i| list.get(*i));
    if next_to.len() == 1 {
      strokes.for_each(|s| {
        count(s);
        erased.erase_one(place, s.id);
      });
      continue;
    }
    let mut run = erased.detach(place);
    for s in strokes {
      count(s);
      erased.erase(place, &mut run, s.id);
    }
    erased.attach(place, run);
  }
  if min_idx + indices.len() == list.len() {
    list.truncate(min_idx);
  } else if indices.len() == 1 {
    list.remove(min_idx);
    for v in map.values_mut() {
      if *v > min_idx {
        *v -= 1;
      }
    }
  } else {
    let mut write = min_idx;
    let mut rem = 0usize;
    for read in min_idx..list.len() {
      if indices.get(rem) == Some(&read) {
        rem += 1;
        continue;
      }
      if write != read {
        list.swap(write, read);
      }
      write += 1;
    }
    list.truncate(write);
    for v in map.values_mut() {
      if *v > min_idx {
        *v -= indices.partition_point(|&r| r < *v);
      }
    }
  }
  delta
}

/// Children of the tree: groups and sections by parent, pages by section, each sorted by order key then id.
struct Tree<'a> {
  meta: &'a MetaState,
  children: HashMap<Option<Uuid>, Vec<(&'a str, Uuid)>>,
  pages: HashMap<SectionId, Vec<(&'a str, PageId)>>,
}

impl<'a> Tree<'a> {
  fn new(meta: &'a MetaState) -> Self {
    let mut children: HashMap<Option<Uuid>, Vec<(&str, Uuid)>> = HashMap::new();
    for (eid, e) in &meta.entries {
      children.entry(e.parent).or_default().push((&e.pos, *eid));
    }
    let mut pages: HashMap<SectionId, Vec<(&str, PageId)>> = HashMap::new();
    for (pid, p) in &meta.pages {
      pages.entry(p.section).or_default().push((&p.pos, *pid));
    }
    for list in children.values_mut() {
      list.sort_unstable();
    }
    for list in pages.values_mut() {
      list.sort_unstable();
    }
    Tree { meta, children, pages }
  }

  /// Visible groups and sections under `parent`: `group(id, name, children)`, `section(id, entry, pages)`.
  fn walk<E>(
    &self,
    parent: Option<Uuid>,
    depth: usize,
    group: &mut impl FnMut(SectionGroupId, &str, Vec<E>) -> E,
    section: &mut impl FnMut(SectionId, &EntryState, &[(&str, PageId)]) -> E,
  ) -> Vec<E> {
    let Some(list) = self.children.get(&parent) else {
      return Vec::new();
    };
    let mut out = Vec::with_capacity(list.len());
    for &(_, id) in list {
      let Some(e) = self.meta.entries.get(&id) else { continue };
      match e.kind {
        EntryKind::Group if depth < MAX_DEPTH => {
          let inner = self.walk(Some(id), depth + 1, group, section);
          out.push(group(SectionGroupId(id), &e.name, inner));
        }
        EntryKind::Group => {}
        EntryKind::Section => {
          let pages = self.pages.get(&SectionId(id)).map(Vec::as_slice).unwrap_or_default();
          out.push(section(SectionId(id), e, pages));
        }
      }
    }
    out
  }
}

impl MetaState {
  /// The visible notebook: items reachable from the top level through existing, non-deleted parents, siblings
  /// sorted by order key then id. `page` gives the data of a page (`None`: no blocks).
  pub fn materialize<'p>(&self, id: NotebookId, page: impl Fn(PageId) -> Option<Cow<'p, PageData>>) -> Notebook {
    let tree = Tree::new(self);
    let entries = tree.walk(
      None,
      0,
      &mut |id, name, entries| {
        SectionEntry::Group(SectionGroup {
          id,
          name: name.to_string(),
          entries,
        })
      },
      &mut |id, e, pages| {
        SectionEntry::Section(Section {
          id,
          name: e.name.clone(),
          color: e.color,
          pages: pages
            .iter()
            .filter_map(|&(_, pid)| {
              let ps = self.pages.get(&pid)?;
              let blocks = page(pid).map(|d| d.ordered_blocks()).unwrap_or_default();
              Some(Page {
                id: pid,
                title: ps.title.clone(),
                level: ps.level,
                created_ms: ps.created_ms,
                modified_ms: ps.modified_ms,
                author: ps.author.clone(),
                background: ps.background.clone(),
                blocks,
              })
            })
            .collect(),
        })
      },
    );
    Notebook {
      format: FORMAT_VERSION,
      id,
      name: self.name.clone(),
      color: self.color,
      entries,
      assets: self.assets.clone(),
      documents: self.documents.clone(),
    }
  }

  /// The visible tree with page summaries, without any page loaded.
  pub fn index(&self, id: NotebookId) -> NotebookIndex {
    let tree = Tree::new(self);
    let entries = tree.walk(
      None,
      0,
      &mut |id, name, entries| {
        IndexEntry::Group(IndexGroup {
          id,
          name: name.to_string(),
          entries,
        })
      },
      &mut |id, e, pages| {
        IndexEntry::Section(IndexSection {
          id,
          name: e.name.clone(),
          color: e.color,
          pages: pages.iter().filter_map(|&(_, pid)| self.summary(pid)).collect(),
        })
      },
    );
    NotebookIndex {
      id,
      name: self.name.clone(),
      color: self.color,
      entries,
      assets: self.assets.clone(),
      documents: self.documents.clone(),
    }
  }

  pub fn summary(&self, id: PageId) -> Option<PageSummary> {
    let ps = self.pages.get(&id)?;
    Some(PageSummary {
      id,
      title: ps.title.clone(),
      level: ps.level,
      created_ms: ps.created_ms,
      modified_ms: ps.modified_ms,
      author: ps.author.clone(),
      background: ps.background.clone(),
      counts: ps.counts,
      ink_points: ps.ink_points,
    })
  }
}

impl State {
  /// The state of `ops` applied to an empty notebook, every page in memory (read-only notebooks).
  pub fn from_ops(ops: impl IntoIterator<Item = Op>) -> Self {
    let mut state = State::default();
    for op in ops {
      state.apply(op, None);
    }
    state
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn apply(state: &mut State, op: Op) {
    let text = op.writes_text().then(random_client);
    state.apply(op, text);
  }
  use oxnote_core::{InkContent, InkPoint, InkTool, Paragraph, Point, TextRun};

  /// The second document of a text goes with its page.
  #[test]
  fn the_text_writer_is_dropped_with_its_page() {
    let text = |s: &str| TextContent {
      items: vec![TextItem::Paragraph(Paragraph {
        runs: vec![TextRun::plain(s)],
        ..Default::default()
      })],
    };
    let mut state = State::default();
    let pages = [PageId::new(), PageId::new()];
    let blocks = pages.map(|page| {
      let block = Block::new(Point::ZERO, BlockContent::Text(text("a")));
      let (id, pos) = (block.id, "a0".into());
      apply(&mut state, Op::CreateBlock { page, pos, block });
      id
    });
    assert!(state.text_update(blocks[0], &text("ab")).is_some());
    state.remove_page(pages[1]);
    assert!(matches!(state.writer, WriterSlot::Ready(_)));
    state.remove_page(pages[0]);
    assert!(matches!(state.writer, WriterSlot::Empty));
  }

  #[test]
  fn incremental_stroke_ops_match_full_rebuild_and_keep_index_exact() {
    let mut rng = 0x5eed_cafe_1234_5678u64;
    let mut next = || {
      rng = rng.wrapping_add(0x9e37_79b9_7f4a_7c15);
      let mut z = rng;
      z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
      z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
      z ^ (z >> 31)
    };
    let make_stroke = |id: StrokeId, pts: usize| Stroke {
      id,
      tool: InkTool::Pen,
      color: Color::BLACK,
      width: 1.5,
      fit_to_curve: false,
      points: (0..pts).map(|i| InkPoint::new(i as f32, 0.0)).collect(),
    };

    let page = PageId::new();
    let block = BlockId::new();
    let mut state = State::default();
    let initial: Vec<Stroke> = (0..60).map(|i| make_stroke(StrokeId::new(), 5 + (i % 10))).collect();
    apply(
      &mut state,
      Op::CreateBlock {
        page,
        pos: "a0".into(),
        block: Block {
          id: block,
          position: Point::ZERO,
          size: None,
          anchor: None,
          content: BlockContent::Ink(InkContent { strokes: initial }),
        },
      },
    );
    state.ensure_stroke_index(block);

    for step in 0..200 {
      let cur_ids: Vec<StrokeId> = match &state.block(block).unwrap().block.content {
        BlockContent::Ink(ink) => ink.strokes.iter().map(|s| s.id).collect(),
        _ => unreachable!(),
      };
      match next() % 6 {
        0 => {
          let count = 1 + (next() % 5) as usize;
          let strokes = (0..count)
            .map(|_| make_stroke(StrokeId::new(), 3 + (next() % 12) as usize))
            .collect();
          apply(
            &mut state,
            Op::AddStrokes {
              block,
              strokes,
              after: None,
              revive: true,
            },
          );
        }
        1 => {
          let count = 1 + (next() % 4) as usize;
          let strokes = (0..count)
            .map(|_| make_stroke(StrokeId::new(), 2 + (next() % 8) as usize))
            .collect();
          apply(
            &mut state,
            Op::AddStrokes {
              block,
              strokes,
              after: Some(None),
              revive: true,
            },
          );
        }
        2 if !cur_ids.is_empty() => {
          let anchor = cur_ids[(next() as usize) % cur_ids.len()];
          let count = 1 + (next() % 4) as usize;
          let strokes = (0..count)
            .map(|_| make_stroke(StrokeId::new(), 2 + (next() % 8) as usize))
            .collect();
          apply(
            &mut state,
            Op::AddStrokes {
              block,
              strokes,
              after: Some(Some(anchor)),
              revive: true,
            },
          );
        }
        3 if !cur_ids.is_empty() => {
          let count = (1 + (next() % 5) as usize).min(cur_ids.len());
          let strokes = (0..count)
            .map(|_| {
              let id = cur_ids[(next() as usize) % cur_ids.len()];
              make_stroke(id, 1 + (next() % 20) as usize)
            })
            .collect();
          apply(
            &mut state,
            Op::AddStrokes {
              block,
              strokes,
              after: None,
              revive: false,
            },
          );
        }
        4 if !cur_ids.is_empty() => {
          let k = (1 + (next() % 4) as usize).min(cur_ids.len());
          let ids = cur_ids[cur_ids.len() - k..].to_vec();
          apply(&mut state, Op::RemoveStrokes { block, ids });
        }
        _ if !cur_ids.is_empty() => {
          let k = (1 + (next() % 5) as usize).min(cur_ids.len());
          let mut ids: Vec<StrokeId> = (0..k).map(|_| cur_ids[(next() as usize) % cur_ids.len()]).collect();
          ids.push(StrokeId::new());
          apply(&mut state, Op::RemoveStrokes { block, ids });
        }
        _ => {
          apply(
            &mut state,
            Op::UpdateBlock {
              id: block,
              position: Some(Point::new((step % 20) as f32, 0.0)),
              size: None,
              anchor: None,
              pos: Some(format!("a{step}")),
              content: None,
            },
          );
        }
      }

      let pd = state.pages.get(&page).unwrap();
      let rebuilt = PageData::from_parts(
        pd.blocks.iter().map(|(&id, b)| (id, (**b).clone())).collect(),
        pd.erased.clone(),
        Default::default(),
        Default::default(),
      );
      assert_eq!(pd.counts(), rebuilt.counts(), "counts diverged at step {step}");
      assert_eq!(
        pd.ink_points(),
        rebuilt.ink_points(),
        "ink_points diverged at step {step}"
      );
      assert_eq!(
        pd.approx_bytes(),
        rebuilt.approx_bytes(),
        "approx_bytes diverged at step {step}"
      );
      let BlockContent::Ink(ink) = &state.block(block).unwrap().block.content else {
        unreachable!();
      };
      for (i, s) in ink.strokes.iter().enumerate() {
        let expected_prev = i.checked_sub(1).map(|j| ink.strokes[j].id);
        let got = state.stroke_of(block, s.id).expect("indexed stroke");
        assert_eq!(got.0, expected_prev, "prev mismatch at step {step} index {i}");
        assert_eq!(got.1.id, s.id);
      }
    }
  }
}
