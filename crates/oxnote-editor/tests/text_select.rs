//! Selecting typed text with a pointer, over a layout of ten points for each character and twenty for each paragraph.

use std::collections::HashMap;

use oxnote_core::{
  Block, BlockContent, BlockId, ImageContent, Notebook, Page, Paragraph, Point, Rect, Section, SectionEntry, SectionId,
  TextContent, TextHit, TextItem, TextRun,
};
use oxnote_editor::{Editor, EditorError, Motion, PointerKind, Sample, TextPointer, TextPos, TextPress, TextUnit};
use oxnote_store::{MemoryStorage, Store, into_ops};
use uuid::Uuid;

const TEXT: [&str; 3] = ["The quick Öl", "", "don't stop 👍🏽 漢字"];
const AT: Point = Point { x: 100.0, y: 100.0 };

fn para(text: &str) -> TextItem {
  TextItem::Paragraph(Paragraph {
    runs: vec![TextRun {
      text: text.into(),
      style: Default::default(),
      link: None,
    }],
    ..Default::default()
  })
}

fn notebook() -> (Notebook, BlockId) {
  let mut nb = Notebook::new("N");
  let content = TextContent {
    items: TEXT.iter().map(|t| para(t)).collect(),
  };
  let text = Block::new(AT, BlockContent::Text(content));
  let id = text.id;
  let mut page = Page::new("P");
  page.blocks.push(text);
  nb.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "S".into(),
    color: None,
    pages: vec![page],
  }));
  (nb, id)
}

fn opened(mut ed: Editor<MemoryStorage>, block: BlockId) -> Editor<MemoryStorage> {
  let page = ed.index().pages().next().unwrap().id;
  ed.open_page(page).unwrap();
  ed.set_block_bounds(HashMap::from([(block, Rect::new(AT.x, AT.y, 300.0, 60.0))]));
  ed.take_delta();
  ed
}

fn editor() -> (Editor<MemoryStorage>, BlockId) {
  let (nb, block) = notebook();
  let mut store = Store::create(MemoryStorage::new(), nb.id, Uuid::from_u128(1)).unwrap();
  store.apply(into_ops(nb), 0).unwrap();
  (opened(Editor::new(store), block), block)
}

fn hit(_: BlockId, p: Point) -> Option<TextHit> {
  let item = (((p.y - AT.y) / 20.0).max(0.0) as usize).min(TEXT.len() - 1);
  let (x, len) = ((p.x - AT.x) / 10.0, TEXT[item].chars().count());
  Some(TextHit {
    item,
    offset: (x.round().max(0.0) as usize).min(len),
    under: (x.max(0.0) as usize).min(len),
    inside: x >= 0.0 && x < len as f32 && p.y < AT.y + 60.0,
  })
}

/// The middle of a character.
fn on(item: usize, char: usize) -> Point {
  Point::new(AT.x + char as f32 * 10.0 + 4.0, AT.y + item as f32 * 20.0 + 10.0)
}

fn press(ed: &mut Editor<MemoryStorage>, at: Point, unit: TextUnit, extend: bool) {
  ed.text_press(&TextPress { at, unit, extend }, hit).unwrap();
}

fn drag(ed: &mut Editor<MemoryStorage>, at: Point) -> bool {
  ed.text_drag(at, hit).unwrap()
}

fn title(ed: &mut Editor<MemoryStorage>) {
  let press = TextPress {
    at: Point::new(40.0, 25.0),
    unit: TextUnit::Char,
    extend: false,
  };
  ed.title_press(
    &press,
    TextHit {
      item: 0,
      offset: 0,
      under: 0,
      inside: true,
    },
    false,
  )
  .unwrap();
}

