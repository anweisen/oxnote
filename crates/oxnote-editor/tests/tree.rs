//! Creating, renaming, moving and deleting pages, sections and groups.

use oxnote_core::*;
use oxnote_editor::{Editor, EditorError, PointerKind, Sample, Tool, TreeEdit, TreeFacts};
use oxnote_store::{
  ConflictKind, FOLDER_FORMAT, MemoryInstallation, MemoryStorage, Op, Storage, Store, StoreError, into_ops,
};
use uuid::Uuid;

type Ed = Editor<MemoryStorage>;

const S1: SectionId = SectionId(Uuid::from_u128(101));
const S2: SectionId = SectionId(Uuid::from_u128(102));
const S3: SectionId = SectionId(Uuid::from_u128(103));
const GROUP: SectionGroupId = SectionGroupId(Uuid::from_u128(200));

fn page(n: u128) -> PageId {
  PageId(Uuid::from_u128(n))
}

fn section(id: SectionId, name: &str, pages: &[(u128, u8)]) -> SectionEntry {
  let pages = pages.iter().map(|&(n, level)| Page {
    id: page(n),
    level,
    ..Page::new(n.to_string())
  });
  SectionEntry::Section(Section {
    id,
    name: name.into(),
    color: None,
    pages: pages.collect(),
  })
}

/// Section S1 with the pages 1, 2 (with the subpages 3 and 4, the latter below 3), 5; a group with S2 (page 6) and the
/// empty S3.
fn folder() -> MemoryStorage {
  let mut nb = Notebook::new("n");
  nb.entries = vec![
    section(S1, "S1", &[(1, 0), (2, 0), (3, 1), (4, 2), (5, 0)]),
    SectionEntry::Group(SectionGroup {
      id: GROUP,
      name: "G".into(),
      entries: vec![section(S2, "S2", &[(6, 0)]), section(S3, "S3", &[])],
    }),
  ];
  let mut store = Store::create(MemoryStorage::new(), nb.id, Uuid::from_u128(1)).unwrap();
  store.apply(into_ops(nb), 0).unwrap();
  store.into_storage()
}

fn open(folder: MemoryStorage, device: u128) -> Ed {
  let mut ed = Editor::new(Store::open(folder, Uuid::from_u128(device)).unwrap());
  ed.tick(1_000).unwrap();
  ed.open_page(page(2)).unwrap();
  ed
}

fn editor() -> Ed {
  open(folder(), 1)
}

fn two() -> (Ed, Ed) {
  let files = folder();
  (open(files.clone(), 1), open(files, 2))
}

fn sync(from: &Ed, to: &mut Ed) {
  let files = from.store().unwrap().storage().clone();
  let storage = to.store_mut().unwrap().storage_mut();
  for (path, data) in files.files() {
    if storage.files().get(path).is_none_or(|old| old.len() < data.len()) {
      storage.put(path, data.clone());
    }
  }
  to.refresh().unwrap();
}

fn exchange(a: &mut Ed, b: &mut Ed) {
  sync(a, b);
  sync(b, a);
  assert_eq!(a.notebook(), b.notebook());
  replays(a);
}

/// The log says what the editor shows.
fn replays(ed: &Ed) {
  let files = ed.store().unwrap().storage().clone();
  let fresh = Store::open(files, Uuid::from_u128(99)).unwrap();
  assert_eq!(fresh.notebook(), ed.notebook());
}

/// `title@level` of the pages of a section; new pages have no title.
fn pages(ed: &Ed, id: SectionId) -> Vec<String> {
  let index = ed.index();
  let sections = index.sections();
  let s = sections.into_iter().find(|(_, s)| s.id == id).unwrap().1;
  s.pages.iter().map(|p| format!("{}@{}", p.title, p.level)).collect()
}

fn ids(ed: &Ed, id: SectionId) -> Vec<PageId> {
  let index = ed.index();
  let sections = index.sections();
  let s = sections.into_iter().find(|(_, s)| s.id == id).unwrap().1;
  s.pages.iter().map(|p| p.id).collect()
}

fn new_page(ed: &mut Ed, edit: TreeEdit, title: &str) -> PageId {
  let id = ed.tree_edit(edit).unwrap();
  rename(ed, id, title);
  PageId(id)
}

fn rename(ed: &mut Ed, id: Uuid, name: &str) {
  let name = name.into();
  assert_eq!(ed.tree_edit(TreeEdit::Rename { id, name }).unwrap(), id);
}

fn delete(ed: &mut Ed, id: Uuid) {
  assert_eq!(ed.tree_edit(TreeEdit::Delete(id)).unwrap(), id);
}

fn draw(ed: &mut Ed, y: f32) {
  ed.set_tool(Tool::Pen).unwrap();
  press(ed, y);
  ed.pointer_up().unwrap();
}

fn press(ed: &mut Ed, y: f32) {
  ed.pointer_down(PointerKind::Mouse, Sample::new(10.0, y, 0)).unwrap();
  ed.pointer_move(&[Sample::new(40.0, y + 5.0, 16)]).unwrap();
}

fn strokes(ed: &Ed, id: PageId) -> usize {
  ed.index().page(id).unwrap().counts.strokes
}

fn op_count(ed: &Ed) -> u64 {
  ed.store().unwrap().op_count()
}

#[test]
fn a_page_goes_after_the_subpages_of_the_one_before() {
  let mut ed = editor();
  let id = new_page(&mut ed, TreeEdit::NewPageAfter(page(2)), "new");
  assert_eq!(pages(&ed, S1), ["1@0", "2@0", "3@1", "4@2", "new@0", "5@0"]);
  assert_eq!(ed.page_id(), Some(page(2)), "the host opens it");
  let index = ed.index();
  let made = index.page(id).unwrap();
  assert_eq!((made.created_ms, made.modified_ms), (Some(1_000), Some(1_000)));
  new_page(&mut ed, TreeEdit::NewPageAfter(page(3)), "sibling");
  new_page(&mut ed, TreeEdit::NewSubpage(page(2)), "sub");
  new_page(&mut ed, TreeEdit::NewPage(S1), "last");
  assert_eq!(
    pages(&ed, S1),
    [
      "1@0",
      "2@0",
      "3@1",
      "4@2",
      "sibling@1",
      "sub@1",
      "new@0",
      "5@0",
      "last@0"
    ]
  );
  replays(&ed);
}

#[test]
fn a_new_page_can_be_opened_and_written_on() {
  let mut ed = editor();
  let id = PageId(ed.tree_edit(TreeEdit::NewPage(S3)).unwrap());
  ed.open_page(id).unwrap();
  draw(&mut ed, 10.0);
  assert_eq!(strokes(&ed, id), 1);
  assert!(ed.undo().unwrap());
  assert_eq!(strokes(&ed, id), 0);
  replays(&ed);
}

