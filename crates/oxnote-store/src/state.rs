//! Replay state, built by applying operations in total order. Split in two: [`MetaState`] (tree, page metadata,
//! assets, PDF documents, tombstones) is always in memory, [`PageData`] (the blocks of one page with their text
//! documents and conflict bookkeeping) is loaded per page. [`State`] holds the meta state plus the loaded pages; the
//! store loads the pages an operation touches before applying it.
//!
//! A deleted block keeps its content, as a restore shows it again and operations of others still apply to it. It is
//! apart from its page then, in the page data of a trash page: so nothing of it is read until an operation names it.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use oxnote_core::{
  Asset, AssetId, Block, BlockContent, BlockCounts, BlockId, Color, FORMAT_VERSION, IndexEntry, IndexGroup,
  IndexSection, Notebook, NotebookId, NotebookIndex, Page, PageBackground, PageId, PageSummary, PdfDocument, Section,
  SectionEntry, SectionGroup, SectionGroupId, SectionId, Stroke, StrokeId, TextContent, TextItem,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::conflict::{IdMap, IdSet, PageConflicts};
use crate::op::{Op, Patch, Stamp};
use crate::stroke_index::{InkStatsDelta, StrokeIndex, add_to_few, same_ids, stroke_bytes};
use crate::text::{TextBase, TextDocs, TextId, TextNames, TextRef, WriterSlot, random_client};

/// Deeper group nesting is hidden; protects the recursive walks against hostile logs.
pub const MAX_DEPTH: usize = 64;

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
  /// Ids of deleted groups, sections and pages, on which any later operation is ignored, and of blocks and strokes that
  /// are out of sight.
  #[serde(skip)]
  pub deleted: IdSet<Uuid>,
  /// See [`crate::Envelope::turn`]: of the blocks that were brought back once. Of others `deleted` says it.
  #[serde(skip)]
  pub(crate) turns: IdMap<Uuid, u32>,
}

impl MetaState {
  /// The strokes in a whole new content are in sight, so they are not erased (any more).
  fn bring_back(&mut self, content: &BlockContent) {
    if let BlockContent::Ink(ink) = content
      && !self.deleted.is_empty()
    {
      for s in &ink.strokes {
        self.deleted.remove(&s.id.0);
      }
    }
  }

  pub(crate) fn turn_of(&self, block: BlockId) -> u32 {
    let turn = self.turns.get(&block.0).copied();
    turn.unwrap_or_else(|| u32::from(self.deleted.contains(&block.0)))
  }

  /// The turn that `op` brings its block to if it is written as `turn`; `None` if that has come that far already, or it
  /// is another operation.
  pub(crate) fn turned(&self, op: &Op, turn: Option<u32>) -> Option<u32> {
    let now = self.turn_of(op.turns()?);
    let turn = turn.unwrap_or_else(|| next_turn(op, now));
    (turn > now && is_deleted(turn) == matches!(op, Op::DeleteBlock { .. })).then_some(turn)
  }

  /// Returns whether `op` changed whether its block is deleted.
  fn turn(&mut self, op: &Op, turn: Option<u32>) -> bool {
    let (Some(turn), Some(id)) = (self.turned(op, turn), op.turns()) else {
      return false;
    };
    if turn > 1 {
      self.turns.insert(id.0, turn);
    }
    match is_deleted(turn) {
      true => self.deleted.insert(id.0),
      false => self.deleted.remove(&id.0),
    }
  }
}

fn is_deleted(turn: u32) -> bool {
  turn % 2 == 1
}

/// What a delete or restore written now has as [`crate::Envelope::turn`], for a block whose last one is `now`.
pub(crate) fn next_turn(op: &Op, now: u32) -> u32 {
  match is_deleted(now) == matches!(op, Op::DeleteBlock { .. }) {
    true => now,
    false => now.saturating_add(1),
  }
}

/// The blocks whose page is one page id: blocks of a page that is deleted or not created yet are kept too, as the
/// full replay keeps them.
#[derive(Clone, Debug, Default)]
pub struct PageData {
  pub blocks: IdMap<BlockId, Arc<BlockState>>,
  /// Yrs documents of text blocks that received a `text_update`.
  pub(crate) texts: TextDocs,
  pub(crate) conflicts: PageConflicts,
  /// Per ink block that has erased strokes, or many and one was changed or looked up.
  strokes: IdMap<BlockId, StrokeIndex>,
  /// The strokes that an [`Op::MoveStrokes`] named, each with the ink block of this page, deleted or not, that got it
  /// last: only these can be elsewhere than an operation says.
  moved: IdMap<StrokeId, BlockId>,
  /// Holds deleted blocks, which may be of several pages.
  pub(crate) trash: bool,
  counts: BlockCounts,
  ink_points: usize,
  bytes: usize,
  /// Hash of the cache file this was decoded from (prefetch checks it is still current).
  pub(crate) source: Option<oxnote_core::ContentHash>,
}

