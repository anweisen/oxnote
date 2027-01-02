use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use oxnote_core::{
  Asset, AssetId, Block, BlockContent, BlockId, ImageContent, InkContent, InkTool, Notebook, NotebookId, NotebookIndex,
  Page, PageBackground, PageId, PdfPageRef, Point, Rect, Size, Stroke, StrokeId, TextContent, TextHit, TextStyle,
  asset::sniff_media_type,
};
use oxnote_ink::{
  InkStyle, NOMINAL_PRESSURE, PointerKind, Sample, Smoothing, StrokeBuilder, Tip, WetStroke, lasso_selects,
};
use oxnote_store::state::{BlockState, MetaState, PageData, State};
use oxnote_store::{
  FailedAppend, KeyError, MemoryStorage, Op, PageBefore, Storage, Store, StoreError, into_ops, key_between,
  ops_for_notebook,
};

use crate::TEXT_COMMIT_MS;
use crate::change::{Change, Placed, TextSwap, compact, inverse};
use crate::geom;
use crate::hold::{Finished, InkGesture};
use crate::marks::Marks;
use crate::text_pointer::TextPress;
use crate::textbox::{Motion, TextBox, TextCaret, TextPos};
use held::{Erased, Lifted, Tried, Work};

mod batch;
mod held;
mod highlight;
mod hits;
mod lift;
mod news;
mod pdf;
mod raise;
mod shown;
mod tree;
pub use batch::UndoBatch;
pub use highlight::TextLinesRequest;
pub use pdf::{PDF_PAGE_GAP, PdfInsert, PdfInserted, PdfReplacePlan};
pub use shown::{Context, ShownBlock};
pub use tree::{TreeEdit, TreeFacts};

/// Points per pixel at 96 dpi: a screen pixel at zoom 1, and the size an inserted image gets before it is scaled to
/// fit.
pub(crate) const PT_PER_PX: f32 = 0.75;
/// Radius around a tap that selects a stroke, points.
const TAP_RADIUS: f32 = 3.0;

#[derive(Debug, thiserror::Error)]
pub enum EditorError {
  #[error(
    "this notebook is open read-only (a OneNote file opened directly); import it into an .oxnote folder to edit it"
  )]
  ReadOnly,
  #[error("no page is open")]
  NoPage,
  #[error("page {0} does not exist")]
  NoSuchPage(PageId),
  #[error("no text box is being edited")]
  NoText,
  #[error("block {0} was deleted on another device")]
  NoSuchBlock(BlockId),
  #[error(transparent)]
  Store(#[from] StoreError),
  #[error(transparent)]
  Key(#[from] KeyError),
  #[error(transparent)]
  Pdf(#[from] oxnote_pdf::PdfError),
  #[error("PDF document {0} does not exist")]
  NoSuchDocument(oxnote_core::DocumentId),
  #[error("asset {0} is missing (not synced yet?)")]
  MissingAsset(AssetId),
  #[error("the PDF document changed since the replace was planned")]
  StalePlan,
  #[error("this page, section or group does not exist any more")]
  NoSuchEntry(uuid::Uuid),
  #[error("a section or group needs a name")]
  EmptyName,
  #[error("this page cannot be indented: the page above it is not on its level")]
  CannotIndent,
  #[error("this page is on the top level already")]
  CannotOutdent,
  #[error("groups cannot be nested any deeper")]
  TooDeep,
  #[error("this was changed on another device: look at it again first")]
  Changed,
  #[error("something that was erased or moved is not stored: the log that has it is missing")]
  NotStored,
}

/// What the pointer does. The eraser end of a pen always erases.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Tool {
  #[default]
  Pen,
  Pencil,
  Highlighter,
  /// Removes every stroke it touches.
  Eraser,
  /// Draw around strokes and blocks to select them, tap one to select it, drag inside the selection to move it.
  Lasso,
  /// Click to create a text box or to edit one.
  Text,
}

impl Tool {
  /// The kind of ink a writing tool draws, `None` for the other tools.
  pub fn ink(self) -> Option<InkTool> {
    match self {
      Tool::Pen => Some(InkTool::Pen),
      Tool::Pencil => Some(InkTool::Pencil),
      Tool::Highlighter => Some(InkTool::Highlighter),
      Tool::Eraser | Tool::Lasso | Tool::Text => None,
    }
  }
}

/// A selected thing: a whole block, or one stroke of an ink block.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Item {
  Block(BlockId),
  Stroke(BlockId, StrokeId),
}

/// What changed on the open page since the last [`Editor::take_delta`], so the canvas can update incrementally.
/// A replaced stroke (moved, undone move) shows up as removed and added.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PageDelta {
  pub header: bool,
  pub title_changed: bool,
  /// Prepare the whole page again (page switched, remote changes arrived).
  pub reload: bool,
  /// Strokes in block coordinates with their block's origin on the page (its position plus what it is anchored to,
  /// as hit testing and the canvas resolve it).
  pub added_strokes: Vec<(BlockId, Point, Stroke)>,
  pub removed_strokes: Vec<(BlockId, StrokeId)>,
  /// Blocks created, changed or deleted, also the text box being typed into ([`Editor::block`] has the current
  /// content). Changes of ink blocks' strokes are reported as strokes only.
  pub changed_blocks: Vec<BlockId>,
}

impl PageDelta {
  pub fn is_empty(&self) -> bool {
    *self == PageDelta::default()
  }
}

enum Source<S: Storage, C: Storage> {
  Store(Box<Store<S, C>>),
  ReadOnly { state: Box<State>, notebook: NotebookId },
}

enum Gesture {
  Ink(Box<InkGesture>),
  /// With where it is.
  Erase {
    last: Point,
    erased: Erased,
    tried: Option<Tried>,
  },
  Lasso(Vec<Point>),
  Drag {
    start: Point,
    offset: Point,
    items: Vec<Item>,
  },
}

/// Input that ended without being stored because another device deleted what it was for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Dropped {
  /// Text boxes with something typed that was not written.
  pub texts: usize,
  pub strokes: usize,
}

impl Dropped {
  pub fn count(&self) -> usize {
    self.texts + self.strokes
  }
}

/// When a touch gesture last moved or lifted, and the selection before it.
type Touch = (u32, Vec<Item>);

/// A finished touch gesture a pen arriving may take back.
struct PalmStep {
  /// When it lifted (ms, the clock of [`Sample::t_ms`]).
  end: u32,
  /// How many undo steps it is, on top of the ones before it: a snapped stroke is two.
  steps: usize,
  selection: Vec<Item>,
}

/// Cheap snapshot of the open page for background preparation: shares stored blocks via `Arc` instead of cloning
/// every stroke on the UI thread.
pub struct PageSnapshot {
  id: PageId,
  title: String,
  level: u8,
  created_ms: Option<i64>,
  modified_ms: Option<i64>,
  author: Option<String>,
  background: Option<PageBackground>,
  blocks: Vec<PageSnapshotBlock>,
}

enum PageSnapshotBlock {
  Shared(Arc<BlockState>),
  Owned(Block),
}

impl PageSnapshot {
  /// Materializes the full [`Page`] (intended for a worker thread).
  pub fn into_page(self) -> Page {
    Page {
      id: self.id,
      title: self.title,
      level: self.level,
      created_ms: self.created_ms,
      modified_ms: self.modified_ms,
      author: self.author,
      background: self.background,
      blocks: self
        .blocks
        .into_iter()
        .map(|b| match b {
          PageSnapshotBlock::Shared(s) => s.block.clone(),
          PageSnapshotBlock::Owned(b) => b,
        })
        .collect(),
    }
  }
}

/// Blocks of the open page in drawing order with their page origins.
struct PageCache {
  order: Vec<BlockId>,
  origins: HashMap<BlockId, Point>,
  /// Where in `order` the blocks that hide ink below them are ([`geom::hides_ink`]).
  hiding: Vec<usize>,
  /// The block that an anchor to a PDF page means.
  printouts: HashMap<PdfPageRef, BlockId>,
  /// Where in `order` the blocks that are not ink are.
  solid: Vec<usize>,
  /// Where in `order` the text blocks are.
  texts: Vec<usize>,
  /// Where in `order` the blocks with an anchor are.
  anchored: Vec<usize>,
}

/// One editing session over a notebook. Time is an input: call [`Editor::tick`] with a monotonic clock in ms before
/// forwarding events and from a timer while [`Editor::needs_tick`] (text is written after a 500 ms pause).
pub struct Editor<S: Storage, C: Storage = MemoryStorage> {
  source: Source<S, C>,
  page: Option<PageId>,
  tool: Tool,
  /// The last one that was not the text tool.
  pen_tool: Tool,
  styles: HashMap<InkTool, InkStyle>,
  eraser_radius: f32,
  now: i64,
  undo: Vec<Vec<Change>>,
  redo: Vec<Vec<Change>>,
  /// The gesture in progress comes from touch: when it last moved or lifted, and the selection before it.
  touch: Option<Touch>,
  /// Gestures that ended with a lift.
  lifts: u64,
  /// See [`Editor::text_edits`].
  text_edits: u64,
  /// Touch gestures since the last action of the user's own, newest last (see [`Editor::retract_touch`]), and the
  /// redo history the first recorded one cleared.
  palm: Vec<PalmStep>,
  palm_redo: Option<Vec<Vec<Change>>>,
  ink_layers: HashMap<PageId, BlockId>,
  /// Pages the undo history may have steps of.
  edited: HashSet<PageId>,
  cache: Option<PageCache>,
  hits: Option<hits::Hits>,
  gesture: Option<Gesture>,
  /// Gestures that ended and are not stored yet, oldest first.
  waiting: Vec<Lifted>,
  /// They are being stored, one after the other.
  settling: bool,
  /// See [`Editor::take_dropped`].
  dropped: Dropped,
  /// Undo steps that the gesture being stored became.
  made: usize,
  /// The last edit that failed, if some of it may be in the log.
  failed_edit: Option<Tried>,
  /// Why the last gesture could not be stored, as the host was told: a refresh that fails for the same reason does not
  /// tell it again.
  told: Option<String>,
  /// Size of a screen pixel in page points, see [`Editor::set_zoom`].
  pixel: f32,
  /// See [`Editor::set_pen_pixel`].
  pen_pixel: Option<f32>,
  selection: Vec<Item>,
  text: Option<TextBox>,
  failed_text: Option<FailedText>,
  /// Undo or redo steps whose write failed.
  failed_steps: Option<Box<batch::FailedSteps>>,
  /// The open text box is being written.
  writing_text: bool,
  /// Operations the store read that the host was not told of yet ([`Editor::refresh`]).
  news: usize,
  /// Times the store read any.
  reads: usize,
  delta: PageDelta,
  /// Net stroke add/remove trackers for `delta` so multi-command frames (e.g. redo + undo) emit exact net deltas.
  delta_added: HashMap<(BlockId, StrokeId), usize>,
  delta_added_slots: Vec<Option<(BlockId, Point, Stroke)>>,
  delta_removed: HashSet<(BlockId, StrokeId)>,
  bounds: HashMap<BlockId, Rect>,
  /// Text lines of PDF pages, for the highlighter.
  lines: highlight::LineCache,
  /// The typed text of the open page, for the highlighter and the eraser.
  typed: highlight::TypedText,
  /// [`Editor::selection_bounds`] until the selection or what it covers changes.
  selection_rect: Option<Option<Rect>>,
  /// Times the selection bounds were computed.
  #[cfg(test)]
  bounds_computed: usize,
}

/// A write of the open text box that failed. It may still have reached the log.
struct FailedText {
  /// Its undo step, for when it did.
  change: Change,
  /// Its [`Op::TextUpdate`]s.
  updates: Vec<Vec<u8>>,
  /// `None` if it failed before anything was written.
  append: Option<FailedAppend>,
}

impl<S: Storage, C: Storage> Editor<S, C> {
  pub fn new(store: Store<S, C>) -> Self {
    Self::with_source(Source::Store(Box::new(store)))
  }

  fn with_source(source: Source<S, C>) -> Self {
    Self {
      source,
      page: None,
      tool: Tool::Pen,
      pen_tool: Tool::Pen,
      styles: HashMap::new(),
      eraser_radius: 4.0,
      now: 0,
      undo: Vec::new(),
      redo: Vec::new(),
      touch: None,
      lifts: 0,
      text_edits: 0,
      palm: Vec::new(),
      palm_redo: None,
      ink_layers: HashMap::new(),
      edited: HashSet::new(),
      cache: None,
      hits: None,
      gesture: None,
      waiting: Vec::new(),
      settling: false,
      dropped: Dropped::default(),
      made: 0,
      failed_edit: None,
      told: None,
      pixel: PT_PER_PX,
      pen_pixel: None,
      selection: Vec::new(),
      text: None,
      failed_text: None,
      failed_steps: None,
      writing_text: false,
      news: 0,
      reads: 0,
      delta: PageDelta::default(),
      delta_added: HashMap::new(),
      delta_added_slots: Vec::new(),
      delta_removed: HashSet::new(),
      bounds: HashMap::new(),
      lines: Default::default(),
      typed: Default::default(),
      selection_rect: None,
      #[cfg(test)]
      bounds_computed: 0,
    }
  }

  pub fn is_read_only(&self) -> bool {
    matches!(self.source, Source::ReadOnly { .. })
  }

  pub fn store(&self) -> Option<&Store<S, C>> {
    match &self.source {
      Source::Store(s) => Some(s),
      Source::ReadOnly { .. } => None,
    }
  }

  /// The store, e.g. to write a snapshot. Edits made through it bypass the undo history: call [`Editor::refresh`]
  /// afterwards.
  pub fn store_mut(&mut self) -> Option<&mut Store<S, C>> {
    match &mut self.source {
      Source::Store(s) => Some(s),
      Source::ReadOnly { .. } => None,
    }
  }

