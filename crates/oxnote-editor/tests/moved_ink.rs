//! Ink moved onto a picture or PDF page above its layer goes on top of it (M18-5), and so does a selection with
//! pictures, text or PDF pages (M18-6).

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
    flat_ends: false,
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

/// What is drawn, from below: strokes, blocks that are not ink.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Drawn {
  Ink(usize),
  Block(BlockId),
}
use Drawn::{Block as B, Ink as I};

fn seen(ed: &Ed) -> Vec<Drawn> {
  let mut out = Vec::new();
  for b in ed.page().unwrap().blocks {
    match &b.content {
      BlockContent::Ink(ink) => out.extend(ink.strokes.iter().map(|s| I(number(s.id)))),
      _ => out.push(B(b.id)),
    }
  }
  out
}

fn choose(ed: &mut Ed, what: &[Drawn]) {
  let mut found: Vec<Item> = what
    .iter()
    .filter_map(|d| match d {
      B(b) => Some(Item::Block(*b)),
      I(_) => None,
    })
    .collect();
  let ink = items(ed);
  found.extend(ink.into_iter().filter(|i| what.contains(&I(number(s_of(i))))));
  assert_eq!(found.len(), what.len());
  ed.select(found);
}

fn drag_all(ed: &mut Ed, what: &[Drawn], dx: f32, dy: f32) {
  choose(ed, what);
  ed.move_selection(dx, dy).unwrap();
}

fn put(ed: &mut Ed, content: BlockContent, x: f32, y: f32, size: Size) -> BlockId {
  let page = ed.page_id().unwrap();
  let pos = format!("d{:0>4}", ed.page().unwrap().blocks.len());
  let mut block = Block::new(Point::new(x, y), content);
  block.size = Some(size);
  let id = block.id;
  let ops = vec![Op::CreateBlock { page, pos, block }];
  ed.store_mut().unwrap().apply(ops, 0).unwrap();
  ed.open_page(page).unwrap();
  id
}

fn text(ed: &mut Ed, x: f32, y: f32) -> BlockId {
  let words = Paragraph {
    runs: vec![TextRun::plain("words")],
    ..Default::default()
  };
  let items = vec![TextItem::Paragraph(words)];
  put(
    ed,
    BlockContent::Text(TextContent { items }),
    x,
    y,
    Size::new(60.0, 20.0),
  )
}

/// Text with a picture in it: ink drawn there goes above it.
fn card(ed: &mut Ed, x: f32, y: f32) -> BlockId {
  let items = vec![TextItem::Image(ImageContent::default())];
  put(
    ed,
    BlockContent::Text(TextContent { items }),
    x,
    y,
    Size::new(60.0, 20.0),
  )
}

fn file(ed: &mut Ed, x: f32, y: f32) -> BlockId {
  let content = FileContent {
    file_name: "a.zip".into(),
    asset: None,
  };
  put(ed, BlockContent::File(content), x, y, Size::new(60.0, 20.0))
}

fn background(ed: &mut Ed, x: f32, y: f32) -> BlockId {
  let size = Size::new(200.0, 200.0);
  let image = ImageContent {
    size: Some(size),
    background: true,
    ..Default::default()
  };
  put(ed, BlockContent::Image(image), x, y, size)
}

fn pdf_page(ed: &mut Ed, x: f32, y: f32) -> BlockId {
  let options = PdfInsert {
    pages: Some(0..1),
    ..Default::default()
  };
  ed.insert_pdf(&testpdf::lecture_v1(), Point::new(x, y), options)
    .unwrap();
  ed.clear_selection();
  let blocks = ed.page().unwrap().blocks;
  let page = blocks
    .iter()
    .rev()
    .find(|b| matches!(b.content, BlockContent::PdfPage(_)));
  page.unwrap().id
}

fn block_at(ed: &Ed, id: BlockId) -> (f32, f32) {
  let p = ed.block(id).unwrap().position;
  (p.x, p.y)
}

/// There and back twice, in one step.
fn check_undo(ed: &mut Ed, before: &[Drawn], at: &HashMap<usize, (f32, f32)>) {
  let (there, there_at) = (seen(ed), places(ed));
  for _ in 0..2 {
    assert!(ed.undo().unwrap());
    assert_eq!((&seen(ed)[..], &places(ed)), (before, at), "undone");
    check_reopened(ed);
    assert!(ed.redo().unwrap());
    assert_eq!((seen(ed), places(ed)), (there.clone(), there_at.clone()), "again");
    check_reopened(ed);
  }
}