#[test]
fn many_pages_after_the_same_one() {
  let mut ed = editor();
  for i in 0..200 {
    new_page(&mut ed, TreeEdit::NewPageAfter(page(1)), &format!("n{i}"));
  }
  let mut want = vec!["1@0".to_string()];
  want.extend((0..200).rev().map(|i| format!("n{i}@0")));
  want.extend(["2@0", "3@1", "4@2", "5@0"].map(String::from));
  assert_eq!(pages(&ed, S1), want);
  let longest = ed.meta().pages.values().map(|p| p.pos.len()).max().unwrap();
  assert!(longest < 48, "{longest}");
}

#[test]
fn two_devices_create_pages_at_the_same_place() {
  let (mut a, mut b) = two();
  let x = new_page(&mut a, TreeEdit::NewPageAfter(page(2)), "a");
  let y = new_page(&mut b, TreeEdit::NewPageAfter(page(2)), "b");
  exchange(&mut a, &mut b);
  assert_eq!(
    a.meta().pages[&x].pos,
    a.meta().pages[&y].pos,
    "nothing tells them apart"
  );
  let (first, second) = (x.min(y), x.max(y));
  assert_eq!(
    ids(&a, S1),
    [1, 2, 3, 4]
      .map(page)
      .into_iter()
      .chain([first, second, page(5)])
      .collect::<Vec<_>>()
  );
  // between two pages with the same key
  let between = new_page(&mut a, TreeEdit::NewPageAfter(first), "between");
  let sub = new_page(&mut a, TreeEdit::NewSubpage(first), "sub");
  exchange(&mut a, &mut b);
  let want = [1, 2, 3, 4]
    .map(page)
    .into_iter()
    .chain([first, sub, between, second, page(5)]);
  assert_eq!(ids(&b, S1), want.collect::<Vec<_>>());
}

#[test]
fn two_devices_append_and_create_sections() {
  let (mut a, mut b) = two();
  let section = |name: &str| TreeEdit::NewSection {
    parent: None,
    after: Some(S1.0),
    name: name.into(),
  };
  for (ed, name) in [(&mut a, "a"), (&mut b, "b")] {
    ed.tree_edit(TreeEdit::NewPage(S3)).unwrap();
    ed.tree_edit(section(name)).unwrap();
  }
  exchange(&mut a, &mut b);
  assert_eq!(pages(&a, S3).len(), 2);
  a.tree_edit(section("between")).unwrap();
  let first = match &a.index().entries[1] {
    IndexEntry::Section(s) => (s.id, s.name.clone()),
    IndexEntry::Group(_) => unreachable!(),
  };
  assert_eq!(first.1, "between");
  let second = a.index().entries[2].clone();
  let IndexEntry::Section(second) = second else {
    unreachable!()
  };
  let after = Some(second.id.0);
  let name = "after the second".to_string();
  a.tree_edit(TreeEdit::NewSection {
    parent: None,
    after,
    name,
  })
  .unwrap();
  exchange(&mut a, &mut b);
  let names: Vec<_> = b.index().sections().iter().map(|(_, s)| s.name.clone()).collect();
  assert_eq!(names.len(), 7);
  assert_eq!((&*names[1], &*names[3]), ("between", "after the second"));
}

#[test]
fn rename_trims_and_refuses_an_empty_section_name() {
  let mut ed = editor();
  ed.take_delta();
  rename(&mut ed, page(2).0, "  Title \n");
  assert!(ed.take_delta().reload, "the canvas draws the title");
  assert_eq!(ed.page().unwrap().title, "Title");
  assert_eq!(ed.page().unwrap().modified_ms, Some(1_000));
  let written = op_count(&ed);
  rename(&mut ed, page(2).0, "Title");
  assert_eq!(op_count(&ed), written, "nothing to write");
  rename(&mut ed, page(1).0, "other");
  assert!(!ed.take_delta().reload);
  rename(&mut ed, page(2).0, " ");
  assert_eq!(ed.page().unwrap().title, "");
  rename(&mut ed, S1.0, " Maths ");
  rename(&mut ed, GROUP.0, "Term");
  assert_eq!(ed.meta().entries[&S1.0].name, "Maths");
  assert_eq!(ed.meta().entries[&GROUP.0].name, "Term");
  let written = op_count(&ed);
  for id in [S1.0, GROUP.0] {
    let name = " ".to_string();
    let refused = ed.tree_edit(TreeEdit::Rename { id, name });
    assert!(matches!(refused, Err(EditorError::EmptyName)));
  }
  let (parent, name) = (None, String::new());
  let refused = ed.tree_edit(TreeEdit::NewGroup { parent, name });
  assert!(matches!(refused, Err(EditorError::EmptyName)));
  assert_eq!(op_count(&ed), written);
  replays(&ed);
}

#[test]
fn two_devices_rename_the_same_page() {
  let (mut a, mut b) = two();
  rename(&mut a, page(1).0, "from a");
  rename(&mut b, page(1).0, "from b");
  exchange(&mut a, &mut b);
  assert_eq!(pages(&a, S1)[0], "from b@0", "the later one in the order of all logs");
  let conflicts = a.store().unwrap().sync_status().conflicts;
  assert_eq!(conflicts.len(), 1, "{conflicts:?}");
  assert_eq!(conflicts[0].kind, ConflictKind::Overwritten);
}

#[test]
fn indent_and_outdent_take_the_subpages_along() {
  let mut ed = editor();
  let first = ed.tree_edit(TreeEdit::Indent(page(1)));
  assert!(matches!(first, Err(EditorError::CannotIndent)));
  let below_its_parent = ed.tree_edit(TreeEdit::Indent(page(3)));
  assert!(matches!(below_its_parent, Err(EditorError::CannotIndent)));
  let top = ed.tree_edit(TreeEdit::Outdent(page(2)));
  assert!(matches!(top, Err(EditorError::CannotOutdent)));
  assert_eq!(ed.tree_edit(TreeEdit::Indent(page(2))).unwrap(), page(2).0);
  assert_eq!(pages(&ed, S1), ["1@0", "2@1", "3@2", "4@3", "5@0"]);
  ed.tree_edit(TreeEdit::Outdent(page(3))).unwrap();
  assert_eq!(pages(&ed, S1), ["1@0", "2@1", "3@1", "4@2", "5@0"]);
  ed.tree_edit(TreeEdit::Outdent(page(2))).unwrap();
  assert_eq!(pages(&ed, S1), ["1@0", "2@0", "3@1", "4@2", "5@0"]);
  assert_eq!(ed.page_id(), Some(page(2)));
  replays(&ed);
}

