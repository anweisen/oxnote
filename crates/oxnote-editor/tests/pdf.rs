//! PDF documents in the editing session: insert, annotation layers, replace with a newer version, delete page
//! ranges, undo/redo, and reopen through the store.

use oxnote_core::{
  Anchor, Block, BlockContent, BlockId, DocumentId, NotebookId, Page, PageId, PdfPageRef, Point, SectionId, Size,
};
use oxnote_editor::{Editor, EditorError, Item, PDF_PAGE_GAP, PdfInsert, PointerKind, Sample, Tool};
use oxnote_pdf::testpdf;
use oxnote_store::{MemoryStorage, Op, Storage, Store};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

const DEVICE: Uuid = Uuid::from_u128(1);
const STEP: f32 = 842.0 + PDF_PAGE_GAP;

fn editor() -> Editor<MemoryStorage> {
  let mut store = Store::create(MemoryStorage::new(), NotebookId(Uuid::from_u128(0xb00c)), DEVICE).unwrap();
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
  let mut ed = Editor::new(store);
  ed.open_page(p).unwrap();
  ed
}

fn draw(ed: &mut Editor<MemoryStorage>, pts: &[(f32, f32)]) {
  let s = |i: usize| Sample::with_pressure(pts[i].0, pts[i].1, 0.5, i as u32 * 4);
  ed.pointer_down(PointerKind::Pen, s(0)).unwrap();
  let rest: Vec<Sample> = (1..pts.len()).map(s).collect();
  ed.pointer_move(&rest).unwrap();
  ed.pointer_up().unwrap();
}

fn reopen_equal<C: Storage>(ed: &Editor<MemoryStorage, C>) {
  let store = ed.store().unwrap();
  assert_eq!(
    Store::open(store.storage().clone(), DEVICE).unwrap().notebook(),
    ed.notebook()
  );
}

fn insert_v1(ed: &mut Editor<MemoryStorage>) -> DocumentId {
  let opts = PdfInsert {
    file_name: Some("analysis.pdf".into()),
    ..Default::default()
  };
  ed.insert_pdf(&testpdf::lecture_v1(), Point::new(20.0, 30.0), opts)
    .unwrap()
    .document
}

/// Visible PDF page blocks of the open page: (source index, y, text starts with).
fn pdf_pages(ed: &Editor<MemoryStorage>) -> Vec<(u32, f32, String)> {
  let nb = ed.notebook();
  let mut out: Vec<(u32, f32, String)> = ed
    .page()
    .unwrap()
    .blocks
    .iter()
    .filter_map(|b| match &b.content {
      BlockContent::PdfPage(p) => {
        let (_, src) = nb.resolve_pdf_page(p.page)?;
        let first = p.text.as_deref().unwrap_or("").lines().next().unwrap_or("").to_string();
        Some((src, b.position.y, first))
      }
      _ => None,
    })
    .collect();
  out.sort_by(|a, b| a.1.total_cmp(&b.1));
  out
}

fn block_of(page: &Page, src: u32, ed: &Editor<MemoryStorage>) -> Block {
  let nb = ed.notebook();
  page
    .blocks
    .iter()
    .find(|b| matches!(&b.content, BlockContent::PdfPage(p) if nb.resolve_pdf_page(p.page).map(|r| r.1) == Some(src)))
    .unwrap()
    .clone()
}

fn annotations(page: &Page, r: PdfPageRef) -> usize {
  page
    .blocks
    .iter()
    .filter(|b| b.anchor == Some(Anchor::PdfPage { page: r }))
    .map(|b| match &b.content {
      BlockContent::Ink(i) => i.strokes.len(),
      _ => 1,
    })
    .sum()
}

fn page_ref(b: &Block) -> PdfPageRef {
  match &b.content {
    BlockContent::PdfPage(p) => p.page,
    _ => panic!("not a pdf page"),
  }
}

#[test]
fn insert_stacks_pages_with_text() {
  let mut ed = editor();
  let doc = insert_v1(&mut ed);
  let pages = pdf_pages(&ed);
  assert_eq!(pages.len(), 12);
  for (k, (src, y, _)) in pages.iter().enumerate() {
    assert_eq!(*src, k as u32);
    assert_eq!(*y, 30.0 + k as f32 * STEP);
  }
  assert_eq!(pages[0].2, "Analysis I");
  assert_eq!(pages[3].2, "Section 3");
  let nb = ed.notebook();
  let d = nb.document(doc).unwrap();
  assert_eq!(d.title.as_deref(), Some("analysis"));
  assert_eq!(d.pages[0].size, Some(Size::new(595.0, 842.0)));
  assert_eq!(nb.asset(d.asset).unwrap().media_type, "application/pdf");
  reopen_equal(&ed);

  assert!(ed.undo().unwrap());
  assert!(pdf_pages(&ed).is_empty());
  assert!(ed.redo().unwrap());
  assert_eq!(pdf_pages(&ed).len(), 12);
  reopen_equal(&ed);
}

#[test]
fn insert_a_page_range() {
  let mut ed = editor();
  let opts = PdfInsert {
    pages: Some(3..5),
    ..Default::default()
  };
  ed.insert_pdf(&testpdf::lecture_v1(), Point::ZERO, opts).unwrap();
  let pages = pdf_pages(&ed);
  assert_eq!(pages.iter().map(|p| p.0).collect::<Vec<_>>(), vec![3, 4]);
}

#[test]
fn strokes_on_a_pdf_page_go_into_its_annotation_layer() {
  let mut ed = editor();
  insert_v1(&mut ed);
  let y = 30.0 + 2.0 * STEP + 100.0;
  draw(&mut ed, &[(100.0, y), (150.0, y + 10.0), (200.0, y)]);
  draw(&mut ed, &[(100.0, y + 50.0), (200.0, y + 50.0)]);
  draw(&mut ed, &[(700.0, 10.0), (750.0, 20.0)]);
  let page = ed.page().unwrap();
  let b2 = block_of(&page, 2, &ed);
  assert_eq!(annotations(&page, page_ref(&b2)), 2);
  let layer = page
    .blocks
    .iter()
    .find(|b| b.anchor == Some(Anchor::PdfPage { page: page_ref(&b2) }))
    .unwrap();
  let BlockContent::Ink(ink) = &layer.content else {
    panic!()
  };
  // relative to the PDF page's top left
  assert_eq!(
    (ink.strokes[0].points.xy()[0][0], ink.strokes[0].points.xy()[0][1]),
    (80.0, 100.0)
  );
  let loose = page
    .blocks
    .iter()
    .filter(|b| b.anchor.is_none() && matches!(b.content, BlockContent::Ink(_)));
  assert_eq!(loose.count(), 1, "the stroke beside the pages stays in the page layer");
  reopen_equal(&ed);
}

