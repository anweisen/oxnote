//! Strings shared by the shells. Diagnostic details from libraries and file names pass through unchanged.

use std::borrow::Cow;

use oxnote_editor::shortcuts::{Action, Cap, Combo, Group, Key};
use oxnote_editor::{Dropped, EditorError, Response, Tool, settings::InkColor};
use oxnote_import_one::ImportError;
use oxnote_pdf::PdfError;
use oxnote_store::{AssetProblem, ConflictKind, FOLDER_FORMAT, KeyError, Level, StatusLine, StoreError, SyncStatus};
use uuid::Uuid;

use crate::{Lang, msg};

pub fn color(lang: Lang, color: InkColor) -> &'static str {
  match color.name {
    "black" => msg::color_black(lang),
    "dark_grey" => msg::color_dark_grey(lang),
    "blue" => msg::color_blue(lang),
    "light_blue" => msg::color_light_blue(lang),
    "green" => msg::color_green(lang),
    "red" => msg::color_red(lang),
    "orange" => msg::color_orange(lang),
    "purple" => msg::color_purple(lang),
    "yellow" => msg::color_yellow(lang),
    "pink" => msg::color_pink(lang),
    other => other,
  }
}

pub fn pressure(lang: Lang, response: Response) -> &'static str {
  match response {
    Response::Off => msg::pressure_off(lang),
    Response::Normal => msg::pressure_normal(lang),
    Response::Strong => msg::pressure_strong(lang),
  }
}

pub fn pressure_description(lang: Lang, response: Response) -> &'static str {
  match response {
    Response::Off => msg::pressure_off_description(lang),
    Response::Normal => msg::pressure_normal_description(lang),
    Response::Strong => msg::pressure_strong_description(lang),
  }
}

pub fn dropped(lang: Lang, d: Dropped) -> Option<String> {
  match (d.texts, d.strokes) {
    (0, 0) => None,
    (_, 0) => Some(msg::dropped_text(lang).into()),
    (0, n) => Some(msg::dropped_strokes(lang, n as u64)),
    (_, n) => Some(msg::dropped_both(lang, n as u64)),
  }
}

pub fn tool(lang: Lang, tool: Option<Tool>) -> &'static str {
  match tool {
    None => msg::tool_hand(lang),
    Some(Tool::Pen) => msg::tool_pen(lang),
    Some(Tool::Pencil) => msg::tool_pencil(lang),
    Some(Tool::Highlighter) => msg::tool_marker(lang),
    Some(Tool::Eraser) => msg::tool_eraser(lang),
    Some(Tool::Lasso) => msg::tool_lasso(lang),
    Some(Tool::Text) => msg::tool_text(lang),
  }
}

/// The width of a pen as its preset has it.
pub fn width(lang: Lang, mm: f32) -> String {
  msg::pen_width(lang, &mm.to_string().replace('.', msg::decimal_separator(lang)))
}

/// The name of a row in the list of shortcuts.
pub fn shortcut(lang: Lang, action: Action) -> &'static str {
  match action {
    Action::Pen | Action::Pencil | Action::Highlighter | Action::Eraser | Action::Lasso | Action::Text => {
      tool(lang, action.tool())
    }
    Action::Hand => tool(lang, None),
    Action::OpenFile => msg::cmd_open_file(lang),
    Action::OpenFolder => msg::cmd_open_folder(lang),
    Action::NewPage => msg::new_page(lang),
    Action::NewSubpage => msg::new_subpage(lang),
    Action::RenameEntry => msg::shortcut_rename(lang),
    Action::DeleteEntry => msg::shortcut_delete(lang),
    Action::Save => msg::save(lang),
    Action::Undo => msg::cmd_undo(lang),
    Action::Redo => msg::cmd_redo(lang),
    Action::DeleteSelection => msg::delete_selection(lang),
    // one row for both
    Action::Bold | Action::Italic => msg::bold_italic(lang),
    Action::Cut => msg::cut(lang),
    Action::Copy => msg::copy(lang),
    Action::Paste => msg::paste(lang),
    Action::FitWidth => msg::cmd_fit_width(lang),
    Action::Zoom => msg::zoom(lang),
    Action::Pan => msg::pan(lang),
    Action::ScrollSideways => msg::scroll_sideways(lang),
    Action::ContextMenu => msg::context_menu(lang),
    Action::Settings => msg::settings(lang),
    Action::SearchSettings => msg::search_the_settings(lang),
    Action::Trace => msg::frame_trace(lang),
  }
}