  /// Ends the session: typed text and a gesture in progress are stored first. Fails, with what is not stored lost, if
  /// one of them cannot be: ask [`Editor::has_pending_input`] before.
  pub fn into_store(mut self) -> Result<Option<Store<S, C>>, EditorError> {
    let lifted = self.pointer_up();
    self.text_blur()?;
    lifted?;
    self.settle_waiting()?;
    if self.has_waiting() {
      return Err(EditorError::NotStored);
    }
    Ok(match self.source {
      Source::Store(s) => Some(*s),
      Source::ReadOnly { .. } => None,
    })
  }

  /// Tree, page metadata, assets and PDF documents (no blocks).
  pub fn meta(&self) -> &MetaState {
    match &self.source {
      Source::Store(s) => s.meta(),
      Source::ReadOnly { state, .. } => &state.meta,
    }
  }

  /// The visible tree with page summaries, without reading any page.
  pub fn index(&self) -> NotebookIndex {
    match &self.source {
      Source::Store(s) => s.index(),
      Source::ReadOnly { state, notebook } => state.meta.index(*notebook),
    }
  }

  /// The whole notebook as stored (without unwritten text; see [`Editor::page`]). Reads every page.
  pub fn notebook(&self) -> Notebook {
    match &self.source {
      Source::Store(s) => s.notebook(),
      Source::ReadOnly { state, notebook } => state.materialize(*notebook),
    }
  }

  /// [`Editor::notebook`], never missing a page: a store whose cache cannot be read rebuilds from the logs first.
  pub fn materialize(&mut self) -> Result<Notebook, EditorError> {
    Ok(match &mut self.source {
      Source::Store(s) => s.materialize()?,
      Source::ReadOnly { state, notebook } => state.materialize(*notebook),
    })
  }

  /// A block of a page in memory (the open page always is).
  fn loaded(&self, id: BlockId) -> Option<&BlockState> {
    match &self.source {
      Source::Store(s) => s.loaded_block(id),
      Source::ReadOnly { state, .. } => state.block(id),
    }
  }

  /// A page in memory (the open page always is).
  fn loaded_page(&self, page: PageId) -> Option<&PageData> {
    match &self.source {
      Source::Store(s) => s.page_data(page),
      Source::ReadOnly { state, .. } => state.pages.get(&page),
    }
  }

