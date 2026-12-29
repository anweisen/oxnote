//! Edits that a delete or a replaced text drops are reported, each once and on every device alike (M12-2).

mod common;

use common::*;
use oxnote_core::{Block, BlockContent, BlockId, PageId, Point, SectionGroupId, SectionId, TextContent, TextItem};
use oxnote_store::{Conflict, ConflictKind, MemoryStorage, Missing, Op, Store, key_between, parse_segment};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

type Replica = Store<MemoryStorage>;

/// Group `g` > section `s` > page `p` > ink `ink` and text `text`; page `q` beside `p`, section `t` at the top.
#[derive(Clone, Copy)]
struct Ids {
  g: SectionGroupId,
  s: SectionId,
  t: SectionId,
  p: PageId,
  q: PageId,
  ink: BlockId,
  text: BlockId,
}

fn create_block(page: PageId, block: Block) -> Op {
  Op::CreateBlock {
    page,
    pos: "a0".into(),
    block,
  }
}

/// `n` devices that have the same tree, written by the first.
fn devices(n: u128) -> (Vec<Replica>, Ids) {
  let mut all: Vec<_> = (1..=n).map(|d| replica(device(d))).collect();
  let mut ink = ink_block(vec![stroke(0.0)]);
  let mut words = Block::new(Point::ZERO, text("hello world"));
  // fixed, so that a seed of the random test is one history
  let id = |n: u128| Uuid::from_u128(0x100 + n);
  (ink.id, words.id) = (BlockId(id(6)), BlockId(id(7)));
  let ids = Ids {
    g: SectionGroupId(id(1)),
    s: SectionId(id(2)),
    t: SectionId(id(3)),
    p: PageId(id(4)),
    q: PageId(id(5)),
    ink: ink.id,
    text: words.id,
  };
  let ops = vec![
    Op::CreateGroup {
      id: ids.g,
      parent: None,
      pos: "a0".into(),
      name: "G".into(),
    },
    Op::CreateSection {
      id: ids.s,
      parent: Some(ids.g),
      pos: "a0".into(),
      name: "S".into(),
      color: None,
    },
    create_section(ids.t, "a1", "T"),
    create_page(ids.p, ids.s, "a0", "P"),
    create_page(ids.q, ids.s, "a1", "Q"),
    create_block(ids.p, ink),
    create_block(ids.p, words),
  ];
  let (first, others) = all.split_first_mut().unwrap();
  first.apply(ops, 1).unwrap();
  others.iter_mut().for_each(|o| sync(first, o));
  (all, ids)
}

/// Raises the clock of `store`: what it writes next sorts after what others write now.
fn get_ahead(store: &mut Replica) {
  get_ahead_by(store, 20);
}

fn get_ahead_by(store: &mut Replica, ops: usize) {
  let nothing = Op::SetNotebook {
    name: None,
    color: None,
  };
  store.apply(vec![nothing; ops], 2).unwrap();
}

fn conflicts(store: &Replica) -> (Vec<Conflict>, u64) {
  let status = store.sync_status();
  (status.conflicts, status.conflict_count)
}

/// Everybody gets everything. What all of them report, however it reached them.
fn settle(all: &mut [Replica]) -> Vec<Conflict> {
  let mut folder = all[0].storage().clone();
  all.iter().for_each(|s| copy_files(s.storage(), &mut folder));
  let fresh = Store::open(folder.clone(), device(99)).unwrap();
  let expected = conflicts(&fresh);
  assert_eq!(expected.0.len() as u64, expected.1);
  for store in all.iter_mut() {
    copy_files(&folder, store.storage_mut());
    store.sync_status();
    store.refresh().unwrap();
    assert_eq!(store.notebook(), fresh.notebook());
    assert_eq!(conflicts(store), expected, "live refresh");
    store.write_snapshot().unwrap();
    let again = restart(store);
    assert!(again.cache_warm());
    assert_eq!(conflicts(&again), expected, "from a snapshot");
  }
  // one file after the other, with every page out of memory
  let files: Vec<_> = folder.files().iter().filter(|(p, _)| p.starts_with("log/")).collect();
  for backwards in [false, true] {
    let mut late = replica(device(98));
    late.set_page_cache_budget(0);
    for i in 0..files.len() {
      let (path, data) = files[if backwards { files.len() - 1 - i } else { i }];
      late.storage_mut().put(path, data.clone());
      late.refresh().unwrap();
      late.write_snapshot().unwrap();
      late = restart(&late);
      late.set_page_cache_budget(0);
    }
    assert_eq!(conflicts(&late), expected, "file by file, backwards: {backwards}");
  }
  expected.0
}

/// Kind, item, device of the winner, device and seq of the loser.
type Short = (ConflictKind, Uuid, u128, u128, u64);

fn short(found: &[Conflict]) -> Vec<Short> {
  let mut out: Vec<_> = found
    .iter()
    .map(|c| {
      let (winner, loser) = (c.winner.device.as_u128(), c.loser.device.as_u128());
      (c.kind, c.item, winner, loser, c.loser.seq)
    })
    .collect();
  out.sort_by_key(|c| (c.1, c.2, c.3));
  out
}

fn last_seq(store: &Replica) -> u64 {
  let status = store.sync_status();
  let own = status.devices.iter().find(|d| d.device == store.device());
  own.unwrap().last_seq.unwrap()
}

fn delete_entry(id: Uuid) -> Op {
  Op::DeleteEntry { id }
}

fn update_page(id: PageId, title: Option<&str>, section: Option<SectionId>, pos: Option<&str>) -> Op {
  Op::UpdatePage {
    id,
    title: title.map(Into::into),
    level: None,
    section,
    pos: pos.map(Into::into),
    modified_ms: None,
  }
}

fn update_entry(id: Uuid, name: Option<&str>, parent: Option<Option<SectionGroupId>>, pos: Option<&str>) -> Op {
  Op::UpdateEntry {
    id,
    name: name.map(Into::into),
    color: None,
    parent,
    pos: pos.map(Into::into),
  }
}

fn move_block(id: BlockId, x: f32) -> Op {
  Op::UpdateBlock {
    id,
    position: Some(Point::new(x, 0.0)),
    size: None,
    anchor: None,
    pos: None,
    content: None,
  }
}

fn draw(block: BlockId) -> Op {
  Op::AddStrokes {
    block,
    strokes: vec![stroke(5.0)],
    after: None,
    revive: false,
  }
}

fn typed(store: &mut Replica, block: BlockId, new: &str) {
  let BlockContent::Text(mut now) = store.block(block).unwrap().unwrap().block.content else {
    panic!("not text")
  };
  let TextItem::Paragraph(p) = &mut now.items[0] else {
    panic!("not a paragraph")
  };
  p.runs = vec![oxnote_core::TextRun::plain(new)];
  let op = store.text_update(block, &now).unwrap().unwrap();
  store.apply(vec![op], 3).unwrap();
}

/// Each kind of delete, the item it names and a write to that item.
fn deletes(ids: Ids) -> Vec<(Op, Uuid, Op)> {
  let (g, s, p) = (ids.g.0, ids.s.0, ids.p.0);
  vec![
    (Op::DeleteBlock { id: ids.ink }, ids.ink.0, move_block(ids.ink, 9.0)),
    (
      Op::DeletePage { id: ids.p },
      p,
      update_page(ids.p, Some("mine"), None, None),
    ),
    (delete_entry(s), s, update_entry(s, Some("mine"), None, None)),
    (delete_entry(g), g, update_entry(g, Some("mine"), None, None)),
  ]
}

type Edit = fn(&mut Replica, Ids);