#[test]
fn replace_keeps_annotations_hides_removed_and_inserts_new() {
  let mut ed = editor();
  let doc = insert_v1(&mut ed);
  for src in [4u32, 5, 8, 9] {
    let y = 30.0 + src as f32 * STEP + 200.0;
    draw(&mut ed, &[(100.0, y), (300.0, y + 5.0)]);
  }
  let before = ed.page().unwrap();
  let refs: Vec<PdfPageRef> = [4, 5, 8, 9]
    .iter()
    .map(|s| page_ref(&block_of(&before, *s, &ed)))
    .collect();

  let plan = ed.replace_pdf_plan(doc, testpdf::lecture_v2()).unwrap();
  assert_eq!(plan.plan.counts(), (10, 1, 2, 1));
  ed.apply_replace(&plan, true).unwrap();

  let pages = pdf_pages(&ed);
  let srcs: Vec<u32> = pages.iter().map(|p| p.0).collect();
  assert_eq!(srcs, (0..13).collect::<Vec<_>>());
  for (k, (_, y, _)) in pages.iter().enumerate() {
    assert_eq!(*y, 30.0 + k as f32 * STEP, "page {k} reflowed");
  }
  assert_eq!(pages[4].2, "Section 3b", "inserted pages get their text");
  assert_eq!(pages[5].2, "Section 4");
  let page = ed.page().unwrap();
  let nb = ed.notebook();
  // annotations moved with their pages, the removed page's are hidden with it
  assert_eq!(annotations(&page, refs[0]), 1);
  assert_eq!(nb.resolve_pdf_page(refs[0]).unwrap().1, 5);
  assert_eq!(nb.resolve_pdf_page(refs[1]).unwrap().1, 6);
  assert_eq!(annotations(&page, refs[2]), 0);
  assert!(nb.is_pdf_page_removed(refs[2]));
  assert_eq!(annotations(&page, refs[3]), 1);
  assert_eq!(nb.resolve_pdf_page(refs[3]).unwrap().1, 9);
  let changed = block_of(&page, 6, &ed);
  let BlockContent::PdfPage(c) = &changed.content else {
    panic!()
  };
  assert!(c.text.as_deref().unwrap().starts_with("Section 5\n"));
  reopen_equal(&ed);

  // the whole replace is one undo step
  assert!(ed.undo().unwrap());
  assert_eq!(ed.page().unwrap(), before);
  assert_eq!(pdf_pages(&ed).len(), 12);
  assert!(ed.redo().unwrap());
  assert_eq!(pdf_pages(&ed).len(), 13);
  reopen_equal(&ed);
}

#[test]
fn replace_without_new_pages_and_stale_plans() {
  let mut ed = editor();
  let doc = insert_v1(&mut ed);
  let plan = ed.replace_pdf_plan(doc, testpdf::lecture_v2()).unwrap();
  ed.delete_pdf_pages(doc, 0..1).unwrap();
  assert!(matches!(ed.apply_replace(&plan, true), Err(EditorError::StalePlan)));
  let plan = ed.replace_pdf_plan(doc, testpdf::lecture_v2()).unwrap();
  ed.apply_replace(&plan, false).unwrap();
  // page 0 stays deleted, page 8 removed, no inserted pages
  let srcs: Vec<u32> = pdf_pages(&ed).iter().map(|p| p.0).collect();
  assert_eq!(srcs, vec![1, 2, 3, 5, 6, 7, 8, 9, 10, 11]);
  assert_eq!(pdf_pages(&ed)[0].1, 30.0, "the column closes the gaps");
  reopen_equal(&ed);
}

#[test]
fn delete_ranges_hide_pages_and_close_the_gap() {
  let mut ed = editor();
  let doc = insert_v1(&mut ed);
  let y = 30.0 + 3.0 * STEP + 50.0;
  draw(&mut ed, &[(100.0, y), (200.0, y)]);
  let before = ed.page().unwrap();
  ed.delete_pdf_pages(doc, 2..5).unwrap();
  let pages = pdf_pages(&ed);
  assert_eq!(
    pages.iter().map(|p| p.0).collect::<Vec<_>>(),
    vec![0, 1, 5, 6, 7, 8, 9, 10, 11]
  );
  for (k, (_, y, _)) in pages.iter().enumerate() {
    assert_eq!(*y, 30.0 + k as f32 * STEP);
  }
  let page = ed.page().unwrap();
  assert!(
    page.blocks.iter().all(|b| !matches!(&b.content, BlockContent::Ink(_))),
    "annotation hidden"
  );
  // erasing where the hidden annotation was finds nothing
  ed.set_tool(Tool::Eraser).unwrap();
  draw(&mut ed, &[(150.0, y - 5.0), (150.0, y + 5.0)]);
  ed.set_tool(Tool::Pen).unwrap();
  assert!(!ed.notebook().documents[0].removed.is_empty());
  ed.delete_pdf_pages(doc, 2..5).unwrap();
  reopen_equal(&ed);
  assert!(ed.undo().unwrap());
  assert_eq!(ed.page().unwrap(), before);
  reopen_equal(&ed);

  // delete_pdf_pages mid-drag cancels the active drag
  let page = ed.page().unwrap();
  let b0 = block_of(&page, 0, &ed).id;
  ed.set_tool(Tool::Lasso).unwrap();
  ed.select(vec![oxnote_editor::Item::Block(b0)]);
  ed.pointer_down(PointerKind::Mouse, Sample::new(50.0, 50.0, 0)).unwrap();
  ed.pointer_move(&[Sample::new(70.0, 60.0, 10)]).unwrap();
  assert!(ed.drag_offset().is_some());
  ed.delete_pdf_pages(doc, 0..1).unwrap();
  assert_eq!(ed.drag_offset(), None, "delete_pdf_pages cancels drag");
}

