//! An open editor while its installation turns out to be cloned or restored, and while writing and reading fail: what
//! was typed here and elsewhere is there exactly once in the end.

mod common;

use std::path::{Path, PathBuf};

use common::*;
use oxnote_core::{BlockContent, BlockId, Notebook, Point};
use oxnote_editor::{Editor, Motion, PdfInsert, PointerKind, Sample, TextPos, Tool};
use oxnote_pdf::testpdf;
use oxnote_store::local::LocalInstallation;
use oxnote_store::{Installation, MemoryInstallation, MemoryStorage, Op, Store};
use uuid::Uuid;

fn type_at_end(ed: &mut Ed, text: &str) {
  ed.text_click(BOX).unwrap();
  ed.text_move(Motion::End, false).unwrap();
  ed.text_insert(text).unwrap();
}

/// Puts `text` in front of the box and writes it.
fn write_in_front(ed: &mut Ed, text: &str) {
  ed.text_click(BOX).unwrap();
  ed.text_set_caret(TextPos::new(0, 0), false).unwrap();
  ed.text_insert(text).unwrap();
  ed.text_blur().unwrap();
}

fn write_box(ed: &mut Ed, at: Point, text: &str) {
  ed.text_click(at).unwrap();
  ed.text_insert(text).unwrap();
  ed.text_blur().unwrap();
}

/// Copies the logs of `device`.
fn deliver(from: &Ed, device: Uuid, to: &mut Ed) {
  for (path, data) in files(from).files() {
    if path.starts_with(&format!("log/{device}/")) {
      folder(to).files.put(path, data.clone());
    }
  }
}

/// What any other device makes of the folder.
fn read_elsewhere(ed: &Ed) -> Vec<String> {
  let store: Store<MemoryStorage> = Store::open(files(ed), device(99)).unwrap();
  texts(&store.notebook())
}

fn shown(ed: &Ed) -> Vec<String> {
  texts(&Notebook {
    entries: vec![oxnote_core::SectionEntry::Section(oxnote_core::Section {
      id: SECTION,
      name: String::new(),
      color: None,
      pages: vec![ed.page().unwrap()],
    })],
    ..Notebook::new("")
  })
}

struct Dir(PathBuf);

impl Dir {
  fn new() -> Self {
    Self(std::env::temp_dir().join(format!("oxnote-clones-{}", Uuid::new_v4().simple())))
  }

  fn installation(&self) -> LocalInstallation {
    LocalInstallation::in_dirs(&self.0.join("config"), &self.0.join("locks"))
  }
}

impl Drop for Dir {
  fn drop(&mut self) {
    let _ = std::fs::remove_dir_all(&self.0);
  }
}

fn copy_dir(from: &Path, to: &Path) {
  std::fs::create_dir_all(to).unwrap();
  for entry in std::fs::read_dir(from).unwrap() {
    let entry = entry.unwrap();
    let to = to.join(entry.file_name());
    match entry.path().is_dir() {
      true => copy_dir(&entry.path(), &to),
      false => drop(std::fs::copy(entry.path(), to).unwrap()),
    }
  }
}

/// The edit that finds the clone's longer log takes the lock of a new id and reads the folder again. That is not lost
/// on the open text box, nor on the rest of the page.
#[test]
fn text_of_a_clone_survives_the_edit_that_switches_the_id() {
  for refresh_between in [false, true] {
    let (me, other) = (Dir::new(), Dir::new());
    let start = written(me.installation());
    copy_dir(&me.0, &other.0);
    let shared = me.installation().device().unwrap();
    let mut clone = open(start.clone(), other.installation());
    let mut mine = open(start, me.installation());
    type_at_end(&mut mine, "");
    write_in_front(&mut clone, "CLONE ");
    write_box(&mut clone, ELSEWHERE, "more by the clone");
    deliver(&clone, shared, &mut mine);

    mine.text_insert(" one").unwrap();
    mine.take_delta();
    mine.tick(60_000).unwrap();
    assert_ne!(mine.store().unwrap().device(), shared);
    let expected = |s: &str| vec![s.to_string(), "more by the clone".into()];
    assert_eq!(read_elsewhere(&mine), expected("CLONE shared one"));
    assert_eq!(shown(&mine), expected("CLONE shared one"), "{refresh_between}");
    assert!(mine.take_delta().reload, "the page is drawn again");
    if refresh_between {
      assert!(mine.refresh().unwrap() > 0, "and the host hears of it");
      assert_eq!(mine.refresh().unwrap(), 0);
    }
    mine.text_insert(" two").unwrap();
    mine.text_blur().unwrap();
    assert_eq!(
      read_elsewhere(&mine),
      expected("CLONE shared one two"),
      "{refresh_between}"
    );
    assert_eq!(shown(&mine), read_elsewhere(&mine));
  }
}

