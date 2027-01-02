//! From the lift of a gesture until its edit is stored: at once as a rule, and else as soon as the store takes it. Both
//! run the same code ([`Editor::finish`]).

use std::collections::HashSet;

use oxnote_core::{BlockContent, BlockId, InkTool, PageId, Point, StrokeId};
use oxnote_ink::WetStroke;
use oxnote_store::{FailedAppend, Storage, Store, StoreError};

use super::highlight::Snapped;
use super::{Editor, EditorError, FailedText, Gesture, Item, PalmStep, Touch, batch, cause, tree, wet_of};
use crate::change::{Change, inverse};
use crate::hold::Finished;

/// A gesture that ended and is not stored yet.
pub(super) struct Lifted {
  page: PageId,
  /// It came from touch: when it lifted, and the selection before it. `None` once it can no longer be taken back as a
  /// palm.
  pub(super) touch: Option<Touch>,
  pub(super) work: Work,
  pub(super) tried: Option<Tried>,
  /// It was refused before.
  waited: bool,
  /// What it changes was not there when it was tried last.
  away: bool,
  /// Undo steps before it.
  after: usize,
}

pub(super) enum Work {
  /// Nothing to store: a tap in a text, a dot that is no stroke.
  Nothing,
  Lasso(Vec<Point>),
  /// The open text box, which the user left: it is written and closes.
  Text,
  /// With what shows of it while it waits.
  Ink(Finished, Option<WetStroke>),
  /// How far these are moved.
  Drag(Point, Vec<Item>),
  Erase(Erased),
  /// A gesture taken back, of which something is stored: these undo it, and what the log has of `Lifted::tried`.
  Back(Vec<Change>),
}

impl Work {
  fn writes(&self) -> bool {
    !matches!(self, Work::Nothing | Work::Lasso(_))
  }
}

/// What an eraser went over, one undo step.
#[derive(Default)]
pub(super) struct Erased {
  /// Removed while it moved.
  pub(super) done: Vec<Change>,
  /// Refused, and all after that: they go together.
  pub(super) missed: HashSet<(BlockId, StrokeId)>,
  /// The same of marks on typed text.
  pub(super) missed_marks: Vec<Change>,
}

impl Erased {
  pub(super) fn has_missed(&self) -> bool {
    !self.missed.is_empty() || !self.missed_marks.is_empty()
  }
}

/// A write that failed. It may be in the log all the same, and is not to be written twice.
pub(super) struct Tried {
  changes: Vec<Change>,
  append: Option<FailedAppend>,
  /// Whether the log had it when it was read again.
  landed: bool,
}

impl Tried {
  pub(super) fn new(changes: Vec<Change>, append: FailedAppend) -> Self {
    Self {
      changes,
      append: Some(append),
      landed: false,
    }
  }

  /// To be asked before anything else is written, see [`Store::arrived`].
  fn look<S: Storage, C: Storage>(&mut self, store: &Store<S, C>) -> Result<(), StoreError> {
    if store.failed_append().is_none()
      && let Some(append) = &self.append
    {
      self.landed = store.arrived(append, 1)? > 0;
      self.append = None;
    }
    Ok(())
  }
}

impl<S: Storage, C: Storage> Editor<S, C> {
  /// Ends a gesture with `work`. What the store refuses waits; the error says why, unless the eraser told before.
  pub(super) fn lift(&mut self, work: Work, tried: Option<Tried>) -> Result<(), EditorError> {
    let touch = self.touch.take();
    let Some(page) = self.page else { return Ok(()) };
    let told = matches!(&work, Work::Erase(e) if e.has_missed());
    let work = match work {
      Work::Erase(e) if e.done.is_empty() && !e.has_missed() => Work::Nothing,
      Work::Drag(Point::ZERO, _) => Work::Nothing,
      work => work,
    };
    let lifted = Lifted {
      touch,
      tried,
      ..self.lifted(page, work)
    };
    match self.enter(lifted) {
      Err(e) if self.can_wait(&e) => {
        let known = told && self.is_told(&e);
        self.told = Some(cause(&e));
        if known { Ok(()) } else { Err(e) }
      }
      result => result,
    }
  }