#[test]
fn loose_ink_on_a_page_is_adopted_before_reflow() {
  let mut ed = editor();
  // ink drawn before the PDF existed lies in the page layer
  let y = 30.0 + STEP + 300.0;
  draw(&mut ed, &[(100.0, y), (200.0, y + 20.0)]);
  let doc = insert_v1(&mut ed);
  ed.delete_pdf_pages(doc, 0..1).unwrap();
  let page = ed.page().unwrap();
  let b1 = block_of(&page, 1, &ed);
  assert_eq!(b1.position.y, 30.0);
  assert_eq!(
    annotations(&page, page_ref(&b1)),
    1,
    "adopted into page 1's layer and moved with it"
  );
  let loose: usize = page
    .blocks
    .iter()
    .filter(|b| b.anchor.is_none())
    .map(|b| match &b.content {
      BlockContent::Ink(i) => i.strokes.len(),
      _ => 0,
    })
    .sum();
  assert_eq!(loose, 0);
  reopen_equal(&ed);
}

#[test]
fn errors() {
  let mut ed = editor();
  assert!(matches!(
    ed.insert_pdf(b"not a pdf", Point::ZERO, PdfInsert::default()),
    Err(EditorError::Pdf(_))
  ));
  assert!(matches!(
    ed.delete_pdf_pages(DocumentId::new(), 0..1),
    Err(EditorError::NoSuchDocument(_))
  ));
  let nb = ed.notebook();
  let mut ro = Editor::read_only(&nb);
  ro.open_page(nb.sections()[0].1.pages[0].id).unwrap();
  assert!(matches!(
    ro.insert_pdf(&testpdf::shapes(), Point::ZERO, PdfInsert::default()),
    Err(EditorError::ReadOnly)
  ));
}

fn one_page_pdf(title: &str) -> Vec<u8> {
  let content = testpdf::text_lines("F1", &[title.to_string()], 72.0, 770.0, 24.0);
  testpdf::build(&[testpdf::TestPage::a4(content)])
}

/// Every stroke whose first point was written at one of `written` is rendered there (canvas anchor resolution, before
/// and after reopening the store) and hit there (tap selection).
fn ink_where_written(ed: &mut Editor<MemoryStorage>, written: &[(f32, f32)]) {
  let rendered = |page: &Page| -> Vec<(f32, f32)> {
    let origins = oxnote_canvas::resolve_origins(page);
    page
      .blocks
      .iter()
      .filter_map(|b| match &b.content {
        BlockContent::Ink(ink) => Some((origins[&b.id], ink)),
        _ => None,
      })
      .flat_map(|(o, ink)| {
        ink
          .strokes
          .iter()
          .map(move |s| (s.points.xy()[0][0] + o.x, s.points.xy()[0][1] + o.y))
      })
      .collect()
  };
  let id = ed.page_id().unwrap();
  let reopened = Store::open(ed.store().unwrap().storage().clone(), DEVICE)
    .unwrap()
    .notebook();
  let reopened = reopened.pages().find(|p| p.id == id).unwrap().clone();
  for (what, page) in [("after commit", ed.page().unwrap()), ("after reopen", reopened)] {
    let at = rendered(&page);
    for w in written {
      assert!(
        at.iter().any(|p| (p.0 - w.0).abs() < 0.01 && (p.1 - w.1).abs() < 0.01),
        "{what}: stroke written at {w:?} is rendered at one of {at:?}"
      );
    }
  }
  for w in written {
    ed.tap_select(Point::new(w.0, w.1)).unwrap();
    assert!(
      matches!(ed.selection(), [Item::Stroke(..)]),
      "the stroke written at {w:?} is hit there"
    );
  }
}

/// The open page's blocks in drawing order: `None` for PDF pages, pictures and the like, the number of strokes for ink.
fn order(ed: &Editor<MemoryStorage>) -> Vec<Option<usize>> {
  let count = |b: &Block| match &b.content {
    BlockContent::Ink(ink) => Some(ink.strokes.len()),
    _ => None,
  };
  ed.page().unwrap().blocks.iter().map(count).collect()
}

/// A 300 x 300 pt picture on top of the page.
fn picture(ed: &mut Editor<MemoryStorage>, x: f32, y: f32) -> BlockId {
  let png = b"\x89PNG\r\n\x1a\n0123456789";
  let id = ed.insert_image(png, (400, 400), Point::new(x, y), 300.0, None).unwrap();
  ed.clear_selection();
  id
}

#[test]
fn ink_on_a_picture_over_an_annotated_pdf_page_goes_above_it() {
  for tool in [Tool::Pen, Tool::Highlighter] {
    let mut ed = editor();
    ed.insert_pdf(&one_page_pdf("Page"), Point::new(20.0, 30.0), PdfInsert::default())
      .unwrap();
    ed.set_tool(tool).unwrap();
    let mut written = vec![pen_line(&mut ed, 100.0, 100.0)];
    picture(&mut ed, 150.0, 200.0);
    ed.set_tool(tool).unwrap();
    written.push(pen_line(&mut ed, 60.0, 120.0));
    assert_eq!(order(&ed), [None, Some(2), None], "beside the picture");
    written.push(pen_line(&mut ed, 200.0, 300.0));
    assert_eq!(order(&ed), [None, Some(2), None, Some(1)], "on the picture");
    written.push(pen_line(&mut ed, 200.0, 350.0));
    written.push(pen_line(&mut ed, 60.0, 140.0));
    let want = [None, Some(2), None, Some(3)];
    assert_eq!(order(&ed), want, "one layer from then on");
    let page = ed.page().unwrap();
    let r = page_ref(&page.blocks[0]);
    assert_eq!(annotations(&page, r), 5, "both layers belong to the PDF page");
    ink_where_written(&mut ed, &written);
    for _ in 0..3 {
      assert!(ed.undo().unwrap());
    }
    assert_eq!(order(&ed)[..3], [None, Some(2), None]);
    for _ in 0..3 {
      assert!(ed.redo().unwrap());
    }
    assert_eq!(order(&ed), want);
    ink_where_written(&mut ed, &written);
    reopen_equal(&ed);
  }
}