/// What else such an edit can read: the block it changes was deleted.
#[test]
fn an_edit_of_a_block_a_clone_deleted_is_dropped() {
  let (me, other) = (Dir::new(), Dir::new());
  let start = written(me.installation());
  copy_dir(&me.0, &other.0);
  let shared = me.installation().device().unwrap();
  let mut clone = open(start.clone(), other.installation());
  let mut mine = open(start, me.installation());
  let block = clone.page().unwrap().blocks[0].id;
  clone
    .store_mut()
    .unwrap()
    .apply(vec![Op::DeleteBlock { id: block }], 0)
    .unwrap();
  type_at_end(&mut mine, " one");
  deliver(&clone, shared, &mut mine);
  mine.tick(60_000).unwrap();
  mine.refresh().unwrap();
  assert_eq!(mine.text_caret().map(|c| c.block), None);
  assert_eq!(shown(&mine), read_elsewhere(&mine));
  write_box(&mut mine, BOX, "new");
  assert_eq!(read_elsewhere(&mine), ["new"]);
}

/// The switch reads the clone's text, then the append fails.
#[test]
fn a_write_that_fails_after_the_switch_keeps_both_texts() {
  for lands in [Lands::Nothing, Lands::Half, Lands::All] {
    for more in ["", " more"] {
      for refresh in [false, true] {
        let me = MemoryInstallation::new(device(1));
        let start = written(me.clone());
        let mut clone = open(start.clone(), copy_of(&me));
        let mut mine = open(start, me);
        write_in_front(&mut clone, "CLONE ");
        type_at_end(&mut mine, " one");
        deliver(&clone, device(1), &mut mine);
        folder(&mut mine).full = Some(lands);
        assert!(mine.tick(60_000).is_err());
        folder(&mut mine).full = None;
        mine.text_insert(more).unwrap();
        if refresh {
          mine.refresh().unwrap();
        }
        mine.text_blur().unwrap();
        let expected = [format!("CLONE shared one{more}")];
        assert_eq!(read_elsewhere(&mine), expected, "{lands:?} {more:?} {refresh}");
        assert_eq!(shown(&mine), expected, "{lands:?} {more:?} {refresh}");
      }
    }
  }
}

/// An undo or redo whose write failed while a clone wrote under the same numbers: it is done if what it wrote is in the
/// folder, in a conflict copy too, and to be done otherwise.
#[test]
fn what_a_clone_wrote_does_not_count_as_a_failed_undo() {
  for lands in [Lands::Nothing, Lands::Half, Lands::All] {
    for redo in [false, true] {
      for foreign in [false, true] {
        let what = format!("{lands:?} redo {redo} foreign {foreign}");
        let me = MemoryInstallation::new(device(1));
        let start = written(me.clone());
        let mut mine = open(start.clone(), me.clone());
        write_box(&mut mine, ELSEWHERE, "mine");
        if redo {
          mine.undo().unwrap();
        }
        let mut clone = open(files(&mine), copy_of(&me));
        let title = Op::SetNotebook {
          name: Some("clone".into()),
          color: None,
        };
        let titles = vec![title; 3];
        clone.store_mut().unwrap().apply(titles, 0).unwrap();
        folder(&mut mine).full = Some(lands);
        assert!(if redo { mine.redo() } else { mine.undo() }.is_err());
        folder(&mut mine).full = None;
        if foreign {
          let path = own_log();
          let ours = files(&mine).files()[&path].clone();
          folder(&mut mine).files.put(&path.replace(".jsonl", " (1).jsonl"), ours);
          deliver(&clone, device(1), &mut mine);
        }
        mine.refresh().unwrap();
        assert_eq!(mine.store().unwrap().device() != device(1), foreign, "{what}");
        let left = usize::from(lands != Lands::All);
        let depths = [mine.undo_len(), mine.redo_len()];
        assert_eq!(depths[usize::from(redo)], left, "{what} {depths:?}");
        assert_eq!(depths[usize::from(!redo)], 1 - left, "{what} {depths:?}");
        if left > 0 {
          if redo { mine.redo() } else { mine.undo() }.unwrap();
        }
        let expected = if redo { vec!["mine", "shared"] } else { vec!["shared"] };
        assert_eq!(read_elsewhere(&mine), expected, "{what}");
        assert_eq!(shown(&mine), expected, "{what}");
      }
    }
  }
}

