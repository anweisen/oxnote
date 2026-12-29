//! Per-character merging of text blocks (M6, `oxnote_store::text`).

mod common;

use common::*;
use oxnote_core::{
  Alignment, Block, BlockContent, BlockId, Color, ListKind, ListMarker, NodeId, PageId, Paragraph, Point, Tag,
  TextContent, TextItem, TextRun, TextStyle,
};
use oxnote_store::text::{TextBase, mergeable};
use oxnote_store::{ConflictKind, MemoryStorage, Op, Store};
use uuid::Uuid;

fn para(text: &str) -> TextItem {
  TextItem::Paragraph(Paragraph {
    runs: vec![TextRun::plain(text)],
    ..Default::default()
  })
}

fn content(paras: &[&str]) -> TextContent {
  TextContent {
    items: paras.iter().map(|p| para(p)).collect(),
  }
}

fn plain(store: &Store<MemoryStorage>, block: BlockId) -> Vec<String> {
  let BlockContent::Text(t) = store.block(block).unwrap().unwrap().block.content else {
    panic!("not text")
  };
  t.items
    .iter()
    .map(|i| match i {
      TextItem::Paragraph(p) => p.plain_text(),
      _ => "?".into(),
    })
    .collect()
}

/// Two replicas sharing one text block with `initial`.
fn pair_with_text(initial: &[&str]) -> (Store<MemoryStorage>, Store<MemoryStorage>, BlockId) {
  let mut a = replica(device(1));
  let mut b = replica(device(2));
  let s = oxnote_core::SectionId::new();
  let p = oxnote_core::PageId::new();
  let block = Block::new(Point::ZERO, BlockContent::Text(content(initial)));
  let id = block.id;
  a.apply(
    vec![
      create_section(s, "a0", "Math"),
      create_page(p, s, "a0", "Week 1"),
      Op::CreateBlock {
        page: p,
        pos: "a0".into(),
        block,
      },
    ],
    1,
  )
  .unwrap();
  sync(&a, &mut b);
  (a, b, id)
}

/// Edits the block like the editor does: paragraphs keep their ids, text changes in place. `new[i]` replaces the text
/// of the paragraph `keep[i]` (an index into the current paragraphs), or makes a new paragraph for `None`.
fn edit(store: &mut Store<MemoryStorage>, block: BlockId, new: &[(Option<usize>, &str)], now: i64) {
  let BlockContent::Text(cur) = store.block(block).unwrap().unwrap().block.content else {
    panic!()
  };
  let items = new
    .iter()
    .map(|(keep, text)| match keep {
      Some(i) => {
        let TextItem::Paragraph(mut p) = cur.items[*i].clone() else {
          panic!()
        };
        p.runs = vec![TextRun::plain(*text)];
        TextItem::Paragraph(p)
      }
      None => para(text),
    })
    .collect();
  let op = store
    .text_update(block, &TextContent { items })
    .unwrap()
    .expect("a text update");
  store.apply(vec![op], now).unwrap();
}

/// Each paragraph keeps its place and id.
fn type_into(store: &mut Store<MemoryStorage>, block: BlockId, new: &[&str], now: i64) {
  let new: Vec<_> = new.iter().enumerate().map(|(i, t)| (Some(i), *t)).collect();
  edit(store, block, &new, now);
}

fn exchange(a: &mut Store<MemoryStorage>, b: &mut Store<MemoryStorage>) {
  sync(a, b);
  sync(b, a);
  assert_eq!(a.notebook(), b.notebook(), "replicas diverged");
}

#[test]
fn concurrent_typing_in_one_box_keeps_both() {
  let (mut a, mut b, id) = pair_with_text(&["hello world", "second"]);
  type_into(&mut a, id, &["hello brave world", "second"], 2);
  type_into(&mut b, id, &["hello world!", "second line"], 2);
  exchange(&mut a, &mut b);
  assert_eq!(plain(&a, id), ["hello brave world!", "second line"]);
  // more rounds on top of merged text, and a new paragraph from one side
  edit(
    &mut a,
    id,
    &[
      (Some(0), "hello brave world!"),
      (None, "first insert"),
      (Some(1), "second line"),
    ],
    3,
  );
  type_into(&mut b, id, &["Hello brave world!", "second line"], 3);
  exchange(&mut a, &mut b);
  assert_eq!(plain(&b, id), ["Hello brave world!", "first insert", "second line"]);
  // a replica that reopens from the logs gets the same text
  assert_eq!(restart(&a).notebook(), a.notebook());
}

