//! Frame-coalesced command queue for keyboard shortcuts and repeatable editing commands, shared by desktop and web.
//!
//! Key handlers push commands without running editor, store or canvas work synchronously; the host drains the queue
//! once per frame (or before an immediate pointer/save/page-switch action), so a burst of key repeats produces one
//! store append, one canvas update and one redraw. Releasing a held key drops any unprocessed repeat count while
//! preserving explicit non-repeat presses.

use std::collections::VecDeque;

use oxnote_store::Storage;

use crate::{Editor, EditorError, Motion, UndoBatch};

/// Logical group of repeatable keys, used to cancel pending key-repeat backlog when a key is released.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KeyGroup {
  Undo,
  Redo,
  Delete,
  TextEdit,
  TextMove,
  Zoom,
}

/// One coalesced command waiting for the next frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QueuedCommand {
  Undo {
    count: usize,
    repeats: usize,
  },
  Redo {
    count: usize,
    repeats: usize,
  },
  DeleteSelection {
    repeat: bool,
  },
  TextInsert {
    text: String,
    /// Byte length of the leading non-repeat prefix; bytes after this came from key repeat and are dropped on release.
    non_repeat_bytes: usize,
  },
  TextEnter {
    count: usize,
    repeats: usize,
  },
  TextBackspace {
    count: usize,
    repeats: usize,
  },
  TextDelete {
    count: usize,
    repeats: usize,
  },
  TextMove {
    motion: Motion,
    extend: bool,
    count: usize,
    repeats: usize,
  },
  TextVertical {
    down: bool,
    extend: bool,
    count: usize,
    repeats: usize,
  },
  TextToggleBold,
  TextToggleItalic,
  TextBlur,
  FitWidth,
}

impl QueuedCommand {
  /// Requeue the remaining steps after a time-budgeted slice finished `done` steps of `Undo` or `Redo`.
  pub fn remainder(self, done: usize) -> Option<Self> {
    match self {
      QueuedCommand::Undo { count, repeats } => {
        let left = count.saturating_sub(done);
        (left > 0).then_some(QueuedCommand::Undo {
          count: left,
          repeats: repeats.min(left),
        })
      }
      QueuedCommand::Redo { count, repeats } => {
        let left = count.saturating_sub(done);
        (left > 0).then_some(QueuedCommand::Redo {
          count: left,
          repeats: repeats.min(left),
        })
      }
      _ => None,
    }
  }
}

/// Queue of commands arriving between frames.
#[derive(Clone, Debug, Default)]
pub struct CommandQueue {
  items: VecDeque<QueuedCommand>,
  /// Total raw events pushed (for tests and diagnostics).
  pushed: u64,
  /// [`Editor::lifts`] when the undo or redo key was last pressed.
  pressed_at: Option<u64>,
}

impl CommandQueue {
  pub fn new() -> Self {
    Self::default()
  }

  pub fn is_empty(&self) -> bool {
    self.items.is_empty()
  }

  pub fn len(&self) -> usize {
    self.items.len()
  }

  pub fn pushed(&self) -> u64 {
    self.pushed
  }

  pub fn clear(&mut self) {
    self.items.clear();
  }

  /// Whether any queued command edits the notebook (excludes navigation, caret motion and focus changes).
  pub fn has_edits(&self) -> bool {
    self.items.iter().any(|c| match c {
      QueuedCommand::Undo { .. }
      | QueuedCommand::Redo { .. }
      | QueuedCommand::DeleteSelection { .. }
      | QueuedCommand::TextInsert { .. }
      | QueuedCommand::TextEnter { .. }
      | QueuedCommand::TextBackspace { .. }
      | QueuedCommand::TextDelete { .. }
      | QueuedCommand::TextToggleBold
      | QueuedCommand::TextToggleItalic => true,
      QueuedCommand::TextMove { .. }
      | QueuedCommand::TextVertical { .. }
      | QueuedCommand::TextBlur
      | QueuedCommand::FitWidth => false,
    })
  }

