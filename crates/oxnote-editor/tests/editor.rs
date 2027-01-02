//! The editing session through the store: commands -> ops -> reopen, undo/redo, remote edits, text, images.

use std::collections::HashMap;

use oxnote_core::{
  Block, BlockContent, BlockId, InkTool, Notebook, NotebookId, Page, PageId, Point, Rect, SectionId, Stroke, TextItem,
  TextRun,
};
use oxnote_editor::{Editor, EditorError, Item, Motion, PointerKind, Sample, TextPos, Tool};
use oxnote_store::{MemoryStorage, Op, Storage, Store};
use uuid::Uuid;

const DEVICE: Uuid = Uuid::from_u128(1);

fn new_store(device: Uuid) -> (Store<MemoryStorage>, PageId) {
  let mut store = Store::create(MemoryStorage::new(), NotebookId(Uuid::from_u128(0xb00c)), device).unwrap();
  let (s, p) = (SectionId::new(), PageId::new());
  store
    .apply(
      vec![
        Op::CreateSection {
          id: s,
          parent: None,
          pos: "a0".into(),
          name: "S".into(),
          color: None,
        },
        Op::CreatePage {
          id: p,
          section: s,
          pos: "a0".into(),
          title: "P".into(),
          level: 0,
          created_ms: None,
          modified_ms: None,
          author: None,
          background: None,
        },
      ],
      0,
    )
    .unwrap();
  (store, p)
}

fn editor() -> Editor<MemoryStorage> {
  let (store, page) = new_store(DEVICE);
  let mut ed = Editor::new(store);
  ed.open_page(page).unwrap();
  ed.take_delta();
  ed
}

fn draw(ed: &mut Editor<MemoryStorage>, pts: &[(f32, f32)]) {
  let s = |i: usize| Sample::with_pressure(pts[i].0, pts[i].1, 0.5, i as u32 * 4);
  ed.pointer_down(PointerKind::Pen, s(0)).unwrap();
  let rest: Vec<Sample> = (1..pts.len()).map(s).collect();
  ed.pointer_move(&rest).unwrap();
  ed.pointer_up().unwrap();
}

fn gesture(ed: &mut Editor<MemoryStorage>, kind: PointerKind, pts: &[(f32, f32)]) {
  ed.pointer_down(kind, Sample::new(pts[0].0, pts[0].1, 0)).unwrap();
  for (i, p) in pts.iter().enumerate().skip(1) {
    ed.pointer_move(&[Sample::new(p.0, p.1, i as u32)]).unwrap();
  }
  ed.pointer_up().unwrap();
}

fn rect_lasso(x0: f32, y0: f32, x1: f32, y1: f32) -> Vec<(f32, f32)> {
  vec![(x0, y0), (x1, y0), (x1, y1), (x0, y1), (x0, y0)]
}

fn strokes(page: &Page) -> Vec<&Stroke> {
  page
    .blocks
    .iter()
    .filter_map(|b| match &b.content {
      BlockContent::Ink(i) => Some(i.strokes.iter()),
      _ => None,
    })
    .flatten()
    .collect()
}

/// The page with block ids replaced by their index (two editors that do the same make different ids).
/// Undo leaves a layer that was made for moved ink (M18-5), empty: not part of what is compared.
fn normalized(page: &Page) -> Page {
  let mut p = page.clone();
  let empty = |b: &Block| matches!(&b.content, BlockContent::Ink(i) if i.strokes.is_empty());
  p.blocks.retain(|b| !empty(b));
  let map: HashMap<BlockId, BlockId> = p
    .blocks
    .iter()
    .enumerate()
    .map(|(i, b)| (b.id, BlockId(Uuid::from_u128(i as u128 + 1))))
    .collect();
  for b in &mut p.blocks {
    b.id = map[&b.id];
    if let Some(oxnote_core::Anchor::Block { block }) = &mut b.anchor {
      *block = map.get(block).copied().unwrap_or(*block);
    }
  }
  p
}

fn reopen(ed: &Editor<MemoryStorage>) -> Notebook {
  let store = ed.store().unwrap();
  Store::open(store.storage().clone(), DEVICE).unwrap().notebook()
}

#[test]
fn strokes_go_into_one_ink_layer_and_survive_reopen() {
  let mut ed = editor();
  draw(&mut ed, &[(10.0, 10.0), (20.0, 15.0), (30.0, 10.0)]);
  let d = ed.take_delta();
  assert_eq!((d.added_strokes.len(), d.changed_blocks.len()), (1, 1));
  assert!(ed.wet().is_none());
  draw(&mut ed, &[(10.0, 50.0), (40.0, 50.0)]);
  let page = ed.page().unwrap();
  assert_eq!(page.blocks.len(), 1, "one ink layer per page");
  assert_eq!(strokes(&page).len(), 2);
  assert_eq!(strokes(&page)[1].points.len(), 2, "straight run thinned");
  assert_eq!(reopen(&ed), ed.notebook());
}

#[test]
fn wet_stroke_while_drawing() {
  let mut ed = editor();
  ed.set_style(oxnote_editor::InkStyle {
    width: 3.0,
    ..oxnote_editor::InkStyle::pen()
  });
  ed.pointer_down(PointerKind::Pen, Sample::new(0.0, 0.0, 0)).unwrap();
  let mut predicted = Sample::new(9.0, 0.0, 3);
  predicted.predicted = true;
  ed.pointer_move(&[Sample::new(1.0, 0.0, 1), Sample::new(2.0, 1.0, 2), predicted])
    .unwrap();
  let wet = ed.wet().unwrap();
  assert_eq!((wet.points.len(), wet.committed, wet.style.width), (4, 3, 3.0));
  assert!(ed.page().unwrap().blocks.is_empty(), "nothing stored before pen up");
  ed.pointer_cancel().unwrap();
  assert!(ed.wet().is_none() && ed.page().unwrap().blocks.is_empty());
}

#[test]
fn erase_then_undo_restores_order() {
  let mut ed = editor();
  for y in [10.0, 20.0, 30.0, 40.0] {
    draw(&mut ed, &[(0.0, y), (50.0, y)]);
  }
  let before = ed.page().unwrap();
  ed.take_delta();
  ed.set_tool(Tool::Eraser).unwrap();
  // one gesture across the 2nd and 3rd stroke
  gesture(&mut ed, PointerKind::Pen, &[(25.0, 18.0), (25.0, 25.0), (25.0, 32.0)]);
  let d = ed.take_delta();
  assert_eq!(d.removed_strokes.len(), 2);
  let ids = |p: &Page| strokes(p).iter().map(|s| s.id).collect::<Vec<_>>();
  assert_eq!(ids(&ed.page().unwrap()), [ids(&before)[0], ids(&before)[3]]);
  assert!(ed.undo().unwrap());
  assert_eq!(ed.page().unwrap(), before);
  assert!(ed.redo().unwrap());
  assert_eq!(strokes(&ed.page().unwrap()).len(), 2);
  // the eraser end of a pen erases with any tool
  ed.set_tool(Tool::Pen).unwrap();
  gesture(&mut ed, PointerKind::Eraser, &[(25.0, 5.0), (25.0, 45.0)]);
  assert!(strokes(&ed.page().unwrap()).is_empty());
  assert_eq!(reopen(&ed), ed.notebook());
}

/// The canvas draws a stroke that comes back at the place told here (M10-21).
#[test]
fn tells_what_a_stroke_lies_on() {
  let mut ed = editor();
  for y in [0.0, 20.0, 40.0] {
    draw(&mut ed, &[(0.0, y), (30.0, y)]);
  }
  let page = ed.page().unwrap();
  let (block, ids) = (
    page.blocks[0].id,
    strokes(&page).iter().map(|s| s.id).collect::<Vec<_>>(),
  );
  let told = |ed: &mut Editor<MemoryStorage>| {
    let below = ed.stroke_below([block, block]);
    ids.iter().map(|s| below(block, *s)).collect::<Vec<_>>()
  };
  let all = vec![Some(None), Some(Some(ids[0])), Some(Some(ids[1]))];
  assert_eq!(told(&mut ed), all);
  ed.set_tool(Tool::Eraser).unwrap();
  gesture(&mut ed, PointerKind::Pen, &[(15.0, 15.0), (15.0, 25.0)]);
  assert_eq!(told(&mut ed), [Some(None), None, Some(Some(ids[0]))]);
  assert!(ed.undo().unwrap());
  assert_eq!(told(&mut ed), all);
}

#[test]
fn lasso_drag_moves_strokes_and_blocks() {
  let mut ed = editor();
  draw(&mut ed, &[(10.0, 10.0), (20.0, 20.0)]);
  draw(&mut ed, &[(100.0, 100.0), (120.0, 100.0)]);
  ed.set_tool(Tool::Text).unwrap();
  ed.pointer_down(PointerKind::Mouse, Sample::new(12.0, 40.0, 0)).unwrap();
  ed.text_insert("hi").unwrap();
  ed.set_tool(Tool::Lasso).unwrap();
  let before = ed.page().unwrap();
  gesture(&mut ed, PointerKind::Mouse, &rect_lasso(0.0, 0.0, 60.0, 70.0));
  assert_eq!(ed.selection().len(), 2, "{:?}", ed.selection());
  assert!(matches!(ed.selection()[0], Item::Block(_)) || matches!(ed.selection()[1], Item::Block(_)));
  ed.take_delta();
  // drag from inside the selection
  ed.pointer_down(PointerKind::Mouse, Sample::new(15.0, 15.0, 0)).unwrap();
  ed.pointer_move(&[Sample::new(25.0, 20.0, 1)]).unwrap();
  assert_eq!(ed.drag_offset(), Some(Point::new(10.0, 5.0)));
  ed.pointer_up().unwrap();
  let d = ed.take_delta();
  assert_eq!((d.removed_strokes.len(), d.added_strokes.len()), (1, 1));
  let page = ed.page().unwrap();
  let s = strokes(&page);
  assert_eq!((s[0].points.xy()[0][0], s[0].points.xy()[0][1]), (20.0, 15.0));
  assert_eq!(s[1].points.xy()[0][0], 100.0, "unselected stroke stays");
  assert_eq!(s[0].id, strokes(&before)[0].id, "moved strokes keep their id");
  let text = page
    .blocks
    .iter()
    .find(|b| matches!(b.content, BlockContent::Text(_)))
    .unwrap();
  assert_eq!(text.position, Point::new(22.0, 45.0));
  assert!(ed.undo().unwrap());
  assert_eq!(ed.page().unwrap(), before);
  assert_eq!(reopen(&ed), ed.notebook());
}

#[test]
fn tap_selects_and_delete_undo_recreates() {
  let mut ed = editor();
  draw(&mut ed, &[(10.0, 10.0), (50.0, 10.0)]);
  let id = ed
    .insert_image(
      b"\x89PNG\r\n\x1a\nxx",
      (100, 100),
      Point::new(200.0, 200.0),
      500.0,
      None,
    )
    .unwrap();
  let before = ed.page().unwrap();
  ed.set_tool(Tool::Lasso).unwrap();
  gesture(&mut ed, PointerKind::Mouse, &[(30.0, 11.0)]);
  assert!(matches!(ed.selection(), [Item::Stroke(..)]));
  ed.select(vec![ed.selection()[0], Item::Block(id)]);
  ed.delete_selection().unwrap();
  assert_eq!(ed.page().unwrap().blocks.len(), 1, "image gone, empty layer stays");
  assert!(ed.undo().unwrap());
  let after = ed.page().unwrap();
  assert_eq!(after, before);
  assert!(ed.redo().unwrap());
  assert!(ed.undo().unwrap());
  assert_eq!(ed.page().unwrap(), before);
  assert_eq!(reopen(&ed), ed.notebook());
}

#[test]
fn text_is_written_after_a_pause_or_on_blur() {
  let mut ed = editor();
  ed.set_tool(Tool::Text).unwrap();
  ed.tick(1000).unwrap();
  ed.text_click(Point::new(30.0, 30.0)).unwrap();
  let ops = |ed: &Editor<MemoryStorage>| ed.store().unwrap().op_count();
  let start = ops(&ed);
  ed.text_insert("Hello").unwrap();
  ed.tick(1200).unwrap();
  ed.text_insert(" world").unwrap();
  ed.tick(1600).unwrap();
  assert_eq!(ops(&ed), start, "still typing");
  assert!(ed.needs_tick());
  assert_eq!(ed.page().unwrap().blocks.len(), 1, "page shows unwritten text");
  ed.tick(1700).unwrap();
  assert_eq!(ops(&ed), start + 1, "one op after the pause");
  assert!(!ed.needs_tick());
  ed.text_enter().unwrap();
  ed.text_insert("line 2").unwrap();
  ed.text_move(Motion::Home, false).unwrap();
  ed.text_move(Motion::End, true).unwrap();
  assert_eq!(ed.text_copy().as_deref(), Some("line 2"));
  ed.text_toggle_bold().unwrap();
  ed.text_set_caret(TextPos::new(0, 0), false).unwrap();
  ed.text_set_caret(TextPos::new(1, 4), true).unwrap();
  assert_eq!(ed.text_cut().unwrap().as_deref(), Some("Hello world\nline"));
  ed.text_paste("A\nB").unwrap();
  ed.text_blur().unwrap();
  assert_eq!(ops(&ed), start + 2);
  let page = ed.page().unwrap();
  let BlockContent::Text(t) = &page.blocks[0].content else {
    panic!()
  };
  assert_eq!(t.plain_text(), "A\nB 2");
  let TextItem::Paragraph(p) = &t.items[1] else { panic!() };
  assert!(p.runs.iter().all(|r| r.style.bold), "{p:?}");
  assert_eq!(reopen(&ed), ed.notebook());
  // undo per written step
  assert!(ed.undo().unwrap());
  let BlockContent::Text(t) = &ed.page().unwrap().blocks[0].content else {
    panic!()
  };
  assert_eq!(t.plain_text(), "Hello world");
  assert!(ed.undo().unwrap());
  assert!(ed.page().unwrap().blocks.is_empty());
}

#[test]
fn empty_boxes_are_not_kept() {
  let mut ed = editor();
  ed.set_tool(Tool::Text).unwrap();
  ed.text_click(Point::new(30.0, 30.0)).unwrap();
  ed.text_blur().unwrap();
  assert!(ed.page().unwrap().blocks.is_empty());
  assert!(!ed.can_undo());
  ed.text_click(Point::new(30.0, 30.0)).unwrap();
  ed.text_insert("x").unwrap();
  ed.text_blur().unwrap();
  assert_eq!(ed.page().unwrap().blocks.len(), 1);
  // clicking into it opens it; emptied and left, it is deleted
  ed.text_click(Point::new(32.0, 35.0)).unwrap();
  assert_eq!(ed.text_caret().unwrap().caret, TextPos::new(0, 1));
  ed.text_backspace().unwrap();
  ed.set_tool(Tool::Pen).unwrap();
  assert!(ed.page().unwrap().blocks.is_empty());
  assert!(ed.undo().unwrap());
  assert_eq!(ed.page().unwrap().blocks.len(), 1);
}

/// An empty box and a second device that has it.
fn an_empty_box() -> (Editor<MemoryStorage>, Editor<MemoryStorage>) {
  let mut a = editor();
  a.set_tool(Tool::Text).unwrap();
  a.text_click(Point::new(30.0, 30.0)).unwrap();
  a.text_insert("x").unwrap();
  a.text_blur().unwrap();
  a.text_click(Point::new(32.0, 35.0)).unwrap();
  a.text_backspace().unwrap();
  a.tick(1_000_000).unwrap();
  let store = Store::open(a.store().unwrap().storage().clone(), Uuid::from_u128(2)).unwrap();
  let mut b = Editor::new(store);
  b.open_page(a.page_id().unwrap()).unwrap();
  b.set_tool(Tool::Text).unwrap();
  (a, b)
}

#[test]
fn a_box_goes_only_if_this_user_left_it_empty() {
  let boxes = |ed: &Editor<MemoryStorage>| ed.page().unwrap().blocks.len();
  let at = Point::new(32.0, 35.0);

  // emptied, also if the pause in typing wrote that before it is left
  let (mut a, mut b) = an_empty_box();
  assert_eq!((boxes(&a), boxes(&b)), (1, 1));
  a.text_blur().unwrap();
  assert_eq!(boxes(&a), 0, "emptied by the user");
  assert!(a.undo().unwrap());
  assert_eq!(boxes(&a), 1);
  assert!(a.undo().unwrap());
  let BlockContent::Text(t) = &a.page().unwrap().blocks[0].content else {
    panic!()
  };
  assert_eq!(t.plain_text(), "x");

  // empty when it was opened
  b.text_click(at).unwrap();
  b.text_blur().unwrap();
  assert_eq!((boxes(&b), b.can_undo()), (1, false), "only looked at");
  b.text_click(at).unwrap();
  b.text_insert("y").unwrap();
  b.tick(1_000_000).unwrap();
  b.text_backspace().unwrap();
  b.tick(2_000_000).unwrap();
  b.text_blur().unwrap();
  assert_eq!(boxes(&b), 0, "typed into and emptied again");
  assert!(b.undo().unwrap());
  assert_eq!(boxes(&b), 1);

  // made in this visit
  let mut c = editor();
  c.set_tool(Tool::Text).unwrap();
  c.text_click(at).unwrap();
  c.text_enter().unwrap();
  c.tick(1_000_000).unwrap();
  assert_eq!(boxes(&c), 1);
  c.text_blur().unwrap();
  assert_eq!(boxes(&c), 0, "a new box with nothing in it");
  assert!(c.undo().unwrap());

  // emptied by another device while it is open here
  let mut a = editor();
  a.set_tool(Tool::Text).unwrap();
  a.text_click(Point::new(30.0, 30.0)).unwrap();
  a.text_insert("x").unwrap();
  a.text_blur().unwrap();
  let store = Store::open(a.store().unwrap().storage().clone(), Uuid::from_u128(2)).unwrap();
  let mut b = Editor::new(store);
  b.open_page(a.page_id().unwrap()).unwrap();
  b.set_tool(Tool::Text).unwrap();
  b.text_click(at).unwrap();
  a.text_click(at).unwrap();
  a.text_backspace().unwrap();
  a.tick(1_000_000).unwrap();
  sync(a.store().unwrap(), &mut b);
  assert_eq!(b.text_caret().unwrap().caret, TextPos::new(0, 0));
  b.text_blur().unwrap();
  assert_eq!((boxes(&b), b.can_undo()), (1, false), "emptied by another device");
}