/// A failed undo line that sits behind a broken earlier line in a conflict copy was never applied: `arrived` must not
/// count it just because a clone used the same sequence number in the plain segment. Nor may bytes appended to a copy
/// after `refresh` count before they are read.
#[test]
fn a_failed_undo_past_seg_offset_does_not_count() {
  let me = MemoryInstallation::new(device(1));
  let start = written(me.clone());
  let mut mine = open(start, me.clone());
  write_box(&mut mine, ELSEWHERE, "mine");
  let mut clone = open(files(&mine), copy_of(&me));
  let title = Op::SetNotebook {
    name: Some("clone".into()),
    color: None,
  };
  clone.store_mut().unwrap().apply(vec![title; 3], 0).unwrap();

  // Undo lands in our own log, then the append reports an error.
  folder(&mut mine).full = Some(Lands::All);
  assert!(mine.undo().is_err());
  folder(&mut mine).full = None;

  // Put our log in a conflict copy, corrupting an earlier line at the same byte length so parsing stops before the
  // failed undo line, while the clone's log takes the plain path with the same sequence number.
  let path = own_log();
  let mut broken = files(&mine).files()[&path].clone();
  let first_nl = broken.iter().position(|&b| b == b'\n').unwrap();
  broken[first_nl - 2] = b'!';
  let copy = path.replace(".jsonl", " (1).jsonl");
  folder(&mut mine).files.put(&copy, broken);
  deliver(&clone, device(1), &mut mine);

  mine.refresh().unwrap();
  assert_ne!(mine.store().unwrap().device(), device(1));
  assert_eq!(
    mine.undo_len(),
    1,
    "unapplied undo line in broken copy must not pop undo"
  );
  assert_eq!(mine.redo_len(), 0);
  assert_eq!(shown(&mine), vec!["mine", "shared"]);
  mine.undo().unwrap();
  assert_eq!(read_elsewhere(&mine), vec!["shared"]);
  assert_eq!(shown(&mine), vec!["shared"]);

  // Also check bytes appended after refresh (past seg.offset) directly via Store::arrived.
  let me2 = MemoryInstallation::new(device(1));
  let start2 = written(me2.clone());
  let mut mine2 = open(start2, me2.clone());
  write_box(&mut mine2, ELSEWHERE, "mine");
  let mut clone2 = open(files(&mine2), copy_of(&me2));
  clone2
    .store_mut()
    .unwrap()
    .apply(
      vec![
        Op::SetNotebook {
          name: Some("clone".into()),
          color: None,
        };
        3
      ],
      0,
    )
    .unwrap();
  folder(&mut mine2).full = Some(Lands::All);
  assert!(mine2.undo().is_err());
  folder(&mut mine2).full = None;
  let failed = mine2.store().unwrap().failed_append().unwrap();
  let ours = files(&mine2).files()[&path].clone();
  let prefix_len = ours.len() - ours.split_inclusive(|&b| b == b'\n').next_back().unwrap().len();
  // Copy holds only the prefix during refresh (seg.offset == write.offset), clone holds the plain segment.
  folder(&mut mine2).files.put(&copy, ours[..prefix_len].to_vec());
  deliver(&clone2, device(1), &mut mine2);
  mine2.store_mut().unwrap().refresh().unwrap();
  assert_ne!(mine2.store().unwrap().device(), device(1));
  // Now append our undo line to the copy AFTER refresh, without refreshing again.
  folder(&mut mine2).files.put(&copy, ours);
  assert_eq!(
    mine2.store().unwrap().arrived(&failed, 1).unwrap(),
    0,
    "bytes appended past seg.offset after refresh must not count as applied"
  );
}