#[test]
fn sections_and_groups_go_where_they_are_asked_for() {
  let mut ed = editor();
  let new = |parent, after: Option<SectionId>, name: &str| TreeEdit::NewSection {
    parent,
    after: after.map(|s| s.0),
    name: name.into(),
  };
  let inner = ed.tree_edit(TreeEdit::NewGroup {
    parent: Some(GROUP),
    name: " H ".into(),
  });
  let inner = SectionGroupId(inner.unwrap());
  ed.tree_edit(new(Some(GROUP), Some(S2), "x")).unwrap();
  ed.tree_edit(new(Some(inner), None, "y")).unwrap();
  ed.tree_edit(new(None, None, "z")).unwrap();
  let paths: Vec<_> = ed
    .index()
    .sections()
    .iter()
    .map(|(g, s)| format!("{}/{}", g.join("/"), s.name))
    .collect();
  assert_eq!(paths, ["/S1", "G/S2", "G/x", "G/S3", "G/H/y", "/z"]);
  // S1 is not in the group, a section holds no sections
  for wrong in [
    new(Some(GROUP), Some(S1), "w"),
    new(Some(SectionGroupId(S1.0)), None, "w"),
  ] {
    assert!(matches!(ed.tree_edit(wrong), Err(EditorError::NoSuchEntry(_))));
  }
  replays(&ed);
}

#[test]
fn groups_are_never_made_where_nobody_sees_them() {
  let mut ed = editor();
  let mut parent = None;
  let refused = loop {
    let name = "g".to_string();
    match ed.tree_edit(TreeEdit::NewGroup { parent, name }) {
      Ok(id) => parent = Some(SectionGroupId(id)),
      Err(e) => break e,
    }
  };
  assert!(matches!(refused, EditorError::TooDeep));
  let (name, after) = ("deep".to_string(), None);
  ed.tree_edit(TreeEdit::NewSection { parent, after, name }).unwrap();
  assert!(ed.index().sections().iter().any(|(_, s)| s.name == "deep"));
}

#[test]
fn deleting_the_open_page_opens_a_neighbour() {
  let mut ed = editor();
  delete(&mut ed, page(1).0);
  assert_eq!(ed.page_id(), Some(page(2)), "another page stays open");
  ed.take_delta();
  delete(&mut ed, page(2).0);
  assert_eq!(pages(&ed, S1), ["5@0"], "with its subpages");
  assert_eq!(ed.page_id(), Some(page(5)));
  assert!(ed.take_delta().reload);
  let last = new_page(&mut ed, TreeEdit::NewPage(S1), "last");
  ed.open_page(last).unwrap();
  delete(&mut ed, last.0);
  assert_eq!(ed.page_id(), Some(page(5)), "the one before, in the same section");
  delete(&mut ed, page(5).0);
  assert_eq!(ed.page_id(), Some(page(6)), "in another section");
  // the last one: the section stays, empty
  delete(&mut ed, page(6).0);
  assert_eq!(ed.page_id(), None);
  assert!(ed.page().is_none());
  assert_eq!(ed.index().sections().len(), 3);
  assert!(matches!(
    ed.pointer_down(PointerKind::Mouse, Sample::new(0.0, 0.0, 0)),
    Err(EditorError::NoPage)
  ));
  assert_eq!(ed.selection_bounds().unwrap(), None);
  assert!(!ed.undo().unwrap());
  let id = PageId(ed.tree_edit(TreeEdit::NewPage(S1)).unwrap());
  ed.open_page(id).unwrap();
  draw(&mut ed, 10.0);
  assert_eq!(strokes(&ed, id), 1);
  replays(&ed);
}

#[test]
fn deleting_a_group_takes_all_in_it() {
  let mut ed = editor();
  ed.open_page(page(6)).unwrap();
  draw(&mut ed, 10.0);
  delete(&mut ed, GROUP.0);
  assert_eq!(ed.index().entries.len(), 1);
  assert_eq!(ed.page_id(), Some(page(5)));
  for gone in [GROUP.0, S2.0, S3.0, page(6).0] {
    assert!(matches!(
      ed.tree_edit(TreeEdit::Delete(gone)),
      Err(EditorError::NoSuchEntry(_))
    ));
    assert!(matches!(ed.tree_facts(gone), Err(EditorError::NoSuchEntry(_))));
  }
  assert!(matches!(
    ed.tree_edit(TreeEdit::NewPage(S3)),
    Err(EditorError::NoSuchEntry(_))
  ));
  assert!(matches!(
    ed.tree_edit(TreeEdit::NewPageAfter(page(6))),
    Err(EditorError::NoSuchEntry(_))
  ));
  assert!(!ed.can_undo(), "nobody would see it");
  replays(&ed);
}

#[test]
fn facts_count_what_a_delete_takes() {
  let mut ed = editor();
  draw(&mut ed, 10.0);
  ed.open_page(page(4)).unwrap();
  draw(&mut ed, 10.0);
  draw(&mut ed, 30.0);
  ed.open_page(page(6)).unwrap();
  draw(&mut ed, 10.0);
  let facts = |id| {
    let TreeFacts {
      pages,
      strokes,
      sections,
      ..
    } = ed.tree_facts(id).unwrap();
    (pages, strokes, sections)
  };
  assert_eq!(facts(page(1).0), (1, 0, 0));
  assert_eq!(facts(page(2).0), (3, 3, 0));
  assert_eq!(facts(page(4).0), (1, 2, 0));
  assert_eq!(facts(S1.0), (5, 3, 1));
  assert_eq!(facts(S3.0), (0, 0, 1));
  assert_eq!(facts(GROUP.0), (1, 1, 2));
  let unknown = Uuid::from_u128(77);
  assert!(matches!(ed.tree_facts(unknown), Err(EditorError::NoSuchEntry(id)) if id == unknown));
}

#[test]
fn typed_text_and_a_running_stroke_are_kept() {
  let mut ed = editor();
  ed.set_tool(Tool::Text).unwrap();
  ed.text_click(Point::new(100.0, 100.0)).unwrap();
  ed.text_insert("typed").unwrap();
  ed.tree_edit(TreeEdit::NewPageAfter(page(2))).unwrap();
  assert!(ed.text_caret().is_none());
  assert_eq!(ed.index().page(page(2)).unwrap().counts.text, 1);
  ed.set_tool(Tool::Pen).unwrap();
  press(&mut ed, 10.0);
  rename(&mut ed, page(1).0, "x");
  assert!(!ed.in_gesture());
  assert_eq!(strokes(&ed, page(2)), 1);
  // the rest of the gesture finds nothing to do
  ed.pointer_move(&[Sample::new(60.0, 20.0, 32)]).unwrap();
  ed.pointer_up().unwrap();
  assert_eq!(strokes(&ed, page(2)), 1);
  // an eraser's strokes stay one undo step
  ed.set_tool(Tool::Eraser).unwrap();
  ed.pointer_down(PointerKind::Mouse, Sample::new(10.0, 10.0, 0)).unwrap();
  assert_eq!(strokes(&ed, page(2)), 0);
  delete(&mut ed, page(5).0);
  assert!(ed.undo().unwrap());
  assert_eq!(strokes(&ed, page(2)), 1);
  assert!(ed.undo().unwrap() && ed.undo().unwrap());
  let counts = ed.index().page(page(2)).unwrap().counts;
  assert_eq!((counts.strokes, counts.text), (0, 0));
}

