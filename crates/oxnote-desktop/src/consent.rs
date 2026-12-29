//! Close-consent decision: whether "Close and lose them" still matches what the user was asked about.

/// What the user made up to a moment: `Viewer::made` and `Editor::text_edits`. Both only grow.
pub type Made = (u64, u64);

pub trait GiveUpHost {
  fn drain_pen(&mut self);
  fn flush_commands(&mut self);
  fn made_by_now(&self) -> Made;
  fn at_stake(&mut self) -> &mut Option<Made>;
}

/// Whether `give_up` may drop the open notebook without asking again.
pub fn decide_give_up(host: &mut impl GiveUpHost) -> bool {
  host.drain_pen();
  host.flush_commands();
  let now = host.made_by_now();
  host.at_stake().take() == Some(now)
}

#[cfg(test)]
mod tests {
  use oxnote_core::{NotebookId, PageId, Point, SectionId};
  use oxnote_editor::{
    CommandHost, CommandQueue, Editor, EditorError, Item, Motion, PointerKind, Sample, Tool, UndoBatch,
  };
  use oxnote_store::{MemoryStorage, Op, Store};
  use uuid::Uuid;

  use super::*;

  struct TestConsentHost {
    editor: Editor<MemoryStorage>,
    commands: CommandQueue,
    made: u64,
    at_stake: Option<Made>,
  }

  impl TestConsentHost {
    fn new() -> Self {
      let mut store = Store::create(MemoryStorage::new(), NotebookId(Uuid::from_u128(1)), Uuid::from_u128(2)).unwrap();
      let section = SectionId(Uuid::from_u128(3));
      let page = PageId(Uuid::from_u128(4));
      store
        .apply(
          vec![
            Op::CreateSection {
              id: section,
              parent: None,
              pos: "a0".into(),
              name: "S".into(),
              color: None,
            },
            Op::CreatePage {
              id: page,
              section,
              pos: "a0".into(),
              title: "P".into(),
              level: 0,
              created_ms: None,
              modified_ms: None,
              author: None,
              background: None,
            },
          ],
          0,
        )
        .unwrap();
      let mut editor = Editor::new(store);
      editor.open_page(page).unwrap();
      editor.set_tool(Tool::Pen).unwrap();
      editor
        .pointer_down(PointerKind::Pen, Sample::with_pressure(100.0, 100.0, 0.5, 0))
        .unwrap();
      editor
        .pointer_move(&[Sample::with_pressure(150.0, 100.0, 0.5, 10)])
        .unwrap();
      editor.pointer_up().unwrap();
      editor.set_tool(Tool::Text).unwrap();
      editor.text_click(Point::new(40.0, 40.0)).unwrap();
      editor.text_insert("draft").unwrap();
      Self {
        editor,
        commands: CommandQueue::new(),
        made: 0,
        at_stake: None,
      }
    }

    fn ask(&mut self) {
      self.at_stake = Some(self.made_by_now());
    }
  }