#[test]
fn title_is_one_rename_even_after_a_pause() {
  let (mut ed, _) = editor();
  let ops = ed.store().unwrap().op_count();
  title(&mut ed);
  assert_eq!(ed.text_caret().unwrap().caret.offset, 0);
  ed.text_select_all().unwrap();
  ed.text_toggle_bold().unwrap();
  ed.text_toggle_italic().unwrap();
  assert!(!ed.text_caret().unwrap().style.bold && !ed.text_caret().unwrap().style.italic);
  ed.text_paste("one\r\ntwo\nthree").unwrap();
  ed.tick(10000).unwrap();
  assert_eq!(ed.store().unwrap().op_count(), ops);
  assert_eq!(ed.page().unwrap().blocks.len(), 1);
  assert_eq!(ed.header().unwrap().title, "one two three");
  assert!(!ed.take_delta().reload);
  ed.text_enter().unwrap();
  assert_eq!(ed.store().unwrap().op_count(), ops + 1);
  assert_eq!(ed.undo_len(), 1);
  assert_eq!(ed.page().unwrap().title, "one two three");
  assert!(ed.undo().unwrap());
  assert_eq!(ed.page().unwrap().title, "P");
  assert!(ed.redo().unwrap());
  assert_eq!(ed.page().unwrap().title, "one two three");
}

#[test]
fn title_may_be_empty_and_escape_leaves_it_alone() {
  let (mut ed, _) = editor();
  title(&mut ed);
  ed.text_select_all().unwrap();
  assert_eq!(ed.text_cut().unwrap().unwrap(), "P");
  ed.text_blur().unwrap();
  assert_eq!(ed.page().unwrap().title, "");
  title(&mut ed);
  ed.text_insert("ignored").unwrap();
  ed.discard_title();
  assert_eq!(ed.page().unwrap().title, "");
  assert_eq!(ed.undo_len(), 1);
  let (nb, block) = notebook();
  let mut read = opened(Editor::read_only(&nb), block);
  title(&mut read);
  assert!(read.text_caret().is_none());
}

#[test]
fn only_a_changed_title_wins_over_another_writer() {
  for changed in [false, true] {
    let (mut ed, _) = editor();
    let id = ed.page_id().unwrap();
    title(&mut ed);
    ed.text_insert("local").unwrap();
    if !changed {
      ed.text_move(Motion::Home, false).unwrap();
      for _ in 0..5 {
        ed.text_delete().unwrap();
      }
    }
    ed.store_mut()
      .unwrap()
      .apply(
        vec![oxnote_store::Op::UpdatePage {
          id,
          title: Some("other".into()),
          level: None,
          section: None,
          pos: None,
          modified_ms: None,
        }],
        10,
      )
      .unwrap();
    ed.refresh().unwrap();
    ed.text_blur().unwrap();
    assert_eq!(ed.page().unwrap().title, if changed { "localP" } else { "other" });
    assert_eq!(ed.undo_len(), usize::from(changed));
    if changed {
      ed.undo().unwrap();
      assert_eq!(ed.page().unwrap().title, "other");
    }
  }
}

#[test]
fn a_list_rename_does_not_replace_a_draft_and_undo_while_typing_keeps_the_other_name() {
  let (mut ed, _) = editor();
  title(&mut ed);
  ed.text_insert("local").unwrap();
  let page = ed.page_id().unwrap();
  ed.tree_edit(oxnote_editor::TreeEdit::Rename {
    id: page.0,
    name: "other".into(),
  })
  .unwrap();
  assert_eq!(ed.header().unwrap().title, "localP");
  assert!(ed.has_pending_input());
  assert!(!ed.tick_due());
  assert!(ed.undo().unwrap());
  assert_eq!(ed.page().unwrap().title, "other");
  assert!(ed.text_caret().is_none());
}

fn selected(ed: &Editor<MemoryStorage>) -> String {
  ed.text_copy().unwrap_or_default()
}

#[test]
fn a_press_sets_the_caret_and_a_drag_selects_both_ways() {
  let (mut ed, block) = editor();
  press(&mut ed, on(0, 4), TextUnit::Char, false);
  let caret = ed.text_caret().unwrap();
  assert_eq!(
    (caret.block, caret.caret, caret.anchor),
    (block, TextPos::new(0, 4), None)
  );
  assert!(drag(&mut ed, on(0, 9)));
  assert_eq!(selected(&ed), "quick");
  assert!(!drag(&mut ed, on(0, 9)), "nothing new, nothing to draw");
  drag(&mut ed, on(0, 0));
  assert_eq!(selected(&ed), "The ");
  let caret = ed.text_caret().unwrap();
  assert_eq!(
    (caret.caret, caret.anchor),
    (TextPos::new(0, 0), Some(TextPos::new(0, 4)))
  );
  drag(&mut ed, on(0, 4));
  assert_eq!(ed.text_caret().unwrap().anchor, None);
  drag(&mut ed, on(2, 5));
  assert_eq!(selected(&ed), "quick Öl\n\ndon't");
}