/// The picture is there first: one layer above it serves the whole PDF page.
#[test]
fn ink_on_a_picture_older_than_the_annotations_needs_one_layer() {
  let mut ed = editor();
  ed.insert_pdf(&one_page_pdf("Page"), Point::new(20.0, 30.0), PdfInsert::default())
    .unwrap();
  picture(&mut ed, 150.0, 200.0);
  ed.set_tool(Tool::Pen).unwrap();
  let written = [pen_line(&mut ed, 200.0, 300.0), pen_line(&mut ed, 60.0, 100.0)];
  assert_eq!(order(&ed), [None, None, Some(2)]);
  ink_where_written(&mut ed, &written);
}

#[test]
fn two_layers_on_a_pdf_page_follow_replace_and_delete() {
  let mut ed = editor();
  let doc = insert_v1(&mut ed);
  let y = 30.0 + 5.0 * STEP;
  draw(&mut ed, &[(60.0, y + 100.0), (100.0, y + 100.0)]);
  picture(&mut ed, 150.0, y + 200.0);
  ed.set_tool(Tool::Pen).unwrap();
  draw(&mut ed, &[(200.0, y + 300.0), (240.0, y + 300.0)]);
  let before = ed.page().unwrap();
  let r = page_ref(&block_of(&before, 5, &ed));
  // loose ink over the picture, as an import or a drag leaves it
  let mut store = ed.into_store().unwrap().unwrap();
  let page = before.id;
  let top = store
    .block(before.blocks.last().unwrap().id)
    .unwrap()
    .unwrap()
    .pos
    .clone();
  let mut loose = before.blocks.last().unwrap().clone();
  loose.id = BlockId::new();
  loose.anchor = None;
  loose.position = Point::new(20.0, y + 20.0);
  if let BlockContent::Ink(ink) = &mut loose.content {
    ink.strokes[0].id = oxnote_core::StrokeId::new();
  }
  let pos = oxnote_store::key_between(Some(&top), None).unwrap();
  let block = loose;
  store.apply(vec![Op::CreateBlock { page, pos, block }], 0).unwrap();
  let mut ed = Editor::new(store);
  ed.open_page(page).unwrap();

  let plan = ed.replace_pdf_plan(doc, testpdf::lecture_v2()).unwrap();
  ed.apply_replace(&plan, true).unwrap();
  let at = 30.0 + 6.0 * STEP;
  ink_where_written(&mut ed, &[(60.0, at + 100.0), (200.0, at + 300.0), (200.0, at + 320.0)]);
  let after = ed.page().unwrap();
  let strokes: Vec<_> = (after.blocks.iter())
    .filter(|b| b.anchor == Some(Anchor::PdfPage { page: r }))
    .map(|b| match &b.content {
      BlockContent::Ink(ink) => Some(ink.strokes.len()),
      _ => None,
    })
    .collect();
  assert_eq!(
    strokes,
    [Some(1), None, Some(2)],
    "the picture stays between the layers"
  );
  reopen_equal(&ed);

  ed.delete_pdf_pages(doc, 6..7).unwrap();
  let shown = ed.page().unwrap();
  assert!(
    shown.blocks.iter().all(|b| b.anchor.is_none()),
    "both layers are hidden"
  );
  reopen_equal(&ed);
  ed.undo().unwrap();
  assert_eq!(ed.page().unwrap(), after);

  let printout = block_of(&after, 6, &ed).id;
  ed.select(vec![Item::Block(printout)]);
  ed.delete_selection().unwrap();
  assert!(ed.page().unwrap().blocks.iter().all(|b| b.anchor.is_none()));
  ed.undo().unwrap();
  ink_where_written(&mut ed, &[(60.0, at + 100.0), (200.0, at + 300.0), (200.0, at + 320.0)]);
}

/// Loose ink that only a lower layer could take, with a picture between: it gets a layer above the picture.
#[test]
fn loose_ink_over_a_picture_is_adopted_above_it() {
  let mut ed = editor();
  let doc = insert_v1(&mut ed);
  let y = 30.0 + STEP;
  draw(&mut ed, &[(60.0, y + 100.0), (100.0, y + 100.0)]);
  picture(&mut ed, 150.0, y + 200.0);
  ed.set_tool(Tool::Pen).unwrap();
  // drawn beside the PDF, dragged onto the picture
  draw(&mut ed, &[(900.0, y + 300.0), (940.0, y + 300.0)]);
  let ink = ed.page().unwrap().blocks.last().unwrap().id;
  ed.select(vec![Item::Block(ink)]);
  ed.move_selection(-700.0, 0.0).unwrap();
  ed.delete_pdf_pages(doc, 0..1).unwrap();
  let page = ed.page().unwrap();
  let strokes = |b: &Block| matches!(&b.content, BlockContent::Ink(i) if !i.strokes.is_empty());
  let picture = page
    .blocks
    .iter()
    .position(|b| matches!(b.content, BlockContent::Image(_)));
  let inked: Vec<usize> = (0..page.blocks.len()).filter(|i| strokes(&page.blocks[*i])).collect();
  assert_eq!(inked.len(), 2);
  assert!(Some(inked[1]) > picture, "{inked:?}, picture {picture:?}");
  assert_eq!(
    annotations(&page, page_ref(&block_of(&page, 1, &ed))),
    3,
    "two strokes and the picture"
  );
  ink_where_written(&mut ed, &[(60.0, 130.0), (200.0, 330.0)]);
}