  /// True when a queued command will close any currently open text box before subsequent keys execute.
  pub fn closes_text_box(&self) -> bool {
    self.items.iter().any(|c| {
      matches!(
        c,
        QueuedCommand::TextBlur | QueuedCommand::Undo { .. } | QueuedCommand::Redo { .. }
      )
    })
  }

  /// An undo or redo that runs at once was pressed: its repeats may follow through the queue.
  pub fn pressed<S: Storage, C: Storage>(&mut self, editor: &Editor<S, C>) {
    self.pressed_at = Some(editor.lifts());
  }

  /// Whether an undo or redo key acts: one held on past a lift would take back what was just drawn, so it needs a new
  /// press.
  fn key_acts<S: Storage, C: Storage>(&mut self, repeat: bool, editor: &Editor<S, C>) -> bool {
    let lifts = editor.lifts();
    if !repeat {
      self.pressed(editor);
    }
    *self.pressed_at.get_or_insert(lifts) == lifts
  }

  /// Enqueues an undo, capped to what `editor`'s history can currently provide when no prior mutating command is
  /// queued. Whether it added anything: if not, no frame is needed.
  pub fn push_undo_for<S: Storage, C: Storage>(&mut self, repeat: bool, editor: &Editor<S, C>) -> bool {
    if !self.key_acts(repeat, editor) {
      return false;
    }
    let can_cap = self.items.iter().all(|c| matches!(c, QueuedCommand::Undo { .. }))
      && !editor.needs_tick()
      // what it removed so far becomes a step first
      && !editor.erasing()
      // the newest may be one that waits, which is no step yet
      && !editor.has_waiting()
      && !editor.history_unsettled();
    if can_cap {
      let avail = editor.undo_len();
      if avail == 0 {
        return false;
      }
      if let Some(QueuedCommand::Undo { count, repeats }) = self.items.back_mut() {
        self.pushed += 1;
        let more = *count < avail;
        if more {
          *count += 1;
          *repeats += usize::from(repeat);
        }
        return more;
      }
    }
    self.push_undo(repeat);
    true
  }

  /// Enqueues a redo, capped to what `editor`'s redo stack can currently provide when no prior command is queued.
  /// Whether it added anything.
  pub fn push_redo_for<S: Storage, C: Storage>(&mut self, repeat: bool, editor: &Editor<S, C>) -> bool {
    if !self.key_acts(repeat, editor) {
      return false;
    }
    let can_cap = self.items.iter().all(|c| matches!(c, QueuedCommand::Redo { .. })) && !editor.history_unsettled();
    if can_cap {
      let avail = editor.redo_len();
      if avail == 0 {
        return false;
      }
      if let Some(QueuedCommand::Redo { count, repeats }) = self.items.back_mut() {
        self.pushed += 1;
        let more = *count < avail;
        if more {
          *count += 1;
          *repeats += usize::from(repeat);
        }
        return more;
      }
    }
    self.push_redo(repeat);
    true
  }

  pub fn push_undo(&mut self, repeat: bool) {
    self.pushed += 1;
    let rep = usize::from(repeat);
    if let Some(QueuedCommand::Undo { count, repeats }) = self.items.back_mut() {
      *count += 1;
      *repeats += rep;
    } else {
      self.items.push_back(QueuedCommand::Undo { count: 1, repeats: rep });
    }
  }

  pub fn push_redo(&mut self, repeat: bool) {
    self.pushed += 1;
    let rep = usize::from(repeat);
    if let Some(QueuedCommand::Redo { count, repeats }) = self.items.back_mut() {
      *count += 1;
      *repeats += rep;
    } else {
      self.items.push_back(QueuedCommand::Redo { count: 1, repeats: rep });
    }
  }

  pub fn push_delete_selection(&mut self, repeat: bool) {
    self.pushed += 1;
    if let Some(QueuedCommand::DeleteSelection { repeat: r }) = self.items.back_mut() {
      *r &= repeat;
    } else {
      self.items.push_back(QueuedCommand::DeleteSelection { repeat });
    }
  }