/// The strokes of an ink block above which finding one by id is worth an index.
const STROKE_INDEX_MIN: usize = 32;

/// Once a trash page holds as much, the next deleted block begins another one: a delete reads and writes the last one.
const TRASH_BYTES: usize = 256 * 1024;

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

/// What a block adds to the numbers of its page.
struct Numbers {
  counts: BlockCounts,
  points: usize,
  bytes: usize,
}

impl Numbers {
  fn of(b: &BlockState) -> Self {
    let (counts, points) = b.block.counts_and_points();
    Self {
      counts,
      points,
      bytes: block_bytes(b),
    }
  }
}

impl PageData {
  /// Built from decoded parts, with the derived numbers computed.
  pub(crate) fn from_parts(
    blocks: IdMap<BlockId, BlockState>,
    strokes: IdMap<BlockId, StrokeIndex>,
    moved: IdMap<StrokeId, BlockId>,
    texts: TextDocs,
    conflicts: PageConflicts,
  ) -> Self {
    let mut out = PageData {
      blocks: IdMap::default(),
      strokes,
      moved,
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
      strokes: self
        .strokes
        .iter()
        .filter(|(_, s)| s.gone() > 0)
        .map(|(id, s)| (*id, s.snapshot()))
        .collect(),
      moved: self.moved.clone(),
      trash: self.trash,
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
    let gone = self.strokes.values().map(|s| s.gone() * 40);
    256 + self.bytes + self.moved.len() * 40 + gone.sum::<usize>()
  }

  /// The index of ink block `block`, if it has one.
  pub(crate) fn stroke_index(&self, block: BlockId) -> Option<&StrokeIndex> {
    self.strokes.get(&block)
  }

  pub(crate) fn moved(&self) -> &IdMap<StrokeId, BlockId> {
    &self.moved
  }

  /// Every stroke that ink block `block` has or had, in order.
  pub fn stroke_order(&self, block: BlockId) -> Option<Vec<StrokeId>> {
    let list = self.ink(block)?;
    Some(match self.strokes.get(&block) {
      Some(index) => index.order(list),
      None => list.iter().map(|s| s.id).collect(),
    })
  }

  /// The last stroke of ink block `block`, also if it is erased: what is drawn next goes on top of all.
  pub fn last_stroke(&self, block: BlockId) -> Option<StrokeId> {
    match self.strokes.get(&block) {
      Some(index) => index.last(),
      None => self.ink(block)?.last().map(|s| s.id),
    }
  }

  /// Whether ink block `block` has or had this stroke, as far as its index knows: erased, it comes back to its place.
  pub fn had_stroke(&self, block: BlockId, id: StrokeId) -> bool {
    self.strokes.get(&block).is_some_and(|i| i.knows(id))
  }

  fn ink(&self, block: BlockId) -> Option<&[Stroke]> {
    match &self.blocks.get(&block)?.block.content {
      BlockContent::Ink(ink) => Some(&ink.strokes),
      _ => None,
    }
  }

  /// The index of `block` once it holds `content`: the strokes that are missing there count as erased.
  fn index_with(&self, block: BlockId, content: &BlockContent) -> Option<StrokeIndex> {
    let BlockContent::Ink(new) = content else { return None };
    if let (Some(old), Some(index)) = (self.ink(block), self.strokes.get(&block))
      && same_ids(old, &new.strokes)
    {
      return Some(index.clone());
    }
    let index = StrokeIndex::with_order(&new.strokes, &self.stroke_order(block)?);
    (index.gone() > 0).then_some(index)
  }

  /// Nothing worth storing: no blocks, text documents or bookkeeping.
  pub fn is_empty(&self) -> bool {
    self.blocks.is_empty() && self.moved.is_empty() && self.texts.is_empty() && self.conflicts.is_empty()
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
    self.add_numbers(&Numbers::of(b));
  }

  fn add_numbers(&mut self, n: &Numbers) {
    self.counts += n.counts;
    self.ink_points += n.points;
    self.bytes += n.bytes;
  }

  fn sub_stats(&mut self, b: &BlockState) {
    self.sub_numbers(&Numbers::of(b));
  }

  fn sub_numbers(&mut self, n: &Numbers) {
    self.counts -= n.counts;
    self.ink_points = self.ink_points.saturating_sub(n.points);
    self.bytes = self.bytes.saturating_sub(n.bytes);
  }

  fn insert(&mut self, b: Arc<BlockState>) {
    self.add_stats(&b);
    if let Some(old) = self.blocks.insert(b.block.id, b) {
      self.sub_stats(&old);
    }
  }

  /// A stroke of ink block `block` and the id of the stroke before it, using the index if there is one.
  pub fn stroke_at(&self, block: BlockId, id: StrokeId) -> Option<(Option<StrokeId>, &Stroke)> {
    let BlockContent::Ink(ink) = &self.blocks.get(&block)?.block.content else {
      return None;
    };
    let i = match self.strokes.get(&block).filter(|i| i.filled()) {
      Some(index) => index.position(id)?,
      None => ink.strokes.iter().position(|s| s.id == id)?,
    };
    let stroke = ink.strokes.get(i)?;
    let prev = i.checked_sub(1).and_then(|j| ink.strokes.get(j)).map(|s| s.id);
    Some((prev, stroke))
  }

  /// Makes the strokes of ink block `block` known by id if they are more than [`STROKE_INDEX_MIN`].
  pub fn ensure_stroke_index(&mut self, block: BlockId) {
    if self.strokes.get(&block).is_some_and(StrokeIndex::filled) {
      return;
    }
    if let Some(b) = self.blocks.get(&block)
      && let BlockContent::Ink(ink) = &b.block.content
      && ink.strokes.len() > STROKE_INDEX_MIN
    {
      index_of(&mut self.strokes, block, &ink.strokes).fill(&ink.strokes);
    }
  }

  /// Runs `f` on a block, keeping the page numbers current.
  fn edit<R>(&mut self, id: BlockId, f: impl FnOnce(&mut BlockState, &mut PageExtras<'_>) -> R) -> Option<R> {
    let mut b = self.blocks.remove(&id)?;
    self.sub_stats(&b);
    let r = f(Arc::make_mut(&mut b), &mut PageExtras { texts: &mut self.texts });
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

  fn add_strokes_op(&mut self, block: BlockId, strokes: Vec<Stroke>, after: Patch<StrokeId>) {
    let Some(b) = self.blocks.get_mut(&block) else { return };
    let BlockContent::Ink(ink) = &mut Arc::make_mut(b).block.content else {
      return;
    };
    let list = &mut ink.strokes;
    let few = list.len() + strokes.len() <= STROKE_INDEX_MIN && !self.strokes.contains_key(&block);
    let delta = match few {
      true => add_to_few(list, strokes, after),
      false => index_of(&mut self.strokes, block, list).add(list, strokes, after),
    };
    self.add_delta(delta);
  }

  /// Returns those that the block does not have.
  fn remove_strokes_op(&mut self, block: BlockId, ids: &[StrokeId]) -> Vec<StrokeId> {
    if ids.is_empty() {
      return Vec::new();
    }
    let Some(b) = self.blocks.get_mut(&block) else {
      return ids.to_vec();
    };
    let BlockContent::Ink(ink) = &mut Arc::make_mut(b).block.content else {
      return ids.to_vec();
    };
    let list = &mut ink.strokes;
    let mut absent = Vec::new();
    let delta = index_of(&mut self.strokes, block, list).remove_some(list, ids, &mut absent);
    self.add_delta(delta);
    absent
  }

  /// Those of `ids` that were moved to another block than `block`, by the one they are in now.
  fn elsewhere(&self, block: BlockId, ids: impl Iterator<Item = StrokeId>) -> IdMap<BlockId, Vec<StrokeId>> {
    let mut out: IdMap<BlockId, Vec<StrokeId>> = IdMap::default();
    if !self.moved.is_empty() {
      for id in ids {
        if let Some(at) = self.moved.get(&id).filter(|at| **at != block) {
          out.entry(*at).or_default().push(id);
        }
      }
    }
    out
  }

  fn add_delta(&mut self, delta: InkStatsDelta) {
    self.counts.strokes = self.counts.strokes.saturating_add_signed(delta.strokes);
    self.ink_points = self.ink_points.saturating_add_signed(delta.points);
    self.bytes = self.bytes.saturating_add_signed(delta.bytes);
  }
}

fn index_of<'a>(strokes: &'a mut IdMap<BlockId, StrokeIndex>, block: BlockId, list: &[Stroke]) -> &'a mut StrokeIndex {
  strokes.entry(block).or_insert_with(|| StrokeIndex::new(list, &[]))
}

struct PageExtras<'a> {
  texts: &'a mut TextDocs,
}

