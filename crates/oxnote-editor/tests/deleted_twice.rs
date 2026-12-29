//! What several devices delete without knowing of each other, and each brings back, is there once (M12-14).

use std::collections::BTreeSet;

use oxnote_core::*;
use oxnote_editor::{Editor, Item, Motion, PdfInsert, Tool};
use oxnote_pdf::testpdf;
use oxnote_store::{ConflictKind, MemoryStorage, Op, Store, into_ops};
use uuid::Uuid;

type Ed = Editor<MemoryStorage, MemoryStorage>;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n0123456789";
const WORDS: Point = Point { x: 700.0, y: 700.0 };

fn id(i: usize) -> StrokeId {
  StrokeId(Uuid::from_u128(1000 + i as u128))
}

fn stroke(i: usize, x: f32, y: f32) -> Stroke {
  Stroke {
    id: id(i),
    tool: InkTool::Pen,
    color: Color::BLACK,
    width: 2.0,
    fit_to_curve: false,
    flat_ends: false,
    points: vec![InkPoint::new(x, y), InkPoint::new(x + 20.0, y)].into(),
  }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
  Layer,
  PdfPage,
  Picture,
  Text,
}

const KINDS: [Kind; 4] = [Kind::Layer, Kind::PdfPage, Kind::Picture, Kind::Text];

/// `n` devices with one page: a layer, a picture, a PDF page with ink on it, a text box, a layer on top.
fn devices(n: u128) -> Vec<Ed> {
  let page = Page::new("");
  let page_id = page.id;
  let mut nb = Notebook::new("n");
  nb.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "S".into(),
    color: None,
    pages: vec![page],
  }));
  let mut store = Store::create(MemoryStorage::new(), nb.id, Uuid::from_u128(1)).unwrap();
  store.apply(into_ops(nb), 0).unwrap();
  let mut a = open(store.storage().clone(), MemoryStorage::new(), 1, page_id);
  (0..4).for_each(|i| a.add_stroke(stroke(i, 10.0, 10.0 + 10.0 * i as f32)).unwrap());
  a.insert_image(PNG, (400, 400), Point::new(100.0, 0.0), 200.0, None)
    .unwrap();
  let options = PdfInsert {
    pages: Some(0..1),
    ..Default::default()
  };
  a.insert_pdf(&testpdf::lecture_v1(), Point::new(0.0, 300.0), options)
    .unwrap();
  a.clear_selection();
  (4..7).for_each(|i| a.add_stroke(stroke(i, 50.0, 300.0 + 10.0 * i as f32)).unwrap());
  a.set_tool(Tool::Text).unwrap();
  a.text_click(WORDS).unwrap();
  a.text_insert("shared").unwrap();
  a.text_blur().unwrap();
  a.set_tool(Tool::Lasso).unwrap();
  a.add_stroke(stroke(7, 710.0, 710.0)).unwrap();
  let folder = a.store().unwrap().storage().clone();
  let mut all = vec![a];
  all.extend((2..=n).map(|d| open(folder.clone(), MemoryStorage::new(), d, page_id)));
  all
}

fn open(folder: MemoryStorage, cache: MemoryStorage, device: u128, page: PageId) -> Ed {
  let mut ed = Editor::new(Store::open_with_cache(folder, cache, Uuid::from_u128(device)).unwrap());
  ed.open_page(page).unwrap();
  ed.set_tool(Tool::Lasso).unwrap();
  ed
}

/// Closed and opened again from its snapshot.
fn restart(ed: Ed) -> Ed {
  let page = ed.page_id().unwrap();
  let mut store = ed.into_store().unwrap().unwrap();
  store.write_snapshot().unwrap();
  let cache = store.cache().unwrap().clone();
  let device = store.device().as_u128();
  let ed = open(store.into_storage(), cache, device, page);
  assert!(ed.store().unwrap().cache_warm());
  ed
}

fn sync(from: &Ed, to: &mut Ed) {
  let files = from.store().unwrap().storage().clone();
  let storage = to.store_mut().unwrap().storage_mut();
  for (path, data) in files.files().iter().filter(|(p, _)| !p.ends_with(".tmp")) {
    if storage.files().get(path).is_none_or(|old| old.len() < data.len()) {
      storage.put(path, data.clone());
    }
  }
  to.refresh().unwrap();
}