#[test]
fn both_devices_start_from_the_same_base() {
  // neither device has a text document yet: each builds the base on its own, the base is identical, nothing doubles
  let (mut a, mut b, id) = pair_with_text(&["abc"]);
  type_into(&mut a, id, &["abcX"], 2);
  type_into(&mut b, id, &["Yabc"], 2);
  exchange(&mut a, &mut b);
  assert_eq!(plain(&a, id), ["YabcX"]);
}

#[test]
fn replacing_the_whole_content_starts_over() {
  let (mut a, mut b, id) = pair_with_text(&["one"]);
  type_into(&mut a, id, &["one two"], 2);
  exchange(&mut a, &mut b);
  // b replaces the content as a whole (e.g. pasted a table), a types concurrently into the old text
  let table = TextContent {
    items: vec![TextItem::Table(oxnote_core::Table::default())],
  };
  b.apply(
    vec![Op::UpdateBlock {
      id,
      position: None,
      size: None,
      anchor: None,
      pos: None,
      content: Some(BlockContent::Text(table.clone())),
    }],
    5,
  )
  .unwrap();
  type_into(&mut a, id, &["one two three"], 3);
  exchange(&mut a, &mut b);
  let BlockContent::Text(t) = a.block(id).unwrap().unwrap().block.content else {
    panic!()
  };
  assert_eq!(
    t, table,
    "the later whole replacement wins; the older text update does not apply to it"
  );
  assert!(
    a.text_update(id, &content(&["x"])).unwrap().is_none(),
    "a table cannot merge per character"
  );
}

#[test]
fn styles_lists_tags_and_ids_survive_the_round_trip() {
  let rich = TextContent {
    items: vec![
      TextItem::Paragraph(Paragraph {
        level: 1,
        list: Some(ListMarker {
          kind: ListKind::Ordered,
          format: Some("1.".into()),
          start: Some(3),
        }),
        alignment: Alignment::Center,
        tags: vec![Tag {
          label: "todo".into(),
          checked: Some(true),
        }],
        runs: vec![
          TextRun::plain("plain "),
          TextRun {
            text: "bold red".into(),
            style: TextStyle {
              bold: true,
              color: Some(Color::rgb(200, 0, 0)),
              ..Default::default()
            },
            link: None,
          },
          TextRun {
            text: " link".into(),
            style: TextStyle::default(),
            link: Some("https://example.com".into()),
          },
        ],
        ..Default::default()
      }),
      TextItem::Paragraph(Paragraph::default()),
      para("ünïcödé ✓ 𝑎"),
    ],
  };
  assert!(mergeable(&rich));
  let (mut a, mut b, id) = pair_with_text(&["x"]);
  // the first update replaces "x" with the rich content (attributes included) through Yrs
  let op = a.text_update(id, &rich).unwrap().unwrap();
  a.apply(vec![op], 2).unwrap();
  exchange(&mut a, &mut b);
  let BlockContent::Text(t) = b.block(id).unwrap().unwrap().block.content else {
    panic!()
  };
  assert_eq!(t, rich);
  // a style-only change is an update too
  let mut bolder = rich.clone();
  let TextItem::Paragraph(p) = &mut bolder.items[2] else {
    panic!()
  };
  p.runs[0].style.italic = true;
  let op = b.text_update(id, &bolder).unwrap().unwrap();
  b.apply(vec![op], 3).unwrap();
  exchange(&mut a, &mut b);
  let BlockContent::Text(t) = a.block(id).unwrap().unwrap().block.content else {
    panic!()
  };
  assert_eq!(t, bolder);
  assert!(a.text_update(id, &bolder).unwrap().is_none(), "no change, no update");
}

