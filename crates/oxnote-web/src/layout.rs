//! Where the parts around the page are (`oxnote_ui::layout`) for `web/shell.js`. What the first picture needs is in
//! `web/pkg/values.css` and `web/pkg/values.js`.

#[cfg(target_arch = "wasm32")]
mod page {
  use oxnote_ui::hint::By;
  use oxnote_ui::layout::{
    Input, List, Place, dragged, plan, row_has_room as ui_row_has_room, row_indent as ui_row_indent, toggled,
  };
  use oxnote_ui::targets::Targets;
  use wasm_bindgen::prelude::*;

  /// Left indent of a row at `depth` in a row that leaves `room` px for indent and title together.
  #[wasm_bindgen]
  pub fn row_indent(depth: u32, room: f32) -> f32 {
    ui_row_indent(depth as usize, room)
  }

  /// Whether a row can show more beside its title, which leaves it `room` px.
  #[wasm_bindgen]
  pub fn row_has_room(room: f32) -> bool {
    ui_row_has_room(room)
  }

  /// The window as it is now: its size, the text size (1 is the normal one), whether controls are sized for a finger,
  /// what the tools take of the width, what the bars take of the height, the page list beside the page and whether Sync
  /// is open.
  #[wasm_bindgen]
  pub struct Around(Input);

  #[wasm_bindgen]
  impl Around {
    #[wasm_bindgen(constructor)]
    #[allow(
      clippy::too_many_arguments,
      reason = "an object would have to be read field by field"
    )]
    pub fn new(
      width: f32,
      height: f32,
      text: f32,
      touch: bool,
      beside: f32,
      above: f32,
      open: bool,
      list: Option<f32>,
      panel: bool,
    ) -> Self {
      Self(Input {
        width,
        height,
        text,
        touch,
        beside,
        above,
        list: List {
          open,
          drawer: false,
          width: list,
        },
        panel,
      })
    }

    /// Whether the list has its place beside the page.
    pub fn list(&self) -> bool {
      plan(self.0).list.shown()
    }

    /// `data-place` of the panel, as in the style sheet.
    pub fn panel(&self) -> String {
      match plan(self.0).panel {
        Place::Closed => "",
        Place::Beside(_) => "beside",
        Place::Over(_) => "over",
        Place::Whole => "whole",
      }
      .into()
    }

    /// Whether the panel stays when the button of the list is pressed.
    pub fn stays(&self) -> bool {
      toggled(self.0).1
    }

    /// The width of the list when its edge is dragged to `to`.
    pub fn dragged(&self, to: f32) -> f32 {
      dragged(self.0, to)
    }
  }

  /// Whether controls are sized for a finger or a mouse ([`Targets`]).
  #[wasm_bindgen]
  pub struct PointerTargets(Targets);

  #[wasm_bindgen]
  impl PointerTargets {
    #[wasm_bindgen(constructor)]
    pub fn new(touch: bool) -> Self {
      Self(Targets::new(touch))
    }

    pub fn touch(&self) -> bool {
      self.0.touch()
    }

    pub fn pending(&self) -> bool {
      self.0.pending()
    }

    /// `by`: 0 mouse, 1 pen, 2 finger.
    pub fn see(&mut self, by: u8, pressed: bool) -> bool {
      let by = match by {
        1 => By::Pen,
        2 => By::Finger,
        _ => By::Mouse,
      };
      self.0.see(by, pressed)
    }

    pub fn settle(&mut self, pressed: bool) -> bool {
      self.0.settle(pressed)
    }
  }
}