/// A picture with ink on it and below it, and a text box with ink, dropped where a later picture hides them.
#[test]
fn a_selection_with_pictures_and_text_goes_on_top_in_its_order() {
  let mut ed = editor();
  // half of it is below the picture
  ed.add_stroke(stroke(0, 90.0, 20.0)).unwrap();
  let p = picture(&mut ed, 100.0, 0.0);
  ed.add_stroke(stroke(2, 120.0, 30.0)).unwrap();
  let t = card(&mut ed, 120.0, 50.0);
  ed.add_stroke(stroke(3, 130.0, 60.0)).unwrap();
  ed.add_stroke(stroke(5, 10.0, 300.0)).unwrap();
  let q = picture(&mut ed, 100.0, 400.0);
  ed.add_stroke(stroke(6, 150.0, 420.0)).unwrap();
  let before = vec![I(0), B(p), I(2), B(t), I(3), I(5), B(q), I(6)];
  assert_eq!(seen(&ed), before);
  let at = places(&mut ed);

  let group = [I(0), B(p), I(2), B(t), I(3)];
  // beside the other picture, and partly on it with what is above it already
  drag_all(&mut ed, &group, 0.0, 100.0);
  assert_eq!(seen(&ed), before);
  ed.undo().unwrap();
  let steps = ed.undo_len();
  drag_all(&mut ed, &group, 30.0, 410.0);
  assert_eq!(seen(&ed), [I(5), B(q), I(6), I(0), B(p), I(2), B(t), I(3)]);
  assert_eq!(ed.undo_len(), steps + 1);
  assert_eq!(ed.selection().len(), group.len(), "still selected");
  assert_eq!(places(&mut ed)[&3], (160.0, 470.0));
  assert_eq!((block_at(&ed, p), block_at(&ed, t)), ((130.0, 410.0), (150.0, 460.0)));
  check_undo(&mut ed, &before, &at);
  assert_eq!((block_at(&ed, p), block_at(&ed, t)), ((130.0, 410.0), (150.0, 460.0)));

  // on top it stays, and what is drawn there is above it
  let there = seen(&ed);
  drag_all(&mut ed, &group, 5.0, 5.0);
  assert_eq!(seen(&ed), there);
  ed.clear_selection();
  ed.add_stroke(stroke(9, 200.0, 450.0)).unwrap();
  assert_eq!(seen(&ed).last(), Some(&I(9)));
  check_reopened(&ed);
}

/// Without ink, and each kind of block alone.
#[test]
fn a_block_alone_goes_above_a_picture_that_would_hide_it() {
  for kind in 0..4 {
    let mut ed = editor();
    let b = match kind {
      0 => picture(&mut ed, 0.0, 0.0),
      1 => text(&mut ed, 0.0, 0.0),
      2 => pdf_page(&mut ed, 0.0, 0.0),
      _ => file(&mut ed, 0.0, 0.0),
    };
    let q = picture(&mut ed, 1000.0, 0.0);
    drag_all(&mut ed, &[B(b)], 300.0, 0.0);
    assert_eq!(seen(&ed), [B(b), B(q)], "kind {kind}, beside it");
    drag_all(&mut ed, &[B(b)], 720.0, 10.0);
    assert_eq!(seen(&ed), [B(q), B(b)], "kind {kind}");
    assert_eq!(block_at(&ed, b), (1020.0, 10.0));
    check_undo(&mut ed, &[B(b), B(q)], &HashMap::new());
    // a picture dropped on it covers it: nothing hides that picture
    drag_all(&mut ed, &[B(q)], 5.0, 0.0);
    assert_eq!(seen(&ed).len(), 2);
  }
}

/// A picture that lies on a PDF page or on another picture stays on it when that one is moved a little.
#[test]
fn what_lies_on_a_moved_picture_stays_on_it() {
  for pdf in [false, true] {
    let mut ed = editor();
    let add = if pdf { pdf_page } else { picture };
    let p = add(&mut ed, 0.0, 0.0);
    ed.add_stroke(stroke(0, 20.0, 20.0)).unwrap();
    let on = ed
      .insert_image(PNG, (400, 400), Point::new(50.0, 50.0), 40.0, None)
      .unwrap();
    ed.clear_selection();
    let q = picture(&mut ed, 1000.0, 0.0);
    drag_all(&mut ed, &[B(p)], 3.0, 0.0);
    assert_eq!(seen(&ed), [B(p), I(0), B(on), B(q)], "PDF page: {pdf}");
    // onto another one it goes above that
    drag_all(&mut ed, &[B(p)], 900.0, 0.0);
    assert_eq!(seen(&ed).last(), Some(&if pdf { I(0) } else { B(p) }));
  }
}

/// Notes on a scanned sheet stay in sight when it is moved a little, whether the next sheet touches it, overlaps it or
/// begins to.
#[test]
fn notes_on_a_moved_sheet_stay_in_sight() {
  let sheets = [
    (200.0, 2.0, 0.0),
    (190.0, 0.0, -2.0),
    (190.0, 0.0, 2.0),
    (205.0, 0.0, 6.0),
  ];
  for (y, dx, dy) in sheets {
    for ink in [false, true] {
      let mut ed = editor();
      let one = picture(&mut ed, 0.0, 0.0);
      let two = picture(&mut ed, 0.0, y);
      let note = if ink {
        ed.add_stroke(stroke(0, 50.0, 60.0)).unwrap();
        I(0)
      } else {
        B(text(&mut ed, 100.0, 60.0))
      };
      drag_all(&mut ed, &[B(one)], dx, dy);
      let what = format!("the next at {y}, by {dx} {dy}, ink: {ink}");
      assert_eq!(seen(&ed), [B(one), B(two), note], "{what}");
      ed.undo().unwrap();
      // put where the next one hides all of it, away from the notes, it goes on top
      drag_all(&mut ed, &[B(one)], 0.0, y);
      assert_eq!(seen(&ed), [B(two), note, B(one)], "{what}");
    }
  }
}

