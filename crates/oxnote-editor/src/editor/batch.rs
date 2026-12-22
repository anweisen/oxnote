//! Coalesced single-step and multi-step execution for edits, undo and redo.
//!
//! Collects store operations across a step (or a multi-step undo/redo burst) in global order into one
//! `Store::apply_counting` call, merges adjacent compatible mutations, budgets bursts including estimated commit cost,
//! recovers cleanly from total or partial (segment-roll) append failures, and preserves `StrokeIndex` for non-ink
//! edits.

use std::collections::{HashMap, HashSet};

use oxnote_core::{Anchor, BlockContent, BlockId, DocumentId, PageId, PdfDocument, Point, Stroke, StrokeId};
use oxnote_store::{Op, Storage};

use super::{Editor, EditorError, FailedText, Source};
use crate::change::{Change, Placed, into_inverse_group};

/// Outcome of a multi-step undo/redo batch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UndoBatch {
  /// Number of history steps popped and processed.
  pub steps: usize,
  /// Whether any step modified the notebook state.
  pub changed: bool,
  /// True when more steps were requested and available on the history stack, but the frame budget stopped early.
  pub stopped_by_budget: bool,
}

enum PendingOp {
  /// Superseded by a later coalesced `UpdateBlock` at the target `pending_ops` index.
  Redirect(usize),
  PutDocument(PdfDocument),
  CreateBlock {
    id: BlockId,
    page: PageId,
    placed: Placed,
  },
  UpdateBlock {
    id: BlockId,
    page: PageId,
    base: Placed,
    cur: Placed,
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
    index: HashMap<StrokeId, usize>,
  },
  InsertStrokes {
    block: BlockId,
    strokes: Vec<Stroke>,
    after: Option<StrokeId>,
    /// True while same-anchor strokes are pushed in reverse order; reversed once on emit for O(K) total work.
    reversed: bool,
  },
}

struct BlockVirtual {
  page: PageId,
  base: Option<Placed>,
  cur: Option<Placed>,
  /// True if `CreateBlock`, `UpdateBlock`, or `DeleteBlock` was staged for this block.
  touched: bool,
  /// True if `cur`'s content was created or replaced wholesale (not just metadata).
  content_replaced: bool,
}

struct DocVirtual {
  cur: Option<PdfDocument>,
}

struct StrokeEntry {
  base_present: bool,
  /// Only populated when a stroke is touched more than once in the same batch (to detect round-trip no-ops).
  base: Option<Option<Stroke>>,
  cur: Option<Stroke>,
  touches: u32,
}

struct StagedStep {
  original: Vec<Change>,
  /// Each applied change paired with the index in `Batch::pending_ops` that carries its store operation.
  applied: Vec<(Change, usize)>,
}

#[derive(Default)]
struct Batch {
  pending_ops: Vec<PendingOp>,
  docs: HashMap<DocumentId, DocVirtual>,
  /// Index of the first `PendingOp::PutDocument` per document in `pending_ops` (safe to update in place).
  doc_op_idx: HashMap<DocumentId, usize>,
  /// Index of the live `PendingOp::CreateBlock` or `PendingOp::UpdateBlock` per block in `pending_ops`.
  block_op_idx: HashMap<BlockId, usize>,
  blocks: HashMap<BlockId, BlockVirtual>,
  block_order: Vec<BlockId>,
  deleted_blocks: HashSet<BlockId>,
  stroke_ops_blocks: HashSet<BlockId>,
  strokes: HashMap<(BlockId, StrokeId), StrokeEntry>,
  stroke_keys: Vec<(BlockId, StrokeId)>,
  /// Net stroke count delta per block since the store (or since last wholesale ink content replacement).
  stroke_delta: HashMap<BlockId, isize>,
  remap: HashMap<BlockId, BlockId>,
  /// Remaps tagged with the `pending_ops` index of the `CreateBlock` that created them.
  remap_ops: Vec<(BlockId, BlockId, usize)>,
  /// Steps staged into this batch, in execution order.
  steps: Vec<StagedStep>,
  /// Estimated commit cost (serialize + append + store apply + hit index) in microseconds.
  est_commit_us: u64,
}

impl Batch {
  fn is_empty(&self) -> bool {
    self.pending_ops.is_empty()
  }

  fn push_doc(&mut self, doc: PdfDocument) -> usize {
    if let Some(&idx) = self.doc_op_idx.get(&doc.id)
      && let Some(PendingOp::PutDocument(prev)) = self.pending_ops.get_mut(idx)
    {
      *prev = doc;
      return idx;
    }
    self.est_commit_us += 40;
    let idx = self.pending_ops.len();
    self.doc_op_idx.insert(doc.id, idx);
    self.pending_ops.push(PendingOp::PutDocument(doc));
    idx
  }

  fn push_create_block(&mut self, id: BlockId, page: PageId, placed: Placed) -> usize {
    self.est_commit_us += block_cost_us(&placed.block.content);
    let idx = self.pending_ops.len();
    self.block_op_idx.insert(id, idx);
    self.pending_ops.push(PendingOp::CreateBlock { id, page, placed });
    idx
  }