#[test]
fn undo_skips_what_is_on_a_deleted_page() {
  let mut ed = editor();
  draw(&mut ed, 10.0);
  ed.open_page(page(1)).unwrap();
  draw(&mut ed, 10.0);
  draw(&mut ed, 30.0);
  ed.open_page(page(2)).unwrap();
  draw(&mut ed, 30.0);
  ed.open_page(page(1)).unwrap();
  draw(&mut ed, 50.0);
  ed.undo().unwrap();
  assert_eq!((ed.undo_len(), ed.redo_len()), (4, 1));
  delete(&mut ed, page(1).0);
  assert_eq!((ed.undo_len(), ed.redo_len()), (2, 0));
  assert_eq!(ed.page_id(), Some(page(2)));
  assert!(ed.undo().unwrap());
  assert_eq!(strokes(&ed, page(2)), 1);
  assert!(ed.undo().unwrap());
  assert_eq!(strokes(&ed, page(2)), 0);
  assert!(ed.redo().unwrap() && ed.redo().unwrap());
  assert_eq!(strokes(&ed, page(2)), 2);
  replays(&ed);
}

#[test]
fn a_page_deleted_while_another_device_writes_on_it() {
  let (mut a, mut b) = two();
  draw(&mut b, 10.0);
  draw(&mut b, 30.0);
  b.set_tool(Tool::Text).unwrap();
  b.text_click(Point::new(300.0, 300.0)).unwrap();
  b.text_insert("typed").unwrap();
  delete(&mut a, page(2).0);
  exchange(&mut a, &mut b);
  assert_eq!(pages(&b, S1), ["1@0", "5@0"]);
  assert!(b.page().is_none());
  let conflicts = b.store().unwrap().sync_status().conflicts;
  assert!(
    conflicts.iter().any(|c| c.kind == ConflictKind::DeleteWon),
    "{conflicts:?}"
  );
  // commands go on, what is open is up to the host
  let id = PageId(b.tree_edit(TreeEdit::NewPageAfter(page(1))).unwrap());
  let gone = b.tree_edit(TreeEdit::NewPageAfter(page(2)));
  assert!(matches!(gone, Err(EditorError::NoSuchEntry(_))));
  b.open_page(id).unwrap();
  draw(&mut b, 10.0);
  assert_eq!(strokes(&b, id), 1);
  while b.can_undo() {
    b.undo().unwrap();
  }
  assert_eq!(strokes(&b, id), 0);
  while b.can_redo() {
    b.redo().unwrap();
  }
  assert_eq!(strokes(&b, id), 1);
  exchange(&mut a, &mut b);
  assert_eq!(pages(&a, S1), ["1@0", "@0", "5@0"]);
}

#[test]
fn a_subpage_made_below_a_page_that_is_deleted_elsewhere_stays() {
  let (mut a, mut b) = two();
  delete(&mut a, page(2).0);
  new_page(&mut b, TreeEdit::NewSubpage(page(2)), "sub");
  exchange(&mut a, &mut b);
  assert_eq!(pages(&a, S1), ["1@0", "sub@1", "5@0"]);
  // a level without a parent on it can still be left
  let mut deep = editor();
  let up = Op::UpdatePage {
    id: page(3),
    title: None,
    level: Some(0),
    section: None,
    pos: None,
    modified_ms: None,
  };
  deep.store_mut().unwrap().apply(vec![up], 0).unwrap();
  deep.refresh().unwrap();
  assert_eq!(pages(&deep, S1), ["1@0", "2@0", "3@0", "4@2", "5@0"]);
  assert!(matches!(
    deep.tree_edit(TreeEdit::Indent(page(4))),
    Err(EditorError::CannotIndent)
  ));
  deep.tree_edit(TreeEdit::Outdent(page(4))).unwrap();
  assert_eq!(pages(&deep, S1)[3], "4@1");
}

#[test]
fn a_onenote_file_is_refused() {
  let mut nb = Notebook::new("n");
  nb.entries = vec![section(S1, "S1", &[(1, 0)])];
  let mut ed: Ed = Editor::without_store(&nb);
  assert!(matches!(
    ed.tree_edit(TreeEdit::NewPage(S1)),
    Err(EditorError::ReadOnly)
  ));
  assert_eq!(ed.tree_facts(S1.0).unwrap().pages, 1);
}

#[test]
fn undo_skips_a_pdf_inserted_on_a_deleted_page() {
  let mut ed = editor();
  draw(&mut ed, 10.0);
  ed.open_page(page(1)).unwrap();
  let pdf = oxnote_pdf::testpdf::lecture_v1();
  ed.insert_pdf(&pdf, Point::ZERO, Default::default()).unwrap();
  draw(&mut ed, 20.0);
  delete(&mut ed, S1.0);
  assert_eq!((ed.undo_len(), ed.redo_len()), (0, 0));
  let mut ed = editor();
  draw(&mut ed, 10.0);
  ed.open_page(page(1)).unwrap();
  ed.insert_pdf(&pdf, Point::ZERO, Default::default()).unwrap();
  draw(&mut ed, 20.0);
  delete(&mut ed, page(1).0);
  assert_eq!(ed.undo_len(), 1, "no step is left with only the document");
  assert!(ed.undo().unwrap());
  assert_eq!(strokes(&ed, page(2)), 0);
}

/// `b` has the only text box and a selection on a page that `a` deletes with `gone`.
fn hidden_by(gone: Uuid, open: u128, meanwhile: impl Fn(&mut Ed)) -> (Ed, Ed) {
  let (mut a, mut b) = two();
  b.open_page(page(open)).unwrap();
  draw(&mut b, 10.0);
  draw(&mut b, 30.0);
  b.undo().unwrap();
  b.set_tool(Tool::Lasso).unwrap();
  b.tap_select(Point::new(25.0, 12.0)).unwrap();
  assert_eq!(b.selection().len(), 1);
  meanwhile(&mut b);
  delete(&mut a, gone);
  sync(&a, &mut b);
  (a, b)
}

#[test]
fn the_open_page_closes_when_another_device_deletes_what_it_is_in() {
  for (gone, open) in [(S1.0, 2), (S2.0, 6), (GROUP.0, 6), (page(2).0, 2)] {
    let (mut a, mut b) = hidden_by(gone, open, |_| ());
    assert_eq!(b.page_id(), None);
    assert!(b.page().is_none() && b.page_snapshot().is_none());
    assert!(b.selection().is_empty());
    assert!(b.take_delta().reload);
    assert_eq!((b.undo_len(), b.redo_len()), (0, 0));
    let written = op_count(&b);
    for kind in [PointerKind::Mouse, PointerKind::Eraser] {
      b.set_tool(Tool::Pen).unwrap();
      assert!(matches!(
        b.pointer_down(kind, Sample::new(10.0, 10.0, 0)),
        Err(EditorError::NoPage)
      ));
      b.pointer_up().unwrap();
    }
    assert!(matches!(b.text_click(Point::ZERO), Err(EditorError::NoPage)));
    let png = b"\x89PNG\r\n\x1a\n0123456789";
    assert!(matches!(
      b.insert_image(png, (4, 4), Point::ZERO, 10.0, None),
      Err(EditorError::NoPage)
    ));
    assert!(!b.undo().unwrap() && !b.redo().unwrap());
    assert!(
      matches!(b.open_page(page(open)), Err(EditorError::NoSuchPage(_))),
      "nor does it open again"
    );
    assert_eq!(op_count(&b), written);
    b.open_page(page(if open == 6 { 1 } else { 6 })).unwrap();
    exchange(&mut a, &mut b);
  }
}