/// What the search of the settings finds a row by, beside its name.
pub fn shortcut_words(lang: Lang, action: Action) -> &'static str {
  match action {
    Action::Highlighter => msg::words_highlighter(lang),
    Action::Pen | Action::Pencil | Action::Eraser | Action::Lasso | Action::Text => msg::words_tool(lang),
    Action::Hand | Action::Pan => msg::words_pan(lang),
    Action::OpenFile | Action::OpenFolder => msg::words_open(lang),
    Action::NewPage => msg::words_add(lang),
    Action::NewSubpage => msg::words_add_child(lang),
    Action::RenameEntry => msg::words_rename(lang),
    Action::DeleteEntry => msg::words_delete(lang),
    Action::Save => msg::words_save(lang),
    Action::Undo => msg::words_undo(lang),
    Action::Redo => msg::words_redo(lang),
    Action::DeleteSelection => msg::words_delete_selection(lang),
    // not listed
    Action::Cut | Action::Copy | Action::Paste => "",
    Action::Bold | Action::Italic => msg::words_format(lang),
    Action::FitWidth => msg::words_fit(lang),
    Action::Zoom => msg::words_zoom(lang),
    Action::ScrollSideways => msg::words_sideways(lang),
    Action::ContextMenu => msg::words_context(lang),
    Action::Settings => msg::words_settings(lang),
    Action::SearchSettings => msg::words_find(lang),
    Action::Trace => msg::words_trace(lang),
  }
}

pub fn shortcut_group(lang: Lang, group: Group) -> &'static str {
  match group {
    Group::Tools => msg::tools(lang),
    Group::General => msg::general(lang),
  }
}

/// What stands on a key cap.
pub fn key(lang: Lang, mac: bool, cap: Cap) -> Cow<'static, str> {
  Cow::Borrowed(match cap {
    Cap::Ctrl if mac => msg::key_command(lang),
    Cap::Ctrl => msg::key_ctrl(lang),
    Cap::Alt if mac => msg::key_mac_alt(lang),
    Cap::Alt => msg::key_alt(lang),
    Cap::Shift if mac => msg::key_mac_shift(lang),
    Cap::Shift => msg::key_shift(lang),
    Cap::Key(Key::Char(c)) => return Cow::Owned(c.to_uppercase().collect()),
    Cap::Key(Key::Space) => msg::key_space(lang),
    Cap::Key(Key::Delete) => msg::key_delete(lang),
    Cap::Key(Key::Backspace) => msg::key_backspace(lang),
    Cap::Key(Key::F2) => "F2",
    Cap::Key(Key::F10) => "F10",
    Cap::Key(Key::ContextMenu) => msg::key_context_menu(lang),
    Cap::Key(Key::Wheel) => msg::key_wheel(lang),
    Cap::Key(Key::Drag) => msg::key_drag(lang),
    Cap::Key(Key::Middle) => msg::key_middle(lang),
  })
}

/// A combination in a sentence.
pub fn keys(lang: Lang, mac: bool, combo: Combo) -> String {
  combo
    .caps()
    .map(|cap| key(lang, mac, cap))
    .collect::<Vec<_>>()
    .join("+")
}

/// The web notice accumulates losses across several edits.
pub fn dropped_changes(lang: Lang, count: usize) -> String {
  msg::dropped_changes(lang, count as u64)
}

pub fn store_error(lang: Lang, error: &StoreError) -> String {
  use StoreError::*;
  match error {
    Io { path, source } => msg::store_io(
      lang,
      msg::StoreIo {
        path,
        source: &source.to_string(),
      },
    ),
    NotANotebook => msg::store_not_notebook(lang).into(),
    BadHeader(s) => msg::store_header(lang, s),
    UnsupportedFormat(n) => msg::store_format(
      lang,
      msg::StoreFormat {
        found: (*n).into(),
        expected: FOLDER_FORMAT.into(),
      },
    ),
    AnotherNotebook => msg::store_another(lang).into(),
    MissingHeader => msg::store_missing(lang).into(),
    AlreadyExists => msg::store_exists(lang).into(),
    InvalidOp(s) => msg::store_invalid(lang, s),
    OwnLogUnreadable => msg::store_log(lang).into(),
    ReadOnly => msg::store_read_only(lang).into(),
    Cache(s) => msg::store_cache(lang, s),
    Json(e) => e.to_string(),
  }
}

pub fn pdf_error(lang: Lang, error: &PdfError) -> String {
  use PdfError::*;
  match error {
    Invalid => msg::pdf_invalid(lang).into(),
    Encrypted => msg::pdf_encrypted(lang).into(),
    NoSuchPage { index, count } => msg::pdf_page(
      lang,
      msg::PdfPage {
        index: (*index).into(),
        n: (*count).into(),
      },
    ),
    BadPageSize { index } => msg::pdf_size(lang, (*index).into()),
    TooLarge { width, height } => msg::pdf_large(
      lang,
      msg::PdfLarge {
        width: *width,
        height: *height,
      },
    ),
    BadRequest(s) => msg::pdf_request(lang, s),
    Panicked(s) => msg::pdf_failed(lang, s),
  }
}