/// Everybody gets everything; what all of them show, and a replay of the logs.
fn settle(all: &mut [Ed]) -> Vec<Block> {
  for _ in 0..2 {
    for i in 0..all.len() {
      for j in (0..all.len()).filter(|j| *j != i) {
        let [from, to] = all.get_disjoint_mut([i, j]).unwrap();
        sync(from, to);
      }
    }
  }
  let folder = all[0].store().unwrap().storage().clone();
  let fresh = Store::open(folder, Uuid::from_u128(99)).unwrap();
  for ed in all.iter() {
    assert_eq!(ed.notebook(), fresh.notebook());
    assert_eq!(conflicts(ed), fresh.sync_status().conflicts);
  }
  all[0].page().unwrap().blocks
}

fn conflicts(ed: &Ed) -> Vec<oxnote_store::Conflict> {
  ed.store().unwrap().sync_status().conflicts
}

fn write_nothing(ed: &mut Ed, times: usize) {
  let nothing = Op::SetNotebook {
    name: None,
    color: None,
  };
  ed.store_mut().unwrap().apply(vec![nothing; times], 0).unwrap();
}

fn find(ed: &Ed, kind: Kind) -> Option<Block> {
  let mut blocks = ed.page().unwrap().blocks.into_iter();
  blocks.find(|b| match (&b.content, kind) {
    (BlockContent::Ink(ink), Kind::Layer) => ink.strokes.iter().any(|s| s.id == id(0)),
    (BlockContent::PdfPage(_), Kind::PdfPage)
    | (BlockContent::Image(_), Kind::Picture)
    | (BlockContent::Text(_), Kind::Text) => true,
    _ => false,
  })
}

fn select(ed: &mut Ed, kind: Kind) {
  let block = find(ed, kind).unwrap().id;
  ed.select(vec![Item::Block(block)]);
}

fn delete(ed: &mut Ed, kind: Kind) {
  select(ed, kind);
  ed.delete_selection().unwrap();
  assert!(find(ed, kind).is_none());
}

/// The stroke numbers of a page, each once.
fn strokes(blocks: &[Block]) -> Vec<usize> {
  let ink = blocks.iter().filter_map(|b| match &b.content {
    BlockContent::Ink(ink) => Some(&ink.strokes),
    _ => None,
  });
  ink.flatten().map(|s| (s.id.0.as_u128() - 1000) as usize).collect()
}

/// Every way to be `n` devices late or early at two moments.
fn delays(n: usize) -> Vec<Vec<[usize; 2]>> {
  let one = [[0, 0], [0, 70], [40, 0], [90, 30]];
  (0..n).fold(vec![Vec::new()], |all: Vec<Vec<[usize; 2]>>, _| {
    let longer = all.iter().flat_map(|a| one.map(|o| [&a[..], &[o]].concat()));
    longer.collect()
  })
}

/// Two and three devices, in the orders their clocks can give. The block keeps its place, its ink and its text, and undo
/// and redo go on working everywhere.
#[test]
fn what_several_devices_delete_and_bring_back_is_there_once() {
  for n in [2, 3] {
    for kind in KINDS {
      for delays in delays(n) {
        let what = format!("{kind:?}, {delays:?}");
        let mut all = devices(n as u128);
        let before = all[0].page().unwrap().blocks;
        for (ed, late) in all.iter_mut().zip(&delays) {
          write_nothing(ed, late[0]);
          delete(ed, kind);
          write_nothing(ed, late[1]);
          assert!(ed.undo().unwrap());
        }
        let after = settle(&mut all);
        assert_eq!(
          (after.len(), strokes(&after)),
          (before.len(), strokes(&before)),
          "{what}"
        );
        assert_eq!(after, before, "{what}");
        assert_eq!(conflicts(&all[0]), [], "{what}");
        // gone and back again on every device in turn
        for i in 0..n {
          assert!(all[i].redo().unwrap(), "{what}");
          assert!(find(&all[i], kind).is_none(), "{what}");
          settle(&mut all);
          assert!(all.iter().all(|ed| find(ed, kind).is_none()), "{what}");
          assert!(all[i].undo().unwrap(), "{what}");
          assert_eq!(settle(&mut all), before, "{what}");
        }
      }
    }
  }
}

/// Everybody deletes; they hear of it, and then each takes it back.
#[test]
fn an_undo_after_the_others_undo_was_read_changes_nothing_and_can_be_redone() {
  for kind in KINDS {
    let mut all = devices(3);
    let before = all[0].page().unwrap().blocks;
    all.iter_mut().for_each(|ed| delete(ed, kind));
    settle(&mut all);
    for i in 0..3 {
      all[i].undo().unwrap();
      assert_eq!(all[i].page().unwrap().blocks, before, "{kind:?}");
      assert_eq!(settle(&mut all), before, "{kind:?}");
    }
    assert_eq!(conflicts(&all[0]), []);
    all[1].redo().unwrap();
    settle(&mut all);
    assert!(find(&all[0], kind).is_none(), "{kind:?}");
    all[1].undo().unwrap();
    assert_eq!(settle(&mut all), before, "{kind:?}");
  }
}