/// The meta state plus the pages that are in memory.
#[derive(Debug, Default)]
pub struct State {
  pub meta: MetaState,
  pub pages: HashMap<PageId, PageData>,
  /// Page of every block in `pages`, of deleted ones the trash page.
  block_pages: IdMap<BlockId, PageId>,
  hidden: IdMap<BlockId, PageId>,
  /// The trash page that the next deleted block goes to.
  pub(crate) open_trash: Option<PageId>,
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

impl State {
  /// Page of a block on a loaded page.
  pub fn block_page(&self, id: BlockId) -> Option<PageId> {
    self.block_pages.get(&id).copied()
  }

  /// The loaded page data that holds a block, also if that is deleted.
  pub(crate) fn home(&self, id: BlockId) -> Option<PageId> {
    let home = self.block_pages.get(&id);
    home.or_else(|| self.hidden.get(&id)).copied()
  }

  /// Every block of the loaded pages with its [`Self::home`].
  pub(crate) fn loaded_blocks(&self) -> impl Iterator<Item = (BlockId, PageId)> + '_ {
    self.block_pages.iter().chain(&self.hidden).map(|(b, p)| (*b, *p))
  }

  /// A block that is loaded, deleted or not.
  pub(crate) fn any_block(&self, id: BlockId) -> Option<&Arc<BlockState>> {
    self.pages.get(&self.home(id)?)?.blocks.get(&id)
  }