pub fn editor_error(lang: Lang, error: &EditorError) -> String {
  use EditorError::*;
  match error {
    ReadOnly => msg::editor_read_only(lang).into(),
    NoPage => msg::editor_no_page(lang).into(),
    NoSuchPage(id) => msg::editor_page(lang, &id.to_string()),
    NoText => msg::editor_no_text(lang).into(),
    NoSuchBlock(id) => msg::editor_block(lang, &id.to_string()),
    Store(e) => store_error(lang, e),
    Key(KeyError::Invalid(k)) => msg::key_invalid(lang, &format!("{k:?}")),
    Key(KeyError::NotOrdered(a, b)) => msg::key_order(
      lang,
      msg::KeyOrder {
        a: &format!("{a:?}"),
        b: &format!("{b:?}"),
      },
    ),
    Key(KeyError::Exhausted) => msg::key_exhausted(lang).into(),
    Pdf(e) => pdf_error(lang, e),
    NoSuchDocument(id) => msg::editor_document(lang, &id.to_string()),
    MissingAsset(id) => msg::editor_asset(lang, &id.to_string()),
    StalePlan => msg::editor_stale(lang).into(),
    NoSuchEntry(_) => msg::editor_entry(lang).into(),
    EmptyName => msg::editor_name(lang).into(),
    CannotIndent => msg::editor_indent(lang).into(),
    CannotOutdent => msg::editor_outdent(lang).into(),
    TooDeep => msg::editor_depth(lang).into(),
    Changed => msg::editor_changed(lang).into(),
    NotStored => msg::editor_not_stored(lang).into(),
  }
}

pub fn import_error(lang: Lang, e: &ImportError) -> String {
  match e {
    ImportError::Parse { .. } | ImportError::Io(..) => e.to_string(),
    ImportError::ParserPanic { path, message } => msg::import_parser(
      lang,
      msg::ImportParser {
        path: &path.to_string_lossy(),
        error: message,
      },
    ),
    ImportError::NoReadableSections { path, failures } => msg::import_no_sections(
      lang,
      msg::ImportNoSections {
        path: &path.to_string_lossy(),
        errors: &failures
          .iter()
          .map(|e| import_error(lang, e))
          .collect::<Vec<_>>()
          .join("; "),
      },
    ),
    ImportError::NoBackupForDate { path, date } => msg::import_backup(
      lang,
      msg::ImportBackup {
        path: &path.to_string_lossy(),
        date: &date.to_string(),
      },
    ),
    ImportError::Unsupported(path) => msg::import_unsupported(lang, &path.to_string_lossy()),
    ImportError::NonUtf8Path(path) => msg::import_path(lang, &path.to_string_lossy()),
    ImportError::InvalidPath { path, reason } => msg::import_invalid(lang, msg::ImportInvalid { path, reason }),
    ImportError::MissingAsset(hash) => msg::import_missing(lang, &hash.to_string()),
  }
}

pub fn sync_summary(lang: Lang, s: &SyncStatus) -> String {
  let mut status = match s.problems() {
    0 => msg::sync_ok(lang, s.devices.len() as u64),
    n => msg::sync_problems(lang, n as u64),
  };
  let lost = s.conflict_count.saturating_sub(s.merged_count);
  if lost > 0 {
    status = msg::sync_lost(
      lang,
      msg::SyncLost {
        status: &status,
        n: lost,
      },
    );
  }
  if s.merged_count > 0 {
    status = msg::sync_merged(
      lang,
      msg::SyncMerged {
        status: &status,
        merged: s.merged_count,
      },
    );
  }
  status
}

fn short(id: Uuid) -> String {
  format!("{:08x}", id.as_fields().0)
}

