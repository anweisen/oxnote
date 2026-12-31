//! Where the parts around the page are (`oxnote_ui::layout`) for `web/shell.js`. What the first picture needs is in
//! `web/pkg/values.css` and `web/pkg/values.js`.

#[cfg(target_arch = "wasm32")]
mod page {
  use oxnote_ui::layout::{Input, List, Place, dragged, plan, toggled};
  use wasm_bindgen::prelude::*;

  /// The window as it is now: its size, the text size (1 is the normal one), what the tools take of the width, what the
  /// bars take of the height, the page list beside the page and whether Sync is open.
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
}