/// A failed write, then the own log is away while another device's older edit has all logs read again, then it is back:
/// the box is in a segment before the last one.
#[test]
fn a_box_is_not_written_anew_while_own_segments_are_unread() {
  for lands in [Lands::Nothing, Lands::Half, Lands::All] {
    for refresh in [false, true] {
      let me = MemoryInstallation::new(device(1));
      let start = written(me.clone());
      let mut b = open(start.clone(), MemoryInstallation::new(device(2)));
      write_in_front(&mut b, "B: ");
      let mut mine = open(start, me);
      mine.store_mut().unwrap().set_segment_limit(1);
      for x in [300.0, 400.0, 500.0] {
        write_box(&mut mine, Point::new(x, 300.0), "elsewhere");
      }
      type_at_end(&mut mine, " one");
      folder(&mut mine).full = Some(lands);
      assert!(mine.tick(60_000).is_err());
      folder(&mut mine).away = Some(format!("log/{}/", device(1)));
      deliver(&b, device(2), &mut mine);
      let _ = mine.refresh();
      mine.text_insert(" two").unwrap();
      assert!(mine.tick(120_000).is_err());
      (folder(&mut mine).away, folder(&mut mine).full) = (None, None);
      if refresh {
        mine.refresh().unwrap();
      }
      mine.text_blur().unwrap();
      let expected = ["B: shared one two", "elsewhere", "elsewhere", "elsewhere"];
      assert_eq!(read_elsewhere(&mine), expected, "{lands:?} {refresh}");
      assert_eq!(shown(&mine), expected, "{lands:?} {refresh}");
      assert_eq!(mine.store().unwrap().device(), device(1), "{lands:?} {refresh}");
    }
  }
}

/// Paused, with the box in no log that reads; then a write that reports an error but reached the log.
#[test]
fn text_is_not_doubled_by_a_pause_followed_by_a_failed_write() {
  let cases = [Lands::Nothing, Lands::Half, Lands::All];
  for (lands, tries) in cases.into_iter().flat_map(|l| [(l, 1), (l, 2)]) {
    let me = MemoryInstallation::new(device(1));
    let start = written(me.clone());
    let mut b = open(start.clone(), MemoryInstallation::new(device(2)));
    write_in_front(&mut b, "B: ");
    let mut mine = open(start, me);
    write_box(&mut mine, ELSEWHERE, "elsewhere");
    write_box(&mut mine, Point::new(500.0, 300.0), "elsewhere");
    type_at_end(&mut mine, " one");
    folder(&mut mine).away = Some(format!("log/{}/", device(1)));
    deliver(&b, device(2), &mut mine);
    mine.refresh().unwrap();
    assert!(mine.tick(60_000).is_err());
    folder(&mut mine).away = None;
    folder(&mut mine).full = Some(lands);
    let _ = mine.refresh();
    if tries == 2 {
      let _ = mine.tick(120_000);
    }
    mine.text_insert(" two").unwrap();
    let _ = mine.tick(180_000);
    folder(&mut mine).full = None;
    write_in_front(&mut b, "again ");
    deliver(&b, device(2), &mut mine);
    mine.refresh().unwrap();
    mine.text_blur().unwrap();
    let expected = ["again B: shared one two", "elsewhere", "elsewhere"];
    assert_eq!(read_elsewhere(&mine), expected, "{lands:?}, {tries} tries");
    assert_eq!(shown(&mine), expected, "{lands:?}, {tries} tries");
  }
}