/// Ink hidden under a picture or under the PDF page itself stays hidden when it is adopted, and moves with the page (M18-5).
#[test]
fn hidden_ink_stays_hidden_when_it_is_adopted() {
  for replace in [false, true] {
    for with_layer in [false, true] {
      let mut ed = editor();
      let y = 30.0 + STEP;
      // below the PDF that comes later, on its second page
      draw(&mut ed, &[(60.0, y + 600.0), (100.0, y + 600.0)]);
      let doc = insert_v1(&mut ed);
      // on the PDF page, two of them below the picture that comes on top and one beside it
      let mut rows = Block::new(Point::ZERO, BlockContent::Ink(Default::default()));
      if let BlockContent::Ink(ink) = &mut rows.content {
        let mut other = editor();
        for dy in [230.0, 240.0, 60.0] {
          draw(&mut other, &[(170.0, y + dy), (210.0, y + dy)]);
        }
        let BlockContent::Ink(drawn) = other.page().unwrap().blocks.remove(0).content else {
          panic!()
        };
        *ink = drawn;
      }
      let (page, top) = (ed.page_id().unwrap(), ed.page().unwrap().blocks.last().unwrap().id);
      let store = ed.store_mut().unwrap();
      let top = store.block(top).unwrap().unwrap().pos.clone();
      let pos = oxnote_store::key_between(Some(&top), None).unwrap();
      store
        .apply(vec![Op::CreateBlock { page, pos, block: rows }], 0)
        .unwrap();
      ed.open_page(page).unwrap();
      picture(&mut ed, 150.0, y + 200.0);
      ed.set_tool(Tool::Pen).unwrap();
      if with_layer {
        draw(&mut ed, &[(170.0, y + 260.0), (210.0, y + 260.0)]);
      }
      let before = ed.page().unwrap();
      if replace {
        let plan = ed.replace_pdf_plan(doc, testpdf::lecture_v2()).unwrap();
        ed.apply_replace(&plan, true).unwrap();
      } else {
        ed.delete_pdf_pages(doc, 0..1).unwrap();
      }
      let page = ed.page().unwrap();
      let what = format!("replace: {replace}, with a layer: {with_layer}");
      let on = page_ref(&block_of(&page, 1, &ed));
      let at = |f: &dyn Fn(&Block) -> bool| page.blocks.iter().position(f).unwrap();
      let printout = at(&|b| matches!(&b.content, BlockContent::PdfPage(p) if p.page == on));
      let picture = at(&|b| matches!(b.content, BlockContent::Image(_)));
      let inks = page.blocks.iter().enumerate().filter_map(|(i, b)| match &b.content {
        BlockContent::Ink(ink) if !ink.strokes.is_empty() => Some((i, b.anchor, ink.strokes.len())),
        _ => None,
      });
      let inks: Vec<_> = inks.collect();
      let anchor = Some(Anchor::PdfPage { page: on });
      let count = |from: usize, to: usize| -> usize {
        let there = inks.iter().filter(|(i, a, _)| *a == anchor && (from..to).contains(i));
        there.map(|(.., n)| n).sum()
      };
      assert_eq!(count(0, printout), 1, "below the page, {what}: {inks:?}");
      let shown = if with_layer { 2 } else { 1 };
      let total: usize = inks.iter().map(|i| i.2).sum();
      assert_eq!(total, 3 + shown, "{what}: {inks:?}");
      // the one beside the picture may be on either side of it
      let below = count(printout, picture);
      assert!((2..=3).contains(&below), "below the picture, {what}: {inks:?}");
      assert_eq!(below + count(picture, usize::MAX), 2 + shown, "{what}: {inks:?}");
      reopen_equal(&ed);
      let inked = |mut p: Page| {
        p.blocks
          .retain(|b| !matches!(&b.content, BlockContent::Ink(ink) if ink.strokes.is_empty()));
        p
      };
      ed.undo().unwrap();
      assert_eq!(inked(ed.page().unwrap()), inked(before.clone()), "{what}");
      ed.redo().unwrap();
      assert_eq!(ed.page().unwrap().blocks.len(), page.blocks.len(), "{what}");
      // the layers that undo leaves are used again
      for _ in 0..5 {
        ed.undo().unwrap();
        ed.delete_pdf_pages(doc, 0..1).unwrap();
        assert!(ed.page().unwrap().blocks.len() <= page.blocks.len() + 1, "{what}");
      }

      reopen_equal(&ed);
    }
  }
}

/// A PDF page inserted after the ink hides it like a picture, also for a stroke that starts beside it.
#[test]
fn ink_onto_a_later_pdf_page_goes_above_it() {
  let mut ed = editor();
  draw(&mut ed, &[(10.0, 10.0), (50.0, 10.0)]);
  ed.insert_pdf(&one_page_pdf("Page"), Point::new(100.0, 30.0), PdfInsert::default())
    .unwrap();
  draw(&mut ed, &[(60.0, 300.0), (200.0, 300.0)]);
  assert_eq!(order(&ed), [Some(1), None, Some(1)]);
  draw(&mut ed, &[(10.0, 20.0), (50.0, 20.0)]);
  assert_eq!(order(&ed), [Some(1), None, Some(2)]);
  reopen_equal(&ed);
}

/// Draws a line from (`x`, `y`); the shells draw the new stroke at the origin the delta hands them, which must be
/// where it was written.
fn pen_line(ed: &mut Editor<MemoryStorage>, x: f32, y: f32) -> (f32, f32) {
  ed.take_delta();
  draw(ed, &[(x, y), (x + 40.0, y + 8.0), (x + 80.0, y)]);
  let delta = ed.take_delta();
  let [(_, origin, stroke)] = delta.added_strokes.as_slice() else {
    panic!("one stroke added: {:?}", delta.added_strokes)
  };
  let p = stroke.points.first().unwrap();
  assert_eq!(
    (p.x + origin.x, p.y + origin.y),
    (x, y),
    "the delta places the new stroke where it was written"
  );
  (x, y)
}

#[test]
fn ink_on_the_right_of_two_side_by_side_pdfs_stays_where_written() {
  let mut ed = editor();
  ed.insert_pdf(&one_page_pdf("Left"), Point::new(20.0, 30.0), PdfInsert::default())
    .unwrap();
  ed.insert_pdf(&one_page_pdf("Right"), Point::new(700.0, 30.0), PdfInsert::default())
    .unwrap();
  let written = [
    pen_line(&mut ed, 800.0, 200.0),
    pen_line(&mut ed, 800.0, 300.0),
    pen_line(&mut ed, 100.0, 400.0),
  ];
  ink_where_written(&mut ed, &written);
}

