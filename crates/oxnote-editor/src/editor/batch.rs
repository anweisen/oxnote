//! Coalesced single-step and multi-step execution for edits, undo and redo.
//!
//! Works out every operation of a step (or of a multi-step undo/redo burst) against what the operations staged before
//! it make of the page, and writes them in global order with one `Store::apply_prepared_edits` call. Each step, or steps
//! that share an operation, is one edit there, so a failed write leaves whole steps written and whole steps not.
//! Adjacent operations of one kind are merged, a text block gets at most one update per batch, and bursts stop before
//! the estimated commit cost leaves the frame budget.

use std::collections::HashSet;
use std::collections::hash_map::Entry;
use std::sync::Arc;

use oxnote_core::{
  Anchor, Block, BlockContent, BlockId, DocumentId, InkContent, PageId, PdfDocument, Point, Stroke, StrokeId,
};
use oxnote_ink::{FastMap, FastSet};
use oxnote_store::state::apply_stroke_ops;
use oxnote_store::{BlockState, FailedAppend, MovedStrokes, Op, Storage, Store, key_between};

use super::{Editor, EditorError, FailedText, Gesture, Item, Source};
use crate::change::{Change, Placed, Spot, TextEdit, TextSwap, compact, into_inverse_group};
use crate::marks::Marks;

/// Outcome of a multi-step undo/redo batch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UndoBatch {
  /// Number of history steps popped and processed.
  pub steps: usize,
  /// Whether any step, or what was read before the first one, modified the notebook state.
  pub changed: bool,
  /// True when more steps were requested and available on the history stack, but the frame budget stopped early.
  pub stopped_by_budget: bool,
}

enum PendingOp {
  /// Superseded by a later coalesced `UpdateBlock` at the target `pending_ops` index.
  Redirect(usize),
  Title(PageId, String),
  PutDocument(PdfDocument),
  CreateBlock {
    id: BlockId,
    page: PageId,
    placed: Arc<Placed>,
  },
  RestoreBlock {
    id: BlockId,
    page: PageId,
    /// If the notebook has only its delete, but not the block.
    made: Option<Arc<Placed>>,
  },
  UpdateBlock {
    id: BlockId,
    page: PageId,
    base: Arc<Placed>,
    cur: Arc<Placed>,
    /// Whether one of the merged updates changed the content, which is then part of the estimate.
    content: bool,
  },
  DeleteBlock {
    id: BlockId,
    page: PageId,
  },
  RemoveStrokes {
    block: BlockId,
    ids: Vec<StrokeId>,
  },
  ReplaceStrokes {
    block: BlockId,
    strokes: Vec<Stroke>,
    index: FastMap<StrokeId, usize>,
  },
  InsertStrokes {
    block: BlockId,
    /// The ink blocks they come from, empty for strokes that are new or come back.
    from: Vec<BlockId>,
    strokes: Vec<Stroke>,
    after: Option<StrokeId>,
    /// True while same-anchor strokes are pushed in reverse order; reversed once on emit for O(K) total work.
    reversed: bool,
    /// Whether the block had all of them: then each has its own place, whatever `after` is. `None`: not looked up.
    erased: Option<bool>,
  },
}

impl PendingOp {
  /// The operation of one that changes the strokes of a block; `None` for the others.
  fn into_stroke_op(self) -> Option<Op> {
    match self {
      PendingOp::RemoveStrokes { block, ids } => Some(Op::RemoveStrokes { block, ids }),
      PendingOp::ReplaceStrokes { block, strokes, .. } => Some(Op::AddStrokes {
        block,
        strokes,
        after: None,
        revive: false,
      }),
      PendingOp::InsertStrokes {
        block,
        mut from,
        mut strokes,
        after,
        reversed,
        ..
      } => {
        if reversed {
          strokes.reverse();
        }
        if !from.is_empty() {
          if from.len() > 1 {
            let mut seen = FastSet::default();
            from.retain(|b| seen.insert(*b));
          }
          let to = MovedStrokes {
            block,
            strokes,
            after: Some(after),
          };
          return Some(Op::MoveStrokes { from, to: vec![to] });
        }
        Some(Op::AddStrokes {
          block,
          strokes,
          after: Some(after),
          revive: true,
        })
      }
      _ => None,
    }
  }

  /// [`PendingOp::into_stroke_op`] of a copy, for `id` only.
  fn stroke_op_on(&self, id: BlockId) -> Option<Op> {
    let copy = match self {
      PendingOp::RemoveStrokes { block, ids } if *block == id => PendingOp::RemoveStrokes {
        block: id,
        ids: ids.clone(),
      },
      PendingOp::ReplaceStrokes { block, strokes, .. } if *block == id => PendingOp::ReplaceStrokes {
        block: id,
        strokes: strokes.clone(),
        index: FastMap::default(),
      },
      PendingOp::InsertStrokes { from, strokes, .. } if from.contains(&id) => PendingOp::RemoveStrokes {
        block: id,
        ids: strokes.iter().map(|s| s.id).collect(),
      },
      PendingOp::InsertStrokes {
        block,
        strokes,
        after,
        reversed,
        erased,
        ..
      } if *block == id => PendingOp::InsertStrokes {
        block: id,
        from: Vec::new(),
        strokes: strokes.clone(),
        after: *after,
        reversed: *reversed,
        erased: *erased,
      },
      _ => return None,
    };
    copy.into_stroke_op()
  }
}

struct BlockVirtual {
  page: PageId,
  base: Option<Arc<Placed>>,
  cur: Option<Arc<Placed>>,
  /// Every stroke of `cur`, erased or not, in order; `None`: see [`Editor::order_in`].
  order: Option<Arc<[StrokeId]>>,
  /// Before it was deleted in this batch.
  gone: Option<Box<Gone>>,
  /// True if `CreateBlock`, `UpdateBlock`, or `DeleteBlock` was staged for this block.
  touched: bool,
  /// Nothing but highlights of its text changed.
  only_marks: bool,
  /// True if the strokes to look up are those of `cur`, not the ones in the store: its content was created or
  /// replaced as a whole, or holds what earlier stroke operations did.
  content_replaced: bool,
  /// Operations in `Batch::pending_ops` from here on that change strokes of this block are not in `cur` yet.
  strokes_from: usize,
  /// The live `CreateBlock` or `UpdateBlock` of this block in `Batch::pending_ops`.
  op_idx: Option<usize>,
}

impl BlockVirtual {
  /// `end`: of the pending operations so far.
  fn delete(&mut self, end: usize) {
    self.gone = self.cur.take().map(|cur| {
      Box::new(Gone {
        cur,
        order: self.order.take(),
        ops: self.strokes_from..end,
      })
    });
  }
}

/// A block as it was when it was deleted: `cur` with the strokes that `ops` of the pending operations change.
struct Gone {
  cur: Arc<Placed>,
  order: Option<Arc<[StrokeId]>>,
  ops: std::ops::Range<usize>,
}

struct DocVirtual {
  cur: Option<PdfDocument>,
}

struct StrokeEntry {
  base_present: bool,
  /// Only populated when a stroke is touched more than once in the same batch (to detect round-trip no-ops).
  base: Option<Box<Option<Stroke>>>,
  cur: Option<Stroke>,
  touches: u32,
}

/// A batch as operations of the log.
struct Lowered {
  ops: Vec<Op>,
  /// Per pending operation: how many of `ops` come before it. Empty, as `ends`, unless there are several steps.
  starts: Vec<usize>,
  /// Per pending operation: the one that does it, a later one if it was merged into that.
  ends: Vec<usize>,
  doc_changed: bool,
  /// What the batch does to the block of the open text box.
  text_block: Option<Change>,
}

struct StagedStep {
  original: Vec<Change>,
  applied: Vec<Change>,
  /// Where the operations of its changes begin in `Batch::parts`.
  parts: usize,
}

/// History steps whose write failed. The log may hold some of them all the same.
pub(super) struct FailedSteps {
  undo: bool,
  append: FailedAppend,
  /// What each one does. What it undoes is back on its stack.
  steps: Vec<Vec<Change>>,
  /// See [`edits_of`].
  edits: Vec<usize>,
  /// Length of the stack they are on.
  depth: usize,
}

#[derive(Default)]
struct Batch {
  pending_ops: Vec<PendingOp>,
  titles: FastMap<PageId, String>,
  docs: FastMap<DocumentId, DocVirtual>,
  /// Index of the first `PendingOp::PutDocument` per document in `pending_ops` (safe to update in place).
  doc_op_idx: FastMap<DocumentId, usize>,
  blocks: FastMap<BlockId, BlockVirtual>,
  block_order: Vec<BlockId>,
  stroke_ops_blocks: FastSet<BlockId>,
  strokes: FastMap<(BlockId, StrokeId), StrokeEntry>,
  stroke_keys: Vec<(BlockId, StrokeId)>,
  /// Net stroke count delta per block since the store (or since `BlockVirtual::cur` took the strokes in).
  stroke_delta: FastMap<BlockId, isize>,
  /// Whether a stroke that was changed before went to another block.
  again: bool,
  /// Positions of the strokes in `BlockVirtual::cur`, for blocks with `content_replaced`; built when needed.
  replaced_pos: FastMap<BlockId, FastMap<StrokeId, usize>>,
  /// Steps staged into this batch, in execution order.
  steps: Vec<StagedStep>,
  /// Estimated commit cost (serialize + append + store apply + hit index) in microseconds.
  est_commit_us: u64,
  /// Per applied change (each stroke of a swap counts): the operation in `pending_ops` it went into.
  parts: Vec<usize>,
}

impl Batch {
  fn is_empty(&self) -> bool {
    self.pending_ops.is_empty()
  }

