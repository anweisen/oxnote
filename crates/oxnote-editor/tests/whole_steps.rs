//! What one undo step writes is there for a reader as a whole or not at all, wherever the file ends (M20-9).

use std::cell::RefCell;

use oxnote_core::*;
use oxnote_editor::{Editor, Item, Motion, PdfInsert, PointerKind, Sample, Tool, TreeEdit};
use oxnote_pdf::testpdf::{self, TestPage};
use oxnote_store::{MemoryStorage, Store, into_ops};
use uuid::Uuid;

type Ed = Editor<MemoryStorage>;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n0123456789";
const ME: Uuid = Uuid::from_u128(1);
const READER: Uuid = Uuid::from_u128(99);

fn editor() -> Ed {
  let page = Page::new("");
  let id = page.id;
  let mut nb = Notebook::new("n");
  nb.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "S".into(),
    color: None,
    pages: vec![page, Page::new("other")],
  }));
  let mut store = Store::create(MemoryStorage::new(), nb.id, ME).unwrap();
  store.apply(into_ops(nb), 0).unwrap();
  let mut ed = Editor::new(store);
  ed.open_page(id).unwrap();
  ed
}

fn draw(ed: &mut Ed, x: f32, y: f32) {
  ed.set_tool(Tool::Pen).unwrap();
  line(ed, x, y, x + 20.0, y);
}

fn line(ed: &mut Ed, x: f32, y: f32, to_x: f32, to_y: f32) {
  ed.pointer_down(PointerKind::Pen, Sample::new(x, y, 0)).unwrap();
  ed.pointer_move(&[Sample::new(to_x, to_y, 8)]).unwrap();
  ed.pointer_up().unwrap();
}

/// 200 x 200 pt.
fn picture(ed: &mut Ed, x: f32, y: f32) {
  ed.insert_image(PNG, (400, 400), Point::new(x, y), 200.0, None).unwrap();
  ed.clear_selection();
}

fn text(ed: &mut Ed, x: f32, y: f32, words: &str) {
  ed.set_tool(Tool::Text).unwrap();
  ed.text_click(Point::new(x, y)).unwrap();
  ed.text_insert(words).unwrap();
  ed.text_blur().unwrap();
}

fn pdf(ed: &mut Ed, pages: std::ops::Range<u32>) -> DocumentId {
  let options = PdfInsert {
    pages: Some(pages),
    ..Default::default()
  };
  let inserted = ed.insert_pdf(&short_pdf("old"), Point::new(20.0, 30.0), options);
  ed.clear_selection();
  inserted.unwrap().document
}

fn short_pdf(word: &str) -> Vec<u8> {
  let page = |i: usize| {
    TestPage::a4(testpdf::text_lines(
      "F1",
      &[format!("{word} page {i}")],
      50.0,
      700.0,
      12.0,
    ))
  };
  testpdf::build(&[page(0), page(1), page(2)])
}

fn everything(ed: &Ed) -> Vec<Item> {
  let blocks = ed.page().unwrap().blocks;
  let items = blocks.iter().flat_map(|b| match &b.content {
    BlockContent::Ink(ink) => ink.strokes.iter().map(|s| Item::Stroke(b.id, s.id)).collect(),
    _ => vec![Item::Block(b.id)],
  });
  items.collect()
}

fn select_all(ed: &mut Ed) {
  let all = everything(ed);
  ed.select(all);
}

/// A stroke, a picture above it with a stroke on it, and one on a picture above that: three layers.
fn layers(ed: &mut Ed) {
  draw(ed, 10.0, 10.0);
  picture(ed, 0.0, 100.0);
  draw(ed, 20.0, 150.0);
  picture(ed, 300.0, 100.0);
  draw(ed, 320.0, 150.0);
}

fn ink_only(ed: &mut Ed) {
  let mut all = everything(ed);
  all.retain(|i| matches!(i, Item::Stroke(..)));
  ed.select(all);
}