/// Each device has the box open; who emptied it last decides whether it goes.
#[test]
fn a_box_that_another_device_emptied_after_this_one_stays() {
  let boxes = |ed: &Editor<MemoryStorage>| ed.page().unwrap().blocks.len();
  let (mut a, mut b) = an_empty_box();
  b.text_click(Point::new(32.0, 35.0)).unwrap();
  b.text_insert("y").unwrap();
  b.tick(1_000_000).unwrap();
  sync(b.store().unwrap(), &mut a);
  b.text_backspace().unwrap();
  b.tick(2_000_000).unwrap();
  sync(b.store().unwrap(), &mut a);
  a.text_blur().unwrap();
  assert_eq!(boxes(&a), 1, "emptied by the other device");
  b.text_insert("z").unwrap();
  b.tick(3_000_000).unwrap();
  sync(a.store().unwrap(), &mut b);
  assert_eq!(boxes(&b), 1);

  // the other way round: what the other device typed is erased here
  let (mut a, mut b) = an_empty_box();
  b.text_click(Point::new(32.0, 35.0)).unwrap();
  a.text_insert("y").unwrap();
  a.tick(2_000_000).unwrap();
  sync(a.store().unwrap(), &mut b);
  b.text_move(Motion::DocEnd, false).unwrap();
  b.text_backspace().unwrap();
  b.text_blur().unwrap();
  assert_eq!(boxes(&b), 0, "emptied by this user");
}

#[test]
fn an_empty_box_can_be_selected_and_deleted() {
  let (_, mut ed) = an_empty_box();
  let id = ed.page().unwrap().blocks[0].id;
  // as the canvas lays it out: a line high and without a width
  ed.set_block_bounds(HashMap::from([(id, Rect::new(30.0, 30.0, 0.0, 13.2))]));
  ed.set_tool(Tool::Lasso).unwrap();
  gesture(&mut ed, PointerKind::Mouse, &rect_lasso(10.0, 10.0, 200.0, 100.0));
  assert_eq!(ed.selection(), [Item::Block(id)]);
  ed.delete_selection().unwrap();
  assert!(ed.page().unwrap().blocks.is_empty());
}

#[test]
fn image_insert_scales_to_the_width() {
  let mut ed = editor();
  let png = b"\x89PNG\r\n\x1a\n0123456789";
  let id = ed
    .insert_image(png, (800, 600), Point::new(5.0, 6.0), 300.0, Some("a.png"))
    .unwrap();
  let page = ed.page().unwrap();
  let BlockContent::Image(img) = &page.blocks[0].content else {
    panic!()
  };
  assert_eq!(img.size, Some(oxnote_core::Size::new(300.0, 225.0)));
  let nb = ed.notebook();
  let asset = &nb.assets[&img.asset.unwrap()];
  assert_eq!((asset.media_type.as_str(), asset.size), ("image/png", png.len() as u64));
  let bytes = ed.store().unwrap().asset_bytes(&asset.hash).unwrap();
  assert_eq!(bytes.as_deref(), Some(&png[..]));
  assert_eq!(ed.selection(), [Item::Block(id)]);
  // small images keep 96 dpi
  ed.insert_image(png, (40, 20), Point::ZERO, 300.0, None).unwrap();
  let page = ed.page().unwrap();
  let BlockContent::Image(img) = &page.blocks[1].content else {
    panic!()
  };
  assert_eq!(img.size, Some(oxnote_core::Size::new(30.0, 15.0)));
  assert_eq!(reopen(&ed), ed.notebook());
}

/// Copies every log the other replica lacks and refreshes, like a sync client.
fn sync(from: &Store<MemoryStorage>, to: &mut Editor<MemoryStorage>) {
  let target = to.store_mut().unwrap().storage_mut();
  for (path, data) in from.storage().files() {
    if target.files().get(path).is_none_or(|d| d.len() < data.len()) {
      target.put(path, data.clone());
    }
  }
  to.refresh().unwrap();
}

#[test]
fn undo_after_a_remote_edit_is_a_no_op_for_that_item() {
  let mut ed = editor();
  draw(&mut ed, &[(0.0, 0.0), (10.0, 0.0)]);
  draw(&mut ed, &[(0.0, 20.0), (10.0, 20.0)]);
  ed.set_tool(Tool::Lasso).unwrap();
  gesture(&mut ed, PointerKind::Mouse, &rect_lasso(-5.0, -5.0, 20.0, 30.0));
  ed.move_selection(100.0, 0.0).unwrap();
  // another device moves the first stroke again
  let mut other = Store::open(ed.store().unwrap().storage().clone(), Uuid::from_u128(2)).unwrap();
  let page = ed.page().unwrap();
  let (layer, s0) = (page.blocks[0].id, strokes(&page)[0].clone());
  let mut moved = s0.clone();
  moved.points.translate(0.0, 50.0);
  other
    .apply(
      vec![Op::AddStrokes {
        block: layer,
        strokes: vec![moved.clone()],
        after: None,
        revive: false,
      }],
      5,
    )
    .unwrap();
  sync(&other, &mut ed);
  assert!(ed.take_delta().reload);
  // undo of the move: the remotely moved stroke stays where the other device put it, the other one goes back
  assert!(ed.undo().unwrap());
  let page = ed.page().unwrap();
  let s = strokes(&page);
  assert_eq!(s[0].points, moved.points);
  assert_eq!(s[1].points.xy()[0][0], 0.0);
  // the second stroke's draw is undone normally, the first one's draw finds it changed remotely and keeps it
  assert!(ed.undo().unwrap());
  assert!(!ed.undo().unwrap(), "remote change: nothing to undo");
  assert_eq!(strokes(&ed.page().unwrap()).len(), 1);
}

#[test]
fn remote_delete_of_the_text_box_drops_the_session() {
  let mut ed = editor();
  ed.text_click(Point::new(10.0, 10.0)).unwrap();
  ed.text_insert("a").unwrap();
  ed.text_blur().unwrap();
  let id = ed.page().unwrap().blocks[0].id;
  ed.text_click(Point::new(11.0, 12.0)).unwrap();
  ed.text_insert("b").unwrap();
  let mut other = Store::open(ed.store().unwrap().storage().clone(), Uuid::from_u128(2)).unwrap();
  other.apply(vec![Op::DeleteBlock { id }], 9).unwrap();
  sync(&other, &mut ed);
  assert!(ed.text_caret().is_none());
  assert!(ed.page().unwrap().blocks.is_empty());
  assert!(!ed.undo().unwrap(), "the deleted box is not brought back by undo");
}

#[test]
fn read_only_rejects_edits() {
  let (mut store, page) = new_store(DEVICE);
  let stroke = Stroke {
    id: oxnote_core::StrokeId::new(),
    tool: InkTool::Pen,
    color: oxnote_core::Color::BLACK,
    width: 2.0,
    fit_to_curve: false,
    flat_ends: false,
    points: vec![
      oxnote_core::InkPoint::new(0.0, 0.0),
      oxnote_core::InkPoint::new(10.0, 0.0),
    ]
    .into(),
  };
  store
    .apply(
      vec![Op::CreateBlock {
        page,
        pos: "a0".into(),
        block: Block::new(
          Point::new(5.0, 5.0),
          BlockContent::Ink(oxnote_core::InkContent { strokes: vec![stroke] }),
        ),
      }],
      0,
    )
    .unwrap();
  let nb = store.notebook();
  let mut ed = Editor::read_only(&nb);
  assert!(ed.is_read_only());
  ed.open_page(page).unwrap();
  assert_eq!(ed.page().unwrap(), nb.pages().next().unwrap().clone());
  let err = ed.pointer_down(PointerKind::Pen, Sample::new(1.0, 1.0, 0)).unwrap_err();
  assert!(matches!(err, EditorError::ReadOnly), "{err}");
  assert!(err.to_string().contains("read-only"));
  assert!(matches!(ed.text_click(Point::ZERO), Err(EditorError::ReadOnly)));
  ed.set_tool(Tool::Lasso).unwrap();
  gesture(&mut ed, PointerKind::Mouse, &[(10.0, 5.0)]);
  assert_eq!(ed.selection().len(), 1, "anchored at the block origin");
  assert!(matches!(ed.delete_selection(), Err(EditorError::ReadOnly)));
  let owned = Editor::<MemoryStorage>::without_store_owned(nb.clone());
  assert!(owned.is_read_only());
  assert_eq!(owned.notebook(), nb);
  assert_eq!(owned.index(), ed.index());
  assert!(matches!(ed.undo(), Err(EditorError::ReadOnly)));
  assert!(matches!(ed.open_page(PageId::new()), Err(EditorError::NoSuchPage(_))));
}

struct Rng(u64);

impl Rng {
  fn next(&mut self) -> u64 {
    self.0 ^= self.0 << 13;
    self.0 ^= self.0 >> 7;
    self.0 ^= self.0 << 17;
    self.0
  }

  fn below(&mut self, n: u64) -> u64 {
    self.next() % n
  }

  fn f(&mut self, lo: f32, hi: f32) -> f32 {
    lo + (self.next() >> 40) as f32 / (1u64 << 24) as f32 * (hi - lo)
  }
}

/// One random edit; returns false if it changed nothing.
fn random_edit(ed: &mut Editor<MemoryStorage>, rng: &mut Rng, now: &mut i64) -> bool {
  let before = ed.page().unwrap();
  match rng.below(7) {
    0..=1 => {
      let (x, y) = (rng.f(0.0, 300.0), rng.f(0.0, 300.0));
      let pts: Vec<(f32, f32)> = (0..2 + rng.below(6))
        .map(|i| (x + i as f32 * rng.f(1.0, 8.0), y + rng.f(-5.0, 5.0)))
        .collect();
      ed.set_tool([Tool::Pen, Tool::Pencil, Tool::Highlighter][rng.below(3) as usize])
        .unwrap();
      draw(ed, &pts);
    }
    2 => {
      ed.set_tool(Tool::Eraser).unwrap();
      let (x, y) = (rng.f(0.0, 300.0), rng.f(0.0, 300.0));
      gesture(
        ed,
        PointerKind::Pen,
        &[(x, y), (x + rng.f(-60.0, 60.0), y + rng.f(-60.0, 60.0))],
      );
    }
    3 => {
      ed.set_tool(Tool::Lasso).unwrap();
      let (x, y) = (rng.f(-20.0, 250.0), rng.f(-20.0, 250.0));
      gesture(ed, PointerKind::Mouse, &rect_lasso(x, y, x + 120.0, y + 120.0));
      if !ed.selection().is_empty() {
        match rng.below(2) {
          0 => ed.move_selection(rng.f(-30.0, 30.0), rng.f(-30.0, 30.0)).unwrap(),
          _ => ed.delete_selection().unwrap(),
        }
      }
    }
    4 => {
      ed.set_tool(Tool::Text).unwrap();
      ed.text_click(Point::new(rng.f(400.0, 900.0), rng.f(0.0, 900.0)))
        .unwrap();
      ed.text_insert(&format!("t{}", rng.below(100))).unwrap();
      if rng.below(2) == 0 {
        ed.text_enter().unwrap();
        ed.text_insert("more").unwrap();
      }
      *now += 600;
      ed.tick(*now).unwrap();
      ed.set_tool(Tool::Pen).unwrap();
    }
    5 => {
      let w = 1 + rng.below(500) as u32;
      ed.insert_image(
        &rng.next().to_le_bytes(),
        (w, 50),
        Point::new(rng.f(0.0, 300.0), 0.0),
        200.0,
        None,
      )
      .unwrap();
      ed.clear_selection();
    }
    _ => {
      ed.set_tool(Tool::Lasso).unwrap();
      let page = ed.page().unwrap();
      if let Some(b) = page.blocks.get(rng.below(page.blocks.len().max(1) as u64) as usize)
        && !matches!(b.content, BlockContent::Ink(_))
      {
        ed.select(vec![Item::Block(b.id)]);
        ed.move_selection(rng.f(-10.0, 10.0), 7.0).unwrap();
      }
    }
  }
  ed.page().unwrap() != before
}

#[test]
fn random_undo_redo_returns_to_the_exact_earlier_page() {
  for seed in 1..=12u64 {
    let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
    let mut ed = editor();
    let mut now = 0;
    let mut history = vec![normalized(&ed.page().unwrap())];
    let mut at = 0;
    for step in 0..120 {
      match rng.below(10) {
        0..=5 => {
          if random_edit(&mut ed, &mut rng, &mut now) {
            history.truncate(at + 1);
            history.push(normalized(&ed.page().unwrap()));
            at += 1;
          }
        }
        6..=7 => {
          let changed = ed.undo().unwrap();
          assert_eq!(changed, at > 0, "seed {seed} step {step}");
          at = at.saturating_sub(1);
        }
        _ => {
          let changed = ed.redo().unwrap();
          assert_eq!(changed, at + 1 < history.len(), "seed {seed} step {step}");
          if changed {
            at += 1;
          }
        }
      }
      assert_eq!(normalized(&ed.page().unwrap()), history[at], "seed {seed} step {step}");
    }
    assert!(history.len() > 15, "seed {seed}: only {} edits", history.len());
    while ed.undo().unwrap() {}
    assert!(normalized(&ed.page().unwrap()).blocks.is_empty(), "seed {seed}");
    assert_eq!(reopen(&ed), ed.notebook(), "seed {seed}");
  }
}

#[test]
fn two_devices_typing_in_one_box_both_keep_their_text() {
  // device A writes a box, device B gets it, then both type into it at the same time
  let (store, page) = new_store(DEVICE);
  let mut a = Editor::new(store);
  a.open_page(page).unwrap();
  a.set_tool(Tool::Text).unwrap();
  a.tick(1000).unwrap();
  a.text_click(Point::new(30.0, 30.0)).unwrap();
  a.text_insert("shared note").unwrap();
  a.text_blur().unwrap();
  let block = a.page().unwrap().blocks[0].id;

  let other = Uuid::from_u128(0xbbbb);
  let b_store = Store::open(a.store().unwrap().storage().clone(), other).unwrap();
  let mut b = Editor::new(b_store);
  b.open_page(page).unwrap();
  b.set_tool(Tool::Text).unwrap();
  b.tick(1000).unwrap();

  // A appends at the end, B inserts at the start
  a.text_click(Point::new(30.0, 30.0)).unwrap();
  a.text_move(Motion::End, false).unwrap();
  a.text_insert(" from A").unwrap();
  a.text_blur().unwrap();
  b.text_click(Point::new(30.0, 30.0)).unwrap();
  b.text_set_caret(TextPos::new(0, 0), false).unwrap();
  b.text_insert("B: ").unwrap();
  b.text_blur().unwrap();

  let log = |ed: &Editor<MemoryStorage>| {
    ed.store()
      .unwrap()
      .storage()
      .files()
      .values()
      .map(|b| String::from_utf8_lossy(b).into_owned())
      .collect::<String>()
  };
  assert!(
    log(&b).contains("text_update"),
    "typing into an existing box merges per character"
  );

  sync(b.store().unwrap(), &mut a);
  sync(a.store().unwrap(), &mut b);
  let text = |ed: &Editor<MemoryStorage>| match &ed.block(block).unwrap().content {
    BlockContent::Text(t) => t.plain_text(),
    _ => panic!(),
  };
  assert_eq!(text(&a), "B: shared note from A");
  assert_eq!(text(&b), text(&a));
}

#[test]
fn two_installations_with_one_device_id_both_keep_their_text() {
  let (a, _, block) = two_devices_with_a_box();
  let page = a.page_id().unwrap();
  let start = a.store().unwrap().storage().clone();
  let mut clones: Vec<Editor<MemoryStorage>> = (0..2)
    .map(|_| Editor::new(Store::open(start.clone(), DEVICE).unwrap()))
    .collect();
  for (ed, texts) in clones.iter_mut().zip([[" one", " more word"], [" twotwo", " again"]]) {
    ed.open_page(page).unwrap();
    ed.set_tool(Tool::Text).unwrap();
    ed.tick(1000).unwrap();
    for text in texts {
      ed.text_click(Point::new(30.0, 30.0)).unwrap();
      ed.text_move(Motion::End, false).unwrap();
      ed.text_insert(text).unwrap();
      ed.text_blur().unwrap();
    }
  }
  // the sync client keeps the second log as a copy
  let mut folder = clones[0].store().unwrap().storage().clone();
  let log = format!("log/{DEVICE}/00000000.jsonl");
  let second = clones[1].store().unwrap().storage().files()[&log].clone();
  folder.put(&log.replace(".jsonl", " (1).jsonl"), second);
  let merged = Store::open(folder, Uuid::from_u128(9)).unwrap();
  let BlockContent::Text(t) = merged.block(block).unwrap().unwrap().block.content else {
    panic!()
  };
  let text = t.plain_text();
  assert!(
    text == "shared one more word twotwo again" || text == "shared twotwo again one more word",
    "{text}"
  );
}

/// Cannot read the paths that start with `away`.
#[derive(Clone, Default)]
struct Away {
  inner: MemoryStorage,
  away: Option<String>,
}

impl Away {
  fn check(&self, path: &str) -> std::io::Result<()> {
    match self.away.as_ref().is_some_and(|a| path.starts_with(a.as_str())) {
      true => Err(std::io::Error::other("not downloaded")),
      false => Ok(()),
    }
  }
}

impl Storage for Away {
  fn list(&self, dir: &str) -> std::io::Result<Vec<String>> {
    self.inner.list(dir)
  }
  fn read_from(&self, path: &str, offset: u64) -> std::io::Result<Option<Vec<u8>>> {
    self.check(path)?;
    self.inner.read_from(path, offset)
  }
  fn len(&self, path: &str) -> std::io::Result<Option<u64>> {
    self.check(path)?;
    self.inner.len(path)
  }
  fn append(&mut self, path: &str, data: &[u8]) -> std::io::Result<()> {
    self.check(path)?;
    self.inner.append(path, data)
  }
  fn create_new(&mut self, path: &str, data: &[u8]) -> std::io::Result<()> {
    self.inner.create_new(path, data)
  }
  fn replace(&mut self, path: &str, data: &[u8]) -> std::io::Result<()> {
    self.inner.replace(path, data)
  }
  fn rename(&mut self, from: &str, to: &str) -> std::io::Result<()> {
    self.inner.rename(from, to)
  }
  fn remove(&mut self, path: &str) -> std::io::Result<()> {
    self.inner.remove(path)
  }
}

/// Appends fail while `fail` is set, though they reach the log if `lands`.
struct Failing {
  inner: MemoryStorage,
  fail: bool,
  lands: bool,
}

impl Failing {
  fn new(inner: MemoryStorage) -> Self {
    Self {
      inner,
      fail: false,
      lands: false,
    }
  }
}

impl Storage for Failing {
  fn list(&self, dir: &str) -> std::io::Result<Vec<String>> {
    self.inner.list(dir)
  }
  fn read_from(&self, path: &str, offset: u64) -> std::io::Result<Option<Vec<u8>>> {
    self.inner.read_from(path, offset)
  }
  fn len(&self, path: &str) -> std::io::Result<Option<u64>> {
    self.inner.len(path)
  }
  fn append(&mut self, path: &str, data: &[u8]) -> std::io::Result<()> {
    if self.fail && !self.lands {
      return Err(std::io::Error::other("disk full"));
    }
    self.inner.append(path, data)?;
    match self.fail {
      true => Err(std::io::Error::other("sync failed")),
      false => Ok(()),
    }
  }
  fn create_new(&mut self, path: &str, data: &[u8]) -> std::io::Result<()> {
    self.inner.create_new(path, data)
  }
  fn replace(&mut self, path: &str, data: &[u8]) -> std::io::Result<()> {
    self.inner.replace(path, data)
  }
  fn rename(&mut self, from: &str, to: &str) -> std::io::Result<()> {
    self.inner.rename(from, to)
  }
  fn remove(&mut self, path: &str) -> std::io::Result<()> {
    self.inner.remove(path)
  }
}

