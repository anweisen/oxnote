//! Ink moved onto a picture or PDF page above its layer goes on top of it (M18-5).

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
    let mut ed = Editor::new(Store::open(folder.clone(), Uuid::from_u128(d)).unwrap());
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
  let nothing = Op::SetNotebook {
    name: None,
    color: None,
  };
  ed.store_mut().unwrap().apply(vec![nothing; 50], 0).unwrap();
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

/// A picture that is moved along hides at its new place, not at its old one.
#[test]
fn a_picture_that_moves_along_counts_where_it_lands() {
  let mut ed = editor();
  ed.add_stroke(stroke(0, 10.0, 10.0)).unwrap();
  let p = picture(&mut ed, 100.0, 0.0);
  select(&mut ed, &[0]);
  let both = [ed.selection(), &[Item::Block(p)]].concat();
  ed.select(both);
  ed.move_selection(100.0, 0.0).unwrap();
  assert_eq!(order(&ed), [Some(vec![0]), None]);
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

/// Three devices move, draw, erase, undo and redo between pictures. No stroke is ever there twice, all devices end up
/// with what a replay of the logs gives, and only what was erased or taken back is missing.
fn random_history(seed: u64) {
  let mut rng = Rng(seed * 31 + 5);
  let mut all = devices(3);
  let first = [3, 40][rng.below(2)];
  for i in 0..first {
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
    let what = match rng.below(12) {
      0..=2 => {
        let from = (i + 1 + rng.below(2)) % 3;
        let [to, from] = all.get_disjoint_mut([i, from]).unwrap();
        sync(from, to);
        "sync"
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
    let there = items(&all[i]);
    let ids: HashSet<_> = there.iter().map(s_of).collect();
    assert_eq!(ids.len(), there.len(), "a stroke is there twice, {}", what());
    if !erasing {
      assert_eq!(ids.len(), first, "a stroke is lost, {}", what());
    }
  }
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
