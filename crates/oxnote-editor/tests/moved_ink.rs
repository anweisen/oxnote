//! Ink moved onto a picture or PDF page above its layer goes on top of it (M18-5).

mod common;

use std::collections::{HashMap, HashSet};

use oxnote_core::*;
use oxnote_editor::{Editor, Item, PdfInsert, PointerKind, Sample, Tool};
use oxnote_pdf::testpdf;
use oxnote_store::{MemoryStorage, Op, Store, into_ops};
use uuid::Uuid;

type Ed = Editor<MemoryStorage>;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n0123456789";

fn id(i: usize) -> StrokeId {
  StrokeId(Uuid::from_u128(1000 + i as u128))
}

fn number(id: StrokeId) -> usize {
  (id.0.as_u128() - 1000) as usize
}

/// 20 pt wide, from (x, y).
fn stroke(i: usize, x: f32, y: f32) -> Stroke {
  Stroke {
    id: id(i),
    tool: if i % 3 == 1 { InkTool::Highlighter } else { InkTool::Pen },
    color: Color::BLACK,
    width: 2.0,
    fit_to_curve: false,
    points: vec![InkPoint::new(x, y), InkPoint::new(x + 20.0, y)].into(),
  }
}

/// `n` devices with an empty page.
fn devices(n: u128) -> Vec<Ed> {
  let page = Page::new("");
  let id = page.id;
  let mut nb = Notebook::new("n");
  nb.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "S".into(),
    color: None,
    pages: vec![page],
  }));
  let mut store = Store::create(MemoryStorage::new(), nb.id, Uuid::from_u128(1)).unwrap();
  store.apply(into_ops(nb), 0).unwrap();
  let folder = store.storage().clone();
  let all = (1..=n).map(|d| {
    let mut ed = Editor::new(Store::open_with_cache(folder.clone(), MemoryStorage::new(), Uuid::from_u128(d)).unwrap());
    ed.open_page(id).unwrap();
    ed
  });
  all.collect()
}

fn editor() -> Ed {
  devices(1).pop().unwrap()
}