/// Lines that come and go leave no marks behind (M12-7): bold ones cost what plain ones do.
#[test]
fn removed_lines_leave_no_marks() {
  let lines = |bold: bool| {
    let line = |i: usize| {
      let mut item = para(&format!("line {i:03} body text here"));
      if let TextItem::Paragraph(p) = &mut item {
        p.runs[0].style.bold = bold && i.is_multiple_of(2);
      }
      item
    };
    TextContent {
      items: (0..100).map(line).collect(),
    }
  };
  let growth = |bold: bool, spread: bool| {
    let (mut store, _, id) = pair_with_text(&["x"]);
    let mut now = 2;
    let mut write = |store: &mut Store<MemoryStorage>, text: &TextContent| {
      let op = store.text_update(id, text).unwrap().unwrap();
      now += 1;
      store.apply(vec![op], now).unwrap();
    };
    let page = |store: &mut Store<MemoryStorage>| -> usize {
      store.write_snapshot().unwrap();
      let files = store.cache().unwrap().files().iter();
      files
        .filter(|(path, _)| path.contains("/pages/"))
        .map(|(_, data)| data.len())
        .sum()
    };
    let base = lines(bold);
    write(&mut store, &base);
    let before = page(&mut store);
    for i in 0..1000 {
      let mut with = base.clone();
      let mut line = para(&format!("temp line {i}"));
      if let TextItem::Paragraph(p) = &mut line {
        p.runs[0].style.bold = bold;
      }
      with.items.insert(if spread { i * 37 % 100 } else { 50 }, line);
      write(&mut store, &with);
      write(&mut store, &base);
    }
    page(&mut store) - before
  };
  let in_one_place = [growth(false, false), growth(true, false)];
  assert!(in_one_place.iter().all(|n| *n <= 128), "{in_one_place:?}");
  // where they were in many places, Yrs keeps about 24 bytes for each
  let [plain, bold] = [growth(false, true), growth(true, true)];
  assert!(plain < 36_000 && bold < plain + 1000, "{plain} {bold}");
}

/// Two devices that both take back the deletion of a paragraph have it twice; edits elsewhere leave it at that.
#[test]
fn a_paragraph_that_both_bring_back_does_not_multiply() {
  let (mut a, mut b, id) = pair_with_text(&["foo", "bar", "baz"]);
  let BlockContent::Text(start) = a.block(id).unwrap().unwrap().block.content else {
    panic!()
  };
  for store in [&mut a, &mut b] {
    edit(store, id, &[(Some(0), "foo"), (Some(2), "baz")], 2);
    let op = store.text_update(id, &start).unwrap().unwrap();
    store.apply(vec![op], 3).unwrap();
  }
  exchange(&mut a, &mut b);
  for (now, n) in (4..).zip(1..4) {
    let texts = |n: usize, m: usize| ["foo".to_string() + &"A".repeat(n), "baz".to_string() + &"B".repeat(m)];
    let [foo, baz] = texts(n, n - 1);
    type_into(&mut a, id, &[&foo, "bar", "bar", &baz], now);
    let [foo, baz] = texts(n - 1, n);
    type_into(&mut b, id, &[&foo, "bar", "bar", &baz], now);
    exchange(&mut a, &mut b);
    let [foo, baz] = texts(n, n);
    assert_eq!(plain(&a, id), [&foo, "bar", "bar", &baz]);
    assert_eq!(restart(&a).notebook(), a.notebook());
  }
}

/// What one device types into a paragraph that the other one deletes stays, and can be edited by both.
#[test]
fn text_typed_into_a_deleted_paragraph_is_not_doubled() {
  let (mut a, mut b, id) = pair_with_text(&["keep", "hello world"]);
  edit(&mut a, id, &[(Some(0), "keep")], 2);
  type_into(&mut b, id, &["keep", "hello big world"], 2);
  exchange(&mut a, &mut b);
  assert_eq!(plain(&a, id), ["keep", "big "]);
  type_into(&mut a, id, &["keep", "big 1"], 3);
  type_into(&mut b, id, &["keep", "big 2"], 3);
  exchange(&mut a, &mut b);
  let last = plain(&a, id).pop().unwrap();
  assert!(["big 12", "big 21"].contains(&&*last), "{last}");
}