  fn lifted(&self, page: PageId, work: Work) -> Lifted {
    Lifted {
      page,
      touch: None,
      work,
      tried: None,
      waited: false,
      away: false,
      after: self.undo.len(),
    }
  }

  /// Stores it after all that waits.
  fn enter(&mut self, lifted: Lifted) -> Result<(), EditorError> {
    match lifted.work.writes() && !self.waiting.is_empty() {
      true => {
        self.hold(lifted);
        self.settle_waiting()
      }
      false => self.finish(lifted),
    }
  }

  /// [`Editor::text_blur`] for a user who goes on with something else: if it fails, the box takes no more typing and is
  /// written later, before what is done after it.
  pub(super) fn leave_text(&mut self) -> Result<(), EditorError> {
    let (Some(t), Some(page)) = (&self.text, self.page) else {
      return Ok(());
    };
    if self.text_left() {
      return self.settle_waiting();
    }
    match t.dirty || t.stored && t.goes_when_left() {
      true => self.enter(self.lifted(page, Work::Text)),
      false => self.commit_text(true),
    }
  }

  /// Whether the user went on to something else than the open text box and it waits to be written.
  pub(super) fn text_left(&self) -> bool {
    self.text.is_some() && self.waiting.iter().any(|l| matches!(l.work, Work::Text))
  }

  /// Whether the write of the text box that seemed to fail is in the log, and nothing was typed since.
  pub(super) fn typed_is_stored(&self) -> bool {
    let (Some(t), Some(failed), Some(store)) = (&self.text, &self.failed_text, self.store()) else {
      return false;
    };
    let (Change::Block { id, to, .. }, Some(append)) = (&failed.change, &failed.append) else {
      return false;
    };
    let same = *id == t.block
      && match to {
        Some(to) => matches!(&to.block.content, BlockContent::Text(c) if *c == t.content),
        None => t.is_empty(),
      };
    same && store.arrived(append, 1).is_ok_and(|landed| landed > 0)
  }

  /// The text box is open for typing again, or gone.
  pub(super) fn text_waits_no_more(&mut self) {
    self.waiting.retain(|l| !matches!(l.work, Work::Text));
  }

  pub(super) fn is_told(&self, e: &EditorError) -> bool {
    self.told.as_ref() == Some(&cause(e))
  }

  /// Another failure is news again once nothing waits.
  pub(super) fn forget_told(&mut self) {
    if self.waiting.is_empty() && !self.settling && !self.text.as_ref().is_some_and(|t| t.dirty) {
      self.told = None;
    }
  }

  /// Whether an edit that failed with `e` can go through later: not in a store that never could write.
  pub(super) fn can_wait(&self, e: &EditorError) -> bool {
    match e {
      EditorError::Store(e) => {
        self.store().is_some_and(Store::could_write) && (e.is_pause() || matches!(e, StoreError::Io { .. }))
      }
      _ => false,
    }
  }

  fn hold(&mut self, mut lifted: Lifted) {
    lifted.waited = true;
    if let Work::Ink(stroke, wet @ None) = &mut lifted.work {
      *wet = Some(wet_of(stroke, self.style(stroke.drawn.tool)));
    }
    self.waiting.push(lifted);
  }

  /// Stores what waits, in the order it was done. What changes something that is not there for the moment (the log that
  /// has it is away) goes on waiting and holds up nothing; the first one that is refused ends it. Nothing is stored
  /// while the next gesture runs.
  pub(super) fn settle_waiting(&mut self) -> Result<(), EditorError> {
    if self.waiting.is_empty() || self.gesture.is_some() || self.settling {
      return Ok(());
    }
    self.settling = true;
    let settled = self.settle_in_order();
    self.settling = false;
    self.forget_told();
    settled
  }