/// Edits, and how many of [`deletes`], from the group down, take them along.
const EDITS: [(&str, usize, Edit); 13] = [
  ("draw", 4, |s, ids| s.apply(vec![draw(ids.ink)], 3).unwrap()),
  ("move block", 4, |s, ids| {
    s.apply(vec![move_block(ids.ink, 5.0)], 3).unwrap()
  }),
  ("type", 3, |s, ids| typed(s, ids.text, "hello brave world")),
  ("new block", 3, |s, ids| {
    s.apply(vec![create_block(ids.p, ink_block(vec![stroke(1.0)]))], 3)
      .unwrap()
  }),
  ("retitle", 3, |s, ids| {
    s.apply(vec![update_page(ids.p, Some("new"), None, None)], 3).unwrap()
  }),
  ("reorder page", 3, |s, ids| {
    s.apply(vec![update_page(ids.p, None, None, Some("a5"))], 3).unwrap()
  }),
  ("background", 3, |s, ids| {
    let (page, background) = (ids.p, None);
    s.apply(vec![Op::SetPageBackground { page, background }], 3).unwrap()
  }),
  ("new page", 2, |s, ids| {
    s.apply(vec![create_page(PageId::new(), ids.s, "a7", "new")], 3)
      .unwrap()
  }),
  ("rename section", 2, |s, ids| {
    s.apply(vec![update_entry(ids.s.0, Some("new"), None, None)], 3)
      .unwrap()
  }),
  ("reorder section", 2, |s, ids| {
    s.apply(vec![update_entry(ids.s.0, None, None, Some("a5"))], 3).unwrap()
  }),
  ("move a page in", 2, |s, ids| {
    // `q` is there already, so this is a write like any other
    s.apply(vec![update_page(ids.q, None, Some(ids.s), None)], 3).unwrap()
  }),
  ("new section", 1, |s, ids| {
    let (id, parent) = (SectionId::new(), Some(ids.g));
    let (pos, name, color) = ("a7".into(), "new".into(), None);
    let op = Op::CreateSection {
      id,
      parent,
      pos,
      name,
      color,
    };
    s.apply(vec![op], 3).unwrap()
  }),
  ("rename group", 1, |s, ids| {
    s.apply(vec![update_entry(ids.g.0, Some("new"), None, None)], 3)
      .unwrap()
  }),
];

#[test]
fn a_delete_reports_the_newest_edit_of_each_device_in_both_orders() {
  for level in 0..4 {
    for (what, lost_to, edit) in EDITS {
      if lost_to < 4 - level {
        continue;
      }
      for (delete_first, wrote_last) in [(false, false), (false, true), (true, false), (true, true)] {
        let what = format!("{what}, level {level}, delete first: {delete_first}, wrote last: {wrote_last}");
        let (mut all, ids) = devices(3);
        let (delete, item, own) = deletes(ids).swap_remove(level);
        let [one, two, deleter] = &mut all[..] else { panic!() };
        // two devices edit, the first twice; the third deletes, maybe after an edit of its own
        if !delete_first {
          get_ahead(deleter);
        } else {
          get_ahead(one);
          get_ahead(two);
        }
        edit(one, ids);
        one
          .apply(vec![update_entry(ids.t.0, Some("else"), None, None)], 3)
          .unwrap();
        edit(two, ids);
        let expected = [
          (ConflictKind::DeleteWon, item, 3, 1, last_seq(one) - 1),
          (ConflictKind::DeleteWon, item, 3, 2, last_seq(two)),
        ];
        if wrote_last {
          deleter.apply(vec![own], 3).unwrap();
        }
        deleter.apply(vec![delete], 4).unwrap();
        let found = settle(&mut all);
        let lost: Vec<_> = found
          .into_iter()
          .filter(|c| c.kind == ConflictKind::DeleteWon)
          .collect();
        assert_eq!(short(&lost), expected, "{what}");
      }
    }
  }
}

#[test]
fn a_delete_does_not_report_what_its_device_had_seen() {
  for level in 0..4 {
    for (what, _, edit) in EDITS {
      let (mut all, ids) = devices(2);
      edit(&mut all[0], ids);
      let [one, deleter] = &mut all[..] else { panic!() };
      sync(one, deleter);
      let (delete, ..) = deletes(ids).swap_remove(level);
      deleter.apply(vec![delete], 4).unwrap();
      assert_eq!(settle(&mut all), [], "{what}, level {level}");
    }
  }
}

/// Only bookkeeping: the page is no other for it.
#[test]
fn a_modified_time_is_no_edit_that_a_delete_drops() {
  for delete_first in [false, true] {
    let (mut all, ids) = devices(2);
    get_ahead(&mut all[usize::from(!delete_first)]);
    let touch = Op::UpdatePage {
      id: ids.p,
      title: None,
      level: None,
      section: None,
      pos: None,
      modified_ms: Some(5),
    };
    all[0].apply(vec![touch], 3).unwrap();
    all[1].apply(vec![Op::DeletePage { id: ids.p }], 3).unwrap();
    assert_eq!(settle(&mut all), []);
  }
}

#[test]
fn a_page_moved_out_of_the_deleted_section_takes_its_edits_along() {
  for delete_first in [false, true] {
    // moved by the device that edits, or by another one that knows the edit
    for other in [false, true] {
      let (mut all, ids) = devices(3);
      let [one, two, deleter] = &mut all[..] else { panic!() };
      if delete_first {
        get_ahead(one);
      } else {
        get_ahead(deleter);
      }
      one.apply(vec![draw(ids.ink)], 3).unwrap();
      sync(one, two);
      let mover = if other { two } else { one };
      mover
        .apply(vec![update_page(ids.p, None, Some(ids.t), None)], 3)
        .unwrap();
      deleter.apply(vec![delete_entry(ids.s.0)], 3).unwrap();
      assert_eq!(settle(&mut all), [], "delete first: {delete_first}, other: {other}");
      assert_eq!(all[0].notebook().pages().count(), 1);
    }
  }
}

#[test]
fn a_page_moved_into_the_deleted_section_is_lost_with_all_edits() {
  for delete_first in [false, true] {
    let (mut all, ids) = devices(3);
    let page = PageId::new();
    let ink = ink_block(vec![stroke(0.0)]);
    let block = ink.id;
    all[0]
      .apply(vec![create_page(page, ids.t, "a0", "R"), create_block(page, ink)], 2)
      .unwrap();
    let [one, two, deleter] = &mut all[..] else { panic!() };
    sync(one, two);
    sync(one, deleter);
    if delete_first {
      get_ahead(one);
    } else {
      get_ahead(deleter);
    }
    one.apply(vec![update_page(page, None, Some(ids.s), None)], 3).unwrap();
    two.apply(vec![draw(block)], 3).unwrap();
    deleter.apply(vec![delete_entry(ids.s.0)], 3).unwrap();
    let expected = [
      (ConflictKind::DeleteWon, ids.s.0, 3, 1, last_seq(one)),
      (ConflictKind::DeleteWon, ids.s.0, 3, 2, last_seq(two)),
    ];
    assert_eq!(short(&settle(&mut all)), expected, "delete first: {delete_first}");
  }
}

/// Block, page, section and group, each deleted by another device: the first delete in the common order took the edit.
#[test]
fn an_edit_below_several_deletes_is_reported_once() {
  let order = |n: usize| -> Vec<usize> {
    let mut left = vec![0, 1, 2, 3];
    let mut n = n;
    (1..=4).rev().map(|k| (left.remove(n % k), n /= k).0).collect()
  };
  for n in 0..24 {
    for edit_at in 0..=4 {
      let (mut all, ids) = devices(5);
      let mut clock = 0;
      let mut write = |store: &mut Replica, op: Op| {
        clock += 3;
        get_ahead_by(store, clock);
        store.apply(vec![op], 3).unwrap();
      };
      let order = order(n);
      for (i, level) in order.iter().enumerate() {
        if i == edit_at {
          write(&mut all[0], draw(ids.ink));
        }
        write(&mut all[level + 1], deletes(ids).swap_remove(*level).0);
      }
      if edit_at == 4 {
        write(&mut all[0], draw(ids.ink));
      }
      let item = deletes(ids).swap_remove(order[0]).1;
      let expected = [(
        ConflictKind::DeleteWon,
        item,
        order[0] as u128 + 2,
        1,
        last_seq(&all[0]),
      )];
      assert_eq!(short(&settle(&mut all)), expected, "{order:?}, edit at {edit_at}");
    }
  }
}