#[test]
fn undo_on_one_device_keeps_what_the_other_one_types() {
  let (mut a, mut b, id) = pair_with_text(&["alpha", "beta", "gamma"]);
  edit(&mut a, id, &[(Some(0), "alpha one"), (Some(2), "gamma")], 2);
  let undone = [(Some(0), "alpha"), (None, "beta"), (Some(1), "gamma")];
  edit(&mut a, id, &undone, 3);
  type_into(&mut b, id, &["alpha!", "beta", "gamma!"], 2);
  exchange(&mut a, &mut b);
  assert_eq!(plain(&a, id), ["alpha!", "beta", "gamma!"]);
  assert_eq!(restart(&a).notebook(), a.notebook());
}

/// Two devices type into paragraphs that came with one id: the block keeps the ids it got when it was written.
#[test]
fn a_block_is_written_with_an_id_for_each_paragraph() {
  let ids = |store: &Store<MemoryStorage>, id| -> Vec<_> {
    let BlockContent::Text(text) = store.block(id).unwrap().unwrap().block.content else {
      panic!()
    };
    let id_of = |i: &TextItem| match i {
      TextItem::Paragraph(p) => p.id,
      _ => panic!(),
    };
    text.items.iter().map(id_of).collect()
  };
  for created in [true, false] {
    let (mut a, mut b, mut id) = pair_with_text(&["shared"]);
    let mut twice = a.block(id).unwrap().unwrap();
    let BlockContent::Text(text) = &mut twice.block.content else {
      panic!()
    };
    text.items.push(text.items[0].clone());
    let op = if created {
      id = BlockId::new();
      twice.block.id = id;
      Op::CreateBlock {
        page: twice.page,
        pos: twice.pos.clone(),
        block: twice.block,
      }
    } else {
      whole(id, twice.block.content)
    };
    a.apply(vec![op], 2).unwrap();
    let written = ids(&a, id);
    assert_ne!(written[0], written[1], "created: {created}");
    exchange(&mut a, &mut b);
    type_into(&mut a, id, &["shared by a", "shared"], 3);
    type_into(&mut b, id, &["shared", "shared by b"], 3);
    exchange(&mut a, &mut b);
    assert_eq!(plain(&a, id), ["shared by a", "shared by b"]);
    assert_eq!(ids(&a, id), written, "created: {created}");
    assert_eq!(restart(&a).notebook(), a.notebook());
  }
}

fn whole(id: BlockId, content: BlockContent) -> Op {
  Op::UpdateBlock {
    id,
    position: None,
    size: None,
    anchor: None,
    pos: None,
    content: Some(content),
  }
}

/// The block as an import can leave it, with or without an update in the logs that no device can read. Both devices
/// type, and replace the block as a whole only where the store has no update for them, as the editor does.
#[test]
fn typing_merges_whatever_the_import_and_the_logs_hold() {
  for (repeated, damaged) in [(false, false), (false, true), (true, false), (true, true)] {
    let (mut a, mut b, id) = pair_with_text(&[]);
    let mut imported = content(&["one", "two", "three"]);
    let ids = [0, 1, 2].map(Uuid::from_u128);
    for (item, id) in imported.items.iter_mut().zip(ids) {
      let TextItem::Paragraph(p) = item else { panic!() };
      p.id = NodeId(id);
    }
    let mut c = Store::open(a.storage().clone(), Uuid::from_u128(0xc)).unwrap();
    c.apply(vec![whole(id, BlockContent::Text(imported))], 2).unwrap();
    for (path, data) in c.storage().files() {
      let mut data = data.clone();
      if repeated {
        // a store does not write this any more
        let text = String::from_utf8(data).unwrap();
        let first = ids[0].to_string();
        data = ids.iter().fold(text, |t, id| t.replace(&id.to_string(), &first)).into();
      }
      a.storage_mut().put(path, data);
    }
    a.refresh().unwrap();
    if damaged {
      let update = vec![1, 2, 3, 250];
      let Some(Op::TextUpdate { text, .. }) = a.text_update(id, &content(&["other"])).unwrap() else {
        panic!()
      };
      let op = serde_json::to_string(&Op::TextUpdate { text, update }).unwrap();
      let line = format!("{{\"seq\":1,\"clock\":1000,\"time\":3,\"op\":{op}}}\n");
      let log = format!("log/{}/00000000.jsonl", Uuid::from_u128(0xd));
      a.storage_mut().put(&log, line.into_bytes());
      a.refresh().unwrap();
      assert_eq!(a.warnings().len(), 1);
    }
    exchange(&mut a, &mut b);
    for (store, i, typed) in [(&mut a, 0, " by a"), (&mut b, 2, " by b")] {
      let BlockContent::Text(mut now) = store.block(id).unwrap().unwrap().block.content else {
        panic!()
      };
      let TextItem::Paragraph(p) = &mut now.items[i] else {
        panic!()
      };
      p.runs[0].text.push_str(typed);
      let op = store
        .text_update(id, &now)
        .unwrap()
        .unwrap_or_else(|| whole(id, BlockContent::Text(now)));
      store.apply(vec![op], 4).unwrap();
    }
    exchange(&mut a, &mut b);
    let want = ["one by a", "two", "three by b"];
    assert_eq!(plain(&a, id), want, "repeated ids: {repeated}, damaged: {damaged}");
    assert_eq!(restart(&a).notebook(), a.notebook());
  }
}