#[test]
fn a_gesture_or_text_on_a_page_deleted_elsewhere_writes_nothing_more() {
  let meanwhile: [fn(&mut Ed); 4] = [
    |ed| {
      ed.set_tool(Tool::Pen).unwrap();
      press(ed, 60.0);
    },
    |ed| {
      ed.set_tool(Tool::Eraser).unwrap();
      ed.pointer_down(PointerKind::Mouse, Sample::new(10.0, 10.0, 0)).unwrap();
    },
    |ed| ed.pointer_down(PointerKind::Mouse, Sample::new(25.0, 12.0, 0)).unwrap(),
    |ed| {
      ed.set_tool(Tool::Text).unwrap();
      ed.text_click(Point::new(300.0, 300.0)).unwrap();
      ed.text_insert("typed").unwrap();
    },
  ];
  for meanwhile in meanwhile {
    let (_, mut b) = hidden_by(GROUP.0, 6, meanwhile);
    assert!(!b.in_gesture() && b.text_caret().is_none() && !b.needs_tick());
    let written = op_count(&b);
    b.pointer_move(&[Sample::new(90.0, 90.0, 32)]).unwrap();
    b.pointer_up().unwrap();
    b.tick(9_000).unwrap();
    b.text_blur().unwrap();
    assert!(!b.can_undo());
    assert_eq!(op_count(&b), written);
  }
}

#[test]
fn undo_skips_a_page_that_another_device_deleted() {
  let (mut a, mut b) = two();
  draw(&mut b, 10.0);
  b.open_page(page(6)).unwrap();
  draw(&mut b, 10.0);
  b.open_page(page(1)).unwrap();
  draw(&mut b, 10.0);
  delete(&mut a, GROUP.0);
  sync(&a, &mut b);
  assert_eq!((b.page_id(), b.undo_len()), (Some(page(1)), 2));
  assert!(b.undo().unwrap() && b.undo().unwrap());
  assert_eq!((strokes(&b, page(1)), strokes(&b, page(2))), (0, 0));
}

fn revision(ed: &Ed, id: Uuid) -> u64 {
  ed.tree_facts(id).unwrap().revision
}

#[test]
fn a_delete_waits_for_a_new_answer_when_what_goes_changed() {
  type Edit = fn(&mut Ed);
  let changes: [(Edit, bool); 9] = [
    (|a| rename(a, page(3).0, "New"), true),
    (|a| _ = a.tree_edit(TreeEdit::NewSubpage(page(2))).unwrap(), true),
    (|a| delete(a, page(4).0), true),
    (|a| _ = a.tree_edit(TreeEdit::Outdent(page(3))).unwrap(), true),
    (
      |a| {
        a.open_page(page(3)).unwrap();
        draw(a, 10.0);
      },
      true,
    ),
    (|a| delete(a, page(2).0), true),
    (|a| delete(a, S1.0), true),
    // not among what goes
    (|a| rename(a, page(1).0, "New"), false),
    (|a| delete(a, GROUP.0), false),
  ];
  for (i, (change, refused)) in changes.into_iter().enumerate() {
    let (mut a, mut b) = two();
    let asked = revision(&b, page(2).0);
    assert_eq!(asked, revision(&a, page(2).0));
    change(&mut a);
    sync(&a, &mut b);
    let written = op_count(&b);
    let done = b.delete_unchanged(page(2).0, asked);
    assert_eq!(matches!(done, Err(EditorError::Changed)), refused, "{i}: {done:?}");
    assert_eq!(op_count(&b) == written, refused, "{i}");
    assert_eq!(done.is_ok(), !refused, "{i}");
  }
}

#[test]
fn a_new_name_of_a_group_inside_is_another_answer() {
  let (mut a, _) = two();
  let inner = a
    .tree_edit(TreeEdit::NewGroup {
      parent: Some(GROUP),
      name: "Inner".into(),
    })
    .unwrap();
  let before = a.tree_facts(GROUP.0).unwrap();
  assert_eq!(before.sections, 2);
  rename(&mut a, inner, "Other");
  assert_ne!(a.tree_facts(GROUP.0).unwrap().revision, before.revision);
}

#[test]
fn what_is_typed_and_drawn_counts_once_settled() {
  let (mut a, _) = two();
  a.open_page(page(1)).unwrap();
  a.set_tool(Tool::Pen).unwrap();
  press(&mut a, 10.0);
  let before = a.tree_facts(page(1).0).unwrap();
  a.settle().unwrap();
  let after = a.tree_facts(page(1).0).unwrap();
  assert_eq!(after.strokes, before.strokes + 1);
  assert_ne!(after.revision, before.revision);
  a.delete_unchanged(page(1).0, after.revision).unwrap();
}

/// Everything the tree shows, and where.
fn tree<C: Storage>(store: &Store<MemoryStorage, C>) -> String {
  format!("{:?}", store.index())
}

/// A folder in which pages 2 and 7 to 9 have one order key, as after inserts of four devices at one place: a page made
/// after the first of them gives the others new ones.
fn crowded(files: MemoryStorage) -> MemoryStorage {
  let mut store = Store::open(files, Uuid::from_u128(1)).unwrap();
  let pos = store.meta().pages[&page(2)].pos.clone();
  let new = |n: u128| Op::CreatePage {
    id: page(n),
    section: S1,
    pos: pos.clone(),
    title: n.to_string(),
    level: 0,
    created_ms: None,
    modified_ms: None,
    author: None,
    background: None,
  };
  store.apply([7, 8, 9].map(new).into(), 0).unwrap();
  let entry = store.meta().entries[&S1.0].pos.clone();
  let new = |n: u128| Op::CreateSection {
    id: SectionId(Uuid::from_u128(n)),
    parent: None,
    pos: entry.clone(),
    name: n.to_string(),
    color: None,
  };
  store.apply([111, 112].map(new).into(), 0).unwrap();
  store.into_storage()
}