/// The page stays open on the device that edits: it reads the delete and writes on.
#[test]
fn an_edit_after_the_delete_was_read_does_not_hide_the_one_before() {
  for delete in [
    |ids: Ids| delete_entry(ids.s.0),
    |ids: Ids| Op::DeletePage { id: ids.p },
  ] {
    for delete_first in [false, true] {
      let (mut all, ids) = devices(2);
      get_ahead(&mut all[usize::from(!delete_first)]);
      all[0]
        .apply(vec![draw(ids.ink), update_page(ids.p, Some("new"), None, None)], 3)
        .unwrap();
      all[1].apply(vec![delete(ids)], 3).unwrap();
      let before = short(&settle(&mut all));
      assert_eq!(before.len(), 1);
      all[0]
        .apply(vec![draw(ids.ink), update_page(ids.p, Some("newer"), None, None)], 5)
        .unwrap();
      assert_eq!(short(&settle(&mut all)), before);
    }
  }
}

/// A deleted page or section never comes back: undo makes it again under another id. A page made again takes blocks along that
/// were not deleted themselves.
#[test]
fn undoing_a_delete_does_not_hide_the_edit_it_dropped() {
  for section in [false, true] {
    for edit_first in [false, true] {
      let (mut all, ids) = devices(2);
      if edit_first {
        get_ahead(&mut all[1]);
      }
      all[0].apply(vec![draw(ids.ink)], 3).unwrap();
      let deleter = &mut all[1];
      let old = deleter.block(ids.ink).unwrap().unwrap().block;
      let (delete, item) = match section {
        true => (delete_entry(ids.s.0), ids.s.0),
        false => (Op::DeletePage { id: ids.p }, ids.p.0),
      };
      deleter.apply(vec![delete], 3).unwrap();
      let again = PageId::new();
      deleter
        .apply(vec![create_page(again, ids.t, "a0", "P"), create_block(again, old)], 4)
        .unwrap();
      let found = short(&settle(&mut all));
      let strokes = match all[0].block(ids.ink).unwrap().unwrap().block.content {
        BlockContent::Ink(ink) => ink.strokes.len(),
        _ => panic!(),
      };
      // the drawing that sorts after the undo goes into the block that is there again
      if strokes == 1 {
        assert_eq!(found, [(ConflictKind::DeleteWon, item, 2, 1, last_seq(&all[0]))]);
      } else {
        assert!(!edit_first);
        assert_eq!(found, []);
      }
    }
  }
}

#[derive(Clone, Copy, Debug)]
enum Replace {
  Update,
  Create,
  /// On another page.
  Move,
  /// By something that does not merge.
  Table,
}

const REPLACES: [Replace; 4] = [Replace::Update, Replace::Create, Replace::Move, Replace::Table];

fn replace(store: &mut Replica, ids: Ids, how: Replace, new: &str) {
  let old = store.block(ids.text).unwrap().unwrap();
  let update = |content| Op::UpdateBlock {
    id: ids.text,
    position: None,
    size: None,
    anchor: None,
    pos: None,
    content: Some(content),
  };
  let block = Block {
    content: text(new),
    ..old.block
  };
  let op = match how {
    Replace::Update => update(text(new)),
    Replace::Create => create_block(old.page, block),
    Replace::Move => create_block(ids.q, block),
    Replace::Table => update(BlockContent::Text(TextContent {
      items: vec![TextItem::Table(Default::default())],
    })),
  };
  store.apply(vec![op], 3).unwrap();
}

#[test]
fn a_replaced_text_reports_the_typing_it_drops_in_both_orders() {
  for how in REPLACES {
    for replace_first in [false, true] {
      let what = format!("{how:?}, replace first: {replace_first}");
      let (mut all, ids) = devices(3);
      let [one, two, replacer] = &mut all[..] else { panic!() };
      // the first has typed before, and all have seen that
      typed(one, ids.text, "hello brave world");
      sync(one, two);
      sync(one, replacer);
      if replace_first {
        get_ahead(one);
        get_ahead(two);
      } else {
        get_ahead(replacer);
      }
      typed(one, ids.text, "hello brave new world");
      typed(one, ids.text, "hello brave new world!");
      typed(two, ids.text, "oh hello brave world");
      replace(replacer, ids, how, "quite another text");
      let expected = [
        (ConflictKind::TextReplaced, ids.text.0, 3, 1, last_seq(one)),
        (ConflictKind::TextReplaced, ids.text.0, 3, 2, last_seq(two)),
      ];
      // typing in the new text is no loss
      if !matches!(how, Replace::Table) {
        typed(replacer, ids.text, "quite another long text");
      }
      let found = settle(&mut all);
      let lost: Vec<_> = found
        .iter()
        .filter(|c| c.kind == ConflictKind::TextReplaced)
        .cloned()
        .collect();
      assert_eq!(short(&lost), expected, "{what}");
      // the two that typed at the same time merged before that, or not at all
      let others = found.iter().filter(|c| c.kind != ConflictKind::TextReplaced);
      let others: Vec<_> = others.map(|c| (c.kind, c.winner.device, c.loser.device)).collect();
      match replace_first {
        true => assert_eq!(others, [], "{what}"),
        false => assert_eq!(others, [(ConflictKind::TextMerged, device(1), device(2))], "{what}"),
      }
    }
  }
}

#[test]
fn a_replaced_text_does_not_report_typing_its_device_had_seen() {
  for how in REPLACES {
    let (mut all, ids) = devices(2);
    typed(&mut all[0], ids.text, "hello brave world");
    let [one, replacer] = &mut all[..] else { panic!() };
    sync(one, replacer);
    replace(replacer, ids, how, "quite another text");
    assert_eq!(settle(&mut all), [], "{how:?}");
  }
}

/// The first replacement dropped the typing, whatever came after it.
#[test]
fn typing_in_a_text_replaced_twice_is_lost_to_the_first() {
  for typed_at in 0..3 {
    let (mut all, ids) = devices(2);
    let [one, replacer] = &mut all[..] else { panic!() };
    for n in 0..3 {
      if n == typed_at {
        typed(one, ids.text, "hello brave world");
      }
      get_ahead(one);
      get_ahead(replacer);
      if n < 2 {
        replace(replacer, ids, Replace::Update, &format!("text {n}"));
      }
    }
    let found = settle(&mut all);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].kind, ConflictKind::TextReplaced);
    assert_eq!(found[0].winner.seq, 21, "typed at {typed_at}");
  }
}

/// An update whose predecessor is not there yet shows nowhere, and is lost all the same.
#[test]
fn typing_that_waits_when_the_text_is_replaced_is_reported() {
  for replace_first in [false, true] {
    let (mut all, ids) = devices(3);
    let [one, two, replacer] = &mut all[..] else { panic!() };
    typed(two, ids.text, "hello brave world");
    sync(two, one);
    get_ahead(if replace_first { one } else { replacer });
    typed(one, ids.text, "hello brave new world");
    replace(replacer, ids, Replace::Update, "quite another text");
    let mut reader = replica(device(9));
    sync(&all[0], &mut reader);
    let two = format!("log/{}/", device(2));
    let gone: Vec<_> = reader
      .storage()
      .files()
      .keys()
      .filter(|p| p.starts_with(&two))
      .cloned()
      .collect();
    let mut folder = reader.storage().clone();
    for path in gone {
      oxnote_store::Storage::remove(&mut folder, &path).unwrap();
    }
    let mut reader = Store::open_with_cache(folder, MemoryStorage::new(), device(9)).unwrap();
    // the update waits when the text is replaced, also in a snapshot
    reader.write_snapshot().unwrap();
    let mut reader = restart(&reader);
    sync(&all[2], &mut reader);
    let lost = (ConflictKind::TextReplaced, ids.text.0, 3, 1, last_seq(&all[0]));
    assert_eq!(short(&conflicts(&reader).0), [lost]);
    let found = short(&settle(&mut all));
    assert_eq!(found[0], lost);
    assert_eq!(found[1].3, 2);
  }
}