/// How a text can be replaced as a whole.
#[derive(Clone, Copy, Debug)]
enum Replace {
  Update,
  Create,
  /// On another page.
  Move,
}

const REPLACES: [Replace; 3] = [Replace::Update, Replace::Create, Replace::Move];

/// Replaces the text of the block by paragraphs `new`.
fn replace(store: &mut Store<MemoryStorage>, id: BlockId, how: Replace, new: &[&str], now: i64) {
  let old = store.block(id).unwrap().unwrap();
  let text = BlockContent::Text(content(new));
  let create = |page| {
    let mut block = old.block.clone();
    block.content = text.clone();
    let pos = old.pos.clone();
    Op::CreateBlock { page, pos, block }
  };
  let ops = match how {
    Replace::Update => vec![whole(id, text)],
    Replace::Create => vec![create(old.page)],
    Replace::Move => {
      let page = PageId::new();
      let section = store.meta().pages[&old.page].section;
      let new_page = Op::CreatePage {
        id: page,
        section,
        pos: "z".into(),
        title: String::new(),
        level: 0,
        created_ms: None,
        modified_ms: None,
        author: None,
        background: None,
      };
      vec![new_page, create(page)]
    }
  };
  store.apply(ops, now).unwrap();
}

/// Raises the clock of `store`, so that what it writes next sorts after what others write now.
fn get_ahead(store: &mut Store<MemoryStorage>) {
  for name in ["a", "b", "c", "d"] {
    let name = Some(name.into());
    store.apply(vec![Op::SetNotebook { name, color: None }], 3).unwrap();
  }
}

/// Seed 2616 of the store's random tests: the first device replaces a text it has typed in and types on, while the
/// second one changes what the first had typed. Its update names characters of the old text, whose numbers the first
/// device must not use again.
#[test]
fn typing_after_a_replace_does_not_bring_in_an_edit_of_the_old_text() {
  for how in REPLACES {
    let (mut a, mut b, id) = pair_with_text(&["one"]);
    edit(&mut a, id, &[(Some(0), "one"), (None, "typed")], 2);
    exchange(&mut a, &mut b);
    let BlockContent::Text(mut text) = b.block(id).unwrap().unwrap().block.content else {
      panic!()
    };
    let TextItem::Paragraph(p) = &mut text.items[1] else {
      panic!()
    };
    p.level = 1;
    get_ahead(&mut b);
    let op = b.text_update(id, &text).unwrap().unwrap();
    b.apply(vec![op], 3).unwrap();
    replace(&mut a, id, how, &["new"], 3);
    exchange(&mut a, &mut b);
    edit(&mut a, id, &[(Some(0), "new"), (None, "again")], 4);
    exchange(&mut a, &mut b);
    let BlockContent::Text(text) = a.block(id).unwrap().unwrap().block.content else {
      panic!()
    };
    let levels = text.items.iter().map(|i| match i {
      TextItem::Paragraph(p) => p.level,
      _ => panic!(),
    });
    assert_eq!(levels.collect::<Vec<_>>(), [0, 0], "{how:?}");
    assert_eq!(plain(&a, id), ["new", "again"], "{how:?}");
    assert_eq!(restart(&a).notebook(), a.notebook(), "{how:?}");
  }
}