  /// A block on any page, read from the store's cache if its page is not in memory; `None` only for a block that does
  /// not exist (a cache file that cannot be read is an error, for code that changes what it reads).
  fn read_block(&self, id: BlockId) -> Result<Option<Cow<'_, BlockState>>, EditorError> {
    if let Some(b) = self.loaded(id) {
      return Ok(Some(Cow::Borrowed(b)));
    }
    Ok(match &self.source {
      Source::Store(s) => s.block(id)?.map(Cow::Owned),
      Source::ReadOnly { .. } => None,
    })
  }

  /// A page's blocks like [`Editor::read_block`]; `None` for a page without blocks.
  fn read_page(&self, page: PageId) -> Result<Option<Cow<'_, PageData>>, EditorError> {
    if let Some(d) = self.loaded_page(page) {
      return Ok(Some(Cow::Borrowed(d)));
    }
    Ok(match &self.source {
      Source::Store(s) => s.read_page(page)?.map(Cow::Owned),
      Source::ReadOnly { .. } => None,
    })
  }

  /// [`Editor::read_block`] for showing: an unreadable cache file reads as no block (the store warns).
  fn any_block(&self, id: BlockId) -> Option<Cow<'_, BlockState>> {
    self.read_block(id).ok().flatten()
  }

  /// [`Editor::read_page`] for showing: an unreadable cache file reads as no blocks (the store warns).
  fn any_page(&self, page: PageId) -> Option<Cow<'_, PageData>> {
    self.read_page(page).ok().flatten()
  }

  /// Brings the page of `block` into memory before it is changed.
  fn load_block(&mut self, block: BlockId) -> Result<(), EditorError> {
    if let Source::Store(s) = &mut self.source {
      s.load_block(block)?;
    }
    Ok(())
  }

  /// The cache file of a page not in memory and its expected hash, to read and decode on another thread
  /// ([`Store::decode_cached_page`]) and hand back with [`Editor::insert_prefetched_page`].
  pub fn prefetch_page_spec(&self, page: PageId) -> Option<(String, oxnote_core::ContentHash)> {
    self.store()?.prefetch_spec(page)
  }

  /// A page read ahead with [`Editor::prefetch_page_spec`]; ignored if it is no longer current.
  pub fn insert_prefetched_page(&mut self, page: PageId, data: PageData) {
    if let Some(store) = self.store_mut() {
      store.insert_prefetched_page(page, data);
    }
  }

  /// Back within the store's page cache budget once an operation that loaded other pages is done.
  fn trim(&mut self) -> Result<(), EditorError> {
    if let Source::Store(s) = &mut self.source {
      s.pin_page(self.page)?;
    }
    Ok(())
  }

  fn load_page(&mut self, page: PageId) -> Result<(), EditorError> {
    if let Source::Store(s) = &mut self.source {
      s.load_page(page)?;
    }
    Ok(())
  }

  fn writable(&self) -> Result<(), EditorError> {
    match self.is_read_only() {
      true => Err(EditorError::ReadOnly),
      false => Ok(()),
    }
  }

  /// Writes `ops`, worked out after [`Editor::look`], as one edit: all of them are there for every reader, or none.
  fn apply_ops(&mut self, ops: Vec<Op>) -> Result<(), EditorError> {
    self.apply_edits(ops, &[]).1
  }

  /// [`Editor::apply_ops`] for several edits, see [`Store::apply_prepared_edits`].
  fn apply_edits(&mut self, ops: Vec<Op>, cuts: &[usize]) -> (usize, Result<(), EditorError>) {
    if ops.is_empty() {
      return (0, Ok(()));
    }
    let Source::Store(s) = &mut self.source else {
      return (0, Err(EditorError::ReadOnly));
    };
    let (written, applied) = s.apply_prepared_edits(ops, cuts, self.now);
    let n = s.take_news();
    self.take_in(n, None);
    (written, applied.map_err(Into::into))
  }

  pub(super) fn delta_remove_stroke(&mut self, block: BlockId, id: StrokeId) {
    let key = (block, id);
    if let Some(slot) = self.delta_added.remove(&key) {
      self.delta_added_slots[slot] = None;
      return;
    }
    if self.delta_removed.insert(key) {
      self.delta.removed_strokes.push(key);
    }
  }

  pub(super) fn delta_add_stroke(&mut self, block: BlockId, origin: Point, stroke: Stroke) {
    let key = (block, stroke.id);
    if let Some(&slot) = self.delta_added.get(&key) {
      self.delta_added_slots[slot] = Some((block, origin, stroke));
    } else {
      let slot = self.delta_added_slots.len();
      self.delta_added.insert(key, slot);
      self.delta_added_slots.push(Some((block, origin, stroke)));
    }
  }

  pub(super) fn delta_reload(&mut self) {
    self.delta.reload = true;
    self.delta.removed_strokes.clear();
    self.delta_added.clear();
    self.delta_added_slots.clear();
    self.delta_removed.clear();
  }

  // ---- clock, page, tools

  /// Advance the clock (ms, monotonic); writes the text box once typing paused for [`TEXT_COMMIT_MS`].
  pub fn tick(&mut self, now_ms: i64) -> Result<(), EditorError> {
    self.now = now_ms;
    if let Some(t) = &self.text
      && (t.original_title.is_none() || self.text_left())
      && now_ms - t.last_edit >= TEXT_COMMIT_MS
    {
      self.write_typed()?;
    }
    Ok(())
  }

  /// Whether text waits to be written, so the host should keep calling [`Editor::tick`].
  pub fn needs_tick(&self) -> bool {
    self.text.as_ref().is_some_and(|t| t.dirty) || self.text_left()
  }

  pub fn tick_due(&self) -> bool {
    self.needs_tick() && !self.editing_title()
  }

  pub fn page_id(&self) -> Option<PageId> {
    self.page
  }

  /// Switch to a page: text is written, a stroke in progress is stored where it was drawn, the selection and any other
  /// gesture are dropped, the delta asks for a reload.
  pub fn open_page(&mut self, page: PageId) -> Result<(), EditorError> {
    let there = |ed: &Self| match ed.meta().pages.contains_key(&page) && !ed.deleted_above(page) {
      true => Ok(()),
      false => Err(EditorError::NoSuchPage(page)),
    };
    there(self)?;
    self.end_gesture()?;
    self.text_blur()?;
    // that can have read that another device deleted it
    there(self)?;
    if let Source::Store(s) = &mut self.source {
      s.pin_page(Some(page))?;
    }
    self.switch_to(Some(page));
    Ok(())
  }

  fn switch_to(&mut self, page: Option<PageId>) {
    self.page = page;
    self.forget_palm();
    self.selection.clear();
    self.typed.clear();
    self.invalidate(true);
    self.delta = PageDelta {
      title_changed: self.delta.title_changed,
      reload: true,
      ..Default::default()
    };
    self.delta_added.clear();
    self.delta_added_slots.clear();
    self.delta_removed.clear();
  }

  /// The open page as it is now, including text typed but not yet written.
  pub fn page(&self) -> Option<Page> {
    let id = self.page?;
    let ps = self.meta().pages.get(&id)?;
    let hidden = self.hidden_blocks(id);
    let mut order = self.order(id);
    if let Some(t) = self
      .text
      .as_ref()
      .filter(|t| t.original_title.is_none() && t.page == id)
      && !order.iter().any(|(_, b)| *b == t.block)
    {
      order.push((t.pos.as_str(), t.block));
      order.sort_unstable();
    }
    Some(Page {
      id,
      title: ps.title.clone(),
      level: ps.level,
      created_ms: ps.created_ms,
      modified_ms: ps.modified_ms,
      author: ps.author.clone(),
      background: ps.background.clone(),
      blocks: order
        .into_iter()
        .filter(|(_, b)| !hidden.contains(b))
        .filter_map(|(_, b)| self.block(b))
        .collect(),
    })
  }

  /// Like [`Editor::page`], sharing stored blocks via `Arc` so the UI thread does not clone thousands of strokes
  /// before handing the page to a background [`oxnote_canvas::PagePreparer`].
  pub fn page_snapshot(&self) -> Option<PageSnapshot> {
    let id = self.page?;
    let ps = self.meta().pages.get(&id)?;
    let hidden = self.hidden_blocks(id);
    let mut order = self.order(id);
    if let Some(t) = self
      .text
      .as_ref()
      .filter(|t| t.original_title.is_none() && !t.stored && t.page == id)
    {
      order.push((t.pos.as_str(), t.block));
      order.sort_unstable();
    }
    let loaded_blocks = self.loaded_page(id).map(|p| &p.blocks);
    let blocks = order
      .into_iter()
      .filter(|(_, b)| !hidden.contains(b))
      .filter_map(|(_, b)| {
        if self.text.as_ref().is_some_and(|t| t.block == b) {
          return self.block(b).map(PageSnapshotBlock::Owned);
        }
        if let Some(shared) = loaded_blocks.and_then(|m| m.get(&b)) {
          return Some(PageSnapshotBlock::Shared(Arc::clone(shared)));
        }
        self.block(b).map(PageSnapshotBlock::Owned)
      })
      .collect();
    Some(PageSnapshot {
      id,
      title: ps.title.clone(),
      level: ps.level,
      created_ms: ps.created_ms,
      modified_ms: ps.modified_ms,
      author: ps.author.clone(),
      background: ps.background.clone(),
      blocks,
    })
  }

  /// A block as it is now (with unwritten text).
  pub fn block(&self, id: BlockId) -> Option<Block> {
    if let Some(t) = self
      .text
      .as_ref()
      .filter(|t| t.original_title.is_none() && t.block == id)
    {
      // the text it had is not copied
      let written = self.any_block(id);
      let (position, size, anchor) = written.map_or((t.position, None, None), |s| {
        let b = &s.block;
        (b.position, b.size, b.anchor)
      });
      return Some(Block {
        id,
        position,
        size,
        anchor,
        content: BlockContent::Text(t.content.clone()),
      });
    }
    self.any_block(id).map(|b| b.into_owned().block)
  }

  /// Blocks of a page in memory in drawing order.
  fn order(&self, page: PageId) -> Vec<(&str, BlockId)> {
    self.loaded_page(page).map(PageData::order).unwrap_or_default()
  }

  pub fn tool(&self) -> Tool {
    self.tool
  }

  /// The tool a pen uses with the hand: the last one that was not the text tool, which may only have been lent.
  pub fn pen_tool(&self) -> Tool {
    self.pen_tool
  }

  /// Leaving the text tool writes and closes the text box; leaving lasso ends any active selection drag. The tool is
  /// chosen also if this fails: then the text is not written yet, is kept and shown without a caret, and is written with
  /// the next [`Editor::tick`], [`Editor::refresh`] or edit that can.
  pub fn set_tool(&mut self, tool: Tool) -> Result<(), EditorError> {
    let left = match tool {
      Tool::Text => Ok(()),
      _ => self.leave_text(),
    };
    if let Err(e) = &left {
      self.told = Some(cause(e));
    }
    if tool != Tool::Lasso {
      self.cancel_drag();
    }
    // choosing a tool, also the one already set (the hand keeps the pen's tool), is the user's own action
    self.forget_palm();
    self.tool = tool;
    if tool != Tool::Text {
      self.pen_tool = tool;
    }
    left
  }

  pub fn style(&self, tool: InkTool) -> InkStyle {
    self
      .styles
      .get(&tool)
      .copied()
      .unwrap_or_else(|| InkStyle::for_tool(tool))
  }

  /// The tip a hovering pointer shows with `tool` selected (`None`: the hand): what it would do if it touched here, at
  /// half pressure. `None` where it draws nothing on the page: the text tool, the mouse with the hand, touch, ink or
  /// eraser in a read-only document. While edits are paused the host, which refuses the touch, shows no tip.
  pub fn hover_tip(&self, kind: PointerKind, tool: Option<Tool>) -> Option<Tip> {
    let tool = match kind {
      PointerKind::Touch => return None,
      PointerKind::Eraser => Tool::Eraser,
      PointerKind::Mouse => tool?,
      PointerKind::Pen => tool.unwrap_or_else(|| self.pen_tool()),
    };
    if tool != Tool::Lasso {
      self.writable().ok()?;
    }
    match tool {
      Tool::Pen | Tool::Pencil | Tool::Highlighter => {
        let style = self.style(tool.ink()?);
        let factor = match kind {
          // no pressure: the nominal width
          PointerKind::Mouse => 1.0,
          _ => style.response.factor(NOMINAL_PRESSURE),
        };
        Some(Tip::Ink {
          tool: style.tool,
          color: style.color,
          width: style.width * factor,
        })
      }
      Tool::Eraser => Some(Tip::Eraser {
        radius: self.eraser_radius,
      }),
      Tool::Lasso => Some(Tip::Lasso),
      Tool::Text => None,
    }
  }

  /// Colour, width and pressure response for new strokes of `style.tool`.
  pub fn set_style(&mut self, style: InkStyle) {
    self.styles.insert(style.tool, style);
  }

  pub fn set_eraser_radius(&mut self, radius_pt: f32) {
    self.eraser_radius = radius_pt.max(0.0);
  }

  /// Laid-out page rectangles of blocks (the canvas knows text heights); used for clicks and the lasso. Blocks
  /// without an entry use an estimate.
  pub fn set_block_bounds(&mut self, bounds: HashMap<BlockId, Rect>) {
    self.typed.all_moved(&bounds);
    self.bounds = bounds;
    self.selection_rect = None;
  }

  pub fn take_delta(&mut self) -> PageDelta {
    let mut delta = std::mem::take(&mut self.delta);
    delta.added_strokes = self.delta_added_slots.drain(..).flatten().collect();
    self.delta_added.clear();
    self.delta_removed.clear();
    delta
  }

  /// Read what other devices wrote; returns the number of new operations, also of those the store read by itself since
  /// the last call. The page is reloaded or the changed blocks are, and a text box or selection whose block disappeared
  /// is dropped. A page that the tree no longer shows is closed: none is open then, and what was not written yet on it is
  /// dropped. The open text box writes its pending edits first and then shows the merged text, so typing on never
  /// overwrites what other devices wrote. While they cannot be written (edits are paused, [`Store::writable`]) they
  /// stay in the box, on top of what others wrote, until a refresh ends the pause. Gestures that could not be stored
  /// ([`Editor::has_waiting`]) are tried again; why that fails is an error once, not with every refresh.
  pub fn refresh(&mut self) -> Result<usize, EditorError> {
    self.refresh_with(Store::refresh)
  }

  /// [`Editor::refresh`] for a host with another way to `read` the folder ([`Store::follow_folder`],
  /// [`Store::retry_writing`]).
  pub fn refresh_with<E: Into<EditorError>>(
    &mut self,
    read: impl FnOnce(&mut Store<S, C>) -> Result<usize, E>,
  ) -> Result<usize, EditorError> {
    let unwritten = |ed: &Self| ed.text.as_ref().is_some_and(|t| t.stored && t.dirty);
    // twice: the first try may fail after it reached the log, which the second one notices
    let waiting = self.waiting.len();
    if unwritten(self) && self.write_typed().is_err() {
      let _ = self.write_typed();
    }
    self.read_logs(read)?;
    if self.store_writable() {
      let mut written = self.settle_waiting();
      if written.is_ok() && unwritten(self) {
        written = self.write_typed();
      }
      if self.waiting.len() < waiting {
        // the host shows the page again
        self.news += 1;
      }
      if let Err(e) = written
        && !(self.can_wait(&e) && self.is_told(&e))
      {
        self.told = Some(cause(&e));
        return Err(e);
      }
    }
    self.forget_told();
    Ok(std::mem::take(&mut self.news))
  }

  /// What was typed or drawn and is gone since the last call, because another device deleted its text box or page before
  /// it was stored. No call fails for it. An erase or a move ends with its target too and does not count: nothing of it
  /// is missed. It happens whenever the folder is read, by [`Editor::refresh`] or by an edit, and is kept until asked.
  pub fn take_dropped(&mut self) -> Dropped {
    std::mem::take(&mut self.dropped)
  }

  /// The text box is gone, and what was typed with it unless that is `stored`.
  pub(super) fn drop_text(&mut self, stored: bool) {
    let text = self.text.take();
    self.failed_text = None;
    self.dropped.texts += usize::from(text.is_some_and(|t| t.dirty) && !stored);
  }

  fn read_logs<E: Into<EditorError>>(
    &mut self,
    read: impl FnOnce(&mut Store<S, C>) -> Result<usize, E>,
  ) -> Result<(), EditorError> {
    if let Source::Store(s) = &mut self.source {
      s.watch_page(self.page);
      let read = read(s);
      let n = read.as_ref().map_or_else(|_| 0, |n| *n) + s.take_news();
      let before = if n > 0 { s.page_before() } else { None };
      s.watch_page(None);
      let settled = self.settle_failed_steps();
      self.take_in(n, before);
      read.map_err(Into::into)?;
      settled?;
    }
    Ok(())
  }

  /// Settles the store before an edit is worked out from what it holds, and stores what came before that edit.
  fn look(&mut self) -> Result<(), EditorError> {
    self.read_ahead()?;
    self.settle_waiting()
  }

  /// Settles the store and takes in what that read.
  fn read_ahead(&mut self) -> Result<(), EditorError> {
    let Source::Store(s) = &mut self.source else {
      return Err(EditorError::ReadOnly);
    };
    let ready = s.prepare_edit();
    let n = s.take_news();
    let settled = self.settle_failed_steps();
    self.take_in(n, None);
    ready?;
    settled
  }

  /// The store read `n` operations: the page, the open text box and the selection follow, and the next
  /// [`Editor::refresh`] tells the host. With `before` the delta has the changed blocks if they are few.
  fn take_in(&mut self, n: usize, before: Option<PageBefore>) {
    if n == 0 {
      return;
    }
    self.news += n;
    self.reads += 1;
    let changed = before.and_then(|b| self.changed_since(&b));
    self.invalidate(changed.as_ref().is_none_or(|c| c.ink));
    match changed {
      Some(changed) => self.delta.changed_blocks.extend(changed.blocks),
      None => self.delta.reload = true,
    }
    self.leave_gone_pages();
    // while the box is being written, that merges it; if its page cannot be loaded, its next write does or fails
    if !self.writing_text {
      let _ = self.merge_text();
    }
    self.prune_selection();
  }

  fn store_writable(&self) -> bool {
    self.store().is_some_and(|s| s.pause_reason().is_none())
  }

  /// Brings the open text box up to what its block holds now: what was typed and not written yet goes on top.
  fn merge_text(&mut self) -> Result<(), EditorError> {
    let typed_is_stored = self.typed_is_stored();
    self.settle_failed_text();
    let (Some(t), Source::Store(s)) = (&mut self.text, &mut self.source) else {
      return Ok(());
    };
    if t.original_title.is_some() {
      return Ok(());
    }
    let id = t.block;
    if t.stored && t.base.as_ref().is_some_and(|b| s.same_text_base(id, b)) {
      return Ok(());
    }
    let Some(now) = s.text_base(id)? else {
      // not deleted: the log that created it is away, or this is an older copy of the folder
      let lost = !s.meta().deleted.contains(&id.0);
      let stored = t.stored;
      // no longer text: a stale copy would overwrite the other device's content as a whole
      if self.any_block(id).is_some() || (stored && !lost) {
        self.drop_text(typed_is_stored);
        self.text_waits_no_more();
        self.selection_rect = None;
        self.delta.changed_blocks.push(id);
      }
      return Ok(());
    };
    // also a new box whose write seemed to fail
    t.stored = true;
    let seen = t.base.as_ref().is_some_and(|b| b.content() == now.content());
    if seen || t.content == *now.content() {
      t.base = Some(now);
      return Ok(());
    }
    let merged = match &t.base {
      Some(base) if t.dirty => s.rebase_text(id, base, &t.content)?,
      _ => None,
    };
    let base = match merged {
      Some(merged) => merged,
      // replaced as a whole: the last writer wins
      None if t.dirty => {
        t.base = Some(now);
        return Ok(());
      }
      None => now,
    };
    if *base.content() != t.content {
      t.rebase(base.content().clone());
      self.delta.changed_blocks.push(id);
    }
    t.base = Some(base);
    Ok(())
  }

  /// Once the own log can be read again it shows whether a failed write of the open text box reached it.
  fn settle_failed_text(&mut self) {
    if !self.store_writable() {
      return;
    }
    let Some(FailedText { change, .. }) = self.failed_text.take() else {
      return;
    };
    if let Change::Title { page, to, .. } = &change {
      if self.meta().pages.get(page).is_some_and(|p| p.title == *to) {
        self.record_text(change);
        self.delta.title_changed = true;
      }
      return;
    }
    let Change::Block { id, to, .. } = &change else { return };
    let id = *id;
    if *to != self.placed(id) {
      return;
    }
    let Some(t) = self.text.as_mut().filter(|t| t.block == id) else {
      return;
    };
    if to.is_none() {
      // further typing needs a fresh id: this one is tombstoned
      t.renew();
      self.delta.changed_blocks.push(t.block);
    }
    self.delta.changed_blocks.push(id);
    self.record_text(change);
    let ink = self.page.is_some_and(|p| self.carry_ink(p, &[(id, false)]));
    self.invalidate(ink);
    self.bounds.remove(&id);
  }

  fn invalidate(&mut self, hits: bool) {
    self.cache = None;
    self.typed.changed();
    self.selection_rect = None;
    if hits {
      self.hits = None;
    }
  }

  fn cache(&mut self) -> Result<&PageCache, EditorError> {
    let page = self.page.ok_or(EditorError::NoPage)?;
    if self.cache.is_none() {
      let hidden = self.hidden_blocks(page);
      let order: Vec<BlockId> = self
        .order(page)
        .into_iter()
        .map(|(_, b)| b)
        .filter(|b| !hidden.contains(b))
        .collect();
      let blocks: Vec<&Block> = order.iter().filter_map(|b| self.loaded(*b)).map(|b| &b.block).collect();
      let (origins, printouts) = geom::origins(&blocks);
      let (mut hiding, mut solid, mut texts, mut anchored) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
      for (i, b) in blocks.iter().enumerate() {
        if !matches!(b.content, BlockContent::Ink(_)) {
          solid.push(i);
          hiding.extend(geom::hides_ink(&b.content).then_some(i));
          if matches!(b.content, BlockContent::Text(_)) {
            texts.push(i);
          }
        }
        anchored.extend(b.anchor.is_some().then_some(i));
      }
      self.cache = Some(PageCache {
        order,
        origins,
        hiding,
        solid,
        texts,
        printouts,
        anchored,
      });
    }
    Ok(self.cache.as_ref().expect("just built"))
  }

  /// Adds new ink blocks to the cache. False if they do not simply go on top.
  fn cache_new_ink(&mut self, ids: &[BlockId]) -> bool {
    let grown = ids.iter().all(|id| self.cache_on_top(*id));
    #[cfg(debug_assertions)]
    if grown && !ids.is_empty() {
      let old = self.cache.take().expect("grown");
      let new = self.cache().expect("open page");
      assert_eq!(
        (
          &old.order,
          &old.origins,
          &old.hiding,
          &old.solid,
          &old.texts,
          &old.anchored
        ),
        (
          &new.order,
          &new.origins,
          &new.hiding,
          &new.solid,
          &new.texts,
          &new.anchored
        )
      );
    }
    grown
  }

  fn cache_on_top(&mut self, id: BlockId) -> bool {
    let Some(b) = self.loaded(id) else { return false };
    let position = b.block.position;
    let last = self.cache.as_ref().and_then(|c| c.order.last());
    let above = last.and_then(|l| self.loaded(*l)).is_some_and(|l| l.pos < b.pos);
    if !above || b.block.anchor.is_some() || !matches!(b.block.content, BlockContent::Ink(_)) {
      return false;
    }
    if let Some(cache) = &mut self.cache {
      cache.order.push(id);
      cache.origins.insert(id, position);
    }
    true
  }

  fn origin(&mut self, block: BlockId) -> Result<Point, EditorError> {
    let open = self.text.as_ref().filter(|t| t.block == block).map(|t| t.position);
    let stored = self.cache()?.origins.get(&block).copied();
    // an open text box may not be stored, or its log is away
    Ok(stored.or(open).unwrap_or(Point::ZERO))
  }

  fn placed(&self, id: BlockId) -> Option<Arc<Placed>> {
    self.any_block(id).map(|b| {
      let b = b.into_owned();
      Arc::new(Placed {
        pos: b.pos,
        block: b.block,
      })
    })
  }

  /// A stroke and the id of the stroke before it in its block (O(1) when the block's stroke index is built).
  fn stroke_of(&self, block: BlockId, id: StrokeId) -> Option<(Option<StrokeId>, &Stroke)> {
    match &self.source {
      Source::Store(s) => s.stroke_of(block, id),
      Source::ReadOnly { state, .. } => state.stroke_of(block, id),
    }
  }

  /// The last stroke of an ink block on a loaded page, also if it is erased: what is drawn next goes behind it, on top
  /// of all that may come back.
  fn last_stroke(&self, block: BlockId) -> Option<StrokeId> {
    match &self.source {
      Source::Store(s) => s.last_stroke(block),
      Source::ReadOnly { state, .. } => state.last_stroke(block),
    }
  }

  /// See [`PageData::stroke_order`].
  fn stroke_order(&self, page: PageId, block: BlockId) -> Vec<StrokeId> {
    let order = self.loaded_page(page).and_then(|p| p.stroke_order(block));
    order.unwrap_or_default()
  }

  fn ensure_stroke_index(&mut self, block: BlockId) {
    match &mut self.source {
      Source::Store(s) => s.ensure_stroke_index(block),
      Source::ReadOnly { state, .. } => state.ensure_stroke_index(block),
    }
  }

  /// Order key after the topmost block of the open page.
  fn key_on_top(&mut self) -> Result<String, EditorError> {
    let last = self.cache()?.order.last().copied();
    let last = last.and_then(|b| self.loaded(b)).map(|b| b.pos.clone());
    Ok(key_between(last.as_deref(), None)?)
  }

  fn block_rect(&mut self, id: BlockId) -> Result<Option<Rect>, EditorError> {
    if let Some(r) = self.bounds.get(&id) {
      return Ok(Some(*r));
    }
    let origin = self.origin(id)?;
    Ok(self.block(id).map(|b| geom::estimate(&b, origin)))
  }

  // ---- applying changes (see `editor/batch.rs`)

  /// The store read more since a change of a block was worked out: what the change leaves alone stays as it is now.
  /// False if the block is gone.
  pub(super) fn keep_news(
    &mut self,
    id: BlockId,
    from: &Option<Arc<Placed>>,
    to: &mut Option<Arc<Placed>>,
  ) -> Result<bool, EditorError> {
    let (Some(from), Some(to)) = (from, to) else {
      return Ok(true);
    };
    self.load_block(id)?;
    let Some(cur) = self.placed(id).map(Arc::unwrap_or_clone) else {
      return Ok(false);
    };
    let to = Arc::make_mut(to);
    fn keep<T: PartialEq>(from: &T, to: &mut T, cur: T) {
      if *from == *to {
        *to = cur;
      }
    }
    keep(&from.pos, &mut to.pos, cur.pos);
    keep(&from.block.position, &mut to.block.position, cur.block.position);
    keep(&from.block.size, &mut to.block.size, cur.block.size);
    keep(&from.block.anchor, &mut to.block.anchor, cur.block.anchor);
    keep(&from.block.content, &mut to.block.content, cur.block.content);
    Ok(true)
  }

  fn remap_all(&mut self, map: &HashMap<BlockId, BlockId>) {
    self.selection_rect = None;
    let (waiting, moved) = Self::waiting_parts(&mut self.waiting);
    let steps = self.undo.iter_mut().chain(&mut self.redo).flatten();
    steps.chain(waiting).for_each(|c| c.remap(map));
    for b in self.ink_layers.values_mut() {
      if let Some(n) = map.get(b) {
        *b = *n;
      }
    }
    for item in self.selection.iter_mut().chain(moved) {
      match item {
        Item::Block(b) | Item::Stroke(b, _) => {
          if let Some(n) = map.get(b) {
            *b = *n;
          }
        }
      }
    }
  }

  /// One undo step; redo history ends here.
  fn commit(&mut self, changes: Vec<Change>) -> Result<(), EditorError> {
    let applied = self.run(changes, false)?;
    self.record(applied);
    Ok(())
  }

  fn record(&mut self, mut applied: Vec<Change>) {
    self.without_new_layers(&mut applied);
    if !applied.is_empty() {
      compact(&mut applied);
      self.edited.extend(self.page);
      self.edited.extend(applied.iter().filter_map(|c| match c {
        Change::Block { page, .. } => Some(*page),
        _ => None,
      }));
      self.undo.push(applied);
      self.made += 1;
      self.redo.clear();
      self.forget_palm();
    }
  }

  /// Undo leaves a new layer there, empty: another device may have put other ink into it, which would go with it.
  fn without_new_layers(&self, changes: &mut Vec<Change>) {
    let empty = |p: &Placed| matches!(&p.block.content, BlockContent::Ink(ink) if ink.strokes.is_empty());
    changes.retain(|c| !matches!(c, Change::Block { from: None, to: Some(p), .. } if empty(p)));
  }

  /// An action of the user's own (a mouse press, a touch mode change): touch strokes before it are no longer taken
  /// back. Edits, undo, redo, tool and page changes, and pen or mouse gestures do this themselves.
  pub fn keep_touch_strokes(&mut self) {
    self.forget_palm();
  }

  fn forget_palm(&mut self) {
    self.palm.clear();
    self.palm_redo = None;
    self.waiting.iter_mut().for_each(|l| l.touch = None);
  }

  /// Takes back the touch gestures that lifted at or after `since_ms` (the clock of [`Sample::t_ms`]): a palm that drew
  /// before the pen came ([`crate::route::Palm`]). They leave no undo step, the selection is as before them and the
  /// redo history they cleared comes back. Gestures before an action of the user's own stay. A step whose removal
  /// fails stays on the undo history. Returns whether anything changed.
  pub fn retract_touch(&mut self, since_ms: f64) -> Result<bool, EditorError> {
    let (waited, taken_back) = self.retract_waiting(since_ms);
    let mut changed = waited.is_some();
    let (waited_end, mut selection) = waited.unzip();
    if self.palm.iter().any(|s| s.steps > 0 && f64::from(s.end) >= since_ms) {
      // what else waits is no step of these; if it fails, so does what follows
      let _ = self.look();
    }
    while let Some(step) = self.palm.last()
      && f64::from(step.end) >= since_ms
    {
      while self.palm.last().is_some_and(|s| s.steps > 0)
        && let Some(group) = self.undo.last()
      {
        let back = inverse(group);
        if self.back_is_away(&back) {
          changed = true;
          self.hold_back(back);
          self.undo.pop();
          if let Some(step) = self.palm.last_mut() {
            step.steps -= 1;
          }
          continue;
        }
        match self.run(back, true) {
          Ok(applied) => changed |= !applied.is_empty(),
          // the step stays, and undoing it later skips what is gone because the write reached the log all the same; the
          // steps after it are taken back, their selection too
          Err(e) => {
            if let Some(selection) = selection {
              self.select(selection);
              self.selection_rect = None;
            }
            self.drop_gone_strokes();
            return Err(e);
          }
        }
        self.undo.pop();
        if let Some(step) = self.palm.last_mut() {
          step.steps -= 1;
        }
      }
      if let Some(step) = self.palm.pop()
        && waited_end.is_none_or(|end| step.end <= end)
      {
        selection = Some(step.selection);
      }
    }
    if let Some(selection) = selection {
      changed |= selection != self.selection;
      self.select(selection);
      self.selection_rect = None;
    }
    // the redo history comes back once no step that cleared it is left (selection-only ones cleared nothing)
    if !self.palm.iter().any(|s| s.steps > 0)
      && let Some(redo) = self.palm_redo.take()
    {
      self.redo = redo;
    }
    // older ones stay for good: the pen came after them
    self.forget_palm();
    if changed {
      self.drop_gone_strokes();
      self.prune_selection();
      self.trim()?;
    }
    taken_back?;
    Ok(changed)
  }

  /// Leaves out of the delta what was added and is gone again: a snapped stroke goes back to the drawn one on its way
  /// out.
  fn drop_gone_strokes(&mut self) {
    let mut i = 0;
    while i < self.delta_added_slots.len() {
      let drop_it = self.delta_added_slots[i]
        .as_ref()
        .is_some_and(|(b, _, s)| self.stroke_of(*b, s.id).is_none());
      if drop_it && let Some((b, _, s)) = self.delta_added_slots[i].take() {
        self.delta_added.remove(&(b, s.id));
      }
      i += 1;
    }
  }

  // ---- undo

  pub fn can_undo(&self) -> bool {
    !self.undo.is_empty() || self.undoes_waiting()
  }

  /// Whether what an undo takes back first is not stored yet: that needs no store, so it works while edits are paused.
  pub fn undoes_waiting(&self) -> bool {
    self.text.as_ref().is_some_and(|t| t.dirty) || self.newest_waiting().is_some()
  }

  pub fn can_redo(&self) -> bool {
    !self.redo.is_empty() && self.newest_waiting().is_none()
  }

  /// Number of recorded steps currently on the undo stack (excluding any uncommitted open text box).
  pub fn undo_len(&self) -> usize {
    self.undo.len()
  }

  /// A burst failed to write and the log has not been read since: `undo_len` and `redo_len` may still change.
  pub fn history_unsettled(&self) -> bool {
    self.failed_steps.is_some()
  }

  /// Number of recorded steps currently on the redo stack.
  pub fn redo_len(&self) -> usize {
    self.redo.len()
  }

  /// Reverts the latest step of this session (pending text is written and closed first). Items changed by another
  /// device since are left as they are. A stroke or lasso in progress goes on; an eraser stops, and what it removed is
  /// the latest step; a dragged selection goes back to where it was. Returns whether anything changed.
  pub fn undo(&mut self) -> Result<bool, EditorError> {
    self.step(true)
  }

  pub fn redo(&mut self) -> Result<bool, EditorError> {
    self.step(false)
  }

  // ---- pointer

  /// Starts a gesture with the current tool (or the eraser for [`PointerKind::Eraser`]). Fails, and nothing begins, if
  /// a gesture before it still cannot be stored; text that cannot does not keep one from beginning, but another text
  /// box. An eraser that is refused goes on ([`Editor::in_gesture`]).
  pub fn pointer_down(&mut self, kind: PointerKind, sample: Sample) -> Result<(), EditorError> {
    // still there: its lift got lost
    self.end_gesture()?;
    self.page.ok_or(EditorError::NoPage)?;
    match kind {
      PointerKind::Touch => self.touch = Some((sample.t_ms, self.selection.clone())),
      _ => self.forget_palm(),
    }
    let p = Point::new(sample.x, sample.y);
    let tool = if kind == PointerKind::Eraser {
      Tool::Eraser
    } else {
      self.tool
    };
    if tool != Tool::Text
      && let Err(e) = self.leave_text()
      && !self.can_wait(&e)
    {
      return Err(e);
    }
    // writing the text can have read that another device deleted it
    self.page.ok_or(EditorError::NoPage)?;
    match tool {
      Tool::Pen | Tool::Pencil | Tool::Highlighter => {
        self.writable()?;
        let style = self.style(tool.ink().expect("ink tools"));
        let b = match self.pen_pixel {
          Some(pixel) if kind == PointerKind::Pen => StrokeBuilder::with_smoothing(style, Smoothing::Pixels { pixel }),
          _ => StrokeBuilder::new(style, kind),
        };
        self.gesture = Some(Gesture::Ink(Box::new(InkGesture::new(b, sample))));
      }
      Tool::Eraser => {
        self.writable()?;
        self.gesture = Some(Gesture::Erase {
          last: p,
          erased: Erased::default(),
          tried: None,
        });
        self.erase(&[p, p])?;
      }
      Tool::Lasso => {
        if !self.selection.is_empty() && geom::picks_up(self.selection_bounds()?, p) {
          self.gesture = Some(Gesture::Drag {
            start: p,
            offset: Point::ZERO,
            items: self.selection.clone(),
          });
        } else {
          self.clear_selection();
          self.gesture = Some(Gesture::Lasso(vec![p]));
        }
      }
      Tool::Text => {
        self.text_click(p)?;
      }
    }
    Ok(())
  }

  /// Samples of one move event (coalesced ones in order, predicted ones last).
  pub fn pointer_move(&mut self, samples: &[Sample]) -> Result<(), EditorError> {
    if let Some((end, _)) = &mut self.touch
      && let Some(s) = samples.iter().rev().find(|s| !s.predicted)
    {
      *end = s.t_ms;
    }
    match &mut self.gesture {
      None => {}
      Some(Gesture::Ink(ink)) => ink.push(samples, self.pixel),
      Some(Gesture::Erase { last, .. }) => {
        let samples = samples.iter().filter(|s| !s.predicted);
        let path: Vec<Point> = std::iter::once(*last)
          .chain(samples.map(|s| Point::new(s.x, s.y)))
          .collect();
        if let Some(end) = path.last() {
          *last = *end;
        }
        return self.erase(&path);
      }
      Some(Gesture::Lasso(path)) => path.extend(samples.iter().filter(|s| !s.predicted).map(|s| Point::new(s.x, s.y))),
      Some(Gesture::Drag { start, offset, .. }) => {
        if let Some(s) = samples.iter().rev().find(|s| !s.predicted) {
          *offset = Point::new(s.x - start.x, s.y - start.y);
        }
      }
    }
    Ok(())
  }

  /// How long after the last sample a held stroke snaps to a shape if no other one comes (ms): the host then calls
  /// [`Editor::pointer_rested`]. `None` while there is nothing to wait for.
  pub fn hold_due(&self) -> Option<u32> {
    match &self.gesture {
      Some(Gesture::Ink(ink)) => ink.due(),
      _ => None,
    }
  }

  /// The pointer is down and sent nothing for `ms` after its last sample, as pens and mice at rest do. An app that
  /// stalled sees the same: if the time of the next sample or lift ([`Editor::pointer_up_at`]) is within that rest, it
  /// is taken back.
  pub fn pointer_rested(&mut self, ms: u32) -> Result<(), EditorError> {
    if let Some(Gesture::Ink(ink)) = &mut self.gesture {
      ink.rested(ms, self.pixel);
    }
    Ok(())
  }

  /// Whether [`Editor::wet`] is a clean shape in place of the ink drawn so far. Lifting now stores the shape.
  pub fn snapped(&self) -> bool {
    matches!(&self.gesture, Some(Gesture::Ink(ink)) if ink.snapped())
  }

  /// Ends the gesture: stores the stroke (snapped to its shape or, for a highlighter, to PDF text: the ink as drawn is
  /// one undo away), closes the erase step, selects what the lasso holds, moves a dragged selection.
  pub fn pointer_up(&mut self) -> Result<(), EditorError> {
    self.lifts += u64::from(self.gesture.is_some());
    let (work, tried) = match self.gesture.take() {
      None if self.touch.is_none() => return Ok(()),
      None => (Work::Nothing, None),
      Some(Gesture::Ink(ink)) => match ink.finish(StrokeId::new()) {
        Some(stroke) => (Work::Ink(stroke, None), None),
        None => (Work::Nothing, None),
      },
      Some(Gesture::Erase { erased, tried, .. }) => (Work::Erase(erased), tried),
      Some(Gesture::Lasso(path)) => (Work::Lasso(path), None),
      Some(Gesture::Drag { offset, items, .. }) => (Work::Drag(offset, items), None),
    };
    self.lift(work, tried)
  }

  /// [`Editor::pointer_up`] for a pointer that lifted at `t_ms` (the clock of [`Sample::t_ms`]), which may be later
  /// than its last sample: a touch gesture counts from then for [`Editor::retract_touch`]. A rest
  /// it disproves ([`Editor::pointer_rested`]) leaves the ink as drawn. Adds no point.
  pub fn pointer_up_at(&mut self, t_ms: u32) -> Result<(), EditorError> {
    if let Some((end, _)) = &mut self.touch {
      *end = (*end).max(t_ms);
    }
    if let Some(Gesture::Ink(ink)) = &mut self.gesture {
      ink.heard(t_ms);
    }
    self.pointer_up()
  }

  /// Ends an active selection drag without changing the store or other gestures.
  pub(super) fn cancel_drag(&mut self) {
    if matches!(self.gesture, Some(Gesture::Drag { .. })) {
      self.gesture = None;
    }
  }

  /// Ends the gesture for something else than its lift: ink that shows is stored, the others are cancelled. Fails if a
  /// gesture before it still cannot be stored, but not if only text cannot.
  fn end_gesture(&mut self) -> Result<(), EditorError> {
    match self.gesture {
      Some(Gesture::Ink(_)) => self.pointer_up()?,
      _ => self.pointer_cancel()?,
    }
    match self.settle_waiting() {
      Err(e) if !self.gesture_refused() && self.can_wait(&e) => Ok(()),
      settled => settled,
    }
  }

  /// Drops the gesture without effect (what an eraser went over is erased, as one undo step).
  pub fn pointer_cancel(&mut self) -> Result<(), EditorError> {
    self.touch = None;
    match self.gesture.take() {
      Some(Gesture::Erase { erased, tried, .. }) => self.lift(Work::Erase(erased), tried),
      _ => Ok(()),
    }
  }

  /// Drops a touch gesture in progress as if it never happened (a palm or the first of two fingers,
  /// [`crate::route::Palm::cancel`]): what its eraser removed comes back without an undo step, the selection is as
  /// before it and a text box with nothing in it closes. While edits are paused, what it removed comes back after that.
  /// Other gestures cancel as with [`Editor::pointer_cancel`].
  pub fn palm_cancel(&mut self) -> Result<(), EditorError> {
    if self
      .text
      .as_ref()
      .is_some_and(|t| t.original_title.is_none() && !t.stored && t.is_empty())
    {
      self.text_blur()?;
    }
    let Some((_, selection)) = self.touch.take() else {
      return self.pointer_cancel();
    };
    let taken_back = match self.gesture.take() {
      Some(Gesture::Erase { erased, tried, .. }) => self.take_back(Work::Erase(erased), tried),
      _ => Ok(()),
    };
    self.select(selection);
    self.selection_rect = None;
    taken_back
  }

  /// The stroke being drawn or the shape it snapped to, in page coordinates; after its lift, for as long as it waits to
  /// be stored ([`Editor::has_waiting`]).
  pub fn wet(&self) -> Option<&WetStroke> {
    match &self.gesture {
      Some(Gesture::Ink(ink)) => Some(ink.wet()),
      _ => self.waiting_wet(),
    }
  }

  /// The view's zoom (1 is 100 %): what counts as holding still is measured on the screen.
  pub fn set_zoom(&mut self, zoom: f32) {
    self.pixel = PT_PER_PX / zoom;
  }

  /// For hosts whose pen positions are rounded to whole pixels: the size of a pixel in page points. Pen strokes are
  /// then smoothed ([`Smoothing::Pixels`]).
  pub fn set_pen_pixel(&mut self, pixel: Option<f32>) {
    self.pen_pixel = pixel;
  }

  /// Whether a pointer is down and draws, erases, selects or drags.
  pub fn in_gesture(&self) -> bool {
    self.gesture.is_some()
  }

  /// How many gestures ended with a lift, or as if with one: a key held since before the last one stops
  /// ([`crate::CommandQueue::push_undo_for`]).
  pub fn lifts(&self) -> u64 {
    self.lifts
  }

  /// Whether an erase gesture is currently running.
  pub fn erasing(&self) -> bool {
    matches!(self.gesture, Some(Gesture::Erase { .. }))
  }

  pub fn lasso_path(&self) -> Option<&[Point]> {
    match &self.gesture {
      Some(Gesture::Lasso(p)) => Some(p),
      _ => None,
    }
  }

  /// How far the selection is being dragged (draw it moved by this; it is stored at pointer up, or later if it has to
  /// wait: [`Editor::has_waiting`]).
  pub fn drag_offset(&self) -> Option<Point> {
    match &self.gesture {
      Some(Gesture::Drag { offset, .. }) => Some(*offset),
      _ => self.waiting_drag(),
    }
  }

  /// Stores a finished stroke (page coordinates) in the page's ink layer, creating the layer on first use.
  pub fn add_stroke(&mut self, stroke: Stroke) -> Result<(), EditorError> {
    self.look()?;
    self.add_finished(&Finished {
      drawn: stroke,
      clean: Vec::new(),
      path: Vec::new(),
      times: Vec::new(),
      layer: None,
    })
  }

  /// Whether something would be lost if the editor were dropped now, which is how a host tells what is kept and tried
  /// again from what is gone: after an error of a `pointer_` or `text_` call, [`Editor::palm_cancel`],
  /// [`Editor::set_tool`], [`Editor::tick`] or [`Editor::refresh`] it is `true` if what they were about is kept. An edit
  /// that fails in any other call is not done and not kept. It counts typed text that is not written, a stroke or drag in
  /// progress, and gestures that are not stored ([`Editor::has_waiting`]).
  pub fn has_pending_input(&self) -> bool {
    let running = match &self.gesture {
      Some(Gesture::Ink(_) | Gesture::Drag { .. }) => true,
      Some(Gesture::Erase { erased, .. }) => erased.has_missed(),
      Some(Gesture::Lasso(_)) | None => false,
    };
    running || self.needs_tick() || self.has_waiting()
  }

  /// Not without a look before ([`Editor::run_looked`]).
  fn add_finished(&mut self, stroke: &Finished) -> Result<(), EditorError> {
    let page = self.page.ok_or(EditorError::NoPage)?;
    // a shape goes where the pen came down, like the ink it replaces
    if let Some(first) = stroke.drawn.points.first()
      && let Some((target, page_ref)) = self.pdf_page_at(Point::new(first.x, first.y))?
    {
      return self.add_annotation_stroke(target, page_ref, stroke);
    }
    let mut changes = Vec::new();
    let mut layer = self.ink_layers.get(&page).copied().filter(
      |b| matches!(self.loaded(*b), Some(s) if s.page == page && matches!(s.block.content, BlockContent::Ink(_))),
    );
    if let Some(id) = layer
      && self.hidden_in(id, stroke)?
    {
      layer = None;
    }
    let (layer, last) = match layer {
      Some(id) => (id, self.last_stroke(id)),
      None => {
        let block = self.layer_for(stroke);
        let id = block.id;
        changes.push(Change::Block {
          id,
          page,
          from: None,
          to: Some(Arc::new(Placed {
            pos: self.key_on_top()?,
            block,
          })),
        });
        self.ink_layers.insert(page, id);
        (id, None)
      }
    };
    let origin = match changes.is_empty() {
      true => self.origin(layer)?,
      false => Point::ZERO,
    };
    self.commit_stroke(changes, layer, origin, last, stroke)
  }

  fn layer_for(&self, stroke: &Finished) -> Block {
    let mut block = Block::new(Point::ZERO, BlockContent::Ink(InkContent::default()));
    let free = |id: &BlockId| self.any_block(*id).is_none() && !self.meta().deleted.contains(&id.0);
    block.id = stroke.layer.filter(free).unwrap_or(block.id);
    block
  }

  /// Whether a picture or PDF page above block `layer` would hide some of `stroke` (page coordinates) there, as drawn
  /// or as what replaces it.
  fn hidden_in(&mut self, layer: BlockId, stroke: &Finished) -> Result<bool, EditorError> {
    if self.cache()?.order.last() == Some(&layer) {
      return Ok(false);
    }
    let ink = stroke.clean.iter().chain([&stroke.drawn]);
    let Some(painted) = ink.filter_map(geom::painted).reduce(|a, b| a.union(&b)) else {
      return Ok(false);
    };
    let above = self.cache()?.order.iter().rev().take_while(|b| **b != layer);
    for id in above.copied().collect::<Vec<_>>() {
      if self.loaded(id).is_some_and(|b| geom::hides_ink(&b.block.content))
        && let Some(r) = self.block_rect(id)?
        && geom::overlap(&r, &painted)
      {
        return Ok(true);
      }
    }
    Ok(false)
  }

  /// Adds a finished stroke (page coordinates) after `anchor` to ink block `block` at `origin`, which `changes` create
  /// if needed. Its clean strokes are written alone and get a second undo step, back to the ink as drawn: that has the
  /// id of the first one, and [`Editor::swap_in_batch`] keeps the two from ever being side by side.
  /// [`Editor::add_finished`] has looked for all of this, a second look would only make the pen lift slower.
  fn commit_stroke(
    &mut self,
    mut changes: Vec<Change>,
    block: BlockId,
    origin: Point,
    anchor: Option<StrokeId>,
    stroke: &Finished,
  ) -> Result<(), EditorError> {
    let stored = match stroke.clean.is_empty() {
      true => std::slice::from_ref(&stroke.drawn),
      false => &stroke.clean,
    };
    let mut after = anchor;
    for s in stored {
      let id = s.id;
      changes.push(Change::Stroke {
        block,
        id,
        from: None,
        to: Some(local(s.clone(), origin)),
        anchor: after,
      });
      after = Some(id);
    }
    let applied = self.run_looked(changes, false, self.reads)?;
    self.record_stroke(applied, stroke)
  }

  /// `applied`: what [`Editor::commit_stroke`] did for `stroke`.
  fn record_stroke(&mut self, applied: Vec<Change>, stroke: &Finished) -> Result<(), EditorError> {
    let place = applied.iter().find_map(|c| match c {
      Change::Stroke { block, anchor, .. } => Some((*block, *anchor)),
      _ => None,
    });
    self.record(applied);
    let (Some((block, anchor)), count @ 1..) = (place, stroke.clean.len()) else {
      return Ok(());
    };
    let drawn = local(stroke.drawn.clone(), self.origin(block)?);
    let id = drawn.id;
    if let Some(step) = self.undo.last_mut()
      && let Some(first) = step.len().checked_sub(count)
    {
      let mut clean = step.split_off(first);
      if let Some(Change::Stroke { block, from, .. }) = clean.first_mut() {
        *from = Some(drawn.clone());
        step.push(Change::Stroke {
          block: *block,
          id,
          from: None,
          to: Some(drawn),
          anchor,
        });
      }
      self.undo.push(vec![Change::Swap(clean)]);
      self.made += 1;
    }
    Ok(())
  }

  /// Marks typed text instead of storing `stroke`, right after a look.
  fn add_marks(&mut self, marks: Marks, stroke: &Finished) -> Result<(), EditorError> {
    let applied = self.run_looked(vec![Change::Marks(marks)], false, self.reads)?;
    match applied.is_empty() {
      // another device was faster and the text is gone
      true => self.add_finished(stroke),
      false => self.record_marks(applied, stroke),
    }
  }

  /// Two undo steps: the first gives the ink back as it was drawn, the next one takes that away.
  fn record_marks(&mut self, applied: Vec<Change>, stroke: &Finished) -> Result<(), EditorError> {
    let Some(page) = self.page else { return Ok(()) };
    let mut layer = self.ink_layers.get(&page).copied().filter(
      |b| matches!(self.loaded(*b), Some(s) if s.page == page && matches!(s.block.content, BlockContent::Ink(_))),
    );
    if let Some(id) = layer
      && self.hidden_in(id, stroke)?
    {
      layer = None;
    }
    let (ink_block, anchor, origin) = match layer {
      Some(id) => (id, self.last_stroke(id), self.origin(id)?),
      None => (self.layer_for(stroke).id, None, Point::ZERO),
    };
    let drawn = local(stroke.drawn.clone(), origin);
    for change in applied {
      let Change::Marks(marks) = change else { continue };
      self.record(vec![Change::Stroke {
        block: ink_block,
        id: drawn.id,
        from: None,
        to: Some(drawn.clone()),
        anchor,
      }]);
      self.record(vec![Change::TextSwap(Box::new(TextSwap {
        marks,
        ink_block,
        stroke: drawn.clone(),
        anchor,
        to_text: true,
      }))]);
    }
    Ok(())
  }

  /// Erases the strokes and the marks on typed text along `path`, in one edit.
  fn erase(&mut self, path: &[Point]) -> Result<(), EditorError> {
    self.reach_hits(path, self.eraser_radius)?;
    let mut hits = Vec::new();
    for s in path.windows(2) {
      hits.extend(self.strokes_at(s[0], s[1], self.eraser_radius));
    }
    let marks = self.marks_touched(path)?;
    if hits.is_empty() && marks.is_empty() {
      return Ok(());
    }
    self.erase_now(hits, marks.into_iter().map(Change::Marks).collect())
  }

  /// What is refused waits for the lift, and all after it.
  fn erase_now(&mut self, hits: Vec<(BlockId, StrokeId)>, marks: Vec<Change>) -> Result<(), EditorError> {
    if let Some(Gesture::Erase { erased, .. }) = &mut self.gesture
      && erased.has_missed()
    {
      erased.missed.extend(hits);
      erased.missed_marks.extend(marks);
      return Ok(());
    }
    self.failed_edit = None;
    let applied = self.removals(&hits).and_then(|mut changes| {
      changes.extend(marks.iter().cloned());
      self.run(changes, false)
    });
    let waits = applied.as_ref().is_err_and(|e| self.can_wait(e));
    if let Some(Gesture::Erase { erased, tried, .. }) = &mut self.gesture {
      match &applied {
        Ok(_) => {}
        Err(_) if waits => {
          erased.missed.extend(hits);
          erased.missed_marks.extend(marks);
          *tried = self.failed_edit.take();
          self.told = applied.as_ref().err().map(cause);
        }
        Err(_) => {}
      }
      erased.done.extend(applied?);
      return Ok(());
    }
    applied.map(drop)
  }

  /// Removal changes for `strokes`, per block in list order, each anchored to its nearest neighbour that stays. Blocks
  /// of pages not in memory are read from the store.
  fn removals<'a>(
    &self,
    strokes: impl IntoIterator<Item = &'a (BlockId, StrokeId)>,
  ) -> Result<Vec<Change>, EditorError> {
    let mut by_block: HashMap<BlockId, HashSet<StrokeId>> = HashMap::new();
    for (b, s) in strokes {
      by_block.entry(*b).or_default().insert(*s);
    }
    let mut blocks: Vec<BlockId> = by_block.keys().copied().collect();
    blocks.sort();
    let mut out = Vec::new();
    for b in blocks {
      let Some(state) = self.read_block(b)? else { continue };
      if let BlockContent::Ink(ink) = &state.block.content {
        out.extend(removals_of(b, ink, &by_block[&b]));
      }
    }
    Ok(out)
  }

  // ---- selection

  pub fn selection(&self) -> &[Item] {
    &self.selection
  }

  pub fn clear_selection(&mut self) {
    self.cancel_drag();
    self.selection.clear();
    self.selection_rect = None;
  }

  pub fn select(&mut self, items: Vec<Item>) {
    self.cancel_drag();
    self.selection = items;
    self.prune_selection();
  }

  fn prune_selection(&mut self) {
    self.selection_rect = None;
    if self.selection.is_empty() {
      return;
    }
    let items = std::mem::take(&mut self.selection);
    let before = items.len();
    for item in &items {
      if let Item::Stroke(b, _) = *item {
        self.ensure_stroke_index(b);
      }
    }
    self.selection = items
      .iter()
      .copied()
      .filter(|i| match *i {
        Item::Block(b) => self.loaded(b).is_some_and(|s| Some(s.page) == self.page),
        Item::Stroke(b, s) => self.stroke_of(b, s).is_some(),
      })
      .collect();
    if self.selection.len() != before && matches!(self.gesture, Some(Gesture::Drag { .. })) {
      let kept: HashSet<Item> = self.selection.iter().copied().collect();
      // what is only away for the moment is moved when it is back
      if items.iter().any(|i| !kept.contains(i) && !self.is_away(*i)) {
        self.cancel_drag();
      }
    }
  }

  /// Page rectangle around the selection; computed once until the selection or what it covers changes.
  pub fn selection_bounds(&mut self) -> Result<Option<Rect>, EditorError> {
    if let Some(r) = self.selection_rect {
      return Ok(r);
    }
    #[cfg(test)]
    {
      self.bounds_computed += 1;
    }
    let mut out: Option<Rect> = None;
    let mut add = |r: Rect| out = Some(out.map_or(r, |o: Rect| o.union(&r)));
    let mut by_block: HashMap<BlockId, HashSet<StrokeId>> = HashMap::new();
    for item in self.selection.clone() {
      match item {
        Item::Block(b) => {
          if let Some(r) = self.block_rect(b)? {
            add(r);
          }
        }
        Item::Stroke(b, s) => {
          by_block.entry(b).or_default().insert(s);
        }
      }
    }
    let mut blocks: Vec<BlockId> = by_block.keys().copied().collect();
    blocks.sort();
    for b in blocks {
      let ids = &by_block[&b];
      let origin = self.origin(b)?;
      let Some(BlockContent::Ink(ink)) = self.loaded(b).map(|s| &s.block.content) else {
        continue;
      };
      for s in ink.strokes.iter().filter(|s| ids.contains(&s.id)) {
        if let Some(r) = oxnote_ink::stroke_bounds(s, origin) {
          add(r);
        }
      }
    }
    self.selection_rect = Some(out);
    Ok(out)
  }

  /// The selected strokes with the page origin of their block, in page drawing order and stroke order: what a host
  /// draws moved while the selection is dragged.
  pub fn selected_strokes(&mut self) -> Result<Vec<(BlockId, Point, Stroke)>, EditorError> {
    Ok(self.selected_at()?.1)
  }

  /// [`Editor::selected_strokes`], with the blocks they are in and where those are in the drawing order.
  #[allow(clippy::type_complexity)]
  fn selected_at(&mut self) -> Result<(Vec<(usize, BlockId)>, Vec<(BlockId, Point, Stroke)>), EditorError> {
    let mut by_block: HashMap<BlockId, HashSet<StrokeId>> = HashMap::new();
    for item in &self.selection {
      if let Item::Stroke(b, s) = item {
        by_block.entry(*b).or_default().insert(*s);
      }
    }
    if by_block.is_empty() {
      return Ok(Default::default());
    }
    self.cache()?;
    let places = self.places(by_block.keys().copied());
    let mut out = Vec::new();
    for &(_, b) in &places {
      let Some(ids) = by_block.get(&b) else { continue };
      let origin = self.origin(b)?;
      let Some(BlockContent::Ink(ink)) = self.loaded(b).map(|s| &s.block.content) else {
        continue;
      };
      out.extend(
        ink
          .strokes
          .iter()
          .filter(|s| ids.contains(&s.id))
          .map(|s| (b, origin, s.clone())),
      );
    }
    Ok((places, out))
  }

  fn lasso(&mut self, path: &[Point]) -> Result<(), EditorError> {
    let Some(bounds) = Rect::bounding(path.iter().copied()) else {
      return Ok(());
    };
    if bounds.size.width < 2.0 && bounds.size.height < 2.0 {
      return self.tap_select(path[0]);
    }
    let mut items = Vec::new();
    let mut at: Option<(BlockId, Point)> = None;
    for (b, s) in self.strokes_in(bounds)? {
      let origin = match at {
        Some((of, origin)) if of == b => origin,
        _ => {
          // looking a stroke up is slow without it
          self.ensure_stroke_index(b);
          self.origin(b)?
        }
      };
      at = Some((b, origin));
      if let Some((_, stroke)) = self.stroke_of(b, s)
        && lasso_selects(path, stroke, origin)
      {
        items.push(Item::Stroke(b, s));
      }
    }
    for b in self.cache()?.order.clone() {
      if matches!(
        self.loaded(b).map(|s| &s.block.content),
        Some(BlockContent::Ink(_)) | None
      ) {
        continue;
      }
      let Some(r) = self.block_rect(b)? else { continue };
      let inside = (0..9)
        .filter(|i| {
          let (fx, fy) = ((i % 3) as f32 / 2.0, (i / 3) as f32 / 2.0);
          let p = Point::new(r.origin.x + fx * r.size.width, r.origin.y + fy * r.size.height);
          oxnote_ink::point_in_polygon(path, p)
        })
        .count();
      if inside as f32 >= oxnote_ink::hit::LASSO_FRACTION * 9.0 {
        items.push(Item::Block(b));
      }
    }
    items.sort();
    self.selection = items;
    self.selection_rect = None;
    Ok(())
  }

  /// Selects the topmost stroke or block under `p`, or nothing.
  pub fn tap_select(&mut self, p: Point) -> Result<(), EditorError> {
    self.cancel_drag();
    self.selection_rect = None;
    self.reach_hits(&[p, p], TAP_RADIUS)?;
    let hits = self.strokes_at(p, p, TAP_RADIUS);
    if let Some((b, s)) = self.topmost(hits, p)? {
      self.selection = vec![Item::Stroke(b, s)];
      return Ok(());
    }
    let order = self.cache()?.order.clone();
    self.selection.clear();
    for b in order.into_iter().rev() {
      if matches!(
        self.loaded(b).map(|s| &s.block.content),
        Some(BlockContent::Ink(_)) | None
      ) {
        continue;
      }
      if self.block_rect(b)?.is_some_and(|r| geom::contains(&r, p)) {
        self.selection = vec![Item::Block(b)];
        break;
      }
    }
    Ok(())
  }

  /// Moves the selection by (`dx`, `dy`) points: blocks through their position, strokes by replacing them with
  /// moved copies (same ids, same place in their block). If a picture or PDF page would hide one of the strokes there,
  /// all of them go above it ([`Editor::lift_selection`]), and so does a selection with other blocks if a part of it
  /// would be hidden ([`Editor::raise_selection`]).
  pub fn move_selection(&mut self, dx: f32, dy: f32) -> Result<(), EditorError> {
    self.look()?;
    let page = self.page.ok_or(EditorError::NoPage)?;
    let moving: lift::Moving = self
      .selection
      .iter()
      .filter_map(|i| match i {
        Item::Block(b) => Some(*b),
        Item::Stroke(..) => None,
      })
      .collect();
    self.cache()?;
    let layer = self.ink_layers.get(&page).copied();
    let by = Point::new(dx, dy);
    let lifted = match moving.is_empty() {
      true => self.lift_selection(page, by)?,
      false => self.raise_selection(page, by, &moving)?,
    };
    let mut changes = Vec::new();
    let mut selection = self.selection.clone();
    if !lifted.is_empty() {
      let (mut blocks, mut strokes) = (HashSet::new(), oxnote_ink::FastSet::default());
      for c in &lifted {
        match c {
          Change::Move { from, .. } => drop(strokes.insert(from.stroke.id)),
          Change::Block { id, .. } => drop(blocks.insert(*id)),
          _ => {}
        }
      }
      selection.retain(|i| match i {
        Item::Block(b) => !blocks.contains(b),
        Item::Stroke(_, s) => !strokes.contains(s),
      });
    }
    for item in &selection {
      if let Item::Stroke(b, _) = *item {
        self.ensure_stroke_index(b);
      }
    }
    for item in selection {
      match item {
        Item::Block(b) => {
          if self.carrier(&moving, b).is_some() {
            continue;
          }
          let Some(cur) = self.placed(b) else { continue };
          let mut to = Placed::clone(&cur);
          to.block.position = Point::new(cur.block.position.x + dx, cur.block.position.y + dy);
          changes.push(Change::Block {
            id: b,
            page,
            from: Some(cur),
            to: Some(Arc::new(to)),
          });
        }
        Item::Stroke(b, s) => {
          if self.carrier(&moving, b).is_some() {
            continue;
          }
          let Some((anchor, cur)) = self.stroke_of(b, s) else {
            continue;
          };
          let mut to = cur.clone();
          to.points.translate(dx, dy);
          to.canonicalize();
          changes.push(Change::Stroke {
            block: b,
            id: s,
            from: Some(cur.clone()),
            to: Some(to),
            anchor,
          });
        }
      }
    }
    changes.extend(lifted);
    let applied = self.run(changes, false).inspect_err(|_| {
      // not the layer that was to come
      match layer {
        Some(b) => self.ink_layers.insert(page, b),
        None => self.ink_layers.remove(&page),
      };
    })?;
    batch::follow(&mut self.selection, applied.iter());
    self.record(applied);
    Ok(())
  }

  pub fn delete_selection(&mut self) -> Result<(), EditorError> {
    self.look()?;
    self.cancel_drag();
    // an open box would stay on the page and take typing that nothing writes
    self.text_blur()?;
    let page = self.page.ok_or(EditorError::NoPage)?;
    let mut selected = Vec::new();
    let mut strokes = Vec::new();
    for &item in &self.selection {
      match item {
        Item::Block(b) => selected.push(b),
        Item::Stroke(b, s) => strokes.push((b, s)),
      }
    }
    let annotations = self.printout_annotations(page, &selected);
    let mut blocks: HashSet<_> = selected.iter().chain(&annotations).copied().collect();
    strokes.retain(|(b, _)| !blocks.contains(b));
    let mut changes = self.removals(&strokes)?;
    let selection = self.selection.clone();
    self.clear_selection();
    for b in annotations.into_iter().chain(selected) {
      if blocks.remove(&b)
        && let Some(cur) = self.placed(b)
      {
        changes.push(Change::Block {
          id: b,
          page,
          from: Some(cur),
          to: None,
        });
      }
    }
    self.commit(changes).inspect_err(|_| self.select(selection))
  }

  // ---- images

  /// Inserts an image at `at` (page points, top left): the bytes become an asset, the block is `pixels` at 96 dpi,
  /// scaled down to `max_width` points. The host decodes the pixel size (the canvas has the decoder). Returns the
  /// new block.
  pub fn insert_image(
    &mut self,
    bytes: &[u8],
    pixels: (u32, u32),
    at: Point,
    max_width: f32,
    file_name: Option<&str>,
  ) -> Result<BlockId, EditorError> {
    self.writable()?;
    self.cancel_drag();
    let open = Some(self.page.ok_or(EditorError::NoPage)?);
    self.text_blur()?;
    self.look()?;
    let page = self.still_open(open)?.ok_or(EditorError::NoPage)?;
    let Source::Store(store) = &mut self.source else {
      return Err(EditorError::ReadOnly);
    };
    let hash = store.put_asset(bytes)?;
    let asset = Asset {
      id: AssetId::for_hash(&hash),
      hash,
      size: bytes.len() as u64,
      media_type: sniff_media_type(bytes, file_name),
      file_name: file_name.map(str::to_string),
    };
    let asset_id = asset.id;
    if !self.meta().assets.contains_key(&asset_id) {
      self.apply_ops(vec![Op::AddAsset { asset }])?;
    }
    let (mut w, mut h) = (pixels.0 as f32 * PT_PER_PX, pixels.1 as f32 * PT_PER_PX);
    if max_width > 0.0 && w > max_width {
      h *= max_width / w;
      w = max_width;
    }
    let block = Block::new(
      at,
      BlockContent::Image(ImageContent {
        asset: Some(asset_id),
        size: Some(Size::new(w, h)),
        ..Default::default()
      }),
    );
    let id = block.id;
    let pos = self.key_on_top()?;
    self.commit(vec![Change::Block {
      id,
      page,
      from: None,
      to: Some(Arc::new(Placed { pos, block })),
    }])?;
    self.selection = vec![Item::Block(id)];
    self.selection_rect = None;
    Ok(id)
  }

  // ---- text

  /// Text tool click: keeps the open box if `p` is inside it (the host then places the caret with
  /// [`Editor::text_set_caret`]), opens the topmost text block under `p` with the caret at its end, or starts a new
  /// box at `p` (written to the store with its first pause in typing; an empty new box is never written). A notebook
  /// that can only be read opens its texts, to select in them, and no new box.
  pub fn text_click(&mut self, p: Point) -> Result<(), EditorError> {
    if self.gesture.is_some() {
      // text the user left is not written before it ends
      self.end_gesture()?;
    }
    if self.in_open_text(p)? {
      self.text_waits_no_more();
      return Ok(());
    }
    let hit = self.text_at(p)?;
    if hit.is_none() {
      self.writable()?;
    }
    self.open_text(hit, p)
  }

  fn in_open_text(&mut self, p: Point) -> Result<bool, EditorError> {
    self.page.ok_or(EditorError::NoPage)?;
    let Some(id) = self
      .text
      .as_ref()
      .filter(|t| t.original_title.is_none())
      .map(|t| t.block)
    else {
      return Ok(false);
    };
    Ok(self.block_rect(id)?.is_some_and(|r| geom::contains(&r, p)))
  }

  /// The topmost text block at `p`, also below an image.
  fn text_at(&mut self, p: Point) -> Result<Option<BlockId>, EditorError> {
    let cache = self.cache()?;
    let texts: Vec<_> = cache.texts.iter().rev().map(|i| cache.order[*i]).collect();
    for b in texts {
      if self.block_rect(b)?.is_some_and(|r| geom::contains(&r, p)) {
        return Ok(Some(b));
      }
    }
    Ok(None)
  }

  /// Whether a press of the text tool at `p` only goes into text that is there. That changes nothing, so it also works
  /// where edits are refused.
  pub fn has_text_at(&mut self, p: Point) -> bool {
    self.in_open_text(p).unwrap_or(false) || self.text_at(p).is_ok_and(|b| b.is_some())
  }

  /// The text block that shows at `p`: nothing but ink is above it.
  pub fn text_shown_at(&mut self, p: Point) -> Option<BlockId> {
    if self.in_open_text(p).ok()? {
      return self.typing().map(|t| t.block);
    }
    let cache = self.cache().ok()?;
    let solid: Vec<_> = cache.solid.iter().rev().map(|i| cache.order[*i]).collect();
    for b in solid {
      if self.block_rect(b).ok()?.is_some_and(|r| geom::contains(&r, p)) {
        let block = self.loaded(b).map(|s| &s.block.content);
        return matches!(block, Some(BlockContent::Text(_))).then_some(b);
      }
    }
    None
  }

  /// Opens text block `hit`, or a new box at `p`, once the one before is closed.
  fn open_text(&mut self, hit: Option<BlockId>, p: Point) -> Result<(), EditorError> {
    let page = self.page.ok_or(EditorError::NoPage)?;
    self.text_blur()?;
    let tb = match hit.and_then(|b| self.placed(b)).map(Arc::unwrap_or_clone) {
      Some(Placed { pos, block }) => {
        let BlockContent::Text(content) = block.content else {
          return Ok(());
        };
        let mut t = TextBox::new(block.id, page, true, pos, block.position, content);
        if let Some(store) = self.store_mut() {
          t.base = store.text_base(block.id)?;
        }
        t
      }
      None => {
        self.writable()?;
        TextBox::new(
          BlockId::new(),
          page,
          false,
          self.key_on_top()?,
          p,
          TextContent::default(),
        )
      }
    };
    self.delta.changed_blocks.push(tb.block);
    self.text = Some(tb);
    Ok(())
  }

  pub fn title_pick(&mut self, at: Point, hit: TextHit) -> Result<bool, EditorError> {
    if !self.can_edit_title() {
      return Ok(false);
    }
    self.title_press(
      &TextPress {
        at,
        unit: crate::TextUnit::Word,
        extend: false,
      },
      hit,
      true,
    )?;
    Ok(true)
  }

  pub fn title_key(&self, key: &str) -> Option<crate::TitleKey> {
    if !self.editing_title() {
      return None;
    }
    match key {
      "Enter" | "enter" | "Tab" | "tab" => Some(crate::TitleKey::Keep),
      "Escape" | "escape" => Some(crate::TitleKey::Cancel),
      _ => None,
    }
  }

  pub fn title_open(&self) -> bool {
    self.text.as_ref().is_some_and(|t| t.original_title.is_some())
  }

  pub fn editing_title(&self) -> bool {
    self.title_open() && !self.text_left()
  }

  pub fn can_edit_title(&self) -> bool {
    self.page.is_some_and(|p| self.meta().pages.contains_key(&p)) && self.store_writable() && self.gesture.is_none()
  }

  pub fn header(&self) -> Option<oxnote_core::PageHeader> {
    let page = self.page?;
    let ps = self.meta().pages.get(&page)?;
    let draft = self.text.as_ref().filter(|t| t.original_title.is_some());
    let name = draft.map_or_else(|| ps.title.clone(), |t| t.content.plain_text());
    Some(oxnote_core::PageHeader {
      page,
      title: name,
      created_ms: ps.created_ms,
      editing: draft.map(|t| t.block),
    })
  }

  pub fn title_press(&mut self, press: &TextPress, hit: TextHit, pick: bool) -> Result<(), EditorError> {
    if !self.can_edit_title() {
      return Ok(());
    }
    let extend = self.editing_title() && press.extend;
    if !self.editing_title() {
      self.text_blur()?;
      let page = self.page.ok_or(EditorError::NoPage)?;
      let title = self
        .meta()
        .pages
        .get(&page)
        .ok_or(EditorError::NoSuchPage(page))?
        .title
        .trim()
        .to_owned();
      let mut t = TextBox::new(
        BlockId::new(),
        page,
        false,
        String::new(),
        Point::ZERO,
        TextContent::default(),
      );
      t.insert(&title);
      t.original_title = Some(title);
      self.text = Some(t);
      self.delta.header = true;
    }
    self.with_text(|t| {
      if pick {
        t.pick(hit)
      } else {
        t.press(hit, press.unit, extend)
      }
    })
  }

  pub fn discard_title(&mut self) {
    if self.editing_title() {
      self.text = None;
      self.delta.header = true;
    }
  }

  /// A press of the text tool ([`crate::TextPointer`]): [`Editor::text_click`], then it takes what it asks for at the
  /// place that `hit` finds for it in the layout of the block (none in a new box).
  pub fn text_press(
    &mut self,
    press: &TextPress,
    hit: impl FnOnce(BlockId, Point) -> Option<TextHit>,
  ) -> Result<(), EditorError> {
    let before = self.typing().map(|t| t.block);
    self.text_click(press.at)?;
    let Some(block) = self.typing().map(|t| t.block) else {
      return Ok(());
    };
    match hit(block, press.at) {
      Some(hit) => self.with_text(|t| t.press(hit, press.unit, press.extend && before == Some(block))),
      None => Ok(()),
    }
  }

  /// The pointer that pressed or picked goes on to `p`. Whether the selection is another one.
  pub fn text_drag(
    &mut self,
    p: Point,
    hit: impl FnOnce(BlockId, Point) -> Option<TextHit>,
  ) -> Result<bool, EditorError> {
    let Some(block) = self.typing().map(|t| t.block) else {
      return Ok(false);
    };
    hit(block, p).map_or(Ok(false), |hit| self.with_text(|t| t.drag(hit)))
  }

  /// A menu is asked for at `p`, whatever the tool: where typed text shows there, its box is open afterwards with the
  /// word selected, or with the selection that it is in as it was. False, with nothing changed, anywhere else.
  pub fn text_pick(
    &mut self,
    p: Point,
    hit: impl FnOnce(BlockId, Point) -> Option<TextHit>,
  ) -> Result<bool, EditorError> {
    if self.gesture.is_some() {
      return Ok(false);
    }
    let Some((block, hit)) = self.picked_at(p, hit) else {
      return Ok(false);
    };
    if self.typing().is_none_or(|t| t.block != block) {
      self.open_text(Some(block), p)?;
    }
    self.with_text(|t| t.pick(hit))?;
    Ok(true)
  }

  /// Whether [`Editor::text_pick`] finds text at `p`.
  pub fn text_picks(&mut self, p: Point, hit: impl FnOnce(BlockId, Point) -> Option<TextHit>) -> bool {
    self.gesture.is_none() && self.picked_at(p, hit).is_some()
  }

  fn picked_at(&mut self, p: Point, hit: impl FnOnce(BlockId, Point) -> Option<TextHit>) -> Option<(BlockId, TextHit)> {
    let block = self.text_shown_at(p)?;
    hit(block, p).filter(|h| h.inside).map(|h| (block, h))
  }

  pub fn text_select_all(&mut self) -> Result<(), EditorError> {
    self.with_text(TextBox::select_all)
  }

  /// Whether `p` is in the open text box.
  pub fn typing_at(&mut self, p: Point) -> bool {
    self.typing().is_some() && self.in_open_text(p).unwrap_or(false)
  }

  /// The text box that takes what is typed.
  fn typing(&self) -> Option<&TextBox> {
    self.text.as_ref().filter(|_| !self.text_left())
  }

  /// Caret, selection and typing style of the open text box.
  pub fn text_caret(&self) -> Option<TextCaret> {
    self.typing().map(|t| TextCaret {
      block: t.block,
      caret: t.caret,
      anchor: t.anchor,
      style: t.caret_style(),
    })
  }

  /// Another number once the open text box is another one, or its text or selection is: for a host that asks somebody
  /// (the clipboard) before it goes on with an edit.
  pub fn text_revision(&self) -> Option<u64> {
    let t = self.typing()?;
    let mut hash = DefaultHasher::new();
    format!("{:?}", (t.block, &t.caret, &t.anchor, &t.content)).hash(&mut hash);
    Some(hash.finish())
  }

  /// How many changes to text were accepted: typing, deleting, cutting, pasting, styles. It only grows, whatever becomes
  /// of the text box, so a host that asked whether unsaved work may be lost sees by it that some was added since.
  /// Moving the caret and undo do not count.
  pub fn text_edits(&self) -> u64 {
    self.text_edits
  }

  fn edit_text(&mut self, f: impl FnOnce(&mut TextBox)) -> Result<(), EditorError> {
    let now = self.now;
    self.writable()?;
    self.typing().ok_or(EditorError::NoText)?;
    let t = self.text.as_mut().ok_or(EditorError::NoText)?;
    f(t);
    t.edited();
    self.text_edits += 1;
    let first = t.stored && !t.dirty;
    t.dirty = true;
    t.last_edit = now;
    if let Some(original) = &t.original_title {
      t.dirty = t.content.plain_text().trim() != original;
      self.delta.header = true;
      return Ok(());
    }
    self.delta.changed_blocks.push(t.block);
    if first && let Source::Store(s) = &mut self.source {
      s.prepare_text_update(t.block);
    }
    self.selection_rect = None;
    Ok(())
  }

  fn with_text<R>(&mut self, f: impl FnOnce(&mut TextBox) -> R) -> Result<R, EditorError> {
    self.typing().ok_or(EditorError::NoText)?;
    Ok(f(self.text.as_mut().ok_or(EditorError::NoText)?))
  }

  /// Typed or IME-committed text; `\n` starts a new paragraph.
  pub fn text_insert(&mut self, s: &str) -> Result<(), EditorError> {
    if self.editing_title() {
      let line = s
        .replace("\r\n", " ")
        .replace(['\r', '\n', '\u{2028}', '\u{2029}'], " ");
      return self.edit_text(|t| t.insert(&line));
    }
    self.edit_text(|t| t.insert(s))
  }

  pub fn text_enter(&mut self) -> Result<(), EditorError> {
    if self.editing_title() {
      return self.text_blur();
    }
    self.edit_text(TextBox::enter)
  }

  pub fn text_backspace(&mut self) -> Result<(), EditorError> {
    self.edit_text(TextBox::backspace)
  }

  pub fn text_delete(&mut self) -> Result<(), EditorError> {
    self.edit_text(TextBox::delete_forward)
  }

  /// Arrow keys, Home/End (paragraph-wise), Ctrl+Home/End; `extend` = Shift.
  pub fn text_move(&mut self, motion: Motion, extend: bool) -> Result<(), EditorError> {
    self.with_text(|t| t.motion(motion, extend))
  }

  /// Caret from a click or from up/down/line-wise keys computed by the host's layout.
  pub fn text_set_caret(&mut self, pos: TextPos, extend: bool) -> Result<(), EditorError> {
    self.with_text(|t| t.set_caret(pos, extend))
  }

  /// The selected text, paragraphs separated by `\n`.
  pub fn text_copy(&self) -> Option<String> {
    self.typing()?.selected_text()
  }

  pub fn text_cut(&mut self) -> Result<Option<String>, EditorError> {
    let s = self.text_copy();
    if s.is_some() {
      self.edit_text(|t| {
        t.delete_selection();
      })?;
    }
    Ok(s)
  }

  pub fn text_paste(&mut self, s: &str) -> Result<(), EditorError> {
    self.text_insert(s)
  }

  pub fn text_toggle_bold(&mut self) -> Result<(), EditorError> {
    if self.editing_title() {
      return Ok(());
    }
    self.edit_text(|t| t.toggle(|s: &TextStyle| s.bold, |s, v| s.bold = v))
  }

  pub fn text_toggle_italic(&mut self) -> Result<(), EditorError> {
    if self.editing_title() {
      return Ok(());
    }
    self.edit_text(|t| t.toggle(|s: &TextStyle| s.italic, |s, v| s.italic = v))
  }

  /// The text box loses focus: pending edits are written, and a box that this user made or emptied in
  /// this visit and leaves empty is deleted. If that fails, it stays open.
  pub fn text_blur(&mut self) -> Result<(), EditorError> {
    match self.text_left() {
      true => self.settle_waiting(),
      false => self.commit_text(true),
    }
  }

  /// Writes what was typed. The box stays open unless the user left it.
  fn write_typed(&mut self) -> Result<(), EditorError> {
    match self.text_left() {
      true => self.settle_waiting(),
      false => self.commit_text(false),
    }
  }

  fn commit_text(&mut self, closing: bool) -> Result<(), EditorError> {
    let Some(t) = &self.text else { return Ok(()) };
    if t.original_title.is_some() {
      if !closing {
        return Ok(());
      }
      if t.dirty {
        let page = t.page;
        let to = t.content.plain_text().trim().to_owned();
        self.look()?;
        if self.text.is_none() {
          return Ok(());
        }
        let from = self
          .meta()
          .pages
          .get(&page)
          .ok_or(EditorError::NoSuchPage(page))?
          .title
          .clone();
        if from != to {
          if let Err(e) = self.rename(page.0, &to) {
            if let Some(append) = self.store().and_then(Store::failed_append) {
              self.failed_text = Some(FailedText {
                change: Change::Title { page, from, to },
                updates: Vec::new(),
                append: Some(append),
              });
            }
            return Err(e);
          }
          self.record(vec![Change::Title { page, from, to }]);
          self.delta.title_changed = true;
        }
      }
      self.text = None;
      self.delta.header = true;
      self.forget_told();
      return Ok(());
    }
    if t.dirty || (closing && t.stored && t.goes_when_left()) {
      self.write_text(closing)?;
    }
    if closing && let Some(t) = self.text.take() {
      self.delta.changed_blocks.push(t.block);
      self.selection_rect = None;
    }
    self.forget_told();
    Ok(())
  }

  fn write_text(&mut self, closing: bool) -> Result<(), EditorError> {
    self.look()?;
    self.merge_text()?;
    let missing = |ed: &Self| {
      ed.text
        .as_ref()
        .is_some_and(|t| t.stored && ed.any_block(t.block).is_none())
    };
    if missing(self) {
      // what created it may only be away for the moment
      if !closing {
        return Ok(());
      }
      let _ = self.read_logs(Store::refresh);
      self.look()?;
      self.merge_text()?;
    }
    let Some(t) = &mut self.text else { return Ok(()) };
    let mut cur = None;
    if t.stored {
      let old = t.block;
      cur = self.placed(old);
      if cur.is_none()
        && let Some(t) = &mut self.text
      {
        // Lost with an older copy of the folder. As a new box: should the old one come back, its text and what others
        // typed into it stay.
        t.renew();
        let new = t.block;
        self.remap_all(&HashMap::from([(old, new)]));
        self.delta.changed_blocks.extend([old, new]);
      }
    }
    let Some(t) = &self.text else { return Ok(()) };
    let (id, page) = (t.block, t.page);
    let to = match closing && t.goes_when_left() {
      true => None,
      false => Some(Arc::new(match &cur {
        Some(c) => Placed {
          pos: c.pos.clone(),
          block: Block {
            content: BlockContent::Text(t.content.clone()),
            ..c.block.clone()
          },
        },
        None => Placed {
          pos: t.pos.clone(),
          block: Block {
            id,
            position: t.position,
            size: None,
            anchor: None,
            content: BlockContent::Text(t.content.clone()),
          },
        },
      })),
    };
    if cur != to {
      let cur_stored = cur.is_some();
      self.writing_text = true;
      let written = self.commit(vec![Change::Block {
        id,
        page,
        from: cur,
        to: to.clone(),
      }]);
      self.writing_text = false;
      if let Err(e) = written {
        // it may have reached the log all the same: with it in the base, what was typed is merged once either way
        let updates = self.failed_text.as_ref().map_or(&[][..], |f| &f.updates);
        let base = self.text.as_mut().and_then(|t| t.base.take());
        let base = match base {
          Some(base) => Some(base),
          None if cur_stored => match &mut self.source {
            Source::Store(s) => s.text_base(id).ok().flatten(),
            _ => None,
          },
          None => None,
        };
        if let Some(t) = &mut self.text {
          t.base = match (base, &self.source) {
            (Some(base), _) => Some(base.with_updates(id, updates)),
            (None, Source::Store(s)) => Some(s.failed_text_base(id, t.content.clone())),
            (None, _) => None,
          };
        }
        return Err(e);
      }
    }
    if let Some(t) = &mut self.text {
      t.stored = to.is_some();
      t.dirty = false;
      t.base = None;
    }
    self.merge_text()
  }
}