  fn settle_in_order(&mut self) -> Result<(), EditorError> {
    if self
      .waiting
      .iter()
      .any(|l| l.tried.as_ref().is_some_and(|t| t.append.is_some()))
    {
      self.read_ahead()?;
    }
    let steps = self.undo.len();
    self.waiting.iter_mut().for_each(|l| l.after = l.after.min(steps));
    let mut queue = std::mem::take(&mut self.waiting).into_iter();
    while let Some(lifted) = queue.next() {
      if self.page != Some(lifted.page) {
        if !self.deleted_above(lifted.page) {
          self.waiting.push(lifted);
        } else {
          self.dropped.strokes += strokes_in([&lifted]);
        }
        continue;
      }
      let steps = self.undo.len();
      let result = self.finish(lifted);
      follow_steps(queue.as_mut_slice(), steps, self.undo.len());
      if let Err(e) = result {
        self.waiting.extend(queue);
        return Err(e);
      }
    }
    Ok(())
  }

  /// A write of the text box that seemed to fail turned out to be in the log, and is an undo step now.
  pub(super) fn record_text(&mut self, change: Change) {
    let text = self.waiting.iter().position(|l| matches!(l.work, Work::Text));
    let mut later = text.map_or_else(Vec::new, |text| self.waiting.split_off(text + 1));
    let (steps, made) = (self.undo.len(), self.made);
    self.record(vec![change]);
    // not one of the gesture that is being stored
    self.made = made;
    follow_steps(&mut later, steps, self.undo.len());
    self.waiting.append(&mut later);
  }

  /// The log was read again: what of the failed writes is in there.
  pub(super) fn look_at_tried(&mut self) -> Result<(), StoreError> {
    let running = match &mut self.gesture {
      Some(Gesture::Erase { tried, .. }) => tried.as_mut(),
      _ => None,
    };
    if let super::Source::Store(store) = &self.source {
      let waiting = self.waiting.iter_mut().filter_map(|l| l.tried.as_mut());
      waiting.chain(running).try_for_each(|t| t.look(store))?;
    }
    Ok(())
  }

  /// Does what a gesture was to do, or lets it wait.
  fn finish(&mut self, mut lifted: Lifted) -> Result<(), EditorError> {
    self.failed_edit = None;
    let touch = lifted.touch.take().map(|touch| {
      let redo = self.palm_redo.is_none().then(|| self.redo.clone());
      let waiting = std::mem::take(&mut self.waiting);
      (
        touch,
        std::mem::take(&mut self.palm),
        self.palm_redo.take(),
        redo,
        waiting,
      )
    });
    self.made = 0;
    let result = self.work(&mut lifted);
    lifted.away = matches!(result, Ok(false));
    let open = self.page == Some(lifted.page);
    let waits = match (&result, &lifted.work) {
      (Ok(done), _) => !done,
      (Err(_), Work::Text) => self.text.is_some(),
      (Err(e), work) => work.writes() && open && self.can_wait(e),
    };
    if !waits
      && open
      && result.is_err()
      && let Work::Erase(erased) = &mut lifted.work
    {
      let done = std::mem::take(&mut erased.done);
      self.record(done);
    }
    let steps = self.made;
    if let Some(((end, selection), palm, palm_redo, cleared, mut waiting)) = touch {
      waiting.append(&mut self.waiting);
      self.waiting = waiting;
      if open {
        self.palm = palm;
        if waits {
          self.palm_redo = palm_redo;
          lifted.touch = Some((end, selection));
        } else {
          self.palm.push(PalmStep { end, steps, selection });
          self.palm_redo = if steps > 0 { palm_redo.or(cleared) } else { palm_redo };
        }
      }
    }
    if waits {
      // taking back leaves alone what is not there, so it can be done over
      if let Some(new) = self.failed_edit.take()
        && !matches!(lifted.work, Work::Back(_))
      {
        lifted.tried = Some(new);
      }
      self.hold(lifted);
    } else if !open && result.is_err() {
      // another device deleted the page: that is no failure to try again, and [`Editor::take_dropped`] tells it
      self.dropped.strokes += strokes_in([&lifted]);
      return Ok(());
    }
    self.forget_told();
    result.map(drop)
  }