  /// The page of a block that is loaded, deleted or not.
  pub(crate) fn page_of(&self, id: BlockId) -> Option<PageId> {
    self.block_page(id).or_else(|| Some(self.any_block(id)?.page))
  }

  /// Nothing needs this trash page any more.
  pub(crate) fn is_spent(&self, page: PageId) -> bool {
    let data = self.pages.get(&page);
    data.is_some_and(|d| d.trash && d.is_empty()) && self.open_trash != Some(page)
  }

  /// The trash page for a block that is deleted now.
  pub(crate) fn trash(&mut self) -> PageId {
    *self.open_trash.get_or_insert_with(PageId::new)
  }

  /// Notes where a block is now.
  fn set_home(&mut self, id: BlockId, home: PageId) {
    let (trash, full) = self
      .pages
      .get(&home)
      .map_or((false, false), |d| (d.trash, d.bytes > TRASH_BYTES));
    if trash && full && self.open_trash == Some(home) {
      self.open_trash = None;
    }
    let (to, from) = match trash {
      true => (&mut self.hidden, &mut self.block_pages),
      false => (&mut self.block_pages, &mut self.hidden),
    };
    from.remove(&id);
    to.insert(id, home);
  }

  /// Moves a block with all that is kept for it, apart from the conflict bookkeeping. Returns its new home if it has
  /// one.
  fn rehome(&mut self, id: BlockId, to: PageId) -> Option<(BlockId, PageId)> {
    let from = self.home(id).filter(|from| *from != to)?;
    self.writer.forget(|b| *b == id);
    let data = self.pages.get_mut(&from)?;
    let block = data.blocks.remove(&id)?;
    let numbers = Numbers::of(&block);
    data.sub_numbers(&numbers);
    let index = data.strokes.remove(&id);
    let text = data.texts.take(id);
    if data.trash && data.bytes <= TRASH_BYTES && self.open_trash.is_none() {
      // it has room again
      self.open_trash = Some(from);
    }
    self.sync_stats(from);
    let data = self.page_mut(to);
    data.strokes.extend(index.map(|i| (id, i)));
    data.texts.put(id, text);
    data.add_numbers(&numbers);
    data.blocks.insert(id, block);
    self.set_home(id, to);
    self.sync_stats(to);
    Some((id, to))
  }

  /// Takes the strokes out of ink block `block`; returns those that it does not have.
  fn take_strokes(&mut self, block: BlockId, ids: &[StrokeId]) -> Vec<StrokeId> {
    match self.home(block).and_then(|h| self.pages.get_mut(&h)) {
      Some(data) => data.remove_strokes_op(block, ids),
      None => ids.to_vec(),
    }
  }