impl Editor<MemoryStorage> {
  /// A notebook that has no store (a OneNote file opened directly): pages can be viewed and selected, every edit
  /// fails with [`EditorError::ReadOnly`].
  pub fn read_only(notebook: &Notebook) -> Self {
    Self::without_store(notebook)
  }
}

impl<S: Storage, C: Storage> Editor<S, C> {
  /// [`Editor::read_only`] for an editor type that otherwise holds a store of type `S`, so a host can keep one
  /// editor type for notebook folders and for OneNote files.
  pub fn without_store(notebook: &Notebook) -> Self {
    Self::with_source(Source::ReadOnly {
      state: Box::new(State::from_ops(ops_for_notebook(notebook))),
      notebook: notebook.id,
    })
  }

  /// [`Editor::without_store`] taking the notebook, so its content moves instead of being copied.
  pub fn without_store_owned(notebook: Notebook) -> Self {
    let id = notebook.id;
    Self::with_source(Source::ReadOnly {
      state: Box::new(State::from_ops(into_ops(notebook))),
      notebook: id,
    })
  }
}

/// Why something was not stored: without the file, which another try may change.
fn cause(e: &EditorError) -> String {
  match e {
    EditorError::Store(StoreError::Io { source, .. }) => source.to_string(),
    e => e.to_string(),
  }
}