  /// `false`: what it changes is not there for the moment.
  fn work(&mut self, lifted: &mut Lifted) -> Result<bool, EditorError> {
    let Lifted {
      work, tried, waited, ..
    } = lifted;
    if let Some(tried) = tried {
      self.read_ahead()?;
      if let Some(store) = self.store() {
        tried.look(store)?;
      }
      if self.page != Some(lifted.page) {
        return Err(EditorError::NoPage);
      }
    }
    if let Work::Back(changes) = work
      && let Some(mut write) = tried.take()
      && write.landed
    {
      self.without_new_layers(&mut write.changes);
      changes.splice(..0, inverse(&write.changes));
    }
    let missing = match work {
      Work::Erase(erased) => erased.has_missed(),
      Work::Drag(_, items) => *items != self.selection,
      _ => false,
    };
    if *waited || missing {
      self.look()?;
      if !self.all_there(work) {
        return Ok(false);
      }
    }
    if let (Work::Ink(stroke, _), Some(tried)) = (&mut *work, &*tried) {
      stroke.layer = tried.changes.iter().find_map(|c| match c {
        Change::Block { id, from: None, .. } => Some(*id),
        _ => None,
      });
    }
    // else nothing of it is there, and the edit is worked out again
    let landed = tried.take().filter(|t| t.landed).map(|t| t.changes);
    match work {
      Work::Nothing => {}
      Work::Text => self.commit_text(true)?,
      Work::Lasso(path) => self.lasso(path)?,
      Work::Back(changes) => drop(self.run(changes.clone(), true)?),
      Work::Ink(stroke, _) => match landed {
        Some(changes) if matches!(changes[..], [Change::Marks(_)]) => self.record_marks(changes, stroke)?,
        Some(changes) => self.record_stroke(changes, stroke)?,
        None => {
          if !*waited {
            self.look()?;
          }
          match stroke.drawn.tool {
            InkTool::Highlighter => self.add_highlight(stroke)?,
            _ => self.add_finished(stroke)?,
          }
        }
      },
      Work::Drag(by, items) => {
        if let Some(changes) = landed {
          if self.selection == *items {
            batch::follow(&mut self.selection, changes.iter());
          }
          self.record(changes);
        } else if *by != Point::ZERO {
          let selected = std::mem::replace(&mut self.selection, items.clone());
          if *waited || missing {
            self.prune_selection();
          }
          let moved = self.move_selection(by.x, by.y);
          if selected != *items {
            self.select(selected);
          }
          moved?;
        }
      }
      Work::Erase(erased) => {
        erased.done.extend(landed.into_iter().flatten());
        if erased.has_missed() {
          let mut changes = self.removals(erased.missed.iter())?;
          changes.extend(erased.missed_marks.iter().cloned());
          let applied = self.run(changes, false)?;
          erased.done.extend(applied);
        }
        self.record(std::mem::take(&mut erased.done));
      }
    }
    Ok(true)
  }

  /// Not a part of [`Editor::work`], which every stroke of a pen goes through.
  #[inline(never)]
  fn add_highlight(&mut self, stroke: &mut Finished) -> Result<(), EditorError> {
    match self.snap(stroke)? {
      Snapped::Nothing => Ok(()),
      Snapped::Text(marks) => self.add_marks(marks, stroke),
      Snapped::Ink => self.add_finished(stroke),
      Snapped::Strokes(mut marks) => {
        // as in the try before
        marks.iter_mut().zip(&stroke.clean).for_each(|(m, old)| m.id = old.id);
        stroke.clean = marks;
        self.add_finished(stroke)
      }
    }
  }

  /// Whether nothing that `work` changes is missing without having been deleted.
  fn all_there(&mut self, work: &Work) -> bool {
    match work {
      Work::Nothing | Work::Lasso(_) | Work::Text | Work::Ink(..) => true,
      Work::Drag(_, items) => items.iter().all(|i| !self.is_away(*i)),
      Work::Erase(erased) => {
        erased.missed.iter().all(|(b, s)| !self.is_away(Item::Stroke(*b, *s)))
          && !self.back_is_away(&erased.missed_marks)
      }
      Work::Back(changes) => !self.back_is_away(changes),
    }
  }