  fn push_update_block(&mut self, id: BlockId, page: PageId, base: Placed, cur: Placed) -> usize {
    if let Some(&prev_idx) = self.block_op_idx.get(&id) {
      let len = self.pending_ops.len();
      match self.pending_ops.get_mut(prev_idx) {
        Some(PendingOp::CreateBlock { placed, .. }) => {
          *placed = cur;
          self.est_commit_us += 5;
          return prev_idx;
        }
        Some(PendingOp::UpdateBlock {
          base: old_base,
          cur: old_cur,
          ..
        }) if (old_base.block.content == old_cur.block.content) == (base.block.content == cur.block.content) => {
          if prev_idx + 1 == len {
            *old_cur = cur;
            self.est_commit_us += 5;
            return prev_idx;
          }
          let orig_base = old_base.clone();
          let new_idx = len;
          self.pending_ops[prev_idx] = PendingOp::Redirect(new_idx);
          self.block_op_idx.insert(id, new_idx);
          self.est_commit_us += 5;
          self.pending_ops.push(PendingOp::UpdateBlock {
            id,
            page,
            base: orig_base,
            cur,
          });
          return new_idx;
        }
        _ => {}
      }
    }
    let same_content = base.block.content == cur.block.content;
    self.est_commit_us += if same_content {
      15
    } else {
      block_cost_us(&cur.block.content)
    };
    let idx = self.pending_ops.len();
    self.block_op_idx.insert(id, idx);
    self.pending_ops.push(PendingOp::UpdateBlock { id, page, base, cur });
    idx
  }

  fn push_delete_block(&mut self, id: BlockId, page: PageId) -> usize {
    self.block_op_idx.remove(&id);
    self.est_commit_us += 15;
    let idx = self.pending_ops.len();
    self.pending_ops.push(PendingOp::DeleteBlock { id, page });
    idx
  }

  fn push_stroke_remove(&mut self, block: BlockId, id: StrokeId) -> usize {
    self.stroke_ops_blocks.insert(block);
    self.est_commit_us += 3;
    if let Some(PendingOp::RemoveStrokes { block: pb, ids }) = self.pending_ops.last_mut()
      && *pb == block
    {
      ids.push(id);
      return self.pending_ops.len() - 1;
    }
    let idx = self.pending_ops.len();
    self.pending_ops.push(PendingOp::RemoveStrokes { block, ids: vec![id] });
    idx
  }

  fn push_stroke_replace(&mut self, block: BlockId, t: Stroke) -> usize {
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
      return self.pending_ops.len() - 1;
    }
    self.est_commit_us += cost;
    let mut index = HashMap::new();
    index.insert(t.id, 0);
    let idx = self.pending_ops.len();
    self.pending_ops.push(PendingOp::ReplaceStrokes {
      block,
      strokes: vec![t],
      index,
    });
    idx
  }

  fn push_stroke_insert(&mut self, block: BlockId, t: Stroke, anchor: Option<StrokeId>) -> usize {
    self.stroke_ops_blocks.insert(block);
    self.est_commit_us += stroke_payload_us(&t);
    if let Some(PendingOp::InsertStrokes {
      block: pb,
      strokes,
      after,
      reversed,
    }) = self.pending_ops.last_mut()
      && *pb == block
    {
      if *after == anchor && (*reversed || strokes.len() == 1) {
        *reversed = true;
        strokes.push(t);
        return self.pending_ops.len() - 1;
      }
      if !*reversed && strokes.last().map(|s| s.id) == anchor {
        strokes.push(t);
        return self.pending_ops.len() - 1;
      }
    }
    let idx = self.pending_ops.len();
    self.pending_ops.push(PendingOp::InsertStrokes {
      block,
      strokes: vec![t],
      after: anchor,
      reversed: false,
    });
    idx
  }

  fn ensure_block_virtual(&mut self, id: BlockId, page: PageId, cur: Option<Placed>) -> &mut BlockVirtual {
    self.blocks.entry(id).or_insert_with(|| {
      self.block_order.push(id);
      BlockVirtual {
        page,
        base: cur.clone(),
        cur,
        touched: false,
        content_replaced: false,
      }
    })
  }
}

fn stroke_payload_us(s: &Stroke) -> u64 {
  // Calibrated on 20k-stroke page (release): ~2000 strokes x 40 pts ~= 18-23 ms (5 us/stroke + 0.16 us/pt).
  5 + (s.points.len() as u64) / 6
}

fn block_cost_us(content: &BlockContent) -> u64 {
  match content {
    BlockContent::Ink(ink) => 15 + ink.strokes.iter().map(stroke_payload_us).sum::<u64>(),
    BlockContent::Text(_) => 40,
    _ => 20,
  }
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
    Change::Block {
      from: Some(p),
      to: Some(t),
      ..
    } if p.block.content == t.block.content => 15,
    Change::Block { from: Some(p), .. } => block_cost_us(&p.block.content),
    Change::Block { from: None, .. } => 15,
    Change::Document { from: Some(_), .. } => 40,
    Change::Document { from: None, .. } => 0,
    Change::Swap(v) => estimate_inverse_group_us(v, cap_us),
  }
}