  /// The change being staged goes into `pending_ops[idx]`.
  fn part(&mut self, idx: usize) {
    self.parts.push(idx);
  }

  fn push(&mut self, op: PendingOp) -> usize {
    let idx = self.pending_ops.len();
    self.pending_ops.push(op);
    self.part(idx);
    idx
  }

  fn push_doc(&mut self, doc: PdfDocument) {
    if let Some(&idx) = self.doc_op_idx.get(&doc.id)
      && let Some(PendingOp::PutDocument(prev)) = self.pending_ops.get_mut(idx)
    {
      *prev = doc;
      self.part(idx);
      return;
    }
    self.est_commit_us += 40;
    let id = doc.id;
    let idx = self.push(PendingOp::PutDocument(doc));
    self.doc_op_idx.insert(id, idx);
  }

  fn push_create_block(&mut self, id: BlockId, page: PageId, placed: Arc<Placed>) {
    self.est_commit_us += block_cost_us(&placed.block.content);
    let idx = self.push(PendingOp::CreateBlock { id, page, placed });
    self.set_op_idx(id, Some(idx));
  }

  /// `now`: the block as it is then.
  fn push_restore_block(&mut self, id: BlockId, page: PageId, now: &Placed, made: Option<Arc<Placed>>) {
    // what changes it after this is an operation of its own: others may have changed it as well
    self.set_op_idx(id, None);
    self.est_commit_us += match made {
      Some(_) => block_cost_us(&now.block.content),
      None => restore_cost_us(&now.block.content),
    };
    self.push(PendingOp::RestoreBlock { id, page, made });
  }

  /// Merges with the block's earlier update whatever each of them changed: text updates of one batch are all worked out
  /// from the text in the store, so a second one for the block would clash with the first.
  fn push_update_block(
    &mut self,
    id: BlockId,
    page: PageId,
    mut base: Arc<Placed>,
    cur: Arc<Placed>,
    mut content: bool,
  ) {
    let mut cost = if content { block_cost_us(&cur.block.content) } else { 15 };
    if let Some(idx) = self.blocks.get(&id).and_then(|e| e.op_idx) {
      let next = self.pending_ops.len();
      match &mut self.pending_ops[idx] {
        PendingOp::CreateBlock { placed, .. } => {
          *placed = cur;
          self.est_commit_us += 5;
          self.part(idx);
          return;
        }
        PendingOp::UpdateBlock {
          cur: old, content: had, ..
        } if idx + 1 == next => {
          *old = cur;
          self.est_commit_us += if content && !*had { cost } else { 5 };
          *had |= content;
          self.part(idx);
          return;
        }
        op @ PendingOp::UpdateBlock { .. } => {
          if let PendingOp::UpdateBlock {
            base: first,
            content: had,
            ..
          } = std::mem::replace(op, PendingOp::Redirect(next))
          {
            base = first;
            if had || !content {
              cost = 5;
            }
            content |= had;
          }
        }
        _ => {}
      }
    }
    self.est_commit_us += cost;
    let idx = self.push(PendingOp::UpdateBlock {
      id,
      page,
      base,
      cur,
      content,
    });
    self.set_op_idx(id, Some(idx));
  }

  fn set_op_idx(&mut self, id: BlockId, idx: Option<usize>) {
    if let Some(entry) = self.blocks.get_mut(&id) {
      entry.op_idx = idx;
    }
  }

  fn deletes(&self, id: BlockId) -> bool {
    self.blocks.get(&id).is_some_and(|e| e.touched && e.cur.is_none())
  }

  fn push_delete_block(&mut self, id: BlockId, page: PageId) {
    self.set_op_idx(id, None);
    self.est_commit_us += 15;
    self.push(PendingOp::DeleteBlock { id, page });
  }

  fn push_stroke_remove(&mut self, block: BlockId, id: StrokeId) {
    self.stroke_ops_blocks.insert(block);
    self.est_commit_us += 3;
    if let Some(PendingOp::RemoveStrokes { block: pb, ids }) = self.pending_ops.last_mut()
      && *pb == block
    {
      ids.push(id);
      return self.part(self.pending_ops.len() - 1);
    }
    self.push(PendingOp::RemoveStrokes { block, ids: vec![id] });
  }

  fn push_stroke_replace(&mut self, block: BlockId, t: Stroke) {
    self.stroke_ops_blocks.insert(block);
    let cost = stroke_payload_us(&t);
    if let Some(PendingOp::ReplaceStrokes {
      block: pb,
      strokes,
      index,
    }) = self.pending_ops.last_mut()
      && *pb == block
    {
      if let Some(&pos) = index.get(&t.id) {
        strokes[pos] = t;
      } else {
        let pos = strokes.len();
        index.insert(t.id, pos);
        strokes.push(t);
        self.est_commit_us += cost;
      }
      return self.part(self.pending_ops.len() - 1);
    }
    self.est_commit_us += cost;
    let mut index = FastMap::default();
    index.insert(t.id, 0);
    self.push(PendingOp::ReplaceStrokes {
      block,
      strokes: vec![t],
      index,
    });
  }

  /// `from`: the block it comes from. `had`: whether the block had a stroke.
  fn push_stroke_insert(
    &mut self,
    block: BlockId,
    from: Option<BlockId>,
    t: Stroke,
    anchor: Option<StrokeId>,
    had: impl Fn(StrokeId) -> bool,
  ) {
    self.stroke_ops_blocks.insert(block);
    self.stroke_ops_blocks.extend(from);
    self.est_commit_us += stroke_payload_us(&t);
    if let Some(PendingOp::InsertStrokes {
      block: pb,
      from: pf,
      strokes,
      after,
      reversed,
      erased,
    }) = self.pending_ops.last_mut()
      && *pb == block
      && pf.is_empty() == from.is_none()
    {
      let joined = if *erased == Some(true) {
        had(t.id)
      } else if *after == anchor && (*reversed || strokes.len() == 1) {
        *reversed = true;
        true
      } else if !*reversed && strokes.last().map(|s| s.id) == anchor {
        true
      } else {
        had(t.id) && *erased.get_or_insert_with(|| strokes.iter().all(|s| had(s.id)))
      };
      if joined {
        strokes.push(t);
        pf.extend(from.filter(|b| pf.last() != Some(b)));
        return self.part(self.pending_ops.len() - 1);
      }
    }
    self.push(PendingOp::InsertStrokes {
      block,
      from: from.into_iter().collect(),
      strokes: vec![t],
      after: anchor,
      reversed: false,
      erased: None,
    });
  }

  fn ensure_block_virtual(&mut self, id: BlockId, page: PageId, cur: Option<Arc<Placed>>) -> &mut BlockVirtual {
    self.blocks.entry(id).or_insert_with(|| {
      self.block_order.push(id);
      BlockVirtual {
        page,
        base: cur.clone(),
        cur,
        order: None,
        gone: None,
        touched: false,
        only_marks: false,
        content_replaced: false,
        strokes_from: 0,
        op_idx: None,
      }
    })
  }

  /// `BlockVirtual::cur` of `id` is set right after this and holds the staged strokes: nothing else has to know them.
  fn absorb_strokes(&mut self, id: BlockId) {
    self.stroke_ops_blocks.remove(&id);
    self.stroke_delta.remove(&id);
    self.strokes.retain(|(b, _), _| *b != id);
    self.stroke_keys.retain(|(b, _)| *b != id);
    if let Some(entry) = self.blocks.get_mut(&id) {
      // an update from here on is worked out from the strokes: it cannot move in front of them
      entry.op_idx = None;
      entry.content_replaced = true;
    }
  }

  /// `id` was created, updated or deleted by the last operation.
  fn block_staged(&mut self, id: BlockId) {
    self.replaced_pos.remove(&id);
    let from = self.pending_ops.len();
    if let Some(entry) = self.blocks.get_mut(&id) {
      (entry.touched, entry.only_marks) = (true, false);
      entry.strokes_from = from;
    }
  }

  /// Whether more than highlights of `id` changes.
  fn has_new_text(&self, id: BlockId) -> bool {
    self.blocks.get(&id).is_some_and(|e| e.touched && !e.only_marks)
  }

  /// Text blocks that are there and changed.
  fn text_blocks(&self) -> Vec<BlockId> {
    let changed = |id: &&BlockId| {
      let e = &self.blocks[*id];
      let text = matches!(&e.cur, Some(p) if matches!(p.block.content, BlockContent::Text(_)));
      text && e.touched && e.base != e.cur
    };
    self.block_order.iter().filter(changed).copied().collect()
  }

  fn index_replaced(&mut self, id: BlockId) {
    if let Some(entry) = self.blocks.get(&id)
      && entry.content_replaced
      && let Some(p) = &entry.cur
      && let BlockContent::Ink(ink) = &p.block.content
    {
      self
        .replaced_pos
        .entry(id)
        .or_insert_with(|| ink.strokes.iter().enumerate().map(|(i, s)| (s.id, i)).collect());
    }
  }
}

/// The operations step `i` of `steps` went into, from all `parts`.
fn parts_of<'a>(steps: &[StagedStep], parts: &'a [usize], i: usize) -> &'a [usize] {
  let end = steps.get(i + 1).map_or(parts.len(), |s| s.parts);
  &parts[steps[i].parts..end]
}

/// The last operation of a batch if it moves strokes: those of the next ones go into it.
#[derive(Default)]
struct Moves {
  /// Its pending operation.
  at: usize,
  from: FastSet<BlockId>,
  /// Only if one may come again, see [`Batch::again`].
  strokes: FastSet<StrokeId>,
}

impl Moves {
  fn new(at: usize, from: &[BlockId], to: &[MovedStrokes]) -> Self {
    let strokes = to.iter().flat_map(|t| &t.strokes);
    Self {
      at,
      from: from.iter().copied().collect(),
      strokes: strokes.map(|s| s.id).collect(),
    }
  }