  /// The deleted blocks that hold strokes `ids` of `page`, moved there from `block`. Others are on the page itself.
  pub(crate) fn moved_from(
    &self,
    page: PageId,
    block: BlockId,
    ids: &mut dyn Iterator<Item = StrokeId>,
  ) -> Vec<BlockId> {
    let Some(data) = self.pages.get(&page) else {
      return Vec::new();
    };
    let blocks = data.elsewhere(block, ids).into_keys();
    blocks.filter(|b| !data.blocks.contains_key(b)).collect()
  }

  /// `block` of `page` gets strokes: the moved ones among them are nowhere else then.
  fn claim(&mut self, page: PageId, block: BlockId, ids: impl Iterator<Item = StrokeId>) {
    let Some(data) = self.pages.get_mut(&page).filter(|d| !d.moved.is_empty()) else {
      return;
    };
    let away = data.elsewhere(block, ids);
    let moved = away.values().flatten().map(|id| (*id, block));
    data.moved.extend(moved);
    away.iter().for_each(|(b, ids)| _ = self.take_strokes(*b, ids));
  }

  /// The strokes among `ids` that were moved out of `block`, which is deleted, with the blocks that have them now. What
  /// is written for them in `block` is for them there: a deleted block takes nothing out of another one. `page`: where
  /// it is made now, if it was deleted before anybody made it.
  pub(crate) fn moved_away(
    &self,
    block: BlockId,
    page: Option<PageId>,
    ids: impl IntoIterator<Item = StrokeId>,
  ) -> IdMap<BlockId, Vec<StrokeId>> {
    if self.block_pages.contains_key(&block) {
      return IdMap::default();
    }
    let page = self.page_of(block).or(page).and_then(|p| self.pages.get(&p));
    page.map_or_else(IdMap::default, |data| data.elsewhere(block, ids.into_iter()))
  }

  /// Puts the [`Self::moved_away`] ones among strokes written to `block` where they are. One that was erased when it was
  /// moved has no place there yet: it goes above `after`, if that is there, else on top.
  fn send_on(&mut self, block: BlockId, page: Option<PageId>, strokes: &mut Vec<Stroke>, after: Patch<StrokeId>) {
    for (to, ids) in self.moved_away(block, page, strokes.iter().map(|s| s.id)) {
      let ids: IdSet<StrokeId> = ids.into_iter().collect();
      let theirs = strokes.extract_if(.., |s| ids.contains(&s.id)).collect();
      if let Some(data) = self.home(to).and_then(|p| self.pages.get_mut(&p)) {
        // the start of `block` is no place in this one
        data.add_strokes_op(to, theirs, after.filter(Option::is_some));
      }
    }
  }

  pub(crate) fn is_deleted_ink(&self, id: BlockId) -> bool {
    self.hidden.contains_key(&id) && self.is_ink(id)
  }

  fn is_ink(&self, id: BlockId) -> bool {
    let block = self.any_block(id);
    block.is_some_and(|b| matches!(b.block.content, BlockContent::Ink(_)))
  }

  /// A block on a loaded page.
  pub fn block(&self, id: BlockId) -> Option<&BlockState> {
    self.pages.get(&self.block_page(id)?)?.blocks.get(&id).map(Arc::as_ref)
  }

  /// The id of the text of a block on a loaded page, also if it is deleted.
  pub(crate) fn text_id(&self, id: BlockId) -> Option<TextId> {
    self.pages.get(&self.home(id)?)?.texts.id(id)
  }

  /// A stroke of a block on a loaded page and the id of the stroke before it.
  pub fn stroke_of(&self, block: BlockId, id: StrokeId) -> Option<(Option<StrokeId>, &Stroke)> {
    self.pages.get(&self.block_page(block)?)?.stroke_at(block, id)
  }

  /// [`PageData::had_stroke`] on a loaded page.
  pub fn had_stroke(&self, block: BlockId, id: StrokeId) -> bool {
    let page = self.block_page(block).and_then(|p| self.pages.get(&p));
    page.is_some_and(|p| p.had_stroke(block, id))
  }