/// `stroke` in the coordinates of a block at `origin`.
fn local(mut stroke: Stroke, origin: Point) -> Stroke {
  stroke.points.translate(-origin.x, -origin.y);
  stroke.canonicalize();
  stroke
}

/// What shows of a finished stroke: the shape it snapped to, or the ink as drawn if it became several.
fn wet_of(finished: &Finished, style: InkStyle) -> WetStroke {
  let shown = match &finished.clean[..] {
    [shape] => shape,
    _ => &finished.drawn,
  };
  let points: Vec<_> = shown.points.iter().collect();
  WetStroke {
    style: InkStyle {
      width: shown.width,
      color: shown.color,
      ..style
    },
    committed: points.len(),
    curve: shown.fit_to_curve,
    points,
  }
}

/// Removal changes for the strokes `gone` of ink block `block`, each anchored to its nearest neighbour that stays.
pub(crate) fn removals_of(block: BlockId, ink: &InkContent, gone: &HashSet<StrokeId>) -> Vec<Change> {
  let mut out = Vec::new();
  let mut anchor = None;
  for s in &ink.strokes {
    if gone.contains(&s.id) {
      out.push(Change::Stroke {
        block,
        id: s.id,
        from: Some(s.clone()),
        to: None,
        anchor,
      });
    } else {
      anchor = Some(s.id);
    }
  }
  out
}