  /// Notes the strokes of another move; false if it moves one of them again, which needs its own operation.
  fn takes(&mut self, to: &[MovedStrokes]) -> bool {
    let ids = || to.iter().flat_map(|t| &t.strokes).map(|s| s.id);
    if ids().any(|id| self.strokes.contains(&id)) {
      return false;
    }
    self.strokes.extend(ids());
    true
  }
}

/// The edits that `steps` are written as, each one step or several that share an operation: the first operation of each
/// but the first edit, and for each the number of steps up to its end. A step without an operation goes with one beside
/// it. `starts` holds the first operation of each pending one, `ends` the last pending one it was merged into, `total` is
/// the number of operations.
fn edits_of(
  steps: &[StagedStep],
  parts: &[usize],
  starts: &[usize],
  ends: &[usize],
  total: usize,
) -> (Vec<usize>, Vec<usize>) {
  if steps.len() < 2 {
    return (Vec::new(), vec![steps.len()]);
  }
  let mut first_after = vec![None; steps.len()];
  let mut first = None;
  for i in (0..steps.len()).rev() {
    let own = parts_of(steps, parts, i).iter().map(|p| ends[*p]).min();
    first = [first, own].into_iter().flatten().min();
    first_after[i] = first;
  }
  let mut cuts: Vec<(usize, usize)> = Vec::new();
  let mut last = None;
  for (i, first) in first_after.into_iter().enumerate() {
    if let (Some(last), Some(first)) = (last, first)
      && last < first
    {
      let cut = (starts[first], i);
      match cuts.last_mut() {
        Some(c) if c.0 == cut.0 => *c = cut,
        _ => cuts.push(cut),
      }
    }
    last = last.max(parts_of(steps, parts, i).iter().map(|p| ends[*p]).max());
  }
  let cuts = cuts.into_iter().filter(|c| c.0 > 0 && c.0 < total);
  let (ops, mut edits): (Vec<_>, Vec<_>) = cuts.unzip();
  edits.push(steps.len());
  (ops, edits)
}

fn stroke_payload_us(s: &Stroke) -> u64 {
  // Calibrated on 20k-stroke page (release): ~2000 strokes x 40 pts ~= 18-23 ms (5 us/stroke + 0.16 us/pt).
  5 + (s.points.len() as u64) / 6
}

fn block_cost_us(content: &BlockContent) -> u64 {
  match content {
    BlockContent::Ink(ink) => 15 + ink.strokes.iter().map(stroke_payload_us).sum::<u64>(),
    BlockContent::Text(text) => text_cost_us(text.items.len()),
    _ => 20,
  }
}

/// The content is in the store already.
fn restore_cost_us(content: &BlockContent) -> u64 {
  match content {
    BlockContent::Ink(ink) => 15 + ink.strokes.len() as u64 / 64,
    _ => 15,
  }
}

/// Working out an edit copies and compares the text a few times: about 0.2 us per formatted paragraph each.
fn text_cost_us(items: usize) -> u64 {
  40 + items as u64
}

/// Estimates the commit cost (in microseconds) of applying the inverse of `group`, short-circuiting past `cap_us`.
fn estimate_inverse_group_us(group: &[Change], cap_us: u64) -> u64 {
  let mut total = 0u64;
  for c in group {
    total += estimate_inverse_change_us(c, cap_us.saturating_sub(total));
    if total > cap_us {
      return total;
    }
  }
  total
}

fn estimate_inverse_change_us(c: &Change, cap_us: u64) -> u64 {
  match c {
    // On invert, `from` becomes `to`.
    Change::Stroke { from: Some(s), .. } => stroke_payload_us(s),
    Change::Stroke { from: None, .. } => 3,
    Change::Move { from, .. } => 3 + stroke_payload_us(&from.stroke),
    Change::Block {
      from: Some(p),
      to: Some(t),
      ..
    } if p.block.content == t.block.content => 15,
    Change::Block {
      from: Some(p),
      to: None,
      ..
    } => restore_cost_us(&p.block.content),
    Change::Block { from: Some(p), .. } => block_cost_us(&p.block.content),
    Change::Block { from: None, .. } => 15,
    Change::Text(edit) => text_cost_us(edit.items()),
    Change::Place(_) => 15,
    Change::Title { .. } => 10,
    Change::Document { from: Some(_), .. } => 40,
    Change::Document { from: None, .. } => 0,
    Change::Swap(v) => estimate_inverse_group_us(v, cap_us),
    Change::Marks(marks) => text_cost_us(marks.items),
    Change::TextSwap(swap) => text_cost_us(swap.marks.items) + stroke_payload_us(&swap.stroke) + 15,
  }
}

/// Gives a block about to be staged its id and, if it is `new` and not from the history, the ink the store keeps.
fn own(placed: &mut Arc<Placed>, id: BlockId, new: bool) {
  if placed.block.id != id {
    Arc::make_mut(placed).block.id = id;
  }
  if new && matches!(placed.block.content, BlockContent::Ink(_)) {
    Arc::make_mut(placed).block.content.canonicalize_ink();
  }
}

fn is_empty_ink_delete(from: &Option<Arc<Placed>>, to: &Option<Arc<Placed>>) -> bool {
  to.is_none()
    && matches!(
      from,
      Some(f) if matches!(&f.block.content, BlockContent::Ink(ink) if ink.strokes.is_empty())
    )
}

impl<S: Storage, C: Storage> Editor<S, C> {
  /// Applies `changes` in order as a single batched store write. With `check`, an item whose current state differs
  /// from the change's `from` (edited elsewhere since) is left alone. Returns the changes as applied.
  pub(super) fn run(&mut self, changes: Vec<Change>, check: bool) -> Result<Vec<Change>, EditorError> {
    let reads = self.reads;
    let open = self.page;
    if !self.writing_text {
      self.look()?;
      self.still_open(open)?;
    }
    self.run_looked(changes, check, reads)
  }

  /// [`Editor::run`] without its look: only for a caller that has just looked itself, in the same call and with
  /// nothing since that waits, writes or reads the folder. `reads`: [`Editor::reads`] when `changes` were worked out.
  pub(super) fn run_looked(
    &mut self,
    changes: Vec<Change>,
    check: bool,
    reads: usize,
  ) -> Result<Vec<Change>, EditorError> {
    self.selection_rect = None;
    let open = self.page;
    let mut batch = Batch::default();
    let mut applied = Vec::new();
    self.stage_step(&mut batch, changes, check, &mut applied, (!check).then_some(reads))?;
    self.commit_single(batch, &mut applied)?;
    if self.still_open(open).is_err() {
      applied.clear();
    }
    Ok(applied)
  }

  /// Reverts up to `max_steps` history steps in one coalesced store write and delta.
  pub fn undo_many(&mut self, max_steps: usize) -> Result<UndoBatch, EditorError> {
    self.step_many(true, max_steps, || u64::MAX)
  }

  /// Reapplies up to `max_steps` history steps in one coalesced store write and delta.
  pub fn redo_many(&mut self, max_steps: usize) -> Result<UndoBatch, EditorError> {
    self.step_many(false, max_steps, || u64::MAX)
  }

  /// [`Editor::undo_many`], stopping after a step once `keep_going` returns false (at least one step always runs).
  pub fn undo_many_while(
    &mut self,
    max_steps: usize,
    mut keep_going: impl FnMut() -> bool,
  ) -> Result<UndoBatch, EditorError> {
    self.step_many(true, max_steps, || if keep_going() { u64::MAX } else { 0 })
  }

  /// [`Editor::redo_many`], stopping after a step once `keep_going` returns false (at least one step always runs).
  pub fn redo_many_while(
    &mut self,
    max_steps: usize,
    mut keep_going: impl FnMut() -> bool,
  ) -> Result<UndoBatch, EditorError> {
    self.step_many(false, max_steps, || if keep_going() { u64::MAX } else { 0 })
  }

  /// [`Editor::undo_many`], bounding total frame time (staging plus estimated commit cost) to `remaining_budget_us`.
  /// At least one step always runs so large steps still make forward progress.
  pub fn undo_many_budget(
    &mut self,
    max_steps: usize,
    remaining_budget_us: impl FnMut() -> u64,
  ) -> Result<UndoBatch, EditorError> {
    self.step_many(true, max_steps, remaining_budget_us)
  }

  /// [`Editor::redo_many`], bounding total frame time (staging plus estimated commit cost) to `remaining_budget_us`.
  pub fn redo_many_budget(
    &mut self,
    max_steps: usize,
    remaining_budget_us: impl FnMut() -> u64,
  ) -> Result<UndoBatch, EditorError> {
    self.step_many(false, max_steps, remaining_budget_us)
  }

  pub(super) fn step(&mut self, undo: bool) -> Result<bool, EditorError> {
    Ok(self.step_many(undo, 1, || u64::MAX)?.changed)
  }