#[test]
fn a_drag_after_a_double_press_goes_on_by_words() {
  let (mut ed, _) = editor();
  press(&mut ed, on(0, 6), TextUnit::Word, false);
  assert_eq!(selected(&ed), "quick");
  drag(&mut ed, on(0, 5));
  assert_eq!(selected(&ed), "quick", "within the word");
  drag(&mut ed, on(0, 10));
  assert_eq!(selected(&ed), "quick Öl");
  drag(&mut ed, on(0, 1));
  assert_eq!(selected(&ed), "The quick", "the first word stays");
  drag(&mut ed, on(2, 2));
  assert_eq!(selected(&ed), "quick Öl\n\ndon't");
  press(&mut ed, on(2, 11), TextUnit::Word, false);
  assert_eq!(selected(&ed), "👍🏽");
}

#[test]
fn a_drag_after_a_triple_press_goes_on_by_paragraphs() {
  let (mut ed, _) = editor();
  press(&mut ed, on(0, 6), TextUnit::Paragraph, false);
  assert_eq!(selected(&ed), TEXT[0]);
  drag(&mut ed, on(2, 1));
  assert_eq!(selected(&ed), TEXT.join("\n"));
  press(&mut ed, on(2, 6), TextUnit::Paragraph, false);
  drag(&mut ed, on(0, 11));
  assert_eq!(selected(&ed), TEXT.join("\n"), "and back, the first one stays");
  press(&mut ed, on(1, 0), TextUnit::Paragraph, false);
  assert_eq!(selected(&ed), "");
}

#[test]
fn shift_and_a_press_go_on_from_where_the_selection_began() {
  let (mut ed, _) = editor();
  press(&mut ed, on(0, 4), TextUnit::Char, false);
  press(&mut ed, on(0, 9), TextUnit::Char, true);
  assert_eq!(selected(&ed), "quick");
  press(&mut ed, on(0, 0), TextUnit::Char, true);
  assert_eq!(selected(&ed), "The ");
  // the box that it opens has no selection to go on from
  ed.text_blur().unwrap();
  press(&mut ed, on(0, 4), TextUnit::Char, true);
  assert_eq!(ed.text_caret().unwrap().anchor, None);
}

#[test]
fn select_all_takes_the_whole_box() {
  let (mut ed, _) = editor();
  assert!(matches!(ed.text_select_all(), Err(EditorError::NoText)));
  press(&mut ed, on(0, 4), TextUnit::Char, false);
  ed.text_select_all().unwrap();
  assert_eq!(selected(&ed), TEXT.join("\n"));
}

#[test]
fn what_is_typed_in_between_does_not_bring_an_old_place_back() {
  let (mut ed, _) = editor();
  press(&mut ed, on(0, 4), TextUnit::Word, false);
  ed.text_insert("slow").unwrap();
  drag(&mut ed, on(0, 4));
  assert_eq!(selected(&ed), "slow");
  press(&mut ed, on(2, 4), TextUnit::Paragraph, false);
  ed.text_select_all().unwrap();
  ed.text_insert("x").unwrap();
  drag(&mut ed, on(2, 2));
  assert_eq!(selected(&ed), "");
  ed.text_move(Motion::DocStart, true).unwrap();
  assert_eq!(selected(&ed), "x");
}