/// Cuts off what `command` writes after every byte: after a restart, and for another device that reads it while it
/// arrives, all of it is done or nothing.
fn cut_off_anywhere(ed: Ed, command: TreeEdit) {
  let (me, other) = (Uuid::from_u128(1), Uuid::from_u128(2));
  let mut ed = ed;
  let before = ed.store().unwrap().storage().clone();
  ed.tree_edit(command.clone()).unwrap();
  let after = ed.store().unwrap().storage().clone();
  let grown = |(p, b): &(&String, &Vec<u8>)| before.files().get(*p) != Some(b);
  let changed: Vec<_> = after.files().iter().filter(grown).collect();
  let [(log, bytes)] = changed[..] else {
    panic!("{command:?} writes one file")
  };
  let had = before.files()[log].len();
  let open = |files: &MemoryStorage, device| Store::open(files.clone(), device).unwrap();
  let [old, new] = [&before, &after].map(|files| tree(&open(files, other)));
  assert_ne!(old, new);
  for end in had..=bytes.len() {
    let mut cut = before.clone();
    cut.put(log, bytes[..end].to_vec());
    let whole = |shown: String, who: &str| {
      let done = match shown == new {
        true => true,
        false if shown == old => false,
        false => panic!("{command:?}, {who} at {end} of {had}..{}: half done", bytes.len()),
      };
      assert!(
        done == (end == bytes.len()) || end + 1 == bytes.len(),
        "{command:?} {end}"
      );
      done
    };
    // this device after a restart, which goes on writing
    let mut own = open(&cut, me);
    whole(tree(&own), "restarted");
    own
      .apply(
        vec![Op::SetNotebook {
          name: Some("x".into()),
          color: None,
        }],
        5,
      )
      .unwrap();
    let again = open(own.storage(), me);
    assert_eq!(tree(&again), tree(&own));
    // another one that reads it while it arrives, and with its snapshot of that
    let mut reader = Store::open(before.clone(), other)
      .unwrap()
      .with_cache(MemoryStorage::new());
    reader.storage_mut().put(log, bytes[..end].to_vec());
    reader.refresh().unwrap();
    whole(tree(&reader), "read");
    reader.write_snapshot().unwrap();
    let cache = reader.cache().unwrap().clone();
    let mut late = Store::open_with_cache(cut, cache, other).unwrap();
    for reader in [&mut reader, &mut late] {
      whole(tree(reader), "read again");
      reader.storage_mut().put(log, bytes.clone());
      reader.refresh().unwrap();
      assert_eq!(tree(reader), new);
    }
  }
}

#[test]
fn a_delete_cut_off_is_done_or_not() {
  // with the subpages 3 and 4
  cut_off_anywhere(editor(), TreeEdit::Delete(page(2).0));
  cut_off_anywhere(editor(), TreeEdit::Delete(S1.0));
  cut_off_anywhere(editor(), TreeEdit::Delete(GROUP.0));
}

#[test]
fn an_outdent_cut_off_is_done_or_not() {
  cut_off_anywhere(editor(), TreeEdit::Outdent(page(3)));
}

#[test]
fn an_indent_cut_off_is_done_or_not() {
  let mut ed = editor();
  ed.tree_edit(TreeEdit::Outdent(page(3))).unwrap();
  cut_off_anywhere(ed, TreeEdit::Indent(page(3)));
}

#[test]
fn new_keys_cut_off_are_all_there_or_none() {
  let ed = || open(crowded(folder()), 1);
  cut_off_anywhere(ed(), TreeEdit::NewPageAfter(page(7)));
  cut_off_anywhere(ed(), TreeEdit::NewSubpage(page(7)));
}

#[test]
fn new_keys_of_sections_cut_off_are_all_there_or_none() {
  let section = TreeEdit::NewSection {
    parent: None,
    after: Some(S1.0),
    name: "New".into(),
  };
  cut_off_anywhere(open(crowded(folder()), 1), section);
}

#[test]
fn a_command_writes_the_same_every_time() {
  let log = |_| {
    let mut ed = editor();
    delete(&mut ed, page(2).0);
    let files = ed.store().unwrap().storage().files().clone();
    let log = files.into_iter().filter(|(p, _)| p.starts_with("log/"));
    log.map(|(_, b)| String::from_utf8(b).unwrap()).collect::<String>()
  };
  let lines: Vec<_> = (0..8).map(log).map(|l| l.lines().last().unwrap().to_string()).collect();
  assert!(lines.iter().all(|l| *l == lines[0]), "{lines:#?}");
}

#[test]
fn a_page_whose_log_is_only_away_stays_open() {
  let mut c = open(folder(), 3);
  let new = TreeEdit::NewSection {
    parent: None,
    after: None,
    name: "From c".into(),
  };
  let section = SectionId(c.tree_edit(new).unwrap());
  let id = PageId(c.tree_edit(TreeEdit::NewPage(section)).unwrap());
  let mut b = open(folder(), 2);
  sync(&c, &mut b);
  b.open_page(id).unwrap();
  b.set_tool(Tool::Text).unwrap();
  b.text_click(Point::new(10.0, 10.0)).unwrap();
  b.text_insert("kept").unwrap();
  // a sync client took the file off the disk, and something older of another device has all read anew
  let mut d = open(folder(), 4);
  rename(&mut d, page(1).0, "From d");
  let late = d.store().unwrap().storage().files().clone();
  let dir = format!("log/{}", Uuid::from_u128(3));
  let files = b.store_mut().unwrap().storage_mut();
  let log = files.delete(&format!("{dir}/00000000.jsonl")).unwrap();
  files.put(&format!("{dir}/.00000000.jsonl.icloud"), Vec::new());
  let late = late
    .into_iter()
    .filter(|(p, _)| p.contains(&Uuid::from_u128(4).to_string()));
  late.for_each(|(path, data)| files.put(&path, data));
  b.refresh().unwrap();
  assert_eq!((b.page_id(), b.page().is_some()), (Some(id), false));
  let files = b.store_mut().unwrap().storage_mut();
  files.delete(&format!("{dir}/.00000000.jsonl.icloud"));
  files.put(&format!("{dir}/00000000.jsonl"), log);
  b.refresh().unwrap();
  b.text_blur().unwrap();
  assert_eq!(b.page().unwrap().blocks.len(), 1);
}

/// A page that device `by` made in a section of its own, in the folder of both.
fn page_by(by: &mut Ed) -> PageId {
  let new = TreeEdit::NewSection {
    parent: None,
    after: None,
    name: "Its own".into(),
  };
  let section = SectionId(by.tree_edit(new).unwrap());
  let id = by.tree_edit(TreeEdit::NewPage(section)).unwrap();
  PageId(id)
}

fn type_in(ed: &mut Ed, s: &str) {
  ed.set_tool(Tool::Text).unwrap();
  ed.text_click(Point::new(10.0, 10.0)).unwrap();
  ed.text_insert(s).unwrap();
}