  fn step_many(
    &mut self,
    undo: bool,
    max_steps: usize,
    mut remaining_budget_us: impl FnMut() -> u64,
  ) -> Result<UndoBatch, EditorError> {
    if max_steps == 0 {
      return Ok(UndoBatch::default());
    }
    self.writable()?;
    // what cannot be stored now is undone where it waits
    let mut refused = match undo {
      true => self.refusal(Self::leave_text)?,
      false => self.text_blur().map(|()| None)?,
    };
    match self.gesture {
      // not a step before its lift, and then the newest one
      Some(Gesture::Ink(_) | Gesture::Lasso(_)) => {}
      _ => refused = self.refusal(Self::pointer_cancel)?.or(refused),
    }
    self.forget_palm();
    let reads = self.reads;
    refused = self.refusal(Self::look)?.or(refused);
    let mut out = UndoBatch {
      changed: self.reads != reads,
      ..Default::default()
    };
    while out.steps < max_steps && !out.stopped_by_budget {
      let newest = self.newest_waiting();
      let stack = match undo {
        true => self.steps_after_waiting(),
        false if newest.is_some() => 0, // it clears the redo history, once it is stored
        false => self.redo.len(),
      };
      if newest.is_none() && stack == 0 {
        break;
      }
      if out.steps > 0 && remaining_budget_us() == 0 {
        out.stopped_by_budget = true;
        break;
      }
      match newest {
        Some(newest) if undo => {
          self.cancel_waiting(newest)?;
          out.steps += 1;
          out.changed = true;
        }
        Some(_) => break,
        None if refused.is_some() => {
          // what was refused may be undone by now
          self.look()?;
          refused = None;
        }
        None => self.step_stack(
          undo,
          stack.min(max_steps - out.steps),
          &mut remaining_budget_us,
          &mut out,
        )?,
      }
    }
    if let (Some(e), 0) = (refused, out.steps) {
      return Err(e);
    }
    Ok(out)
  }

  /// The error of `f` if what it could not store waits.
  fn refusal(
    &mut self,
    f: impl FnOnce(&mut Self) -> Result<(), EditorError>,
  ) -> Result<Option<EditorError>, EditorError> {
    match f(self) {
      Err(e) if self.can_wait(&e) => Ok(Some(e)),
      done => done.map(|()| None),
    }
  }

  /// The top `to_take` steps of the undo or redo stack in one write, added to `out`.
  fn step_stack(
    &mut self,
    undo: bool,
    to_take: usize,
    remaining_budget_us: &mut impl FnMut() -> u64,
    out: &mut UndoBatch,
  ) -> Result<(), EditorError> {
    self.selection_rect = None;
    let mut batch = Batch::default();
    let mut steps_done = 0usize;

    while steps_done < to_take {
      // Before staging step >= 1, check whether staging + committing the next step fits in the remaining frame budget.
      if out.steps + steps_done > 0 {
        let rem = remaining_budget_us();
        if rem == 0 {
          out.stopped_by_budget = true;
          break;
        }
        if rem < u64::MAX {
          let next_group = match undo {
            true => self.undo.last(),
            false => self.redo.last(),
          };
          let next_est = next_group.map_or(0, |g| estimate_inverse_group_us(g, rem));
          if batch.est_commit_us.saturating_add(next_est) > rem {
            out.stopped_by_budget = true;
            break;
          }
        }
      }

      let next = match undo {
        true => self.undo.last(),
        false => self.redo.last(),
      };
      // marks find their characters in the stored text
      if next
        .into_iter()
        .flatten()
        .filter_map(Change::marks)
        .any(|m| batch.has_new_text(m.id))
      {
        break;
      }
      let Some(group) = (match undo {
        true => self.undo.pop(),
        false => self.redo.pop(),
      }) else {
        break;
      };
      let original = group.clone();
      let parts = batch.parts.len();
      let inv = into_inverse_group(group);
      let mut applied = Vec::new();
      if let Err(e) = self.stage_step(&mut batch, inv, true, &mut applied, None) {
        // nothing is written yet
        self.push_back_step(undo, original);
        self.restore_staged_steps(undo, &mut batch);
        return Err(e);
      }
      steps_done += 1;
      out.changed |= !applied.is_empty();
      batch.steps.push(StagedStep {
        original,
        applied,
        parts,
      });
    }

    if !batch.steps.is_empty() {
      out.changed |= self.commit_history_batch(batch, undo)?;
      let stack = if undo { &self.redo } else { &self.undo };
      let moves = stack.iter().rev().take(steps_done).rev().flatten();
      follow(&mut self.selection, moves);
    }
    self.prune_selection();
    self.trim()?;
    out.steps += steps_done;
    Ok(())
  }

  fn push_back_step(&mut self, undo: bool, mut step: Vec<Change>) {
    compact(&mut step);
    match undo {
      true => self.undo.push(step),
      false => self.redo.push(step),
    }
  }

  fn push_done_step(&mut self, undo: bool, mut step: Vec<Change>) {
    compact(&mut step);
    if !step.is_empty() {
      match undo {
        true => self.redo.push(step),
        false => self.undo.push(step),
      }
    }
  }

  fn restore_staged_steps(&mut self, undo: bool, batch: &mut Batch) {
    for step in batch.steps.drain(..).rev() {
      self.push_back_step(undo, step.original);
    }
  }

  /// Stages one step's changes into `batch`.
  fn stage_step(
    &mut self,
    batch: &mut Batch,
    changes: Vec<Change>,
    check: bool,
    applied: &mut Vec<Change>,
    reads_before: Option<usize>,
  ) -> Result<(), EditorError> {
    applied.reserve(changes.len());
    let moves = [changes.first(), changes.last()].into_iter().flatten();
    let moves = moves.into_iter().any(|c| matches!(c, Change::Move { .. }));
    // a move notes the stroke in both blocks
    let strokes = changes.len() * if moves { 2 } else { 1 };
    batch.strokes.reserve(strokes);
    batch.stroke_keys.reserve(strokes);
    let mut iter = changes.into_iter().peekable();
    while let Some(c) = iter.next() {
      match c {
        Change::Block { id, page, from, mut to } => {
          if !check && reads_before.is_some_and(|r| self.reads != r) && !self.keep_news(id, &from, &mut to)? {
            continue;
          }
          self.stage_block(batch, id, page, from, to, check, applied)?;
        }
        Change::Text(edit) => {
          self.load_block(edit.id)?;
          if let Some((cur, _)) = self.placed_in(batch, edit.id)
            && let Some(next) = edit.on(&cur)
          {
            self.stage_block(
              batch,
              edit.id,
              edit.page,
              Some(cur),
              Some(Arc::new(next)),
              check,
              applied,
            )?;
          }
        }
        Change::Place(place) => {
          self.load_block(place.id)?;
          if let Some((cur, _)) = self.placed_in(batch, place.id)
            && let Some(next) = place.on(&cur)
          {
            let (cur, next) = (Some(cur), Some(Arc::new(next)));
            self.stage_block(batch, place.id, place.page, cur, next, check, applied)?;
          }
        }
        Change::Title { page, from, to } => {
          let current = batch
            .titles
            .get(&page)
            .or_else(|| self.meta().pages.get(&page).map(|p| &p.title));
          if current == Some(&from) {
            batch.titles.insert(page, to.clone());
            batch.push(PendingOp::Title(page, to.clone()));
            applied.push(Change::Title { page, from, to });
          }
        }
        Change::Document { id, from, to } => {
          self.stage_document(batch, id, from, to, check, applied);
        }
        Change::Move { from, to } => {
          let mut ready = None;
          self.stage_move(batch, (from, to), &mut ready, check, applied)?;
          while let Some(Change::Move { .. }) = iter.peek()
            && let Some(next) = iter.next()
          {
            if let Change::Move { from, to } = next {
              self.stage_move(batch, (from, to), &mut ready, check, applied)?;
            }
          }
        }
        Change::Swap(swap_changes) => {
          let Some(Change::Stroke { block, .. }) = swap_changes.first() else {
            continue;
          };
          let block = *block;
          self.load_block(block)?;
          self.ensure_stroke_index(block);
          batch.index_replaced(block);
          let swap_changes = if check {
            self.swap_in_batch(batch, swap_changes)
          } else {
            swap_changes
          };
          let start = applied.len();
          self.stage_strokes(batch, block, swap_changes, check, applied)?;
          let done = applied.split_off(start);
          if !done.is_empty() {
            applied.push(Change::Swap(done));
          }
        }
        Change::Marks(marks) => {
          let id = marks.id;
          let mut group = vec![marks];
          while let Some(Change::Marks(next)) = iter.next_if(|c| matches!(c, Change::Marks(m) if m.id == id)) {
            group.push(next);
          }
          let done = self.stage_marks(batch, &group, check, false)?;
          applied.extend(done.into_iter().map(Change::Marks));
        }
        Change::TextSwap(swap) => self.stage_text_swap(batch, *swap, check, applied)?,
        Change::Stroke { block, .. } => {
          let mut group = vec![c];
          let same = |c: &Change| matches!(c, Change::Stroke { block: b, .. } if *b == block);
          group.extend(std::iter::from_fn(|| iter.next_if(same)));
          self.stage_strokes(batch, block, group, check, applied)?;
        }
      }
    }
    Ok(())
  }

  /// Does all of `group`, highlights in one text, to what is there now, however long ago they were worked out. A text
  /// that does not merge per character stays as it is: it would be replaced as a whole, with what others typed. `whole`:
  /// nothing is done unless all can be.
  fn stage_marks(
    &mut self,
    batch: &mut Batch,
    group: &[Marks],
    check: bool,
    whole: bool,
  ) -> Result<Vec<Marks>, EditorError> {
    let Some(Marks { id, page, .. }) = group.first() else {
      return Ok(Vec::new());
    };
    self.load_block(*id)?;
    let Some((cur, _)) = self.placed_in(batch, *id) else {
      return Ok(Vec::new());
    };
    let mut next = Placed::clone(&cur);
    let names = self.text_names(*id)?;
    let (Some(names), BlockContent::Text(text)) = (names, &mut next.block.content) else {
      return Ok(Vec::new());
    };
    // the names are those of the stored text
    if batch.has_new_text(*id) {
      return Ok(Vec::new());
    }
    let mut done = Vec::with_capacity(group.len());
    for marks in group {
      let (some, all) = marks.apply(text, &names, check);
      if whole && !all {
        return Ok(Vec::new());
      }
      done.extend(some);
    }
    if !done.is_empty() {
      let only = batch.blocks.get(id).is_none_or(|e| e.only_marks);
      let (cur, next) = (Some(cur), Some(Arc::new(next)));
      self.stage_block(batch, *id, *page, cur, next, false, &mut Vec::new())?;
      if let Some(entry) = batch.blocks.get_mut(id) {
        entry.only_marks = only;
      }
    }
    Ok(done)
  }