  /// Whether something that `changes` are about is missing without having been deleted.
  pub(super) fn back_is_away(&mut self, changes: &[Change]) -> bool {
    let mut blocks = changes.iter().filter_map(tree::block_of);
    blocks.any(|b| self.is_away(Item::Block(b)))
  }

  fn back(&self, page: PageId, changes: Vec<Change>) -> Lifted {
    Lifted {
      waited: true,
      ..self.lifted(page, Work::Back(changes))
    }
  }

  /// Undoes `changes` once what they are about is there.
  pub(super) fn hold_back(&mut self, changes: Vec<Change>) {
    if let Some(page) = self.page {
      self.hold(self.back(page, changes));
    }
  }

  /// Whether it is on no page and nothing says that it was deleted.
  pub(super) fn is_away(&mut self, item: Item) -> bool {
    let (Item::Block(block) | Item::Stroke(block, _)) = item;
    if self.any_block(block).is_none() {
      return !self.meta().deleted.contains(&block.0);
    }
    let Item::Stroke(_, stroke) = item else { return false };
    if self.loaded(block).is_none_or(|b| Some(b.page) != self.page) {
      return false;
    }
    self.ensure_stroke_index(block);
    self.stroke_of(block, stroke).is_none() && !self.store().is_some_and(|s| s.had_stroke(block, stroke))
  }

  /// Takes a gesture back that is not stored, with what of it is.
  pub(super) fn take_back(&mut self, work: Work, tried: Option<Tried>) -> Result<(), EditorError> {
    let Some(page) = self.page else { return Ok(()) };
    let mut stored = match work {
      Work::Erase(erased) => erased.done,
      _ => Vec::new(),
    };
    self.without_new_layers(&mut stored);
    if stored.is_empty() && tried.is_none() {
      return Ok(());
    }
    let result = self.finish(Lifted {
      tried,
      ..self.back(page, inverse(&stored))
    });
    if result.as_ref().is_err_and(|e| !self.can_wait(e)) && self.page == Some(page) {
      // what could not come back stays undoable
      self.record(stored);
    }
    result
  }

  /// Undoes what waits at `at`. `Ok` also if what is stored of it has to wait to be undone.
  pub(super) fn cancel_waiting(&mut self, at: usize) -> Result<(), EditorError> {
    let lifted = self.waiting.remove(at);
    let result = match lifted.work {
      Work::Text => self.cancel_text(lifted.page),
      work => self.take_back(work, lifted.tried),
    };
    match result {
      Err(e) if self.can_wait(&e) => Ok(()),
      result => result,
    }
  }

  /// Closes the text box without what was typed since it was written last.
  fn cancel_text(&mut self, page: PageId) -> Result<(), EditorError> {
    let Some(t) = self.text.take() else { return Ok(()) };
    if t.original_title.is_some() {
      self.delta.header = true;
      return Ok(());
    }
    self.delta.changed_blocks.push(t.block);
    self.selection_rect = None;
    self.bounds.remove(&t.block);
    let Some(FailedText {
      change,
      append: Some(append),
      ..
    }) = self.failed_text.take()
    else {
      return Ok(());
    };
    self.finish(Lifted {
      tried: Some(Tried::new(vec![change], append)),
      ..self.back(page, Vec::new())
    })
  }

  /// Takes the touch gestures back that wait and lifted at or after `since_ms`: when the first of them lifted, and the
  /// selection before it.
  pub(super) fn retract_waiting(&mut self, since_ms: f64) -> (Option<Touch>, Result<(), EditorError>) {
    let mut first: Option<Touch> = None;
    let mut result = Ok(());
    let late = |l: &Lifted| l.touch.as_ref().is_some_and(|(end, _)| f64::from(*end) >= since_ms);
    while let Some(i) = self.waiting.iter().rposition(late) {
      let mut lifted = self.waiting.remove(i);
      if let Some(touch) = lifted.touch.take()
        && first.as_ref().is_none_or(|(end, _)| touch.0 <= *end)
      {
        first = Some(touch);
      }
      result = result.and(self.take_back(lifted.work, lifted.tried));
    }
    (first, result)
  }

