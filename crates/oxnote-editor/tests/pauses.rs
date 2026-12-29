//! Each way to edit against each reason that pauses writing: nothing goes into the folder, nothing the user did is lost
//! or stored twice, and what cannot wait says why.

mod common;

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use common::{BOX, Ed, PAGE, SECTION, copy_of, device, files, folder, written};
use oxnote_core::{BlockContent, NotebookId, Point, SectionEntry};
use oxnote_editor::{Editor, EditorError, Item, PdfInsert, PointerKind, Sample, Tool, TreeEdit};
use oxnote_pdf::testpdf;
use oxnote_store::{FOLDER_FORMAT, Installation, Lock, MemoryInstallation, MemoryStorage, OwnLog, Store};
use uuid::Uuid;

const HEADER: &str = "oxnote.json";
const LOG: &str = "log/00000000-0000-0000-0000-000000000001/00000000.jsonl";
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n0123456789";

// ---- pauses

const FREE: u8 = 0;
const BUSY: u8 = 1;
const FAILS: u8 = 2;

/// An installation whose writer lock another process has, or that cannot be asked for.
#[derive(Clone)]
struct Locks {
  inner: MemoryInstallation,
  state: Arc<AtomicU8>,
}

impl Installation for Locks {
  fn device(&self) -> Option<Uuid> {
    self.inner.device()
  }
  fn replace_device(&mut self, old: Option<Uuid>, new: Uuid) -> io::Result<Uuid> {
    self.inner.replace_device(old, new)
  }
  fn forget(&mut self, device: Uuid) -> io::Result<()> {
    self.inner.forget(device)
  }
  fn logs(&self, notebook: NotebookId) -> std::collections::BTreeMap<Uuid, OwnLog> {
    self.inner.logs(notebook)
  }
  fn write_log(&mut self, notebook: NotebookId, device: Uuid, log: &OwnLog) -> io::Result<()> {
    self.inner.write_log(notebook, device, log)
  }
  fn knows(&self, notebook: NotebookId, device: Uuid) -> bool {
    self.inner.knows(notebook, device)
  }
  fn lock(&mut self, notebook: NotebookId, device: Uuid) -> io::Result<Lock> {
    match self.state.load(Ordering::Relaxed) {
      BUSY => Ok(Lock::Busy),
      FAILS => Err(io::Error::other("no lock")),
      _ => self.inner.lock(notebook, device),
    }
  }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pause {
  OwnLogUnreadable,
  HeaderMissing,
  NewerFormat,
  AnotherNotebook,
  HalfHeader,
  /// A clone wrote as this device, and no lock can be had for the id that is to replace it.
  LockFails,
  /// The same, and other processes have every id: the store goes read-only.
  LockTaken,
}

const PAUSES: [Pause; 7] = [
  Pause::OwnLogUnreadable,
  Pause::HeaderMissing,
  Pause::NewerFormat,
  Pause::AnotherNotebook,
  Pause::HalfHeader,
  Pause::LockFails,
  Pause::LockTaken,
];

struct Bench {
  ed: Ed,
  lock: Arc<AtomicU8>,
  header: Vec<u8>,
  profile: MemoryInstallation,
}

impl Bench {
  /// The page of [`written`] with two strokes on it.
  fn new() -> Self {
    let inner = MemoryInstallation::new(device(1));
    let start = written(inner.clone());
    let lock = Arc::new(AtomicU8::new(FREE));
    let state = lock.clone();
    let mut ed = common::open(
      start,
      Locks {
        inner: inner.clone(),
        state,
      },
    );
    ed.set_tool(Tool::Pen).unwrap();
    pen(&mut ed, 200.0);
    ed.pointer_up().unwrap();
    pen(&mut ed, 240.0);
    ed.pointer_up().unwrap();
    ed.take_delta();
    let header = files(&ed).files()[HEADER].clone();
    Self {
      ed,
      lock,
      header,
      profile: inner,
    }
  }