/// Only what was in sight on the group keeps it from going up: not what a picture hid, nor what lies where it goes.
#[test]
fn hidden_and_other_notes_do_not_keep_a_sheet_below() {
  let mut ed = editor();
  let one = picture(&mut ed, 0.0, 0.0);
  ed.add_stroke(stroke(0, 100.0, 60.0)).unwrap();
  // hides the stroke, and is on the sheet itself: it does not go below that
  let small = ed
    .insert_image(PNG, (400, 400), Point::new(80.0, 40.0), 60.0, None)
    .unwrap();
  ed.clear_selection();
  let two = picture(&mut ed, 230.0, 0.0);
  ed.add_stroke(stroke(1, 232.0, 60.0)).unwrap();
  let before = seen(&ed);
  drag_all(&mut ed, &[B(one)], 40.0, 0.0);
  assert_eq!(seen(&ed), before, "the small picture is in sight");
  ed.undo().unwrap();
  choose(&mut ed, &[B(small), I(0)]);
  ed.delete_selection().unwrap();
  drag_all(&mut ed, &[B(one)], 40.0, 0.0);
  assert_eq!(
    seen(&ed),
    [B(two), I(1), B(one)],
    "the notes of the other sheet do not count"
  );

  // a stroke below the lower part of the next sheet
  let mut ed = editor();
  let one = picture(&mut ed, 0.0, 0.0);
  ed.add_stroke(stroke(0, 50.0, 60.0)).unwrap();
  let over = picture(&mut ed, 40.0, 50.0);
  let two = picture(&mut ed, 0.0, -300.0);
  drag_all(&mut ed, &[B(one), B(over)], 0.0, -150.0);
  assert_eq!(seen(&ed), [I(0), B(two), B(one), B(over)]);
}

/// A note that lies on the moved sheet only where other pictures hide that sheet does not lie on it.
#[test]
fn notes_on_a_sheet_between_do_not_keep_one_below() {
  // on the margin of the next sheet, which overlaps this one and would hide all of it
  let mut ed = editor();
  let one = picture(&mut ed, 0.0, 0.0);
  let two = picture(&mut ed, 190.0, 0.0);
  ed.add_stroke(stroke(0, 192.0, 50.0)).unwrap();
  drag_all(&mut ed, &[B(one)], 190.0, 0.0);
  assert_eq!(seen(&ed), [B(two), I(0), B(one)]);

  // a line that ends beside the sheets it is on, where this one goes
  for beside in [false, true] {
    let mut ed = editor();
    let one = picture(&mut ed, 0.0, 0.0);
    let mut sheets = vec![B(picture(&mut ed, 50.0, 0.0))];
    if beside {
      sheets.push(B(picture(&mut ed, -150.0, 0.0)));
    }
    let mut line = stroke(0, if beside { 20.0 } else { 60.0 }, 60.0);
    line.points = vec![line.points.first().unwrap(), InkPoint::new(300.0, 60.0)].into();
    ed.add_stroke(line).unwrap();
    let last = picture(&mut ed, 400.0, 0.0);
    drag_all(&mut ed, &[B(one)], 255.0, 0.0);
    let order = [&sheets[..], &[I(0), B(last), B(one)]].concat();
    assert_eq!(seen(&ed), order, "two sheets side by side: {beside}");
  }
}

/// What is selected and hidden stays in its place, so the notes above it do not count.
#[test]
fn a_hidden_picture_keeps_nothing_below() {
  let mut ed = editor();
  let a = picture(&mut ed, 300.0, 0.0);
  let b = picture(&mut ed, 0.0, 0.0);
  let c = picture(&mut ed, 0.0, 0.0);
  ed.add_stroke(stroke(0, 50.0, 50.0)).unwrap();
  drag_all(&mut ed, &[B(a), B(b)], -280.0, 0.0);
  assert_eq!(seen(&ed), [B(b), B(c), I(0), B(a)]);
}

/// Two pictures hide a text box together, and one of them is dropped on: nobody saw it lie on that box.
#[test]
fn a_box_hidden_by_two_pictures_keeps_nothing_below() {
  let mut ed = editor();
  let a = picture(&mut ed, 600.0, 0.0);
  let t = text(&mut ed, 170.0, 50.0);
  let left = picture(&mut ed, 0.0, 0.0);
  let right = picture(&mut ed, 200.0, 0.0);
  assert!(rect_of(&mut ed, B(t)).right() > 200.0);
  drag_all(&mut ed, &[B(a), B(t)], -220.0, 0.0);
  assert_eq!(seen(&ed)[..2], [B(left), B(right)]);
}

/// The part of a note that another picture hides cannot be hidden again.
#[test]
fn the_hidden_part_of_a_note_does_not_count() {
  let mut ed = editor();
  let one = picture(&mut ed, 0.0, 0.0);
  ed.add_stroke(stroke(0, 190.0, 60.0)).unwrap();
  let two = picture(&mut ed, 205.0, 0.0);
  drag_all(&mut ed, &[B(one)], 206.0, 0.0);
  assert_eq!(seen(&ed), [I(0), B(two), B(one)]);
}

/// Ink of a PDF page that is not moved has no part in it, wherever it would be then.
#[test]
fn ink_of_another_page_is_not_looked_at() {
  let mut ed = editor();
  let low = picture(&mut ed, 0.0, 0.0);
  let p = pdf_page(&mut ed, 1000.0, 0.0);
  ed.add_stroke(stroke(0, 1020.0, 20.0)).unwrap();
  let q = picture(&mut ed, 1000.0, 1000.0);
  let small = ed
    .insert_image(PNG, (400, 400), Point::new(50.0, -900.0), 40.0, None)
    .unwrap();
  ed.clear_selection();
  let ink: Vec<_> = (1..80).map(I).collect();
  for i in 1..80 {
    ed.add_stroke(stroke(i, 60.0, -880.0)).unwrap();
  }
  let before = seen(&ed);
  assert!(!ed.has_hit_index());
  drag_all(&mut ed, &[&[B(small)], &ink[..]].concat(), 0.0, 990.0);
  assert_eq!(seen(&ed), before);
  assert_eq!(before[..2], [B(low), B(p)]);
  assert!(before.contains(&B(q)));
  assert!(!ed.has_hit_index(), "no stroke had to be looked up");
}