fn plain<S: Storage>(ed: &Editor<S>, block: BlockId) -> String {
  match &ed.block(block).unwrap().content {
    BlockContent::Text(t) => t.plain_text(),
    _ => panic!(),
  }
}

/// Copies the log of `device` into `to`.
fn deliver(from: &Editor<MemoryStorage>, device: Uuid, to: &mut MemoryStorage) {
  for (path, data) in from.store().unwrap().storage().files() {
    if path.starts_with(&format!("log/{device}/")) {
      to.put(path, data.clone());
    }
  }
}

#[test]
fn text_typed_while_the_own_log_is_away_is_kept_and_written_when_it_is_back() {
  // `late`: the other device's edit sorts before one of ours, so all logs are read again while ours is away
  for late in [false, true] {
    let (a, mut b, block) = two_devices_with_a_box();
    let other = b.store().unwrap().device();
    let page = a.page_id().unwrap();
    let storage = Away {
      inner: a.store().unwrap().storage().clone(),
      away: None,
    };
    let mut ed = Editor::new(Store::open(storage, DEVICE).unwrap());
    ed.open_page(page).unwrap();
    ed.set_tool(Tool::Text).unwrap();
    ed.tick(1000).unwrap();
    if late {
      for x in [300.0, 400.0, 500.0] {
        ed.text_click(Point::new(x, 300.0)).unwrap();
        ed.text_insert("elsewhere").unwrap();
        ed.text_blur().unwrap();
      }
    }
    ed.text_click(Point::new(30.0, 30.0)).unwrap();
    ed.text_move(Motion::End, false).unwrap();
    ed.text_insert(" typed").unwrap();
    ed.store_mut().unwrap().storage_mut().away = Some(format!("log/{DEVICE}/"));
    ed.refresh().unwrap();
    assert!(!ed.store().unwrap().writable());

    b.text_click(Point::new(30.0, 30.0)).unwrap();
    b.text_set_caret(TextPos::new(0, 0), false).unwrap();
    b.text_insert("B: ").unwrap();
    b.text_blur().unwrap();
    deliver(&b, other, &mut ed.store_mut().unwrap().storage_mut().inner);
    assert!(ed.refresh().unwrap() > 0, "{late}");
    let shown = |ed: &Editor<Away>| plain(ed, block);
    let written = |ed: &Editor<Away>| match ed.store().unwrap().block(block).unwrap().unwrap().block.content {
      BlockContent::Text(t) => t.plain_text(),
      _ => panic!(),
    };
    let expected = if late { "shared typed" } else { "B: shared typed" };
    assert_eq!(
      shown(&ed),
      expected,
      "what others write shows as soon as it can, {late}"
    );
    ed.text_insert(" more").unwrap();
    assert!(ed.tick(60_000).is_err(), "still not written, {late}");
    ed.refresh().unwrap();
    assert_eq!(shown(&ed), format!("{expected} more"), "{late}");

    ed.store_mut().unwrap().storage_mut().away = None;
    ed.refresh().unwrap();
    assert!(ed.store().unwrap().writable());
    assert_eq!(
      written(&ed),
      "B: shared typed more",
      "written without another key, {late}"
    );
    ed.text_insert("!").unwrap();
    ed.text_blur().unwrap();
    assert_eq!(written(&ed), "B: shared typed more!", "{late}");
    let reopened = Store::open(ed.store().unwrap().storage().inner.clone(), DEVICE).unwrap();
    assert_eq!(reopened.notebook(), ed.notebook());
    assert!(ed.undo().unwrap());
    assert_eq!(written(&ed), "B: shared typed more", "{late}");
    assert!(ed.undo().unwrap());
    assert_eq!(written(&ed), "B: shared", "{late}");
  }
}

/// The write fails, reached the log or not, and another device's edit arrives with it before the next try.
#[test]
fn text_whose_write_failed_is_neither_lost_nor_doubled() {
  for landed in [false, true] {
    for more in ["", " more"] {
      let (a, mut b, block) = two_devices_with_a_box();
      let other = b.store().unwrap().device();
      let mut inner = a.store().unwrap().storage().clone();
      // B's edit is older than one of ours: reading it replays every log
      b.text_click(Point::new(30.0, 30.0)).unwrap();
      b.text_set_caret(TextPos::new(0, 0), false).unwrap();
      b.text_insert("B: ").unwrap();
      b.text_blur().unwrap();
      let page = a.page_id().unwrap();
      let mut ed = Editor::new(Store::open(Failing::new(std::mem::take(&mut inner)), DEVICE).unwrap());
      ed.open_page(page).unwrap();
      ed.set_tool(Tool::Text).unwrap();
      ed.tick(1000).unwrap();
      ed.text_click(Point::new(300.0, 300.0)).unwrap();
      ed.text_insert("elsewhere").unwrap();
      ed.text_blur().unwrap();
      ed.text_click(Point::new(30.0, 30.0)).unwrap();
      ed.text_move(Motion::End, false).unwrap();
      ed.text_insert(" typed").unwrap();
      let storage = ed.store_mut().unwrap().storage_mut();
      (storage.fail, storage.lands) = (true, landed);
      assert!(ed.tick(60_000).is_err());
      deliver(&b, other, &mut ed.store_mut().unwrap().storage_mut().inner);
      if !more.is_empty() {
        ed.text_insert(more).unwrap();
      }
      ed.store_mut().unwrap().storage_mut().fail = false;
      ed.refresh().unwrap();
      ed.text_blur().unwrap();
      assert_eq!(plain(&ed, block), format!("B: shared typed{more}"), "{landed} {more:?}");
      let reopened = Store::open(ed.store().unwrap().storage().inner.clone(), DEVICE).unwrap();
      assert_eq!(reopened.notebook(), ed.notebook());
    }
  }
}

#[test]
fn a_new_device_id_keeps_the_open_text_box_and_undo() {
  // `older`: the folder is replaced by one from before the box, else a clone continued the log
  for older in [false, true] {
    let (a, _, block) = two_devices_with_a_box();
    let page = a.page_id().unwrap();
    let mut folder = a.store().unwrap().storage().clone();
    let me = oxnote_store::MemoryInstallation::new(DEVICE);
    // what the installation wrote is known only from its own sessions
    let other = Uuid::from_u128(0xeeee);
    let old = format!("log/{DEVICE}/00000000.jsonl");
    let renamed = folder.files()[&old].clone();
    folder.delete(&old);
    folder.put(&old.replace(&DEVICE.to_string(), &other.to_string()), renamed);
    let before = folder.clone();
    let open = |folder: MemoryStorage, me: &oxnote_store::MemoryInstallation| {
      let store = Store::open_as(folder, None::<MemoryStorage>, me.clone()).unwrap();
      let mut ed = Editor::new(store);
      ed.open_page(page).unwrap();
      ed.set_tool(Tool::Text).unwrap();
      ed.tick(1000).unwrap();
      ed
    };
    let mut ed = open(folder.clone(), &me);
    let clone = oxnote_store::MemoryInstallation::default();
    clone.load_json(&me.to_json());
    ed.text_click(Point::new(300.0, 300.0)).unwrap();
    ed.text_insert("mine").unwrap();
    ed.text_blur().unwrap();
    ed.text_click(Point::new(300.0, 300.0)).unwrap();
    ed.text_move(Motion::End, false).unwrap();
    ed.text_insert(" typed").unwrap();
    if older {
      *ed.store_mut().unwrap().storage_mut() = before;
    } else {
      let mut theirs = open(ed.store().unwrap().storage().clone(), &clone);
      theirs.text_click(Point::new(30.0, 30.0)).unwrap();
      theirs.text_move(Motion::End, false).unwrap();
      theirs.text_insert(" by the clone").unwrap();
      theirs.text_blur().unwrap();
      let device = theirs.store().unwrap().device();
      deliver(&theirs, device, ed.store_mut().unwrap().storage_mut());
    }
    ed.refresh().unwrap();
    ed.text_insert(" on").unwrap();
    ed.text_blur().unwrap();
    assert_ne!(ed.store().unwrap().device(), DEVICE, "{older}");
    let text = |ed: &Editor<MemoryStorage>| {
      let page = ed.page().unwrap();
      // a redo creates the box again, with another id
      let mine = page.blocks.iter().find(|b| b.id != block);
      mine.map(|b| match &b.content {
        BlockContent::Text(t) => t.plain_text(),
        _ => panic!(),
      })
    };
    assert_eq!(text(&ed).as_deref(), Some("mine typed on"), "{older}");
    assert!(ed.undo().unwrap());
    // in the older folder the box waited for the log that made it and was written again as a whole when it closed
    let before = (!older).then_some("mine typed");
    assert_eq!(text(&ed).as_deref(), before, "{older}");
    while ed.undo().unwrap() {}
    assert_eq!(text(&ed), None, "{older}");
    assert!(ed.redo().unwrap());
    let first = if older { "mine typed on" } else { "mine" };
    assert_eq!(text(&ed).as_deref(), Some(first), "{older}");
    let reopened = Store::open(ed.store().unwrap().storage().clone(), DEVICE).unwrap();
    assert_eq!(reopened.notebook(), ed.notebook(), "{older}");
  }
}

/// The append reaches disk but the caller gets an error, e.g. on sync.
struct FailedSync {
  inner: MemoryStorage,
  fail: bool,
}

impl Storage for FailedSync {
  fn list(&self, dir: &str) -> std::io::Result<Vec<String>> {
    self.inner.list(dir)
  }
  fn read_from(&self, path: &str, offset: u64) -> std::io::Result<Option<Vec<u8>>> {
    self.inner.read_from(path, offset)
  }
  fn len(&self, path: &str) -> std::io::Result<Option<u64>> {
    self.inner.len(path)
  }
  fn append(&mut self, path: &str, data: &[u8]) -> std::io::Result<()> {
    self.inner.append(path, data)?;
    if std::mem::take(&mut self.fail) {
      return Err(std::io::Error::other("sync failed"));
    }
    Ok(())
  }
  fn create_new(&mut self, path: &str, data: &[u8]) -> std::io::Result<()> {
    self.inner.create_new(path, data)
  }
  fn replace(&mut self, path: &str, data: &[u8]) -> std::io::Result<()> {
    self.inner.replace(path, data)
  }
  fn rename(&mut self, from: &str, to: &str) -> std::io::Result<()> {
    self.inner.rename(from, to)
  }
  fn remove(&mut self, path: &str) -> std::io::Result<()> {
    self.inner.remove(path)
  }
}

fn retry_blur(first: &str, edit: impl FnOnce(&mut Editor<FailedSync>), expected: &str) {
  let (store, page) = new_store(DEVICE);
  let storage = FailedSync {
    inner: store.storage().clone(),
    fail: false,
  };
  let mut ed = Editor::new(Store::open(storage, DEVICE).unwrap());
  ed.open_page(page).unwrap();
  ed.set_tool(Tool::Text).unwrap();
  ed.text_click(Point::new(30.0, 30.0)).unwrap();
  ed.text_insert("a").unwrap();
  ed.tick(1000).unwrap();
  if first.is_empty() {
    ed.text_backspace().unwrap();
  } else {
    ed.text_insert(first).unwrap();
  }
  ed.store_mut().unwrap().storage_mut().fail = true;
  assert!(ed.text_blur().is_err());
  edit(&mut ed);
  ed.text_blur().unwrap();
  let reopened = Store::open(ed.store().unwrap().storage().inner.clone(), DEVICE).unwrap();
  let nb = reopened.notebook();
  let blocks = &nb.pages().next().unwrap().blocks;
  assert_eq!(blocks.len(), 1);
  let BlockContent::Text(t) = &blocks[0].content else {
    panic!()
  };
  assert_eq!(t.plain_text(), expected);
  if expected == "ab" {
    assert!(ed.undo().unwrap());
    let BlockContent::Text(t) = &ed.page().unwrap().blocks[0].content else {
      panic!()
    };
    assert_eq!(t.plain_text(), "a");
  }
}

#[test]
fn retry_blur_reverted_to_original() {
  retry_blur("b", |ed| ed.text_backspace().unwrap(), "a");
}

#[test]
fn retry_blur_changed_replacement() {
  retry_blur(
    "b",
    |ed| {
      ed.text_backspace().unwrap();
      ed.text_insert("c").unwrap();
    },
    "ac",
  );
}

#[test]
fn retry_blur_unchanged() {
  retry_blur("b", |_| {}, "ab");
}

#[test]
fn retry_blur_typing_after_delete() {
  retry_blur("", |ed| ed.text_insert("c").unwrap(), "c");
}

/// Device A with a written text box at (30, 30) holding "shared", and device B on the same folder.
fn two_devices_with_a_box() -> (Editor<MemoryStorage>, Editor<MemoryStorage>, BlockId) {
  let (store, page) = new_store(DEVICE);
  let mut a = Editor::new(store);
  a.open_page(page).unwrap();
  a.set_tool(Tool::Text).unwrap();
  a.tick(1000).unwrap();
  a.text_click(Point::new(30.0, 30.0)).unwrap();
  a.text_insert("shared").unwrap();
  a.text_blur().unwrap();
  let block = a.page().unwrap().blocks[0].id;
  let b_store = Store::open(a.store().unwrap().storage().clone(), Uuid::from_u128(0xbbbb)).unwrap();
  let mut b = Editor::new(b_store);
  b.open_page(page).unwrap();
  b.set_tool(Tool::Text).unwrap();
  b.tick(1000).unwrap();
  (a, b, block)
}

/// What the page has, block by block.
fn assert_shown_like_the_page(ed: &mut Editor<MemoryStorage>) {
  let page = ed.page().unwrap();
  let mut ids: Vec<_> = page.blocks.iter().map(|b| b.id).collect();
  let gone = BlockId::new();
  ids.push(gone);
  let shown = ed.shown_blocks(&[&ids[..], &ids[..]].concat());
  assert_eq!(shown.len(), ids.len(), "each once");
  let mut below = None;
  for ((id, shown), block) in shown.iter().zip(&page.blocks) {
    let shown = shown.as_ref().unwrap();
    assert_eq!((*id, &**shown, shown.below), (block.id, block, below));
    assert_eq!(shown.origin, block.position, "nothing is anchored here");
    below = Some(block.id);
  }
  assert!(shown[page.blocks.len()].1.is_none());
}

#[test]
fn blocks_are_shown_one_by_one_as_the_page_has_them() {
  let mut ed = editor();
  draw(&mut ed, &[(0.0, 0.0), (10.0, 0.0)]);
  ed.set_tool(Tool::Text).unwrap();
  ed.text_click(Point::new(200.0, 10.0)).unwrap();
  assert_shown_like_the_page(&mut ed);
  ed.text_insert("not written").unwrap();
  assert_shown_like_the_page(&mut ed);
  ed.text_blur().unwrap();
  ed.text_click(Point::new(10.0, 100.0)).unwrap();
  ed.text_insert("on top").unwrap();
  ed.text_blur().unwrap();
  // an older box, edited
  ed.text_click(Point::new(202.0, 12.0)).unwrap();
  ed.text_insert("changed ").unwrap();
  assert_shown_like_the_page(&mut ed);
  let (mut rng, mut now) = (Rng(7), 0);
  for _ in 0..60 {
    random_edit(&mut ed, &mut rng, &mut now);
    assert_shown_like_the_page(&mut ed);
  }
}

#[test]
fn a_block_changed_by_several_edits_is_told_once() {
  let mut ed = editor();
  draw(&mut ed, &[(10.0, 10.0), (20.0, 15.0), (30.0, 10.0)]);
  let layer = ed.page().unwrap().blocks[0].id;
  ed.take_delta();
  for dx in [5.0, 7.0] {
    ed.select(vec![Item::Block(layer)]);
    ed.move_selection(dx, 0.0).unwrap();
  }
  ed.undo_many(2).unwrap();
  assert_eq!(ed.take_delta().changed_blocks, [layer]);
}

#[test]
fn a_box_changed_remotely_is_the_only_block_to_show_again() {
  let (mut a, mut b, block) = two_devices_with_a_box();
  draw(&mut a, &[(0.0, 200.0), (10.0, 200.0)]);
  b.text_click(Point::new(30.0, 30.0)).unwrap();
  b.text_insert(" more").unwrap();
  b.text_click(Point::new(300.0, 300.0)).unwrap();
  b.text_insert("new").unwrap();
  b.text_blur().unwrap();
  let new = b.page().unwrap().blocks.last().unwrap().id;
  a.take_delta();
  sync(b.store().unwrap(), &mut a);
  let mut delta = a.take_delta();
  assert!(!delta.reload && delta.added_strokes.is_empty());
  delta.changed_blocks.sort();
  let mut both = vec![block, new];
  both.sort();
  assert_eq!(delta.changed_blocks, both);
  // gone
  b.select(vec![Item::Block(new)]);
  b.delete_selection().unwrap();
  sync(b.store().unwrap(), &mut a);
  let delta = a.take_delta();
  assert_eq!((delta.reload, delta.changed_blocks), (false, vec![new]));
  // ink is not told apart by strokes
  b.set_tool(Tool::Pen).unwrap();
  draw(&mut b, &[(0.0, 300.0), (10.0, 300.0)]);
  sync(b.store().unwrap(), &mut a);
  assert!(a.take_delta().reload);
}

/// A page with a layer of ink, a text box and ink anchored to the box, open on one device and written by another.
fn ink_and_a_box_with_ink() -> (Editor<MemoryStorage>, Store<MemoryStorage>, BlockId) {
  let (mut a, _, text) = two_devices_with_a_box();
  draw_with(&mut a, Tool::Pen, &[(0.0, 200.0), (50.0, 200.0)]);
  let mut other = Store::open(a.store().unwrap().storage().clone(), Uuid::from_u128(0xcccc)).unwrap();
  let points = [(0.0, 50.0), (50.0, 50.0)].map(|(x, y)| oxnote_core::InkPoint::with_pressure(x, y, 0.5));
  let mut stroke = strokes(&a.page().unwrap())[0].clone();
  stroke.id = oxnote_core::StrokeId::new();
  stroke.points = points.into_iter().collect();
  let ink = oxnote_core::InkContent { strokes: vec![stroke] };
  let mut block = Block::new(Point::ZERO, BlockContent::Ink(ink));
  block.anchor = Some(oxnote_core::Anchor::Block { block: text });
  other
    .apply(
      vec![Op::CreateBlock {
        page: a.page_id().unwrap(),
        pos: "a5".into(),
        block,
      }],
      5,
    )
    .unwrap();
  sync(&other, &mut a);
  a.prepare_hits().unwrap();
  a.take_delta();
  (a, other, text)
}

fn draw_with(ed: &mut Editor<MemoryStorage>, tool: Tool, pts: &[(f32, f32)]) {
  ed.set_tool(tool).unwrap();
  draw(ed, pts);
}

