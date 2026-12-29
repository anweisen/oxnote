//! What a stroke draws with, kept from its start: the page ends a stroke when its pointer seems to have lifted, and if
//! it goes on after all (`web/contacts.js`), so does the stroke, whatever was chosen in between.

use oxnote_core::Point;
use oxnote_editor::{Editor, EditorError, PointerKind, Sample, Settings, Tool};
use oxnote_store::Storage;
use serde::{Deserialize, Serialize};

const TOOLS: [(Tool, &str); 6] = [
  (Tool::Pen, "pen"),
  (Tool::Pencil, "pencil"),
  (Tool::Highlighter, "marker"),
  (Tool::Eraser, "eraser"),
  (Tool::Lasso, "lasso"),
  (Tool::Text, "text"),
];

pub fn tool_named(name: &str) -> Option<Tool> {
  TOOLS.iter().find(|(_, n)| *n == name).map(|(t, _)| *t)
}

#[derive(Clone, Copy)]
pub struct How {
  pub tool: Tool,
  pub settings: Settings,
}

/// The same for the page, which only hands it back.
#[derive(Serialize, Deserialize)]
pub struct Kept {
  tool: String,
  settings: String,
  /// Of a lasso that is not closed, on the page.
  path: Vec<Point>,
  /// The lasso was moving what is selected.
  drags: bool,
}

impl Kept {
  /// `how` the gesture in progress of `editor` draws; `None` while the page is being opened and there is none yet.
  pub fn new<S: Storage, C: Storage>(how: &How, editor: Option<&Editor<S, C>>) -> Self {
    let lasso = editor.filter(|e| how.tool == Tool::Lasso && e.in_gesture());
    let path = lasso.and_then(Editor::lasso_path);
    let name = TOOLS.iter().find(|(t, _)| *t == how.tool).map(|(_, n)| *n);
    Self {
      tool: name.unwrap_or_default().into(),
      settings: how.settings.to_json(),
      path: path.unwrap_or_default().to_vec(),
      drags: lasso.is_some() && path.is_none(),
    }
  }

  pub fn how(&self) -> How {
    How {
      tool: tool_named(&self.tool).unwrap_or_default(),
      settings: Settings::parse(&self.settings),
    }
  }