  pub fn push_text_insert(&mut self, s: &str, repeat: bool) {
    if s.is_empty() {
      return;
    }
    self.pushed += 1;
    if let Some(QueuedCommand::TextInsert { text, non_repeat_bytes }) = self.items.back_mut() {
      if !repeat {
        text.push_str(s);
        *non_repeat_bytes = text.len();
      } else {
        text.push_str(s);
      }
    } else {
      let non_repeat_bytes = if repeat { 0 } else { s.len() };
      self.items.push_back(QueuedCommand::TextInsert {
        text: s.to_string(),
        non_repeat_bytes,
      });
    }
  }

  pub fn push_text_enter(&mut self, repeat: bool) {
    self.pushed += 1;
    let rep = usize::from(repeat);
    if let Some(QueuedCommand::TextEnter { count, repeats }) = self.items.back_mut() {
      *count += 1;
      *repeats += rep;
    } else {
      self
        .items
        .push_back(QueuedCommand::TextEnter { count: 1, repeats: rep });
    }
  }

  pub fn push_text_backspace(&mut self, repeat: bool) {
    self.pushed += 1;
    let rep = usize::from(repeat);
    if let Some(QueuedCommand::TextBackspace { count, repeats }) = self.items.back_mut() {
      *count += 1;
      *repeats += rep;
    } else {
      self
        .items
        .push_back(QueuedCommand::TextBackspace { count: 1, repeats: rep });
    }
  }

  pub fn push_text_delete(&mut self, repeat: bool) {
    self.pushed += 1;
    let rep = usize::from(repeat);
    if let Some(QueuedCommand::TextDelete { count, repeats }) = self.items.back_mut() {
      *count += 1;
      *repeats += rep;
    } else {
      self
        .items
        .push_back(QueuedCommand::TextDelete { count: 1, repeats: rep });
    }
  }

  pub fn push_text_move(&mut self, motion: Motion, extend: bool, repeat: bool) {
    self.pushed += 1;
    let rep = usize::from(repeat);
    if let Some(QueuedCommand::TextMove {
      motion: m,
      extend: e,
      count,
      repeats,
    }) = self.items.back_mut()
      && *m == motion
      && *e == extend
    {
      *count += 1;
      *repeats += rep;
    } else {
      self.items.push_back(QueuedCommand::TextMove {
        motion,
        extend,
        count: 1,
        repeats: rep,
      });
    }
  }

  /// Two moves of the caret, the second with the selection.
  pub fn push_text_select_all(&mut self) {
    self.push_text_move(Motion::DocStart, false, false);
    self.push_text_move(Motion::DocEnd, true, false);
  }

  pub fn push_text_vertical(&mut self, down: bool, extend: bool, repeat: bool) {
    self.pushed += 1;
    let rep = usize::from(repeat);
    if let Some(QueuedCommand::TextVertical {
      down: d,
      extend: e,
      count,
      repeats,
    }) = self.items.back_mut()
      && *d == down
      && *e == extend
    {
      *count += 1;
      *repeats += rep;
    } else {
      self.items.push_back(QueuedCommand::TextVertical {
        down,
        extend,
        count: 1,
        repeats: rep,
      });
    }
  }

  pub fn push_text_toggle_bold(&mut self) {
    self.pushed += 1;
    self.items.push_back(QueuedCommand::TextToggleBold);
  }

  pub fn push_text_toggle_italic(&mut self) {
    self.pushed += 1;
    self.items.push_back(QueuedCommand::TextToggleItalic);
  }

  pub fn push_text_blur(&mut self) {
    self.pushed += 1;
    if !matches!(self.items.back(), Some(QueuedCommand::TextBlur)) {
      self.items.push_back(QueuedCommand::TextBlur);
    }
  }

  pub fn push_fit_width(&mut self) {
    self.pushed += 1;
    if !matches!(self.items.back(), Some(QueuedCommand::FitWidth)) {
      self.items.push_back(QueuedCommand::FitWidth);
    }
  }

  pub fn pop_front(&mut self) -> Option<QueuedCommand> {
    self.items.pop_front()
  }

  pub fn push_front(&mut self, cmd: QueuedCommand) {
    self.items.push_front(cmd);
  }