/// How many strokes the eraser takes at `y`.
fn erased_at(ed: &mut Editor<MemoryStorage>, y: f32) -> usize {
  ed.take_delta();
  draw_with(ed, Tool::Eraser, &[(30.0, y - 5.0), (30.0, y + 5.0)]);
  ed.take_delta().removed_strokes.len()
}

#[test]
fn text_from_another_device_keeps_the_strokes_ready_for_the_eraser() {
  let (mut a, mut other, text) = ink_and_a_box_with_ink();
  let page = a.page_id().unwrap();
  let mut near = a.block(text).unwrap();
  (near.id, near.position) = (BlockId::new(), Point::new(300.0, 0.0));
  let new = near.id;
  // new, moved, and gone
  for op in [
    Op::CreateBlock {
      page,
      pos: "a6".into(),
      block: near,
    },
    moved(new, Point::new(320.0, 0.0)),
    Op::DeleteBlock { id: new },
  ] {
    other.apply(vec![op], 6).unwrap();
    sync(&other, &mut a);
    let delta = a.take_delta();
    assert_eq!((delta.reload, delta.changed_blocks), (false, vec![new]));
    assert!(a.has_hit_index());
  }
  // the box that holds ink, typed into
  let mut b = Editor::new(other);
  b.open_page(page).unwrap();
  b.set_tool(Tool::Text).unwrap();
  b.tick(1000).unwrap();
  b.text_click(Point::new(30.0, 30.0)).unwrap();
  b.text_insert("more ").unwrap();
  b.text_blur().unwrap();
  sync(b.store().unwrap(), &mut a);
  assert_eq!(a.take_delta().changed_blocks, [text]);
  assert!(a.has_hit_index());
  assert_eq!((erased_at(&mut a, 80.0), erased_at(&mut a, 200.0)), (1, 1));
}

fn moved(id: BlockId, position: Point) -> Op {
  Op::UpdateBlock {
    id,
    position: Some(position),
    size: Default::default(),
    anchor: Default::default(),
    pos: None,
    content: None,
  }
}

#[test]
fn the_eraser_finds_ink_that_moved_with_its_box_on_another_device() {
  let (mut a, mut other, text) = ink_and_a_box_with_ink();
  other.apply(vec![moved(text, Point::new(30.0, 330.0))], 6).unwrap();
  sync(&other, &mut a);
  assert_eq!((erased_at(&mut a, 80.0), erased_at(&mut a, 380.0)), (0, 1));
  // and none that is gone
  let (mut a, mut other, _) = ink_and_a_box_with_ink();
  let ink = a.page().unwrap().blocks[1].id;
  other.apply(vec![Op::DeleteBlock { id: ink }], 6).unwrap();
  sync(&other, &mut a);
  assert_eq!(erased_at(&mut a, 200.0), 0);
}

/// Only what carries ink takes the strokes' places with it.
#[test]
fn moving_a_box_beside_anchored_ink_keeps_the_strokes_ready() {
  let (mut a, _, text) = ink_and_a_box_with_ink();
  a.set_tool(Tool::Text).unwrap();
  a.tick(2000).unwrap();
  a.text_click(Point::new(300.0, 300.0)).unwrap();
  a.text_insert("beside").unwrap();
  a.text_blur().unwrap();
  assert!(a.has_hit_index(), "written");
  let new = a.page().unwrap().blocks.last().unwrap().id;
  a.select(vec![Item::Block(new)]);
  a.move_selection(5.0, 5.0).unwrap();
  assert!(a.has_hit_index(), "moved");
  a.undo().unwrap();
  assert!(a.has_hit_index(), "undone");
  a.select(vec![Item::Block(text)]);
  a.move_selection(0.0, 300.0).unwrap();
  assert_eq!((erased_at(&mut a, 80.0), erased_at(&mut a, 380.0)), (0, 1));
}

#[test]
fn a_page_with_another_background_is_shown_again() {
  let (mut a, b, _) = two_devices_with_a_box();
  let mut other = Store::open(b.store().unwrap().storage().clone(), Uuid::from_u128(0xcccc)).unwrap();
  let page = a.page_id().unwrap();
  let background = Some(oxnote_core::PageBackground {
    color: Some(oxnote_core::Color::BLACK),
    ..Default::default()
  });
  other
    .apply(vec![Op::SetPageBackground { page, background }], 5)
    .unwrap();
  a.take_delta();
  sync(&other, &mut a);
  assert!(a.take_delta().reload);
}

fn block_text(ed: &Editor<MemoryStorage>, block: BlockId) -> String {
  match &ed.block(block).unwrap().content {
    BlockContent::Text(t) => t.plain_text(),
    _ => panic!(),
  }
}

#[test]
fn an_open_box_takes_remote_text_while_typing_and_keeps_both() {
  // A types into the box and keeps it open, B appends meanwhile, A refreshes and types on
  let (mut a, mut b, block) = two_devices_with_a_box();
  a.text_click(Point::new(30.0, 30.0)).unwrap();
  a.text_insert(" A1").unwrap();
  b.text_click(Point::new(30.0, 30.0)).unwrap();
  b.text_insert(" B1").unwrap();
  b.text_blur().unwrap();

  a.take_delta();
  sync(b.store().unwrap(), &mut a);
  assert!(a.take_delta().changed_blocks.contains(&block));
  let shown = block_text(&a, block);
  assert!(shown.contains(" A1") && shown.contains(" B1"), "{shown}");
  assert!(a.text_caret().is_some(), "the box stays open");

  a.text_insert(" A2").unwrap();
  a.text_blur().unwrap();
  sync(a.store().unwrap(), &mut b);
  let text = block_text(&a, block);
  assert!(
    text.starts_with("shared") && text.contains(" A1 A2") && text.contains(" B1"),
    "{text}"
  );
  assert_eq!(text.len(), "shared A1 A2 B1".len(), "{text}");
  assert_eq!(block_text(&b, block), text);
  assert_eq!(reopen(&a), a.notebook());
}

#[test]
fn an_open_box_shows_remote_text_and_types_where_the_caret_was() {
  let (mut a, mut b, block) = two_devices_with_a_box();
  a.text_click(Point::new(30.0, 30.0)).unwrap();
  a.text_set_caret(TextPos::new(0, 3), false).unwrap();
  b.text_click(Point::new(30.0, 30.0)).unwrap();
  b.text_set_caret(TextPos::new(0, 0), false).unwrap();
  b.text_insert("B: ").unwrap();
  b.text_move(Motion::End, false).unwrap();
  b.text_insert("!").unwrap();
  b.text_blur().unwrap();

  sync(b.store().unwrap(), &mut a);
  assert_eq!(block_text(&a, block), "B: shared!");
  assert_eq!(a.text_caret().unwrap().caret, TextPos::new(0, 6));
  a.text_insert("_").unwrap();
  a.text_blur().unwrap();
  sync(a.store().unwrap(), &mut b);
  assert_eq!(block_text(&a, block), "B: sha_red!");
  assert_eq!(block_text(&b, block), "B: sha_red!");
}

#[test]
fn undo_after_a_rebase_never_removes_remote_text() {
  let (mut a, mut b, block) = two_devices_with_a_box();
  a.text_click(Point::new(30.0, 30.0)).unwrap();
  a.text_insert(" A1").unwrap();
  b.text_click(Point::new(30.0, 30.0)).unwrap();
  b.text_insert(" B1").unwrap();
  b.text_blur().unwrap();
  sync(b.store().unwrap(), &mut a);
  a.text_insert(" A2").unwrap();
  a.text_blur().unwrap();
  let merged = block_text(&a, block);

  // the step written after the refresh undoes cleanly; the one written before it (" A1", against the text without
  // B's edit) no longer matches the block and is skipped, as for any item another device changed
  assert!(a.undo().unwrap());
  assert_eq!(block_text(&a, block), merged.replace(" A2", ""));
  assert!(!a.undo().unwrap());
  assert!(!a.undo().unwrap());
  sync(a.store().unwrap(), &mut b);
  for ed in [&a, &b] {
    let text = block_text(ed, block);
    assert!(
      text.contains(" A1") && text.contains(" B1") && !text.contains("A2"),
      "{text}"
    );
  }
}

#[test]
fn rebase_keeps_the_caret_next_to_non_ascii_text() {
  let (mut a, mut b, block) = two_devices_with_a_box();
  let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
  a.text_click(Point::new(30.0, 30.0)).unwrap();
  a.text_insert(&format!(" \u{fc}{family}")).unwrap();
  a.text_blur().unwrap();
  sync(a.store().unwrap(), &mut b);

  a.text_click(Point::new(30.0, 30.0)).unwrap();
  a.text_insert("\u{e4}").unwrap();
  b.text_click(Point::new(30.0, 30.0)).unwrap();
  b.text_set_caret(TextPos::new(0, 0), false).unwrap();
  b.text_insert("\u{20ac}").unwrap();
  b.text_blur().unwrap();
  sync(b.store().unwrap(), &mut a);
  a.text_insert("\u{df}").unwrap();
  a.text_blur().unwrap();
  sync(a.store().unwrap(), &mut b);
  let want = format!("\u{20ac}shared \u{fc}{family}\u{e4}\u{df}");
  assert_eq!(block_text(&a, block), want);
  assert_eq!(block_text(&b, block), want);
}

#[test]
fn a_box_deleted_remotely_while_typing_closes() {
  let (mut a, mut b, block) = two_devices_with_a_box();
  a.text_click(Point::new(30.0, 30.0)).unwrap();
  a.text_insert(" A1").unwrap();
  b.select(vec![Item::Block(block)]);
  b.delete_selection().unwrap();
  sync(b.store().unwrap(), &mut a);
  assert_eq!(a.text_caret(), None);
  assert!(a.page().unwrap().blocks.is_empty());
  assert!(matches!(a.text_insert("x"), Err(EditorError::NoText)));
  sync(a.store().unwrap(), &mut b);
  assert!(b.page().unwrap().blocks.is_empty());
}

#[test]
fn a_selection_spans_text_inserted_remotely_inside_it() {
  let (mut a, mut b, block) = two_devices_with_a_box();
  a.text_click(Point::new(30.0, 30.0)).unwrap();
  a.text_set_caret(TextPos::new(0, 1), false).unwrap();
  a.text_set_caret(TextPos::new(0, 5), true).unwrap();
  b.text_click(Point::new(30.0, 30.0)).unwrap();
  b.text_set_caret(TextPos::new(0, 3), false).unwrap();
  b.text_insert("XX").unwrap();
  b.text_blur().unwrap();
  sync(b.store().unwrap(), &mut a);
  assert_eq!(block_text(&a, block), "shaXXred");
  assert_eq!(a.text_copy().as_deref(), Some("haXXre"));
}

#[test]
fn a_box_whose_block_stops_being_text_remotely_closes() {
  let (mut a, mut b, block) = two_devices_with_a_box();
  a.text_click(Point::new(30.0, 30.0)).unwrap();
  b.store_mut()
    .unwrap()
    .apply(
      vec![Op::UpdateBlock {
        id: block,
        position: None,
        size: None,
        anchor: None,
        pos: None,
        content: Some(BlockContent::Ink(Default::default())),
      }],
      2000,
    )
    .unwrap();
  sync(b.store().unwrap(), &mut a);
  assert_eq!(a.text_caret(), None);
  a.text_blur().unwrap();
  assert!(matches!(a.block(block).unwrap().content, BlockContent::Ink(_)));
}

#[test]
fn erasing_only_during_an_erase_gesture() {
  let mut ed = editor();
  assert!(!ed.erasing());

  // eraser-kind pointer down with the pen tool
  ed.set_tool(Tool::Pen).unwrap();
  ed.pointer_down(PointerKind::Eraser, Sample::new(10.0, 10.0, 0))
    .unwrap();
  assert!(ed.erasing());
  ed.pointer_up().unwrap();
  assert!(!ed.erasing());

  // pen-kind down with the pen tool
  ed.pointer_down(PointerKind::Pen, Sample::new(10.0, 10.0, 1)).unwrap();
  assert!(!ed.erasing());
  ed.pointer_up().unwrap();
  assert!(!ed.erasing());

  // eraser tool selected and down, then cancelled
  ed.set_tool(Tool::Eraser).unwrap();
  ed.pointer_down(PointerKind::Pen, Sample::new(10.0, 10.0, 2)).unwrap();
  assert!(ed.erasing());
  ed.pointer_cancel().unwrap();
  assert!(!ed.erasing());
}

#[test]
fn pen_tool_never_text() {
  let mut ed = editor();
  ed.set_tool(Tool::Text).unwrap();
  assert_eq!(ed.pen_tool(), Tool::Pen);
  ed.set_tool(Tool::Lasso).unwrap();
  assert_eq!(ed.pen_tool(), Tool::Lasso);
  ed.set_tool(Tool::Text).unwrap();
  assert_eq!(ed.pen_tool(), Tool::Lasso, "what it wrote with before");
}

#[test]
fn pen_down_with_text_tool_opens_text_box() {
  let mut ed = editor();
  ed.set_tool(Tool::Text).unwrap();
  ed.pointer_down(PointerKind::Pen, Sample::new(20.0, 20.0, 0)).unwrap();
  assert!(ed.wet().is_none(), "pen with the text tool does not start ink");
  assert!(ed.text_caret().is_some(), "pen with the text tool opens a text box");
  ed.pointer_up().unwrap();
  assert!(strokes(&ed.page().unwrap()).is_empty());
}

/// The selection's bounds as an editor that never cached them computes them, from the stored notebook.
fn fresh_bounds(ed: &Editor<MemoryStorage>, laid_out: &HashMap<BlockId, Rect>) -> Option<Rect> {
  let mut fresh = Editor::<MemoryStorage>::without_store(&ed.notebook());
  fresh.open_page(ed.page_id().unwrap()).unwrap();
  fresh.set_block_bounds(laid_out.clone());
  fresh.select(ed.selection().to_vec());
  assert_eq!(fresh.selection(), ed.selection());
  fresh.selection_bounds().unwrap()
}

#[test]
fn selection_bounds_follow_moves_and_undo() {
  let mut ed = editor();
  draw(&mut ed, &[(10.0, 10.0), (20.0, 20.0)]);
  draw(&mut ed, &[(30.0, 12.0), (50.0, 14.0)]);
  let image = ed
    .insert_image(b"\x89PNG\r\n\x1a\nxx", (40, 40), Point::new(5.0, 30.0), 500.0, None)
    .unwrap();
  let mut laid_out = HashMap::new();
  ed.set_tool(Tool::Lasso).unwrap();
  gesture(&mut ed, PointerKind::Mouse, &rect_lasso(0.0, 0.0, 70.0, 70.0));
  assert_eq!(ed.selection().len(), 3, "{:?}", ed.selection());
  fn check(ed: &mut Editor<MemoryStorage>, laid_out: &HashMap<BlockId, Rect>, what: &str) -> Option<Rect> {
    let cached = ed.selection_bounds().unwrap();
    assert_eq!(cached, fresh_bounds(ed, laid_out), "after {what}");
    cached
  }
  let start = check(&mut ed, &laid_out, "lasso");
  // drag from inside the selection
  gesture(&mut ed, PointerKind::Mouse, &[(15.0, 15.0), (40.0, 25.0)]);
  let moved = check(&mut ed, &laid_out, "drag");
  assert_ne!(moved, start);
  ed.move_selection(-5.0, 3.0).unwrap();
  check(&mut ed, &laid_out, "move_selection");
  assert!(ed.undo().unwrap());
  assert_eq!(check(&mut ed, &laid_out, "undo"), moved);
  assert!(ed.redo().unwrap());
  check(&mut ed, &laid_out, "redo");
  // strokes only: no block moves
  let all = ed.selection().to_vec();
  ed.select(all.iter().copied().filter(|i| matches!(i, Item::Stroke(..))).collect());
  let strokes_only = check(&mut ed, &laid_out, "select");
  ed.move_selection(7.0, 2.0).unwrap();
  assert_ne!(check(&mut ed, &laid_out, "moving strokes"), strokes_only);
  assert!(ed.undo().unwrap());
  assert_eq!(check(&mut ed, &laid_out, "undoing a stroke move"), strokes_only);
  ed.select(all);

  // another device moves a selected stroke
  let mut other = Store::open(ed.store().unwrap().storage().clone(), Uuid::from_u128(2)).unwrap();
  let page = ed.page().unwrap();
  let layer = page
    .blocks
    .iter()
    .find(|b| matches!(b.content, BlockContent::Ink(_)))
    .unwrap()
    .id;
  let mut s0 = strokes(&page)[0].clone();
  s0.points.translate(0.0, 200.0);
  other
    .apply(
      vec![Op::AddStrokes {
        block: layer,
        strokes: vec![s0],
        after: None,
        revive: false,
      }],
      5,
    )
    .unwrap();
  let before_sync = ed.selection_bounds().unwrap();
  sync(&other, &mut ed);
  assert_ne!(check(&mut ed, &laid_out, "refresh"), before_sync);

  // the canvas lays the image out larger than the estimate
  laid_out.insert(image, Rect::new(0.0, 0.0, 300.0, 400.0));
  ed.set_block_bounds(laid_out.clone());
  assert_eq!(
    check(&mut ed, &laid_out, "set_block_bounds").map(|r| r.size.height),
    Some(400.0)
  );

  // starting a new lasso outside the selection clears the cached bounds at once
  ed.pointer_down(PointerKind::Mouse, Sample::new(900.0, 900.0, 0))
    .unwrap();
  assert_eq!(check(&mut ed, &laid_out, "lasso pointer_down outside"), None);
  ed.pointer_cancel().unwrap();
  assert_eq!(check(&mut ed, &laid_out, "lasso pointer_cancel"), None);

  // tap_select refreshes the cached bounds
  ed.tap_select(Point::new(50.0, 50.0)).unwrap();
  check(&mut ed, &laid_out, "tap_select");

  ed.clear_selection();
  assert_eq!(check(&mut ed, &laid_out, "clear_selection"), None);
}