/// A new box reached the log though the write failed, and another device typed into it before the next try.
#[test]
fn a_new_box_whose_write_failed_keeps_what_others_typed_into_it() {
  for refresh in [false, true] {
    let me = MemoryInstallation::new(device(1));
    let mut mine = open(written(me.clone()), me);
    mine.text_click(ELSEWHERE).unwrap();
    mine.text_insert("new").unwrap();
    folder(&mut mine).full = Some(Lands::All);
    assert!(mine.tick(60_000).is_err());
    let mut b = open(files(&mine), MemoryInstallation::new(device(2)));
    b.text_click(ELSEWHERE).unwrap();
    b.text_set_caret(TextPos::new(0, 0), false).unwrap();
    b.text_insert("B: ").unwrap();
    b.text_blur().unwrap();
    deliver(&b, device(2), &mut mine);
    folder(&mut mine).full = None;
    mine.text_insert(" box").unwrap();
    if refresh {
      mine.refresh().unwrap();
    }
    mine.text_blur().unwrap();
    assert_eq!(read_elsewhere(&mine), ["B: new box", "shared"], "{refresh}");
    assert_eq!(shown(&mine), ["B: new box", "shared"], "{refresh}");
  }
}

/// The box is gone with an older folder. It is written again beside what may come back, not in its place: that would
/// take what others typed into it.
#[test]
fn a_box_lost_with_an_older_folder_is_written_as_a_new_one() {
  let me = MemoryInstallation::new(device(1));
  let old = written(me.clone());
  let mut mine = open(old.clone(), me);
  write_box(&mut mine, ELSEWHERE, "mine");
  let whole = files(&mine);
  let mut b = open(whole.clone(), MemoryInstallation::new(device(2)));
  b.text_click(ELSEWHERE).unwrap();
  b.text_move(Motion::End, false).unwrap();
  b.text_insert(" and B").unwrap();
  b.text_blur().unwrap();
  mine.text_click(ELSEWHERE).unwrap();
  mine.text_move(Motion::End, false).unwrap();
  mine.text_insert(" typed").unwrap();
  let before: Vec<BlockId> = mine.text_caret().iter().map(|c| c.block).collect();
  folder(&mut mine).files = old.into();
  mine.refresh().unwrap();
  mine.text_blur().unwrap();
  assert_eq!(read_elsewhere(&mine), ["mine typed", "shared"]);
  assert_eq!(shown(&mine), ["mine typed", "shared"]);
  assert!(mine.page().unwrap().blocks.iter().all(|b| !before.contains(&b.id)));
  // the newer log and the other device's come after all
  folder(&mut mine).files.put(
    &format!("log/{}/00000000.jsonl", device(1)),
    whole.files()[&format!("log/{}/00000000.jsonl", device(1))].clone(),
  );
  deliver(&b, device(2), &mut mine);
  mine.refresh().unwrap();
  assert_eq!(read_elsewhere(&mine), ["mine and B", "mine typed", "shared"]);
}

/// An older folder comes back while text waits to be written. What was written before is still in the open box, and is
/// not there twice once the newer log arrives after all.
#[test]
fn text_still_open_is_not_doubled_when_the_lost_log_returns() {
  for merged in [false, true] {
    let me = MemoryInstallation::new(device(1));
    let old = written(me.clone());
    let mut mine = open(old.clone(), me);
    type_at_end(&mut mine, " one");
    mine.tick(60_000).unwrap();
    let newer = files(&mine).files()[&own_log()].clone();
    mine.text_insert(" two").unwrap();
    folder(&mut mine).files = old.clone().into();
    if merged {
      let mut b = open(old, MemoryInstallation::new(device(2)));
      write_in_front(&mut b, "B: ");
      deliver(&b, device(2), &mut mine);
    }
    mine.refresh().unwrap();
    mine.text_blur().unwrap();
    let expected = if merged { "B: shared one two" } else { "shared one two" };
    assert_eq!(read_elsewhere(&mine), [expected]);
    folder(&mut mine).files.put(&own_log(), newer);
    mine.refresh().unwrap();
    assert_eq!(read_elsewhere(&mine), [expected], "after the log returned");
    assert_eq!(shown(&mine), [expected]);
  }
}

fn own_log() -> String {
  format!("log/{}/00000000.jsonl", device(1))
}