/// Without empty ink blocks: undo leaves one where a stroke was the first of its layer, and nobody sees it.
fn entries(store: &Store<MemoryStorage>) -> (Vec<SectionEntry>, Vec<PdfDocument>) {
  let mut nb = store.notebook();
  for entry in &mut nb.entries {
    if let SectionEntry::Section(section) = entry {
      for page in &mut section.pages {
        page
          .blocks
          .retain(|b| !matches!(&b.content, BlockContent::Ink(ink) if ink.strokes.is_empty()));
      }
    }
  }
  (nb.entries, nb.documents)
}

thread_local! {
  static HALF: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// Does `act`, and opens the folder with the file cut at each byte of what that wrote: it holds what it held before or
/// after, or after one of the steps that `between` names. A reader that was there meanwhile has the same in the end.
fn whole(ed: &mut Ed, what: &str, between: &[(Vec<SectionEntry>, Vec<PdfDocument>)], act: impl FnOnce(&mut Ed)) {
  let before = ed.store().unwrap().storage().clone();
  act(ed);
  let store = ed.store().unwrap();
  let after = store.storage().clone();
  let mut states = vec![entries(&Store::open(before.clone(), READER).unwrap()), entries(store)];
  states.extend_from_slice(between);
  let grown = after.files().iter().filter(|(p, _)| p.starts_with("log/"));
  let grown: Vec<_> = grown.filter(|(p, d)| before.files().get(*p) != Some(d)).collect();
  let [(path, data)] = &grown[..] else {
    panic!("{what}: wrote {} files", grown.len());
  };
  let start = before.files().get(*path).map_or(0, Vec::len);
  assert!(data.len() > start);
  let mut half = 0;
  for end in start..=data.len() {
    let mut cut = after.clone();
    cut.put(path, data[..end].to_vec());
    let mut reader = Store::open_with_cache(cut, MemoryStorage::new(), READER).unwrap();
    half += usize::from(!states.contains(&entries(&reader)));
    if data[..end].ends_with(b"\n") || end % 97 == 0 {
      reader.write_snapshot().unwrap();
      let mut late = Store::open_with_cache(reader.storage().clone(), reader.cache().unwrap().clone(), READER).unwrap();
      for reader in [&mut reader, &mut late] {
        reader.storage_mut().put(path, data.to_vec());
        reader.refresh().unwrap();
        assert!(entries(reader) == states[1], "{what}: followed from {end}");
      }
    }
  }
  if half > 0 {
    let lines = data[start..].iter().filter(|b| **b == b'\n').count();
    HALF.with_borrow_mut(|h| {
      h.push(format!(
        "{what}: {lines} lines, half at {half} of {}",
        data.len() - start
      ))
    });
  }
}

/// [`whole`] for `act`, its undo and its redo.
fn there_and_back(ed: &mut Ed, what: &str, act: impl FnOnce(&mut Ed)) {
  whole(ed, what, &[], act);
  whole(ed, &format!("undo of {what}"), &[], |ed| assert!(ed.undo().unwrap()));
  whole(ed, &format!("redo of {what}"), &[], |ed| assert!(ed.redo().unwrap()));
}

fn none_half() {
  let half = HALF.with_borrow_mut(std::mem::take);
  assert!(half.is_empty(), "\n{}", half.join("\n"));
}

#[test]
fn ink() {
  let mut ed = editor();
  whole(&mut ed, "first stroke of a page", &[], |ed| draw(ed, 10.0, 10.0));
  there_and_back(&mut ed, "stroke", |ed| draw(ed, 10.0, 30.0));

  let mut ed = editor();
  layers(&mut ed);
  ink_only(&mut ed);
  there_and_back(&mut ed, "move over layers", |ed| ed.move_selection(3.0, 5.0).unwrap());
  there_and_back(&mut ed, "move onto a picture", |ed| {
    ink_only(ed);
    ed.move_selection(5.0, 120.0).unwrap();
  });
  there_and_back(&mut ed, "delete over layers", |ed| {
    ink_only(ed);
    ed.delete_selection().unwrap();
  });

  let mut ed = editor();
  layers(&mut ed);
  // one segment of the eraser over two layers
  there_and_back(&mut ed, "erase over layers", |ed| {
    ed.set_tool(Tool::Eraser).unwrap();
    line(ed, 5.0, 150.0, 330.0, 150.0);
  });
  none_half();
}

#[test]
fn mixed_selections() {
  let mut ed = editor();
  layers(&mut ed);
  text(&mut ed, 30.0, 400.0, "words");
  there_and_back(&mut ed, "move of all", |ed| {
    select_all(ed);
    ed.move_selection(3.0, 5.0).unwrap();
  });
  there_and_back(&mut ed, "move of pictures over others", |ed| {
    let mut all = everything(ed);
    all.truncate(3);
    ed.select(all);
    ed.move_selection(150.0, 5.0).unwrap();
  });
  there_and_back(&mut ed, "delete of all", |ed| {
    select_all(ed);
    ed.delete_selection().unwrap();
  });
  none_half();
}

#[test]
fn pdfs() {
  let mut ed = editor();
  there_and_back(&mut ed, "insert of a PDF", |ed| _ = pdf(ed, 0..3));
  let doc = ed.notebook().documents[0].id;
  whole(&mut ed, "first stroke on a PDF page", &[], |ed| draw(ed, 60.0, 60.0));
  there_and_back(&mut ed, "delete of PDF pages", |ed| {
    ed.delete_pdf_pages(doc, 1..2).unwrap()
  });
  there_and_back(&mut ed, "replace of a PDF", |ed| {
    let plan = ed.replace_pdf_plan(doc, short_pdf("new")).unwrap();
    ed.apply_replace(&plan, true).unwrap();
  });
  none_half();
}

#[test]
fn text_boxes() {
  let mut ed = editor();
  there_and_back(&mut ed, "new text box", |ed| text(ed, 30.0, 30.0, "one two"));
  there_and_back(&mut ed, "typing", |ed| text(ed, 32.0, 32.0, "more "));

  // typed on top of what another device typed meanwhile
  ed.set_tool(Tool::Text).unwrap();
  ed.text_click(Point::new(32.0, 32.0)).unwrap();
  ed.text_insert("mine ").unwrap();
  let block = ed.text_caret().unwrap().block;
  let mut other = Store::open(ed.store().unwrap().storage().clone(), Uuid::from_u128(2)).unwrap();
  let mut theirs = match other.block(block).unwrap().unwrap().block.content {
    BlockContent::Text(t) => t,
    _ => panic!("no text"),
  };
  if let Some(TextItem::Paragraph(p)) = theirs.items.first_mut() {
    p.runs.push(TextRun::plain(" theirs"));
  }
  let op = other.text_update(block, &theirs).unwrap().unwrap();
  other.apply(vec![op], 0).unwrap();
  let path = format!("log/{}/00000000.jsonl", Uuid::from_u128(2));
  let log = other.storage().files()[&path].clone();
  ed.store_mut().unwrap().storage_mut().put(&path, log);
  ed.store_mut().unwrap().refresh().unwrap();
  whole(&mut ed, "typing merged with another device's", &[], |ed| {
    ed.text_blur().unwrap()
  });
  none_half();
}

/// A burst ends after one of its steps.
#[test]
fn bursts() {
  let mut ed = editor();
  let mut states = Vec::new();
  let mut step = |ed: &mut Ed, act: &dyn Fn(&mut Ed)| {
    act(ed);
    states.push(entries(ed.store().unwrap()));
  };
  step(&mut ed, &layers);
  step(&mut ed, &|ed| {
    select_all(ed);
    ed.move_selection(3.0, 5.0).unwrap();
  });
  step(&mut ed, &|ed| draw(ed, 10.0, 60.0));
  step(&mut ed, &|ed| text(ed, 30.0, 500.0, "words"));
  step(&mut ed, &|ed| {
    ink_only(ed);
    ed.move_selection(5.0, 120.0).unwrap();
  });
  step(&mut ed, &|ed| {
    select_all(ed);
    ed.delete_selection().unwrap();
  });
  whole(&mut ed, "undo of 5 steps", &states, |ed| {
    assert_eq!(ed.undo_many(5).unwrap().steps, 5);
  });
  whole(&mut ed, "redo of 5 steps", &states, |ed| {
    assert_eq!(ed.redo_many(5).unwrap().steps, 5);
  });
  none_half();
}

#[test]
fn the_tree() {
  let mut ed = editor();
  let page = ed.page_id().unwrap();
  whole(&mut ed, "new subpage", &[], |ed| {
    ed.tree_edit(TreeEdit::NewSubpage(page)).unwrap();
  });
  whole(&mut ed, "delete of a page with its subpages", &[], |ed| {
    ed.tree_edit(TreeEdit::Delete(page.0)).unwrap();
  });
  none_half();
}

/// However large it is.
#[test]
fn a_step_is_in_one_segment() {
  let mut ed = editor();
  ed.store_mut().unwrap().set_segment_limit(1);
  layers(&mut ed);
  select_all(&mut ed);
  there_and_back(&mut ed, "move of all", |ed| ed.move_selection(3.0, 5.0).unwrap());
  none_half();
}

fn words(ed: &Ed) -> String {
  let blocks = ed.page().unwrap().blocks;
  let texts = blocks.iter().filter_map(|b| match &b.content {
    BlockContent::Text(t) => Some(t.plain_text()),
    _ => None,
  });
  texts.collect::<Vec<_>>().join("|")
}

fn segment(device: Uuid, n: usize) -> String {
  format!("log/{device}/{n:08}.jsonl")
}

/// The folder as `reader` has it while `missing` segments of [`ME`] are not there.
fn without(ed: &Ed, missing: &[usize]) -> Ed {
  let mut folder = ed.store().unwrap().storage().clone();
  missing.iter().for_each(|n| _ = folder.delete(&segment(ME, *n)));
  let mut b = Editor::new(Store::open_with_cache(folder, MemoryStorage::new(), READER).unwrap());
  b.open_page(ed.page_id().unwrap()).unwrap();
  b
}

/// While segments are missing, a step can show in part: its text waits for what it builds on, its move does not.
/// Whatever another device does meanwhile, both have everything of both once the segments are there.
#[test]
fn what_shows_in_part_for_want_of_a_segment_heals() {
  let mut a = editor();
  text(&mut a, 30.0, 30.0, "before");
  let id = a.page().unwrap().blocks[0].id;
  a.store_mut().unwrap().set_segment_limit(1);
  for words in [" ABC", " DEF"] {
    a.text_click(Point::new(32.0, 32.0)).unwrap();
    a.text_move(Motion::DocEnd, false).unwrap();
    a.text_insert(words).unwrap();
    a.text_blur().unwrap();
  }
  a.select(vec![Item::Block(id)]);
  a.move_selection(30.0, 40.0).unwrap();
  a.undo_many(2).unwrap();
  a.redo_many(2).unwrap();
  let place = |ed: &Ed| {
    ed.page()
      .unwrap()
      .blocks
      .iter()
      .find(|b| b.id == id)
      .map(|b| b.position)
  };
  let there = Point::new(60.0, 70.0);
  assert_eq!((words(&a).as_str(), place(&a)), ("before ABC DEF", Some(there)));
  let half = without(&a, &[1, 2, 3, 4]);
  assert_eq!(
    (words(&half).as_str(), place(&half)),
    ("before", Some(there)),
    "shows in part"
  );

  type Act = fn(&mut Ed, BlockId);
  let acts: [(&str, Act); 6] = [
    ("look", |ed, id| {
      let at = ed.page().unwrap().blocks[0].position;
      ed.set_tool(Tool::Text).unwrap();
      ed.text_click(Point::new(at.x + 2.0, at.y + 2.0)).unwrap();
      assert_eq!(ed.text_caret().unwrap().block, id);
      ed.text_blur().unwrap();
      ed.select(vec![Item::Block(id)]);
      ed.clear_selection();
      ed.tick(1_000_000).unwrap();
    }),
    ("type", |ed, _| {
      let at = ed.page().unwrap().blocks[0].position;
      ed.set_tool(Tool::Text).unwrap();
      ed.text_click(Point::new(at.x + 2.0, at.y + 2.0)).unwrap();
      ed.text_move(Motion::DocStart, false).unwrap();
      ed.text_insert("mine ").unwrap();
      ed.text_blur().unwrap();
    }),
    ("type and undo", |ed, _| {
      let at = ed.page().unwrap().blocks[0].position;
      text(ed, at.x + 2.0, at.y + 2.0, "mine ");
      assert!(ed.undo().unwrap());
    }),
    ("move", |ed, id| {
      ed.select(vec![Item::Block(id)]);
      ed.move_selection(5.0, 5.0).unwrap();
    }),
    ("delete and undo", |ed, id| {
      ed.select(vec![Item::Block(id)]);
      ed.delete_selection().unwrap();
      assert!(ed.undo().unwrap());
    }),
    ("draw", |ed, _| draw(ed, 10.0, 300.0)),
  ];
  for subset in 1..16usize {
    let missing: Vec<usize> = (1..=4).filter(|n| subset & (1 << (n - 1)) != 0).collect();
    for (name, act) in acts {
      for (backwards, restart) in [(false, false), (true, false), (false, true), (true, true)] {
        let what = format!("{name} without {missing:?}, backwards {backwards}, restart {restart}");
        let mut b = without(&a, &missing);
        act(&mut b, id);
        let wrote = b.store().unwrap().storage().files().contains_key(&segment(READER, 0));
        assert_eq!(wrote, name != "look", "{what}: wrote");
        if restart {
          let store = b.store_mut().unwrap();
          store.write_snapshot().unwrap();
          let (folder, cache) = (store.storage().clone(), store.cache().unwrap().clone());
          b = Editor::new(Store::open_with_cache(folder, cache, READER).unwrap());
          b.open_page(a.page_id().unwrap()).unwrap();
        }
        let mut order = missing.clone();
        if backwards {
          order.reverse();
        }
        for n in order {
          let path = segment(ME, n);
          let data = a.store().unwrap().storage().files()[&path].clone();
          b.store_mut().unwrap().storage_mut().put(&path, data);
          b.refresh().unwrap();
        }
        let text = words(&b);
        assert!(text.contains("before ABC DEF"), "{what}: {text}");
        assert_eq!(text.contains("mine "), name == "type", "{what}: {text}");
        let to = if name == "move" { Point::new(65.0, 75.0) } else { there };
        assert_eq!(place(&b), Some(to), "{what}");
        assert_eq!(b.store().unwrap().warnings(), [], "{what}");
        let store = b.store().unwrap();
        let fresh = Store::open(store.storage().clone(), Uuid::from_u128(7)).unwrap();
        assert!(
          fresh.notebook() == store.notebook(),
          "{what}: another device has the same"
        );
      }
    }
  }
}

/// A box can look empty only because the segment with its words is not there yet.
#[test]
fn an_empty_box_that_was_only_looked_at_gets_its_words() {
  let mut a = editor();
  text(&mut a, 30.0, 30.0, "before");
  a.store_mut().unwrap().set_segment_limit(1);
  a.text_click(Point::new(32.0, 32.0)).unwrap();
  a.text_move(Motion::DocStart, false).unwrap();
  a.text_move(Motion::DocEnd, true).unwrap();
  a.text_backspace().unwrap();
  a.tick(1_000_000).unwrap();
  a.text_insert("new words").unwrap();
  a.tick(2_000_000).unwrap();
  a.text_blur().unwrap();
  let late = a.store().unwrap().storage().files()[&segment(ME, 2)].clone();

  type Leave = fn(&mut Ed);
  let ways: [(&str, Leave); 4] = [
    ("blur", |ed| ed.text_blur().unwrap()),
    ("another tool", |ed| ed.set_tool(Tool::Pen).unwrap()),
    ("the next box", |ed| ed.text_click(Point::new(300.0, 300.0)).unwrap()),
    ("backspace", |ed| {
      ed.text_backspace().unwrap();
      ed.text_blur().unwrap();
    }),
  ];
  for (way, leave) in ways {
    let mut b = without(&a, &[2]);
    assert_eq!((words(&b).as_str(), b.page().unwrap().blocks.len()), ("", 1), "{way}");
    b.set_tool(Tool::Text).unwrap();
    b.text_click(Point::new(32.0, 32.0)).unwrap();
    leave(&mut b);
    b.text_blur().unwrap();
    assert!(!b.can_undo(), "{way}: nothing was done");
    b.store_mut().unwrap().storage_mut().put(&segment(ME, 2), late.clone());
    b.refresh().unwrap();
    assert_eq!(words(&b), "new words", "{way}");
  }
}