fn two_printouts(mut ed: Editor<MemoryStorage>) -> Editor<MemoryStorage> {
  let left = ed
    .insert_pdf(&one_page_pdf("Same"), Point::new(20.0, 30.0), PdfInsert::default())
    .unwrap()
    .blocks[0];
  // a second placement of the same PDF page, as the importer makes for two printouts of one file
  let page = ed.page_id().unwrap();
  let placed = ed.store().unwrap().block(left).unwrap().unwrap();
  let mut right = Block::new(Point::new(700.0, 30.0), placed.block.content.clone());
  right.size = placed.block.size;
  let pos = oxnote_store::key_between(Some(&placed.pos), None).unwrap();
  let mut store = ed.into_store().unwrap().unwrap();
  store
    .apply(
      vec![Op::CreateBlock {
        page,
        pos,
        block: right,
      }],
      0,
    )
    .unwrap();
  let mut ed = Editor::new(store);
  ed.open_page(page).unwrap();
  ed
}

#[test]
fn shared_pdf_adopts_loose_ink_on_both_printouts() {
  let mut ed = editor();
  let loose = [pen_line(&mut ed, 100.0, 100.0), pen_line(&mut ed, 800.0, 100.0)];
  let mut ed = two_printouts(ed);
  let page = ed.page().unwrap();
  let doc = page_ref(&block_of(&page, 0, &ed)).document;
  ed.delete_pdf_pages(doc, 0..1).unwrap();
  let no_ink = |ed: &Editor<MemoryStorage>| {
    assert!(
      !ed
        .page()
        .unwrap()
        .blocks
        .iter()
        .any(|b| matches!(&b.content, BlockContent::Ink(i) if !i.strokes.is_empty()))
    );
  };
  no_ink(&ed);
  ed.undo().unwrap();
  ink_where_written(&mut ed, &loose);
  ed.redo().unwrap();
  no_ink(&ed);
  reopen_equal(&ed);
}

#[test]
fn shared_pdf_replace_adopts_once_into_each_existing_layer() {
  let mut ed = editor();
  let loose = [pen_line(&mut ed, 100.0, 100.0), pen_line(&mut ed, 800.0, 100.0)];
  let mut ed = two_printouts(ed);
  // above the printouts: ink below them stays below
  let page = ed.page().unwrap();
  let (ink, top) = (page.blocks[0].id, page.blocks.last().unwrap().id);
  let store = ed.store_mut().unwrap();
  let top = store.block(top).unwrap().unwrap().pos.clone();
  let up = Op::UpdateBlock {
    id: ink,
    position: None,
    size: None,
    anchor: None,
    pos: Some(oxnote_store::key_between(Some(&top), None).unwrap()),
    content: None,
  };
  store.apply(vec![up], 0).unwrap();
  ed.open_page(page.id).unwrap();
  let left = pen_line(&mut ed, 100.0, 200.0);
  let right = pen_line(&mut ed, 800.0, 200.0);
  let layer = ed
    .page()
    .unwrap()
    .blocks
    .iter()
    .find(|b| matches!(b.anchor, Some(Anchor::Block { .. })))
    .unwrap()
    .id;
  ed.select(vec![Item::Block(layer)]);
  ed.move_selection(10.0, 0.0).unwrap();
  let right = (right.0 + 10.0, right.1);
  let doc = page_ref(&block_of(&ed.page().unwrap(), 0, &ed)).document;
  let plan = ed.replace_pdf_plan(doc, one_page_pdf("Same")).unwrap();
  ed.apply_replace(&plan, false).unwrap();
  let check = |ed: &mut Editor<MemoryStorage>| {
    let page = ed.page().unwrap();
    let counts: Vec<_> = page
      .blocks
      .iter()
      .filter_map(|b| match &b.content {
        BlockContent::Ink(ink) => Some(ink.strokes.len()),
        _ => None,
      })
      .collect();
    assert_eq!(counts, [0, 2, 2]);
    ink_where_written(ed, &[loose[0], loose[1], left, right]);
  };
  check(&mut ed);
  ed.undo().unwrap();
  ink_where_written(&mut ed, &[loose[0], loose[1], left, right]);
  ed.redo().unwrap();
  check(&mut ed);
}

#[test]
fn shared_pdf_overlap_adopts_once_on_the_top_printout() {
  let mut ed = editor();
  let loose = pen_line(&mut ed, 200.0, 100.0);
  let mut ed = two_printouts(ed);
  let page = ed.page().unwrap();
  let top = page
    .blocks
    .iter()
    .rev()
    .find(|b| matches!(b.content, BlockContent::PdfPage(_)))
    .unwrap();
  ed.select(vec![Item::Block(top.id)]);
  ed.move_selection(-600.0, 0.0).unwrap();
  let plan = ed
    .replace_pdf_plan(page_ref(top).document, one_page_pdf("Same"))
    .unwrap();
  ed.apply_replace(&plan, false).unwrap();
  let page = ed.page().unwrap();
  let owners: Vec<_> = page
    .blocks
    .iter()
    .filter_map(|b| match &b.content {
      BlockContent::Ink(ink) => Some(ink.strokes.iter().map(|_| b.anchor)),
      _ => None,
    })
    .flatten()
    .collect();
  assert_eq!(owners, [Some(Anchor::Block { block: top.id })]);
  ink_where_written(&mut ed, &[loose]);
}

#[test]
fn shared_pdf_deleting_either_printout_removes_only_its_annotations() {
  for delete in [0, 1] {
    let mut ed = two_printouts(editor());
    let written = [pen_line(&mut ed, 100.0, 100.0), pen_line(&mut ed, 800.0, 100.0)];
    let target = ed.page().unwrap().blocks[delete].id;
    ed.select(vec![Item::Block(target)]);
    ed.delete_selection().unwrap();
    let remaining = |ed: &mut Editor<MemoryStorage>| {
      assert_eq!(ed.page().unwrap().blocks.len(), 2);
      ink_where_written(ed, &[written[1 - delete]]);
    };
    remaining(&mut ed);
    ed.undo().unwrap();
    ink_where_written(&mut ed, &written);
    ed.redo().unwrap();
    remaining(&mut ed);
  }
}

