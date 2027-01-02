//! The keys of the tools: tapped, the tool stays; held, it is lent and the one from before comes back. The tool changes
//! at once when the key goes down, nothing waits to see which of the two it is. Cases: `contracts/tool-keys.json`.
//!
//! The answers name the tool to select (`None` in them is the hand). A stroke in progress keeps the tool it began with:
//! that is the editor's part ([`crate::Editor::set_tool`]).

use oxnote_ink::PointerKind;

use crate::Tool;

/// A key down for longer than this (ms) was held, not tapped: the time after which Photoshop, too, gives the tool from
/// before back (its "spring-loaded" tools, 200 ms by default). A tap takes about 100 ms.
pub const TAP_MS: u32 = 200;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Held {
  tool: Tool,
  /// The tool selected before the first of the keys that are down.
  before: Option<Tool>,
  since: u32,
  /// Something was drawn, erased, selected or typed with it, or it is the second key: letting go gives the tool back.
  lent: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ToolKeys {
  held: Option<Held>,
  /// The tool to give back once nothing keeps the other one any more.
  later: Option<Option<Tool>>,
  /// The text tool is lent for a text box that a menu was asked for in ([`ToolKeys::picked`]).
  picked: bool,
}

impl ToolKeys {
  /// The key of `tool` went down while `selected` was the tool. Key repeat is not to be told. `keeps` as in
  /// [`ToolKeys::release`]: the key does nothing then.
  pub fn press(&mut self, tool: Tool, selected: Option<Tool>, keeps: bool, t_ms: u32) -> Option<Tool> {
    if keeps {
      return None;
    }
    let last = self.held;
    // a tool that waited for the end of a drag or a text box is the user's own, `selected` was lent
    let waited = self.later.take();
    self.picked = false;
    self.held = Some(Held {
      tool,
      before: last.map(|h| h.before).or(waited).unwrap_or(selected),
      since: t_ms,
      // the same key again: its release got lost
      lent: last.is_some_and(|h| h.tool != tool),
    });
    (selected != Some(tool)).then_some(tool)
  }

  /// The key of `tool` was let go. `keeps`: another tool would end what is being done now (a text box is open, a
  /// selection is dragged), so it waits for [`ToolKeys::freed`].
  pub fn release(&mut self, tool: Tool, t_ms: u32, keeps: bool) -> Option<Option<Tool>> {
    let held = self.held.take_if(|h| h.tool == tool)?;
    // the clock may wrap
    let tapped = !held.lent && t_ms.wrapping_sub(held.since) <= TAP_MS;
    if tapped { None } else { self.back(held, keeps) }
  }

  /// The window lost the focus: the release goes elsewhere.
  pub fn blur(&mut self, keeps: bool) -> Option<Option<Tool>> {
    let held = self.held.take()?;
    self.back(held, keeps)
  }

  fn back(&mut self, held: Held, keeps: bool) -> Option<Option<Tool>> {
    let back = Some(held.before).filter(|b| *b != Some(held.tool));
    match keeps {
      true => {
        self.later = back;
        None
      }
      false => back,
    }
  }

  /// A pointer began something with the tool.
  pub fn used(&mut self) {
    if let Some(held) = &mut self.held {
      held.lent = true;
    }
  }

  /// A tool was chosen another way, such as in the toolbar: it stays.
  pub fn chosen(&mut self) {
    *self = Self::default();
  }

  /// Whatever tool was `selected`, text was picked for a menu ([`crate::Editor::text_pick`]): the text tool is lent
  /// until its box closes, as with its key held.
  pub fn picked(&mut self, selected: Option<Tool>) -> Option<Tool> {
    if selected == Some(Tool::Text) {
      return None;
    }
    self.picked = true;
    self.later = Some(selected);
    Some(Tool::Text)
  }

  /// The tool that a press of `kind` is for; `inside`: in the open text box. Another one than `selected` if the text tool
  /// is there for picked text only: then the box closes before the press. A pen always writes (M10-6), also on that text.
  pub fn tool_for(&self, selected: Option<Tool>, kind: PointerKind, inside: bool) -> Option<Tool> {
    let writes = matches!(kind, PointerKind::Pen | PointerKind::Eraser);
    match self.later {
      Some(back) if self.picked && (writes || !inside) => back,
      _ => selected,
    }
  }

  /// The text box is closed or the drag is over: the tool that waited for that.
  pub fn freed(&mut self) -> Option<Option<Tool>> {
    self.picked = false;
    self.later.take()
  }

  /// Whether a tool waits for [`ToolKeys::freed`].
  pub fn waits(&self) -> bool {
    self.later.is_some()
  }

  /// Whether the key of `tool` is down: its repeat is no text, also in the box it opened.
  pub fn holds(&self, tool: Tool) -> bool {
    self.held.is_some_and(|h| h.tool == tool)
  }
}