/// The log that created the open box cannot be read just when this machine goes on under another id. The box stays
/// where it is, also when the user clicks into it, and is not written a second time.
#[test]
fn an_open_box_stays_while_the_log_that_created_it_is_away() {
  let start = written(MemoryInstallation::new(device(1)));
  let mut mine = open(start.clone(), MemoryInstallation::new(device(2)));
  type_at_end(&mut mine, " one");
  mine.tick(60_000).unwrap();
  mine.text_insert(" two").unwrap();
  folder(&mut mine).files = start.into();
  folder(&mut mine).away = Some(format!("log/{}", device(1)));
  mine.tick(120_000).unwrap();
  assert_ne!(mine.store().unwrap().device(), device(2));
  let block = mine.text_caret().unwrap().block;
  mine.text_click(BOX).unwrap();
  assert_eq!(mine.text_caret().unwrap().block, block);
  mine.text_insert(" three").unwrap();
  folder(&mut mine).away = None;
  // closed before the next refresh: it looks once more before it is written as a new one
  mine.text_blur().unwrap();
  assert_eq!(read_elsewhere(&mine), ["shared one two three"]);
  assert_eq!(shown(&mine), ["shared one two three"]);
}

/// The snapshot stays behind when an older folder is put back, and one failing call hides from the store that a file it
/// covers is gone: typing must not build on what only the snapshot holds, which nobody else would see.
#[test]
fn a_snapshot_does_not_bring_back_what_the_folder_lost() {
  let me = MemoryInstallation::new(device(1));
  let old = written(me.clone());
  let mut store = Store::open_as(Folder::new(old.clone()), Some(MemoryStorage::new()), me.clone()).unwrap();
  store.set_segment_limit(1);
  let mut ed = Editor::new(store);
  ed.open_page(PAGE).unwrap();
  ed.set_tool(Tool::Text).unwrap();
  ed.tick(1_000).unwrap();
  type_at_end(&mut ed, " later");
  ed.text_blur().unwrap();
  let mut store = ed.into_store().unwrap().unwrap();
  store.write_snapshot().unwrap();
  store.end_session();
  let own_gone = (old, store.cache().unwrap().clone(), me);
  // the same for the log of another device
  let me = MemoryInstallation::new(device(1));
  let old = written(me.clone());
  let mut other = open(old.clone(), MemoryInstallation::new(device(2)));
  type_at_end(&mut other, " theirs");
  other.text_blur().unwrap();
  let mut store = Store::open_as(Folder::new(files(&other)), Some(MemoryStorage::new()), me.clone()).unwrap();
  store.write_snapshot().unwrap();
  store.end_session();
  let other_gone = (old, store.cache().unwrap().clone(), me);
  let mut opened = 0;
  for (call, (old, cache, me)) in (1..40).flat_map(|n| [(n, &own_gone), (n, &other_gone)]) {
    let files = Folder::new(old.clone());
    files.fail_in.set(call);
    let Ok(store) = Store::open_as(files, Some(cache.clone()), copy_of(me)) else {
      continue;
    };
    store.storage().fail_in.set(0);
    opened += 1;
    let mut ed = Editor::new(store);
    ed.open_page(PAGE).unwrap();
    ed.set_tool(Tool::Text).unwrap();
    ed.tick(1_000).unwrap();
    ed.refresh().unwrap();
    type_at_end(&mut ed, " new");
    ed.text_blur().unwrap();
    assert_eq!(read_elsewhere(&ed), shown(&ed), "call {call}");
  }
  assert!(opened > 10, "{opened}");
}

#[test]
fn a_pdf_is_not_written_into_the_log_of_a_clone() {
  let me = MemoryInstallation::new(device(1));
  let start = written(me.clone());
  let mut ed = open(start.clone(), me.clone());
  let mut clone = open(start, copy_of(&me));
  type_at_end(&mut clone, " theirs");
  clone.text_blur().unwrap();
  deliver(&clone, device(1), &mut ed);
  ed.insert_pdf(&testpdf::lecture_v1(), Point::ZERO, PdfInsert::default())
    .unwrap();
  assert_ne!(ed.store().unwrap().device(), device(1));
  let theirs = |ed: &Ed| files(ed).files()[&own_log()].clone();
  assert_eq!(theirs(&ed), theirs(&clone));
  assert_eq!(texts(&ed.notebook()), ["shared theirs"]);
}