/// The ink of a PDF page goes with it, though it is not selected, also what lies beyond its edge.
#[test]
fn a_pdf_page_takes_its_ink_on_top() {
  let mut ed = editor();
  let p = pdf_page(&mut ed, 0.0, 0.0);
  for i in 0..3 {
    ed.add_stroke(stroke(i, 20.0, 20.0 + 10.0 * i as f32)).unwrap();
  }
  // begins on the page and leaves it: that part is what the picture would hide
  let edge = rect_of(&mut ed, B(p)).right();
  ed.add_stroke(stroke(3, edge - 5.0, 50.0)).unwrap();
  let q = picture(&mut ed, 1000.0, 0.0);
  ed.add_stroke(stroke(4, 1010.0, 10.0)).unwrap();
  let before = vec![B(p), I(0), I(1), I(2), I(3), B(q), I(4)];
  assert_eq!(seen(&ed), before);
  let at = places(&mut ed);
  // only the stroke at the edge reaches the picture
  drag_all(&mut ed, &[B(p)], 990.0 - edge, 0.0);
  let raised = [B(q), I(4), B(p), I(0), I(1), I(2), I(3)];
  assert_eq!(seen(&ed), raised);
  assert_eq!(places(&mut ed)[&0], (at[&0].0 + (990.0 - edge).round(), 20.0));
  check_undo(&mut ed, &before, &at);
  // with some of its ink selected, too: once each, and moved once
  ed.undo().unwrap();
  drag_all(&mut ed, &[B(p), I(1)], 900.0, 0.0);
  assert_eq!(seen(&ed), raised);
  assert_eq!(places(&mut ed)[&1], (920.0, 30.0));
  // new ink of the page goes above it
  ed.clear_selection();
  ed.add_stroke(stroke(7, 1050.0, 100.0)).unwrap();
  assert_eq!(seen(&ed).last(), Some(&I(7)));
  let page = ed.page().unwrap();
  assert!(page.blocks.last().unwrap().anchor.is_some());
  check_reopened(&ed);
}

/// Two blocks show one PDF page. An anchor to the page means the lower one: its ink stays with it when it goes above
/// the other.
#[test]
fn ink_stays_on_its_copy_of_a_pdf_page() {
  let mut ed = editor();
  let p = pdf_page(&mut ed, 0.0, 0.0);
  ed.add_stroke(stroke(0, 20.0, 20.0)).unwrap();
  let copy = ed.block(p).unwrap();
  let size = copy.size.unwrap_or(Size::new(100.0, 100.0));
  let second = put(&mut ed, copy.content, 2000.0, 0.0, size);
  ed.add_stroke(stroke(1, 2020.0, 20.0)).unwrap();
  let (before, at) = (seen(&ed), places(&mut ed));
  assert_eq!(before, [B(p), I(0), B(second), I(1)]);
  drag_all(&mut ed, &[B(p)], 1990.0, 0.0);
  assert_eq!(seen(&ed), [B(second), I(1), B(p), I(0)]);
  assert_eq!(
    places(&mut ed),
    HashMap::from([(0, (2010.0, 20.0)), (1, (2020.0, 20.0))])
  );
  check_undo(&mut ed, &before, &at);
  drag_all(&mut ed, &[B(p)], 0.0, 9.0);
  assert_eq!(
    places(&mut ed),
    HashMap::from([(0, (2010.0, 29.0)), (1, (2020.0, 20.0))])
  );
}

/// A picture in the background never comes up, what is on it does, and what it hides stays below it.
#[test]
fn a_background_picture_stays_in_its_place() {
  let mut ed = editor();
  ed.add_stroke(stroke(0, 50.0, 50.0)).unwrap();
  let p = background(&mut ed, 0.0, 0.0);
  ed.add_stroke(stroke(1, 20.0, 20.0)).unwrap();
  let q = picture(&mut ed, 400.0, 0.0);
  drag_all(&mut ed, &[B(p)], 400.0, 0.0);
  assert_eq!(seen(&ed), [I(0), B(p), I(1), B(q)]);
  assert_eq!(block_at(&ed, p), (400.0, 0.0));
  ed.undo().unwrap();
  let (before, at) = (seen(&ed), places(&mut ed));
  drag_all(&mut ed, &[I(0), B(p), I(1)], 400.0, 0.0);
  assert_eq!(seen(&ed), [I(0), B(p), B(q), I(1)]);
  assert_eq!(block_at(&ed, p), (400.0, 0.0));
  assert_eq!(places(&mut ed)[&0], (450.0, 50.0));
  check_undo(&mut ed, &before, &at);
}

/// What a picture that stays hides completely was not in sight: it stays below, unless that is below something it lay
/// on. What a selected picture hides goes along and stays hidden.
#[test]
fn hidden_parts_of_a_selection() {
  let mut ed = editor();
  let t = text(&mut ed, 120.0, 120.0);
  ed.add_stroke(stroke(0, 150.0, 150.0)).unwrap();
  let p = picture(&mut ed, 100.0, 100.0);
  let near = picture(&mut ed, 310.0, 100.0);
  let q = picture(&mut ed, 100.0, 600.0);
  let before = vec![B(t), I(0), B(p), B(near), B(q)];
  // `p` hides the text and the ink
  drag_all(&mut ed, &[B(t), I(0), B(near)], 0.0, 510.0);
  assert_eq!(seen(&ed), before, "beside it, and what is hidden does not count");
  ed.undo().unwrap();
  drag_all(&mut ed, &[B(t), I(0), B(near)], -100.0, 510.0);
  assert_eq!(seen(&ed), [B(t), I(0), B(p), B(q), B(near)]);
  ed.undo().unwrap();
  drag_all(&mut ed, &[B(t), I(0), B(p)], 0.0, 510.0);
  assert_eq!(seen(&ed), [B(near), B(q), B(t), I(0), B(p)]);
  ed.undo().unwrap();
  assert_eq!(seen(&ed), before);

  // on a picture that is in sight beside the one that hides the ink: it stays on it
  let mut ed = editor();
  let p = picture(&mut ed, 0.0, 0.0);
  ed.add_stroke(stroke(0, 150.0, 150.0)).unwrap();
  let over = picture(&mut ed, 100.0, 100.0);
  let q = picture(&mut ed, 0.0, 600.0);
  drag_all(&mut ed, &[B(p), I(0)], 0.0, 600.0);
  assert_eq!(seen(&ed), [B(over), B(q), B(p), I(0)]);
}