/// What a device does to the item before it deletes it and after it is back.
fn edit(ed: &mut Ed, kind: Kind, device: usize, again: bool) {
  let n = 20 + 2 * device + usize::from(again);
  match kind {
    Kind::Layer => {
      let y = 10.0 + 10.0 * n as f32;
      ed.add_stroke(stroke(n, 10.0, y)).unwrap();
    }
    Kind::PdfPage => ed.add_stroke(stroke(n, 60.0, 310.0 + 10.0 * n as f32)).unwrap(),
    Kind::Picture => {
      select(ed, kind);
      ed.move_selection(1.0, 0.0).unwrap();
      ed.clear_selection();
    }
    Kind::Text => {
      ed.set_tool(Tool::Text).unwrap();
      ed.text_click(WORDS).unwrap();
      ed.text_move(Motion::DocEnd, false).unwrap();
      ed.text_insert(&format!(" {n}")).unwrap();
      ed.text_blur().unwrap();
      ed.set_tool(Tool::Lasso).unwrap();
    }
  }
}

/// Everybody also edits what it deletes, before and after: nothing of that is lost, in any order, and nothing is there
/// twice.
#[test]
fn edits_of_all_devices_are_in_what_comes_back() {
  for n in [2, 3] {
    for kind in KINDS {
      for (round, delays) in delays(n).into_iter().enumerate() {
        let what = format!("{kind:?}, {delays:?}");
        let mut all = devices(n as u128);
        let before = all[0].page().unwrap().blocks;
        for (i, late) in delays.iter().enumerate() {
          let ed = &mut all[i];
          write_nothing(ed, late[0]);
          edit(ed, kind, i, false);
          delete(ed, kind);
          write_nothing(ed, late[1]);
          assert!(ed.undo().unwrap());
          edit(ed, kind, i, true);
          if (round + i) % 3 == 0 {
            let ed = restart(all.remove(i));
            all.insert(i, ed);
          }
        }
        let blocks = settle(&mut all);
        let ids = |blocks: &[Block]| -> Vec<BlockId> { blocks.iter().map(|b| b.id).collect() };
        // others may have made a layer of their own for what they drew
        let kept: Vec<BlockId> = ids(&blocks).into_iter().filter(|b| ids(&before).contains(b)).collect();
        assert_eq!(kept, ids(&before), "{what}");
        let new = (0..2 * n).map(|k| 20 + k);
        let there = strokes(&blocks);
        assert_eq!(
          there.iter().collect::<BTreeSet<_>>().len(),
          there.len(),
          "twice, {what}"
        );
        match kind {
          Kind::Layer | Kind::PdfPage => {
            let all_drawn: BTreeSet<usize> = (0..8).chain(new).collect();
            assert_eq!(there.into_iter().collect::<BTreeSet<_>>(), all_drawn, "{what}");
          }
          Kind::Picture => {
            assert_eq!(blocks.len(), before.len(), "{what}");
            let x = find(&all[0], kind).unwrap().position.x;
            assert_eq!(x, 102.0, "both moves of one device, {what}");
          }
          Kind::Text => {
            assert_eq!(blocks.len(), before.len(), "{what}");
            let BlockContent::Text(t) = find(&all[0], kind).unwrap().content else {
              panic!()
            };
            let text = t.plain_text();
            assert!(
              new.map(|k| format!(" {k}")).all(|w| text.contains(&w)),
              "{text:?}, {what}"
            );
            assert_eq!(text.matches("shared").count(), 1, "{text:?}, {what}");
          }
        }
        let lost = conflicts(&all[0])
          .into_iter()
          .filter(|c| matches!(c.kind, ConflictKind::DeleteWon | ConflictKind::TextReplaced));
        assert_eq!(lost.count(), 0, "{what}: {:?}", conflicts(&all[0]));
      }
    }
  }
}