#[test]
fn each_side_of_two_replaced_texts_is_reported() {
  let (mut all, ids) = devices(2);
  typed(&mut all[0], ids.text, "typed by one");
  replace(&mut all[1], ids, Replace::Update, "text of two");
  settle(&mut all);
  typed(&mut all[1], ids.text, "typed by two");
  replace(&mut all[0], ids, Replace::Update, "text of one");
  let found = settle(&mut all);
  let lost: Vec<_> = found.iter().map(|c| (c.kind, c.loser.device)).collect();
  assert_eq!(
    lost,
    [
      (ConflictKind::TextReplaced, device(2)),
      (ConflictKind::TextReplaced, device(1))
    ]
  );
}

/// Drawn on a page that its device knew to be gone. The page comes back, and another device deletes it then.
#[test]
fn an_edit_on_a_hidden_page_that_came_back_is_lost_to_the_next_delete() {
  for typing in [false, true] {
    let (mut all, ids) = devices(4);
    let [one, mover, first, second] = &mut all[..] else {
      panic!()
    };
    first.apply(vec![delete_entry(ids.s.0)], 3).unwrap();
    sync(first, one);
    match typing {
      true => typed(one, ids.text, "hello brave world"),
      false => one.apply(vec![draw(ids.ink)], 3).unwrap(),
    }
    get_ahead(mover);
    mover
      .apply(vec![update_page(ids.p, None, Some(ids.t), None)], 3)
      .unwrap();
    let edit = last_seq(one);
    get_ahead_by(second, 40);
    second.apply(vec![Op::DeletePage { id: ids.p }], 3).unwrap();
    let expected = [
      (ConflictKind::DeleteWon, ids.p.0, 4, 1, edit),
      (ConflictKind::DeleteWon, ids.p.0, 4, 2, last_seq(mover)),
    ];
    assert_eq!(short(&settle(&mut all)), expected, "typing: {typing}");
  }
}

/// Typing whose text was replaced and whose section was deleted is listed once: as what came first in the common order.
#[test]
fn typing_that_a_replacement_and_a_delete_take_is_listed_once() {
  for delete_first in [false, true] {
    let (mut all, ids) = devices(3);
    let [one, replacer, deleter] = &mut all[..] else {
      panic!()
    };
    match delete_first {
      true => {
        get_ahead(one);
        get_ahead(replacer);
      }
      false => get_ahead(deleter),
    }
    typed(one, ids.text, "hello brave world");
    replace(replacer, ids, Replace::Update, "quite another text");
    deleter.apply(vec![delete_entry(ids.s.0)], 3).unwrap();
    let typing = match delete_first {
      true => (ConflictKind::DeleteWon, ids.s.0, 3, 1, last_seq(one)),
      false => (ConflictKind::TextReplaced, ids.text.0, 2, 1, last_seq(one)),
    };
    let replacement = (ConflictKind::DeleteWon, ids.s.0, 3, 2, last_seq(replacer));
    let mut expected = vec![typing, replacement];
    expected.sort_by_key(|c| (c.1, c.2, c.3));
    assert_eq!(short(&settle(&mut all)), expected, "delete first: {delete_first}");
  }
}

/// A block made again on another page takes its edits along, also to a page that is deleted, and also those of a device
/// that had read that delete.
#[test]
fn edits_of_a_block_made_again_on_a_deleted_page_are_reported() {
  for known in [false, true] {
    let (mut all, ids) = devices(3);
    let [one, two, deleter] = &mut all[..] else { panic!() };
    deleter.apply(vec![Op::DeletePage { id: ids.q }], 3).unwrap();
    if known {
      sync(deleter, one);
    }
    one.apply(vec![draw(ids.ink)], 3).unwrap();
    get_ahead(two);
    let block = two.block(ids.ink).unwrap().unwrap().block;
    two.apply(vec![create_block(ids.q, block)], 3).unwrap();
    let expected = [
      (ConflictKind::DeleteWon, ids.q.0, 3, 1, last_seq(one)),
      (ConflictKind::DeleteWon, ids.q.0, 3, 2, last_seq(two)),
    ];
    assert_eq!(short(&settle(&mut all)), expected, "delete known: {known}");
  }
}

/// Every block that lost edits counts once, also when far more did than the list keeps.
#[test]
fn many_blocks_with_lost_edits_count_once_each() {
  const N: usize = 300;
  for delete_wins in [false, true] {
    let (mut all, ids) = devices(2);
    let blocks: Vec<_> = (0..N).map(|_| ink_block(Vec::new())).collect();
    let made = blocks.iter().map(|b| create_block(ids.p, b.clone())).collect();
    let [one, two] = &mut all[..] else { panic!() };
    one.apply(made, 2).unwrap();
    sync(one, two);
    get_ahead_by(if delete_wins { &mut *two } else { &mut *one }, 3 * N);
    for x in [1.0, 2.0] {
      one
        .apply(blocks.iter().map(|b| move_block(b.id, x)).collect(), 3)
        .unwrap();
    }
    two
      .apply(blocks.iter().map(|b| Op::DeleteBlock { id: b.id }).collect(), 3)
      .unwrap();
    let mut folder = one.storage().clone();
    copy_files(two.storage(), &mut folder);
    let fresh = Store::open(folder, device(99)).unwrap();
    sync(two, one);
    sync(one, two);
    for (name, store) in [("one", &*one), ("two", &*two), ("fresh", &fresh)] {
      let (listed, count) = conflicts(store);
      assert_eq!(
        (listed.len(), count),
        (200, N as u64),
        "{name}, delete wins: {delete_wins}"
      );
    }
  }
}

/// The summary counts conflicts, not edits: one move of a page writes several fields, each a conflict of its own, and an
/// edit that was overwritten can be lost to a delete as well.
#[test]
fn the_summary_counts_conflicts_with_lost_edits() {
  let (mut all, ids) = devices(2);
  let [one, two] = &mut all[..] else { panic!() };
  one
    .apply(vec![update_page(ids.p, None, Some(ids.t), Some("b0"))], 3)
    .unwrap();
  two
    .apply(vec![update_page(ids.p, None, Some(ids.t), Some("b1"))], 3)
    .unwrap();
  settle(&mut all);
  assert_eq!(
    all[0].sync_status().summary(),
    "in sync (2 devices), 2 conflicts with lost edits"
  );

  let (mut all, ids) = devices(2);
  let [one, two] = &mut all[..] else { panic!() };
  one.apply(vec![update_page(ids.p, Some("one"), None, None)], 3).unwrap();
  get_ahead(two);
  two
    .apply(
      vec![
        update_page(ids.p, Some("two"), None, None),
        Op::DeletePage { id: ids.p },
      ],
      3,
    )
    .unwrap();
  let found: Vec<_> = settle(&mut all).iter().map(|c| (c.kind, c.loser)).collect();
  assert_eq!(found.len(), 2);
  assert_eq!(found[0].1, found[1].1);
  assert_eq!(
    all[0].sync_status().summary(),
    "in sync (2 devices), 2 conflicts with lost edits"
  );
}