/// Dragged onto a picture again and again, with undo and redo or without: no layers pile up and keys stay short.
#[test]
fn raising_again_and_again() {
  let mut ed = editor();
  ed.add_stroke(stroke(0, 10.0, 10.0)).unwrap();
  let p = picture(&mut ed, 0.0, 0.0);
  ed.add_stroke(stroke(1, 20.0, 20.0)).unwrap();
  let t = card(&mut ed, 30.0, 30.0);
  ed.add_stroke(stroke(2, 35.0, 35.0)).unwrap();
  let q = picture(&mut ed, 0.0, 400.0);
  let group = [I(0), B(p), I(1), B(t), I(2)];
  let before = seen(&ed);
  let mut blocks = Vec::new();
  for _ in 0..10 {
    drag_all(&mut ed, &group, 0.0, 380.0);
    assert_eq!(seen(&ed), [B(q), I(0), B(p), I(1), B(t), I(2)]);
    blocks.push(ed.page().unwrap().blocks.len());
    ed.undo().unwrap();
    assert_eq!(seen(&ed), before);
  }
  assert_eq!(blocks[0], blocks[9]);
  drag_all(&mut ed, &group, 0.0, 380.0);
  for round in 0..40 {
    // by turns the picture and the group
    drag_all(&mut ed, &[B(q)], 900.0, 0.0);
    drag_all(&mut ed, &[B(q)], -900.0, 1.0);
    assert_eq!(seen(&ed), [I(0), B(p), I(1), B(t), I(2), B(q)], "round {round}");
    drag_all(&mut ed, &group, 900.0, 0.0);
    drag_all(&mut ed, &group, -900.0, 1.0);
    assert_eq!(seen(&ed), [B(q), I(0), B(p), I(1), B(t), I(2)], "round {round}");
  }
  let store = ed.store().unwrap();
  let page = store.page_data(ed.page_id().unwrap()).unwrap();
  let longest = page.blocks.values().map(|b| b.pos.len()).max().unwrap();
  assert!(longest <= 48, "{longest}");
  check_reopened(&ed);
}

/// Two devices raise things that they share in part, or one moves them beside the picture: both end up with the same,
/// each stroke once, and what lay above another thing still does.
#[test]
fn two_devices_raise_the_same_things() {
  for later in [0, 1] {
    for (n, other) in [
      vec![0, 1, 2, 3, 4],
      vec![1, 2, 3],
      vec![2, 3],
      vec![3],
      vec![0, 4],
      vec![1],
      vec![4],
    ]
    .into_iter()
    .enumerate()
    {
      for (dx, dy) in [(5.0, 400.0), (300.0, 0.0)] {
        for mine in [vec![0, 1, 2, 3, 4], vec![0, 1, 2], vec![0, 1]] {
          let mut all = devices(2);
          let [a, b] = &mut all[..] else { panic!() };
          // partly below the picture
          a.add_stroke(stroke(0, -10.0, 10.0)).unwrap();
          let p = picture(a, 0.0, 0.0);
          a.add_stroke(stroke(2, 30.0, 30.0)).unwrap();
          let t = card(a, 25.0, 25.0);
          a.add_stroke(stroke(4, 35.0, 35.0)).unwrap();
          let q = picture(a, 0.0, 400.0);
          sync(a, b);
          let start = (seen(a), places(a));
          get_ahead(if later == 0 { a } else { b });
          let group = [I(0), B(p), I(2), B(t), I(4)];
          let pick = |of: &[usize]| of.iter().map(|i| group[*i]).collect::<Vec<_>>();
          drag_all(a, &pick(&mine), 0.0, 380.0);
          drag_all(b, &pick(&other), dx, dy);
          let what = format!("later {later}, other {n}, by {dx} {dy}, mine {mine:?}");
          sync(a, b);
          sync(b, a);
          let there = seen(a);
          assert_eq!((&there, places(a)), (&seen(b), places(b)), "{what}");
          check_reopened(a);
          assert_eq!(places(a).len(), 3, "{what}");
          let place = |d: Drawn| there.iter().position(|x| *x == d).unwrap();
          let both: Vec<_> = pick(&mine).into_iter().filter(|d| pick(&other).contains(d)).collect();
          assert!(both.is_sorted_by_key(|d| place(*d)), "{what}: {there:?}");
          if dy > 0.0 {
            let up = group
              .iter()
              .filter(|d| pick(&mine).contains(d) || pick(&other).contains(d));
            let up: Vec<_> = up.copied().collect();
            assert!(up.iter().all(|d| place(*d) > place(B(q))), "{what}: {there:?}");
          }
          // both take it back
          a.undo().unwrap();
          b.undo().unwrap();
          sync(a, b);
          sync(b, a);
          assert_eq!((seen(a), places(a)), (seen(b), places(b)), "{what}");
          assert_eq!(places(a).len(), start.1.len(), "{what}");
          check_reopened(b);
        }
      }
    }
  }
}