  fn begin(&mut self, pause: Pause) {
    let changed = |s: &str| Some(s.as_bytes().to_vec());
    let text = String::from_utf8(self.header.clone()).unwrap();
    let header = match pause {
      Pause::HeaderMissing => None,
      Pause::NewerFormat => {
        let (now, newer) = (
          format!("\"format\":{FOLDER_FORMAT}"),
          format!("\"format\":{}", FOLDER_FORMAT + 1),
        );
        assert!(text.contains(&now), "{text}");
        changed(&text.replace(&now, &newer))
      }
      Pause::AnotherNotebook => {
        let other = Store::create(MemoryStorage::new(), NotebookId::new(), device(9)).unwrap();
        Some(other.storage().files()[HEADER].clone())
      }
      Pause::HalfHeader => changed(&text[..text.len() / 2]),
      _ => Some(self.header.clone()),
    };
    match pause {
      Pause::OwnLogUnreadable => folder(&mut self.ed).away = Some(format!("log/{}", device(1))),
      Pause::LockFails => self.lock.store(FAILS, Ordering::Relaxed),
      Pause::LockTaken => self.lock.store(BUSY, Ordering::Relaxed),
      _ => {}
    }
    // a copy of the profile writes on in this log
    let clone = matches!(pause, Pause::LockFails | Pause::LockTaken).then(|| {
      let mut clone = common::open(files(&self.ed), copy_of(&self.profile));
      let new = TreeEdit::NewSection {
        parent: None,
        after: None,
        name: "clone".into(),
      };
      clone.tree_edit(new).unwrap();
      files(&clone).files()[LOG].clone()
    });
    let files = &mut folder(&mut self.ed).files;
    match header {
      Some(h) => files.put(HEADER, h),
      None => drop(files.delete(HEADER)),
    }
    if let Some(clone) = clone {
      files.put(LOG, clone);
    }
  }