/// Pass the same store's header_error() so a header failure retains its type.
pub fn sync_lines(lang: Lang, s: &SyncStatus, header_error: Option<&StoreError>) -> Vec<StatusLine> {
  let mut out = Vec::new();
  for d in &s.devices {
    let name = if d.this_device {
      msg::sync_this(lang).into()
    } else {
      msg::sync_device(lang, &short(d.device))
    };
    let text = match (d.ops, d.last_seq) {
      (0, _) | (_, None) => msg::sync_empty(lang, &name),
      (n, Some(seq)) => msg::sync_ops(lang, msg::SyncOps { name: &name, n, seq }),
    };
    out.push(StatusLine { level: Level::Ok, text });
  }
  let mut problem = |text| {
    out.push(StatusLine {
      level: Level::Problem,
      text,
    })
  };
  let header = |path: &str| !s.writable && path == "oxnote.json";
  if !s.writable {
    let reason = match header_error {
      None => msg::sync_log(lang).into(),
      Some(StoreError::MissingHeader) => msg::sync_header(lang).into(),
      Some(e) => store_error(lang, e),
    };
    problem(msg::sync_paused(lang, &reason));
  }
  for d in &s.devices {
    for &(a, b) in &d.missing {
      let id = &short(d.device);
      problem(if a == b {
        msg::sync_one_gap(lang, msg::SyncOneGap { id, seq: a })
      } else {
        msg::sync_gap(lang, msg::SyncGap { id, a, b })
      });
    }
  }
  let count = |ranges: &[(u64, u64)]| ranges.iter().map(|(a, b)| b - a + 1).sum();
  for d in &s.devices {
    if !d.clashes.is_empty() {
      problem(msg::sync_clash(
        lang,
        msg::SyncClash {
          id: &short(d.device),
          n: count(&d.clashes),
        },
      ));
    }
  }
  for d in &s.devices {
    for path in &d.placeholders {
      problem(msg::sync_placeholder(lang, path));
    }
  }
  for d in &s.devices {
    for path in &d.torn {
      problem(msg::sync_torn(lang, path));
    }
  }
  for d in &s.devices {
    for (path, line) in &d.broken {
      problem(msg::sync_broken(lang, msg::SyncBroken { path, line: *line }));
    }
  }
  for d in &s.devices {
    if !d.skipped.is_empty() {
      problem(msg::sync_skipped_ops(
        lang,
        msg::SyncSkippedOps {
          id: &short(d.device),
          n: count(&d.skipped),
        },
      ));
    }
  }
  for u in &s.unreadable {
    if !header(&u.path) {
      problem(msg::sync_unreadable(
        lang,
        msg::SyncUnreadable {
          path: &u.path,
          error: &u.error,
        },
      ));
    }
  }
  for a in &s.missing_assets {
    problem(match &a.problem {
      AssetProblem::Absent => msg::asset_missing(lang, &a.path),
      AssetProblem::Placeholder => msg::asset_placeholder(lang, &a.path),
      AssetProblem::Incomplete { have, want } => msg::asset_incomplete(
        lang,
        msg::AssetIncomplete {
          path: &a.path,
          have: *have,
          want: *want,
        },
      ),
      AssetProblem::Unreadable(e) => msg::asset_unreadable(
        lang,
        msg::AssetUnreadable {
          path: &a.path,
          error: e,
        },
      ),
    });
  }
  let mut info = |text| {
    out.push(StatusLine {
      level: Level::Info,
      text,
    })
  };
  for c in &s.conflicts {
    let mut item = short(c.item);
    if let Some(field) = &c.field {
      item.push(' ');
      item.push_str(field);
    }
    let item = item.as_str();
    let winner = &short(c.winner.device);
    let loser = &short(c.loser.device);
    info(match c.kind {
      ConflictKind::Overwritten => msg::sync_overwritten(lang, msg::SyncOverwritten { item, winner, loser }),
      ConflictKind::DeleteWon => msg::sync_delete(lang, msg::SyncDelete { item, winner, loser }),
      ConflictKind::TextMerged => msg::sync_typing(lang, msg::SyncTyping { item, winner, loser }),
      ConflictKind::TextReplaced => msg::sync_replaced(lang, msg::SyncReplaced { item, winner, loser }),
    });
  }
  let earlier = s.conflict_count.saturating_sub(s.conflicts.len() as u64);
  if earlier > 0 {
    info(msg::sync_earlier(lang, earlier));
  }
  out
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::path::PathBuf;

  #[test]
  fn the_width_of_a_pen_has_the_decimal_separator_of_the_language() {
    let said = |lang| [0.35, 0.5, 1.0, 10.25].map(|mm| width(lang, mm));
    assert_eq!(said(Lang::En), ["0.35 mm", "0.5 mm", "1 mm", "10.25 mm"]);
    assert_eq!(said(Lang::De), ["0,35 mm", "0,5 mm", "1 mm", "10,25 mm"]);
  }

  #[test]
  fn english_import_errors_read_like_the_importer() {
    use oxnote_core::ContentHash;
    use oxnote_import_one::{BackupDate, ImportError::*};
    let path = || PathBuf::from("a/b.one");
    let io = || Io(path(), std::io::ErrorKind::NotFound.into());
    let date: BackupDate = "2026-01-02".parse().unwrap();
    for e in [
      io(),
      ParserPanic {
        path: path(),
        message: "x".into(),
      },
      NoReadableSections {
        path: path(),
        failures: vec![io(), Unsupported(path())],
      },
      NoBackupForDate { path: path(), date },
      Unsupported(path()),
      NonUtf8Path(path()),
      InvalidPath {
        path: "../x".into(),
        reason: "leaves it",
      },
      MissingAsset(ContentHash::of(b"x")),
    ] {
      assert_eq!(import_error(Lang::En, &e), e.to_string());
    }
  }
}