/// One device puts a PDF page on a picture while another one writes on the page for the first time.
#[test]
fn ink_drawn_meanwhile_is_on_the_raised_page() {
  for later in [0, 1] {
    let mut all = devices(2);
    let [a, b] = &mut all[..] else { panic!() };
    let p = pdf_page(a, 0.0, 0.0);
    let q = picture(a, 1000.0, 0.0);
    sync(a, b);
    get_ahead(if later == 0 { a } else { b });
    drag_all(a, &[B(p)], 900.0, 0.0);
    b.add_stroke(stroke(0, 20.0, 20.0)).unwrap();
    sync(a, b);
    sync(b, a);
    assert_eq!(seen(a), [B(q), B(p), I(0)]);
    assert_eq!(seen(b), seen(a));
    assert_eq!(places(a)[&0], (920.0, 20.0));
    a.undo().unwrap();
    assert_eq!(places(a)[&0], (20.0, 20.0));
    check_reopened(a);
  }
}

/// Undo puts a page back below although another device wrote on it since.
#[test]
fn undo_takes_a_page_down_with_ink_that_came_since() {
  let mut all = devices(2);
  let [a, b] = &mut all[..] else { panic!() };
  let p = pdf_page(a, 0.0, 0.0);
  a.add_stroke(stroke(0, 20.0, 20.0)).unwrap();
  let q = picture(a, 1000.0, 0.0);
  sync(a, b);
  drag_all(a, &[B(p)], 900.0, 0.0);
  b.add_stroke(stroke(1, 20.0, 40.0)).unwrap();
  sync(b, a);
  assert_eq!(seen(a), [B(q), B(p), I(0), I(1)]);
  a.undo().unwrap();
  assert_eq!(seen(a), [B(p), I(0), I(1), B(q)]);
  a.redo().unwrap();
  assert_eq!(seen(a), [B(q), B(p), I(0), I(1)]);
}

/// Random pages and drags: what is selected and what is not keep their order, each among itself. What went is on top if
/// a picture that stays newly lies on a part of it, or hides all of one, and nothing in sight on it would be hidden;
/// else no order changes at all.
#[test]
fn random_selections_keep_their_order() {
  let rounds: u64 = std::env::var("OXNOTE_RAISED").map_or(200, |n| n.parse().unwrap());
  let found = std::thread::scope(|s| {
    let runs = [0, 1, 2, 3].map(|t| {
      s.spawn(move || {
        let runs = (t..rounds).step_by(4).map(random_drags);
        runs.fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1))
      })
    });
    runs.map(|r| r.join().unwrap())
  });
  let (raised, kept) = found.into_iter().fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
  assert!(raised * 8 > rounds && kept * 8 > rounds, "{raised} raised, {kept} kept");
}

/// Strokes from this one on are far away from all else.
const MANY: usize = 1000;