fn draw_until_lift(ed: &mut Ed, y: f32) {
  let at = |i: u32| Sample::with_pressure(100.0 + i as f32 * 5.0, y, 0.5, i);
  ed.pointer_down(PointerKind::Pen, at(0)).unwrap();
  ed.pointer_move(&(1..12).map(at).collect::<Vec<_>>()).unwrap();
}

/// The strokes of the page by the height they were drawn at.
fn heights(notebook: &Notebook) -> Vec<i32> {
  let pages = notebook.entries.iter().flat_map(|e| match e {
    oxnote_core::SectionEntry::Section(s) => s.pages.iter(),
    _ => [].iter(),
  });
  let mut heights = Vec::new();
  for b in pages.flat_map(|p| &p.blocks) {
    if let BlockContent::Ink(ink) = &b.content {
      heights.extend(
        ink
          .strokes
          .iter()
          .map(|s| (s.points.first().unwrap().y + b.position.y).round() as i32),
      );
    }
  }
  heights.sort_unstable();
  heights
}

/// Between the pen going down and its lift the log of this device gets longer by what a clone wrote, and nothing but
/// the lift itself looks: it writes under a new id, over nothing, and on what the clone left there.
#[test]
fn a_lift_notices_what_a_clone_wrote_during_the_stroke() {
  type Act = fn(&mut Ed);
  let draws: Act = |clone| {
    draw_until_lift(clone, 200.0);
    clone.pointer_up().unwrap();
  };
  let deletes_the_layer: Act = |clone| {
    let blocks = clone.page().unwrap().blocks;
    let ink = blocks.iter().find(|b| matches!(b.content, BlockContent::Ink(_)));
    let id = ink.unwrap().id;
    clone
      .store_mut()
      .unwrap()
      .apply(vec![Op::DeleteBlock { id }], 0)
      .unwrap();
  };
  let deletes_the_page: Act = |clone| {
    let op = Op::DeletePage { id: PAGE };
    clone.store_mut().unwrap().apply(vec![op], 0).unwrap();
  };
  let cases: [(Act, &[i32]); 3] = [
    (draws, &[100, 200, 300]),
    (deletes_the_layer, &[300]),
    (deletes_the_page, &[]),
  ];
  for (i, (act, expected)) in cases.into_iter().enumerate() {
    let me = MemoryInstallation::new(device(1));
    let mut mine = open(written(me.clone()), me.clone());
    mine.set_tool(Tool::Pen).unwrap();
    draw_until_lift(&mut mine, 100.0);
    mine.pointer_up().unwrap();
    let mut clone = open(files(&mine), copy_of(&me));
    clone.set_tool(Tool::Pen).unwrap();
    act(&mut clone);

    draw_until_lift(&mut mine, 300.0);
    deliver(&clone, device(1), &mut mine);
    let theirs = files(&clone).files().clone();
    assert_eq!(mine.store().unwrap().device(), device(1), "{i}: not noticed yet");
    mine.pointer_up().unwrap();
    let lost = usize::from(expected.is_empty());
    assert_eq!(mine.take_dropped().strokes, lost, "{i}: told if the page is gone");
    assert_ne!(mine.store().unwrap().device(), device(1), "{i}");
    let own = format!("log/{}/", device(1));
    for (path, data) in theirs.iter().filter(|(p, _)| p.starts_with(&own)) {
      assert_eq!(&files(&mine).files()[path], data, "{i}: {path} is the clone's");
    }
    let elsewhere: Store<MemoryStorage> = Store::open(files(&mine), device(99)).unwrap();
    assert_eq!(heights(&elsewhere.notebook()), expected, "{i}");
    assert_eq!(heights(&mine.store().unwrap().notebook()), expected, "{i}");
  }
}

/// Each look at the folder costs time at the pen lift: one at the log, one at the header, then the append.
#[test]
fn a_lift_looks_at_the_log_once() {
  let me = MemoryInstallation::new(device(1));
  let mut ed = open(written(me.clone()), me);
  ed.set_tool(Tool::Pen).unwrap();
  draw_until_lift(&mut ed, 100.0);
  ed.pointer_up().unwrap();
  draw_until_lift(&mut ed, 200.0);
  folder(&mut ed).fail_in.set(1000);
  ed.pointer_up().unwrap();
  assert_eq!(1000 - folder(&mut ed).fail_in.get(), 3);
}