/// Seq, clock, what the writer had read (device and seq) if the line says so, and the op.
type Line<'a> = (u64, u64, Option<&'a [(u128, u64)]>, Op);

/// Writes a log file by hand.
fn put_log(folder: &mut MemoryStorage, writer: u128, file: u32, ops: &[Line]) {
  let lines = ops.iter().map(|(seq, clock, seen, op)| {
    let mut line = serde_json::json!({ "seq": seq, "clock": clock, "time": 1, "op": op });
    if let Some(seen) = seen {
      let seen: BTreeMap<_, _> = seen.iter().map(|(d, s)| (device(*d), s)).collect();
      line["seen"] = serde_json::json!(seen);
    }
    format!("{line}\n")
  });
  let data = lines.collect::<String>().into_bytes();
  folder.put(&format!("log/{}/{file:08}.jsonl", device(writer)), data);
}

/// A second installation with the id of device 1 writes an op with a seq that device 1 has used, and had read an edit
/// that the deleting one had not: what a delete knew is worked out anew.
#[test]
fn a_seq_used_twice_lists_the_same_live_as_opened_again() {
  let (s, p) = (SectionId(Uuid::from_u128(77)), PageId(Uuid::from_u128(78)));
  let name = |n: &str| Op::SetNotebook {
    name: Some(n.into()),
    color: None,
  };
  let mut folder = replica(device(9)).storage().clone();
  put_log(
    &mut folder,
    1,
    0,
    &[
      (1, 1, Some(&[]), create_section(s, "a0", "S")),
      (2, 2, None, create_page(p, s, "a0", "P")),
      (3, 3, None, name("a")),
      (4, 4, None, name("b")),
      (5, 12, None, Op::DeletePage { id: p }),
    ],
  );
  put_log(
    &mut folder,
    2,
    0,
    &[(1, 10, Some(&[(1, 4)]), update_page(p, Some("edited"), None, None))],
  );
  let mut live = Store::open(folder.clone(), device(9)).unwrap();
  assert_eq!(live.sync_status().conflict_count, 1);
  for folder in [&mut folder, live.storage_mut()] {
    put_log(folder, 1, 1, &[(3, 20, Some(&[(2, 1)]), name("c"))]);
  }
  live.refresh().unwrap();
  let fresh = Store::open(folder, device(9)).unwrap();
  assert_eq!(conflicts(&live), conflicts(&fresh));
}