/// 200 x 200 pt.
fn picture(ed: &mut Ed, x: f32, y: f32) -> BlockId {
  let id = ed.insert_image(PNG, (400, 400), Point::new(x, y), 200.0, None).unwrap();
  ed.clear_selection();
  id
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

/// What `ed` writes next sorts after what others write now.
fn get_ahead(ed: &mut Ed) {
  write_nothing(ed, 50);
}

fn write_nothing(ed: &mut Ed, times: usize) {
  let nothing = Op::SetNotebook {
    name: None,
    color: None,
  };
  ed.store_mut().unwrap().apply(vec![nothing; times], 0).unwrap();
}

/// The strokes of each block in drawing order, `None` for what is not ink. Empty ink blocks are left out.
fn order(ed: &Ed) -> Vec<Option<Vec<usize>>> {
  let blocks = ed.page().unwrap().blocks;
  let all = blocks.iter().map(|b| match &b.content {
    BlockContent::Ink(ink) => Some(ink.strokes.iter().map(|s| number(s.id)).collect()),
    _ => None,
  });
  all
    .filter(|b: &Option<Vec<_>>| b.as_ref().is_none_or(|s| !s.is_empty()))
    .collect()
}

/// Where each stroke begins on the page.
fn places(ed: &mut Ed) -> HashMap<usize, (f32, f32)> {
  let found = items(ed);
  ed.select(found.clone());
  let strokes = ed.selected_strokes().unwrap();
  ed.clear_selection();
  let at = |(_, o, s): &(BlockId, Point, Stroke)| {
    let p = s.points.first().unwrap();
    (number(s.id), ((p.x + o.x).round(), (p.y + o.y).round()))
  };
  let places: HashMap<_, _> = strokes.iter().map(at).collect();
  assert_eq!(places.len(), found.len(), "a stroke is there twice");
  places
}

fn items(ed: &Ed) -> Vec<Item> {
  let mut out = Vec::new();
  for b in ed.page().unwrap().blocks {
    if let BlockContent::Ink(ink) = &b.content {
      out.extend(ink.strokes.iter().map(|s| Item::Stroke(b.id, s.id)));
    }
  }
  out
}

fn select(ed: &mut Ed, strokes: &[usize]) {
  let mut found = items(ed);
  found.retain(|i| matches!(i, Item::Stroke(_, s) if strokes.contains(&number(*s))));
  ed.select(found);
}

fn drag(ed: &mut Ed, strokes: &[usize], dx: f32, dy: f32) {
  select(ed, strokes);
  ed.move_selection(dx, dy).unwrap();
}

fn check_reopened(ed: &Ed) {
  let storage = ed.store().unwrap().storage().clone();
  let fresh = Store::open(storage, Uuid::from_u128(99)).unwrap();
  assert_eq!(fresh.notebook(), ed.notebook());
}

#[test]
fn ink_dragged_onto_a_later_picture_goes_above_it() {
  let mut ed = editor();
  for i in 0..4 {
    ed.add_stroke(stroke(i, 10.0, 10.0 + 10.0 * i as f32)).unwrap();
  }
  picture(&mut ed, 100.0, 100.0);
  let before = ed.page().unwrap();
  let steps = ed.undo_len();

  // with the lasso, as the hosts do it
  ed.set_tool(Tool::Lasso).unwrap();
  let at = |x: f32, y: f32, t| Sample::new(x, y, t);
  ed.pointer_down(PointerKind::Mouse, at(5.0, 15.0, 0)).unwrap();
  let path = [(40.0, 15.0), (40.0, 35.0), (5.0, 35.0), (5.0, 15.0)];
  ed.pointer_move(&path.map(|(x, y)| at(x, y, 1))).unwrap();
  ed.pointer_up().unwrap();
  assert_eq!(ed.selection().len(), 2);
  ed.pointer_down(PointerKind::Mouse, at(20.0, 25.0, 2)).unwrap();
  ed.pointer_move(&[at(170.0, 175.0, 3)]).unwrap();
  ed.take_delta();
  ed.pointer_up().unwrap();

  let moved = [Some(vec![0, 3]), None, Some(vec![1, 2])];
  assert_eq!(order(&ed), moved);
  assert_eq!(ed.undo_len(), steps + 1);
  let delta = ed.take_delta();
  assert!(!delta.reload);
  assert_eq!((delta.added_strokes.len(), delta.removed_strokes.len()), (2, 2));
  assert_eq!(ed.selection().len(), 2, "still selected");
  let bounds = ed.selection_bounds().unwrap().unwrap();
  assert!(bounds.origin.x > 150.0 && bounds.origin.y > 150.0, "{bounds:?}");
  check_reopened(&ed);

  assert!(ed.undo().unwrap());
  assert_eq!(order(&ed), [Some(vec![0, 1, 2, 3]), None]);
  assert_eq!(ed.page().unwrap().blocks[..2], before.blocks[..]);
  assert_eq!(ed.selection().len(), 2, "still selected");
  check_reopened(&ed);
  assert!(ed.redo().unwrap());
  assert_eq!(order(&ed), moved);
  check_reopened(&ed);

  // what is drawn there next goes on top of it
  ed.add_stroke(stroke(9, 150.0, 160.0)).unwrap();
  assert_eq!(order(&ed), [Some(vec![0, 3]), None, Some(vec![1, 2, 9])]);
  // everything back to the start and forth again
  while ed.undo().unwrap() {}
  assert_eq!(order(&ed), Vec::<Option<Vec<usize>>>::new());
  while ed.redo().unwrap() {}
  assert_eq!(order(&ed), [Some(vec![0, 3]), None, Some(vec![1, 2, 9])]);
  check_reopened(&ed);
}

/// Beside the picture nothing changes; if one stroke of the selection would be hidden, all of it goes on top, in its
/// order; from there it stays on top.
#[test]
fn a_selection_goes_on_top_as_a_whole_and_stays_there() {
  let mut ed = editor();
  for i in 0..4 {
    ed.add_stroke(stroke(i, 10.0, 10.0 + 10.0 * i as f32)).unwrap();
  }
  picture(&mut ed, 100.0, 100.0);
  drag(&mut ed, &[0, 2], 5.0, 0.0);
  assert_eq!(order(&ed), [Some(vec![0, 1, 2, 3]), None]);
  // only the last one reaches the picture, with its width
  drag(&mut ed, &[0, 2], 0.0, 69.5);
  assert_eq!(order(&ed), [Some(vec![0, 1, 2, 3]), None]);
  drag(&mut ed, &[0, 2], 100.0, 0.0);
  assert_eq!(order(&ed), [Some(vec![1, 3]), None, Some(vec![0, 2])]);
  drag(&mut ed, &[0], 0.0, 300.0);
  assert_eq!(order(&ed), [Some(vec![1, 3]), None, Some(vec![0, 2])]);
  // the layer that is there takes more
  drag(&mut ed, &[3], 100.0, 100.0);
  assert_eq!(order(&ed), [Some(vec![1]), None, Some(vec![0, 2, 3])]);
  // 1 was drawn below 2: they do not change places, though 2 is in the topmost layer already
  drag(&mut ed, &[1, 2], 100.0, 90.0);
  assert_eq!(order(&ed), [None, Some(vec![0, 3]), Some(vec![1, 2])]);
  check_reopened(&ed);
}

/// Ink selected together with a picture stays in its layer: only a selection of ink alone is lifted (M18-6).
#[test]
fn ink_that_moves_with_a_picture_stays_in_its_layer() {
  let mut ed = editor();
  ed.add_stroke(stroke(0, 10.0, 10.0)).unwrap();
  let p = picture(&mut ed, 100.0, 0.0);
  picture(&mut ed, 400.0, 0.0);
  let both = [items(&ed), vec![Item::Block(p)]].concat();
  ed.select(both.clone());
  ed.move_selection(100.0, 0.0).unwrap();
  assert_eq!(order(&ed), [Some(vec![0]), None, None]);
  // onto the other picture, which hides both
  ed.move_selection(300.0, 0.0).unwrap();
  assert_eq!(order(&ed), [Some(vec![0]), None, None]);
  assert_eq!(places(&mut ed)[&0], (410.0, 10.0));
}

/// Ink that a picture hides stays hidden when both are moved a little, or only the ink.
#[test]
fn ink_hidden_below_a_picture_stays_hidden() {
  let mut ed = editor();
  ed.add_stroke(stroke(0, 150.0, 150.0)).unwrap();
  let p = picture(&mut ed, 100.0, 100.0);
  drag(&mut ed, &[0], 3.0, 0.0);
  assert_eq!(order(&ed), [Some(vec![0]), None]);
  let both = [items(&ed), vec![Item::Block(p)]].concat();
  ed.select(both);
  ed.move_selection(5.0, 0.0).unwrap();
  assert_eq!(order(&ed), [Some(vec![0]), None]);
}

/// Other ink of the selection goes on top without the ink that was hidden.
#[test]
fn hidden_ink_stays_below_when_other_ink_goes_on_top() {
  let mut ed = editor();
  ed.add_stroke(stroke(0, 150.0, 150.0)).unwrap();
  ed.add_stroke(stroke(1, 10.0, 150.0)).unwrap();
  // half of it is in sight
  ed.add_stroke(stroke(2, 90.0, 160.0)).unwrap();
  picture(&mut ed, 100.0, 100.0);
  drag(&mut ed, &[0, 1, 2], 120.0, 10.0);
  assert_eq!(order(&ed), [Some(vec![0]), None, Some(vec![1, 2])]);
  assert_eq!(ed.selection().len(), 3, "still selected");
  let want = HashMap::from([(0, (270.0, 160.0)), (1, (130.0, 160.0)), (2, (210.0, 170.0))]);
  assert_eq!(places(&mut ed), want);
  check_reopened(&ed);
  ed.undo().unwrap();
  assert_eq!(order(&ed), [Some(vec![0, 1, 2]), None]);
  assert_eq!(places(&mut ed)[&0], (150.0, 150.0));
  ed.redo().unwrap();
  assert_eq!(places(&mut ed), want);
  check_reopened(&ed);
}

/// Undo of a drawing leaves its layer: another device may still have ink of another origin in it.
#[test]
fn undo_of_a_drawing_takes_no_other_ink_with_it() {
  for on_pdf in [false, true] {
    let mut all = devices(2);
    let [a, b] = &mut all[..] else { panic!() };
    if on_pdf {
      let options = PdfInsert {
        pages: Some(0..1),
        ..Default::default()
      };
      a.insert_pdf(&testpdf::lecture_v1(), Point::new(0.0, 0.0), options)
        .unwrap();
      a.clear_selection();
    }
    a.add_stroke(stroke(0, 10.0, 10.0)).unwrap();
    picture(a, 100.0, 100.0);
    sync(a, b);
    b.add_stroke(stroke(1, 150.0, 150.0)).unwrap();
    drag(b, &[0], 120.0, 120.0);
    let last = order(b).pop().flatten();
    assert_eq!(last, Some(vec![1, 0]), "in the layer of the drawing");
    sync(b, a);
    b.undo().unwrap();
    // offline, still in the layer that the drawing made: this sorts between the two undos
    write_nothing(a, 1);
    drag(a, &[0], 3.0, 0.0);
    b.undo().unwrap();
    sync(a, b);
    sync(b, a);
    assert_eq!(
      places(a).into_keys().collect::<Vec<_>>(),
      [0],
      "on a PDF page: {on_pdf}"
    );
    assert_eq!(places(a), places(b));
    check_reopened(a);
  }
}

/// However often ink goes onto a picture and back, no layers pile up.
#[test]
fn layers_left_by_undo_are_used_again() {
  let mut ed = editor();
  let options = PdfInsert {
    pages: Some(0..1),
    ..Default::default()
  };
  ed.insert_pdf(&testpdf::lecture_v1(), Point::new(300.0, 0.0), options)
    .unwrap();
  ed.clear_selection();
  for i in 0..4 {
    // by turns beside the page and on it
    let x = if i % 2 == 0 { 10.0 } else { 350.0 };
    ed.add_stroke(stroke(i, x, 20.0 + 10.0 * i as f32)).unwrap();
  }
  picture(&mut ed, 100.0, 300.0);
  picture(&mut ed, 400.0, 300.0);
  let before = (order(&ed), places(&mut ed));
  let mut most = 0;
  for round in 0..20 {
    let strokes: &[usize] = [&[0, 1][..], &[0, 1, 2, 3], &[1], &[2]][round % 4];
    drag(&mut ed, strokes, 120.0, 320.0);
    assert_ne!(order(&ed), before.0);
    let there = places(&mut ed);
    ed.undo().unwrap();
    assert_eq!((order(&ed), places(&mut ed)), before, "round {round}");
    ed.redo().unwrap();
    assert_eq!(places(&mut ed), there, "round {round}");
    ed.undo().unwrap();
    // and a drawing on the picture
    ed.add_stroke(stroke(10 + round, 150.0, 350.0)).unwrap();
    ed.add_stroke(stroke(50 + round, 450.0, 350.0)).unwrap();
    ed.undo_many(2).unwrap();
    let blocks = ed.page().unwrap().blocks.len();
    if round < 4 {
      most = blocks;
    }
    assert!(blocks <= most, "{blocks} blocks after round {round}");
  }
  assert!(most <= 10, "{most} blocks");
  check_reopened(&ed);
}

#[test]
fn ink_on_a_pdf_page_keeps_its_page_and_goes_above_pages_that_hide_it() {
  let pdf = testpdf::lecture_v1();
  let mut ed = editor();
  ed.add_stroke(stroke(0, 10.0, 10.0)).unwrap();
  let options = PdfInsert {
    pages: Some(0..1),
    ..Default::default()
  };
  ed.insert_pdf(&pdf, Point::new(100.0, 30.0), options).unwrap();
  ed.add_stroke(stroke(1, 150.0, 50.0)).unwrap();
  assert_eq!(order(&ed), [Some(vec![0]), None, Some(vec![1])]);
  let anchor = ed.page().unwrap().blocks[2].anchor;
  assert!(anchor.is_some());
  // onto the PDF page
  drag(&mut ed, &[0], 200.0, 200.0);
  assert_eq!(order(&ed), [None, Some(vec![1]), Some(vec![0])]);
  // from the PDF page onto a picture on it: still the page's
  picture(&mut ed, 300.0, 300.0);
  drag(&mut ed, &[1], 200.0, 300.0);
  assert_eq!(order(&ed), [None, Some(vec![0]), None, Some(vec![1])]);
  let page = ed.page().unwrap();
  assert_eq!(page.blocks.last().unwrap().anchor, anchor);
  let at = places(&mut ed);
  assert_eq!((at[&0], at[&1]), ((210.0, 210.0), (350.0, 350.0)));
  let printout = page
    .blocks
    .iter()
    .find(|b| matches!(b.content, BlockContent::PdfPage(_)));
  ed.select(vec![Item::Block(printout.unwrap().id)]);
  ed.move_selection(7.0, 0.0).unwrap();
  assert_eq!(places(&mut ed)[&1], (357.0, 350.0));
  for _ in 0..4 {
    ed.undo().unwrap();
  }
  assert_eq!(places(&mut ed), HashMap::from([(0, (10.0, 10.0)), (1, (150.0, 50.0))]));
  check_reopened(&ed);
}

/// Ink on a PDF page moves once when the page and the ink are both selected.
#[test]
fn ink_selected_with_the_page_that_carries_it_moves_once() {
  let mut ed = editor();
  ed.insert_pdf(&testpdf::lecture_v1(), Point::new(100.0, 30.0), PdfInsert::default())
    .unwrap();
  ed.add_stroke(stroke(0, 150.0, 50.0)).unwrap();
  let page = ed.page().unwrap();
  let printout = page
    .blocks
    .iter()
    .find(|b| matches!(b.content, BlockContent::PdfPage(_)));
  let printout = Item::Block(printout.unwrap().id);
  let ink = items(&ed);
  ed.select([vec![printout], ink].concat());
  ed.move_selection(7.0, 3.0).unwrap();
  assert_eq!(places(&mut ed)[&0], (157.0, 53.0));
  ed.undo().unwrap();
  assert_eq!(places(&mut ed)[&0], (150.0, 50.0));
}

/// Whichever device is the later one, each stroke is there once, where one of them put it.
#[test]
fn two_devices_move_the_same_ink() {
  for later in [0, 1] {
    for away in [false, true] {
      let mut all = devices(2);
      let [a, b] = &mut all[..] else { panic!() };
      for i in 0..3 {
        a.add_stroke(stroke(i, 10.0, 10.0 + 10.0 * i as f32)).unwrap();
      }
      picture(a, 100.0, 100.0);
      sync(a, b);
      get_ahead(if later == 0 { a } else { b });
      drag(a, &[0, 1], 100.0, 100.0);
      // onto the picture as well, or beside it, where it stays in its layer
      let (dx, dy) = if away { (0.0, 400.0) } else { (150.0, 150.0) };
      drag(b, &[1, 2], dx, dy);
      let what = format!("later: {later}, away: {away}");
      sync(a, b);
      sync(b, a);
      assert_eq!(order(a), order(b), "{what}");
      let one = if later == 0 {
        (110.0, 120.0)
      } else {
        (10.0 + dx, 20.0 + dy)
      };
      let two = (10.0 + dx, 30.0 + dy);
      let want = HashMap::from([(0, (110.0, 110.0)), (1, one), (2, two)]);
      assert_eq!(places(a), want, "{what}");
      // what the other one moved since stays there
      a.undo().unwrap();
      let one = if later == 0 { (10.0, 20.0) } else { one };
      let want = HashMap::from([(0, (10.0, 10.0)), (1, one), (2, two)]);
      assert_eq!(places(a), want, "{what}");
      sync(a, b);
      b.undo().unwrap();
      let want = HashMap::from([(0, (10.0, 10.0)), (1, (10.0, 20.0)), (2, (10.0, 30.0))]);
      assert_eq!(places(b), want, "{what}");
      sync(b, a);
      assert_eq!(places(a), want, "{what}");
      check_reopened(a);
    }
  }
}

/// A stroke erased on one device while another moves it onto a picture is gone, and comes back once.
#[test]
fn a_stroke_erased_while_it_is_moved_onto_a_picture() {
  for later in [0, 1] {
    let mut all = devices(2);
    let [a, b] = &mut all[..] else { panic!() };
    (0..2).for_each(|i| a.add_stroke(stroke(i, 10.0, 10.0)).unwrap());
    picture(a, 100.0, 100.0);
    sync(a, b);
    get_ahead(if later == 0 { a } else { b });
    drag(a, &[0], 100.0, 100.0);
    select(b, &[0]);
    b.delete_selection().unwrap();
    sync(a, b);
    sync(b, a);
    assert_eq!(
      (order(a), order(b)),
      (vec![Some(vec![1]), None], vec![Some(vec![1]), None])
    );
    b.undo().unwrap();
    assert_eq!(places(b).len(), 2);
    sync(b, a);
    assert_eq!(places(a), places(b));
    check_reopened(a);
  }
}

struct Rng(u64);

impl Rng {
  fn below(&mut self, n: usize) -> usize {
    self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = self.0;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    ((z ^ (z >> 31)) >> 1) as usize % n.max(1)
  }
}

/// What a sync client that is not done yet leaves: the start of one log, sometimes also as a conflict copy.
fn sync_part(rng: &mut Rng, from: &Ed, to: &mut Ed) {
  let files = from.store().unwrap().storage().clone();
  let logs: Vec<_> = files.files().iter().filter(|(p, _)| p.starts_with("log/")).collect();
  let (path, data) = logs[rng.below(logs.len())];
  let ends: Vec<usize> = (1..=data.len()).filter(|i| data[i - 1] == b'\n').collect();
  let part = data[..ends[rng.below(ends.len())]].to_vec();
  let storage = to.store_mut().unwrap().storage_mut();
  if rng.below(3) == 0 {
    storage.put(&path.replace(".jsonl", " (conflicted copy).jsonl"), part);
  } else if storage.files().get(path).is_none_or(|old| old.len() < part.len()) {
    storage.put(path, part);
  }
  to.refresh().unwrap();
}

/// The app is closed and opened again, from its snapshot.
fn restart(ed: Ed) -> Ed {
  let page = ed.page_id().unwrap();
  let mut store = ed.into_store().unwrap().unwrap();
  store.write_snapshot().unwrap();
  let cache = store.cache().unwrap().clone();
  let store = Store::open_with_cache(store.storage().clone(), cache, store.device()).unwrap();
  assert!(store.cache_warm());
  let mut ed = Editor::new(store);
  ed.open_page(page).unwrap();
  ed
}

/// Three devices move, draw, erase, undo and redo between pictures and on a PDF page, delete layers and start again
/// from their snapshots. No stroke is ever there twice, all devices end up with what a replay of the logs gives, and
/// only what was erased or taken back is missing. While logs are missing a stroke may show twice: with those it is
/// looked at once all are there.
fn random_history(seed: u64) {
  let mut rng = Rng(seed * 31 + 5);
  let (on_pdf, parts) = (rng.below(2) == 0, rng.below(3) == 0);
  let mut all = devices(3);
  let first = [3, 40][rng.below(2)];
  for i in 0..first {
    if i == first / 2 && on_pdf {
      let options = PdfInsert {
        pages: Some(0..1),
        ..Default::default()
      };
      let at = Point::new(200.0, 50.0);
      all[0].insert_pdf(&testpdf::lecture_v1(), at, options).unwrap();
      all[0].clear_selection();
    }
    let (x, y) = (rng.below(500) as f32, rng.below(500) as f32);
    all[0].add_stroke(stroke(i, x, y)).unwrap();
  }
  picture(&mut all[0], 100.0, 100.0);
  let (a, others) = all.split_first_mut().unwrap();
  others.iter_mut().for_each(|b| sync(a, b));
  // undo of a drawing takes strokes away: without erasing there is none
  let erasing = rng.below(2) == 0;
  let mut drawn = first;
  let mut trace = Vec::new();
  for step in 0..50 {
    let i = rng.below(3);
    let what = match rng.below(14) {
      0..=2 => {
        let from = (i + 1 + rng.below(2)) % 3;
        let [to, from] = all.get_disjoint_mut([i, from]).unwrap();
        if parts && rng.below(3) > 0 {
          sync_part(&mut rng, from, to);
          "sync in part"
        } else {
          sync(from, to);
          "sync"
        }
      }
      12 if rng.below(2) == 0 => {
        let ed = restart(all.remove(i));
        all.insert(i, ed);
        "restart"
      }
      13 if erasing && rng.below(3) > 0 => {
        let blocks = all[i].page().unwrap().blocks;
        let layers = blocks.iter().filter(|b| matches!(b.content, BlockContent::Ink(_)));
        let layers: Vec<_> = layers.map(|b| Item::Block(b.id)).collect();
        if !layers.is_empty() {
          let layer = layers[rng.below(layers.len())];
          all[i].select(vec![layer]);
          all[i].delete_selection().unwrap();
        }
        "delete a layer"
      }
      3..=6 => {
        let found = items(&all[i]);
        let (at, n) = (rng.below(found.len()), 1 + rng.below(5));
        all[i].select(found.into_iter().skip(at).take(n).collect());
        let (dx, dy) = (rng.below(600) as f32 - 300.0, rng.below(600) as f32 - 300.0);
        all[i].move_selection(dx, dy).unwrap();
        "move"
      }
      7 if erasing => {
        let found = items(&all[i]);
        let at = rng.below(found.len());
        all[i].select(found.into_iter().skip(at).take(2).collect());
        all[i].delete_selection().unwrap();
        "erase"
      }
      7 if step % 3 == 0 => {
        picture(&mut all[i], rng.below(400) as f32, rng.below(400) as f32);
        "picture"
      }
      8 if erasing => {
        let (x, y) = (rng.below(500) as f32, rng.below(500) as f32);
        all[i].add_stroke(stroke(drawn, x, y)).unwrap();
        drawn += 1;
        "draw"
      }
      // the strokes at the start are not to be taken back
      9 | 10 if i > 0 => {
        all[i].undo_many(1 + rng.below(4)).unwrap();
        "undo"
      }
      _ => {
        all[i].redo_many(1 + rng.below(4)).unwrap();
        "redo"
      }
    };
    trace.push(format!("{step} device {i} {what} {:?}", order(&all[i])));
    let what = || format!("seed {seed}\n{}", trace.join("\n"));
    let storage = all[i].store().unwrap().storage().clone();
    let fresh = Store::open(storage, Uuid::from_u128(99)).unwrap();
    assert_eq!(fresh.notebook(), all[i].notebook(), "replay, {}", what());
    if !parts {
      check_strokes(&all[i], (!erasing).then_some(first), &what());
    }
  }
  let what = format!("in the end, seed {seed}\n{}", trace.join("\n"));
  for (from, to) in [(1, 0), (2, 0), (0, 1), (0, 2)] {
    let [to, from] = all.get_disjoint_mut([to, from]).unwrap();
    sync(from, to);
  }
  for ed in &all {
    assert_eq!(ed.notebook(), all[0].notebook(), "{what}");
    check_strokes(ed, (!erasing).then_some(first), &what);
    check_reopened(ed);
  }
}

/// Each is there once, and there are `count` of them.
fn check_strokes(ed: &Ed, count: Option<usize>, what: &str) {
  let there = items(ed);
  let ids: HashSet<_> = there.iter().map(s_of).collect();
  assert_eq!(ids.len(), there.len(), "a stroke is there twice, {what}");
  assert!(count.is_none_or(|n| n == ids.len()), "a stroke is lost, {what}");
}

fn s_of(item: &Item) -> StrokeId {
  match item {
    Item::Stroke(_, s) => *s,
    Item::Block(_) => panic!("not a stroke"),
  }
}

/// `OXNOTE_MOVED_INK=5000` runs that many.
#[test]
fn moved_ink_is_never_lost_or_doubled() {
  let rounds = std::env::var("OXNOTE_MOVED_INK").map_or(150, |n| n.parse().unwrap());
  std::thread::scope(|s| {
    for t in 0..4 {
      s.spawn(move || (t..rounds).step_by(4).for_each(random_history));
    }
  });
}

/// Deleting or moving a selection writes what was typed into a box that is still open, and deleting it closes it.
#[test]
fn an_open_text_box_is_written_before_its_selection_changes() {
  for delete in [true, false] {
    let mut ed = editor();
    let page = ed.page_id().unwrap();
    let words = Paragraph {
      runs: vec![TextRun::plain("shared")],
      ..Default::default()
    };
    let items = vec![TextItem::Paragraph(words)];
    let block = Block::new(Point::new(30.0, 30.0), BlockContent::Text(TextContent { items }));
    let id = block.id;
    let create = Op::CreateBlock {
      page,
      pos: "a0".into(),
      block,
    };
    ed.store_mut().unwrap().apply(vec![create], 0).unwrap();
    ed.open_page(page).unwrap();
    ed.set_tool(Tool::Text).unwrap();
    ed.text_click(Point::new(32.0, 32.0)).unwrap();
    ed.text_insert("one ").unwrap();
    ed.select(vec![Item::Block(id)]);
    if delete {
      ed.delete_selection().unwrap();
      assert!(ed.text_caret().is_none());
      assert!(ed.page().unwrap().blocks.is_empty());
      ed.undo().unwrap();
    } else {
      ed.move_selection(100.0, 0.0).unwrap();
      ed.text_insert("two ").unwrap();
      ed.text_blur().unwrap();
    }
    let blocks = &ed.page().unwrap().blocks;
    assert_eq!(blocks.len(), 1);
    let BlockContent::Text(t) = &blocks[0].content else {
      panic!("no text")
    };
    let TextItem::Paragraph(p) = &t.items[0] else {
      panic!("no words")
    };
    let text: String = p.runs.iter().map(|r| r.text.as_str()).collect();
    let (x, typed) = if delete { (30.0, "one ") } else { (130.0, "one two ") };
    assert!(text.contains(typed), "{text:?}");
    assert_eq!(blocks[0].position.x, x);
  }
}

/// The layer that the ink would have got is not there: what is drawn next goes on in the one before.
#[test]
fn a_move_that_cannot_be_written_leaves_the_layer_to_draw_in() {
  let start = editor();
  let page = start.page_id().unwrap();
  let files = common::Folder::new(start.store().unwrap().storage().clone());
  let mut ed: Editor<common::Folder> = Editor::new(Store::open(files, Uuid::from_u128(1)).unwrap());
  ed.open_page(page).unwrap();
  ed.add_stroke(stroke(0, 0.0, 0.0)).unwrap();
  ed.insert_image(PNG, (100, 100), Point::new(200.0, 0.0), 100.0, None)
    .unwrap();
  let layer = ed.page().unwrap().blocks[0].id;
  ed.select(vec![Item::Stroke(layer, id(0))]);
  ed.store_mut().unwrap().storage_mut().full = Some(common::Lands::Nothing);
  ed.move_selection(210.0, 10.0).unwrap_err();
  ed.store_mut().unwrap().storage_mut().full = None;
  ed.add_stroke(stroke(3, 0.0, 50.0)).unwrap();
  let blocks = ed.page().unwrap().blocks;
  let BlockContent::Ink(ink) = &blocks[0].content else {
    panic!()
  };
  assert_eq!((blocks.len(), ink.strokes.len()), (2, 2), "one layer and the picture");
}