  struct TestCmdHost<'a>(&'a mut TestConsentHost);

  impl CommandHost for TestCmdHost<'_> {
    fn refuse_paused(&mut self) -> bool {
      false
    }
    fn undoes_waiting(&self) -> bool {
      self.0.editor.undoes_waiting()
    }
    fn undo_many(
      &mut self,
      count: usize,
      remaining_budget_us: &mut dyn FnMut() -> u64,
    ) -> Option<Result<UndoBatch, EditorError>> {
      Some(self.0.editor.undo_many_budget(count, remaining_budget_us))
    }
    fn redo_many(
      &mut self,
      count: usize,
      remaining_budget_us: &mut dyn FnMut() -> u64,
    ) -> Option<Result<UndoBatch, EditorError>> {
      Some(self.0.editor.redo_many_budget(count, remaining_budget_us))
    }
    fn delete_selection(&mut self) -> bool {
      if self.0.editor.selection().is_empty() {
        return false;
      }
      let _ = self.0.editor.delete_selection();
      self.0.made += 1;
      true
    }
    fn text_insert(&mut self, text: &str) -> bool {
      let _ = self.0.editor.text_insert(text);
      true
    }
    fn text_enter(&mut self, count: usize) -> bool {
      for _ in 0..count {
        let _ = self.0.editor.text_enter();
      }
      true
    }
    fn text_backspace(&mut self, count: usize) -> bool {
      for _ in 0..count {
        let _ = self.0.editor.text_backspace();
      }
      true
    }
    fn text_delete(&mut self, count: usize) -> bool {
      for _ in 0..count {
        let _ = self.0.editor.text_delete();
      }
      true
    }
    fn text_move(&mut self, motion: Motion, extend: bool, count: usize) -> bool {
      for _ in 0..count {
        let _ = self.0.editor.text_move(motion, extend);
      }
      true
    }
    fn refresh_text_layout(&mut self) {}
    fn text_vertical(&mut self, _down: bool, _extend: bool) {}
    fn text_toggle_bold(&mut self) -> bool {
      let _ = self.0.editor.text_toggle_bold();
      true
    }
    fn text_toggle_italic(&mut self) -> bool {
      let _ = self.0.editor.text_toggle_italic();
      true
    }
    fn text_blur(&mut self) -> bool {
      if self.0.editor.text_blur().is_ok() {
        self.0.at_stake = None;
      }
      true
    }
    fn fit_width(&mut self) {}
    fn record_result(&mut self, _res: Result<(), EditorError>) {
      self.0.made += 1;
    }
  }

  impl GiveUpHost for TestConsentHost {
    fn drain_pen(&mut self) {}
    fn flush_commands(&mut self) {
      let mut commands = std::mem::take(&mut self.commands);
      commands.flush_before_input(&mut TestCmdHost(self));
      self.commands = commands;
    }
    fn made_by_now(&self) -> Made {
      (self.made, self.editor.text_edits())
    }
    fn at_stake(&mut self) -> &mut Option<Made> {
      &mut self.at_stake
    }
  }

  #[test]
  fn give_up_flushes_queued_edits_before_comparing_consent() {
    type Enqueue = fn(&mut TestConsentHost);
    let edits: [(&str, Enqueue); 8] = [
      ("insert", |h| h.commands.push_text_insert("more", false)),
      ("enter", |h| h.commands.push_text_enter(false)),
      ("backspace", |h| h.commands.push_text_backspace(false)),
      ("delete", |h| h.commands.push_text_delete(false)),
      ("bold", |h| h.commands.push_text_toggle_bold()),
      ("italic", |h| h.commands.push_text_toggle_italic()),
      ("undo", |h| h.commands.push_undo(false)),
      ("delete selection", |h| {
        let block = h.editor.page().unwrap().blocks[0].id;
        h.editor.select(vec![Item::Block(block)]);
        h.commands.push_delete_selection(false);
      }),
    ];
    for (name, enqueue) in edits {
      let mut h = TestConsentHost::new();
      h.ask();
      enqueue(&mut h);
      assert!(!decide_give_up(&mut h), "{name}: must not drop queued edit");
      h.ask();
      assert!(decide_give_up(&mut h), "{name}: second give_up must close");
      assert!(!decide_give_up(&mut h), "{name}: must not close twice");
    }

    for (name, enqueue) in [
      (
        "caret move",
        (|h: &mut TestConsentHost| h.commands.push_text_move(Motion::Left, false, false)) as Enqueue,
      ),
      ("fit width", |h: &mut TestConsentHost| h.commands.push_fit_width()),
    ] {
      let mut h = TestConsentHost::new();
      h.ask();
      enqueue(&mut h);
      assert!(decide_give_up(&mut h), "{name}: must not block closing");
    }

    let mut h = TestConsentHost::new();
    h.ask();
    h.commands.push_text_blur();
    assert!(!decide_give_up(&mut h), "saved text must not be dropped");
  }
}