#[cfg(test)]
mod tests {
  use super::*;
  use oxnote_core::{Section, SectionEntry, SectionId};
  use oxnote_store::into_ops;

  #[test]
  fn hits_are_prepared_once_per_page() {
    let page = oxnote_core::synthetic::ink_page(50);
    let (page_id, other) = (page.id, oxnote_core::synthetic::ink_page(5));
    let other_id = other.id;
    let mut nb = Notebook::new("t");
    nb.entries.push(SectionEntry::Section(Section {
      id: SectionId::new(),
      name: "S".into(),
      color: None,
      pages: vec![page, other],
    }));
    let mut store = Store::create(MemoryStorage::default(), nb.id, uuid::Uuid::from_u128(1)).unwrap();
    store.apply(into_ops(nb), 0).unwrap();
    let mut ed = Editor::new(store);
    ed.prepare_hits().unwrap();
    assert!(!ed.has_hit_index(), "no page is open");
    ed.open_page(page_id).unwrap();
    assert!(!ed.has_hit_index(), "viewing needs none");
    ed.prepare_hits().unwrap();
    assert_eq!(ed.hits.as_ref().map(hits::Hits::len), Some(50));
    ed.open_page(other_id).unwrap();
    assert!(ed.hits.is_none(), "its memory is free once the page is left");
    ed.prepare_hits().unwrap();
    assert_eq!(ed.hits.as_ref().map(hits::Hits::len), Some(5));
  }