#[test]
fn selected_strokes_with_their_block_origins() {
  let mut ed = editor();
  draw(&mut ed, &[(10.0, 10.0), (20.0, 20.0)]);
  draw(&mut ed, &[(100.0, 100.0), (120.0, 100.0)]);
  draw(&mut ed, &[(30.0, 12.0), (50.0, 14.0)]);
  ed.set_tool(Tool::Lasso).unwrap();
  gesture(&mut ed, PointerKind::Mouse, &rect_lasso(0.0, 0.0, 70.0, 70.0));
  let page = ed.page().unwrap();
  let all = strokes(&page);
  let got = ed.selected_strokes().unwrap();
  let layer = page.blocks[0].id;
  assert_eq!(
    got,
    vec![
      (layer, Point::ZERO, all[0].clone()),
      (layer, Point::ZERO, all[2].clone())
    ],
    "selected strokes in block order"
  );
  ed.clear_selection();
  assert!(ed.selected_strokes().unwrap().is_empty());

  // strokes across overlapping ink blocks follow page drawing order, not BlockId order
  let mut id_a = BlockId::new();
  let mut id_b = BlockId::new();
  if id_a < id_b {
    std::mem::swap(&mut id_a, &mut id_b);
  }
  assert!(id_a > id_b, "bottom block has the larger BlockId");
  let s_bottom = Stroke {
    id: oxnote_core::StrokeId::new(),
    tool: InkTool::Pen,
    color: oxnote_core::Color::BLACK,
    width: 2.0,
    fit_to_curve: false,
    flat_ends: false,
    points: vec![
      oxnote_core::InkPoint::new(0.0, 0.0),
      oxnote_core::InkPoint::new(10.0, 0.0),
    ]
    .into(),
  };
  let s_top = Stroke {
    id: oxnote_core::StrokeId::new(),
    tool: InkTool::Pen,
    color: oxnote_core::Color::BLACK,
    width: 2.0,
    fit_to_curve: false,
    flat_ends: false,
    points: vec![
      oxnote_core::InkPoint::new(0.0, 5.0),
      oxnote_core::InkPoint::new(10.0, 5.0),
    ]
    .into(),
  };
  let mut b_bottom = Block::new(
    Point::new(5.0, 5.0),
    BlockContent::Ink(oxnote_core::InkContent {
      strokes: vec![s_bottom.clone()],
    }),
  );
  b_bottom.id = id_a;
  let mut b_top = Block::new(
    Point::new(5.0, 5.0),
    BlockContent::Ink(oxnote_core::InkContent {
      strokes: vec![s_top.clone()],
    }),
  );
  b_top.id = id_b;
  let page_id = ed.page_id().unwrap();
  ed.store_mut()
    .unwrap()
    .apply(
      vec![
        Op::CreateBlock {
          page: page_id,
          pos: "y".into(),
          block: b_bottom,
        },
        Op::CreateBlock {
          page: page_id,
          pos: "z".into(),
          block: b_top,
        },
      ],
      10,
    )
    .unwrap();
  ed.open_page(page_id).unwrap();
  ed.select(vec![Item::Stroke(id_b, s_top.id), Item::Stroke(id_a, s_bottom.id)]);
  let ordered = ed.selected_strokes().unwrap();
  assert_eq!(
    ordered.iter().map(|(b, _, s)| (*b, s.id)).collect::<Vec<_>>(),
    vec![(id_a, s_bottom.id), (id_b, s_top.id)],
    "page drawing order wins over BlockId order"
  );
}

#[test]
fn mid_drag_delete_and_clear_cancel_drag() {
  let mut ed = editor();
  draw(&mut ed, &[(10.0, 10.0), (40.0, 40.0)]);
  draw(&mut ed, &[(20.0, 10.0), (50.0, 40.0)]);
  ed.set_tool(Tool::Lasso).unwrap();
  gesture(&mut ed, PointerKind::Mouse, &rect_lasso(0.0, 0.0, 70.0, 70.0));
  let sel = ed.selection().to_vec();
  assert_eq!(sel.len(), 2);

  // clear_selection mid-drag ends the drag
  ed.pointer_down(PointerKind::Mouse, Sample::new(25.0, 25.0, 0)).unwrap();
  ed.pointer_move(&[Sample::new(45.0, 35.0, 10)]).unwrap();
  assert_eq!(ed.drag_offset(), Some(Point::new(20.0, 10.0)));
  ed.clear_selection();
  assert_eq!(ed.drag_offset(), None, "clear_selection cancels drag");
  ed.pointer_up().unwrap();

  // select mid-drag ends the drag
  ed.select(sel.clone());
  ed.pointer_down(PointerKind::Mouse, Sample::new(25.0, 25.0, 20))
    .unwrap();
  ed.pointer_move(&[Sample::new(45.0, 35.0, 30)]).unwrap();
  assert!(ed.drag_offset().is_some());
  ed.select(vec![sel[0]]);
  assert_eq!(ed.drag_offset(), None, "select cancels drag");
  ed.pointer_up().unwrap();

  // set_tool away from Lasso mid-drag ends the drag
  ed.select(sel.clone());
  ed.pointer_down(PointerKind::Mouse, Sample::new(25.0, 25.0, 40))
    .unwrap();
  ed.pointer_move(&[Sample::new(45.0, 35.0, 50)]).unwrap();
  assert!(ed.drag_offset().is_some());
  ed.set_tool(Tool::Pen).unwrap();
  assert_eq!(ed.drag_offset(), None, "set_tool cancels drag");
  ed.pointer_up().unwrap();

  // delete_selection mid-drag ends the drag so deleted strokes are unlifted on the same frame
  ed.set_tool(Tool::Lasso).unwrap();
  ed.select(sel);
  ed.pointer_down(PointerKind::Mouse, Sample::new(25.0, 25.0, 60))
    .unwrap();
  ed.pointer_move(&[Sample::new(45.0, 35.0, 70)]).unwrap();
  assert!(ed.drag_offset().is_some());
  ed.delete_selection().unwrap();
  assert_eq!(ed.drag_offset(), None, "delete_selection cancels drag");
  assert!(ed.selection().is_empty());
  assert!(strokes(&ed.page().unwrap()).is_empty());
  ed.pointer_up().unwrap();
}

/// A store with a snapshot cache that keeps only the open page in memory, with a second page to switch to.
fn lazy_store() -> (Store<MemoryStorage>, PageId, PageId) {
  let (store, first) = new_store(DEVICE);
  let mut store = store.with_cache(MemoryStorage::new());
  let section = store.meta().pages[&first].section;
  let second = PageId::new();
  store
    .apply(
      vec![Op::CreatePage {
        id: second,
        section,
        pos: "a1".into(),
        title: "Q".into(),
        level: 0,
        created_ms: None,
        modified_ms: None,
        author: None,
        background: None,
      }],
      0,
    )
    .unwrap();
  store.set_page_cache_budget(0);
  (store, first, second)
}

#[test]
fn undo_redo_across_evicted_page() {
  let (store, first, second) = lazy_store();
  let mut ed = Editor::new(store);
  ed.open_page(first).unwrap();
  draw(&mut ed, &[(10.0, 10.0), (20.0, 15.0), (30.0, 10.0)]);
  draw(&mut ed, &[(10.0, 50.0), (40.0, 50.0)]);
  let drawn = normalized(&ed.page().unwrap());
  ed.open_page(second).unwrap();
  let loaded = |ed: &Editor<MemoryStorage>| ed.store().unwrap().page_data(first).is_some();
  assert!(!loaded(&ed), "the drawn page left memory");
  // both strokes undone while their page is not in memory
  assert!(ed.undo().unwrap());
  assert!(ed.undo().unwrap());
  let first_page = |nb: &Notebook| nb.pages().find(|p| p.id == first).unwrap().clone();
  assert!(normalized(&first_page(&ed.notebook())).blocks.is_empty());
  assert_eq!(reopen(&ed), ed.notebook());
  ed.open_page(second).unwrap();
  assert!(!loaded(&ed));
  assert!(ed.redo().unwrap());
  assert!(ed.redo().unwrap());
  assert_eq!(reopen(&ed), ed.notebook());
  assert_eq!(normalized(&first_page(&ed.notebook())), drawn);
  ed.open_page(first).unwrap();
  assert_eq!(normalized(&ed.page().unwrap()), drawn);
  // and after a restart from the snapshot
  let mut store = ed.into_store().unwrap().unwrap();
  store.write_snapshot().unwrap();
  let reopened = Store::open_with_cache(store.storage().clone(), store.cache().unwrap().clone(), DEVICE).unwrap();
  assert!(reopened.cache_warm());
  assert_eq!(reopened.notebook(), store.notebook());
}

/// Hard pressure draws wider than the nominal width (M15-3): the selection frame includes it.
#[test]
fn selection_bounds_cover_hard_pressure() {
  let mut ed = editor();
  let s = |x: f32, t: u32| Sample::with_pressure(x, 10.0, 1.0, t);
  ed.pointer_down(PointerKind::Pen, s(10.0, 0)).unwrap();
  ed.pointer_move(&[s(20.0, 4), s(30.0, 8), s(40.0, 12)]).unwrap();
  ed.pointer_up().unwrap();
  ed.set_tool(Tool::Lasso).unwrap();
  gesture(&mut ed, PointerKind::Mouse, &rect_lasso(0.0, 0.0, 50.0, 20.0));
  let r = ed.selection_bounds().unwrap().unwrap();
  let drawn = oxnote_ink::InkStyle::pen().width * oxnote_ink::PRESSURE_PEAK;
  assert!((r.size.height - drawn).abs() < 0.01, "{r:?}, drawn {drawn} pt wide");
}

/// A stroke drawn with `kind` whose samples are at `t0`, `t0 + 10`, ... ms.
fn timed(ed: &mut Editor<MemoryStorage>, kind: PointerKind, t0: u32, pts: &[(f32, f32)]) {
  let s = |i: usize| Sample::new(pts[i].0, pts[i].1, t0 + i as u32 * 10);
  ed.pointer_down(kind, s(0)).unwrap();
  let rest: Vec<Sample> = (1..pts.len()).map(s).collect();
  ed.pointer_move(&rest).unwrap();
  ed.pointer_up().unwrap();
}

#[test]
fn a_retracted_palm_stroke_leaves_nothing_the_user_sees_and_no_undo_step() {
  let mut ed = editor();
  draw(&mut ed, &[(10.0, 10.0), (40.0, 10.0)]);
  draw(&mut ed, &[(10.0, 30.0), (40.0, 30.0)]);
  ed.undo().unwrap();
  let before = normalized(&ed.page().unwrap());
  assert!(ed.can_redo());
  // two palm strokes, the second ending at 1220 ms
  timed(&mut ed, PointerKind::Touch, 1000, &[(100.0, 100.0), (120.0, 105.0)]);
  timed(
    &mut ed,
    PointerKind::Touch,
    1200,
    &[(100.0, 150.0), (110.0, 150.0), (125.0, 152.0)],
  );
  assert_eq!(strokes(&ed.page().unwrap()).len(), 3);
  assert!(!ed.can_redo(), "a stroke ends the redo history");
  ed.take_delta();
  assert!(ed.retract_touch(1010.0).unwrap());
  assert_eq!(normalized(&ed.page().unwrap()), before);
  assert_eq!(ed.take_delta().removed_strokes.len(), 2, "the canvas drops both");
  assert!(ed.can_redo(), "the redo history is back as if the palm never drew");
  ed.undo().unwrap();
  assert!(
    strokes(&ed.page().unwrap()).is_empty(),
    "the next undo takes the first pen stroke"
  );
  assert!(!ed.can_undo());
  ed.redo().unwrap();
  assert_eq!(reopen(&ed), ed.notebook(), "the store holds what the page shows");
  assert_eq!(
    strokes(reopen(&ed).pages().next().unwrap()).len(),
    1,
    "the store has no palm stroke"
  );
}

#[test]
fn only_touch_strokes_that_ended_late_enough_are_retracted() {
  let mut ed = editor();
  timed(&mut ed, PointerKind::Touch, 0, &[(10.0, 10.0), (40.0, 10.0)]);
  timed(&mut ed, PointerKind::Touch, 2000, &[(10.0, 30.0), (40.0, 30.0)]);
  assert!(ed.retract_touch(1500.0).unwrap());
  assert_eq!(
    strokes(&ed.page().unwrap()).len(),
    1,
    "the one that ended long before stays"
  );
  assert!(ed.can_undo());
  assert!(
    !ed.retract_touch(-1000.0).unwrap(),
    "a stroke kept once is not taken back later"
  );
  assert_eq!(strokes(&ed.page().unwrap()).len(), 1);
}

#[test]
fn pen_and_mouse_strokes_and_edits_in_between_are_never_retracted() {
  for kind in [PointerKind::Pen, PointerKind::Mouse] {
    let mut ed = editor();
    timed(&mut ed, kind, 1000, &[(10.0, 10.0), (40.0, 10.0)]);
    assert!(!ed.retract_touch(0.0).unwrap(), "{kind:?}");
    assert_eq!(strokes(&ed.page().unwrap()).len(), 1);
  }
  // a pen stroke after the finger stroke
  let mut ed = editor();
  timed(&mut ed, PointerKind::Touch, 1000, &[(10.0, 10.0), (40.0, 10.0)]);
  timed(&mut ed, PointerKind::Pen, 1100, &[(10.0, 30.0), (40.0, 30.0)]);
  assert!(!ed.retract_touch(0.0).unwrap());
  assert_eq!(strokes(&ed.page().unwrap()).len(), 2);
  // a tool change after the finger stroke
  let mut ed = editor();
  timed(&mut ed, PointerKind::Touch, 1000, &[(10.0, 10.0), (40.0, 10.0)]);
  ed.set_tool(Tool::Highlighter).unwrap();
  assert!(!ed.retract_touch(0.0).unwrap());
  assert_eq!(strokes(&ed.page().unwrap()).len(), 1);
  // an undo and redo after the finger stroke
  let mut ed = editor();
  timed(&mut ed, PointerKind::Touch, 1000, &[(10.0, 10.0), (40.0, 10.0)]);
  ed.undo().unwrap();
  ed.redo().unwrap();
  assert!(!ed.retract_touch(0.0).unwrap());
  assert_eq!(strokes(&ed.page().unwrap()).len(), 1);
}

/// Pen ink at y 10, then a pen stroke undone at y 30 (so there is redo history), on the pen tool.
fn ink_and_redo() -> Editor<MemoryStorage> {
  let mut ed = editor();
  draw(&mut ed, &[(10.0, 10.0), (60.0, 10.0)]);
  draw(&mut ed, &[(10.0, 30.0), (60.0, 30.0)]);
  ed.undo().unwrap();
  ed
}

#[test]
fn a_palm_erasing_brings_the_ink_back_without_an_undo_step() {
  let mut ed = ink_and_redo();
  let before = normalized(&ed.page().unwrap());
  ed.set_tool(Tool::Eraser).unwrap();
  ed.pointer_down(PointerKind::Touch, Sample::new(30.0, 10.0, 0)).unwrap();
  ed.pointer_move(&[Sample::new(40.0, 10.0, 10)]).unwrap();
  assert!(strokes(&ed.page().unwrap()).is_empty(), "the palm erased the pen ink");
  // the pen hovers (or touches) now
  ed.palm_cancel().unwrap();
  assert_eq!(normalized(&ed.page().unwrap()), before);
  assert_eq!(reopen(&ed), ed.notebook());
  assert!(ed.redo().unwrap(), "the redo history is untouched");
  assert!(ed.undo().unwrap() && ed.undo().unwrap(), "two pen strokes to undo");
  assert!(!ed.can_undo(), "and nothing of the palm");
}

#[test]
fn a_palm_lasso_leaves_the_selection_as_it_was() {
  let mut ed = ink_and_redo();
  ed.set_tool(Tool::Lasso).unwrap();
  gesture(&mut ed, PointerKind::Pen, &[(30.0, 11.0)]);
  let selected = ed.selection().to_vec();
  assert_eq!(selected.len(), 1);
  // in progress when the pen comes
  ed.pointer_down(PointerKind::Touch, Sample::new(200.0, 200.0, 0))
    .unwrap();
  assert!(ed.selection().is_empty());
  ed.palm_cancel().unwrap();
  assert_eq!(ed.selection(), selected);
  // finished just before the pen comes, selecting nothing
  gesture(&mut ed, PointerKind::Touch, &rect_lasso(150.0, 150.0, 250.0, 250.0));
  assert!(ed.selection().is_empty());
  assert!(ed.retract_touch(0.0).unwrap());
  assert_eq!(ed.selection(), selected);
  assert!(ed.redo().unwrap(), "the redo history is untouched");
}

#[test]
fn a_palm_stroke_counts_from_its_lift() {
  let mut ed = editor();
  // moved last at 100 ms, held still, lifted at 1500 ms; the pen comes at 1600 ms (cut-off 600)
  ed.pointer_down(PointerKind::Touch, Sample::new(10.0, 10.0, 0)).unwrap();
  ed.pointer_move(&[Sample::new(40.0, 10.0, 100)]).unwrap();
  ed.pointer_up_at(1500).unwrap();
  let points = strokes(&ed.page().unwrap())[0].points.len();
  assert_eq!(points, 2, "the lift adds no point");
  assert!(ed.retract_touch(600.0).unwrap());
  assert!(strokes(&ed.page().unwrap()).is_empty());
  // lifted at 1500, the pen comes at 2600 (cut-off 1600): kept
  ed.pointer_down(PointerKind::Touch, Sample::new(10.0, 10.0, 1000))
    .unwrap();
  ed.pointer_move(&[Sample::new(40.0, 10.0, 1100)]).unwrap();
  ed.pointer_up_at(1500).unwrap();
  assert!(!ed.retract_touch(1600.0).unwrap());
  assert_eq!(strokes(&ed.page().unwrap()).len(), 1);
}

#[test]
fn actions_of_the_user_keep_earlier_finger_strokes() {
  // a mouse press (e.g. a pan with the hand) or a touch mode change
  let mut ed = editor();
  timed(&mut ed, PointerKind::Touch, 1000, &[(10.0, 10.0), (40.0, 10.0)]);
  ed.keep_touch_strokes();
  timed(&mut ed, PointerKind::Touch, 1100, &[(10.0, 30.0), (40.0, 30.0)]);
  assert!(ed.retract_touch(0.0).unwrap());
  assert_eq!(
    strokes(&ed.page().unwrap()).len(),
    1,
    "only the stroke after the press goes"
  );
  // a tool change and back
  let mut ed = editor();
  timed(&mut ed, PointerKind::Touch, 1000, &[(10.0, 10.0), (40.0, 10.0)]);
  ed.set_tool(Tool::Lasso).unwrap();
  ed.set_tool(Tool::Pen).unwrap();
  assert!(!ed.retract_touch(0.0).unwrap(), "tool changes");
  // switching pages and back
  let mut ed = editor();
  let page = ed.page_id().unwrap();
  let section = ed.meta().pages[&page].section;
  let other = PageId::new();
  ed.store_mut()
    .unwrap()
    .apply(
      vec![Op::CreatePage {
        id: other,
        section,
        pos: "a1".into(),
        title: "Q".into(),
        level: 0,
        created_ms: None,
        modified_ms: None,
        author: None,
        background: None,
      }],
      0,
    )
    .unwrap();
  ed.refresh().unwrap();
  timed(&mut ed, PointerKind::Touch, 1000, &[(10.0, 10.0), (40.0, 10.0)]);
  ed.open_page(other).unwrap();
  ed.open_page(page).unwrap();
  assert!(!ed.retract_touch(0.0).unwrap(), "a page switch");
  assert_eq!(strokes(&ed.page().unwrap()).len(), 1);
}

/// Refuses appends while `fail` is set, after `grace` more: nothing reaches the log.
struct Refusing {
  inner: MemoryStorage,
  fail: bool,
  grace: usize,
}