  /// Both or nothing: the marks and the ink they replace are never there together.
  fn stage_text_swap(
    &mut self,
    batch: &mut Batch,
    swap: TextSwap,
    check: bool,
    applied: &mut Vec<Change>,
  ) -> Result<(), EditorError> {
    let page = swap.marks.page;
    self.load_block(swap.ink_block)?;
    self.ensure_stroke_index(swap.ink_block);
    batch.index_replaced(swap.ink_block);
    let there = self.virtual_stroke(batch, swap.ink_block, swap.stroke.id);
    if there != swap.to_text.then_some(&swap.stroke) {
      return Ok(());
    }
    let Some(marks) = self
      .stage_marks(batch, std::slice::from_ref(&swap.marks), check, true)?
      .pop()
    else {
      return Ok(());
    };
    if !swap.to_text && self.placed_in(batch, swap.ink_block).is_none() {
      let mut block = Block::new(Point::ZERO, BlockContent::Ink(InkContent::default()));
      block.id = swap.ink_block;
      let layer = Placed {
        pos: self.key_on_top_of(page)?,
        block,
      };
      self.stage_block(
        batch,
        swap.ink_block,
        page,
        None,
        Some(Arc::new(layer)),
        check,
        &mut Vec::new(),
      )?;
      self.ink_layers.entry(page).or_insert(swap.ink_block);
    }
    let (from, to) = match swap.to_text {
      true => (Some(swap.stroke.clone()), None),
      false => (None, Some(swap.stroke.clone())),
    };
    let stroke = Change::Stroke {
      block: swap.ink_block,
      id: swap.stroke.id,
      from,
      to,
      anchor: swap.anchor,
    };
    self.stage_strokes(batch, swap.ink_block, vec![stroke], false, &mut Vec::new())?;
    applied.push(Change::TextSwap(Box::new(TextSwap { marks, ..swap })));
    Ok(())
  }

  fn key_on_top_of(&mut self, page: PageId) -> Result<String, EditorError> {
    if self.page == Some(page) {
      return self.key_on_top();
    }
    self.load_page(page)?;
    let last = self
      .loaded_page(page)
      .and_then(|p| p.order().last().map(|(pos, _)| (*pos).to_string()));
    Ok(key_between(last.as_deref(), None)?)
  }

  fn stage_document(
    &self,
    batch: &mut Batch,
    id: DocumentId,
    from: Option<PdfDocument>,
    to: Option<PdfDocument>,
    check: bool,
    applied: &mut Vec<Change>,
  ) {
    let cur = match batch.docs.get(&id) {
      Some(entry) => entry.cur.clone(),
      None => self.document(id).cloned(),
    };
    if check && cur != from {
      return;
    }
    let Some(to) = to else { return };
    if cur.as_ref() == Some(&to) {
      return;
    }
    batch.push_doc(to.clone());
    batch.docs.insert(id, DocVirtual { cur: Some(to.clone()) });
    applied.push(Change::Document {
      id,
      from: cur,
      to: Some(to),
    });
  }

  #[allow(clippy::too_many_arguments)]
  fn stage_block(
    &mut self,
    batch: &mut Batch,
    id: BlockId,
    page: PageId,
    from: Option<Arc<Placed>>,
    mut to: Option<Arc<Placed>>,
    check: bool,
    applied: &mut Vec<Change>,
  ) -> Result<(), EditorError> {
    self.load_block(id)?;
    self.load_page(page)?;

    let has_strokes = batch.stroke_ops_blocks.contains(&id);
    // Fast path: deleting an ink layer after removing all its strokes in the same burst (e.g. undoing back to 0).
    if has_strokes && is_empty_ink_delete(&from, &to) {
      if check && !self.is_empty_layer(batch, id, from.as_ref().expect("checked")) {
        return Ok(());
      }
      let stored = self.placed(id);
      let end = batch.pending_ops.len();
      let entry = batch.ensure_block_virtual(id, page, stored);
      entry.delete(end);
      entry.touched = true;
      batch.push_delete_block(id, page);
      applied.push(Change::Block {
        id,
        page,
        from,
        to: None,
      });
      return Ok(());
    }

    let (cur, mut order) = match (&from, self.loaded(id)) {
      // the usual undo and the usual edit of a text, without copying what the change holds already
      (Some(f), Some(b))
        if !has_strokes
          && !batch.blocks.contains_key(&id)
          && (check || matches!(f.block.content, BlockContent::Text(_)))
          && (b.pos == f.pos && b.block == f.block) =>
      {
        (from, None)
      }
      _ => {
        let (cur, order) = self.placed_in(batch, id).unzip();
        if cur.is_none() && to.is_none() {
          return Ok(());
        }
        if check
          && from.is_none()
          && let (Some(now), Some(_)) = (&cur, &to)
        {
          // another device was faster: redo deletes it all the same, and a delete of a third one is taken back
          batch.push_restore_block(id, page, now, None);
          applied.push(Change::Block {
            id,
            page,
            from,
            to: cur,
          });
          return Ok(());
        }
        if check && cur != from {
          // moved, or edited elsewhere in the text, which `Change::Text` allows for long ones
          let (Some(now), Some(f), Some(t)) = (&cur, &from, &to) else {
            return Ok(());
          };
          let Some(next) = TextEdit::new(id, page, f, t).and_then(|edit| edit.on(now)) else {
            return Ok(());
          };
          to = Some(Arc::new(next));
        }
        (cur, order.flatten())
      }
    };
    if has_strokes {
      let stored = self.placed(id);
      batch.ensure_block_virtual(id, page, stored);
      batch.absorb_strokes(id);
    }
    match to {
      None => {
        let end = batch.pending_ops.len();
        let entry = batch.ensure_block_virtual(id, page, cur.clone());
        if has_strokes {
          (entry.cur, entry.order, entry.strokes_from) = (cur.clone(), order, end);
        }
        entry.delete(end);
        batch.push_delete_block(id, page);
      }
      Some(ref mut t) if cur.is_none() => {
        let deleted = batch.deletes(id) || self.meta().deleted.contains(&id.0);
        if deleted && !check {
          return Ok(());
        }
        let kept = match deleted {
          true => self.deleted_in(batch, id, t)?,
          false => None,
        };
        let made = deleted && kept.is_none();
        match kept {
          // with what others did to it
          Some((placed, kept)) => (*t, order) = (placed, Some(kept)),
          None => own(t, id, !check),
        }
        let placed = Arc::clone(t);
        let entry = batch.ensure_block_virtual(id, page, None);
        (entry.cur, entry.order) = (Some(Arc::clone(&placed)), order);
        entry.content_replaced = true;
        batch.stroke_delta.remove(&id);
        match deleted {
          true => batch.push_restore_block(id, page, &placed, made.then(|| Arc::clone(&placed))),
          false => batch.push_create_block(id, page, placed),
        }
      }
      Some(ref mut t) => {
        let prev = cur.clone().expect("checked");
        // what the store has needs no rounding: a page that moves may carry thousands of strokes
        let content_changed = prev.block.content != t.block.content;
        own(t, id, !check && content_changed);
        let next = Arc::clone(t);
        let entry = batch.ensure_block_virtual(id, page, Some(Arc::clone(&prev)));
        entry.cur = Some(Arc::clone(&next));
        if content_changed && let BlockContent::Ink(ink) = &next.block.content {
          let before = order.unwrap_or_else(|| self.stroke_order(page, id).into());
          order = Some(apply_stroke_ops(&mut ink.strokes.clone(), &before, []).into());
        }
        entry.order = order;
        if content_changed {
          entry.content_replaced = true;
          batch.stroke_delta.remove(&id);
        }
        batch.push_update_block(id, page, prev, next, content_changed);
      }
    }
    batch.block_staged(id);
    applied.push(Change::Block {
      id,
      page,
      from: cur,
      to,
    });
    Ok(())
  }

  /// What of a deleted block comes back, and every stroke it has or had: mostly just `known`. `None` if the notebook
  /// has nothing of it.
  #[allow(clippy::type_complexity)]
  fn deleted_in(
    &mut self,
    batch: &Batch,
    id: BlockId,
    known: &Arc<Placed>,
  ) -> Result<Option<(Arc<Placed>, Arc<[StrokeId]>)>, EditorError> {
    if let Some(gone) = batch.blocks.get(&id).and_then(|e| e.gone.as_deref()) {
      let mut order = match &gone.order {
        Some(order) => Arc::clone(order),
        None => self.order_in(batch, id),
      };
      let mut placed = Arc::clone(&gone.cur);
      if !gone.ops.is_empty()
        && let BlockContent::Ink(ink) = &mut Arc::make_mut(&mut placed).block.content
      {
        let ops = batch.pending_ops[gone.ops.clone()].iter();
        order = apply_stroke_ops(&mut ink.strokes, &order, ops.filter_map(|op| op.stroke_op_on(id))).into();
      }
      return Ok(Some((placed, order)));
    }
    let Source::Store(store) = &mut self.source else {
      return Ok(None);
    };
    store.load_deleted(id)?;
    let Some(b) = store.deleted_block(id) else {
      return Ok(None);
    };
    let placed = match b.pos == known.pos && b.block == known.block {
      true => Arc::clone(known),
      false => Arc::new(Placed {
        pos: b.pos.clone(),
        block: b.block.clone(),
      }),
    };
    Ok(Some((
      placed,
      store.deleted_stroke_order(id).unwrap_or_default().into(),
    )))
  }