  /// The gesture that waits and is newer than all undo steps.
  pub(super) fn newest_waiting(&self) -> Option<usize> {
    let newest = |l: &Lifted| {
      Some(l.page) == self.page && l.after >= self.undo.len() && !matches!(l.work, Work::Back(_) | Work::Nothing)
    };
    self.waiting.iter().rposition(newest)
  }

  /// The undo steps that come after everything that waits.
  pub(super) fn steps_after_waiting(&self) -> usize {
    let own = self.waiting.iter().filter(|l| Some(l.page) == self.page);
    let before = own.filter(|l| !matches!(l.work, Work::Back(_))).map(|l| l.after).max();
    self.undo.len().saturating_sub(before.unwrap_or(0))
  }

  /// Whether a gesture cannot be stored although what it changes is there.
  pub(super) fn gesture_refused(&self) -> bool {
    let mut own = self.waiting.iter().filter(|l| Some(l.page) == self.page);
    own.any(|l| !l.away && !matches!(l.work, Work::Text))
  }

  /// Whether a gesture that ended is not stored yet: edits are paused, its write failed, or what it changes is away.
  /// It is not lost: every refresh tries again.
  pub fn has_waiting(&self) -> bool {
    self.waiting.iter().any(|l| !matches!(l.work, Work::Text))
  }

  pub(super) fn waiting_wet(&self) -> Option<&WetStroke> {
    self.waiting.iter().rev().find_map(|l| match &l.work {
      Work::Ink(_, wet) if Some(l.page) == self.page => wet.as_ref(),
      _ => None,
    })
  }

  pub(super) fn waiting_drag(&self) -> Option<Point> {
    self.waiting.iter().rev().find_map(|l| match &l.work {
      Work::Drag(by, items) if Some(l.page) == self.page && *items == self.selection => Some(*by),
      _ => None,
    })
  }

  /// Forgets what waits for deleted pages.
  pub(super) fn drop_waiting_of(&mut self, gone: &HashSet<PageId>) {
    let ends = |l: &Lifted| gone.contains(&l.page);
    self.dropped.strokes += strokes_in(self.waiting.iter().filter(|l| ends(l)));
    self.waiting.retain(|l| !ends(l));
  }

  pub(super) fn pages_waiting(&self) -> impl Iterator<Item = PageId> {
    self.waiting.iter().map(|l| l.page)
  }

  /// The changes and items that wait, for blocks that got another id.
  pub(super) fn waiting_parts(waiting: &mut [Lifted]) -> (Vec<&mut Change>, Vec<&mut Item>) {
    let (mut changes, mut items) = (Vec::new(), Vec::new());
    for l in waiting {
      changes.extend(l.tried.iter_mut().flat_map(|t| &mut t.changes));
      match &mut l.work {
        Work::Erase(erased) => changes.extend(erased.done.iter_mut().chain(&mut erased.missed_marks)),
        Work::Back(back) => changes.extend(back),
        Work::Drag(_, moved) => items.extend(moved),
        _ => {}
      }
    }
    (changes, items)
  }
}

/// The strokes that are in no log, also not by a write that seemed to fail.
fn strokes_in<'a>(lifted: impl IntoIterator<Item = &'a Lifted>) -> usize {
  let stored = |t: &Tried| t.landed;
  let strokes = lifted
    .into_iter()
    .filter(|l| matches!(l.work, Work::Ink(..)) && !l.tried.as_ref().is_some_and(stored));
  strokes.count()
}

/// The history went from `before` steps to `now` ahead of `later`, which were lifted after them.
fn follow_steps(later: &mut [Lifted], before: usize, now: usize) {
  let later = later.iter_mut().filter(|l| l.after >= before);
  later.for_each(|l| l.after = now);
}