/// How many drags changed the order, and how many did not.
fn random_drags(seed: u64) -> (u64, u64) {
  let (mut raised, mut kept) = (0, 0);
  let mut rng = Rng(seed * 77 + 3);
  let mut ed = editor();
  let mut strokes = 0;
  // so many selected strokes are looked for another way than a few
  let many = if seed.is_multiple_of(31) { 70 } else { 0 };
  for i in 0..many {
    ed.add_stroke(stroke(MANY + i, 30.0 * i as f32, -3000.0)).unwrap();
  }
  for _ in 0..4 + rng.below(12) {
    let (x, y) = (rng.below(500) as f32, rng.below(500) as f32);
    match rng.below(10) {
      0..=3 => {
        ed.add_stroke(stroke(strokes, x, y)).unwrap();
        strokes += 1;
      }
      4 | 5 => drop(picture(&mut ed, x, y)),
      6 => drop(text(&mut ed, x, y)),
      7 => drop(card(&mut ed, x, y)),
      8 => drop(file(&mut ed, x, y)),
      _ if rng.below(3) == 0 => drop(pdf_page(&mut ed, x, y)),
      _ => drop(background(&mut ed, x, y)),
    }
  }
  for step in 0..6 {
    let before = seen(&ed);
    let far = |d: &Drawn| matches!(d, I(i) if *i >= MANY);
    let chosen: Vec<_> = before.iter().copied().filter(|d| far(d) || rng.below(3) == 0).collect();
    let blocks = chosen.iter().filter(|d| matches!(d, B(_)));
    if blocks.count() == 0 {
      continue;
    }
    let was: HashMap<Drawn, Rect> = before.iter().map(|d| (*d, rect_of(&mut ed, *d))).collect();
    let at = places(&mut ed);
    let (dx, dy) = (rng.below(400) as f32 - 200.0, rng.below(400) as f32 - 200.0);
    if (dx, dy) == (0.0, 0.0) {
      // a drop where it was moves nothing (`pointer_up`)
      continue;
    }
    drag_all(&mut ed, &chosen, dx, dy);
    let after = seen(&ed);
    let what = format!("seed {seed}, step {step}: {chosen:?}\n{before:?}\n{after:?}");
    // moves as one, and so does what is anchored to it
    let now: HashMap<Drawn, Rect> = after.iter().map(|d| (*d, rect_of(&mut ed, *d))).collect();
    let moves = |d: &Drawn| was[d].origin != now[d].origin;
    assert!(chosen.iter().all(&moves), "{what}");
    let page = ed.page().unwrap();
    let hides = |d: &Drawn| match d {
      I(_) => false,
      B(b) => page.blocks.iter().any(|x| x.id == *b && hides_all(&x.content)),
    };
    let in_background = |d: &Drawn| match d {
      I(_) => false,
      B(b) => page
        .blocks
        .iter()
        .any(|x| x.id == *b && matches!(&x.content, BlockContent::Image(i) if i.background)),
    };
    let over = |order: &[Drawn], d: &Drawn| -> Vec<Drawn> {
      let above = order.iter().skip_while(|x| *x != d).skip(1);
      above.filter(|x| hides(x)).copied().collect()
    };
    // the ink of a PDF page that moves counts as a whole
    let carried = |b: &Block| {
      let on = |x: &&Block| match (&x.content, b.anchor) {
        (BlockContent::PdfPage(p), Some(Anchor::PdfPage { page })) => p.page == page,
        _ => false,
      };
      page.blocks.iter().find(on).is_some_and(|x| chosen.contains(&B(x.id)))
    };
    let layers = page.blocks.iter().filter_map(|b| match &b.content {
      BlockContent::Ink(ink) if carried(b) => Some(ink.strokes.iter().map(|s| I(number(s.id)))),
      _ => None,
    });
    let layers: Vec<Vec<Drawn>> = layers.map(Iterator::collect).collect();
    let part = |all: &HashMap<Drawn, Rect>, d: &Drawn| {
      let layer = layers.iter().find(|l| l.contains(d));
      let rects = layer.map_or(std::slice::from_ref(d), |l| l).iter().map(|x| all[x]);
      rects.reduce(|a, b| a.union(&b)).unwrap()
    };
    let sight = Sight {
      order: &before,
      was: &was,
      now: &now,
      parts: before.iter().map(|d| (*d, part(&was, d))).collect(),
      hides: before.iter().copied().filter(&hides).collect(),
      fixed: before.iter().copied().filter(&in_background).collect(),
    };
    sight.check(&after, &what);
    let hidden = |d: &Drawn| over(&before, d).iter().any(|h| within(&was[h], &part(&was, d)));
    let same = |f: &dyn Fn(&Drawn) -> bool| {
      let keep = |all: &[Drawn]| all.iter().filter(|d| f(d)).copied().collect::<Vec<_>>();
      assert_eq!(keep(&before), keep(&after), "{what}");
    };
    same(&|d| !moves(d));
    same(&|d| moves(d) && !hidden(d) && !in_background(d));
    let runs_into = before
      .iter()
      .filter(|d| moves(d) && !hidden(d) && !in_background(d))
      .any(|d| {
        let mut new = over(&before, d).into_iter().filter(|h| !moves(h));
        let (then, there) = (part(&was, d), part(&now, d));
        new.any(|h| meet(&now[&h], &there) && (!meet(&was[&h], &then) || within(&now[&h], &there)))
      });
    // what a picture that stays hides goes only with something it lies on
    let stays_hidden = |d: &Drawn| {
      let mut over = over(&before, d).into_iter().filter(|h| !moves(h) || in_background(h));
      over.any(|h| within(&was[&h], &part(&was, d)))
    };
    let blocks =
      |d: &&Drawn| moves(d) && !in_background(d) && (matches!(d, B(_)) || layers.iter().any(|l| l.contains(d)));
    let mut went: Vec<&Drawn> = Vec::new();
    for d in before.iter().filter(blocks) {
      if !stays_hidden(d) || went.iter().any(|m| meet(&part(&was, m), &part(&was, d))) {
        went.push(d);
      }
    }
    let mut others = before.iter().filter(|d| !moves(d));
    let went: Vec<Drawn> = went.into_iter().copied().collect();
    let raises = runs_into && !others.any(|d| sight.loses(d, &went));
    assert_eq!(after != before, raises, "{what}");
    if !raises {
      kept += 1;
    } else {
      raised += 1;
      let went = after.iter().rposition(|d| !moves(d)).map_or(0, |i| i + 1);
      let top = &after[went..];
      let sight = after.iter().filter(|d| moves(d) && !hidden(d) && !in_background(d));
      assert!(sight.into_iter().all(|d| top.contains(d)), "{what}");
    }
    check_undo(&mut ed, &before, &at);
  }
  (raised, kept)
}

fn rect_of(ed: &mut Ed, d: Drawn) -> Rect {
  choose(ed, &[d]);
  let r = ed.selection_bounds().unwrap().unwrap();
  ed.clear_selection();
  r
}

fn hides_all(content: &BlockContent) -> bool {
  match content {
    BlockContent::Image(_) | BlockContent::PdfPage(_) => true,
    BlockContent::Text(t) => t.items.iter().any(|i| matches!(i, TextItem::Image(_))),
    _ => false,
  }
}

/// What is in sight at points of the page before and after a drag: one in each field between all edges, so no overlap
/// is missed.
struct Sight<'a> {
  /// Before the drag, from below.
  order: &'a [Drawn],
  was: &'a HashMap<Drawn, Rect>,
  now: &'a HashMap<Drawn, Rect>,
  /// Before the drag: with all of its layer if that goes with a PDF page, as the layer counts as one.
  parts: HashMap<Drawn, Rect>,
  hides: Vec<Drawn>,
  /// Pictures in the background, which never go up.
  fixed: Vec<Drawn>,
}