  /// The last stroke of an ink block on a loaded page, also if it is erased.
  pub fn last_stroke(&self, block: BlockId) -> Option<StrokeId> {
    self.pages.get(&self.block_page(block)?)?.last_stroke(block)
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
    let homes = if data.trash {
      &mut self.hidden
    } else {
      &mut self.block_pages
    };
    homes.extend(data.blocks.keys().map(|b| (*b, id)));
    self.pages.insert(id, data);
  }

  pub(crate) fn remove_page(&mut self, id: PageId) -> Option<PageData> {
    let data = self.pages.remove(&id)?;
    self.writer.forget(|b| data.blocks.contains_key(b));
    let homes = if data.trash {
      &mut self.hidden
    } else {
      &mut self.block_pages
    };
    for b in data.blocks.keys() {
      if homes.get(b) == Some(&id) {
        homes.remove(b);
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
    let Some(pd) = self.pages.get(&page).filter(|d| !d.trash) else {
      return;
    };
    let Some(ps) = self.meta.pages.get_mut(&page) else {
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
    // not `State::text`, which would borrow the writer as well; a deleted block may be restored before this
    let page = self.pages.get(&self.home(block)?)?;
    let (old, text) = (page.blocks.get(&block)?, page.texts.id(block)?);
    let client = Self::client(&mut self.numbers, &self.writer, &page.texts, block)?;
    let update = page.texts.update_with(&mut self.writer, old, new, client)?;
    self.numbers.insert(text, (client, self.writer.clock()));
    Some(Op::TextUpdate {
      text: TextRef { block, id: text },
      update,
    })
  }

  /// Whether `op` is no text update that readers skip as damaged. One that this store just made is known to be good.
  pub(crate) fn text_reads_back(&self, op: &Op) -> bool {
    match op {
      Op::TextUpdate { update, .. } => self.writer.made(update) || crate::text::is_update(update),
      _ => true,
    }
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

  pub(crate) fn text_names(&self, block: BlockId) -> Option<TextNames> {
    let (docs, _, content) = self.text(block)?;
    docs.names(block, content)
  }

  pub(crate) fn same_text_names(&self, block: BlockId, names: &TextNames) -> bool {
    self.text(block).is_some_and(|(docs, ..)| docs.same_names(block, names))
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
    let Some(home) = self.home(block) else { return };
    if let Some(data) = self.pages.get_mut(&home) {
      data.update_text(block, updates);
    }
    self.sync_stats(home);
  }

  /// Applies `op`. The pages it touches must be loaded (a page that is not counts as having no blocks). A text update
  /// can be put off, as the next one of the same block costs little more than itself: [`State::read_texts`] before
  /// anything but another operation looks at the text or moves its page out of memory. Returns the block that got
  /// another [`Self::home`], with that.
  pub(crate) fn apply(&mut self, op: Op, stamp: Stamp) -> Option<(BlockId, PageId)> {
    let text = stamp.text;
    let other_text = match &op {
      Op::CreateBlock { block, .. } => Some(block.id),
      Op::UpdateBlock {
        id, content: Some(_), ..
      }
      | Op::DeleteBlock { id }
      | Op::RestoreBlock { id } => Some(*id),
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
          return None;
        }
        let cycle = match parent {
          Some(Some(p)) => self.would_cycle(id, p.0),
          _ => false,
        };
        let e = self.meta.entries.get_mut(&id)?;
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
        let p = self.meta.pages.get_mut(&id)?;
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
      Op::CreateBlock { page, pos, mut block } => {
        self.meta.bring_back(&block.content);
        let id = block.id;
        let deleted = self.meta.deleted.contains(&id.0);
        if let BlockContent::Ink(ink) = &mut block.content {
          self.send_on(id, deleted.then_some(page), &mut ink.strokes, None);
        }
        let before = self.home(id);
        let home = match deleted {
          true => before.unwrap_or_else(|| self.trash()),
          false => page,
        };
        let old = before.and_then(|h| self.pages.get(&h));
        let index = old.and_then(|data| data.index_with(id, &block.content));
        if let BlockContent::Ink(ink) = &block.content {
          self.claim(page, id, ink.strokes.iter().map(|s| s.id));
          self.sync_stats(page);
        }
        if before != Some(home) {
          self.page_mut(home).trash = home != page;
          // a re-created block on another page moves there, with its text document
          self.rehome(id, home);
        }
        let data = self.page_mut(home);
        data.strokes.remove(&id);
        data.strokes.extend(index.map(|i| (id, i)));
        data.texts.replaced(id, text);
        data.insert(Arc::new(BlockState { page, pos, block }));
        self.set_home(id, home);
        self.sync_stats(home);
        return (before != Some(home)).then_some((id, home));
      }
      Op::UpdateBlock {
        id,
        position,
        size,
        anchor,
        pos,
        content,
      } => {
        let home = self.home(id)?;
        if let Some(mut content) = content {
          self.meta.bring_back(&content);
          if let BlockContent::Ink(ink) = &mut content
            && let Some(page) = self.page_of(id)
          {
            self.send_on(id, None, &mut ink.strokes, None);
            self.claim(page, id, ink.strokes.iter().map(|s| s.id));
            self.sync_stats(page);
          }
          let data = self.page_mut(home);
          let index = data.index_with(id, &content);
          data.strokes.remove(&id);
          data.strokes.extend(index.map(|i| (id, i)));
          data.edit(id, |b, x| {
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
            x.texts.replaced(id, text);
          });
          self.sync_stats(home);
        } else {
          self.page_mut(home).edit_meta(id, |b| {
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
        if self.meta.turn(&op, stamp.turn) && self.block_page(id).is_some() {
          let trash = self.trash();
          self.page_mut(trash).trash = true;
          return self.rehome(id, trash);
        }
      }
      Op::RestoreBlock { id } => {
        if self.meta.turn(&op, stamp.turn)
          && let Some(page) = self.page_of(id)
        {
          return self.rehome(id, page);
        }
      }
      Op::AddStrokes {
        block,
        mut strokes,
        after,
        revive,
      } => {
        let home = self.home(block)?;
        let there = self.pages.get(&home)?.blocks.get(&block)?;
        let page = there.page;
        if !matches!(there.block.content, BlockContent::Ink(_)) {
          // nor does it bring back anything
          return None;
        }
        if revive {
          strokes.iter().for_each(|s| _ = self.meta.deleted.remove(&s.id.0));
        } else {
          strokes.retain(|s| !self.meta.deleted.contains(&s.id.0));
        }
        if home != page {
          self.send_on(block, None, &mut strokes, after);
        }
        self.claim(page, block, strokes.iter().map(|s| s.id));
        self.page_mut(home).add_strokes_op(block, strokes, after);
        self.sync_stats(page);
      }
      Op::MoveStrokes { from, mut to } => {
        // also into a deleted block: its delete takes them, or they come back with it, whichever came first
        to.retain(|t| self.is_ink(t.block));
        // no operation changes the page of a block, and one that names several is damaged
        let page = to.first().and_then(|t| self.page_of(t.block))?;
        if to.len() > 1 {
          let mut seen = IdSet::default();
          seen.reserve(to.iter().map(|t| t.strokes.len()).sum());
          to.iter_mut().for_each(|t| t.strokes.retain(|s| seen.insert(s.id)));
        }
        let mut away: IdMap<BlockId, Vec<StrokeId>> = IdMap::default();
        let mut first = Vec::new();
        let moved = &mut self.page_mut(page).moved;
        for t in &to {
          // erased ones as well: another device may bring one back into the block it knows it in
          for s in &t.strokes {
            match moved.insert(s.id, t.block) {
              Some(at) if at == t.block => {}
              Some(at) => away.entry(at).or_default().push(s.id),
              None => first.push(s.id),
            }
          }
        }
        away.iter().for_each(|(b, ids)| _ = self.take_strokes(*b, ids));
        let mut rest = match from[..] {
          [from] => self.take_strokes(from, &first),
          _ => self.take_from(&from, first),
        };
        rest.retain(|id| !self.meta.deleted.contains(&id.0));
        if !rest.is_empty() {
          // the operation that put them where the writer found them is missing
          let rest: IdSet<StrokeId> = rest.into_iter().collect();
          let blocks: Vec<BlockId> = self.page_mut(page).blocks.keys().copied().collect();
          for block in blocks {
            self.take_strokes(block, &self.strokes_among(block, &rest));
          }
        }
        for t in to {
          let mut strokes = t.strokes;
          strokes.retain(|s| !self.meta.deleted.contains(&s.id.0));
          if let Some(home) = self.home(t.block) {
            self.page_mut(home).add_strokes_op(t.block, strokes, t.after);
          }
        }
        self.sync_stats(page);
      }
      Op::RemoveStrokes { block, ids } => {
        self.meta.deleted.extend(ids.iter().map(|id| id.0));
        let page = self.page_of(block)?;
        let away = self.pages.get(&page).map(|d| d.elsewhere(block, ids.iter().copied()));
        away
          .iter()
          .flatten()
          .for_each(|(b, ids)| _ = self.take_strokes(*b, ids));
        self.take_strokes(block, &ids);
        self.sync_stats(page);
      }
      Op::TextUpdate {
        text: TextRef { block, id: made_for },
        update,
      } => {
        let page = self.home(block)?;
        if self.pages.get(&page).and_then(|p| p.texts.id(block)) != Some(made_for) {
          // the text it changes was replaced as a whole
          return None;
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
    None
  }

  /// Takes strokes out of the first of several ink blocks that has them. Returns those that none has.
  fn take_from(&mut self, from: &[BlockId], ids: Vec<StrokeId>) -> Vec<StrokeId> {
    let mut rest: IdSet<StrokeId> = ids.into_iter().collect();
    for id in from {
      if rest.is_empty() {
        break;
      }
      let there = self.strokes_among(*id, &rest);
      there.iter().for_each(|s| _ = rest.remove(s));
      self.take_strokes(*id, &there);
    }
    rest.into_iter().collect()
  }

  /// Those of `ids` that ink block `block` has.
  fn strokes_among(&self, block: BlockId, ids: &IdSet<StrokeId>) -> Vec<StrokeId> {
    match self.any_block(block).map(|b| &b.block.content) {
      Some(BlockContent::Ink(ink)) => ink.strokes.iter().map(|s| s.id).filter(|s| ids.contains(s)).collect(),
      _ => Vec::new(),
    }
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
/// writes them. `order`: see [`PageData::stroke_order`]; returns that afterwards. Other operations are ignored.
pub fn apply_stroke_ops(
  list: &mut Vec<Stroke>,
  order: &[StrokeId],
  ops: impl IntoIterator<Item = Op>,
) -> Vec<StrokeId> {
  let mut index = StrokeIndex::with_order(list, order);
  for op in ops {
    match op {
      Op::AddStrokes { strokes, after, .. } => {
        index.add(list, strokes, after);
      }
      Op::RemoveStrokes { ids, .. } => {
        index.remove(list, &ids);
      }
      _ => {}
    }
  }
  index.order(list)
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
      state.apply(op, Stamp::default());
    }
    state
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn apply(state: &mut State, op: Op) {
    let text = op.writes_text().then(random_client);
    state.apply(op, Stamp { text, turn: None });
  }
  use oxnote_core::{InkContent, InkPoint, InkTool, Paragraph, Point, TextRun};

  fn stroke() -> Stroke {
    Stroke {
      id: StrokeId::new(),
      tool: InkTool::Pen,
      color: Color::BLACK,
      width: 1.5,
      fit_to_curve: false,
      flat_ends: false,
      points: vec![InkPoint::new(1.0, 0.0)].into(),
    }
  }

  /// Many small deletes go to one trash page, which does not grow without end: each delete reads and writes it.
  #[test]
  fn deleted_blocks_fill_one_trash_page_after_the_other() {
    let page = PageId::new();
    let mut state = State::default();
    let strokes = 40;
    let ids: Vec<BlockId> = (0..100)
      .map(|_| {
        let strokes = (0..strokes).map(|_| stroke()).collect();
        let block = Block::new(Point::ZERO, BlockContent::Ink(InkContent { strokes }));
        let (id, pos) = (block.id, "a0".into());
        apply(&mut state, Op::CreateBlock { page, pos, block });
        id
      })
      .collect();
    let all = state.pages[&page].bytes;
    assert!(all > TRASH_BYTES);
    ids.iter().for_each(|id| apply(&mut state, Op::DeleteBlock { id: *id }));
    assert_eq!(state.pages[&page].bytes, 0);
    let trash = state.pages.values().filter(|d| d.trash);
    let mut sizes: Vec<usize> = trash.map(|d| d.bytes).collect();
    sizes.sort_unstable();
    assert_eq!(sizes.len(), all / TRASH_BYTES + 1);
    assert!(*sizes.last().unwrap() < TRASH_BYTES + all / 100 * 2);
    ids
      .iter()
      .for_each(|id| apply(&mut state, Op::RestoreBlock { id: *id }));
    assert_eq!(state.pages[&page].bytes, all);
    assert_eq!(state.pages[&page].counts().strokes, 100 * strokes);
  }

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
      flat_ends: false,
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
        pd.strokes.clone(),
        pd.moved.clone(),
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