#[test]
fn ink_on_the_right_of_two_printouts_of_one_pdf_stays_where_written() {
  let mut ed = two_printouts(editor());
  let written = [
    pen_line(&mut ed, 800.0, 200.0),
    pen_line(&mut ed, 800.0, 300.0),
    pen_line(&mut ed, 100.0, 400.0),
  ];
  ink_where_written(&mut ed, &written);
}

#[test]
fn pdf_replace_works_on_unloaded_pdf_page() {
  let mut store = Store::create(MemoryStorage::new(), NotebookId(Uuid::from_u128(0xb00c)), DEVICE)
    .unwrap()
    .with_cache(MemoryStorage::new());
  let (s, first, second) = (SectionId::new(), PageId::new(), PageId::new());
  let page = |id: PageId, pos: &str| Op::CreatePage {
    id,
    section: s,
    pos: pos.into(),
    title: "P".into(),
    level: 0,
    created_ms: None,
    modified_ms: None,
    author: None,
    background: None,
  };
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
        page(first, "a0"),
        page(second, "a1"),
      ],
      0,
    )
    .unwrap();
  store.set_page_cache_budget(0);
  let mut ed = Editor::new(store);
  ed.open_page(first).unwrap();
  let doc = insert_v1(&mut ed);
  let y = 30.0 + 4.0 * STEP + 200.0;
  draw(&mut ed, &[(100.0, y), (300.0, y + 5.0)]);
  let annotated = page_ref(&block_of(&ed.page().unwrap(), 4, &ed));
  ed.store_mut().unwrap().write_snapshot().unwrap();
  ed.open_page(second).unwrap();
  assert!(
    ed.store().unwrap().page_data(first).is_none(),
    "the PDF's page left memory"
  );

  let plan = ed.replace_pdf_plan(doc, testpdf::lecture_v2()).unwrap();
  assert_eq!(plan.plan.counts(), (10, 1, 2, 1));
  ed.apply_replace(&plan, true).unwrap();
  assert!(
    ed.store().unwrap().page_data(first).is_none(),
    "trimmed once the replace is done"
  );
  reopen_equal(&ed);
  ed.open_page(first).unwrap();
  let pages = pdf_pages(&ed);
  assert_eq!(
    pages.iter().map(|p| p.0).collect::<Vec<_>>(),
    (0..13).collect::<Vec<_>>()
  );
  for (k, (_, y, _)) in pages.iter().enumerate() {
    assert_eq!(*y, 30.0 + k as f32 * STEP, "page {k} reflowed");
  }
  assert_eq!(annotations(&ed.page().unwrap(), annotated), 1);
  assert_eq!(ed.notebook().resolve_pdf_page(annotated).unwrap().1, 5);

  // undone from the other page again
  ed.open_page(second).unwrap();
  assert!(ed.store().unwrap().page_data(first).is_none());
  assert!(ed.undo().unwrap());
  assert!(
    ed.store().unwrap().page_data(first).is_none(),
    "trimmed once the undo is done"
  );
  reopen_equal(&ed);
  ed.open_page(first).unwrap();
  assert_eq!(pdf_pages(&ed).len(), 12);

  // deleting pages while the PDF's page is not in memory, compared with the same delete on the open page
  let mut control = Editor::new(
    Store::open(ed.store().unwrap().storage().clone(), DEVICE)
      .unwrap()
      .with_cache(MemoryStorage::new()),
  );
  control.open_page(first).unwrap();
  control.delete_pdf_pages(doc, 2..4).unwrap();
  ed.open_page(second).unwrap();
  assert!(ed.store().unwrap().page_data(first).is_none());
  ed.delete_pdf_pages(doc, 2..4).unwrap();
  reopen_equal(&ed);
  ed.open_page(first).unwrap();
  let (ours, theirs) = (pdf_pages(&ed), pdf_pages(&control));
  assert_eq!(ours.len(), 10);
  assert_eq!(ours, theirs);
}

#[test]
fn pdf_page_blocks_on_a_deleted_page_are_left_alone() {
  let mut ed = editor();
  let doc = insert_v1(&mut ed);
  let deleted = ed.page_id().unwrap();
  let section = ed.meta().pages[&deleted].section;
  let other = PageId::new();
  ed.store_mut()
    .unwrap()
    .apply(
      vec![
        Op::CreatePage {
          id: other,
          section,
          pos: "b0".into(),
          title: "Q".into(),
          level: 0,
          created_ms: None,
          modified_ms: None,
          author: None,
          background: None,
        },
        Op::DeletePage { id: deleted },
      ],
      1,
    )
    .unwrap();
  ed.open_page(other).unwrap();
  let hidden = |ed: &Editor<MemoryStorage>| {
    let mut blocks: Vec<Block> = ed
      .store()
      .unwrap()
      .blocks()
      .unwrap()
      .into_iter()
      .map(|b| b.block)
      .filter(|b| matches!(b.content, BlockContent::PdfPage(_)))
      .collect();
    blocks.sort_by_key(|b| b.id);
    blocks
  };
  let before = hidden(&ed);
  assert_eq!(before.len(), 12);
  // deleting and replacing pages of the document changes only the document, not the blocks of the deleted page
  ed.delete_pdf_pages(doc, 0..2).unwrap();
  let plan = ed.replace_pdf_plan(doc, testpdf::lecture_v2()).unwrap();
  ed.apply_replace(&plan, true).unwrap();
  assert_eq!(hidden(&ed), before);
  reopen_equal(&ed);
}