  /// Neither a touch nor choosing the tool reads the whole page into the index, whatever its size (M19-10).
  #[test]
  fn the_first_touch_takes_in_only_the_strokes_near_it() {
    let page = oxnote_core::synthetic::ink_page(5_000);
    let page_id = page.id;
    let at = page.blocks.iter().find_map(|b| match &b.content {
      BlockContent::Ink(ink) => ink.strokes.first().and_then(|s| s.points.first()).map(|p| {
        let (x, y) = (p.x + b.position.x, p.y + b.position.y);
        (x, y)
      }),
      _ => None,
    });
    let (x, y) = at.unwrap();
    let mut nb = Notebook::new("t");
    nb.entries.push(SectionEntry::Section(Section {
      id: SectionId::new(),
      name: "S".into(),
      color: None,
      pages: vec![page],
    }));
    let mut store = Store::create(MemoryStorage::default(), nb.id, uuid::Uuid::from_u128(1)).unwrap();
    store.apply(into_ops(nb), 0).unwrap();
    let mut ed = Editor::new(store);
    ed.open_page(page_id).unwrap();
    let len = |ed: &Editor<MemoryStorage>| ed.hits.as_ref().map(hits::Hits::len);
    ed.set_tool(Tool::Eraser).unwrap();
    ed.start_hits().unwrap();
    assert_eq!(len(&ed), Some(0));
    // where the strokes lie comes first, so soon a touch reads no others
    let mut noting = 0;
    while !ed.hits.as_ref().unwrap().all_noted() {
      assert_eq!(len(&ed), Some(0));
      ed.go_on_hits(&mut || true).unwrap();
      noting += 1;
    }
    assert!(noting > 10, "{noting}");
    ed.pointer_down(PointerKind::Pen, Sample::new(x, y, 0)).unwrap();
    assert!(!ed.take_delta().removed_strokes.is_empty(), "it erases");
    assert!(ed.hits_waiting() && len(&ed).unwrap() < 100, "{:?}", len(&ed));
    ed.pointer_up().unwrap();
    // a step ends when the host says so
    let mut steps = 0;
    while ed.hits_waiting() {
      let before = len(&ed).unwrap();
      ed.go_on_hits(&mut || true).unwrap();
      assert!((1..100).contains(&(len(&ed).unwrap() - before)));
      steps += 1;
    }
    let page = ed.page().unwrap();
    let left = page.blocks.iter().map(|b| match &b.content {
      BlockContent::Ink(ink) => ink.strokes.len(),
      _ => 0,
    });
    assert_eq!(len(&ed), Some(left.sum()));
    assert!(steps > 100, "{steps}");
  }