impl Storage for Refusing {
  fn list(&self, dir: &str) -> std::io::Result<Vec<String>> {
    self.inner.list(dir)
  }
  fn read_from(&self, path: &str, offset: u64) -> std::io::Result<Option<Vec<u8>>> {
    self.inner.read_from(path, offset)
  }
  fn len(&self, path: &str) -> std::io::Result<Option<u64>> {
    self.inner.len(path)
  }
  fn append(&mut self, path: &str, data: &[u8]) -> std::io::Result<()> {
    if self.fail {
      if self.grace == 0 {
        return Err(std::io::Error::other("disk full"));
      }
      self.grace -= 1;
    }
    self.inner.append(path, data)
  }
  fn create_new(&mut self, path: &str, data: &[u8]) -> std::io::Result<()> {
    self.inner.create_new(path, data)
  }
  fn replace(&mut self, path: &str, data: &[u8]) -> std::io::Result<()> {
    self.inner.replace(path, data)
  }
  fn rename(&mut self, from: &str, to: &str) -> std::io::Result<()> {
    self.inner.rename(from, to)
  }
  fn remove(&mut self, path: &str) -> std::io::Result<()> {
    self.inner.remove(path)
  }
}

#[test]
fn a_palm_stroke_that_cannot_be_removed_stays_undoable() {
  let (store, page) = new_store(DEVICE);
  let storage = Refusing {
    inner: store.storage().clone(),
    fail: false,
    grace: 0,
  };
  let mut ed = Editor::new(Store::open(storage, DEVICE).unwrap());
  ed.open_page(page).unwrap();
  let s = |x: f32, t: u32| Sample::new(x, 10.0, t);
  ed.pointer_down(PointerKind::Touch, s(10.0, 1000)).unwrap();
  ed.pointer_move(&[s(40.0, 1010)]).unwrap();
  ed.pointer_up().unwrap();
  ed.store_mut().unwrap().storage_mut().fail = true;
  assert!(ed.retract_touch(500.0).is_err());
  let count = |ed: &Editor<Refusing>| strokes(&ed.page().unwrap()).len();
  assert_eq!(count(&ed), 1, "the stroke is still there");
  assert!(ed.can_undo(), "and still undoable");
  ed.store_mut().unwrap().storage_mut().fail = false;
  assert!(ed.retract_touch(500.0).unwrap(), "a later try takes it back");
  assert_eq!(count(&ed), 0);
  assert!(!ed.can_undo());

  // failing, then undone by hand once the disk is back
  ed.pointer_down(PointerKind::Touch, s(10.0, 3000)).unwrap();
  ed.pointer_up().unwrap();
  ed.store_mut().unwrap().storage_mut().fail = true;
  assert!(ed.retract_touch(2500.0).is_err());
  ed.store_mut().unwrap().storage_mut().fail = false;
  assert!(ed.undo().unwrap());
  assert_eq!(count(&ed), 0);
}

#[test]
fn choosing_the_tool_already_set_keeps_earlier_finger_strokes() {
  // the hand on desktop sets the editor's pen tool again
  let mut ed = editor();
  timed(&mut ed, PointerKind::Touch, 1000, &[(10.0, 10.0), (40.0, 10.0)]);
  ed.set_tool(Tool::Pen).unwrap();
  assert!(!ed.retract_touch(0.0).unwrap());
  assert_eq!(strokes(&ed.page().unwrap()).len(), 1);
  // and `keep_touch_strokes` for the web's hand
  timed(&mut ed, PointerKind::Touch, 2000, &[(10.0, 30.0), (40.0, 30.0)]);
  ed.keep_touch_strokes();
  assert!(!ed.retract_touch(0.0).unwrap());
  assert_eq!(strokes(&ed.page().unwrap()).len(), 2);
}

/// Pen ink at y 10 selected with a pen tap, the lasso tool on.
fn selected_ink<S: Storage>(ed: &mut Editor<S>) -> Vec<Item> {
  let s = |x: f32, t: u32| Sample::with_pressure(x, 10.0, 0.5, t);
  ed.pointer_down(PointerKind::Pen, s(10.0, 0)).unwrap();
  ed.pointer_move(&[s(60.0, 4)]).unwrap();
  ed.pointer_up().unwrap();
  ed.set_tool(Tool::Lasso).unwrap();
  ed.pointer_down(PointerKind::Pen, Sample::new(30.0, 11.0, 0)).unwrap();
  ed.pointer_up().unwrap();
  let selected = ed.selection().to_vec();
  assert_eq!(selected.len(), 1);
  selected
}

/// A touch drag of the selection from (30, 10) by 50 pt down, lifting at `t`.
fn touch_drag<S: Storage>(ed: &mut Editor<S>, t: u32) {
  ed.pointer_down(PointerKind::Touch, Sample::new(30.0, 10.0, t - 20))
    .unwrap();
  ed.pointer_move(&[Sample::new(30.0, 60.0, t)]).unwrap();
  ed.pointer_up().unwrap();
}

#[test]
fn the_redo_history_comes_back_past_an_old_palm_selection() {
  let mut ed = editor();
  let selected = selected_ink(&mut ed);
  ed.set_tool(Tool::Pen).unwrap();
  draw(&mut ed, &[(10.0, 80.0), (60.0, 80.0)]);
  ed.undo().unwrap();
  ed.set_tool(Tool::Lasso).unwrap();
  ed.select(selected.clone());
  assert!(ed.can_redo());
  assert_eq!(ed.selection(), selected, "selected before the tap");
  // a touch tap that selects again (no undo step), long before the pen
  ed.pointer_down(PointerKind::Touch, Sample::new(30.0, 11.0, 0)).unwrap();
  ed.pointer_up_at(10).unwrap();
  assert!(!ed.selection().is_empty());
  // a palm dragging the selection just before the pen
  touch_drag(&mut ed, 2000);
  assert!(!ed.can_redo());
  assert!(ed.retract_touch(1500.0).unwrap());
  assert!(ed.can_redo(), "the redo history from before the drag is back");
}

#[test]
fn a_failed_older_step_keeps_the_newer_steps_selection() {
  let (store, page) = new_store(DEVICE);
  let storage = Refusing {
    inner: store.storage().clone(),
    fail: false,
    grace: 0,
  };
  let mut ed = Editor::new(Store::open(storage, DEVICE).unwrap());
  ed.open_page(page).unwrap();
  let selected = selected_ink(&mut ed);
  touch_drag(&mut ed, 1000);
  assert_eq!(ed.selection(), selected, "the drag keeps the selection");
  // a palm tap on empty page clears it (no undo step)
  ed.pointer_down(PointerKind::Touch, Sample::new(300.0, 300.0, 1100))
    .unwrap();
  ed.pointer_up().unwrap();
  assert!(ed.selection().is_empty());
  ed.store_mut().unwrap().storage_mut().fail = true;
  assert!(ed.retract_touch(500.0).is_err(), "the drag cannot be moved back");
  assert_eq!(ed.selection(), selected, "the tap is taken back all the same");
}

/// Every response: the stroke being drawn, the stored one and the reopened one have the same widths and colour.
#[test]
fn wet_committed_and_reopened_ink_are_equally_wide() {
  for response in oxnote_editor::Response::ALL {
    let mut settings = oxnote_editor::Settings::default();
    settings.pen.response = Some(response);
    settings.pen.color = oxnote_editor::Presets::of(InkTool::Pen).color("red").unwrap();
    settings.pen.width_mm = 1.0;
    let mut ed = editor();
    settings.apply(&mut ed);
    // corners, so that thinning keeps every sample
    let at = |i: u32| Sample::with_pressure(i as f32 * 5.0, (i % 2) as f32 * 9.0, i as f32 / 10.0, i * 4);
    ed.pointer_down(PointerKind::Pen, at(0)).unwrap();
    ed.pointer_move(&(1..=10).map(at).collect::<Vec<_>>()).unwrap();
    let wet = ed.wet().unwrap().clone();
    ed.pointer_up().unwrap();
    let widths = |s: &Stroke| {
      (0..s.points.len())
        .map(|i| s.width * s.points.factor_at(i))
        .collect::<Vec<_>>()
    };
    let page = ed.page().unwrap();
    let committed = strokes(&page)[0].clone();
    let drawn: Vec<f32> = wet.points.iter().map(|p| wet.style.width * p.factor()).collect();
    assert_eq!(drawn.len(), 11);
    assert_eq!(widths(&committed), drawn, "{response:?}");
    assert_eq!(committed.color, wet.style.color);
    assert_eq!(committed.color, settings.pen.color.color);

    let store = ed.into_store().unwrap().unwrap();
    let logs = store
      .storage()
      .files()
      .iter()
      .filter(|(path, _)| path.starts_with("log/"));
    let log: String = logs.map(|(_, data)| String::from_utf8(data.clone()).unwrap()).collect();
    assert!(log.contains("add_strokes"), "{log}");
    let stored = log.contains("width_factor");
    assert_eq!(
      stored,
      response != oxnote_editor::Response::Normal,
      "{response:?}: widths in the log"
    );
    let reopened = Store::open(store.storage().clone(), DEVICE).unwrap().notebook();
    let page = reopened.pages().next().unwrap();
    assert_eq!(strokes(page)[0], &committed, "{response:?}");
  }
}

#[test]
fn settings_change_only_later_strokes() {
  let mut ed = editor();
  let mut settings = oxnote_editor::Settings::default();
  draw(&mut ed, &[(0.0, 0.0), (10.0, 0.0)]);
  let before = strokes(&ed.page().unwrap())[0].clone();
  ed.pointer_down(PointerKind::Pen, Sample::with_pressure(0.0, 20.0, 0.3, 0))
    .unwrap();
  settings.pen.width_mm = 1.0;
  settings.pen.response = Some(oxnote_editor::Response::Off);
  settings.apply(&mut ed);
  ed.pointer_move(&[Sample::with_pressure(10.0, 20.0, 0.3, 4)]).unwrap();
  ed.pointer_up().unwrap();
  draw(&mut ed, &[(0.0, 40.0), (10.0, 40.0)]);
  let page = ed.page().unwrap();
  let all = strokes(&page);
  assert_eq!(all[0], &before);
  assert_eq!(
    all[1].width, before.width,
    "a stroke keeps the settings it started with"
  );
  assert_eq!(all[1].points.factor_at(1), oxnote_editor::Response::Normal.factor(0.3));
  assert_eq!(all[2].width, settings.style(InkTool::Pen).width);
}

// ---- hold to snap (M18-1)

/// Corners of a drawn shape as samples 5 pt and 8 ms apart, wobbling by half a point.
fn traced(corners: &[(f32, f32)], t0: u32) -> Vec<Sample> {
  let mut out: Vec<Sample> = Vec::new();
  for w in corners.windows(2) {
    let ((x0, y0), (x1, y1)) = (w[0], w[1]);
    let n = ((x1 - x0).hypot(y1 - y0) / 5.0).ceil() as usize;
    for i in usize::from(!out.is_empty())..=n {
      let (k, wobble) = (i as f32 / n as f32, (out.len() as f32 * 0.7).sin() * 0.5);
      let t = t0 + out.len() as u32 * 8;
      out.push(Sample::with_pressure(
        x0 + (x1 - x0) * k + wobble,
        y0 + (y1 - y0) * k - wobble,
        0.5,
        t,
      ));
    }
  }
  out
}

const SQUARE: [(f32, f32); 5] = [
  (100.0, 100.0),
  (250.0, 102.0),
  (249.0, 220.0),
  (101.0, 219.0),
  (100.0, 101.0),
];
const LINE: [(f32, f32); 2] = [(100.0, 300.0), (260.0, 306.0)];

/// Puts the pointer down and draws without lifting; returns the last sample.
fn trace<S: Storage>(ed: &mut Editor<S>, kind: PointerKind, corners: &[(f32, f32)], t0: u32) -> Sample {
  let samples = traced(corners, t0);
  ed.pointer_down(kind, samples[0]).unwrap();
  for s in &samples[1..] {
    ed.pointer_move(&[*s]).unwrap();
  }
  *samples.last().unwrap()
}

fn after(s: Sample, dx: f32, dy: f32, ms: u32) -> Sample {
  Sample {
    x: s.x + dx,
    y: s.y + dy,
    t_ms: s.t_ms + ms,
    ..s
  }
}

/// Draws, holds silently and lifts: a snapped stroke.
fn snap(ed: &mut Editor<MemoryStorage>, kind: PointerKind, corners: &[(f32, f32)], t0: u32) -> Sample {
  let last = trace(ed, kind, corners, t0);
  ed.pointer_rested(450).unwrap();
  assert!(ed.snapped(), "{kind:?}");
  ed.pointer_up().unwrap();
  last
}

fn only_stroke(ed: &Editor<MemoryStorage>) -> Stroke {
  let page = ed.page().unwrap();
  let all = strokes(&page);
  assert_eq!(all.len(), 1);
  all[0].clone()
}

#[test]
fn holding_still_previews_the_shape_and_lifting_keeps_it() {
  for kind in [PointerKind::Pen, PointerKind::Mouse, PointerKind::Touch] {
    let mut ed = editor();
    assert_eq!(ed.hold_due(), None, "no timer without a stroke");
    trace(&mut ed, kind, &SQUARE, 1000);
    let due = ed.hold_due().expect("a stroke may be held");
    assert!((400..=450).contains(&due), "{due}");
    ed.pointer_rested(due - 1).unwrap();
    assert!(!ed.snapped(), "too early");
    ed.pointer_rested(due).unwrap();
    assert!(ed.snapped());
    assert_eq!(ed.hold_due(), None, "nothing to wait for");
    let wet = ed.wet().unwrap().clone();
    assert_eq!(wet.points.len(), 5, "four sides");
    assert_eq!(wet.committed, 5);
    assert!(strokes(&ed.page().unwrap()).is_empty(), "a preview is not stored");
    ed.pointer_up().unwrap();
    assert!(ed.wet().is_none());
    let s = only_stroke(&ed);
    assert_eq!(s.points.len(), 5);
    assert_eq!(s.points.first(), s.points.last(), "closed");
    assert_eq!((s.width, s.fit_to_curve), (wet.style.width, false));
    assert!(s.points.iter().all(|p| p.pressure.is_none()), "constant width");
    assert_eq!(reopen(&ed), ed.notebook());
  }
}

#[test]
fn a_pen_that_reports_while_it_rests_snaps_from_its_samples() {
  let mut ed = editor();
  let last = trace(&mut ed, PointerKind::Pen, &LINE, 0);
  // jitter within the radius, a prediction outside it
  for i in 1..=43 {
    let jitter = if i % 2 == 0 { 0.8 } else { -0.8 };
    let away = Sample {
      predicted: true,
      ..after(last, 40.0, 0.0, i * 10)
    };
    ed.pointer_move(&[after(last, jitter, 0.0, i * 10), away]).unwrap();
    assert!(!ed.snapped(), "{} ms", i * 10);
  }
  ed.pointer_move(&[after(last, 0.0, 0.0, 460)]).unwrap();
  assert!(ed.snapped());
  let wet = ed.wet().unwrap();
  assert_eq!(wet.points.len(), 2);
  assert_eq!(wet.points[0].y, wet.points[1].y, "level");
}

#[test]
fn a_slow_pen_never_rests() {
  let mut ed = editor();
  let mut last = trace(&mut ed, PointerKind::Pen, &LINE, 0);
  for _ in 0..40 {
    // 3.75 pt are 5 px
    last = after(last, 3.75, 0.0, 200);
    ed.pointer_move(&[last]).unwrap();
    ed.pointer_rested(200).unwrap();
    assert!(!ed.snapped());
  }
}

#[test]
fn radius_and_leaving_are_screen_pixels() {
  for zoom in [0.5, 1.0, 4.0] {
    let px = 0.75 / zoom;
    let corners = LINE.map(|(x, y)| (x / zoom, y / zoom));
    let mut ed = editor();
    ed.set_zoom(zoom);
    let last = trace(&mut ed, PointerKind::Pen, &corners, 0);
    ed.pointer_move(&[after(last, 3.2 * px, 0.0, 300)]).unwrap();
    ed.pointer_rested(300).unwrap();
    assert!(!ed.snapped(), "zoom {zoom}: moved by 3.2 px, the rest starts again");
    ed.pointer_rested(450).unwrap();
    assert!(ed.snapped(), "zoom {zoom}");
    let held = after(last, 3.2 * px, 0.0, 800);
    ed.pointer_move(&[after(held, 0.0, 7.5 * px, 10)]).unwrap();
    assert!(ed.snapped(), "zoom {zoom}: 7.5 px");
    ed.pointer_move(&[after(held, 0.0, 8.5 * px, 20)]).unwrap();
    assert!(!ed.snapped(), "zoom {zoom}: 8.5 px");
  }
}

#[test]
fn moving_on_goes_back_to_all_the_ink() {
  let (mut ed, mut plain) = (editor(), editor());
  let last = trace(&mut ed, PointerKind::Pen, &LINE, 0);
  trace(&mut plain, PointerKind::Pen, &LINE, 0);
  ed.pointer_rested(450).unwrap();
  assert!(ed.snapped());
  // two samples during the preview, then on
  let on = [(1.0, 500), (4.0, 510), (12.0, 520), (30.0, 530)].map(|(d, ms)| after(last, d, d * 2.0, ms));
  for (i, s) in on.iter().enumerate() {
    ed.pointer_move(&[*s]).unwrap();
    plain.pointer_move(&[*s]).unwrap();
    assert_eq!(ed.snapped(), i < 1, "sample {i}");
  }
  assert_eq!(ed.wet(), plain.wet());
  ed.pointer_up().unwrap();
  plain.pointer_up().unwrap();
  assert_eq!(only_stroke(&ed).points, only_stroke(&plain).points);
  assert!(ed.undo().unwrap());
  assert!(!ed.can_undo(), "one step, like any stroke");

  // resting again after moving on snaps again
  let last = trace(&mut ed, PointerKind::Pen, &LINE, 5000);
  ed.pointer_rested(450).unwrap();
  ed.pointer_move(&[after(last, 40.0, 1.5, 600)]).unwrap();
  assert!(!ed.snapped());
  assert_eq!(ed.hold_due(), Some(450));
  ed.pointer_rested(450).unwrap();
  assert!(ed.snapped());
}

#[test]
fn ink_that_is_no_shape_is_tried_once_per_rest() {
  let mut ed = editor();
  // shading: fits nothing
  let zigzag: Vec<(f32, f32)> = (0..24)
    .map(|i| (100.0 + i as f32 * 2.0, if i % 2 == 0 { 100.0 } else { 140.0 }))
    .collect();
  let last = trace(&mut ed, PointerKind::Pen, &zigzag, 0);
  let raw = ed.wet().unwrap().clone();
  ed.pointer_rested(450).unwrap();
  assert!(!ed.snapped());
  assert_eq!(ed.wet(), Some(&raw), "nothing changes");
  assert_eq!(ed.hold_due(), None, "no second try at the same place");
  ed.pointer_move(&[after(last, 1.0, 0.0, 2000)]).unwrap();
  assert_eq!(ed.hold_due(), None);
  ed.pointer_move(&[after(last, 6.0, 0.0, 2010)]).unwrap();
  assert_eq!(ed.hold_due(), Some(450), "left the radius");
  ed.pointer_up().unwrap();
  assert_eq!(strokes(&ed.page().unwrap()).len(), 1);
}

#[test]
fn a_rest_the_user_never_saw_a_preview_of_stays_ink() {
  let mut ed = editor();
  let last = trace(&mut ed, PointerKind::Pen, &LINE, 0);
  ed.pointer_up_at(last.t_ms + 900).unwrap();
  assert!(only_stroke(&ed).points.len() > 2);
}