/// One device deletes a layer and takes that back while another one, which knows nothing of it, draws, erases and moves.
#[test]
fn undo_of_a_delete_takes_nothing_of_others_away() {
  for late in delays(2) {
    let what = format!("{late:?}");
    let mut all = devices(2);
    let [a, b] = &mut all[..] else { panic!() };
    write_nothing(a, late[0][0]);
    delete(a, Kind::Layer);
    write_nothing(b, late[1][0]);
    let layer = find(b, Kind::Layer).unwrap().id;
    b.add_stroke(stroke(30, 10.0, 60.0)).unwrap();
    b.select(vec![Item::Stroke(layer, id(1))]);
    b.delete_selection().unwrap();
    b.select(vec![Item::Stroke(layer, id(2))]);
    b.move_selection(3.0, 0.0).unwrap();
    write_nothing(a, late[0][1]);
    write_nothing(b, late[1][1]);
    // what the other one did is known, or is not
    if late[1][1] == 0 {
      sync(b, a);
    }
    assert!(a.undo().unwrap());
    let blocks = settle(&mut all);
    let there = strokes(&blocks);
    assert_eq!(
      there.iter().copied().collect::<BTreeSet<_>>(),
      [0, 2, 3, 4, 5, 6, 7, 30].into(),
      "{what}"
    );
    let BlockContent::Ink(ink) = find(&all[0], Kind::Layer).unwrap().content else {
      panic!()
    };
    let moved = ink.strokes.iter().find(|s| s.id == id(2)).unwrap();
    assert_eq!(moved.points.first().unwrap().x, 13.0, "{what}");
    assert_eq!(conflicts(&all[0]), [], "{what}");
    // and what the other one erased comes back to its place
    let [a, b] = &mut all[..] else { panic!() };
    b.undo_many(2).unwrap();
    sync(b, a);
    let BlockContent::Ink(ink) = find(a, Kind::Layer).unwrap().content else {
      panic!()
    };
    let order: Vec<_> = ink.strokes.iter().map(|s| s.id).take(4).collect();
    assert_eq!(order, [0, 1, 2, 3].map(id), "{what}");
  }
}

/// A redo that knows nothing of what others drew since wins, and says so.
#[test]
fn a_redone_delete_reports_what_it_takes() {
  let mut all = devices(2);
  let [a, b] = &mut all[..] else { panic!() };
  delete(a, Kind::Picture);
  a.undo().unwrap();
  sync(a, b);
  select(b, Kind::Picture);
  b.move_selection(9.0, 0.0).unwrap();
  a.redo().unwrap();
  settle(&mut all);
  assert!(all.iter().all(|ed| find(ed, Kind::Picture).is_none()));
  let found = conflicts(&all[0]);
  assert_eq!(found.len(), 1, "{found:?}");
  assert_eq!(found[0].kind, ConflictKind::DeleteWon);
  // back with the move, and nothing is lost any more
  all[0].undo().unwrap();
  settle(&mut all);
  assert_eq!(find(&all[1], Kind::Picture).unwrap().position.x, 109.0);
  assert_eq!(conflicts(&all[1]), []);
}

/// Files that come late, in part, and as conflict copies.
#[test]
fn late_files_and_conflict_copies_make_no_second_one() {
  for kind in KINDS {
    let mut all = devices(3);
    let before = all[0].page().unwrap().blocks;
    for ed in &mut all {
      ed.store_mut().unwrap().set_segment_limit(200);
      delete(ed, kind);
      ed.undo().unwrap();
      ed.redo().unwrap();
      ed.undo().unwrap();
    }
    let mut folder = MemoryStorage::new();
    for ed in &all {
      for (path, data) in ed.store().unwrap().storage().files() {
        if folder.files().get(path).is_none_or(|old| old.len() < data.len()) {
          folder.put(path, data.clone());
        }
      }
    }
    let logs: Vec<_> = folder.files().iter().filter(|(p, _)| p.starts_with("log/")).collect();
    let page = all[0].page_id().unwrap();
    for backwards in [false, true] {
      let mut start = folder.clone();
      logs.iter().for_each(|(p, _)| _ = start.delete(p));
      let mut late = Store::open_with_cache(start, MemoryStorage::new(), Uuid::from_u128(98)).unwrap();
      late.set_page_cache_budget(0);
      for i in 0..logs.len() {
        let (path, data) = logs[if backwards { logs.len() - 1 - i } else { i }];
        let half = data[..data.len() / 2]
          .iter()
          .rposition(|b| *b == b'\n')
          .map_or(0, |n| n + 1);
        late
          .storage_mut()
          .put(&path.replace(".jsonl", " (copy).jsonl"), data[..half].to_vec());
        late.refresh().unwrap();
        late.storage_mut().put(path, data.clone());
        late.refresh().unwrap();
        late.write_snapshot().unwrap();
        let cache = late.cache().unwrap().clone();
        late = Store::open_with_cache(late.storage().clone(), cache, late.device()).unwrap();
        late.set_page_cache_budget(0);
      }
      assert_eq!(
        late.page(page).unwrap().unwrap().blocks,
        before,
        "{kind:?}, {backwards}"
      );
      assert_eq!(late.sync_status().conflicts, []);
    }
  }
}