  #[test]
  fn selection_bounds_cached() {
    let page = oxnote_core::synthetic::ink_page(500);
    let page_id = page.id;
    let mut nb = Notebook::new("t");
    nb.entries.push(SectionEntry::Section(Section {
      id: SectionId::new(),
      name: "S".into(),
      color: None,
      pages: vec![page],
    }));
    let mut store = Store::create(MemoryStorage::default(), nb.id, uuid::Uuid::from_u128(1)).unwrap();
    store.apply(into_ops(nb), 0).unwrap();
    let mut ed = Editor::new(store);
    ed.open_page(page_id).unwrap();
    let items: Vec<Item> = ed
      .page()
      .unwrap()
      .blocks
      .iter()
      .filter_map(|b| match &b.content {
        BlockContent::Ink(ink) => Some(ink.strokes.iter().map(|s| Item::Stroke(b.id, s.id)).collect::<Vec<_>>()),
        _ => None,
      })
      .flatten()
      .take(200)
      .collect();
    ed.select(items);
    let first = ed.selection_bounds().unwrap();
    assert!(first.is_some());
    for _ in 0..10_000 {
      assert_eq!(ed.selection_bounds().unwrap(), first);
    }
    assert_eq!(ed.bounds_computed, 1, "computed once for an unchanged selection");
    ed.move_selection(1.0, 0.0).unwrap();
    ed.selection_bounds().unwrap();
    assert_eq!(ed.bounds_computed, 2, "a move computes them again");
  }
}