#[test]
fn timestamps_that_run_backwards_are_no_rest() {
  let mut ed = editor();
  let last = trace(&mut ed, PointerKind::Pen, &LINE, 1000);
  ed.pointer_move(&[Sample {
    t_ms: last.t_ms - 500,
    ..last
  }])
  .unwrap();
  assert!(!ed.snapped());
  // and a clock that wraps goes on
  let mut ed = editor();
  let last = trace(&mut ed, PointerKind::Pen, &LINE, u32::MAX - 400);
  ed.pointer_move(&[Sample {
    t_ms: last.t_ms.wrapping_add(460),
    ..last
  }])
  .unwrap();
  assert!(ed.snapped());
}

/// What `corners` leave behind when lifted without a rest, for comparison.
fn plain_ink(corners: &[(f32, f32)], t0: u32, more: &[Sample]) -> Stroke {
  let mut ed = editor();
  trace(&mut ed, PointerKind::Pen, corners, t0);
  for s in more {
    ed.pointer_move(&[*s]).unwrap();
  }
  ed.pointer_up().unwrap();
  only_stroke(&ed)
}

/// The app stalled and its timer took the silence for a rest: the lift's own time says there was none.
#[test]
fn a_lift_right_after_the_last_sample_stores_the_ink_after_a_stall() {
  // the second clock wraps between the last sample and the lift
  let wraps = u32::MAX - traced(&LINE, 0).last().unwrap().t_ms - 4;
  for t0 in [1000, wraps] {
    for (more, lift) in [(None, 16), (Some(8), 16), (None, 0), (None, -3), (None, 400)] {
      let what = format!("from {t0}, sample {more:?}, lift {lift}");
      let mut ed = editor();
      let last = trace(&mut ed, PointerKind::Pen, &LINE, t0);
      ed.pointer_rested(500).unwrap();
      assert!(ed.snapped(), "{what}");
      let more: Vec<Sample> = (more.iter())
        .map(|ms| Sample {
          x: last.x + 3.0,
          t_ms: last.t_ms.wrapping_add(*ms),
          ..last
        })
        .collect();
      for s in &more {
        ed.pointer_move(&[*s]).unwrap();
      }
      ed.pointer_up_at(last.t_ms.wrapping_add_signed(lift)).unwrap();
      assert_eq!(only_stroke(&ed).points, plain_ink(&LINE, t0, &more).points, "{what}");
      assert!(ed.undo().unwrap());
      assert!(!ed.can_undo(), "{what}: one step, like any stroke");
    }
  }
}

#[test]
fn a_sample_from_during_a_stall_gives_the_ink_back_and_the_hold_goes_on() {
  let (mut ed, mut plain) = (editor(), editor());
  let last = trace(&mut ed, PointerKind::Pen, &LINE, 1000);
  trace(&mut plain, PointerKind::Pen, &LINE, 1000);
  let due = ed.hold_due().unwrap();
  ed.pointer_rested(700).unwrap();
  assert!(ed.snapped());
  // within the radius, so only its time tells
  let next = after(last, 1.0, 0.0, 100);
  ed.pointer_move(&[next]).unwrap();
  plain.pointer_move(&[next]).unwrap();
  assert!(!ed.snapped());
  assert_eq!(ed.wet(), plain.wet(), "all the ink");
  assert_eq!(
    ed.hold_due(),
    Some(due - 100),
    "it may still be resting since the last sample"
  );
  ed.pointer_rested(due - 100).unwrap();
  assert!(ed.snapped());
  ed.pointer_up_at(next.t_ms + due - 100).unwrap();
  assert_eq!(only_stroke(&ed).points.len(), 2, "this time it did rest");

  // the samples of the stall come at once and show a rest of their own
  let mut ed = editor();
  let last = trace(&mut ed, PointerKind::Pen, &LINE, 1000);
  ed.pointer_rested(700).unwrap();
  let batch: Vec<Sample> = (1..=60).map(|i| after(last, 0.5, 0.0, i * 8)).collect();
  ed.pointer_move(&batch).unwrap();
  assert!(ed.snapped());
  ed.pointer_up_at(last.t_ms + 490).unwrap();
  assert_eq!(only_stroke(&ed).points.len(), 2);
}

#[test]
fn a_real_rest_keeps_its_shape_whatever_comes_next() {
  let wraps = u32::MAX - traced(&LINE, 0).last().unwrap().t_ms - 200;
  for t0 in [1000, wraps] {
    // silence, then the lift as the first event
    let mut ed = editor();
    let last = trace(&mut ed, PointerKind::Pen, &LINE, t0);
    let due = ed.hold_due().unwrap();
    ed.pointer_rested(due).unwrap();
    ed.pointer_up_at(last.t_ms.wrapping_add(due)).unwrap();
    assert_eq!(only_stroke(&ed).points.len(), 2, "from {t0}");

    // the pen trembles first; later samples cannot take the rest back, even with a clock that went wrong
    let mut ed = editor();
    let last = trace(&mut ed, PointerKind::Pen, &LINE, t0);
    ed.pointer_rested(500).unwrap();
    for ms in [510, 518, 12] {
      let t_ms = last.t_ms.wrapping_add(ms);
      ed.pointer_move(&[Sample { t_ms, ..last }]).unwrap();
      assert!(ed.snapped(), "from {t0}, {ms} ms");
    }
    ed.pointer_up_at(last.t_ms.wrapping_add(20)).unwrap();
    assert_eq!(only_stroke(&ed).points.len(), 2, "from {t0}");
  }
  // a lift without a time, or on a clock that jumped, says nothing against the rest
  for lift in [None, Some(0)] {
    let mut ed = editor();
    trace(&mut ed, PointerKind::Pen, &LINE, 5000);
    ed.pointer_rested(500).unwrap();
    match lift {
      Some(t) => ed.pointer_up_at(t),
      None => ed.pointer_up(),
    }
    .unwrap();
    assert_eq!(only_stroke(&ed).points.len(), 2, "{lift:?}");
  }
}

#[test]
fn a_refusal_during_a_stall_does_not_use_up_the_rest() {
  let mut ed = editor();
  let zigzag: Vec<(f32, f32)> = (0..24)
    .map(|i| (100.0 + i as f32 * 2.0, if i % 2 == 0 { 100.0 } else { 140.0 }))
    .collect();
  let last = trace(&mut ed, PointerKind::Pen, &zigzag, 0);
  ed.pointer_rested(500).unwrap();
  assert_eq!(ed.hold_due(), None);
  ed.pointer_move(&[after(last, 0.5, 0.0, 8)]).unwrap();
  assert!(ed.hold_due().is_some());
}

#[test]
fn undo_goes_back_to_the_drawn_stroke_first() {
  let (mut ed, mut plain) = (editor(), editor());
  trace(&mut plain, PointerKind::Pen, &SQUARE, 0);
  plain.pointer_up().unwrap();
  let drawn = only_stroke(&plain).points;
  snap(&mut ed, PointerKind::Pen, &SQUARE, 0);
  let shape = only_stroke(&ed);
  ed.take_delta();
  for round in 0..2 {
    assert!(ed.undo().unwrap());
    let raw = only_stroke(&ed);
    assert_eq!(raw.points, drawn, "round {round}");
    assert_eq!(raw.id, shape.id);
    assert_eq!(reopen(&ed), ed.notebook());
    let delta = ed.take_delta();
    assert_eq!((delta.removed_strokes.len(), delta.added_strokes.len()), (1, 1));
    assert!(ed.undo().unwrap());
    assert!(strokes(&ed.page().unwrap()).is_empty());
    assert!(ed.redo().unwrap());
    assert_eq!(only_stroke(&ed).points, drawn);
    assert!(ed.redo().unwrap());
    assert_eq!(only_stroke(&ed), shape);
    assert!(!ed.can_redo());
    assert_eq!(reopen(&ed), ed.notebook());
    ed.take_delta();
  }
}

// ---- commands while a pointer is down (M18-7)

fn heights(ed: &Editor<MemoryStorage>) -> Vec<f32> {
  let page = ed.page().unwrap();
  strokes(&page).iter().map(|s| s.points.first().unwrap().y).collect()
}

/// Three strokes, then a fourth one at y 40 that goes on.
fn drawing(kind: PointerKind) -> Editor<MemoryStorage> {
  let mut ed = editor();
  for y in [10.0, 20.0, 30.0] {
    draw(&mut ed, &[(0.0, y), (50.0, y)]);
  }
  ed.take_delta();
  ed.pointer_down(kind, Sample::new(0.0, 40.0, 1000)).unwrap();
  ed.pointer_move(&[Sample::new(20.0, 40.0, 1010)]).unwrap();
  ed
}

fn lift_at_50(ed: &mut Editor<MemoryStorage>) {
  assert_eq!(ed.wet().unwrap().committed, 2, "the stroke goes on");
  ed.pointer_move(&[Sample::new(50.0, 40.0, 1020)]).unwrap();
  ed.pointer_up_at(1030).unwrap();
}

#[test]
fn undo_during_a_stroke_takes_back_the_steps_before_it() {
  for kind in [PointerKind::Pen, PointerKind::Mouse, PointerKind::Touch] {
    let mut ed = drawing(kind);
    assert!(ed.undo().unwrap());
    assert_eq!(heights(&ed), [10.0, 20.0], "{kind:?}: not the stroke under the pointer");
    assert_eq!(ed.take_delta().removed_strokes.len(), 1);
    lift_at_50(&mut ed);
    assert_eq!(heights(&ed), [10.0, 20.0, 40.0]);
    let page = ed.page().unwrap();
    assert_eq!(strokes(&page)[2].points.last().unwrap().x, 50.0, "with all its ink");
    assert!(!ed.can_redo(), "as after any stroke");
    assert_eq!(reopen(&ed), ed.notebook());
    // the newest step
    assert!(ed.undo().unwrap());
    assert_eq!(heights(&ed), [10.0, 20.0]);
    assert!(ed.redo().unwrap());
    assert_eq!(heights(&ed), [10.0, 20.0, 40.0]);
  }
}

#[test]
fn redo_during_a_stroke_goes_below_it() {
  let mut ed = drawing(PointerKind::Pen);
  assert_eq!(ed.undo_many(2).unwrap().steps, 2);
  assert!(ed.redo().unwrap());
  assert_eq!(heights(&ed), [10.0, 20.0]);
  lift_at_50(&mut ed);
  assert_eq!(heights(&ed), [10.0, 20.0, 40.0]);
  assert!(!ed.can_redo());
}

#[test]
fn a_held_undo_leaves_the_stroke_alone() {
  let mut ed = drawing(PointerKind::Pen);
  // down to the empty page and on, also past the ink layer the stroke would have gone into
  for i in 0..6 {
    ed.undo().unwrap();
    ed.pointer_move(&[Sample::new(21.0 + i as f32, 40.0, 1011 + i)])
      .unwrap();
  }
  assert!(heights(&ed).is_empty() && !ed.can_undo());
  assert_eq!(ed.wet().unwrap().committed, 8);
  ed.pointer_up().unwrap();
  assert_eq!(heights(&ed), [40.0]);
  assert_eq!(reopen(&ed), ed.notebook());
  assert!(ed.undo().unwrap() && !ed.can_undo());
  assert!(heights(&ed).is_empty());
}

#[test]
fn undo_while_the_preview_shows_keeps_the_shape() {
  let mut ed = editor();
  draw(&mut ed, &[(0.0, 10.0), (50.0, 10.0)]);
  trace(&mut ed, PointerKind::Pen, &LINE, 0);
  ed.pointer_rested(450).unwrap();
  let shape = ed.wet().unwrap().points.clone();
  assert!(ed.undo().unwrap());
  assert!(ed.snapped() && ed.wet().unwrap().points == shape);
  ed.pointer_up().unwrap();
  assert_eq!(only_stroke(&ed).points.len(), 2);
  // back to the ink as drawn, then to nothing
  assert!(ed.undo().unwrap());
  assert!(only_stroke(&ed).points.len() > 2);
  assert!(ed.undo().unwrap() && !ed.can_undo());
}

#[test]
fn a_palm_stroke_with_an_undo_in_it_goes_without_a_trace() {
  let mut ed = drawing(PointerKind::Touch);
  assert!(ed.undo().unwrap());
  ed.palm_cancel().unwrap();
  assert!(ed.wet().is_none());
  assert!(ed.redo().unwrap(), "it cleared no history");
  assert_eq!(heights(&ed), [10.0, 20.0, 30.0]);
}

#[test]
fn undo_during_an_erase_gives_back_what_it_erased() {
  for kind in [PointerKind::Pen, PointerKind::Touch] {
    let mut ed = editor();
    for y in [10.0, 20.0, 30.0] {
      draw(&mut ed, &[(0.0, y), (50.0, y)]);
    }
    ed.set_tool(Tool::Eraser).unwrap();
    ed.pointer_down(kind, Sample::new(25.0, 30.0, 0)).unwrap();
    ed.pointer_move(&[Sample::new(25.0, 20.0, 5)]).unwrap();
    assert_eq!(heights(&ed), [10.0]);
    assert!(ed.undo().unwrap());
    assert_eq!(heights(&ed), [10.0, 20.0, 30.0]);
    assert!(!ed.erasing(), "nothing more goes before the next touch");
    ed.pointer_move(&[Sample::new(25.0, 10.0, 10)]).unwrap();
    ed.pointer_up_at(20).unwrap();
    assert_eq!(heights(&ed), [10.0, 20.0, 30.0]);
    assert!(ed.redo().unwrap(), "{kind:?}: one step, which can be done again");
    assert_eq!(heights(&ed), [10.0]);
  }
}

#[test]
fn the_undo_key_takes_back_an_erase_in_progress_without_older_steps() {
  let mut ed = editor();
  draw(&mut ed, &[(0.0, 10.0), (50.0, 10.0)]);
  // nothing to undo any more, as in a notebook just opened
  let mut ed = Editor::new(ed.into_store().unwrap().unwrap());
  let page = *ed.meta().pages.keys().next().unwrap();
  ed.open_page(page).unwrap();
  let mut keys = oxnote_editor::CommandQueue::new();
  assert!(!keys.push_undo_for(false, &ed), "no frame is needed");
  ed.set_tool(Tool::Eraser).unwrap();
  ed.pointer_down(PointerKind::Pen, Sample::new(25.0, 10.0, 0)).unwrap();
  assert!(heights(&ed).is_empty());
  assert!(keys.push_undo_for(false, &ed));
}

#[test]
fn a_held_undo_key_stops_at_the_lift() {
  let mut ed = drawing(PointerKind::Pen);
  let mut keys = oxnote_editor::CommandQueue::new();
  for repeat in [false, true] {
    assert!(keys.push_undo_for(repeat, &ed), "goes on while the pen is down");
    keys.clear();
    ed.undo().unwrap();
  }
  assert_eq!(heights(&ed), [10.0]);
  lift_at_50(&mut ed);
  for _ in 0..3 {
    assert!(!keys.push_undo_for(true, &ed) && !keys.push_redo_for(true, &ed));
  }
  assert!(keys.is_empty(), "no frame, no work");
  // a new press, and what it repeats
  for repeat in [false, true] {
    assert!(keys.push_undo_for(repeat, &ed));
  }
  // as does a stroke that ends without its lift
  let mut ed = drawing(PointerKind::Pen);
  keys.clear();
  assert!(keys.push_undo_for(false, &ed));
  keys.clear();
  ed.pointer_down(PointerKind::Pen, Sample::new(0.0, 60.0, 2000)).unwrap();
  assert!(!keys.push_undo_for(true, &ed));
}

#[test]
fn undo_during_a_lasso_leaves_the_path_alone() {
  let mut ed = editor();
  for y in [10.0, 20.0, 30.0] {
    draw(&mut ed, &[(0.0, y), (50.0, y)]);
  }
  ed.set_tool(Tool::Lasso).unwrap();
  let path = rect_lasso(-10.0, 0.0, 70.0, 40.0);
  ed.pointer_down(PointerKind::Pen, Sample::new(path[0].0, path[0].1, 0))
    .unwrap();
  ed.pointer_move(&[Sample::new(path[1].0, path[1].1, 1)]).unwrap();
  assert!(ed.undo().unwrap());
  assert_eq!(ed.lasso_path().map(<[Point]>::len), Some(2));
  for (i, p) in path.iter().enumerate().skip(2) {
    ed.pointer_move(&[Sample::new(p.0, p.1, i as u32)]).unwrap();
  }
  ed.pointer_up().unwrap();
  assert_eq!(ed.selection().len(), 2, "what is there at the lift");
}

#[test]
fn undo_during_a_drag_leaves_the_selection_where_it_was() {
  let mut ed = editor();
  draw(&mut ed, &[(0.0, 10.0), (50.0, 10.0)]);
  draw(&mut ed, &[(0.0, 20.0), (50.0, 20.0)]);
  ed.set_tool(Tool::Lasso).unwrap();
  gesture(&mut ed, PointerKind::Pen, &rect_lasso(-10.0, 0.0, 70.0, 15.0));
  ed.pointer_down(PointerKind::Pen, Sample::new(25.0, 10.0, 0)).unwrap();
  ed.pointer_move(&[Sample::new(25.0, 90.0, 5)]).unwrap();
  assert!(ed.drag_offset().is_some());
  assert!(ed.undo().unwrap());
  assert_eq!(ed.drag_offset(), None);
  ed.pointer_move(&[Sample::new(25.0, 95.0, 10)]).unwrap();
  ed.pointer_up().unwrap();
  assert_eq!(heights(&ed), [10.0]);
  assert_eq!(ed.selection().len(), 1);
}

#[test]
fn a_stroke_in_progress_is_stored_on_its_page_when_another_opens() {
  let (mut store, first) = new_store(DEVICE);
  let second = PageId::new();
  let section = store.meta().pages[&first].section;
  let page = Op::CreatePage {
    id: second,
    section,
    pos: "a1".into(),
    title: "Q".into(),
    level: 0,
    created_ms: None,
    modified_ms: None,
    author: None,
    background: None,
  };
  store.apply(vec![page], 0).unwrap();
  let mut ed = Editor::new(store);
  ed.open_page(first).unwrap();
  ed.pointer_down(PointerKind::Pen, Sample::new(0.0, 40.0, 0)).unwrap();
  ed.pointer_move(&[Sample::new(50.0, 40.0, 5)]).unwrap();
  assert!(ed.open_page(PageId::new()).is_err());
  assert!(ed.wet().is_some(), "no page to go to");
  ed.open_page(second).unwrap();
  assert!(ed.wet().is_none());
  // the pen is still down
  ed.pointer_move(&[Sample::new(90.0, 40.0, 10)]).unwrap();
  ed.pointer_up().unwrap();
  assert!(heights(&ed).is_empty());
  ed.open_page(first).unwrap();
  assert_eq!(heights(&ed), [40.0]);
}

#[test]
fn a_stroke_whose_lift_got_lost_stays() {
  let mut ed = drawing(PointerKind::Pen);
  ed.pointer_down(PointerKind::Pen, Sample::new(0.0, 60.0, 2000)).unwrap();
  ed.pointer_up().unwrap();
  assert_eq!(heights(&ed), [10.0, 20.0, 30.0, 40.0, 60.0]);
}