#[test]
fn adoption_moves_loose_ink_once_when_a_rebuild_moves_pages_out() {
  let mut store = Store::create(MemoryStorage::new(), NotebookId(Uuid::from_u128(0xb00c)), DEVICE)
    .unwrap()
    .with_cache(MemoryStorage::new());
  let s = SectionId::new();
  let [p0, p1, p2] = [1, 2, 3].map(|n| PageId(Uuid::from_u128(n)));
  let page = |id: PageId, pos: String| Op::CreatePage {
    id,
    section: s,
    pos,
    title: "P".into(),
    level: 0,
    created_ms: None,
    modified_ms: None,
    author: None,
    background: None,
  };
  let mut ops = vec![Op::CreateSection {
    id: s,
    parent: None,
    pos: "a0".into(),
    name: "S".into(),
    color: None,
  }];
  ops.extend([(p0, "a0"), (p1, "a1"), (p2, "a2")].map(|(p, k)| page(p, k.into())));
  store.apply(ops, 0).unwrap();
  let mut ed = Editor::new(store);
  ed.open_page(p1).unwrap();
  // ink drawn before the PDF existed lies in the page layer
  draw(&mut ed, &[(100.0, 100.0), (200.0, 120.0)]);
  let doc = insert_v1(&mut ed);
  ed.open_page(p2).unwrap();
  insert_v1(&mut ed);
  // enough later ops that replaying moves pages out of memory on the way
  let filler: Vec<Op> = (0..600).map(|i| page(PageId::new(), format!("b{i:04}"))).collect();
  let mut store = ed.into_store().unwrap().unwrap();
  store.apply(filler, 1).unwrap();
  store.write_snapshot().unwrap();
  let mut cache = store.cache().unwrap().clone();
  let path = cache
    .files()
    .keys()
    .find(|k| k.contains(&format!("pages/{}.", p2.0)))
    .unwrap()
    .clone();
  let mut bytes = cache.files()[&path].clone();
  let mid = bytes.len() / 2;
  bytes[mid] ^= 0x40;
  cache.put(&path, bytes);

  let reads = Arc::new(Mutex::new(Vec::new()));
  let cache = Logged {
    inner: cache,
    reads: reads.clone(),
  };
  let mut reopened = Store::open_with_cache(store.storage().clone(), cache, DEVICE).unwrap();
  reopened.set_page_cache_budget(0);
  let mut ed = Editor::new(reopened);
  ed.open_page(p0).unwrap();
  reads.lock().unwrap().clear();
  ed.delete_pdf_pages(doc, 0..1).unwrap();
  assert!(!ed.store().unwrap().cache_warm(), "the damaged page rebuilt the store");
  // p1: loaded, moved out by the rebuild, read once for the command, loaded again to apply its changes
  let p1_reads = reads
    .lock()
    .unwrap()
    .iter()
    .filter(|r| r.contains(&p1.0.to_string()))
    .count();
  assert!(p1_reads <= 3, "{p1_reads} reads of p1");
  let strokes: Vec<(bool, usize)> = ed
    .store()
    .unwrap()
    .read_page(p1)
    .unwrap()
    .unwrap()
    .blocks
    .values()
    .filter_map(|b| match &b.block.content {
      BlockContent::Ink(ink) => Some((b.block.anchor.is_some(), ink.strokes.len())),
      _ => None,
    })
    .collect();
  assert_eq!(strokes.iter().map(|s| s.1).sum::<usize>(), 1, "{strokes:?}");
  assert!(strokes.iter().all(|(anchored, n)| *anchored || *n == 0), "{strokes:?}");
  reopen_equal(&ed);
}

/// A cache that logs what is read from it.
#[derive(Clone)]
struct Logged {
  inner: MemoryStorage,
  reads: Arc<Mutex<Vec<String>>>,
}

impl Storage for Logged {
  fn list(&self, dir: &str) -> std::io::Result<Vec<String>> {
    self.inner.list(dir)
  }
  fn read_from(&self, path: &str, offset: u64) -> std::io::Result<Option<Vec<u8>>> {
    self.reads.lock().unwrap().push(path.to_string());
    self.inner.read_from(path, offset)
  }
  fn len(&self, path: &str) -> std::io::Result<Option<u64>> {
    self.inner.len(path)
  }
  fn append(&mut self, path: &str, data: &[u8]) -> std::io::Result<()> {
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
fn a_snapped_stroke_goes_into_the_annotation_layer_it_started_on() {
  let mut ed = editor();
  let doc = insert_v1(&mut ed);
  let page = ed.page().unwrap();
  let first = page_ref(&block_of(&page, 0, &ed));
  assert_eq!(first.document, doc);
  let at = |i: u32| Sample::new(100.0 + i as f32 * 4.0, 150.0 + (i % 2) as f32 * 0.4, i * 8);
  ed.pointer_down(PointerKind::Pen, at(0)).unwrap();
  for i in 1..40 {
    ed.pointer_move(&[at(i)]).unwrap();
  }
  ed.pointer_rested(450).unwrap();
  assert!(ed.snapped());
  ed.pointer_up().unwrap();
  for count in [1, 0] {
    assert_eq!(annotations(&ed.page().unwrap(), first), 1);
    reopen_equal(&ed);
    ed.undo().unwrap();
    assert_eq!(annotations(&ed.page().unwrap(), first), count);
  }
  ed.redo().unwrap();
  ed.redo().unwrap();
  assert_eq!(annotations(&ed.page().unwrap(), first), 1);
  reopen_equal(&ed);
}

/// Both undo steps of a held stroke on a picture stay in the layer above it.
#[test]
fn a_snapped_stroke_on_a_picture_goes_above_it() {
  let mut ed = editor();
  ed.insert_pdf(&one_page_pdf("Page"), Point::new(20.0, 30.0), PdfInsert::default())
    .unwrap();
  pen_line(&mut ed, 60.0, 100.0);
  picture(&mut ed, 150.0, 200.0);
  ed.set_tool(Tool::Pen).unwrap();
  let at = |i: u32| Sample::new(180.0 + i as f32 * 4.0, 300.0 + (i % 2) as f32 * 0.4, i * 8);
  ed.pointer_down(PointerKind::Pen, at(0)).unwrap();
  for i in 1..40 {
    ed.pointer_move(&[at(i)]).unwrap();
  }
  ed.pointer_rested(450).unwrap();
  assert!(ed.snapped());
  ed.pointer_up().unwrap();
  let above = [None, Some(1), None, Some(1)];
  assert_eq!(order(&ed), above, "the shape");
  ed.undo().unwrap();
  assert_eq!(order(&ed), above, "the drawn ink");
  ed.undo().unwrap();
  assert_eq!(order(&ed)[..3], above[..3]);
  assert_ne!(order(&ed), above);
  ed.redo().unwrap();
  ed.redo().unwrap();
  assert_eq!(order(&ed), above);
  reopen_equal(&ed);
}