  /// `id` as the operations staged so far leave it, with the order of its strokes where they changed it.
  #[allow(clippy::type_complexity)]
  fn placed_in(&self, batch: &Batch, id: BlockId) -> Option<(Arc<Placed>, Option<Arc<[StrokeId]>>)> {
    let entry = batch.blocks.get(&id);
    let (mut placed, from) = match entry {
      Some(entry) => (entry.cur.clone()?, entry.strokes_from),
      None => (self.placed(id)?, 0),
    };
    let mut order = entry.and_then(|e| e.order.clone());
    if batch.stroke_ops_blocks.contains(&id)
      && let BlockContent::Ink(ink) = &mut Arc::make_mut(&mut placed).block.content
    {
      let before = self.order_in(batch, id);
      let ops = batch.pending_ops[from..].iter().filter_map(|op| op.stroke_op_on(id));
      order = Some(apply_stroke_ops(&mut ink.strokes, &before, ops).into());
    }
    Some((placed, order))
  }

  /// Every stroke that ink block `id` has or had, before the stroke operations that `BlockVirtual::cur` is without.
  fn order_in(&self, batch: &Batch, id: BlockId) -> Arc<[StrokeId]> {
    let Some(entry) = batch.blocks.get(&id) else {
      let page = self.loaded(id).map(|b| b.page);
      return page.map(|p| self.stroke_order(p, id)).unwrap_or_default().into();
    };
    if let Some(order) = &entry.order {
      return Arc::clone(order);
    }
    self.stroke_order(entry.page, id).into()
  }

  /// Whether ink block `id` is `from`, a block without strokes, once everything staged is done.
  fn is_empty_layer(&self, batch: &Batch, id: BlockId, from: &Placed) -> bool {
    let (pos, block) = match (batch.blocks.get(&id), self.loaded(id)) {
      (Some(entry), _) => match &entry.cur {
        Some(p) => (&p.pos, &p.block),
        None => return false,
      },
      (None, Some(b)) => (&b.pos, &b.block),
      (None, None) => return false,
    };
    let BlockContent::Ink(ink) = &block.content else {
      return false;
    };
    ink.strokes.len() as isize + batch.stroke_delta.get(&id).copied().unwrap_or(0) == 0
      && *pos == from.pos
      && block.position == from.block.position
      && block.size == from.block.size
      && block.anchor == from.block.anchor
  }

  /// A stroke before the batch's own stroke operations on it.
  fn base_stroke<'a>(&'a self, batch: &'a Batch, block: BlockId, id: StrokeId) -> Option<&'a Stroke> {
    match batch.blocks.get(&block) {
      Some(BlockVirtual { cur: None, .. }) => None,
      Some(BlockVirtual {
        cur: Some(cur),
        content_replaced: true,
        ..
      }) => {
        let BlockContent::Ink(ink) = &cur.block.content else {
          return None;
        };
        ink.strokes.get(*batch.replaced_pos.get(&block)?.get(&id)?)
      }
      _ => self.stroke_of(block, id).map(|(_, s)| s),
    }
  }

  fn virtual_stroke<'a>(&'a self, batch: &'a Batch, block: BlockId, id: StrokeId) -> Option<&'a Stroke> {
    if let Some(entry) = batch.strokes.get(&(block, id)) {
      return entry.cur.as_ref();
    }
    self.base_stroke(batch, block, id)
  }

  /// What of a [`Change::Swap`] can still be done after changes elsewhere. The strokes that are there unchanged go, and
  /// what replaces them comes once, also if some are gone. If one was changed it stays, or if all are gone nobody wants
  /// them back: then nothing comes in their place.
  fn swap_in_batch(&self, batch: &Batch, mut changes: Vec<Change>) -> Vec<Change> {
    let (mut there, mut gone, mut changed) = (0, 0, 0);
    for c in &mut changes {
      let Change::Stroke { block, id, from, .. } = c else {
        continue;
      };
      if from.is_none() {
        continue;
      }
      match self.virtual_stroke(batch, *block, *id) {
        Some(s) if Some(s) == from.as_ref() => there += 1,
        Some(_) => changed += 1,
        None => {
          gone += 1;
          *from = None;
        }
      }
    }
    if changed > 0 || (there == 0 && gone > 0) {
      for c in &mut changes {
        if let Change::Stroke { to, .. } = c {
          *to = None;
        }
      }
    }
    changes
  }

  fn stage_strokes(
    &mut self,
    batch: &mut Batch,
    block: BlockId,
    group: Vec<Change>,
    check: bool,
    applied: &mut Vec<Change>,
  ) -> Result<(), EditorError> {
    self.load_block(block)?;
    self.ensure_stroke_index(block);
    batch.index_replaced(block);
    let there = match batch.blocks.get(&block) {
      Some(entry) => entry.cur.is_some(),
      None => self.loaded(block).is_some(),
    };
    let data = self.loaded(block).and_then(|b| self.loaded_page(b.page));
    for c in group {
      let Change::Stroke {
        id,
        from,
        mut to,
        anchor,
        ..
      } = c
      else {
        unreachable!("batches hold strokes only")
      };
      if !check && let Some(t) = &mut to {
        t.canonicalize();
      }
      let key = (block, id);
      let staged = batch.strokes.get(&key);
      let second = staged.is_some_and(|e| e.touches == 1 && e.base.is_none());
      let now = match staged {
        Some(entry) => entry.cur.as_ref(),
        None => self.base_stroke(batch, block, id),
      };
      if check && now != from.as_ref() {
        continue;
      }
      let cur_present = now.is_some();
      if !there && !check && from.is_none() {
        return Err(EditorError::NoSuchBlock(block));
      }
      if !cur_present && to.is_none() {
        continue;
      }
      // The block or stroke was deleted elsewhere.
      if !cur_present && to.is_some() && (!there || (from.is_some() && !check)) {
        continue;
      }
      let first = second.then(|| Box::new(self.base_stroke(batch, block, id).cloned()));
      let prev_owned = if let Some(entry) = batch.strokes.get_mut(&key) {
        if first.is_some() {
          entry.base = first;
        }
        entry.touches += 1;
        std::mem::replace(&mut entry.cur, to.clone())
      } else {
        let base = if check {
          from
        } else {
          self.base_stroke(batch, block, id).cloned()
        };
        batch.stroke_keys.push(key);
        batch.strokes.insert(
          key,
          StrokeEntry {
            base_present: base.is_some(),
            base: None,
            cur: to.clone(),
            touches: 1,
          },
        );
        base
      };
      match (prev_owned.is_some(), &to) {
        (true, None) => {
          *batch.stroke_delta.entry(block).or_default() -= 1;
          batch.push_stroke_remove(block, id)
        }
        (true, Some(t)) => batch.push_stroke_replace(block, t.clone()),
        (false, Some(t)) => {
          *batch.stroke_delta.entry(block).or_default() += 1;
          let had = |s| data.is_some_and(|p| p.had_stroke(block, s));
          batch.push_stroke_insert(block, None, t.clone(), anchor, had)
        }
        (false, None) => continue,
      }
      applied.push(Change::Stroke {
        block,
        id,
        from: prev_owned,
        to,
        anchor,
      });
    }
    Ok(())
  }

  /// A stroke that goes from one ink block to another. One that is not where it comes from any more, or whose new block
  /// is gone, stays as it is. `ready`: the two blocks of the move before if nothing else was staged since, and whether
  /// the second one is there.
  fn stage_move(
    &mut self,
    batch: &mut Batch,
    (mut from, mut to): (Spot, Spot),
    ready: &mut Option<(BlockId, BlockId, bool)>,
    check: bool,
    applied: &mut Vec<Change>,
  ) -> Result<(), EditorError> {
    let there = match *ready {
      Some((f, t, there)) if (f, t) == (from.block, to.block) => there,
      before => {
        for block in [from.block, to.block] {
          if before.is_none_or(|(f, t, _)| f != block && t != block) {
            self.load_block(block)?;
            self.ensure_stroke_index(block);
            batch.index_replaced(block);
          }
        }
        let there = match batch.blocks.get(&to.block) {
          Some(entry) => entry.cur.is_some(),
          None => self.loaded(to.block).is_some(),
        };
        *ready = Some((from.block, to.block, there));
        there
      }
    };
    let id = from.stroke.id;

    match self.virtual_stroke(batch, from.block, id) {
      Some(now) if there && (!check || *now == from.stroke) => {
        if !check {
          if *now != from.stroke {
            from.stroke = now.clone();
          }
          to.stroke.canonicalize();
        }
      }
      _ => return Ok(()),
    }
    let target = self.base_stroke(batch, to.block, id).is_some();
    self.set_stroke(batch, (from.block, id), true, None);
    self.set_stroke(batch, (to.block, id), target, Some(to.stroke.clone()));
    let had = |s| {
      let data = self.loaded(to.block).and_then(|b| self.loaded_page(b.page));
      data.is_some_and(|p| p.had_stroke(to.block, s))
    };
    batch.push_stroke_insert(to.block, Some(from.block), to.stroke.clone(), to.anchor, had);
    applied.push(Change::Move { from, to });
    Ok(())
  }

  /// Notes that a stroke is `to` from here on. `present`: whether it was there, for the first change of it in `batch`.
  fn set_stroke(&self, batch: &mut Batch, key: (BlockId, StrokeId), present: bool, to: Option<Stroke>) {
    // needed once the stroke changes again, which it mostly does not
    let base = match batch.strokes.get(&key) {
      Some(entry) if entry.base.is_none() => Some(Box::new(self.base_stroke(batch, key.0, key.1).cloned())),
      _ => None,
    };
    let change = isize::from(to.is_some());
    let was = match batch.strokes.entry(key) {
      Entry::Occupied(entry) => {
        let entry = entry.into_mut();
        batch.again = true;
        if base.is_some() {
          entry.base = base;
        }
        entry.touches += 1;
        std::mem::replace(&mut entry.cur, to).is_some()
      }
      Entry::Vacant(entry) => {
        batch.stroke_keys.push(key);
        entry.insert(StrokeEntry {
          base_present: present,
          base: None,
          cur: to,
          touches: 1,
        });
        present
      }
    };
    *batch.stroke_delta.entry(key.0).or_default() += change - isize::from(was);
  }