/// Takes the log files of a device out of the folder, without a placeholder or an error.
fn take_logs(ed: &mut Ed, device: Uuid) -> Vec<(String, Vec<u8>)> {
  let files = ed.store_mut().unwrap().storage_mut();
  let logs = files.files().iter().filter(|(p, _)| p.contains(&device.to_string()));
  let logs: Vec<_> = logs.map(|(p, d)| (p.clone(), d.clone())).collect();
  assert!(!logs.is_empty());
  logs.iter().for_each(|(p, _)| _ = files.delete(p));
  logs
}

/// An operation of a fourth device that sorts before what is applied: everything is read again.
fn older_news(ed: &mut Ed) {
  let mut d = open(folder(), 4);
  rename(&mut d, page(1).0, "From d");
  let id = Uuid::from_u128(4).to_string();
  let files = d.store().unwrap().storage().files().clone();
  let files = files.into_iter().filter(|(p, _)| p.contains(&id));
  let storage = ed.store_mut().unwrap().storage_mut();
  files.for_each(|(p, data)| storage.put(&p, data));
}

fn texts(ed: &Ed, id: PageId) -> Vec<String> {
  let nb = ed.notebook();
  let page = nb.pages().find(|p| p.id == id).expect("the page is there again");
  let texts = page.blocks.iter().filter_map(|b| match &b.content {
    BlockContent::Text(t) => Some(t.plain_text()),
    _ => None,
  });
  texts.collect()
}

/// `b` has a page of `c` open while its log vanishes for a moment and everything is read again.
fn page_vanishes(b: &mut Ed) -> (PageId, Vec<(String, Vec<u8>)>) {
  let id = b.page_id().unwrap();
  let logs = take_logs(b, Uuid::from_u128(3));
  older_news(b);
  b.refresh().unwrap();
  assert!(b.index().page(id).is_none(), "the page is away");
  assert!(!b.store().unwrap().has_unread_logs(), "and nothing says so");
  (id, logs)
}

fn come_back(ed: &mut Ed, logs: Vec<(String, Vec<u8>)>) {
  let files = ed.store_mut().unwrap().storage_mut();
  logs.into_iter().for_each(|(p, data)| files.put(&p, data));
  ed.refresh().unwrap();
}

fn on_page_of_c() -> Ed {
  let mut c = open(folder(), 3);
  let id = page_by(&mut c);
  let mut b = open(folder(), 2);
  sync(&c, &mut b);
  b.open_page(id).unwrap();
  b
}

#[test]
fn a_text_box_outlasts_a_log_that_vanishes_for_a_moment() {
  let mut b = on_page_of_c();
  type_in(&mut b, "kept");
  let (id, logs) = page_vanishes(&mut b);
  assert_eq!(b.page_id(), Some(id));
  // goes on meanwhile, also over the pause after which it is written
  b.text_insert(" on").unwrap();
  b.tick(60_000).unwrap();
  b.text_insert(" typing").unwrap();
  come_back(&mut b, logs);
  assert_eq!(b.page_id(), Some(id));
  b.text_insert(".").unwrap();
  b.text_blur().unwrap();
  assert_eq!(texts(&b, id), ["kept on typing."]);
  replays(&b);
}

#[test]
fn a_running_stroke_outlasts_a_log_that_vanishes_for_a_moment() {
  let mut b = on_page_of_c();
  b.set_tool(Tool::Pen).unwrap();
  press(&mut b, 10.0);
  let (id, logs) = page_vanishes(&mut b);
  b.pointer_move(&[Sample::new(80.0, 20.0, 32)]).unwrap();
  b.pointer_up().unwrap();
  // and a whole one while the page is away
  draw(&mut b, 50.0);
  come_back(&mut b, logs);
  assert_eq!((b.page_id(), strokes(&b, id)), (Some(id), 2));
  replays(&b);
}

#[test]
fn what_is_typed_on_a_page_that_is_away_is_stored_when_another_opens() {
  let mut b = on_page_of_c();
  type_in(&mut b, "kept");
  let (id, logs) = page_vanishes(&mut b);
  b.open_page(page(1)).unwrap();
  come_back(&mut b, logs);
  assert_eq!(texts(&b, id), ["kept"]);
  replays(&b);
}

#[test]
fn a_page_that_is_away_closes_when_it_was_deleted() {
  let mut c = open(folder(), 3);
  let id = page_by(&mut c);
  let mut b = open(folder(), 2);
  sync(&c, &mut b);
  let mut a = open(folder(), 1);
  sync(&c, &mut a);
  b.open_page(id).unwrap();
  type_in(&mut b, "gone");
  let (_, logs) = page_vanishes(&mut b);
  assert_eq!(b.page_id(), Some(id));
  delete(&mut a, id.0);
  let deleted = Uuid::from_u128(1).to_string();
  let files = a.store().unwrap().storage().files().clone();
  let storage = b.store_mut().unwrap().storage_mut();
  let files = files.into_iter().filter(|(p, _)| p.contains(&deleted));
  files.for_each(|(p, data)| storage.put(&p, data));
  b.refresh().unwrap();
  assert_eq!(b.page_id(), None);
  come_back(&mut b, logs);
  assert_eq!(b.page_id(), None);
  assert!(b.index().page(id).is_none());
}

#[test]
fn a_page_outlasts_its_own_devices_log_that_vanishes_for_a_moment() {
  for (typed, meanwhile) in [(true, false), (true, true), (false, false), (false, true)] {
    let installation = MemoryInstallation::new(Uuid::from_u128(2));
    let store = Store::open_as(folder(), None, installation).unwrap();
    let mut b: Ed = Editor::new(store);
    b.tick(1_000).unwrap();
    let id = page_by(&mut b);
    b.open_page(id).unwrap();
    if typed {
      type_in(&mut b, "kept");
    } else {
      b.set_tool(Tool::Pen).unwrap();
      press(&mut b, 10.0);
    }
    let own = b.store().unwrap().device();
    let logs = take_logs(&mut b, own);
    older_news(&mut b);
    b.refresh().unwrap();
    assert_eq!(b.page_id(), Some(id), "{typed} {meanwhile}");
    if meanwhile {
      match typed {
        true => b.text_blur().unwrap(),
        false => b.pointer_up().unwrap(),
      }
    }
    come_back(&mut b, logs);
    assert_eq!(b.page_id(), Some(id), "{typed} {meanwhile}");
    if !meanwhile {
      match typed {
        true => b.text_blur().unwrap(),
        false => b.pointer_up().unwrap(),
      }
    }
    match typed {
      true => assert_eq!(texts(&b, id), ["kept"], "{meanwhile}"),
      false => assert_eq!(strokes(&b, id), 1, "{meanwhile}"),
    }
    replays(&b);
  }
}