/// The same for a text in which nobody has typed yet.
#[test]
fn typing_in_a_text_does_not_go_into_the_one_that_replaced_it() {
  for how in REPLACES {
    for typed_later in [true, false] {
      let (mut a, mut b, id) = pair_with_text(&["hello world"]);
      get_ahead(if typed_later { &mut b } else { &mut a });
      type_into(&mut b, id, &["hello brave world"], 3);
      replace(&mut a, id, how, &["quite another text"], 3);
      exchange(&mut a, &mut b);
      assert_eq!(plain(&a, id), ["quite another text"], "{how:?}");
      let again = restart(&a);
      assert_eq!(again.notebook(), a.notebook(), "{how:?}");
      for store in [&a, &b, &again] {
        let found = store.sync_status().conflicts;
        let found: Vec<_> = found
          .iter()
          .map(|c| (c.kind, c.item, c.winner.device, c.loser.device))
          .collect();
        let lost = (ConflictKind::TextReplaced, id.0, a.device(), b.device());
        assert_eq!(found, [lost], "{how:?}, typed later: {typed_later}");
      }
    }
  }
}

type Files = std::collections::BTreeMap<String, Vec<u8>>;

/// A text of one paragraph, and each device's edits of it, one file each.
struct Edits {
  id: BlockId,
  start: MemoryStorage,
  /// Device, text after the edit. Each has all the files before it.
  files: Vec<Files>,
}

fn open(device_id: Uuid, start: &MemoryStorage, files: &[&Files]) -> Store<MemoryStorage> {
  let mut folder = start.clone();
  for (path, data) in files.iter().copied().flatten() {
    folder.put(path, data.clone());
  }
  Store::open(folder, device_id).unwrap()
}

fn edits(start: &str, all: &[(u128, &str)]) -> Edits {
  let (first, _, id) = pair_with_text(&[start]);
  let start = first.storage().clone();
  let mut files: Vec<Files> = Vec::new();
  for (n, text) in all {
    let mut store = open(device(*n), &start, &files.iter().collect::<Vec<_>>());
    store.set_segment_limit(1);
    let before = store.storage().files().clone();
    type_into(&mut store, id, &[text], 2);
    let now = store.storage().files();
    let new = now
      .iter()
      .filter(|(p, d)| p.starts_with("log/") && before.get(*p) != Some(d));
    files.push(new.map(|(p, d)| (p.clone(), d.clone())).collect());
  }
  Edits { id, start, files }
}

/// `n` has all of `edits` in an open box, of whose files only `left` are there when it types `new`. What it writes.
fn typed_in_a_box(edits: &Edits, n: u128, left: &[usize], new: &str) -> Files {
  let id = edits.id;
  let store = &mut open(device(n), &edits.start, &edits.files.iter().collect::<Vec<_>>());
  let base = store.text_base(id).unwrap().unwrap();
  let left: Vec<_> = left.iter().map(|i| &edits.files[*i]).collect();
  let store = &mut open(device(n), &edits.start, &left);
  let base = store.rebase_text(id, &base, base.content()).unwrap().unwrap();
  let mut text = base.content().clone();
  let TextItem::Paragraph(p) = &mut text.items[0] else {
    panic!()
  };
  p.runs = vec![TextRun::plain(new)];
  let before = store.storage().files().clone();
  let ops = store.text_update_from(id, &base, &text).unwrap();
  store.apply(ops, 3).unwrap();
  assert_eq!(plain(store, id), [new]);
  let now = store.storage().files();
  let new = now
    .iter()
    .filter(|(p, d)| p.starts_with("log/") && before.get(*p) != Some(d));
  new.map(|(p, d)| (p.clone(), d.clone())).collect()
}

/// A box brings along what others typed and its store lacks. That shows wherever the box's log is, though it stands
/// next to text whose own update waits for it.
#[test]
fn text_that_a_box_brings_along_does_not_wait_for_what_waits_for_it() {
  let edits = edits(
    "hello",
    &[(2, "hello1"), (2, "Xhello1"), (3, "XVhello1"), (2, "XVchello1")],
  );
  let own = typed_in_a_box(&edits, 4, &[1, 2], "XVchello1!");
  // without any file of the second device
  let some = open(device(5), &edits.start, &[&edits.files[2], &own]);
  assert_eq!(plain(&some, edits.id), ["XVchello1!"]);
  let mut all: Vec<_> = edits.files.iter().collect();
  all.push(&own);
  assert_eq!(plain(&open(device(5), &edits.start, &all), edits.id), ["XVchello1!"]);
}