#[test]
fn other_commands_leave_the_stroke_alone() {
  let mut ed = drawing(PointerKind::Pen);
  ed.set_tool(Tool::Eraser).unwrap();
  ed.set_tool(Tool::Text).unwrap();
  ed.set_tool(Tool::Lasso).unwrap();
  let page = ed.page().unwrap();
  let (block, id) = (page.blocks[0].id, strokes(&page)[0].id);
  ed.select(vec![Item::Stroke(block, id)]);
  ed.delete_selection().unwrap();
  // another device erases one
  let mut other = Store::open(ed.store().unwrap().storage().clone(), Uuid::from_u128(2)).unwrap();
  let gone = Op::RemoveStrokes {
    block,
    ids: vec![strokes(&page)[1].id],
  };
  other.apply(vec![gone], 5).unwrap();
  sync(&other, &mut ed);
  assert_eq!(heights(&ed), [30.0]);
  lift_at_50(&mut ed);
  assert_eq!(heights(&ed), [30.0, 40.0]);
}

#[test]
fn a_finger_that_goes_on_to_zoom_leaves_no_empty_text_box() {
  let mut ed = editor();
  ed.text_click(Point::new(10.0, 10.0)).unwrap();
  ed.palm_cancel().unwrap();
  assert!(ed.text_caret().is_none());
  ed.text_click(Point::new(10.0, 10.0)).unwrap();
  ed.text_insert("a").unwrap();
  ed.palm_cancel().unwrap();
  assert!(ed.text_caret().is_some(), "a box with text stays open");
}

#[test]
fn a_snapped_palm_stroke_goes_with_its_drawn_one() {
  let mut ed = ink_and_redo();
  let before = normalized(&ed.page().unwrap());
  let last = snap(&mut ed, PointerKind::Touch, &LINE, 1000);
  // and a plain one after it
  timed(
    &mut ed,
    PointerKind::Touch,
    last.t_ms + 500,
    &[(10.0, 200.0), (20.0, 201.0)],
  );
  ed.take_delta();
  assert!(ed.retract_touch(f64::from(last.t_ms)).unwrap());
  assert_eq!(normalized(&ed.page().unwrap()), before);
  assert_eq!(ed.take_delta().added_strokes, vec![], "nothing for the canvas to draw");
  assert!(ed.redo().unwrap(), "the redo history is back");
  assert!(ed.undo().unwrap() && ed.undo().unwrap());
  assert!(!ed.can_undo(), "no step of the palm is left");

  // in progress when the pen comes
  let mut ed = ink_and_redo();
  trace(&mut ed, PointerKind::Touch, &LINE, 1000);
  ed.pointer_rested(450).unwrap();
  assert!(ed.snapped());
  ed.palm_cancel().unwrap();
  assert!(ed.wet().is_none());
  assert_eq!(strokes(&ed.page().unwrap()).len(), 1);
}

#[test]
fn a_snapped_palm_stroke_already_gone_is_not_drawn_again_when_an_older_one_stays() {
  // the older stroke cannot be removed; then the drawn ink of the snapped one cannot
  for (grace, stay) in [(2, 1), (1, 2)] {
    let (store, page) = new_store(DEVICE);
    let storage = Refusing {
      inner: store.storage().clone(),
      fail: false,
      grace,
    };
    let mut ed = Editor::new(Store::open(storage, DEVICE).unwrap());
    ed.open_page(page).unwrap();
    ed.pointer_down(PointerKind::Touch, Sample::new(10.0, 10.0, 100))
      .unwrap();
    ed.pointer_move(&[Sample::new(40.0, 10.0, 110)]).unwrap();
    ed.pointer_up().unwrap();
    trace(&mut ed, PointerKind::Touch, &LINE, 1000);
    ed.pointer_rested(450).unwrap();
    assert!(ed.snapped());
    ed.pointer_up().unwrap();
    ed.take_delta();
    ed.store_mut().unwrap().storage_mut().fail = true;
    assert!(ed.retract_touch(50.0).is_err());
    let page = ed.page().unwrap();
    let left = strokes(&page);
    assert_eq!(left.len(), stay);
    let added = ed.take_delta().added_strokes;
    assert_eq!(added.len(), stay - 1, "grace {grace}");
    assert!(added.iter().all(|(_, _, s)| left.iter().any(|l| l.id == s.id)));
  }
}

#[test]
fn a_snapped_finger_stroke_before_the_cut_off_stays() {
  let mut ed = editor();
  let last = snap(&mut ed, PointerKind::Touch, &LINE, 1000);
  assert!(!ed.retract_touch(f64::from(last.t_ms + 1)).unwrap());
  assert_eq!(only_stroke(&ed).points.len(), 2);
}

#[test]
fn a_highlighter_snaps_to_one_straight_line_only() {
  let mut ed = editor();
  ed.set_tool(Tool::Highlighter).unwrap();
  trace(&mut ed, PointerKind::Pen, &SQUARE, 0);
  ed.pointer_rested(450).unwrap();
  assert!(!ed.snapped(), "no box");
  ed.pointer_cancel().unwrap();
  snap(&mut ed, PointerKind::Pen, &LINE, 0);
  let s = only_stroke(&ed);
  assert_eq!((s.tool, s.points.len()), (InkTool::Highlighter, 2));
  assert_eq!(s.width, ed.style(InkTool::Highlighter).width);
}

#[test]
fn only_writing_tools_snap() {
  for (tool, kind) in [
    (Tool::Eraser, PointerKind::Pen),
    (Tool::Lasso, PointerKind::Pen),
    (Tool::Text, PointerKind::Mouse),
    (Tool::Pen, PointerKind::Eraser),
  ] {
    let mut ed = editor();
    ed.set_tool(tool).unwrap();
    trace(&mut ed, kind, &LINE, 0);
    assert_eq!(ed.hold_due(), None, "{tool:?}");
    ed.pointer_rested(1000).unwrap();
    assert!(!ed.snapped() && ed.wet().is_none(), "{tool:?}");
  }
  let mut ed = editor();
  ed.set_tool(Tool::Pencil).unwrap();
  snap(&mut ed, PointerKind::Pen, &LINE, 0);
  assert_eq!(only_stroke(&ed).tool, InkTool::Pencil);
}

#[test]
fn another_device_never_has_the_drawn_stroke_beside_its_shape() {
  let mut ed = editor();
  draw(&mut ed, &[(10.0, 10.0), (40.0, 10.0)]);
  let page = ed.page_id().unwrap();
  let storage = ed.store().unwrap().storage().clone();
  let mut other = Editor::new(Store::open(storage, Uuid::from_u128(2)).unwrap());
  other.open_page(page).unwrap();
  let same = |ed: &Editor<MemoryStorage>, other: &mut Editor<MemoryStorage>, n: usize| {
    sync(ed.store().unwrap(), other);
    let (a, b) = (ed.page().unwrap(), other.page().unwrap());
    assert_eq!(strokes(&a), strokes(&b));
    assert_eq!(strokes(&b).len(), n);
  };
  snap(&mut ed, PointerKind::Pen, &SQUARE, 0);
  same(&ed, &mut other, 2);
  for undo in [true, true, false, false] {
    assert!(if undo { ed.undo() } else { ed.redo() }.unwrap());
    let n = if ed.can_undo() && strokes(&ed.page().unwrap()).len() == 2 {
      2
    } else {
      1
    };
    same(&ed, &mut other, n);
  }

  // the other device moves the shape while this one undoes the snap: one stroke, the same on both
  let page = other.page().unwrap();
  let layer = page.blocks[0].id;
  let shape = strokes(&page)[1].id;
  other.select(vec![Item::Stroke(layer, shape)]);
  other.move_selection(50.0, 0.0).unwrap();
  ed.undo().unwrap();
  sync(other.store().unwrap(), &mut ed);
  same(&ed, &mut other, 2);
}

#[test]
fn hover_tip_is_what_the_pointer_would_do() {
  use oxnote_core::Color;
  use oxnote_editor::{InkStyle, Response, Tip};
  let mut e = editor();
  let ink = |style: InkStyle, width: f32| {
    Some(Tip::Ink {
      tool: style.tool,
      color: style.color,
      width,
    })
  };
  let pen = InkStyle {
    response: Response::Strong,
    color: Color::rgb(1, 2, 3),
    width: 2.0,
    ..InkStyle::pen()
  };
  e.set_style(pen);
  // half pressure for the pen, the mouse has none and draws the nominal width
  let strong = ink(pen, 2.0 * Response::Strong.factor(0.5));
  assert_eq!(e.hover_tip(PointerKind::Pen, Some(Tool::Pen)), strong);
  assert_eq!(e.hover_tip(PointerKind::Mouse, Some(Tool::Pen)), ink(pen, 2.0));
  let marker = InkStyle::highlighter();
  e.set_tool(Tool::Highlighter).unwrap();
  for kind in [PointerKind::Pen, PointerKind::Mouse] {
    assert_eq!(e.hover_tip(kind, Some(Tool::Highlighter)), ink(marker, marker.width));
    assert_eq!(e.hover_tip(kind, Some(Tool::Lasso)), Some(Tip::Lasso));
    assert_eq!(e.hover_tip(kind, Some(Tool::Eraser)), Some(Tip::Eraser { radius: 4.0 }));
    assert_eq!(e.hover_tip(kind, Some(Tool::Text)), None);
  }
  // with the hand the mouse pans and the pen writes with the editor's tool
  assert_eq!(e.hover_tip(PointerKind::Mouse, None), None);
  assert_eq!(e.hover_tip(PointerKind::Pen, None), ink(marker, marker.width));
  assert_eq!(
    e.hover_tip(PointerKind::Eraser, Some(Tool::Pen)),
    Some(Tip::Eraser { radius: 4.0 })
  );
  assert_eq!(e.hover_tip(PointerKind::Touch, Some(Tool::Pen)), None);

  let mut read_only = Editor::read_only(&e.notebook());
  read_only.open_page(e.page_id().unwrap()).unwrap();
  assert_eq!(read_only.hover_tip(PointerKind::Pen, Some(Tool::Pen)), None);
  assert_eq!(
    read_only.hover_tip(PointerKind::Pen, Some(Tool::Lasso)),
    Some(Tip::Lasso)
  );
}

/// Ink over a picture inserted after the first stroke goes above that picture, not into the layer it hides; ink
/// elsewhere stays in the layer.
#[test]
fn ink_over_a_later_picture_goes_above_it() {
  for tool in [Tool::Highlighter, Tool::Pen] {
    let mut ed = editor();
    ed.set_tool(tool).unwrap();
    draw(&mut ed, &[(10.0, 10.0), (50.0, 10.0)]);
    let png = b"\x89PNG\r\n\x1a\n0123456789";
    let picture = ed
      .insert_image(png, (400, 400), Point::new(100.0, 100.0), 300.0, None)
      .unwrap();
    ed.set_tool(tool).unwrap();
    let order = |ed: &Editor<MemoryStorage>| -> Vec<Option<usize>> {
      let page = ed.page().unwrap();
      let count = |b: &Block| match &b.content {
        BlockContent::Ink(ink) => Some(ink.strokes.len()),
        _ => None,
      };
      page.blocks.iter().map(count).collect()
    };
    // beside the picture
    draw(&mut ed, &[(10.0, 20.0), (50.0, 20.0)]);
    assert_eq!(order(&ed), [Some(2), None]);
    // from outside over its edge
    draw(&mut ed, &[(50.0, 150.0), (200.0, 150.0)]);
    assert_eq!(order(&ed), [Some(2), None, Some(1)]);
    draw(&mut ed, &[(10.0, 30.0), (50.0, 30.0)]);
    draw(&mut ed, &[(150.0, 160.0), (200.0, 160.0)]);
    assert_eq!(order(&ed), [Some(2), None, Some(3)], "one layer from then on");
    assert_eq!(ed.page().unwrap().blocks[1].id, picture);
    for _ in 0..3 {
      assert!(ed.undo().unwrap());
    }
    assert_eq!(order(&ed)[..2], [Some(2), None]);
    assert_eq!(reopen(&ed), ed.notebook());
  }
}

/// What counts is the ink on the page, not the pen's path: also the width of the stroke and the shape it snapped to.
#[test]
fn ink_reaching_a_later_picture_with_its_width_goes_above_it() {
  let mut ed = editor();
  ed.set_tool(Tool::Highlighter).unwrap();
  draw(&mut ed, &[(10.0, 10.0), (50.0, 10.0)]);
  let png = b"\x89PNG\r\n\x1a\n0123456789";
  ed.insert_image(png, (400, 400), Point::new(100.0, 100.0), 300.0, None)
    .unwrap();
  ed.set_tool(Tool::Highlighter).unwrap();
  let inks = |ed: &Editor<MemoryStorage>| {
    let blocks = ed.page().unwrap().blocks;
    blocks
      .iter()
      .filter(|b| matches!(b.content, BlockContent::Ink(_)))
      .count()
  };
  // half of the highlighter's 11.3 pt is 5.7
  draw(&mut ed, &[(150.0, 93.0), (300.0, 93.0)]);
  assert_eq!(inks(&ed), 1, "7 pt above the picture");
  draw(&mut ed, &[(150.0, 97.0), (300.0, 97.0)]);
  assert_eq!(inks(&ed), 2, "3 pt above the picture");
}

/// Pictures inside a text box count too, by the box.
#[test]
fn ink_on_a_later_text_box_with_a_picture_goes_above_it() {
  for with_picture in [false, true] {
    let mut ed = editor();
    draw(&mut ed, &[(10.0, 10.0), (50.0, 10.0)]);
    let page = ed.page_id().unwrap();
    let mut items = vec![TextItem::Paragraph(Default::default())];
    if with_picture {
      items.push(TextItem::Image(oxnote_core::ImageContent::default()));
    }
    let mut block = Block::new(
      Point::new(100.0, 100.0),
      BlockContent::Text(oxnote_core::TextContent { items }),
    );
    block.size = Some(oxnote_core::Size::new(200.0, 100.0));
    let id = block.id;
    let pos = "a5".to_string();
    let op = Op::CreateBlock { page, pos, block };
    ed.store_mut().unwrap().apply(vec![op], 0).unwrap();
    ed.open_page(page).unwrap();
    ed.set_block_bounds(HashMap::from([(id, Rect::new(100.0, 100.0, 200.0, 100.0))]));
    draw(&mut ed, &[(150.0, 150.0), (200.0, 150.0)]);
    assert_eq!(ed.page().unwrap().blocks.len(), if with_picture { 3 } else { 2 });
  }
}

/// Runs that an import left apart are one after the first key. Taking that key back leaves nothing to write, and what
/// the other device types is not to be lost over it, whichever device is the later one.
#[test]
fn a_key_that_is_taken_back_does_not_replace_an_imported_text() {
  for first_types in [false, true] {
    let (mut a, mut b, block) = two_devices_with_a_box();
    let id = BlockId::new();
    let mut imported = a.block(block).unwrap().clone();
    (imported.id, imported.position) = (id, Point::new(30.0, 400.0));
    let BlockContent::Text(text) = &mut imported.content else {
      panic!()
    };
    let TextItem::Paragraph(p) = &mut text.items[0] else {
      panic!()
    };
    p.runs = ["sha", "red"].map(TextRun::plain).into();
    let mut store = Store::open(a.store().unwrap().storage().clone(), Uuid::from_u128(0xcccc)).unwrap();
    let import = Op::CreateBlock {
      page: a.page_id().unwrap(),
      pos: "z".into(),
      block: imported,
    };
    store.apply(vec![import], 2000).unwrap();
    for (ed, types) in [(&mut a, first_types), (&mut b, !first_types)] {
      sync(&store, ed);
      ed.text_click(Point::new(35.0, 405.0)).unwrap();
      assert_eq!(ed.text_caret().unwrap().block, id);
      ed.text_move(Motion::End, false).unwrap();
      ed.text_insert(" typed").unwrap();
      if !types {
        for _ in 0..6 {
          ed.text_backspace().unwrap();
        }
      }
      ed.text_blur().unwrap();
    }
    sync(a.store().unwrap(), &mut b);
    sync(b.store().unwrap(), &mut a);
    assert_eq!(
      block_text(&a, id),
      "shared typed",
      "the first device types: {first_types}"
    );
    assert_eq!(
      block_text(&b, id),
      "shared typed",
      "the first device types: {first_types}"
    );
  }
}

/// Undo leaves a text alone that is not what the step left, ids included. The first update from another device must not
/// give the paragraphs other ids than the open box has.
#[test]
fn undo_takes_back_all_typing_in_an_imported_text_that_repeats_an_id() {
  let (mut a, mut b, block) = two_devices_with_a_box();
  let id = BlockId::new();
  let mut imported = a.block(block).unwrap().clone();
  (imported.id, imported.position) = (id, Point::new(30.0, 400.0));
  let BlockContent::Text(text) = &mut imported.content else {
    panic!()
  };
  text.items.push(text.items[0].clone());
  let import = Op::CreateBlock {
    page: a.page_id().unwrap(),
    pos: "z".into(),
    block: imported,
  };
  let mut store = Store::open(a.store().unwrap().storage().clone(), Uuid::from_u128(0xcccc)).unwrap();
  store.apply(vec![import], 2000).unwrap();
  for ed in [&mut a, &mut b] {
    sync(&store, ed);
    ed.text_click(Point::new(35.0, 405.0)).unwrap();
    assert_eq!(ed.text_caret().unwrap().block, id);
  }
  a.text_set_caret(TextPos::new(0, usize::MAX), false).unwrap();
  a.text_insert("A").unwrap();
  a.tick(5000).unwrap();
  b.text_set_caret(TextPos::new(1, usize::MAX), false).unwrap();
  b.text_insert("B").unwrap();
  b.text_blur().unwrap();
  sync(b.store().unwrap(), &mut a);
  a.text_insert("C").unwrap();
  a.text_blur().unwrap();
  let mut texts = vec![block_text(&a, id)];
  for _ in 0..2 {
    a.undo().unwrap();
    texts.push(block_text(&a, id));
  }
  assert_eq!(texts, ["sharedAC\nsharedB", "sharedA\nsharedB", "shared\nsharedB"]);
}

#[test]
fn an_unreadable_own_log_at_lift_keeps_the_stroke() {
  let (store, page) = new_store(DEVICE);
  let storage = Away {
    inner: store.into_storage(),
    away: None,
  };
  let mut ed = Editor::new(Store::open(storage, DEVICE).unwrap());
  ed.open_page(page).unwrap();
  ed.set_tool(Tool::Pen).unwrap();
  ed.pointer_down(PointerKind::Pen, Sample::new(30., 30., 0)).unwrap();
  ed.store_mut().unwrap().storage_mut().away = Some(format!("log/{DEVICE}/"));
  ed.refresh().unwrap();
  assert!(ed.pointer_up().is_err());
  ed.store_mut().unwrap().storage_mut().away = None;
  ed.refresh().unwrap();
  assert_eq!(strokes(&ed.page().unwrap()).len(), 1);
}