impl Sight<'_> {
  fn moves(&self, d: &Drawn) -> bool {
    self.was[d].origin != self.now[d].origin
  }

  /// Points of `d` where it is at `at`.
  fn points(&self, d: &Drawn, at: &HashMap<Drawn, Rect>) -> Vec<Point> {
    let r = at[d];
    let between = |from: f32, to: f32, edges: &dyn Fn(&Rect) -> [f32; 2]| -> Vec<f32> {
      let mut all: Vec<f32> = at.values().flat_map(edges).filter(|e| *e > from && *e < to).collect();
      all.extend([from, to]);
      all.sort_by(f32::total_cmp);
      all.dedup();
      all.windows(2).map(|w| (w[0] + w[1]) / 2.0).collect()
    };
    let xs = between(r.origin.x, r.right(), &|r| [r.origin.x, r.right()]);
    let ys = between(r.origin.y, r.bottom(), &|r| [r.origin.y, r.bottom()]);
    ys.iter().flat_map(|y| xs.iter().map(|x| Point::new(*x, *y))).collect()
  }

  /// What is drawn at `p`, from above, down to the first that hides the rest.
  fn at(&self, p: Point, order: &[Drawn], at: &HashMap<Drawn, Rect>) -> Vec<Drawn> {
    let mut out = Vec::new();
    for d in order.iter().rev().filter(|d| on(&at[d], p)) {
      out.push(*d);
      if self.hides.contains(d) {
        break;
      }
    }
    out
  }

  fn shows(&self, d: &Drawn, p: Point, order: &[Drawn], at: &HashMap<Drawn, Rect>) -> bool {
    self.at(p, order, at).contains(d)
  }

  fn in_sight(&self, d: &Drawn) -> bool {
    let mut points = self.points(d, self.was).into_iter();
    points.any(|p| self.shows(d, p, self.order, self.was))
  }

  /// Whether `d` was in sight on one of `group` that was so elsewhere, or would be in sight there without `d`.
  fn was_on(&self, d: &Drawn, group: &[Drawn]) -> bool {
    let place = self.order.iter().position(|x| x == d).unwrap();
    self.points(d, self.was).into_iter().any(|p| {
      let below = self.at(p, &self.order[..place], self.was);
      self.shows(d, p, self.order, self.was)
        && below
          .iter()
          .any(|m| matches!(m, B(_)) && group.contains(m) && self.in_sight(m))
    })
  }

  /// Whether `d` lay on `group`, and `group` takes some of it out of sight by going on top. Not if `d` would hide all
  /// of what does that.
  fn loses(&self, d: &Drawn, group: &[Drawn]) -> bool {
    let place = self.order.iter().position(|x| x == d).unwrap();
    let over = self.order[..place].iter().filter(|o| {
      let spared = self.hides.contains(d) && self.points(o, self.now).iter().all(|p| on(&self.now[d], *p));
      group.contains(o) && self.hides.contains(o) && !spared
    });
    let over: Vec<Rect> = over.map(|o| self.now[o]).collect();
    let mut there = self.points(d, self.now).into_iter();
    there.any(|p| over.iter().any(|o| on(o, p)) && self.shows(d, p, self.order, self.now)) && self.was_on(d, group)
  }

  /// Nothing in sight on what was moved vanished because that went up, and what was moved is not behind a picture it
  /// was not behind before, unless something on it would have vanished.
  fn check(&self, after: &[Drawn], what: &str) {
    let could = |d: &Drawn| self.moves(d) && !self.fixed.contains(d);
    let could: Vec<Drawn> = self.order.iter().copied().filter(could).collect();
    let stays = self.order.iter().filter(|d| !self.moves(d));
    if after != self.order {
      for d in stays.filter(|d| self.was_on(d, &could)) {
        for p in self.points(d, self.now) {
          let gone = self.shows(d, p, self.order, self.now) && !self.shows(d, p, after, self.now);
          let by = gone
            .then(|| self.at(p, after, self.now))
            .and_then(|top| top.last().copied());
          let chosen = by.is_some_and(|by| {
            self.hides.contains(d) && self.points(&by, self.now).iter().all(|p| on(&self.now[d], *p))
          });
          assert!(!gone || chosen, "{d:?} vanished at {p:?}, {what}");
        }
      }
      return;
    }
    let mut excused = None;
    for d in could.iter().filter(|d| self.in_sight(d)) {
      for p in self.points(d, self.now) {
        let Some(h) = self
          .at(p, after, self.now)
          .last()
          .copied()
          .filter(|_| !self.shows(d, p, after, self.now))
        else {
          continue;
        };
        if self.moves(&h) || meet(&self.was[&h], &self.parts[d]) {
          continue;
        }
        let excused = excused.get_or_insert_with(|| stays.clone().any(|d| self.loses(d, &could)));
        assert!(*excused, "{d:?} vanished behind {h:?} at {p:?}, {what}");
      }
    }
  }
}

fn on(r: &Rect, p: Point) -> bool {
  p.x > r.origin.x && p.x < r.right() && p.y > r.origin.y && p.y < r.bottom()
}

fn within(outer: &Rect, r: &Rect) -> bool {
  let (o, i) = (outer.origin, r.origin);
  o.x <= i.x && o.y <= i.y && outer.right() >= r.right() && outer.bottom() >= r.bottom()
}

fn meet(a: &Rect, b: &Rect) -> bool {
  a.origin.x < b.right() && b.origin.x < a.right() && a.origin.y < b.bottom() && b.origin.y < a.bottom()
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
        let mut chosen: Vec<_> = found.into_iter().skip(at).take(n).collect();
        // with some pictures and PDF pages
        if rng.below(2) == 0 {
          let blocks = seen(&all[i]).into_iter();
          chosen.extend(blocks.filter_map(|d| match d {
            B(b) if rng.below(2) == 0 => Some(Item::Block(b)),
            _ => None,
          }));
        }
        all[i].select(chosen);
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