  /// Turns the pending operations into those of the log, in the same order.
  fn lower_batch(&mut self, batch: &mut Batch) -> Result<Lowered, EditorError> {
    let count = batch.pending_ops.len();
    let mut ops = Vec::with_capacity(count);
    let tracked = if batch.steps.len() > 1 { count } else { 0 };
    let mut starts = Vec::with_capacity(tracked);
    let mut ends: Vec<usize> = (0..tracked).collect();
    let mut doc_changed = false;
    let mut text_block = None;
    let mut moves = Moves::default();

    for (i, pending) in std::mem::take(&mut batch.pending_ops).into_iter().enumerate() {
      if tracked > 0 {
        starts.push(ops.len());
      }
      match pending {
        PendingOp::Redirect(target) => {
          if tracked > 0 {
            ends[i] = target;
          }
        }
        PendingOp::Title(page, name) => ops.push(self.title_op(page, name)),
        PendingOp::PutDocument(doc) => {
          ops.push(Op::PutDocument { document: doc });
          doc_changed = true;
        }
        PendingOp::RestoreBlock { id, page, made } => {
          ops.extend(made.map(Arc::unwrap_or_clone).map(|placed| Op::CreateBlock {
            page,
            pos: placed.pos,
            block: placed.block,
          }));
          ops.push(Op::RestoreBlock { id });
        }
        PendingOp::CreateBlock { id, page, placed } => {
          if self.text.as_ref().is_some_and(|tb| tb.block == id) {
            text_block = Some(Change::Block {
              id,
              page,
              from: None,
              to: Some(Arc::clone(&placed)),
            });
          }
          let placed = Arc::unwrap_or_clone(placed);
          ops.push(Op::CreateBlock {
            page,
            pos: placed.pos,
            block: placed.block,
          });
        }
        PendingOp::UpdateBlock {
          id, page, base, cur, ..
        } => {
          if base != cur {
            let (cb, tb) = (&base.block, &cur.block);
            let text = match (&cb.content, &tb.content, &mut self.source) {
              (BlockContent::Text(_), BlockContent::Text(new), Source::Store(store)) if cb.content != tb.content => {
                match self.text.as_ref().and_then(|t| t.base.as_ref()) {
                  Some(base) if self.writing_text => store.text_update_from(id, base, new)?,
                  _ => store.text_update(id, new)?.into_iter().collect(),
                }
              }
              _ => Vec::new(),
            };
            let moved = cb.position != tb.position;
            let op = Op::UpdateBlock {
              id,
              position: moved.then_some(tb.position),
              size: (cb.size != tb.size).then_some(tb.size),
              anchor: (cb.anchor != tb.anchor).then_some(tb.anchor),
              // where it lies goes with where it is: another device may have put it on top at another place
              pos: (moved || base.pos != cur.pos).then(|| cur.pos.clone()),
              content: (cb.content != tb.content && text.is_empty()).then(|| tb.content.clone()),
            };
            let only_text = matches!(
              &op,
              Op::UpdateBlock {
                position: None,
                size: None,
                anchor: None,
                pos: None,
                content: None,
                ..
              }
            );
            if self.text.as_ref().is_some_and(|tb| tb.block == id) {
              text_block = Some(Change::Block {
                id,
                page,
                from: Some(base),
                to: Some(cur),
              });
            }
            if text.is_empty() || !only_text {
              ops.push(op);
            }
            ops.extend(text);
          }
        }
        PendingOp::DeleteBlock { id, page } => {
          if self.text.as_ref().is_some_and(|tb| tb.block == id) {
            let from = batch.blocks.get(&id).and_then(|e| e.base.clone());
            text_block = Some(Change::Block {
              id,
              page,
              from,
              to: None,
            });
          }
          ops.push(Op::DeleteBlock { id });
        }
        strokes => match (strokes.into_stroke_op(), ops.last_mut()) {
          (Some(Op::MoveStrokes { from, mut to }), Some(Op::MoveStrokes { from: all, to: before }))
            if !batch.again || moves.takes(&to) =>
          {
            all.extend(from.into_iter().filter(|b| moves.from.insert(*b)));
            before.append(&mut to);
            if tracked > 0 {
              ends[i] = moves.at;
            }
          }
          (Some(op), _) => {
            if let Op::MoveStrokes { from, to } = &op {
              moves = Moves::new(i, from, if batch.again { to } else { &[] });
            }
            ops.push(op);
          }
          (None, _) => {}
        },
      }
    }
    // an update can be merged into a later one more than once
    for i in (0..tracked).rev() {
      ends[i] = ends[ends[i]];
    }
    Ok(Lowered {
      ops,
      starts,
      ends,
      doc_changed,
      text_block,
    })
  }

  /// Commits a single `run()` batch.
  fn commit_single(&mut self, mut batch: Batch, applied: &mut Vec<Change>) -> Result<(), EditorError> {
    if batch.is_empty() {
      return Ok(());
    }
    let Lowered {
      ops,
      doc_changed,
      text_block,
      ..
    } = self.lower_batch(&mut batch)?;
    let updates: Vec<Vec<u8>> = if self.writing_text {
      ops
        .iter()
        .filter_map(|op| match op {
          Op::TextUpdate { update, .. } => Some(update.clone()),
          _ => None,
        })
        .collect()
    } else {
      Vec::new()
    };
    // Release what is shared with the store so that it changes in place; the error path recovers it if needed.
    if self.writing_text
      && ops.len() == 1
      && let (Some(t), Source::Store(s)) = (&mut self.text, &self.source)
    {
      t.base.take_if(|b| s.same_text_base(t.block, b));
    }
    if let Err(e) = self.apply_ops(ops) {
      if self.writing_text
        && let Some(change) = text_block
      {
        let append = self.store().and_then(Store::failed_append);
        self.failed_text = Some(FailedText {
          change,
          updates,
          append,
        });
      } else if let Some(append) = self.store().and_then(Store::failed_append) {
        self.failed_edit = Some(super::Tried::new(std::mem::take(applied), append));
      }
      return Err(e);
    }

    // If writing read remote news that deleted a block we just edited, drop that block change from `applied`.
    applied.retain(|c| match c {
      Change::Block { id, to: Some(_), .. } | Change::Marks(Marks { id, .. }) => self.any_block(*id).is_some(),
      _ => true,
    });
    self.sync_text_block_changes(&batch.text_blocks(), std::slice::from_mut(applied));
    self.finish_commit_effects(&mut batch, doc_changed);
    Ok(())
  }

  /// Commits a history batch (`undo_many` / `redo_many`), moving every written step onto the opposite stack and
  /// restoring every unwritten step onto the source stack on total or partial append failure.
  fn commit_history_batch(&mut self, mut batch: Batch, undo: bool) -> Result<bool, EditorError> {
    let Lowered {
      ops,
      starts,
      ends,
      doc_changed,
      ..
    } = match self.lower_batch(&mut batch) {
      Ok(l) => l,
      Err(e) => {
        self.restore_staged_steps(undo, &mut batch);
        return Err(e);
      }
    };
    let (cuts, mut edits) = edits_of(&batch.steps, &batch.parts, &starts, &ends, ops.len());
    let (written, res) = self.apply_edits(ops, &cuts);
    let Err(e) = res else {
      let mut done: Vec<Vec<Change>> = batch.steps.drain(..).map(|s| s.applied).collect();
      self.sync_text_block_changes(&batch.text_blocks(), &mut done);
      self.finish_commit_effects(&mut batch, doc_changed);
      let changed = done.iter().any(|c| !c.is_empty());
      done.into_iter().for_each(|c| self.push_done_step(undo, c));
      return Ok(changed);
    };

    // A failure where the log moved on to its next segment: the steps before that are written.
    let steps = edits.drain(..written).next_back().unwrap_or(0);
    edits.iter_mut().for_each(|e| *e -= steps);
    let mut done: Vec<Vec<Change>> = batch.steps.drain(..steps).map(|s| s.applied).collect();
    self.keep_failed_steps(undo, &mut batch, edits);
    if steps > 0 {
      let texts: HashSet<BlockId> = done.iter().flatten().filter_map(text_block_of).collect();
      self.sync_text_block_changes(&texts.into_iter().collect::<Vec<_>>(), &mut done);
      done.into_iter().for_each(|c| self.push_done_step(undo, c));
      self.invalidate(true);
      self.bounds.clear();
      self.delta_reload();
      self.prune_selection();
      let _ = self.trim();
    }
    Err(e)
  }

  /// Puts the steps of a failed write back where they were. If some may have reached the log all the same,
  /// [`Editor::settle_failed_steps`] sorts that out.
  fn keep_failed_steps(&mut self, undo: bool, batch: &mut Batch, edits: Vec<usize>) {
    let Some(append) = self.store().and_then(Store::failed_append) else {
      return self.restore_staged_steps(undo, batch);
    };
    let mut steps = std::mem::take(&mut batch.steps);
    for step in steps.iter_mut().rev() {
      self.push_back_step(undo, std::mem::take(&mut step.original));
    }
    self.failed_steps = Some(Box::new(FailedSteps {
      undo,
      append,
      steps: steps.into_iter().map(|s| s.applied).collect(),
      edits,
      depth: if undo { self.undo.len() } else { self.redo.len() },
    }));
  }