  /// Drops unprocessed key-repeat steps in `group`, keeping every explicit non-repeat press. Called on key release so
  /// a held key never keeps running after release.
  pub fn cancel_repeats(&mut self, group: KeyGroup) {
    self.items.retain_mut(|cmd| match (group, cmd) {
      (KeyGroup::Undo, QueuedCommand::Undo { count, repeats })
      | (KeyGroup::Redo, QueuedCommand::Redo { count, repeats })
      | (KeyGroup::TextEdit, QueuedCommand::TextEnter { count, repeats })
      | (KeyGroup::TextEdit, QueuedCommand::TextBackspace { count, repeats })
      | (KeyGroup::TextEdit, QueuedCommand::TextDelete { count, repeats })
      | (KeyGroup::TextMove, QueuedCommand::TextMove { count, repeats, .. })
      | (KeyGroup::TextMove, QueuedCommand::TextVertical { count, repeats, .. }) => {
        *count = count.saturating_sub(*repeats);
        *repeats = 0;
        *count > 0
      }
      (KeyGroup::Delete, QueuedCommand::DeleteSelection { repeat }) => !*repeat,
      (KeyGroup::TextEdit, QueuedCommand::TextInsert { text, non_repeat_bytes }) => {
        text.truncate(*non_repeat_bytes);
        !text.is_empty()
      }
      (KeyGroup::Zoom, _) => true,
      _ => true,
    });
  }

  /// Drops all unprocessed key-repeat steps across every group (window blur or modifier release).
  pub fn cancel_all_repeats(&mut self) {
    for group in [
      KeyGroup::Undo,
      KeyGroup::Redo,
      KeyGroup::Delete,
      KeyGroup::TextEdit,
      KeyGroup::TextMove,
      KeyGroup::Zoom,
    ] {
      self.cancel_repeats(group);
    }
  }

  /// Drops held-key repeats and drains any remaining explicit commands before immediate input (pen down, page switch,
  /// tool change, insert, clipboard, close) so a repeat backlog never delays newer input and nothing stays queued.
  pub fn flush_before_input<H: CommandHost>(&mut self, host: &mut H) -> FlushResult {
    self.cancel_all_repeats();
    let res = self.flush(host, || u64::MAX);
    debug_assert!(self.is_empty(), "unbudgeted flush must drain the queue completely");
    res
  }