  /// The gesture goes on from `at`, as a new one. `editor` keeps the tool it has, and gets back the styles of `now`.
  pub fn go_on<S: Storage, C: Storage>(
    &self,
    editor: &mut Editor<S, C>,
    kind: PointerKind,
    at: Sample,
    now: &Settings,
  ) -> Result<(), EditorError> {
    let How { tool, settings } = self.how();
    if tool == Tool::Text {
      // its click has opened the text box
      return Ok(());
    }
    let chosen = editor.tool();
    settings.apply(editor);
    // an eraser end erases with any tool
    let other = kind != PointerKind::Eraser && tool != chosen;
    let mut done = if other { editor.set_tool(tool) } else { Ok(()) };
    if tool == Tool::Lasso && !self.drags {
      // else it would pick up what it selected when it was closed too early
      editor.clear_selection();
    }
    let mut path = self.path.iter().map(|p| Sample::new(p.x, p.y, at.t_ms));
    done = done.and(editor.pointer_down(kind, path.next().unwrap_or(at)));
    let mut rest: Vec<_> = path.collect();
    if self.path.last().is_some_and(|p| (p.x, p.y) != (at.x, at.y)) {
      // the view moved: it goes on elsewhere
      rest.push(at);
    }
    done = done.and(editor.pointer_move(&rest));
    if self.drags && editor.lasso_path().is_some() {
      done = done.and(editor.pointer_cancel());
    }
    now.apply(editor);
    if other {
      done = done.and(editor.set_tool(chosen));
    }
    done
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::notebook::tests::opened_notebook;
  use oxnote_core::{BlockContent, InkTool, Stroke};
  use oxnote_editor::Presets;

  fn strokes<S: Storage, C: Storage>(ed: &Editor<S, C>) -> Vec<Stroke> {
    let page = ed.page().unwrap();
    let ink = page.blocks.into_iter().filter_map(|b| match b.content {
      BlockContent::Ink(ink) => Some(ink.strokes),
      _ => None,
    });
    ink.flatten().collect()
  }

  fn at(x: f32, y: f32, t: u32) -> Sample {
    Sample::new(x, y, t)
  }

  /// `how` as the page has it, from the text it was given.
  fn kept<S: Storage, C: Storage>(tool: Tool, settings: Settings, ed: &Editor<S, C>) -> Kept {
    let json = serde_json::to_string(&Kept::new(&How { tool, settings }, Some(ed))).unwrap();
    serde_json::from_str(&json).unwrap()
  }

  fn red() -> Settings {
    let mut red = Settings::default();
    red.tool_mut(InkTool::Pen).color = Presets::of(InkTool::Pen).color("red").unwrap();
    red.tool_mut(InkTool::Pen).width_mm = 1.0;
    red
  }

  #[test]
  fn ink_goes_on_as_it_began() {
    let mut opened = opened_notebook();
    let ed = &mut opened.editor;
    red().apply(ed);
    ed.set_tool(Tool::Pen).unwrap();
    let before = strokes(ed).len();
    ed.pointer_down(PointerKind::Pen, at(500.0, 500.0, 0)).unwrap();
    ed.pointer_move(&[at(520.0, 520.0, 16)]).unwrap();
    let how = kept(Tool::Pen, red(), ed);
    ed.pointer_up().unwrap();
    let now = Settings::default();
    now.apply(ed);
    ed.set_tool(Tool::Eraser).unwrap();
    how.go_on(ed, PointerKind::Pen, at(520.0, 520.0, 16), &now).unwrap();
    assert!(!ed.erasing());
    ed.pointer_move(&[at(500.0, 500.0, 32), at(480.0, 540.0, 48)]).unwrap();
    ed.pointer_up().unwrap();
    let got = strokes(ed);
    assert_eq!(got.len(), before + 2, "nothing is erased");
    let [a, b] = &got[got.len() - 2..] else { panic!() };
    assert_eq!((a.tool, a.color, a.width), (b.tool, b.color, b.width));
    assert_eq!(b.color, red().style(InkTool::Pen).color);
    // what was chosen meanwhile is chosen still
    assert_eq!(ed.tool(), Tool::Eraser);
    assert_eq!(ed.style(InkTool::Pen), now.style(InkTool::Pen));
  }

  #[test]
  fn an_eraser_goes_on_erasing() {
    let mut opened = opened_notebook();
    let ed = &mut opened.editor;
    ed.set_tool(Tool::Pen).unwrap();
    let before = strokes(ed).len();
    ed.pointer_down(PointerKind::Pen, at(600.0, 500.0, 0)).unwrap();
    ed.pointer_move(&[at(600.0, 560.0, 16)]).unwrap();
    ed.pointer_up().unwrap();
    assert_eq!(strokes(ed).len(), before + 1);
    let how = kept(Tool::Eraser, Settings::default(), ed);
    how
      .go_on(ed, PointerKind::Pen, at(560.0, 530.0, 32), &Settings::default())
      .unwrap();
    ed.pointer_move(&[at(640.0, 530.0, 48)]).unwrap();
    ed.pointer_up().unwrap();
    assert_eq!(strokes(ed).len(), before);
    assert_eq!(ed.tool(), Tool::Pen);
  }

  /// Closed too early, it has selected something: going on closes the whole loop and moves nothing.
  #[test]
  fn a_lasso_goes_on_with_its_whole_path() {
    let mut opened = opened_notebook();
    let ed = &mut opened.editor;
    ed.set_tool(Tool::Pen).unwrap();
    for x in [610.0, 690.0] {
      ed.pointer_down(PointerKind::Pen, at(x, 520.0, 0)).unwrap();
      ed.pointer_move(&[at(x, 540.0, 16)]).unwrap();
      ed.pointer_up().unwrap();
    }
    ed.set_tool(Tool::Lasso).unwrap();
    ed.pointer_down(PointerKind::Pen, at(600.0, 500.0, 20)).unwrap();
    ed.pointer_move(&[at(600.0, 560.0, 30), at(700.0, 560.0, 40)]).unwrap();
    let how = kept(Tool::Lasso, Settings::default(), ed);
    ed.pointer_up().unwrap();
    how
      .go_on(ed, PointerKind::Pen, at(700.0, 560.0, 40), &Settings::default())
      .unwrap();
    assert_eq!(ed.lasso_path().map(<[_]>::len), Some(3));
    ed.pointer_move(&[at(700.0, 500.0, 50), at(600.0, 500.0, 60)]).unwrap();
    ed.pointer_up().unwrap();
    assert_eq!(ed.selection().len(), 2);

    // dragging what is selected goes on as that
    ed.pointer_down(PointerKind::Pen, at(650.0, 530.0, 70)).unwrap();
    ed.pointer_move(&[at(660.0, 530.0, 80)]).unwrap();
    let how = kept(Tool::Lasso, Settings::default(), ed);
    ed.pointer_up().unwrap();
    how
      .go_on(ed, PointerKind::Pen, at(660.0, 530.0, 80), &Settings::default())
      .unwrap();
    assert_eq!(ed.drag_offset(), Some(Point::ZERO));
    ed.pointer_cancel().unwrap();
    // what it moved is not selected any more: it selects nothing new
    ed.clear_selection();
    how
      .go_on(ed, PointerKind::Pen, at(660.0, 530.0, 80), &Settings::default())
      .unwrap();
    assert!(!ed.in_gesture());
  }

  #[test]
  fn a_text_click_is_not_repeated() {
    let mut opened = opened_notebook();
    let ed = &mut opened.editor;
    let how = kept(Tool::Text, Settings::default(), ed);
    how
      .go_on(ed, PointerKind::Mouse, at(600.0, 600.0, 0), &Settings::default())
      .unwrap();
    assert!(!ed.in_gesture());
    assert_eq!(ed.tool(), Tool::Pen);
  }
}