  /// Once the log was read again after a failed undo or redo: the steps that reached it are done and move to the other
  /// stack, the others stay. Fails while nothing can tell which.
  pub(super) fn settle_failed_steps(&mut self) -> Result<(), EditorError> {
    self.look_at_tried()?;
    let (Some(failed), Some(store)) = (&self.failed_steps, self.store()) else {
      return Ok(());
    };
    if store.failed_append().is_some() {
      return Ok(());
    }
    let landed = store.arrived(&failed.append, failed.edits.len())?;
    let Some(mut failed) = self.failed_steps.take() else {
      return Ok(());
    };
    let done = failed
      .edits
      .get(..landed)
      .and_then(<[usize]>::last)
      .copied()
      .unwrap_or(0);
    let stack = if failed.undo { &mut self.undo } else { &mut self.redo };
    if stack.len() == failed.depth {
      stack.truncate(failed.depth - done);
      let done = failed.steps.drain(..done);
      done.for_each(|c| self.push_done_step(failed.undo, c));
    }
    Ok(())
  }

  /// The store merges text with what others typed: the last of `steps` that wrote one of the text blocks `ids` takes
  /// over what is there now, so that its undo finds what it expects.
  fn sync_text_block_changes(&self, ids: &[BlockId], steps: &mut [Vec<Change>]) {
    for &id in ids {
      if let Some(stored) = self.any_block(id) {
        steps
          .iter_mut()
          .rev()
          .any(|step| update_last_block_to(step, id, &stored));
      }
    }
  }

  /// Updates page cache, bounds, delta and spatial index once after a successful store write.
  fn finish_commit_effects(&mut self, batch: &mut Batch, doc_changed: bool) {
    self.delta.title_changed |= self.page.is_some_and(|p| batch.titles.contains_key(&p));
    let mut drop_cache = doc_changed;
    let mut drop_index = doc_changed;
    if doc_changed {
      self.delta_reload();
    }

    let open_page = self.page;
    let mut moved_blocks = Vec::new();
    let mut new_ink = Vec::new();
    // what the host was to be told of before, if it is asked often; `block_order` has each block once
    let many = batch.block_order.len() > 16;
    let told: Option<FastSet<BlockId>> = many.then(|| self.delta.changed_blocks.iter().copied().collect());
    for &id in &batch.block_order {
      let entry = &batch.blocks[&id];
      if !entry.touched || entry.base == entry.cur {
        continue;
      }
      if entry.only_marks {
        self.typed.highlighted(id);
      } else {
        self.bounds.remove(&id);
      }
      match &entry.cur {
        _ if entry.only_marks => {}
        Some(p) if entry.base.is_none() && matches!(p.block.content, BlockContent::Ink(_)) => new_ink.push(id),
        _ => drop_cache = true,
      }
      if Some(entry.page) == open_page {
        let known = match &told {
          Some(told) => told.contains(&id),
          None => self.delta.changed_blocks.contains(&id),
        };
        if !known {
          self.delta.changed_blocks.push(id);
        }
        let non_empty_ink = |p: &Option<Arc<Placed>>| {
          matches!(
            p,
            Some(p) if matches!(&p.block.content, BlockContent::Ink(ink) if !ink.strokes.is_empty())
          )
        };
        let moved = match (&entry.base, &entry.cur) {
          (Some(a), Some(b)) => a.block.position != b.block.position || a.block.anchor != b.block.anchor,
          _ => true,
        };
        if non_empty_ink(&entry.base)
          || non_empty_ink(&entry.cur)
          || (moved && matches!(&entry.base, Some(p) if matches!(p.block.content, BlockContent::Ink(_))))
          || (moved && matches!(&entry.cur, Some(p) if matches!(p.block.content, BlockContent::Ink(_))))
        {
          let deleted_now_empty = entry.cur.is_none()
            && !entry.content_replaced
            && matches!(
              &entry.base,
              Some(p) if matches!(&p.block.content, BlockContent::Ink(ink)
                if ink.strokes.len() as isize + batch.stroke_delta.get(&id).copied().unwrap_or(0) == 0)
            );
          let created_empty = entry.base.is_none()
            && matches!(
              &entry.cur,
              Some(p) if matches!(&p.block.content, BlockContent::Ink(ink) if ink.strokes.is_empty())
            );
          if !deleted_now_empty && !created_empty {
            drop_index = true;
          }
        } else if moved {
          let is_pdf =
            |p: &Option<Arc<Placed>>| matches!(p, Some(p) if matches!(p.block.content, BlockContent::PdfPage(_)));
          moved_blocks.push((id, is_pdf(&entry.base) || is_pdf(&entry.cur)));
        }
      }
    }
    if !drop_index && self.hits.is_some() {
      drop_index = open_page.is_some_and(|p| self.carry_ink(p, &moved_blocks));
    }

    drop_cache = drop_cache || !self.cache_new_ink(&new_ink);
    if drop_cache || drop_index {
      self.invalidate(drop_index);
    }

    // Emit net stroke deltas and update the hit index once per touched stroke on the open page.
    let mut origin_cache: FastMap<BlockId, Option<Point>> = FastMap::default();
    for key in std::mem::take(&mut batch.stroke_keys) {
      let (block, id) = key;
      let Some(entry) = batch.strokes.remove(&key) else {
        continue;
      };
      if let Some(hits) = &mut self.hits {
        hits.reordered(block);
      }
      if let Some(base) = &entry.base
        && **base == entry.cur
      {
        continue;
      }
      // Only a block that actually exists in the store on the open page can produce live strokes.
      let origin = *origin_cache.entry(block).or_insert_with(|| {
        let on_open = self.loaded(block).map(|b| b.page) == open_page;
        if on_open { self.origin(block).ok() } else { None }
      });
      if let Some(origin) = origin {
        if entry.base_present {
          self.delta_remove_stroke(block, id);
        }
        if let Some(hits) = &mut self.hits {
          match &entry.cur {
            Some(t) => hits.insert((block, id), t, origin),
            None => hits.remove((block, id)),
          }
        }
        if let Some(t) = entry.cur {
          self.delta_add_stroke(block, origin, t);
        }
      } else if entry.base_present && entry.cur.is_none() {
        // The stroke was removed from an ink block that was also deleted in this batch: remove from index and canvas
        // delta immediately so strokes vanish before the async page prepare finishes.
        if batch
          .blocks
          .get(&block)
          .is_some_and(|e| e.base.is_some() && Some(e.page) == open_page)
        {
          self.delta_remove_stroke(block, id);
        }
        if let Some(hits) = &mut self.hits {
          hits.remove((block, id));
        }
      }
    }
  }

  /// Whether ink on `page` lies where it does because of one of `moved` (and whether that is a PDF page), which may be
  /// gone.
  pub(super) fn carry_ink(&self, page: PageId, moved: &[(BlockId, bool)]) -> bool {
    let Some(data) = self.loaded_page(page).filter(|_| !moved.is_empty()) else {
      return false;
    };
    let anchored = data.blocks.values().filter(|b| b.block.anchor.is_some());
    let mut ink = anchored.filter(|b| matches!(b.block.content, BlockContent::Ink(_)));
    ink.any(|b| {
      let mut on = b.block.anchor;
      for _ in 0..=32 {
        match on {
          Some(Anchor::Block { block }) if moved.iter().any(|m| m.0 == block) => return true,
          Some(Anchor::Block { block }) => on = data.blocks.get(&block).and_then(|b| b.block.anchor),
          // whichever block shows it: a change of PDF pages takes the whole page anyway
          Some(Anchor::PdfPage { .. }) => return moved.iter().any(|m| m.1),
          None => return false,
        }
      }
      true
    })
  }
}

/// Selected strokes that went to another block stay selected.
pub(super) fn follow<'a>(selection: &mut [Item], changes: impl Iterator<Item = &'a Change>) {
  if selection.is_empty() {
    return;
  }
  let mut at: Option<FastMap<StrokeId, usize>> = None;
  let mut last = 0usize;
  for c in changes {
    let Change::Move { from, to } = c else { continue };
    // mostly the changes come in the order of the selection, or backwards
    let near = [last + 1, last.saturating_sub(1), last];
    let same = |i: &usize| selection.get(*i) == Some(&Item::Stroke(from.block, from.stroke.id));
    if let Some(i) = near.into_iter().find(same) {
      selection[i] = Item::Stroke(to.block, from.stroke.id);
      last = i;
      continue;
    }
    let at = at.get_or_insert_with(|| {
      let strokes = selection.iter().enumerate();
      let strokes = strokes.filter_map(|(i, item)| match item {
        Item::Stroke(_, id) => Some((*id, i)),
        Item::Block(_) => None,
      });
      strokes.collect()
    });
    if let Some(i) = at.get(&from.stroke.id)
      && let Some(Item::Stroke(block, _)) = selection.get_mut(*i)
      && *block == from.block
    {
      *block = to.block;
      last = *i;
    }
  }
}

fn text_block_of(c: &Change) -> Option<BlockId> {
  match c {
    Change::Block { id, to: Some(p), .. } if matches!(p.block.content, BlockContent::Text(_)) => Some(*id),
    _ => None,
  }
}

fn update_last_block_to(changes: &mut [Change], id: BlockId, stored: &BlockState) -> bool {
  for c in changes.iter_mut().rev() {
    match c {
      Change::Block {
        id: bid, to: Some(to), ..
      } if *bid == id => {
        if to.pos != stored.pos || to.block != stored.block {
          *to = Arc::new(Placed {
            pos: stored.pos.clone(),
            block: stored.block.clone(),
          });
        }
        return true;
      }
      // what is there now is from this one, which needs not be told
      c if c.marks().is_some_and(|m| m.id == id) => return true,
      _ => {}
    }
  }
  false
}