  /// Drains queued commands under `remaining_budget_us`, coalescing undo/redo bursts and refreshing text layout
  /// before vertical caret movement when earlier commands in the same frame edited text.
  pub fn flush<H: CommandHost>(&mut self, host: &mut H, mut remaining_budget_us: impl FnMut() -> u64) -> FlushResult {
    if self.items.is_empty() {
      return FlushResult::default();
    }
    let mut out = FlushResult::default();
    let mut text_layout_stale = false;
    while let Some(cmd) = self.items.pop_front() {
      out.ran = true;
      match cmd {
        QueuedCommand::Undo { count, repeats } => {
          if !host.undoes_waiting() && host.refuse_paused() {
            continue;
          }
          if let Some(res) = host.undo_many(count, &mut remaining_budget_us) {
            match res {
              Ok(batch) => {
                if batch.changed {
                  out.touched_editor = true;
                  text_layout_stale = false;
                }
                if batch.stopped_by_budget
                  && let Some(rem) = (QueuedCommand::Undo { count, repeats }).remainder(batch.steps)
                {
                  self.items.push_front(rem);
                  host.record_result(Ok(()));
                  break;
                }
                host.record_result(Ok(()));
              }
              Err(e) => {
                // steps before the failure may be written
                out.touched_editor |= !matches!(e, EditorError::ReadOnly);
                host.record_result(Err(e));
              }
            }
          }
        }
        QueuedCommand::Redo { count, repeats } => {
          if host.refuse_paused() {
            continue;
          }
          if let Some(res) = host.redo_many(count, &mut remaining_budget_us) {
            match res {
              Ok(batch) => {
                if batch.changed {
                  out.touched_editor = true;
                  text_layout_stale = false;
                }
                if batch.stopped_by_budget
                  && let Some(rem) = (QueuedCommand::Redo { count, repeats }).remainder(batch.steps)
                {
                  self.items.push_front(rem);
                  host.record_result(Ok(()));
                  break;
                }
                host.record_result(Ok(()));
              }
              Err(e) => {
                // steps before the failure may be written
                out.touched_editor |= !matches!(e, EditorError::ReadOnly);
                host.record_result(Err(e));
              }
            }
          }
        }
        QueuedCommand::DeleteSelection { .. } => {
          if !host.refuse_paused() && host.delete_selection() {
            out.touched_editor = true;
            text_layout_stale = false;
          }
        }
        QueuedCommand::TextInsert { text, .. } => {
          if !host.refuse_paused() && host.text_insert(&text) {
            out.touched_editor = true;
            text_layout_stale = true;
          }
        }
        QueuedCommand::TextEnter { count, .. } => {
          if !host.refuse_paused() && host.text_enter(count) {
            out.touched_editor = true;
            text_layout_stale = true;
          }
        }
        QueuedCommand::TextBackspace { count, .. } => {
          if !host.refuse_paused() && host.text_backspace(count) {
            out.touched_editor = true;
            text_layout_stale = true;
          }
        }
        QueuedCommand::TextDelete { count, .. } => {
          if !host.refuse_paused() && host.text_delete(count) {
            out.touched_editor = true;
            text_layout_stale = true;
          }
        }
        QueuedCommand::TextMove {
          motion, extend, count, ..
        } => {
          if host.text_move(motion, extend, count) {
            out.touched_editor = true;
          }
        }
        QueuedCommand::TextVertical {
          down, extend, count, ..
        } => {
          if text_layout_stale {
            host.refresh_text_layout();
            text_layout_stale = false;
          }
          for _ in 0..count {
            host.text_vertical(down, extend);
          }
          out.touched_editor = true;
        }
        QueuedCommand::TextToggleBold => {
          if !host.refuse_paused() && host.text_toggle_bold() {
            out.touched_editor = true;
            text_layout_stale = true;
          }
        }
        QueuedCommand::TextToggleItalic => {
          if !host.refuse_paused() && host.text_toggle_italic() {
            out.touched_editor = true;
            text_layout_stale = true;
          }
        }
        QueuedCommand::TextBlur => {
          if host.text_blur() {
            out.touched_editor = true;
            text_layout_stale = false;
          }
        }
        QueuedCommand::FitWidth => {
          host.fit_width();
          out.needs_redraw = true;
        }
      }
      if remaining_budget_us() == 0 {
        break;
      }
    }
    out
  }
}

/// Summary returned by [`CommandQueue::flush`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FlushResult {
  /// True if at least one queued command was popped and processed.
  pub ran: bool,
  /// True if editor document or overlay state changed (host should apply the delta).
  pub touched_editor: bool,
  /// True if a viewport-only command (e.g. `FitWidth`) requires a redraw.
  pub needs_redraw: bool,
}

/// Host callbacks used by [`CommandQueue::flush`] so desktop, web and host-level tests share one implementation.
pub trait CommandHost {
  fn refuse_paused(&mut self) -> bool;
  /// [`Editor::undoes_waiting`]: an undo then goes to the editor also while edits are paused.
  fn undoes_waiting(&self) -> bool {
    false
  }
  fn undo_many(
    &mut self,
    count: usize,
    remaining_budget_us: &mut dyn FnMut() -> u64,
  ) -> Option<Result<UndoBatch, EditorError>>;
  fn redo_many(
    &mut self,
    count: usize,
    remaining_budget_us: &mut dyn FnMut() -> u64,
  ) -> Option<Result<UndoBatch, EditorError>>;
  fn delete_selection(&mut self) -> bool;
  fn text_insert(&mut self, text: &str) -> bool;
  fn text_enter(&mut self, count: usize) -> bool;
  fn text_backspace(&mut self, count: usize) -> bool;
  fn text_delete(&mut self, count: usize) -> bool;
  fn text_move(&mut self, motion: Motion, extend: bool, count: usize) -> bool;
  /// Called before [`CommandHost::text_vertical`] if an earlier command in the same flush edited text.
  fn refresh_text_layout(&mut self);
  fn text_vertical(&mut self, down: bool, extend: bool);
  fn text_toggle_bold(&mut self) -> bool;
  fn text_toggle_italic(&mut self) -> bool;
  fn text_blur(&mut self) -> bool;
  fn fit_width(&mut self);
  fn record_result(&mut self, res: Result<(), EditorError>);
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn coalesces_200_undo_repeats_into_one_entry() {
    let mut q = CommandQueue::new();
    q.push_undo(false);
    for _ in 1..200 {
      q.push_undo(true);
    }
    assert_eq!(q.pushed(), 200);
    assert_eq!(q.len(), 1);
    assert_eq!(
      q.pop_front(),
      Some(QueuedCommand::Undo {
        count: 200,
        repeats: 199
      })
    );
    assert!(q.is_empty());
  }