  fn end(&mut self) {
    self.lock.store(FREE, Ordering::Relaxed);
    let header = self.header.clone();
    let folder = folder(&mut self.ed);
    folder.away = None;
    folder.files.put(HEADER, header);
    if self.ed.store().unwrap().is_read_only() {
      let retried = self.ed.refresh_with(|s| s.retry_writing().map(usize::from));
      retried.unwrap();
    }
  }
}

fn is_pause(e: &EditorError) -> bool {
  matches!(e, EditorError::Store(e) if e.is_pause())
}

// ---- edits

fn at(x: f32, y: f32, i: usize) -> Sample {
  Sample::with_pressure(x, y, 0.5, i as u32 * 8)
}

/// A wavy line at `y`, the pen still down.
fn pen(ed: &mut Ed, y: f32) {
  let wave = |i: usize| at(100.0 + i as f32 * 5.0, y + (i % 2) as f32 * 3.0, i);
  ed.pointer_down(PointerKind::Pen, wave(0)).unwrap();
  ed.pointer_move(&(1..12).map(wave).collect::<Vec<_>>()).unwrap();
}

fn first_stroke(ed: &Ed) -> Item {
  let page = ed.page().unwrap();
  let mut strokes = page.blocks.iter().filter_map(|b| match &b.content {
    BlockContent::Ink(ink) => Some(Item::Stroke(b.id, ink.strokes[0].id)),
    _ => None,
  });
  strokes.next().unwrap()
}

type Step = fn(&mut Ed) -> Result<(), EditorError>;

struct Edit {
  name: &'static str,
  /// What comes before the pause.
  before: fn(&mut Ed),
  end: Step,
  /// It waits and is stored by itself. Others are refused and the user does them again.
  waits: bool,
}

fn no_step(_: &mut Ed) {}

fn edits() -> Vec<Edit> {
  let edit = |name, before, end, waits| Edit {
    name,
    before,
    end,
    waits,
  };
  vec![
    edit("pen", |ed| pen(ed, 300.0), |ed| ed.pointer_up(), true),
    edit(
      "highlighter",
      |ed| {
        ed.set_tool(Tool::Highlighter).unwrap();
        pen(ed, 300.0);
      },
      |ed| ed.pointer_up(),
      true,
    ),
    edit(
      "shape",
      |ed| {
        ed.pointer_down(PointerKind::Pen, at(100.0, 300.0, 0)).unwrap();
        let line = |i: usize| at(100.0 + i as f32 * 5.0, 300.0 + (i as f32 * 0.7).sin() * 0.5, i);
        ed.pointer_move(&(1..34).map(line).collect::<Vec<_>>()).unwrap();
        ed.pointer_rested(450).unwrap();
        assert!(ed.snapped());
      },
      |ed| ed.pointer_up(),
      true,
    ),
    edit(
      "erase",
      |ed| {
        ed.set_tool(Tool::Eraser).unwrap();
        ed.pointer_down(PointerKind::Pen, at(120.0, 180.0, 0)).unwrap();
      },
      |ed| {
        let moved = ed.pointer_move(&[at(120.0, 220.0, 1)]);
        let more = ed.pointer_move(&[at(120.0, 260.0, 2)]);
        moved.and(more).and(ed.pointer_up())
      },
      true,
    ),
    edit(
      "lasso move",
      |ed| {
        ed.set_tool(Tool::Lasso).unwrap();
        let item = first_stroke(ed);
        ed.select(vec![item]);
        ed.pointer_down(PointerKind::Pen, at(120.0, 201.0, 0)).unwrap();
        ed.pointer_move(&[at(160.0, 501.0, 1)]).unwrap();
        assert!(ed.drag_offset().is_some());
      },
      |ed| ed.pointer_up(),
      true,
    ),
    edit(
      "text",
      |ed| {
        ed.set_tool(Tool::Text).unwrap();
        ed.text_click(BOX).unwrap();
      },
      |ed| {
        ed.text_insert("typed ")?;
        ed.text_blur()
      },
      true,
    ),
    edit(
      "paste text",
      |ed| {
        ed.set_tool(Tool::Text).unwrap();
        ed.text_click(Point::new(30.0, 500.0)).unwrap();
      },
      |ed| {
        ed.text_paste("pasted\nlines")?;
        ed.text_blur()
      },
      true,
    ),
    edit(
      "image",
      no_step,
      |ed| {
        ed.insert_image(PNG, (40, 40), Point::new(10.0, 600.0), 100.0, None)
          .map(drop)
      },
      false,
    ),
    edit(
      "PDF",
      no_step,
      |ed| {
        let at = Point::new(10.0, 700.0);
        ed.insert_pdf(&testpdf::lecture_v1(), at, PdfInsert::default())
          .map(drop)
      },
      false,
    ),
    edit(
      "tree rename",
      no_step,
      |ed| {
        let (id, name) = (PAGE.0, "renamed".to_string());
        ed.tree_edit(TreeEdit::Rename { id, name }).map(drop)
      },
      false,
    ),
    edit(
      "tree new page",
      no_step,
      |ed| ed.tree_edit(TreeEdit::NewPage(SECTION)).map(drop),
      false,
    ),
    edit(
      "delete selection",
      |ed| {
        let item = first_stroke(ed);
        ed.select(vec![item]);
      },
      |ed| ed.delete_selection(),
      false,
    ),
    edit("undo", no_step, |ed| ed.undo().map(drop), false),
    edit(
      "redo",
      |ed| assert!(ed.undo().unwrap()),
      |ed| ed.redo().map(drop),
      false,
    ),
  ]
}

/// What there is without the ids, which differ from run to run.
fn shown(ed: &Ed) -> Vec<String> {
  let notebook = ed.notebook();
  let mut out = Vec::new();
  for entry in &notebook.entries {
    let SectionEntry::Section(s) = entry else { continue };
    if s.id != SECTION {
      continue;
    }
    for p in &s.pages {
      out.push(format!("page {}", p.title));
      for b in &p.blocks {
        let what = match &b.content {
          BlockContent::Ink(ink) => {
            let points = ink
              .strokes
              .iter()
              .map(|s| (s.tool, s.points.len(), s.points.first().map(|p| (p.x, p.y))));
            format!("{:?}", points.collect::<Vec<_>>())
          }
          BlockContent::Text(t) => t.plain_text(),
          BlockContent::Image(_) => "image".into(),
          _ => "other".into(),
        };
        out.push(format!("{:?} {what}", b.position));
      }
    }
  }
  out
}

#[test]
fn no_pause_loses_or_doubles_an_edit() {
  for edit in edits() {
    let mut plain = Bench::new();
    let start = shown(&plain.ed);
    (edit.before)(&mut plain.ed);
    (edit.end)(&mut plain.ed).unwrap();
    let wanted = shown(&plain.ed);
    let undo = plain.ed.undo_len();
    assert!(wanted != start || edit.name == "redo", "{}", edit.name);

    for pause in PAUSES {
      // whether a refresh noticed the pause before the edit ends
      for noticed in [false, true] {
        let what = format!("{} during {pause:?}, noticed: {noticed}", edit.name);
        let mut b = Bench::new();
        (edit.before)(&mut b.ed);
        b.begin(pause);
        if noticed {
          let _ = b.ed.refresh();
          assert!(b.ed.store().unwrap().pause_reason().is_some(), "{what}");
        }
        let folder = files(&b.ed);
        let ended = (edit.end)(&mut b.ed);
        assert!(ended.as_ref().is_err_and(is_pause), "{what}: {ended:?}");
        for _ in 0..2 {
          let _ = b.ed.refresh();
          let _ = b.ed.tick(100_000);
        }
        assert_eq!(files(&b.ed).files(), folder.files(), "{what}: written");
        assert_eq!(b.ed.has_pending_input(), edit.waits, "{what}");
        if edit.name == "delete selection" {
          assert_eq!(b.ed.selection().len(), 1, "{what}: to delete it again");
        }

        b.end();
        b.ed.refresh().unwrap();
        if !edit.waits {
          (edit.end)(&mut b.ed).unwrap();
        } else {
          b.ed.text_blur().unwrap();
        }
        assert_eq!(shown(&b.ed), wanted, "{what}");
        assert!(!b.ed.has_pending_input(), "{what}");
        b.ed.refresh().unwrap();
        assert_eq!(shown(&b.ed), wanted, "{what}: again");
        assert_eq!(b.ed.undo_len(), undo, "{what}: undo steps");
        let there = Store::open(files(&b.ed), device(3)).unwrap();
        assert_eq!(there.notebook(), b.ed.notebook(), "{what}: replay");
        if edit.waits {
          assert!(b.ed.undo().unwrap(), "{what}");
          assert_ne!(shown(&b.ed), wanted, "{what}: undone");
        }
      }
    }
  }
}

/// The store was opened while another process wrote: it never had the lock, so nothing waits for it.
#[test]
fn nothing_waits_in_a_store_that_never_could_write() {
  let inner = MemoryInstallation::new(device(1));
  let start = written(inner.clone());
  let lock = Arc::new(AtomicU8::new(BUSY));
  let state = lock.clone();
  let mut ed = common::open(start, Locks { inner, state });
  assert!(ed.store().unwrap().is_read_only() && !ed.store().unwrap().could_write());
  let before = shown(&ed);
  ed.set_tool(Tool::Pen).unwrap();
  pen(&mut ed, 300.0);
  assert!(ed.pointer_up().is_err_and(|e| is_pause(&e)));
  assert!(ed.wet().is_none() && !ed.has_pending_input());
  lock.store(FREE, Ordering::Relaxed);
  ed.refresh_with(|s| s.retry_writing().map(|_| 0)).unwrap();
  assert!(ed.store().unwrap().could_write());
  assert_eq!(shown(&ed), before);
}

/// It had the lock, lost it and asked for it in vain before it got it back.
#[test]
fn a_stroke_waits_until_the_lock_is_back() {
  let mut b = Bench::new();
  pen(&mut b.ed, 300.0);
  b.begin(Pause::LockTaken);
  assert!(b.ed.pointer_up().is_err_and(|e| is_pause(&e)));
  assert!(b.ed.store().unwrap().is_read_only());
  for _ in 0..2 {
    let _ = b.ed.refresh_with(|s| s.retry_writing().map(usize::from));
    assert!(b.ed.store().unwrap().is_read_only());
    assert!(b.ed.wet().is_some() && b.ed.has_pending_input());
  }
  let before = shown(&b.ed);
  b.lock.store(FREE, Ordering::Relaxed);
  let news = b.ed.refresh_with(|s| s.retry_writing().map(|_| 0)).unwrap();
  assert!(news > 0, "the host is to draw it");
  assert!(b.ed.wet().is_none());
  assert_ne!(shown(&b.ed), before);
}

fn paused_stroke(kind: PointerKind) -> Bench {
  let mut b = Bench::new();
  let wave = |i: usize| at(100.0 + i as f32 * 5.0, 300.0 + (i % 2) as f32 * 3.0, i);
  b.ed.pointer_down(kind, wave(0)).unwrap();
  b.ed.pointer_move(&(1..12).map(wave).collect::<Vec<_>>()).unwrap();
  b.begin(Pause::HeaderMissing);
  assert!(b.ed.pointer_up().is_err_and(|e| is_pause(&e)));
  b
}

/// The folder goes from one reason to the next while a stroke waits; no foreign log is read meanwhile.
#[test]
fn a_waiting_stroke_outlasts_one_pause_after_the_other() {
  let mut b = paused_stroke(PointerKind::Pen);
  let before = shown(&b.ed);
  for pause in [
    Pause::AnotherNotebook,
    Pause::HalfHeader,
    Pause::NewerFormat,
    Pause::HeaderMissing,
  ] {
    b.begin(pause);
    let mut other = Bench::new().ed.into_store().unwrap().unwrap();
    other.end_session();
    let foreign = format!("log/{}/00000000.jsonl", device(8));
    folder(&mut b.ed)
      .files
      .put(&foreign, b"{\"v\":1,\"nonsense\":true}\n".to_vec());
    let there = files(&b.ed);
    assert!(b.ed.refresh().is_err(), "{pause:?}");
    assert!(b.ed.open_page(PAGE).is_err(), "{pause:?}: the page stays");
    assert_eq!(files(&b.ed).files(), there.files());
    assert_eq!(shown(&b.ed), before);
    assert!(b.ed.wet().is_some() && b.ed.has_pending_input());
    folder(&mut b.ed).files.delete(&foreign);
  }
  b.end();
  assert!(b.ed.refresh().unwrap() > 0);
  assert_ne!(shown(&b.ed), before);
  assert!(!b.ed.has_pending_input());
}

/// The page went for good meanwhile, as the logs of the right notebook say.
#[test]
fn a_waiting_stroke_goes_with_its_page() {
  let mut b = paused_stroke(PointerKind::Pen);
  let mut start = files(&b.ed);
  start.put(HEADER, b.header.clone());
  let mut other = Editor::new(Store::open(start, device(8)).unwrap());
  other.tree_edit(TreeEdit::Delete(PAGE.0)).unwrap();
  let log = format!("log/{}/00000000.jsonl", device(8));
  let theirs = other.store().unwrap().storage().files()[&log].clone();
  folder(&mut b.ed).files.put(&log, theirs);
  assert!(b.ed.refresh().is_err());
  assert_eq!(b.ed.page_id(), Some(PAGE), "nothing is read while the header is away");
  b.end();
  b.ed.refresh().unwrap();
  assert_eq!(b.ed.page_id(), None);
  assert!(!b.ed.has_pending_input() && b.ed.wet().is_none());
}

#[test]
fn a_palm_is_taken_back_while_its_stroke_waits() {
  let mut b = paused_stroke(PointerKind::Touch);
  let before = shown(&b.ed);
  assert!(b.ed.retract_touch(0.0).unwrap());
  assert!(b.ed.wet().is_none());
  b.end();
  b.ed.refresh().unwrap();
  assert_eq!(shown(&b.ed), before);
}

#[test]
fn what_comes_after_a_waiting_stroke_is_written_after_it() {
  let mut b = paused_stroke(PointerKind::Pen);
  let before = shown(&b.ed);
  // nothing overtakes it
  assert!(b.ed.redo().is_err_and(|e| is_pause(&e)));
  assert_eq!(shown(&b.ed), before);
  b.end();
  // no refresh in between
  assert!(b.ed.undo().unwrap());
  assert_eq!(shown(&b.ed), before, "the waiting stroke was the latest step");
  assert!(b.ed.redo().unwrap());
  assert_ne!(shown(&b.ed), before);
}

/// Something else was selected while the move waited.
#[test]
fn a_waiting_move_leaves_the_new_selection() {
  let mut b = Bench::new();
  let item = first_stroke(&b.ed);
  b.ed.set_tool(Tool::Lasso).unwrap();
  b.ed.select(vec![item]);
  b.ed.pointer_down(PointerKind::Pen, at(120.0, 201.0, 0)).unwrap();
  b.ed.pointer_move(&[at(160.0, 501.0, 1)]).unwrap();
  b.begin(Pause::OwnLogUnreadable);
  assert!(b.ed.pointer_up().is_err());
  assert!(b.ed.drag_offset().is_some(), "still shown where it was dropped");
  let page = b.ed.page().unwrap();
  let text = page
    .blocks
    .iter()
    .find(|b| matches!(b.content, BlockContent::Text(_)))
    .unwrap()
    .id;
  b.ed.select(vec![Item::Block(text)]);
  b.end();
  b.ed.refresh().unwrap();
  assert_eq!(b.ed.selection(), [Item::Block(text)]);
  assert!(b.ed.drag_offset().is_none());
}

/// An append that failed may be in the log all the same: the store settles that, the editor does not write it again.
#[test]
fn an_append_that_failed_late_is_not_written_twice() {
  let mut b = Bench::new();
  pen(&mut b.ed, 300.0);
  folder(&mut b.ed).full = Some(common::Lands::All);
  assert!(b.ed.pointer_up().is_err());
  folder(&mut b.ed).full = None;
  b.ed.refresh().unwrap();
  b.ed.refresh().unwrap();
  let page = b.ed.page().unwrap();
  let strokes = page.blocks.iter().map(|b| match &b.content {
    BlockContent::Ink(ink) => ink.strokes.len(),
    _ => 0,
  });
  assert_eq!(strokes.sum::<usize>(), 3);
}