#[test]
fn a_moved_page_or_section_is_another_answer() {
  let (mut a, _) = two();
  let moved = |id, level| Op::UpdatePage {
    id: page(id),
    title: None,
    level,
    section: None,
    pos: level.is_none().then(|| "zz".into()),
    modified_ms: None,
  };
  let entry = |parent, pos: Option<&str>| Op::UpdateEntry {
    id: S2.0,
    name: None,
    color: None,
    parent,
    pos: pos.map(Into::into),
  };
  // the subtree itself, a page in it, and a section in the group
  let cases = [
    (page(2).0, vec![moved(2, Some(1)), moved(3, Some(2)), moved(4, Some(3))]),
    (page(2).0, vec![moved(4, Some(2))]),
    (page(6).0, vec![moved(6, None)]),
    (GROUP.0, vec![entry(None, Some("zz"))]),
    (S2.0, vec![entry(Some(None), None)]),
  ];
  for (i, (id, ops)) in cases.into_iter().enumerate() {
    let asked = a.tree_facts(id).unwrap();
    a.store_mut().unwrap().apply(ops, 0).unwrap();
    let now = a.tree_facts(id).unwrap();
    assert_eq!(
      (now.pages, now.strokes, now.sections),
      (asked.pages, asked.strokes, asked.sections)
    );
    let done = a.delete_unchanged(id, asked.revision);
    assert!(matches!(done, Err(EditorError::Changed)), "{i}: {done:?}");
  }
}

#[test]
fn typed_text_waits_while_the_folder_has_another_format() {
  let mut a = editor();
  type_in(&mut a, "kept");
  let files = a.store_mut().unwrap().storage_mut();
  let right = files.files()["oxnote.json"].clone();
  let newer = String::from_utf8(right.clone()).unwrap();
  let format = |n: u32| format!(":{n}");
  let newer = newer.replace(&format(FOLDER_FORMAT), &format(FOLDER_FORMAT + 1));
  files.put("oxnote.json", newer.into_bytes());
  let refused = |r: Result<(), EditorError>| {
    let e = r.expect_err("the folder has another format");
    assert!(
      matches!(e, EditorError::Store(StoreError::UnsupportedFormat(_))),
      "{e:?}"
    );
  };
  refused(a.refresh().map(drop));
  refused(a.tree_edit(TreeEdit::Delete(page(5).0)).map(drop));
  refused(a.text_blur());
  a.store_mut().unwrap().storage_mut().put("oxnote.json", right);
  a.refresh().unwrap();
  a.text_blur().unwrap();
  assert_eq!(texts(&a, page(2)), ["kept"]);
  replays(&a);
}

fn swap_header(ed: &mut Ed) -> Vec<u8> {
  let files = ed.store_mut().unwrap().storage_mut();
  let right = files.files()["oxnote.json"].clone();
  files.put("oxnote.json", folder().files()["oxnote.json"].clone());
  right
}

#[test]
fn pause_before_tree_append() {
  let mut b = Editor::new(Store::open_as(folder(), None, MemoryInstallation::new(Uuid::from_u128(2))).unwrap());
  b.open_page(page(2)).unwrap();
  draw(&mut b, 10.);
  swap_header(&mut b);
  let before = op_count(&b);
  assert!(b.tree_edit(TreeEdit::Delete(page(2).0)).is_err());
  assert_eq!(op_count(&b), before);
}

#[test]
fn pause_at_lift_keeps_ink() {
  let mut b = editor();
  b.set_tool(Tool::Pen).unwrap();
  press(&mut b, 10.);
  let right = swap_header(&mut b);
  assert!(b.refresh().is_err());
  assert!(b.pointer_up().is_err());
  assert!(b.wet().is_some());
  assert!(b.open_page(page(1)).is_err());
  b.store_mut().unwrap().storage_mut().put("oxnote.json", right);
  b.refresh().unwrap();
  assert!(b.wet().is_none());
  b.settle().unwrap();
  assert_eq!(strokes(&b, page(2)), 1);
  assert!(b.undo().unwrap());
  assert_eq!(strokes(&b, page(2)), 0);
}

#[test]
fn pause_keeps_the_caret_when_only_the_block_or_its_whole_page_is_missing() {
  for whole in [true, false] {
    let files = folder();
    let mut c = open(files.clone(), 3);
    let id = if whole { page_by(&mut c) } else { page(2) };
    c.open_page(id).unwrap();
    type_in(&mut c, "initial");
    c.text_blur().unwrap();
    let mut b = open(files, 2);
    sync(&c, &mut b);
    b.open_page(id).unwrap();
    type_in(&mut b, "more");
    let logs = take_logs(&mut b, Uuid::from_u128(3));
    older_news(&mut b);
    b.refresh().unwrap();
    assert!(b.text_caret().is_some());
    b.text_insert("final").unwrap();
    b.tick(60000).unwrap();
    come_back(&mut b, logs);
    b.text_blur().unwrap();
    assert_eq!(texts(&b, id), ["initialmorefinal"]);
  }
}

#[test]
fn pause_before_refresh_commits_dirty_text() {
  let mut b = editor();
  type_in(&mut b, "original");
  b.tick(60000).unwrap();
  b.text_insert("new").unwrap();
  let right = swap_header(&mut b);
  let before = op_count(&b);
  assert!(b.refresh().is_err());
  assert_eq!(op_count(&b), before);
  b.store_mut().unwrap().storage_mut().put("oxnote.json", right);
  b.refresh().unwrap();
  assert_eq!(texts(&b, page(2)), ["originalnew"]);
}

#[test]
fn pause_before_foreign_tombstones() {
  let mut b = editor();
  type_in(&mut b, "draft");
  let mut a = open(folder(), 2);
  delete(&mut a, page(2).0);
  let path = format!("log/{}/00000000.jsonl", Uuid::from_u128(2));
  let f = b.store_mut().unwrap().storage_mut();
  f.delete("oxnote.json");
  f.put(&path, a.store().unwrap().storage().files()[&path].clone());
  assert!(b.refresh().is_err());
  assert!(b.text_caret().is_some());
}

#[test]
fn pause_at_drag_or_erase_keeps_the_edit() {
  for erase in [true, false] {
    let mut b = editor();
    draw(&mut b, 10.);
    let start = Sample::new(25., 12., 0);
    if erase {
      b.set_tool(Tool::Eraser).unwrap();
      b.pointer_down(PointerKind::Mouse, Sample::new(25., 80., 0)).unwrap();
    } else {
      b.set_tool(Tool::Lasso).unwrap();
      b.tap_select(Point::new(25., 12.)).unwrap();
      b.pointer_down(PointerKind::Mouse, start).unwrap();
      b.pointer_move(&[Sample::new(25., 80., 16)]).unwrap();
    }
    let right = swap_header(&mut b);
    assert!(b.refresh().is_err());
    if erase {
      assert!(b.pointer_move(&[start]).is_err());
      b.pointer_up().unwrap();
    } else {
      assert!(b.pointer_up().is_err());
    }
    b.store_mut().unwrap().storage_mut().put("oxnote.json", right);
    b.refresh().unwrap();
    assert_eq!(strokes(&b, page(2)), usize::from(!erase));
    assert_eq!(b.undo_len(), 2);
    b.undo().unwrap();
    assert_eq!(strokes(&b, page(2)), 1);
  }
}
