//! The platform-independent editing session of oxnote: a [`Editor`] owns a notebook [`Store`] (or a read-only
//! notebook), the open page, the tool, the selection and the undo history. Hosts feed pointer samples, keys and the
//! clock; the editor turns them into store operations and reports what to redraw as [`PageDelta`]s.
//! Design: `docs/superpowers/specs/2026-12-04-m4-editor-design.md`.
//!
//! [`Store`]: oxnote_store::Store

pub mod capability;
mod change;
mod editor;
mod geom;
mod hold;
mod marks;
pub mod pen;
pub mod queue;
pub mod route;
pub mod settings;
pub mod shortcuts;
mod text;
mod text_pointer;
mod textbox;
mod textline;
mod tool_keys;
mod words;

pub use editor::{
  Context, Dropped, Editor, EditorError, Item, PDF_PAGE_GAP, PageDelta, PageSnapshot, PdfInsert, PdfInserted,
  PdfReplacePlan, ShownBlock, TextLinesRequest, Tool, TreeEdit, TreeFacts, UndoBatch,
};
pub use geom::picks_up;
pub use oxnote_core::{TextBlockLines, TextBoxLine, TextHit};
pub use oxnote_ink::{InkStyle, PointerKind, Response, Sample, Tip, WetStroke, highlighter_text_color};
pub use queue::{CommandHost, CommandQueue, FlushResult, KeyGroup, QueuedCommand};
pub use route::{Button, Device, InputRouter, Press, Route, TouchMode};
pub use settings::{PRESSURE_OPTIONS, Presets, PressureOption, Settings, ToolSettings};
pub use text_pointer::{TextPointer, TextPress, TextSteps, TextUnit};
pub use textbox::{Motion, TextCaret, TextPos, TitleKey};
pub use tool_keys::{TAP_MS, ToolKeys};

/// Typing pause after which a text box's edits are written to the store.
pub const TEXT_COMMIT_MS: i64 = 500;