/// Two boxes bring along what the other one's store has: each update would build on the other.
#[test]
fn text_that_two_boxes_bring_along_does_not_wait_for_each_other() {
  let edits = edits("hello", &[(2, "Zhello"), (3, "ZhelloD")]);
  let one = typed_in_a_box(&edits, 4, &[0], "ZxhelloD");
  let other = typed_in_a_box(&edits, 5, &[1], "ZhelloDy");
  let some = open(device(6), &edits.start, &[&one, &other]);
  assert_eq!(plain(&some, edits.id), ["ZxhelloDy"]);
  let all = open(
    device(6),
    &edits.start,
    &[&edits.files[0], &edits.files[1], &one, &other],
  );
  assert_eq!(plain(&all, edits.id), ["ZxhelloDy"]);
}

/// As above, but each box's first write failed, so it types on with that update in its base.
#[test]
fn text_brought_along_after_a_failed_write_does_not_wait_for_each_other() {
  let edits = edits("hello", &[(2, "Zhello"), (3, "ZhelloD")]);
  let id = edits.id;
  let write = |n: u128, left: usize, first: &str, then: &str| {
    let with = |new: &str, base: &TextBase| {
      let mut text = base.content().clone();
      let TextItem::Paragraph(p) = &mut text.items[0] else {
        panic!()
      };
      p.runs = vec![TextRun::plain(new)];
      text
    };
    let mut all = open(device(n), &edits.start, &edits.files.iter().collect::<Vec<_>>());
    let base = all.text_base(id).unwrap().unwrap();
    let mut store = open(device(n), &edits.start, &[&edits.files[left]]);
    let base = store.rebase_text(id, &base, base.content()).unwrap().unwrap();
    let failed = store.text_update_from(id, &base, &with(first, &base)).unwrap();
    let failed: Vec<_> = failed
      .into_iter()
      .map(|op| match op {
        Op::TextUpdate { update, .. } => update,
        op => panic!("{op:?}"),
      })
      .collect();
    let base = store.text_base(id).unwrap().unwrap().with_updates(id, &failed);
    let before = store.storage().files().clone();
    let ops = store.text_update_from(id, &base, &with(then, &base)).unwrap();
    store.apply(ops, 3).unwrap();
    assert_eq!(plain(&store, id), [then]);
    let now = store.storage().files().iter();
    let new = now.filter(|(p, d)| p.starts_with("log/") && before.get(*p) != Some(d));
    new.map(|(p, d)| (p.clone(), d.clone())).collect::<Files>()
  };
  let one = write(4, 0, "ZxhelloD", "ZxxhelloD");
  let other = write(5, 1, "ZhelloDy", "ZhelloDyy");
  let some = open(device(6), &edits.start, &[&one, &other]);
  assert_eq!(plain(&some, id), ["ZxxhelloDyy"]);
}

/// With nothing missing, only what was typed is written, however often other devices wrote below the box.
#[test]
fn typing_beside_another_device_does_not_write_the_whole_text() {
  let long = "word ".repeat(1000);
  let (one, two) = (format!("{long}1"), format!("{long}12"));
  let edits = edits(&long, &[(2, &one), (2, &two)]);
  let id = edits.id;
  let mut base = open(device(4), &edits.start, &[]).text_base(id).unwrap().unwrap();
  let mut store = open(device(4), &edits.start, &[]);
  for files in 1..=2 {
    let mut text = base.content().clone();
    let TextItem::Paragraph(p) = &mut text.items[0] else {
      panic!()
    };
    p.runs[0].text.insert(0, 'x');
    store = open(
      device(4),
      &edits.start,
      &edits.files[..files].iter().collect::<Vec<_>>(),
    );
    base = store.rebase_text(id, &base, &text).unwrap().unwrap();
  }
  let size = |s: &Store<MemoryStorage>| s.storage().files().values().map(Vec::len).sum::<usize>();
  let before = size(&store);
  let ops = store.text_update_from(id, &base, base.content()).unwrap();
  store.apply(ops, 3).unwrap();
  assert_eq!(plain(&store, id), [format!("xx{two}")]);
  assert!(size(&store) - before < 500, "{} bytes", size(&store) - before);
}