/// A clone with the id of device 1 left a conflict copy that begins in the middle of a segment. A store that read the
/// segment before the copy came lists what one does that reads both at once.
#[test]
fn a_copy_that_begins_inside_a_segment_lists_the_same_live_as_opened_again() {
  let (s, p) = (SectionId(Uuid::from_u128(77)), PageId(Uuid::from_u128(78)));
  let name = |n: &str| Op::SetNotebook {
    name: Some(n.into()),
    color: None,
  };
  let title = |n: &str| update_page(p, Some(n), None, None);
  let mut folder = replica(device(9)).storage().clone();
  let start = [
    (1, 1, Some(&[][..]), create_section(s, "a0", "S")),
    (2, 2, None, create_page(p, s, "a0", "P")),
  ];
  put_log(&mut folder, 1, 0, &start);
  let own = [
    (3, 3, None, title("3")),
    (4, 4, None, name("4")),
    (5, 5, None, title("5")),
  ];
  put_log(&mut folder, 1, 1, &own);
  let mut live = Store::open(folder.clone(), device(9)).unwrap();
  let mut other = MemoryStorage::new();
  let clone = [(4, 20, Some(&[][..]), name("clone 4")), (5, 21, None, name("clone 5"))];
  put_log(&mut other, 1, 1, &clone);
  let copy = other.files().values().next().unwrap().clone();
  put_log(&mut other, 2, 0, &[(1, 30, Some(&[(1, 5)]), Op::DeletePage { id: p })]);
  // it read the copy, but not the segment
  let delete = String::from_utf8(other.files().last_key_value().unwrap().1.clone()).unwrap();
  let missing = format!(r#""missing":{{"{}":[[3,3]]}},"op":"#, device(1));
  let delete = delete.replacen(r#""op":"#, &missing, 1);
  let copy_path = format!("log/{}/00000001 (conflicted copy).jsonl", device(1));
  let delete_path = format!("log/{}/00000000.jsonl", device(2));
  for (path, data) in [(copy_path, copy), (delete_path, delete.into_bytes())] {
    folder.put(&path, data.clone());
    live.storage_mut().put(&path, data);
    live.refresh().unwrap();
  }
  let fresh = Store::open(folder, device(9)).unwrap();
  assert_eq!(conflicts(&fresh).1, 1);
  assert_eq!(conflicts(&live), conflicts(&fresh));
}

/// Two installations with the id of device 1 wrote one after the other, the second from a number on that the first had
/// used: a delete that had not read an edit before that number lists it, however the segments came in.
#[test]
fn a_segment_that_begins_inside_the_one_before_lists_the_same_live_as_opened_again() {
  let (s, p) = (SectionId(Uuid::from_u128(77)), PageId(Uuid::from_u128(78)));
  let title = |n: &str| update_page(p, Some(n), None, None);
  let first = [
    (1, 1, Some(&[][..]), create_section(s, "a0", "S")),
    (2, 2, None, create_page(p, s, "a0", "P")),
    (3, 3, None, title("3")),
    (4, 4, None, title("4")),
  ];
  let second = [(4, 10, Some(&[][..]), title("another 4"))];
  let mut other = MemoryStorage::new();
  put_log(&mut other, 1, 0, &first);
  put_log(&mut other, 1, 1, &second);
  put_log(&mut other, 2, 0, &[(1, 30, Some(&[(1, 4)]), Op::DeletePage { id: p })]);
  let delete_path = format!("log/{}/00000000.jsonl", device(2));
  let delete = String::from_utf8(other.files()[&delete_path].clone()).unwrap();
  let missing = format!(r#""missing":{{"{}":[[3,3]]}},"op":"#, device(1));
  other.put(&delete_path, delete.replacen(r#""op":"#, &missing, 1).into_bytes());
  let base = replica(device(9)).storage().clone();
  let mut folder = base.clone();
  copy_files(&other, &mut folder);
  let fresh = Store::open(folder, device(9)).unwrap();
  let (list, count) = conflicts(&fresh);
  assert_eq!(count, 1);
  assert_eq!(list[0].loser.seq, 3);
  let paths: Vec<_> = other.files().keys().collect();
  for order in [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]] {
    let mut live = Store::open(base.clone(), device(9)).unwrap();
    for i in order {
      live.storage_mut().put(paths[i], other.files()[paths[i]].clone());
      live.refresh().unwrap();
    }
    assert_eq!(conflicts(&live), conflicts(&fresh), "{order:?}");
  }
}

/// A page is there before the section it names. The section then turns out to be in a deleted group, and the page with
/// it is lost.
#[test]
fn a_section_that_comes_later_into_a_deleted_group_takes_its_pages_along() {
  let id = |n: u128| Uuid::from_u128(n);
  let (g, s, p) = (SectionGroupId(id(76)), SectionId(id(77)), PageId(id(78)));
  let group = Op::CreateGroup {
    id: g,
    parent: None,
    pos: "a0".into(),
    name: "G".into(),
  };
  // without another section the new one lands at the top (M12-10)
  let other = create_section(SectionId(id(79)), "a0", "T");
  let mut folder = replica(device(9)).storage().clone();
  put_log(
    &mut folder,
    1,
    0,
    &[
      (1, 1, Some(&[]), group),
      (2, 2, None, other),
      (3, 12, None, delete_entry(g.0)),
    ],
  );
  put_log(
    &mut folder,
    2,
    0,
    &[(1, 10, Some(&[(1, 2)]), create_page(p, s, "a0", "P"))],
  );
  let mut live = Store::open(folder.clone(), device(9)).unwrap();
  assert_eq!(live.sync_status().conflict_count, 0);
  let section = Op::CreateSection {
    id: s,
    parent: Some(g),
    pos: "a0".into(),
    name: "S".into(),
    color: None,
  };
  for folder in [&mut folder, live.storage_mut()] {
    put_log(folder, 3, 0, &[(1, 20, Some(&[(1, 2)]), section.clone())]);
  }
  live.refresh().unwrap();
  let fresh = Store::open(folder, device(9)).unwrap();
  let found = conflicts(&fresh).0;
  assert!(found.iter().any(|c| c.loser.device == device(2)), "{found:?}");
  assert_eq!(conflicts(&live), conflicts(&fresh));
}

/// Whatever else the notebook has, here nothing.
#[test]
fn an_entry_made_in_the_only_group_while_that_is_deleted_is_hidden() {
  let group = SectionGroupId::new();
  let create_group = |id, parent| Op::CreateGroup {
    id,
    parent,
    pos: "a0".into(),
    name: "G".into(),
  };
  let made = [
    Op::CreateSection {
      id: SectionId::new(),
      parent: Some(group),
      pos: "a0".into(),
      name: "S".into(),
      color: None,
    },
    create_group(SectionGroupId::new(), Some(group)),
  ];
  for made in made {
    for delete_first in [false, true] {
      let mut all: Vec<_> = (1..=2).map(|d| replica(device(d))).collect();
      all[0].apply(vec![create_group(group, None)], 1).unwrap();
      let [deleter, writer] = &mut all[..] else { panic!() };
      sync(deleter, writer);
      get_ahead(if delete_first { writer } else { deleter });
      deleter.apply(vec![delete_entry(group.0)], 2).unwrap();
      writer.apply(vec![made.clone()], 2).unwrap();
      let expected = [(ConflictKind::DeleteWon, group.0, 1, 2, last_seq(writer))];
      let what = format!("{made:?}, delete first: {delete_first}");
      assert_eq!(short(&settle(&mut all)), expected, "{what}");
      assert_eq!(all[0].notebook().entries, [], "{what}");
    }
  }
}

struct Rng(u64);

impl Rng {
  fn below(&mut self, n: usize) -> usize {
    self.0 ^= self.0 >> 12;
    self.0 ^= self.0 << 25;
    self.0 ^= self.0 >> 27;
    (self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 33) as usize % n.max(1)
  }

  fn pick<T: Copy>(&mut self, items: &[T]) -> Option<T> {
    (!items.is_empty()).then(|| items[self.below(items.len())])
  }

  fn id(&mut self) -> Uuid {
    Uuid::from_u128((self.below(1 << 31) as u128) << 64 | self.below(1 << 31) as u128)
  }
}

fn random_op(rng: &mut Rng, store: &mut Replica, gone: &mut Vec<BlockId>) -> Option<Op> {
  let meta = store.meta();
  let mut groups = Vec::new();
  let mut sections = Vec::new();
  for (id, e) in &meta.entries {
    match e.kind {
      oxnote_store::state::EntryKind::Group => groups.push(*id),
      _ => sections.push(*id),
    }
  }
  groups.sort();
  sections.sort();
  let mut pages: Vec<_> = meta.pages.keys().copied().collect();
  pages.sort();
  let mut blocks: Vec<_> = store
    .blocks()
    .unwrap()
    .into_iter()
    .map(|b| (b.block.id, b.page))
    .collect();
  blocks.sort();
  let pos = key_between(None, None).unwrap();
  let any_group = [None]
    .into_iter()
    .chain(groups.iter().map(|g| Some(SectionGroupId(*g))))
    .collect::<Vec<_>>();
  let entries: Vec<_> = groups.iter().chain(&sections).copied().collect();
  let parent = rng.pick(&any_group)?;
  let name = format!("n{}", rng.below(1000));
  Some(match rng.below(29) {
    0 if groups.len() < 5 => Op::CreateGroup {
      id: SectionGroupId(rng.id()),
      parent,
      pos,
      name,
    },
    1 if sections.len() < 6 => Op::CreateSection {
      id: SectionId(rng.id()),
      parent,
      pos,
      name,
      color: None,
    },
    2 => update_entry(rng.pick(&entries)?, Some(&name), None, None),
    3 | 4 => update_entry(rng.pick(&entries)?, None, Some(parent), None),
    5 => delete_entry(rng.pick(&entries)?),
    6 | 7 => create_page(PageId(rng.id()), SectionId(rng.pick(&sections)?), &pos, &name),
    8 => update_page(rng.pick(&pages)?, Some(&name), None, None),
    9 | 10 => update_page(rng.pick(&pages)?, None, Some(SectionId(rng.pick(&sections)?)), None),
    11 => Op::DeletePage { id: rng.pick(&pages)? },
    28 => Op::TreeEdits {
      edits: vec![
        update_page(rng.pick(&pages)?, Some(&name), None, None),
        Op::DeletePage { id: rng.pick(&pages)? },
        delete_entry(rng.pick(&entries)?),
        Op::DeletePage { id: rng.pick(&pages)? },
        update_page(rng.pick(&pages)?, None, Some(SectionId(rng.pick(&sections)?)), None),
      ],
    },
    12..=14 => {
      let content = if rng.below(2) == 0 {
        text(&name)
      } else {
        ink_block(Vec::new()).content
      };
      let mut block = Block::new(Point::ZERO, content);
      block.id = BlockId(rng.id());
      create_block(rng.pick(&pages)?, block)
    }
    // made again on any page
    24 | 25 => {
      let content = if rng.below(2) == 0 {
        text(&name)
      } else {
        ink_block(Vec::new()).content
      };
      let mut block = Block::new(Point::ZERO, content);
      block.id = rng.pick(&blocks)?.0;
      create_block(rng.pick(&pages)?, block)
    }
    15 | 16 => move_block(rng.pick(&blocks)?.0, rng.below(100) as f32),
    17 | 18 => draw(rng.pick(&blocks)?.0),
    19 => {
      let id = rng.pick(&blocks)?.0;
      gone.push(id);
      Op::DeleteBlock { id }
    }
    // also one that is there: another device was faster
    26 | 27 => {
      let id = rng.pick(gone)?;
      let known = store.meta().deleted.contains(&id.0) || store.block(id).unwrap().is_some();
      known.then_some(Op::RestoreBlock { id })?
    }
    20 => Op::UpdateBlock {
      id: rng.pick(&blocks)?.0,
      position: None,
      size: None,
      anchor: None,
      pos: None,
      content: Some(text(&name)),
    },
    _ => {
      let id = rng.pick(&blocks)?.0;
      let BlockContent::Text(mut now) = store.block(id).unwrap()?.block.content else {
        return None;
      };
      let TextItem::Paragraph(p) = &mut now.items[0] else {
        panic!()
      };
      p.runs = vec![oxnote_core::TextRun::plain(name)];
      store.text_update(id, &now).unwrap()?
    }
  })
}

type Key = (u64, Uuid, u64);

/// `(text, item, delete or replacement, edit)`.
type Lost = (bool, Uuid, Key, Key);

/// The deletes of `item` and what it is in, up to the first one.
fn chain_of(
  item: Option<Uuid>,
  parent: &BTreeMap<Uuid, Option<Uuid>>,
  deletes: &BTreeMap<Uuid, Key>,
) -> Vec<(Key, Uuid)> {
  let mut chain = Vec::new();
  let mut at = item;
  for _ in 0..50 {
    let Some(id) = at else { break };
    chain.extend(deletes.get(&id).map(|d| (*d, id)));
    at = parent.get(&id).copied().flatten();
  }
  let first = chain.iter().min().copied();
  let end = chain.iter().position(|c| Some(*c) == first).map_or(0, |i| i + 1);
  chain.truncate(end);
  chain
}

type Group = (Uuid, u32, Vec<Uuid>);

struct Write {
  /// What it is lost with.
  item: Uuid,
  key: Key,
  /// The segment it is in: who has read one operation of it has read all before that in there.
  part: u32,
  /// Deletes its device had read when it wrote to what they hid.
  knew: Vec<Uuid>,
  /// The same as if the block it wrote to had not been deleted itself.
  knew_restored: Vec<Uuid>,
  /// The text it was typed into, while a block has that.
  typed: Option<u64>,
  /// The block whose text was replaced, by what, and whether its page was there then.
  replaced: Option<(Uuid, Key, bool)>,
  /// What replaced the text while the block was deleted.
  replaced_if_restored: Option<Key>,
}

impl Write {
  fn group(&self) -> Group {
    (self.key.1, self.part, self.knew_restored.clone())
  }
}

/// The newest edit of a device in each segment: it stands for those before it.
fn newest_of(writes: &[Write], which: impl Fn(&Write) -> bool) -> BTreeMap<Group, Key> {
  let mut newest = BTreeMap::new();
  for w in writes.iter().filter(|w| which(w)) {
    let k = newest.entry(w.group()).or_insert(w.key);
    *k = w.key.max(*k);
  }
  newest
}

/// Lost edits worked out from the whole history, keeping every write; of each device the newest.
fn lost_edits(folder: &MemoryStorage) -> BTreeSet<Lost> {
  let mut ops = Vec::new();
  let mut seen: BTreeMap<(Uuid, u64), (BTreeMap<Uuid, u64>, Missing)> = BTreeMap::new();
  let mut last: BTreeMap<Uuid, (BTreeMap<Uuid, u64>, Missing)> = BTreeMap::new();
  for (path, data) in folder.files() {
    let Some(name) = path.strip_prefix("log/") else {
      continue;
    };
    let writer = Uuid::parse_str(&name[..36]).unwrap();
    let segment: u32 = name[37..45].parse().unwrap();
    let last = last.entry(writer).or_default();
    for e in parse_segment(data, 1).ops {
      if let Some(seen) = e.seen {
        *last = (seen, e.missing);
      }
      seen.insert((writer, e.seq), last.clone());
      let edits = match e.op {
        Op::TreeEdits { edits } => edits,
        op => vec![op],
      };
      ops.extend(
        edits
          .into_iter()
          .map(|op| ((e.clock, writer, e.seq), segment, e.text, e.turn, op)),
      );
    }
  }
  ops.sort_by_key(|o| o.0);
  let unknown = |a: Key, b: Key| {
    let (early, late) = (a.min(b), a.max(b));
    let (seen, missing) = &seen[&(late.1, late.2)];
    let mut missing = missing.get(&early.1).into_iter().flatten();
    early.1 != late.1
      && (seen.get(&early.1).is_none_or(|s| *s < early.2) || missing.any(|(a, b)| (*a..=*b).contains(&early.2)))
  };
  let mut parent: BTreeMap<Uuid, Option<Uuid>> = BTreeMap::new();
  let mut deletes: BTreeMap<Uuid, Key> = BTreeMap::new();
  let mut writes: Vec<Write> = Vec::new();
  // the text each block has, and what replaced those before
  let mut current: BTreeMap<Uuid, u64> = BTreeMap::new();
  let mut replaced: BTreeMap<u64, Key> = BTreeMap::new();
  // of blocks, also while they are deleted
  let mut page_of: BTreeMap<Uuid, Uuid> = BTreeMap::new();
  let mut turns: BTreeMap<Uuid, u32> = BTreeMap::new();
  for (key, part, text, turn, op) in ops {
    let (item, to, delete) = match &op {
      Op::CreateGroup { id, parent, .. } => (id.0, Some(parent.map(|p| p.0)), false),
      Op::CreateSection { id, parent, .. } => (id.0, Some(parent.map(|p| p.0)), false),
      Op::UpdateEntry { id, parent, .. } => (*id, parent.map(|p| p.map(|p| p.0)), false),
      Op::CreatePage { id, section, .. } => (id.0, Some(Some(section.0)), false),
      Op::UpdatePage { id, section, .. } => (id.0, section.map(|s| Some(s.0)), false),
      Op::CreateBlock { page, block, .. } => (block.id.0, Some(Some(page.0)), false),
      Op::UpdateBlock { id, .. } => (id.0, None, false),
      Op::AddStrokes { block, .. } => (block.0, None, false),
      Op::TextUpdate { text, .. } => (text.block.0, None, false),
      Op::DeleteEntry { id } => (*id, None, true),
      Op::DeletePage { id } => (id.0, None, true),
      Op::DeleteBlock { id } => (id.0, None, true),
      Op::RestoreBlock { id } => (id.0, None, false),
      _ => panic!("{op:?}"),
    };
    let turned = turn.is_some_and(|t| t > turns.get(&item).copied().unwrap_or(0));
    if turned {
      turns.insert(item, turn.unwrap());
      if !delete {
        // all is as if it had never been deleted
        deletes.remove(&item);
        let page = page_of[&item];
        parent.insert(item, Some(page));
        let shown = chain_of(Some(page), &parent, &deletes).is_empty();
        for w in writes.iter_mut().filter(|w| w.item == item) {
          w.knew = w.knew_restored.clone();
          if let Some(by) = w.replaced_if_restored.take() {
            w.replaced = Some((item, by, shown));
            w.item = page;
          }
        }
      }
    } else if matches!(op, Op::DeleteBlock { .. }) {
      continue;
    }
    let before = chain_of(Some(item), &parent, &deletes);
    if delete {
      // a block that goes from a page that is there is lost with that, wherever the page goes later
      if matches!(op, Op::DeleteBlock { .. }) && before.is_empty() {
        parent.insert(item, None);
      }
      deletes.entry(item).or_insert(key);
      continue;
    }
    let live = !deletes.contains_key(&item);
    // where it is after this
    let at = if live { to } else { None };
    let chain = chain_of(at.unwrap_or(Some(item)), &parent, &deletes);
    let knew = |chain: &[(Key, Uuid)]| {
      let known = chain.iter().filter(|(d, _)| !unknown(key, *d));
      known.map(|(_, on)| *on).collect::<Vec<_>>()
    };
    let mut write = Write {
      item,
      key,
      part,
      knew: knew(&chain),
      knew_restored: knew(&chain),
      typed: None,
      replaced: None,
      replaced_if_restored: None,
    };
    let page = page_of.get(&item).copied();
    if !live && let Some(page) = page {
      write.knew_restored = knew(&chain_of(Some(page), &parent, &deletes));
    }
    if live || page.is_some() {
      let replaced_by = |w: &mut Write, by: Key, shown: bool| match live {
        true => {
          w.replaced = Some((item, by, shown));
          w.item = page.unwrap();
        }
        false => w.replaced_if_restored = Some(by),
      };
      match &op {
        Op::TextUpdate { text, .. } if current.get(&item) == Some(&text.id) => write.typed = Some(text.id),
        Op::TextUpdate { text, .. } => {
          if let Some(by) = replaced.get(&text.id).filter(|by| unknown(**by, key)) {
            replaced_by(&mut write, *by, chain.is_empty());
          }
        }
        Op::CreateBlock { .. } | Op::UpdateBlock { content: Some(_), .. } => {
          if let Some(old) = current.remove(&item) {
            replaced.insert(old, key);
            let newest = newest_of(&writes, |w| w.typed == Some(old));
            for w in writes.iter_mut().filter(|w| w.typed == Some(old)) {
              w.typed = None;
              if unknown(newest[&w.group()], key) {
                replaced_by(w, key, before.is_empty());
              }
            }
          }
          if let Some(new) = text {
            current.insert(item, new);
          }
        }
        _ => {}
      }
    }
    if live {
      // a block made again elsewhere comes out of what is gone without what its writer did not know
      if let (Op::CreateBlock { page: new, .. }, Some(page)) = (&op, page)
        && new.0 != page
        && !before.is_empty()
      {
        let newest = newest_of(&writes, |w| w.item == item);
        let stays = |w: &&mut Write| w.item == item && unknown(newest[&w.group()], key);
        writes.iter_mut().filter(stays).for_each(|w| w.item = page);
      }
      if let Some(to) = to {
        // a group cannot go into itself
        let mut at = to;
        while let Some(up) = at.filter(|up| *up != item && !deletes.contains_key(up)) {
          at = parent.get(&up).copied().flatten();
        }
        if at != Some(item) {
          parent.insert(item, to);
        }
      }
    }
    if let Op::CreateBlock { page, .. } = &op {
      page_of.insert(item, page.0);
    }
    writes.push(write);
  }
  let mut newest = BTreeMap::new();
  let mut note = |text, item, by: Key, edit: Key| {
    let this = (by.max(edit), edit, by);
    let entry = newest.entry((text, item, by.1, edit.1)).or_insert(this);
    *entry = this.max(*entry);
  };
  for w in writes {
    let chain = chain_of(Some(w.item), &parent, &deletes);
    if let Some((block, by, shown)) = w.replaced
      && (shown || chain.last().is_none_or(|(d, _)| *d > by.max(w.key)))
    {
      note(true, block, by, w.key);
      continue;
    }
    let lost = |(d, on): &(Key, Uuid)| d.1 != w.key.1 && !w.knew.contains(on) && (w.key > *d || unknown(*d, w.key));
    if let Some((delete, on)) = chain.last()
      && chain.iter().all(lost)
    {
      note(false, *on, *delete, w.key);
    }
  }
  newest
    .into_iter()
    .map(|((text, item, ..), (_, edit, by))| (text, item, by, edit))
    .collect()
}

/// One history of three devices; how many deletes and replaced texts took an edit, and how many operations name what
/// they have not read.
fn random_history(seed: u64) -> [usize; 3] {
  let mut total = [0, 0, 0];
  let mut rng = Rng((seed + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15));
  let (mut all, _) = devices(3);
  all.iter_mut().for_each(|s| s.set_segment_limit(3000));
  let mut gone = Vec::new();
  for step in 0..120 {
    let i = rng.below(3);
    match rng.below(10) {
      0 => {
        let from = all[(i + 1 + rng.below(2)) % 3].storage().clone();
        // some of the files come later
        let late = if rng.below(2) == 0 { 0 } else { 1 + rng.below(3) };
        let mut there = MemoryStorage::new();
        for (path, data) in from.files().iter().filter(|_| rng.below(4) >= late) {
          there.put(path, data.clone());
        }
        copy_files(&there, all[i].storage_mut());
        all[i].refresh().unwrap();
      }
      1 if rng.below(3) == 0 => {
        all[i].write_snapshot().unwrap();
        all[i] = restart(&all[i]);
        all[i].set_segment_limit(3000);
        all[i].set_page_cache_budget(rng.below(2) * 1_000_000);
      }
      _ => {
        if let Some(op) = random_op(&mut rng, &mut all[i], &mut gone) {
          all[i].apply(vec![op], step).unwrap();
        }
      }
    }
    // what is kept of the list meets later operations
    all[i].sync_status();
  }
  let found = settle(&mut all);
  let key = |k: oxnote_store::OrderKey| (k.clock, k.device, k.seq);
  let logs = all[0].storage().files().iter().filter(|(p, _)| p.starts_with("log/"));
  let ops: Vec<_> = logs.flat_map(|(_, data)| parse_segment(data, 1).ops).collect();
  let blocks: BTreeSet<_> = ops
    .iter()
    .filter_map(|e| match &e.op {
      Op::CreateBlock { block, .. } => Some(block.id.0),
      _ => None,
    })
    .collect();
  let took = found.iter().filter(|c| c.kind == ConflictKind::DeleteWon);
  let took: BTreeSet<_> = took.map(|c| (c.item, key(c.loser))).collect();
  for c in found.iter().filter(|c| blocks.contains(&c.item)) {
    let edits = match c.kind {
      ConflictKind::Overwritten => vec![c.loser],
      ConflictKind::TextMerged => vec![c.loser, c.winner],
      _ => continue,
    };
    let twice = edits.iter().any(|k| took.contains(&(c.item, key(*k))));
    assert!(!twice, "seed {seed}, listed as deleted too: {c:?}");
  }
  let mut got = BTreeSet::new();
  for c in found {
    let text = match c.kind {
      ConflictKind::DeleteWon => false,
      ConflictKind::TextReplaced => true,
      _ => continue,
    };
    total[usize::from(text)] += 1;
    got.insert((text, c.item, key(c.winner), key(c.loser)));
  }
  total[2] = ops.iter().filter(|e| !e.missing.is_empty()).count();
  let want = lost_edits(all[0].storage());
  assert_eq!(got, want, "seed {seed}");
  total
}

/// Random trees, moves, deletes and texts. `OXNOTE_LOST_EDITS=5000` runs that many.
#[test]
fn random_histories_report_what_was_lost() {
  let rounds = std::env::var("OXNOTE_LOST_EDITS").map_or(150, |n| n.parse().unwrap());
  // a deleted block on a page that is deleted too, and moves out of that (M12-14)
  for seed in [986, 1363] {
    random_history(seed);
  }
  let next = std::sync::atomic::AtomicU64::new(0);
  let run = || {
    let mut total = [0; 3];
    loop {
      let seed = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
      if seed >= rounds {
        return total;
      }
      let found = random_history(seed);
      total.iter_mut().zip(found).for_each(|(t, n)| *t += n);
    }
  };
  let totals = std::thread::scope(|s| {
    let threads: Vec<_> = (0..8).map(|_| s.spawn(run)).collect();
    threads.into_iter().map(|t| t.join().unwrap()).collect::<Vec<_>>()
  });
  let sum = |i: usize| totals.iter().map(|t| t[i]).sum::<usize>();
  let sums = [sum(0), sum(1), sum(2)];
  assert!(sums[0] > 300 && sums[1] > 30 && sums[2] > 50, "{sums:?}");
}

/// The newest writes of a page are looked for after all of its deletes, and the page can move out of memory in between:
/// a delete of the page reports the same lost edit (M19-11).
#[test]
fn a_page_that_moves_out_of_memory_between_deletes_keeps_its_newest_write() {
  let (mut all, ids) = devices(2);
  let blocks: Vec<Block> = (0..700).map(|_| ink_block(Vec::new())).collect();
  let made: Vec<BlockId> = blocks.iter().map(|b| b.id).collect();
  let create = blocks.into_iter().map(|b| create_block(ids.p, b));
  all[0].apply(create.collect(), 1).unwrap();
  // the newest first, more of them than are applied between two looks at the memory
  let deletes = made[10..].iter().rev().map(|id| Op::DeleteBlock { id: *id });
  all[0].apply(deletes.collect(), 1).unwrap();
  get_ahead_by(&mut all[1], 2000);
  all[1].apply(vec![Op::DeletePage { id: ids.p }], 2).unwrap();

  let mut folder = all[0].storage().clone();
  copy_files(all[1].storage(), &mut folder);
  let expected = conflicts(&Store::open(folder.clone(), device(9)).unwrap());
  let last_kept = last_seq(&all[0]) - 690 - 690;
  assert_eq!(
    short(&expected.0),
    [(ConflictKind::DeleteWon, ids.p.0, 2, 1, last_kept)]
  );
  let mut late = replica(device(9));
  late.set_page_cache_budget(0);
  copy_files(&folder, late.storage_mut());
  late.refresh().unwrap();
  assert_eq!(conflicts(&late), expected);
}