#[test]
fn a_pick_takes_the_word_or_leaves_the_selection_it_is_in() {
  let (mut ed, block) = editor();
  assert!(ed.text_pick(on(0, 6), hit).unwrap());
  assert_eq!(ed.text_caret().unwrap().block, block);
  assert_eq!(selected(&ed), "quick");
  press(&mut ed, on(0, 2), TextUnit::Char, false);
  drag(&mut ed, on(0, 7));
  assert!(ed.text_pick(on(0, 5), hit).unwrap());
  assert_eq!(selected(&ed), "e qui");
  drag(&mut ed, on(0, 11));
  assert_eq!(selected(&ed), "e quick Öl", "the finger that holds goes on by words");
  assert!(ed.text_pick(on(2, 0), hit).unwrap());
  assert_eq!(selected(&ed), "don't");
  assert!(!ed.can_undo(), "nothing was changed");
}

#[test]
fn a_pick_beside_the_text_does_nothing() {
  let (mut ed, _) = editor();
  for p in [on(1, 0), on(0, 20), Point::new(10.0, 10.0)] {
    assert!(!ed.text_pick(p, hit).unwrap());
    assert!(ed.text_caret().is_none());
  }
  ed.pointer_down(PointerKind::Pen, Sample::new(110.0, 110.0, 0)).unwrap();
  assert!(!ed.text_pick(on(0, 6), hit).unwrap(), "a stroke is drawn");
}

#[test]
fn what_lies_over_the_text_is_not_picked_through() {
  let (mut nb, block) = notebook();
  let image = Block::new(AT, BlockContent::Image(ImageContent::default()));
  let over = image.id;
  let SectionEntry::Section(s) = &mut nb.entries[0] else {
    panic!()
  };
  s.pages[0].blocks.push(image);
  let mut store = Store::create(MemoryStorage::new(), nb.id, Uuid::from_u128(1)).unwrap();
  store.apply(into_ops(nb), 0).unwrap();
  let mut ed = opened(Editor::new(store), block);
  ed.set_block_bounds(HashMap::from([
    (block, Rect::new(AT.x, AT.y, 300.0, 60.0)),
    (over, Rect::new(AT.x, AT.y, 50.0, 20.0)),
  ]));
  assert!(!ed.text_pick(on(0, 2), hit).unwrap());
  assert!(ed.text_pick(on(0, 6), hit).unwrap());
}

#[test]
fn a_notebook_that_can_only_be_read_lets_its_text_be_copied() {
  let (nb, block) = notebook();
  let mut ed = opened(Editor::read_only(&nb), block);
  assert!(ed.has_text_at(on(0, 6)));
  assert!(ed.text_pick(on(0, 6), hit).unwrap());
  assert_eq!(selected(&ed), "quick");
  press(&mut ed, on(0, 0), TextUnit::Char, false);
  drag(&mut ed, on(0, 3));
  assert_eq!(selected(&ed), "The");
  assert!(matches!(ed.text_insert("x"), Err(EditorError::ReadOnly)));
  assert!(matches!(ed.text_cut(), Err(EditorError::ReadOnly)));
  assert!(matches!(ed.text_toggle_bold(), Err(EditorError::ReadOnly)));
  assert_eq!(selected(&ed), "The", "as it was");
  assert!(!ed.has_text_at(Point::new(700.0, 700.0)));
  assert!(matches!(
    ed.text_click(Point::new(700.0, 700.0)),
    Err(EditorError::ReadOnly)
  ));
  ed.text_blur().unwrap();
  assert!(ed.text_caret().is_none());
}

#[test]
fn a_finger_selects_like_a_mouse_once_no_second_one_can_come() {
  let (mut ed, _) = editor();
  let mut finger = TextPointer::default();
  let sample = |p: Point, t| Sample::new(p.x, p.y, t);
  let run = |ed: &mut Editor<MemoryStorage>, steps: oxnote_editor::TextSteps| {
    if let Some(p) = &steps.press {
      ed.text_press(p, hit).unwrap();
    }
    if let Some(to) = steps.drag {
      ed.text_drag(to, hit).unwrap();
    }
  };
  let steps = finger.down(PointerKind::Touch, &sample(on(0, 4), 0), false, 1.0);
  run(&mut ed, steps);
  assert!(ed.text_caret().is_none());
  let steps = finger.moved(&[sample(on(0, 9), 400)], 1.0);
  run(&mut ed, steps);
  assert_eq!(selected(&ed), "quick");
}