fn is_empty_ink_delete(from: &Option<Placed>, to: &Option<Placed>) -> bool {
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
    self.selection_rect = None;
    let reads = self.reads;
    if !self.writing_text {
      self.look()?;
    }
    let mut batch = Batch::default();
    let mut applied_tagged = Vec::new();
    self.stage_step(
      &mut batch,
      changes,
      check,
      &mut applied_tagged,
      None,
      (!check).then_some(reads),
    )?;
    let mut applied: Vec<Change> = applied_tagged.into_iter().map(|(c, _)| c).collect();
    self.commit_single(batch, &mut applied)?;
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
    self.text_blur()?;
    self.pointer_cancel()?;
    self.forget_palm();
    self.look()?;

    let stack_len = match undo {
      true => self.undo.len(),
      false => self.redo.len(),
    };
    let to_take = max_steps.min(stack_len);
    if to_take == 0 {
      return Ok(UndoBatch::default());
    }

    self.selection_rect = None;
    let mut batch = Batch::default();
    let mut steps_done = 0usize;
    let mut any_changed = false;
    let mut stopped_by_budget = false;

    while steps_done < to_take {
      // Before staging step >= 1, check whether staging + committing the next step fits in the remaining frame budget.
      if steps_done > 0 {
        let rem = remaining_budget_us();
        if rem == 0 {
          stopped_by_budget = true;
          break;
        }
        if rem < u64::MAX {
          let next_group = match undo {
            true => self.undo.last(),
            false => self.redo.last(),
          };
          let next_est = next_group.map_or(0, |g| estimate_inverse_group_us(g, rem));
          if batch.est_commit_us.saturating_add(next_est) > rem {
            stopped_by_budget = true;
            break;
          }
        }
      }

      // If the next step has a cross-kind dependency with `batch`, flush completed steps cleanly at the step boundary.
      if !batch.is_empty() {
        let next_conflicts = match undo {
          true => self.undo.last(),
          false => self.redo.last(),
        }
        .is_some_and(|g| step_conflicts_with_batch(&batch, g));
        if next_conflicts {
          let prev = std::mem::take(&mut batch);
          any_changed |= self.commit_history_batch(prev, undo)?;
          // Re-check budget after committing the chunk so we don't overrun the frame.
          let rem = remaining_budget_us();
          if rem == 0 {
            stopped_by_budget = true;
            break;
          }
          if rem < u64::MAX {
            let next_group = match undo {
              true => self.undo.last(),
              false => self.redo.last(),
            };
            let next_est = next_group.map_or(0, |g| estimate_inverse_group_us(g, rem));
            if next_est > rem {
              stopped_by_budget = true;
              break;
            }
          }
        }
      }

      let Some(group) = (match undo {
        true => self.undo.pop(),
        false => self.redo.pop(),
      }) else {
        break;
      };
      let original = group.clone();
      let inv = into_inverse_group(group);
      let mut applied = Vec::new();
      if let Err(e) = self.stage_step(&mut batch, inv, true, &mut applied, Some(undo), None) {
        // Restore this step and any earlier uncommitted steps back onto the source stack.
        self.push_back_step(undo, original);
        self.restore_staged_steps(undo, &mut batch);
        return Err(e);
      }
      steps_done += 1;
      if !applied.is_empty() {
        any_changed = true;
      }
      batch.steps.push(StagedStep { original, applied });
    }

    if !batch.steps.is_empty() {
      any_changed |= self.commit_history_batch(batch, undo)?;
    }
    self.prune_selection();
    self.trim()?;
    Ok(UndoBatch {
      steps: steps_done,
      changed: any_changed,
      stopped_by_budget,
    })
  }

  fn push_back_step(&mut self, undo: bool, step: Vec<Change>) {
    match undo {
      true => self.undo.push(step),
      false => self.redo.push(step),
    }
  }

  fn push_done_step(&mut self, undo: bool, step: Vec<Change>) {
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
    applied: &mut Vec<(Change, usize)>,
    history_undo: Option<bool>,
    reads_before: Option<usize>,
  ) -> Result<(), EditorError> {
    let mut iter = changes.into_iter().peekable();
    while let Some(mut c) = iter.next() {
      if !batch.remap.is_empty() {
        c.remap(&batch.remap);
      }
      match c {
        Change::Block { id, page, from, mut to } => {
          if !check && reads_before.is_some_and(|r| self.reads != r) && !self.keep_news(id, &from, &mut to)? {
            continue;
          }
          self.stage_block(batch, id, page, from, to, check, applied, history_undo)?;
        }
        Change::Document { id, from, to } => {
          self.stage_document(batch, id, from, to, check, applied);
        }
        Change::Swap(mut swap_changes) => {
          let Some(Change::Stroke { block, .. }) = swap_changes.first() else {
            continue;
          };
          let block = *block;
          if !batch.remap.is_empty() {
            swap_changes.iter_mut().for_each(|sc| sc.remap(&batch.remap));
          }
          self.maybe_flush_for_stroke(batch, block, history_undo)?;
          self.load_block(block)?;
          self.ensure_stroke_index(block);
          let swap_changes = if check {
            self.swap_in_batch(batch, swap_changes)
          } else {
            swap_changes
          };
          let start = applied.len();
          self.stage_strokes(batch, block, swap_changes, check, applied)?;
          let done_tagged = applied.split_off(start);
          if !done_tagged.is_empty() {
            let max_op = done_tagged.iter().map(|(_, p)| *p).max().unwrap_or(0);
            let done: Vec<Change> = done_tagged.into_iter().map(|(ch, _)| ch).collect();
            applied.push((Change::Swap(done), max_op));
          }
        }
        Change::Stroke { block, .. } => {
          self.maybe_flush_for_stroke(batch, block, history_undo)?;
          let mut group = vec![c];
          while let Some(next) = iter.peek() {
            let same = match next {
              Change::Stroke { block: b, .. } => {
                let mapped = batch.remap.get(b).copied().unwrap_or(*b);
                mapped == block
              }
              _ => false,
            };
            if same {
              let mut next = iter.next().expect("peeked");
              if !batch.remap.is_empty() {
                next.remap(&batch.remap);
              }
              group.push(next);
            } else {
              break;
            }
          }
          self.stage_strokes(batch, block, group, check, applied)?;
        }
      }
    }
    Ok(())
  }

  /// If `block` was created/replaced with non-empty ink content in `batch`, flush `batch` before staging stroke ops
  /// on it so `stroke_of` sees the exact block contents. Creating an empty ink layer needs no flush.
  fn maybe_flush_for_stroke(
    &mut self,
    batch: &mut Batch,
    block: BlockId,
    history_undo: Option<bool>,
  ) -> Result<(), EditorError> {
    let needs_flush = batch.blocks.get(&block).is_some_and(|entry| {
      entry.content_replaced
        && match &entry.cur {
          Some(p) => match &p.block.content {
            BlockContent::Ink(ink) => !ink.strokes.is_empty(),
            _ => true,
          },
          None => true,
        }
    });
    if needs_flush {
      self.flush_mid_batch(batch, history_undo)?;
    }
    Ok(())
  }

  /// Flushes accumulated ops in `batch` to the store mid-step, preserving `batch.remap`.
  fn flush_mid_batch(&mut self, batch: &mut Batch, history_undo: Option<bool>) -> Result<(), EditorError> {
    if batch.is_empty() {
      return Ok(());
    }
    let remap = batch.remap.clone();
    let drained = std::mem::take(batch);
    match history_undo {
      Some(undo) => {
        self.commit_history_batch(drained, undo)?;
      }
      None => {
        let mut dummy = Vec::new();
        self.commit_single(drained, &mut dummy)?;
      }
    }
    batch.remap = remap;
    Ok(())
  }

  fn stage_document(
    &self,
    batch: &mut Batch,
    id: DocumentId,
    from: Option<PdfDocument>,
    to: Option<PdfDocument>,
    check: bool,
    applied: &mut Vec<(Change, usize)>,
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
    let p_idx = batch.push_doc(to.clone());
    batch.docs.insert(id, DocVirtual { cur: Some(to.clone()) });
    applied.push((
      Change::Document {
        id,
        from: cur,
        to: Some(to),
      },
      p_idx,
    ));
  }

  #[allow(clippy::too_many_arguments)]
  fn stage_block(
    &mut self,
    batch: &mut Batch,
    id: BlockId,
    page: PageId,
    from: Option<Placed>,
    to: Option<Placed>,
    check: bool,
    applied: &mut Vec<(Change, usize)>,
    history_undo: Option<bool>,
  ) -> Result<(), EditorError> {
    self.load_block(id)?;
    self.load_page(page)?;

    // Fast path: deleting an ink layer after removing all its strokes in the same burst (e.g. undoing back to 0).
    if batch.stroke_ops_blocks.contains(&id) {
      if is_empty_ink_delete(&from, &to) {
        let from_p = from.as_ref().expect("checked");
        // Compare against pending block metadata in `batch.blocks` first, falling back to the store.
        let matches_now = match batch.blocks.get(&id) {
          Some(entry) => match &entry.cur {
            Some(cur) => {
              let base_strokes = if entry.content_replaced {
                match &cur.block.content {
                  BlockContent::Ink(ink) => ink.strokes.len() as isize,
                  _ => -1,
                }
              } else {
                match self.loaded(id).map(|b| &b.block.content) {
                  Some(BlockContent::Ink(ink)) => ink.strokes.len() as isize,
                  _ => -1,
                }
              };
              let live = base_strokes + batch.stroke_delta.get(&id).copied().unwrap_or(0);
              live == 0
                && cur.pos == from_p.pos
                && cur.block.position == from_p.block.position
                && cur.block.size == from_p.block.size
                && cur.block.anchor == from_p.block.anchor
            }
            None => false,
          },
          None => match self.loaded(id) {
            Some(b) => {
              let base_strokes = match &b.block.content {
                BlockContent::Ink(ink) => ink.strokes.len() as isize,
                _ => -1,
              };
              let live = base_strokes + batch.stroke_delta.get(&id).copied().unwrap_or(0);
              live == 0
                && b.pos == from_p.pos
                && b.block.position == from_p.block.position
                && b.block.size == from_p.block.size
                && b.block.anchor == from_p.block.anchor
            }
            None => false,
          },
        };
        if !check || matches_now {
          let cur_store = self.placed(id);
          let entry = batch.ensure_block_virtual(id, page, cur_store);
          entry.cur = None;
          entry.touched = true;
          batch.deleted_blocks.insert(id);
          let p_idx = batch.push_delete_block(id, page);
          applied.push((
            Change::Block {
              id,
              page,
              from,
              to: None,
            },
            p_idx,
          ));
        }
        return Ok(());
      }
      // Any other whole-block op on a block with pending stroke ops: flush first for exact state.
      self.flush_mid_batch(batch, history_undo)?;
    }

    let cur = match batch.blocks.get(&id) {
      Some(entry) => entry.cur.clone(),
      None => self.placed(id),
    };
    if check && cur != from {
      return Ok(());
    }
    match (cur, to) {
      (None, None) => Ok(()),
      (Some(prev), None) => {
        let entry = batch.ensure_block_virtual(id, page, Some(prev.clone()));
        entry.cur = None;
        entry.touched = true;
        batch.deleted_blocks.insert(id);
        let p_idx = batch.push_delete_block(id, page);
        applied.push((
          Change::Block {
            id,
            page,
            from: Some(prev),
            to: None,
          },
          p_idx,
        ));
        Ok(())
      }
      (None, Some(mut t)) => {
        let deleted = self.meta().deleted.contains(&id.0) || batch.deleted_blocks.contains(&id);
        let new = if deleted { BlockId::new() } else { id };
        t.block.id = new;
        t.block.content.canonicalize_ink();
        let entry = batch.ensure_block_virtual(new, page, None);
        entry.cur = Some(t.clone());
        entry.touched = true;
        entry.content_replaced = true;
        batch.stroke_delta.remove(&new);
        let p_idx = batch.push_create_block(new, page, t.clone());
        if new != id {
          batch.remap.insert(id, new);
          batch.remap_ops.push((id, new, p_idx));
        }
        applied.push((
          Change::Block {
            id: new,
            page,
            from: None,
            to: Some(t),
          },
          p_idx,
        ));
        Ok(())
      }
      (Some(prev), Some(mut t)) => {
        t.block.id = id;
        t.block.content.canonicalize_ink();
        let content_changed = prev.block.content != t.block.content;
        let entry = batch.ensure_block_virtual(id, page, Some(prev.clone()));
        entry.cur = Some(t.clone());
        entry.touched = true;
        if content_changed {
          entry.content_replaced = true;
          batch.stroke_delta.remove(&id);
        }
        let p_idx = batch.push_update_block(id, page, prev.clone(), t.clone());
        applied.push((
          Change::Block {
            id,
            page,
            from: Some(prev),
            to: Some(t),
          },
          p_idx,
        ));
        Ok(())
      }
    }
  }

  fn virtual_stroke<'a>(&'a self, batch: &'a Batch, block: BlockId, id: StrokeId) -> Option<&'a Stroke> {
    if let Some(entry) = batch.strokes.get(&(block, id)) {
      return entry.cur.as_ref();
    }
    self.stroke_of(block, id).map(|(_, s)| s)
  }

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
    applied: &mut Vec<(Change, usize)>,
  ) -> Result<(), EditorError> {
    self.load_block(block)?;
    self.ensure_stroke_index(block);
    let there = match batch.blocks.get(&block) {
      Some(entry) => entry.cur.is_some(),
      None => self.loaded(block).is_some(),
    };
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
      let cur_matches = if check {
        match batch.strokes.get(&key) {
          Some(entry) => entry.cur == from,
          None => self.stroke_of(block, id).map(|(_, s)| s) == from.as_ref(),
        }
      } else {
        true
      };
      if !cur_matches {
        continue;
      }
      if !there && !check && from.is_none() {
        return Err(EditorError::NoSuchBlock(block));
      }
      let cur_present = match batch.strokes.get(&key) {
        Some(entry) => entry.cur.is_some(),
        None => self.stroke_of(block, id).is_some(),
      };
      if !cur_present && to.is_none() {
        continue;
      }
      // The block or stroke was deleted elsewhere.
      if !cur_present && to.is_some() && (!there || (from.is_some() && !check)) {
        continue;
      }
      let prev_owned = if let Some(entry) = batch.strokes.get_mut(&key) {
        if entry.touches == 1 && entry.base.is_none() {
          entry.base = Some(self.stroke_of(block, id).map(|(_, s)| s.clone()));
        }
        entry.touches += 1;
        std::mem::replace(&mut entry.cur, to.clone())
      } else {
        let base = if check {
          from
        } else {
          self.stroke_of(block, id).map(|(_, s)| s.clone())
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
      let p_idx = match (prev_owned.is_some(), &to) {
        (true, None) => {
          *batch.stroke_delta.entry(block).or_default() -= 1;
          batch.push_stroke_remove(block, id)
        }
        (true, Some(t)) => batch.push_stroke_replace(block, t.clone()),
        (false, Some(t)) => {
          *batch.stroke_delta.entry(block).or_default() += 1;
          batch.push_stroke_insert(block, t.clone(), anchor)
        }
        (false, None) => continue,
      };
      applied.push((
        Change::Stroke {
          block,
          id,
          from: prev_owned,
          to,
          anchor,
        },
        p_idx,
      ));
    }
    Ok(())
  }

  /// Emits `ops` in global order and returns `(ops, op_ranges, doc_changed, text_block_check)` where
  /// `op_ranges[p_idx] = (start, end)` is the slice of `ops` emitted for `pending_ops[p_idx]`.
  #[allow(clippy::type_complexity)]
  fn lower_batch(
    &mut self,
    batch: &mut Batch,
  ) -> Result<
    (
      Vec<Op>,
      Vec<(usize, usize)>,
      bool,
      Option<(BlockId, PageId, Option<Placed>, Option<Placed>)>,
    ),
    EditorError,
  > {
    let mut ops = Vec::with_capacity(batch.pending_ops.len());
    let mut op_ranges = Vec::with_capacity(batch.pending_ops.len());
    let mut redirects: Vec<Option<usize>> = Vec::with_capacity(batch.pending_ops.len());
    let mut doc_changed = false;
    let mut text_block_check = None;

    for pending in std::mem::take(&mut batch.pending_ops) {
      let start = ops.len();
      let mut redir = None;
      match pending {
        PendingOp::Redirect(target) => {
          redir = Some(target);
        }
        PendingOp::PutDocument(doc) => {
          ops.push(Op::PutDocument { document: doc });
          doc_changed = true;
        }
        PendingOp::CreateBlock { id, page, placed } => {
          if self.text.as_ref().is_some_and(|tb| tb.block == id) {
            text_block_check = Some((id, page, None, Some(placed.clone())));
          }
          ops.push(Op::CreateBlock {
            page,
            pos: placed.pos,
            block: placed.block,
          });
        }
        PendingOp::UpdateBlock { id, page, base, cur } => {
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
            let op = Op::UpdateBlock {
              id,
              position: (cb.position != tb.position).then_some(tb.position),
              size: (cb.size != tb.size).then_some(tb.size),
              anchor: (cb.anchor != tb.anchor).then_some(tb.anchor),
              pos: (base.pos != cur.pos).then(|| cur.pos.clone()),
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
              text_block_check = Some((id, page, Some(base), Some(cur)));
            }
            if text.is_empty() || !only_text {
              ops.push(op);
            }
            ops.extend(text);
          }
        }
        PendingOp::DeleteBlock { id, page } => {
          if self.text.as_ref().is_some_and(|tb| tb.block == id) {
            let base = batch.blocks.get(&id).and_then(|e| e.base.clone());
            text_block_check = Some((id, page, base, None));
          }
          ops.push(Op::DeleteBlock { id });
        }
        PendingOp::RemoveStrokes { block, ids } if !ids.is_empty() => {
          ops.push(Op::RemoveStrokes { block, ids });
        }
        PendingOp::ReplaceStrokes { strokes, block, .. } if !strokes.is_empty() => {
          ops.push(Op::AddStrokes {
            block,
            strokes,
            after: None,
            revive: false,
          });
        }
        PendingOp::InsertStrokes {
          block,
          mut strokes,
          after,
          reversed,
        } if !strokes.is_empty() => {
          if reversed {
            strokes.reverse();
          }
          ops.push(Op::AddStrokes {
            block,
            strokes,
            after: Some(after),
            revive: true,
          });
        }
        _ => {}
      }
      op_ranges.push((start, ops.len()));
      redirects.push(redir);
    }

    // Resolve any redirected UpdateBlock slots so their op range matches the emitted op.
    for i in (0..op_ranges.len()).rev() {
      if let Some(target) = redirects[i] {
        op_ranges[i] = op_ranges[target];
      }
    }

    Ok((ops, op_ranges, doc_changed, text_block_check))
  }

  /// Commits a single `run()` batch.
  fn commit_single(&mut self, mut batch: Batch, applied: &mut Vec<Change>) -> Result<(), EditorError> {
    if batch.is_empty() {
      return Ok(());
    }
    let (ops, _, doc_changed, text_block_check) = self.lower_batch(&mut batch)?;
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
    // Release our Arc to the store's TextDoc so apply mutates it in place; the error path recovers it if needed.
    if self.writing_text
      && ops.len() == 1
      && let Some((id, _, Some(cur), _)) = &text_block_check
      && self.text.as_ref().is_some_and(|t| {
        t.base.as_ref().is_some_and(|b| match &cur.block.content {
          BlockContent::Text(now) => b.content == *now && self.store().is_some_and(|s| s.same_text_base(*id, b)),
          _ => false,
        })
      })
      && let Some(t) = &mut self.text
    {
      t.base = None;
    }
    let (written, res) = self.apply_ops_counting(ops);
    if let Err(e) = res {
      if self.writing_text
        && let Some((id, page, from, to)) = text_block_check
      {
        self.failed_text = Some(FailedText {
          change: Change::Block { id, page, from, to },
          updates,
        });
      }
      if written > 0 {
        // Partial segment-roll write: reload page/canvas/index from the store so nothing drifts.
        self.invalidate(true);
        self.bounds.clear();
        self.delta_reload();
      }
      return Err(e);
    }

    // If writing read remote news that deleted a block we just edited, drop that block change from `applied`.
    applied.retain(|c| match c {
      Change::Block { id, to: Some(_), .. } => self.placed(*id).is_some(),
      _ => true,
    });
    self.sync_text_block_changes(&batch, Some(applied), &mut []);
    self.finish_commit_effects(&mut batch, doc_changed);
    Ok(())
  }

  /// Commits a history batch (`undo_many` / `redo_many`), moving every written step onto the opposite stack and
  /// restoring every unwritten step onto the source stack on total or partial append failure.
  fn commit_history_batch(&mut self, mut batch: Batch, undo: bool) -> Result<bool, EditorError> {
    if batch.is_empty() {
      let mut any = false;
      for step in batch.steps {
        if !step.applied.is_empty() {
          any = true;
          let changes: Vec<Change> = step.applied.into_iter().map(|(c, _)| c).collect();
          self.push_done_step(undo, changes);
        }
      }
      return Ok(any);
    }
    let (ops, op_ranges, doc_changed, text_block_check) = match self.lower_batch(&mut batch) {
      Ok(v) => v,
      Err(e) => {
        self.restore_staged_steps(undo, &mut batch);
        return Err(e);
      }
    };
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
    let (written, res) = self.apply_ops_counting(ops);
    if let Err(e) = res {
      if self.writing_text
        && let Some((id, page, from, to)) = text_block_check
      {
        self.failed_text = Some(FailedText {
          change: Change::Block { id, page, from, to },
          updates,
        });
      }
      if written == 0 {
        // Nothing reached the store: restore all popped steps untouched.
        self.restore_staged_steps(undo, &mut batch);
        return Err(e);
      }

      // Partial write (segment rolled mid-batch): rebuild canvas, cache and hit index from store state,
      // push all written steps to the opposite stack, and put all unwritten steps back on the source stack.
      self.invalidate(true);
      self.bounds.clear();
      self.delta_reload();

      let op_written = |p_idx: usize| -> bool {
        let (start, end) = op_ranges[p_idx];
        if start < end { end <= written } else { end < written }
      };
      let written_remap: HashMap<BlockId, BlockId> = batch
        .remap_ops
        .iter()
        .filter(|&&(_, _, p_idx)| op_written(p_idx))
        .map(|&(old, new, _)| (old, new))
        .collect();
      // Any remap whose CreateBlock did NOT reach the store must be reverted on unwritten straddling changes so
      // retrying them still remaps deeper history entries that reference the original id.
      let unwritten_unremap: Vec<(BlockId, BlockId)> = batch
        .remap_ops
        .iter()
        .rev()
        .filter(|&&(_, _, p_idx)| !op_written(p_idx))
        .map(|&(old, new, _)| (new, old))
        .collect();

      let mut unwritten_back: Vec<Vec<Change>> = Vec::new();
      let mut saw_unwritten = false;
      for step in batch.steps {
        if step.applied.is_empty() {
          if saw_unwritten {
            unwritten_back.push(step.original);
          }
          continue;
        }
        let all_written = step.applied.iter().all(|&(_, p_idx)| op_written(p_idx));
        let all_unwritten = step.applied.iter().all(|&(_, p_idx)| !op_written(p_idx));
        if all_written && !saw_unwritten {
          let mut changes: Vec<Change> = step.applied.into_iter().map(|(c, _)| c).collect();
          self.sync_text_block_changes_slice(&changes_text_ids(&changes), &mut changes);
          self.push_done_step(undo, changes);
        } else if all_unwritten {
          saw_unwritten = true;
          unwritten_back.push(step.original);
        } else {
          // Straddling step: split its written changes to the opposite stack and unwritten changes back to source.
          saw_unwritten = true;
          let mut written_changes = Vec::new();
          let mut unwritten_changes = Vec::new();
          for (ch, p_idx) in step.applied {
            if op_written(p_idx) {
              written_changes.push(ch);
            } else {
              unwritten_changes.push(ch);
            }
          }
          if !written_changes.is_empty() {
            self.sync_text_block_changes_slice(&changes_text_ids(&written_changes), &mut written_changes);
            self.push_done_step(undo, written_changes);
          }
          if !unwritten_changes.is_empty() {
            for &(new, old) in &unwritten_unremap {
              let one = HashMap::from([(new, old)]);
              for ch in &mut unwritten_changes {
                ch.remap(&one);
              }
            }
            unwritten_back.push(into_inverse_group(unwritten_changes));
          }
        }
      }
      for orig in unwritten_back.into_iter().rev() {
        self.push_back_step(undo, orig);
      }
      if !written_remap.is_empty() {
        self.remap_all(&written_remap);
      }
      self.prune_selection();
      let _ = self.trim();
      return Err(e);
    }

    let mut committed: Vec<Vec<Change>> = batch
      .steps
      .iter_mut()
      .map(|s| s.applied.drain(..).map(|(c, _)| c).collect())
      .collect();
    self.sync_text_block_changes(&batch, None, &mut committed);
    self.finish_commit_effects(&mut batch, doc_changed);

    let mut any_changed = false;
    for changes in committed {
      if !changes.is_empty() {
        any_changed = true;
        self.push_done_step(undo, changes);
      }
    }
    Ok(any_changed)
  }

  fn sync_text_block_changes(&self, batch: &Batch, single_applied: Option<&mut [Change]>, steps: &mut [Vec<Change>]) {
    let mut text_ids = Vec::new();
    for &id in &batch.block_order {
      let entry = &batch.blocks[&id];
      if !entry.touched || entry.base == entry.cur {
        continue;
      }
      if matches!(&entry.cur, Some(p) if matches!(p.block.content, BlockContent::Text(_))) {
        text_ids.push(id);
      }
    }
    if text_ids.is_empty() {
      return;
    }
    if let Some(applied) = single_applied {
      self.sync_text_block_changes_slice(&text_ids, applied);
    }
    for id in text_ids {
      let Some(stored) = self.placed(id) else { continue };
      for step in steps.iter_mut().rev() {
        if update_last_block_to(step, id, &stored) {
          break;
        }
      }
    }
  }

  fn sync_text_block_changes_slice(&self, text_ids: &[BlockId], applied: &mut [Change]) {
    for &id in text_ids {
      if let Some(stored) = self.placed(id) {
        update_last_block_to(applied, id, &stored);
      }
    }
  }

  /// Updates page cache, bounds, delta, spatial index and remaps once after a successful store write.
  fn finish_commit_effects(&mut self, batch: &mut Batch, doc_changed: bool) {
    let mut drop_cache = doc_changed;
    let mut drop_index = doc_changed;
    if doc_changed {
      self.delta_reload();
    }

    let open_page = self.page;
    let open_has_anchored_ink = open_page.is_some_and(|p| self.page_has_anchored_ink(p));

    for &id in &batch.block_order {
      let entry = &batch.blocks[&id];
      if !entry.touched || entry.base == entry.cur {
        continue;
      }
      drop_cache = true;
      self.bounds.remove(&id);
      if Some(entry.page) == open_page {
        if !self.delta.changed_blocks.contains(&id) {
          self.delta.changed_blocks.push(id);
        }
        let non_empty_ink = |p: &Option<Placed>| {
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
          || (moved && open_has_anchored_ink)
          || (moved && matches!(&entry.base, Some(p) if matches!(p.block.content, BlockContent::Ink(_))))
          || (moved && matches!(&entry.cur, Some(p) if matches!(p.block.content, BlockContent::Ink(_))))
        {
          let deleted_now_empty = entry.cur.is_none()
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
        }
      }
    }

    if drop_cache || drop_index {
      self.invalidate(drop_index);
    }

    // Emit net stroke deltas and update StrokeIndex once per touched stroke on the open page.
    let mut origin_cache: HashMap<BlockId, Option<Point>> = HashMap::new();
    for key in std::mem::take(&mut batch.stroke_keys) {
      let (block, id) = key;
      let Some(entry) = batch.strokes.remove(&key) else {
        continue;
      };
      if let Some(base) = &entry.base
        && *base == entry.cur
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
        if let Some(index) = &mut self.index {
          match &entry.cur {
            Some(t) => index.insert((block, id), t, origin),
            None => {
              index.remove((block, id));
            }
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
        if let Some(index) = &mut self.index {
          index.remove((block, id));
        }
      }
    }

    if !batch.remap.is_empty() {
      self.remap_all(&batch.remap);
    }
  }

  fn page_has_anchored_ink(&self, page: PageId) -> bool {
    let Some(data) = self.loaded_page(page) else {
      return false;
    };
    data.blocks.values().any(|b| {
      b.block.anchor.is_some() && matches!(b.block.content, BlockContent::Ink(_) | BlockContent::PdfPage(_))
        || matches!(b.block.anchor, Some(Anchor::Block { .. } | Anchor::PdfPage { .. }))
    })
  }
}

/// True if staging the inverse of `group` into `batch` would require flushing `batch` mid-step.
fn step_conflicts_with_batch(batch: &Batch, group: &[Change]) -> bool {
  for c in group.iter().rev() {
    match c {
      // On invert, `from` and `to` swap.
      Change::Block { id, from, to, .. } => {
        let id = batch.remap.get(id).copied().unwrap_or(*id);
        if batch.stroke_ops_blocks.contains(&id) && !is_empty_ink_delete(to, from) {
          return true;
        }
      }
      Change::Stroke { block, .. } => {
        let block = batch.remap.get(block).copied().unwrap_or(*block);
        if batch.blocks.get(&block).is_some_and(|entry| {
          entry.content_replaced
            && match &entry.cur {
              Some(p) => match &p.block.content {
                BlockContent::Ink(ink) => !ink.strokes.is_empty(),
                _ => true,
              },
              None => true,
            }
        }) {
          return true;
        }
      }
      Change::Swap(v) => {
        if step_conflicts_with_batch(batch, v) {
          return true;
        }
      }
      Change::Document { .. } => {}
    }
  }
  false
}

fn changes_text_ids(changes: &[Change]) -> Vec<BlockId> {
  let mut ids = Vec::new();
  for c in changes {
    if let Change::Block { id, to: Some(p), .. } = c
      && matches!(p.block.content, BlockContent::Text(_))
      && !ids.contains(id)
    {
      ids.push(*id);
    }
  }
  ids
}

fn update_last_block_to(changes: &mut [Change], id: BlockId, stored: &Placed) -> bool {
  for c in changes.iter_mut().rev() {
    if let Change::Block { id: bid, to, .. } = c
      && *bid == id
      && to.is_some()
    {
      *to = Some(stored.clone());
      return true;
    }
  }
  false
}