  #[test]
  fn cancel_repeats_drops_held_backlog_but_keeps_explicit_press() {
    let mut q = CommandQueue::new();
    q.push_undo(false);
    for _ in 0..50 {
      q.push_undo(true);
    }
    q.cancel_repeats(KeyGroup::Undo);
    assert_eq!(q.pop_front(), Some(QueuedCommand::Undo { count: 1, repeats: 0 }));

    // A pure repeat remainder after a time-sliced frame drops completely on release
    let rem = QueuedCommand::Undo { count: 51, repeats: 50 }.remainder(10).unwrap();
    assert_eq!(rem, QueuedCommand::Undo { count: 41, repeats: 41 });
    q.push_front(rem);
    q.cancel_repeats(KeyGroup::Undo);
    assert!(q.is_empty());
  }

  #[test]
  fn coalesces_delete_text_and_zoom_repeats() {
    let mut q = CommandQueue::new();
    q.push_delete_selection(false);
    q.push_delete_selection(true);
    q.push_delete_selection(true);
    q.push_text_insert("a", false);
    q.push_text_insert("a", true);
    q.push_text_insert("a", true);
    q.push_text_backspace(false);
    q.push_text_backspace(true);
    q.push_text_move(Motion::Left, false, false);
    q.push_text_move(Motion::Left, false, true);
    q.push_fit_width();
    q.push_fit_width();
    assert_eq!(q.len(), 5);
    assert_eq!(q.pop_front(), Some(QueuedCommand::DeleteSelection { repeat: false }));
    assert_eq!(
      q.pop_front(),
      Some(QueuedCommand::TextInsert {
        text: "aaa".into(),
        non_repeat_bytes: 1,
      })
    );
    assert_eq!(
      q.pop_front(),
      Some(QueuedCommand::TextBackspace { count: 2, repeats: 1 })
    );
    assert_eq!(
      q.pop_front(),
      Some(QueuedCommand::TextMove {
        motion: Motion::Left,
        extend: false,
        count: 2,
        repeats: 1,
      })
    );
    assert_eq!(q.pop_front(), Some(QueuedCommand::FitWidth));
  }

  #[test]
  fn undo_and_redo_stay_ordered() {
    let mut q = CommandQueue::new();
    q.push_undo(false);
    q.push_undo(true);
    q.push_redo(false);
    assert_eq!(q.len(), 2);
    assert_eq!(q.pop_front(), Some(QueuedCommand::Undo { count: 2, repeats: 1 }));
    assert_eq!(q.pop_front(), Some(QueuedCommand::Redo { count: 1, repeats: 0 }));
  }

  #[test]
  fn has_edits_ignores_navigation_and_focus_commands() {
    let mut q = CommandQueue::new();
    assert!(!q.has_edits());
    q.push_fit_width();
    q.push_text_move(Motion::Left, false, false);
    q.push_text_vertical(true, false, false);
    q.push_text_blur();
    assert!(!q.has_edits());

    let mutating: [fn(&mut CommandQueue); 9] = [
      |q| q.push_undo(false),
      |q| q.push_redo(false),
      |q| q.push_delete_selection(false),
      |q| q.push_text_insert("x", false),
      |q| q.push_text_enter(false),
      |q| q.push_text_backspace(false),
      |q| q.push_text_delete(false),
      |q| q.push_text_toggle_bold(),
      |q| q.push_text_toggle_italic(),
    ];
    for push in mutating {
      let mut q = CommandQueue::new();
      push(&mut q);
      assert!(q.has_edits());
    }
  }
}
