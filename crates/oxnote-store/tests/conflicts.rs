//! One test per conflict rule of the spec (`docs/superpowers/specs/2026-12-04-m2-store-design.md`, "Conflict rules").

mod common;

use common::*;
use oxnote_core::{
  BlockContent, Color, LineSet, Notebook, PageBackground, PageId, RuleLines, SectionEntry, SectionGroupId, SectionId,
};
use std::collections::BTreeMap;

use oxnote_store::{Conflict, ConflictKind, Level, MemoryStorage, Op, OrderKey, Store, parse_segment};
use uuid::Uuid;

/// Two replicas that share a section with one page and exchanged everything.
fn pair() -> (Store<MemoryStorage>, Store<MemoryStorage>, SectionId, PageId) {
  pair_of(device(1), device(2))
}

fn pair_of(da: Uuid, db: Uuid) -> (Store<MemoryStorage>, Store<MemoryStorage>, SectionId, PageId) {
  let mut a = replica(da);
  let mut b = replica(db);
  let s = SectionId::new();
  let p = PageId::new();
  a.apply(
    vec![create_section(s, "a0", "Math"), create_page(p, s, "a0", "Week 1")],
    1,
  )
  .unwrap();
  sync(&a, &mut b);
  (a, b, s, p)
}

fn exchange(a: &mut Store<MemoryStorage>, b: &mut Store<MemoryStorage>) {
  sync(a, b);
  sync(b, a);
  assert_eq!(a.notebook(), b.notebook(), "replicas diverged");
}

fn section_names(nb: &Notebook) -> Vec<String> {
  nb.sections().iter().map(|(_, s)| s.name.clone()).collect()
}

fn rename(id: SectionId, name: &str) -> Op {
  Op::UpdateEntry {
    id: id.0,
    name: Some(name.into()),
    color: None,
    parent: None,
    pos: None,
  }
}

#[test]
fn same_field_later_op_wins() {
  let (mut a, mut b, s, _) = pair();
  // equal clocks: the larger device id sorts later
  a.apply(vec![rename(s, "from a")], 2).unwrap();
  b.apply(vec![rename(s, "from b")], 2).unwrap();
  exchange(&mut a, &mut b);
  assert_eq!(section_names(&a.notebook()), ["from b"]);

  // a device that has seen more (higher clock) wins regardless of its id
  a.apply(vec![rename(s, "x"), rename(s, "a again")], 3).unwrap();
  b.apply(vec![rename(s, "b again")], 3).unwrap();
  exchange(&mut a, &mut b);
  assert_eq!(section_names(&b.notebook()), ["a again"]);
}

#[test]
fn delete_wins() {
  let (mut a, mut b, s, p) = pair();
  a.apply(vec![Op::DeletePage { id: p }], 2).unwrap();
  // b keeps editing the page offline, with more ops (so later in total order)
  let block = ink_block(vec![stroke(0.0)]);
  b.apply(
    vec![
      Op::UpdatePage {
        id: p,
        title: Some("renamed".into()),
        level: None,
        section: None,
        pos: None,
        modified_ms: None,
      },
      Op::CreateBlock {
        page: p,
        pos: "a0".into(),
        block,
      },
      Op::UpdatePage {
        id: p,
        title: Some("renamed again".into()),
        level: None,
        section: Some(s),
        pos: None,
        modified_ms: Some(5),
      },
    ],
    2,
  )
  .unwrap();
  exchange(&mut a, &mut b);
  assert_eq!(a.notebook().pages().count(), 0);

  // re-creating a deleted id is ignored: undo of a delete is a new create
  a.apply(vec![create_page(p, s, "a1", "back?")], 3).unwrap();
  assert_eq!(a.notebook().pages().count(), 0);
  let p2 = PageId::new();
  a.apply(vec![create_page(p2, s, "a1", "back")], 3).unwrap();
  exchange(&mut a, &mut b);
  assert_eq!(b.notebook().pages().map(|p| p.id).collect::<Vec<_>>(), [p2]);
}

#[test]
fn move_into_own_descendant_is_ignored() {
  let mut a = replica(device(1));
  let mut b = replica(device(2));
  let g1 = SectionGroupId::new();
  let g2 = SectionGroupId::new();
  let group = |id, pos: &str, name: &str| Op::CreateGroup {
    id,
    parent: None,
    pos: pos.into(),
    name: name.into(),
  };
  let move_into = |id: SectionGroupId, parent: SectionGroupId| Op::UpdateEntry {
    id: id.0,
    name: None,
    color: None,
    parent: Some(Some(parent)),
    pos: Some("a0".into()),
  };
  a.apply(vec![group(g1, "a0", "one"), group(g2, "a1", "two")], 1)
    .unwrap();
  sync(&a, &mut b);
  a.apply(vec![move_into(g1, g2)], 2).unwrap();
  b.apply(vec![move_into(g2, g1)], 2).unwrap();
  exchange(&mut a, &mut b);
  // b's move sorts later and would close a cycle, so only a's applies: two contains one
  let nb = a.notebook();
  assert_eq!(nb.entries.len(), 1);
  let SectionEntry::Group(top) = &nb.entries[0] else {
    panic!()
  };
  assert_eq!((top.id, top.entries.len()), (g2, 1));

  // a direct move into itself, too
  a.apply(vec![move_into(g2, g2)], 3).unwrap();
  assert_eq!(a.notebook(), nb);
}

#[test]
fn orphans_are_hidden_not_lost() {
  let mut a = replica(device(1));
  let s = SectionId::new();
  let p = PageId::new();
  // the page arrives before its section (e.g. that device's log is still syncing)
  a.apply(vec![create_page(p, s, "a0", "early")], 1).unwrap();
  assert_eq!(a.notebook().pages().count(), 0);
  assert!(a.meta().pages.contains_key(&p));
  a.apply(vec![create_section(s, "a0", "late")], 2).unwrap();
  assert_eq!(a.notebook().pages().count(), 1);

  // a section inside a group that does not exist yet
  let g = SectionGroupId::new();
  let s2 = SectionId::new();
  a.apply(
    vec![Op::CreateSection {
      id: s2,
      parent: Some(g),
      pos: "a1".into(),
      name: "nested".into(),
      color: None,
    }],
    3,
  )
  .unwrap();
  assert_eq!(section_names(&a.notebook()), ["late"]);
  a.apply(
    vec![Op::CreateGroup {
      id: g,
      parent: None,
      pos: "a2".into(),
      name: "group".into(),
    }],
    4,
  )
  .unwrap();
  assert_eq!(section_names(&a.notebook()), ["late", "nested"]);

  // deleting a group hides everything inside it
  a.apply(vec![Op::DeleteEntry { id: g.0 }], 5).unwrap();
  assert_eq!(section_names(&a.notebook()), ["late"]);
}

#[test]
fn text_is_replaced_as_a_whole() {
  let (mut a, mut b, _, p) = pair();
  let block = oxnote_core::Block::new(oxnote_core::Point::ZERO, text("hello"));
  let id = block.id;
  a.apply(
    vec![Op::CreateBlock {
      page: p,
      pos: "a0".into(),
      block,
    }],
    2,
  )
  .unwrap();
  sync(&a, &mut b);
  let edit = |s: &str| Op::UpdateBlock {
    id,
    position: None,
    size: None,
    anchor: None,
    pos: None,
    content: Some(text(s)),
  };
  a.apply(vec![edit("hello world")], 3).unwrap();
  b.apply(vec![edit("hello there")], 3).unwrap();
  exchange(&mut a, &mut b);
  let nb = a.notebook();
  let page = nb.pages().next().unwrap();
  let BlockContent::Text(t) = &page.blocks[0].content else {
    panic!()
  };
  assert_eq!(t.plain_text(), "hello there");
}

/// A move writes where a block is and its place in the order: that is one lost edit, not two. A new order alone is lost
/// on its own.
#[test]
fn a_lost_move_counts_once() {
  let moved = |id, at: Option<f32>, pos: &str| Op::UpdateBlock {
    id,
    position: at.map(|x| oxnote_core::Point::new(x, 0.0)),
    size: None,
    anchor: None,
    pos: Some(pos.into()),
    content: None,
  };
  for (first, lost) in [
    (vec![(Some(1.0), "a1")], vec!["position"]),
    (vec![(None, "a1")], vec!["pos"]),
    // the order was changed again after the move
    (vec![(Some(1.0), "a1"), (None, "a2")], vec!["pos", "position"]),
  ] {
    let (mut a, mut b, p, id) = pair_with_ink();
    let ops = first.iter().map(|(at, pos)| moved(id, *at, pos)).collect();
    a.apply(ops, 3).unwrap();
    b.apply(vec![op_far_ahead(p); 5], 3).unwrap();
    b.apply(vec![moved(id, Some(2.0), "a0")], 3).unwrap();
    exchange(&mut a, &mut b);
    for store in [&a, &b, &full_replay(&a)] {
      let mut fields: Vec<_> = conflicts(store).into_iter().map(|c| c.field.unwrap()).collect();
      fields.sort_unstable();
      assert_eq!(fields, lost);
    }
  }
}

/// Only moves the clock on.
fn op_far_ahead(page: PageId) -> Op {
  Op::SetPageBackground { page, background: None }
}

#[test]
fn concurrent_strokes_all_survive() {
  let (mut a, mut b, _, p) = pair();
  let s0 = stroke(0.0);
  let block = ink_block(vec![s0.clone()]);
  let id = block.id;
  a.apply(
    vec![Op::CreateBlock {
      page: p,
      pos: "a0".into(),
      block,
    }],
    2,
  )
  .unwrap();
  sync(&a, &mut b);
  let (sa, sb) = (stroke(1.0), stroke(2.0));
  a.apply(
    vec![Op::AddStrokes {
      block: id,
      strokes: vec![sa.clone()],
      after: None,
      revive: false,
    }],
    3,
  )
  .unwrap();
  b.apply(
    vec![
      Op::AddStrokes {
        block: id,
        strokes: vec![sb.clone()],
        after: None,
        revive: false,
      },
      Op::RemoveStrokes {
        block: id,
        ids: vec![s0.id],
      },
    ],
    3,
  )
  .unwrap();
  exchange(&mut a, &mut b);
  let nb = a.notebook();
  let BlockContent::Ink(ink) = &nb.pages().next().unwrap().blocks[0].content else {
    panic!()
  };
  let ids: Vec<_> = ink.strokes.iter().map(|s| s.id).collect();
  assert_eq!(ids, [sa.id, sb.id]);
}

#[test]
fn siblings_order_by_key_then_id() {
  let mut a = replica(device(1));
  let mut b = replica(device(2));
  let s = SectionId::new();
  a.apply(vec![create_section(s, "a0", "s")], 1).unwrap();
  sync(&a, &mut b);
  // both insert at the same spot with the same key: the id decides, on both replicas
  let (p1, p2) = (PageId::new(), PageId::new());
  a.apply(vec![create_page(p1, s, "a1", "from a")], 2).unwrap();
  b.apply(vec![create_page(p2, s, "a1", "from b")], 2).unwrap();
  exchange(&mut a, &mut b);
  let mut expected = [p1, p2];
  expected.sort();
  assert_eq!(a.notebook().pages().map(|p| p.id).collect::<Vec<_>>(), expected);
}

fn ink_ids(store: &Store<MemoryStorage>) -> Vec<oxnote_core::StrokeId> {
  let nb = store.notebook();
  let BlockContent::Ink(ink) = &nb.pages().next().unwrap().blocks[0].content else {
    panic!()
  };
  ink.strokes.iter().map(|s| s.id).collect()
}

#[test]
fn adding_a_known_stroke_id_replaces_it() {
  let (mut a, mut b, _, p) = pair();
  let (s0, s1, s2) = (stroke(0.0), stroke(1.0), stroke(2.0));
  let block = ink_block(vec![s0.clone(), s1.clone()]);
  let id = block.id;
  a.apply(
    vec![Op::CreateBlock {
      page: p,
      pos: "a0".into(),
      block,
    }],
    2,
  )
  .unwrap();
  sync(&a, &mut b);
  let mut moved = s0.clone();
  let mut p0 = moved.points.get(0).unwrap();
  p0.x = 50.0;
  moved.points.set(0, p0);
  // replaced in place (order kept), sent twice: still no duplicate
  let add = |strokes: Vec<_>, after| Op::AddStrokes {
    block: id,
    strokes,
    after,
    revive: false,
  };
  let revive = |strokes: Vec<_>, after| Op::AddStrokes {
    block: id,
    strokes,
    after,
    revive: true,
  };
  a.apply(vec![add(vec![moved.clone()], None), add(vec![moved.clone()], None)], 3)
    .unwrap();
  b.apply(vec![add(vec![s2.clone()], None)], 3).unwrap();
  exchange(&mut a, &mut b);
  assert_eq!(ink_ids(&a), [s0.id, s1.id, s2.id]);
  let nb = a.notebook();
  let BlockContent::Ink(ink) = &nb.pages().next().unwrap().blocks[0].content else {
    panic!()
  };
  assert_eq!(ink.strokes[0].points.xy()[0][0], 50.0);

  // a removed stroke comes back to its place, whatever `after` says; an anchor the block never had = end
  a.apply(
    vec![
      Op::RemoveStrokes {
        block: id,
        ids: vec![s1.id, s0.id],
      },
      revive(vec![s1.clone()], Some(Some(s2.id))),
      revive(vec![s0.clone()], Some(None)),
    ],
    4,
  )
  .unwrap();
  assert_eq!(ink_ids(&a), [s0.id, s1.id, s2.id]);
  let s3 = stroke(3.0);
  a.apply(vec![add(vec![s3.clone()], Some(Some(oxnote_core::StrokeId::new())))], 5)
    .unwrap();
  assert_eq!(ink_ids(&a), [s0.id, s1.id, s2.id, s3.id]);
  exchange(&mut a, &mut b);
  assert_eq!(restart(&a).notebook(), a.notebook());
}

#[test]
fn a_stroke_moved_while_erased_elsewhere_stays_erased() {
  let (mut a, mut b, _, p) = pair();
  let (s0, s1) = (stroke(0.0), stroke(1.0));
  let block = ink_block(vec![s0.clone(), s1.clone()]);
  let id = block.id;
  a.apply(
    vec![Op::CreateBlock {
      page: p,
      pos: "a0".into(),
      block,
    }],
    2,
  )
  .unwrap();
  sync(&a, &mut b);
  let mut moved = s0.clone();
  let mut p0 = moved.points.get(0).unwrap();
  p0.x += 30.0;
  moved.points.set(0, p0);
  let add = |s: &oxnote_core::Stroke, revive| Op::AddStrokes {
    block: id,
    strokes: vec![s.clone()],
    after: None,
    revive,
  };
  // concurrent: a moves s0, b erases it; whichever sorts first, s0 ends erased
  a.apply(vec![add(&moved, false)], 3).unwrap();
  b.apply(
    vec![Op::RemoveStrokes {
      block: id,
      ids: vec![s0.id],
    }],
    3,
  )
  .unwrap();
  exchange(&mut a, &mut b);
  assert_eq!(ink_ids(&a), [s1.id]);
  assert_eq!(ink_ids(&b), [s1.id]);
  // a plain re-add is ignored too; only an explicit restore (undo, redo) brings it back
  a.apply(vec![add(&s0, false)], 4).unwrap();
  assert_eq!(ink_ids(&a), [s1.id]);
  a.apply(vec![add(&s0, true)], 5).unwrap();
  exchange(&mut a, &mut b);
  assert_eq!(ink_ids(&b), [s0.id, s1.id]);
  assert_eq!(restart(&b).notebook(), b.notebook());
}

// Conflicts reported in the sync status (M6, `docs/superpowers/specs/2026-12-05-m6-sync-status-design.md`).

fn retitle(id: PageId, title: &str) -> Op {
  Op::UpdatePage {
    id,
    title: Some(title.into()),
    level: None,
    section: None,
    pos: None,
    modified_ms: None,
  }
}

fn conflicts(store: &Store<MemoryStorage>) -> Vec<Conflict> {
  let status = store.sync_status();
  assert_eq!(status.conflict_count, status.conflicts.len() as u64);
  status.conflicts
}

fn key(clock: u64, device: Uuid, seq: u64) -> OrderKey {
  OrderKey { clock, device, seq }
}

/// The `seen` of every line this device wrote, in seq order.
fn seen_written(store: &Store<MemoryStorage>) -> Vec<Option<BTreeMap<Uuid, u64>>> {
  let prefix = format!("log/{}/", store.device());
  let mut out = Vec::new();
  for (path, data) in store.storage().files() {
    if path.starts_with(&prefix) && path.ends_with(".jsonl") {
      out.extend(parse_segment(data, 1).ops.into_iter().map(|e| (e.seq, e.seen)));
    }
  }
  out.sort_by_key(|(seq, _)| *seq);
  out.into_iter().map(|(_, seen)| seen).collect()
}

#[test]
fn concurrent_title_edits_report_one_overwrite() {
  // ids that differ in their first 8 hex digits, so the Info line tells winner from loser
  let (d1, d2) = (Uuid::from_u128(1 << 96 | 1), Uuid::from_u128(2 << 96 | 2));
  let (mut a, mut b, _, p) = pair_of(d1, d2);
  a.apply(vec![retitle(p, "from a")], 2).unwrap();
  b.apply(vec![retitle(p, "from b")], 2).unwrap();
  exchange(&mut a, &mut b);
  let expected = vec![Conflict {
    kind: ConflictKind::Overwritten,
    item: p.0,
    field: Some("title".into()),
    winner: key(3, d2, 1),
    loser: key(3, d1, 3),
  }];
  assert_eq!(conflicts(&a), expected);
  assert_eq!(conflicts(&b), expected);
  let status = a.sync_status();
  assert_eq!(status.summary(), "in sync (2 devices), 1 conflict with lost edits");
  let info: Vec<_> = status.lines().into_iter().filter(|l| l.level == Level::Info).collect();
  let short = &p.0.simple().to_string()[..8];
  assert_eq!(
    info[0].text,
    format!("edited on two devices, later edit kept on {short} title: device 00000002 over device 00000001")
  );
}

#[test]
fn sequential_edits_across_devices_are_no_conflict() {
  let (mut a, mut b, _, p) = pair();
  a.apply(vec![retitle(p, "from a")], 2).unwrap();
  sync(&a, &mut b);
  b.apply(vec![retitle(p, "from b")], 3).unwrap();
  sync(&b, &mut a);
  assert_eq!(a.notebook().pages().next().unwrap().title, "from b");
  assert_eq!(conflicts(&a), []);
  assert_eq!(conflicts(&b), []);
}

#[test]
fn offline_device_with_higher_clock_still_conflicts() {
  let rename = |name: &str| Op::SetNotebook {
    name: Some(name.into()),
    color: None,
  };
  let mut a = replica(device(1));
  let mut b = replica(device(2));
  a.apply(vec![rename("from a")], 1).unwrap();
  // b never refreshed: its clock runs far ahead of a's, but it has seen nothing of a
  let others = (0..50)
    .map(|i| create_section(SectionId::new(), &format!("a{i}"), "x"))
    .collect();
  b.apply(others, 1).unwrap();
  b.apply(vec![rename("from b")], 2).unwrap();
  assert_eq!(seen_written(&b)[0], Some(BTreeMap::new()));
  exchange(&mut a, &mut b);
  let expected = vec![Conflict {
    kind: ConflictKind::Overwritten,
    item: NOTEBOOK.0,
    field: Some("name".into()),
    winner: key(51, device(2), 51),
    loser: key(1, device(1), 1),
  }];
  assert_eq!(conflicts(&a), expected);
  assert_eq!(conflicts(&b), expected);
}

#[test]
fn edit_on_concurrently_deleted_page_is_delete_won() {
  // the delete sorts after the edit (it removes an item edited concurrently), then before it (the edit is ignored)
  for delete_first in [false, true] {
    let (mut a, mut b, _, p) = pair();
    let (editor, deleter) = if delete_first {
      (&mut b, &mut a)
    } else {
      (&mut a, &mut b)
    };
    editor.apply(vec![retitle(p, "edited")], 2).unwrap();
    deleter.apply(vec![Op::DeletePage { id: p }], 2).unwrap();
    let edit = key(3, editor.device(), 3 - 2 * u64::from(delete_first));
    let delete = key(3, deleter.device(), 1 + 2 * u64::from(delete_first));
    exchange(&mut a, &mut b);
    let expected = vec![Conflict {
      kind: ConflictKind::DeleteWon,
      item: p.0,
      field: None,
      winner: delete,
      loser: edit,
    }];
    assert_eq!(conflicts(&a), expected, "delete first: {delete_first}");
    assert_eq!(conflicts(&b), expected, "delete first: {delete_first}");
  }
}

fn add_strokes(block: oxnote_core::BlockId) -> Op {
  Op::AddStrokes {
    block,
    strokes: vec![stroke(5.0)],
    after: None,
    revive: false,
  }
}

/// `pair()` plus an ink block on the page, created by `a` (seq 3, clock 3) and synced to `b`.
fn pair_with_ink() -> (Store<MemoryStorage>, Store<MemoryStorage>, PageId, oxnote_core::BlockId) {
  let (mut a, mut b, _, p) = pair();
  let block = ink_block(vec![stroke(0.0)]);
  let id = block.id;
  a.apply(
    vec![Op::CreateBlock {
      page: p,
      pos: "a0".into(),
      block,
    }],
    2,
  )
  .unwrap();
  sync(&a, &mut b);
  (a, b, p, id)
}

/// Seq of the next op on `store` in the pair: `a` (device 1) wrote `written` ops, `b` none.
fn next_seq(store: &Store<MemoryStorage>, written: u64) -> u64 {
  if store.device() == device(1) { written + 1 } else { 1 }
}

#[test]
fn strokes_on_concurrently_deleted_block_are_delete_won() {
  // a's op sorts first at equal clocks: a draws and b deletes, then the reverse
  for delete_first in [false, true] {
    let (mut a, mut b, _, id) = pair_with_ink();
    let (editor, deleter) = if delete_first {
      (&mut b, &mut a)
    } else {
      (&mut a, &mut b)
    };
    editor.apply(vec![add_strokes(id)], 3).unwrap();
    deleter.apply(vec![Op::DeleteBlock { id }], 3).unwrap();
    let edit = key(4, editor.device(), next_seq(editor, 3));
    let delete = key(4, deleter.device(), next_seq(deleter, 3));
    exchange(&mut a, &mut b);
    let expected = vec![Conflict {
      kind: ConflictKind::DeleteWon,
      item: id.0,
      field: None,
      winner: delete,
      loser: edit,
    }];
    assert_eq!(conflicts(&a), expected, "delete first: {delete_first}");
    assert_eq!(conflicts(&b), expected, "delete first: {delete_first}");
  }
}

#[test]
fn strokes_on_concurrently_deleted_page_are_delete_won() {
  for delete_first in [false, true] {
    let (mut a, mut b, p, id) = pair_with_ink();
    let (editor, deleter) = if delete_first {
      (&mut b, &mut a)
    } else {
      (&mut a, &mut b)
    };
    editor.apply(vec![add_strokes(id)], 3).unwrap();
    deleter.apply(vec![Op::DeletePage { id: p }], 3).unwrap();
    let edit = key(4, editor.device(), next_seq(editor, 3));
    let delete = key(4, deleter.device(), next_seq(deleter, 3));
    exchange(&mut a, &mut b);
    let expected = vec![Conflict {
      kind: ConflictKind::DeleteWon,
      item: p.0,
      field: None,
      winner: delete,
      loser: edit,
    }];
    assert_eq!(conflicts(&a), expected, "delete first: {delete_first}");
    assert_eq!(conflicts(&b), expected, "delete first: {delete_first}");
  }
}

#[test]
fn new_ink_on_concurrently_deleted_page_is_delete_won() {
  // drawing on an empty spot creates a new ink block
  for delete_first in [false, true] {
    let (mut a, mut b, _, p) = pair();
    let (editor, deleter) = if delete_first {
      (&mut b, &mut a)
    } else {
      (&mut a, &mut b)
    };
    let create = Op::CreateBlock {
      page: p,
      pos: "a0".into(),
      block: ink_block(vec![stroke(0.0)]),
    };
    editor.apply(vec![create], 2).unwrap();
    deleter.apply(vec![Op::DeletePage { id: p }], 2).unwrap();
    let edit = key(3, editor.device(), next_seq(editor, 2));
    let delete = key(3, deleter.device(), next_seq(deleter, 2));
    exchange(&mut a, &mut b);
    let expected = vec![Conflict {
      kind: ConflictKind::DeleteWon,
      item: p.0,
      field: None,
      winner: delete,
      loser: edit,
    }];
    assert_eq!(conflicts(&a), expected, "delete first: {delete_first}");
    assert_eq!(conflicts(&b), expected, "delete first: {delete_first}");
  }
}

#[test]
fn strokes_after_a_known_delete_are_no_conflict() {
  let (mut a, mut b, p, id) = pair_with_ink();
  a.apply(vec![add_strokes(id)], 3).unwrap();
  sync(&a, &mut b);
  b.apply(vec![Op::DeletePage { id: p }], 3).unwrap();
  exchange(&mut a, &mut b);
  assert_eq!(conflicts(&a), []);
  assert_eq!(conflicts(&b), []);
}

#[test]
fn concurrent_typing_is_text_merged() {
  let (mut a, mut b, _, p) = pair();
  let block = oxnote_core::Block::new(oxnote_core::Point::ZERO, text("hello"));
  let id = block.id;
  a.apply(
    vec![Op::CreateBlock {
      page: p,
      pos: "a0".into(),
      block,
    }],
    2,
  )
  .unwrap();
  sync(&a, &mut b);
  for (store, new) in [(&mut a, "hello you"), (&mut b, "oh hello")] {
    let BlockContent::Text(new) = text(new) else {
      unreachable!()
    };
    let op = store.text_update(id, &new).unwrap().unwrap();
    store.apply(vec![op], 3).unwrap();
  }
  exchange(&mut a, &mut b);
  let expected = vec![Conflict {
    kind: ConflictKind::TextMerged,
    item: id.0,
    field: None,
    winner: key(4, device(2), 1),
    loser: key(4, device(1), 4),
  }];
  assert_eq!(conflicts(&a), expected);
  assert_eq!(conflicts(&b), expected);
}

#[test]
fn repeated_conflicts_on_one_item_are_one_entry() {
  let (mut a, mut b, _, p) = pair();
  let blocks: Vec<_> = (0..2)
    .map(|_| oxnote_core::Block::new(oxnote_core::Point::ZERO, text("hello")))
    .collect();
  let ids: Vec<_> = blocks.iter().map(|b| b.id).collect();
  let creates = blocks
    .into_iter()
    .map(|block| Op::CreateBlock {
      page: p,
      pos: "a0".into(),
      block,
    })
    .collect();
  a.apply(creates, 2).unwrap();
  sync(&a, &mut b);
  // both devices offline, ten commits each: typing in two blocks and retitling the page
  for round in 0..10 {
    for (store, tag) in [(&mut a, "a"), (&mut b, "b")] {
      let mut ops: Vec<Op> = ids
        .iter()
        .map(|&id| {
          let BlockContent::Text(new) = text(&format!("hello {tag}{round}")) else {
            unreachable!()
          };
          store.text_update(id, &new).unwrap().unwrap()
        })
        .collect();
      ops.push(retitle(p, &format!("{tag}{round}")));
      store.apply(ops, 3 + round).unwrap();
    }
  }
  exchange(&mut a, &mut b);
  let found = conflicts(&a);
  assert_eq!(found, conflicts(&b));
  let mut items: Vec<_> = found.iter().map(|c| (c.item, c.field.clone())).collect();
  items.sort();
  let mut want = vec![(ids[0].0, None), (ids[1].0, None), (p.0, Some("title".to_string()))];
  want.sort();
  assert_eq!(items, want, "{found:?}");
  assert_eq!(
    a.sync_status().summary(),
    "in sync (2 devices), 1 conflict with lost edits, 2 merged"
  );
  // the entry is the newest of its repeats
  let title = found.iter().find(|c| c.item == p.0).unwrap();
  assert_eq!((title.winner.device, title.loser.device), (device(2), device(1)));
  assert_eq!(title.winner.seq, 30);
}

/// A folder with hand-written segments: `(device, segment number, lines)`.
fn folder(segments: &[(Uuid, u32, Vec<String>)]) -> MemoryStorage {
  let mut storage = MemoryStorage::new();
  storage.put(
    "oxnote.json",
    format!(
      r#"{{"format":{},"notebook":"{}"}}"#,
      oxnote_store::FOLDER_FORMAT,
      NOTEBOOK.0
    )
    .into_bytes(),
  );
  for (device, n, lines) in segments {
    let data: String = lines.iter().map(|l| format!("{l}\n")).collect();
    storage.put(&format!("log/{device}/{n:08}.jsonl"), data.into_bytes());
  }
  storage
}

/// Section and page by device 1 (seqs 1, 2), then device 1 retitles the page at clock 3 (seq 3).
fn base_lines(s: Uuid, p: Uuid) -> Vec<String> {
  vec![
    format!(r#"{{"seq":1,"clock":1,"time":0,"op":{{"type":"create_section","id":"{s}","pos":"a0","name":"S"}}}}"#),
    format!(
      r#"{{"seq":2,"clock":2,"time":0,"op":{{"type":"create_page","id":"{p}","section":"{s}","pos":"a0","title":"t","level":0}}}}"#
    ),
    format!(r#"{{"seq":3,"clock":3,"time":0,"op":{{"type":"update_page","id":"{p}","title":"a"}}}}"#),
  ]
}

fn retitle_line(seq: u64, clock: u64, seen: &str, p: Uuid, title: &str) -> String {
  format!(
    r#"{{"seq":{seq},"clock":{clock},"time":0,{seen}"op":{{"type":"update_page","id":"{p}","title":"{title}"}}}}"#
  )
}

#[test]
fn old_logs_without_seen_use_the_lamport_rule() {
  let (s, p) = (Uuid::from_u128(10), Uuid::from_u128(11));
  // equal clocks: certainly concurrent
  let equal = folder(&[
    (device(1), 0, base_lines(s, p)),
    (device(2), 0, vec![retitle_line(1, 3, "", p, "b")]),
  ]);
  let store = Store::open(equal, device(9)).unwrap();
  assert_eq!(
    conflicts(&store),
    [Conflict {
      kind: ConflictKind::Overwritten,
      item: p,
      field: Some("title".into()),
      winner: key(3, device(2), 1),
      loser: key(3, device(1), 3),
    }]
  );
  // a higher clock may have seen the earlier edit: not reported
  let higher = folder(&[
    (device(1), 0, base_lines(s, p)),
    (device(2), 0, vec![retitle_line(1, 4, "", p, "b")]),
  ]);
  assert_eq!(conflicts(&Store::open(higher, device(9)).unwrap()), []);
}

#[test]
fn seen_is_written_once_per_change() {
  let mut a = replica(device(1));
  let mut b = replica(device(2));
  let s = SectionId::new();
  a.apply(vec![create_section(s, "a0", "S"), rename(s, "x")], 1).unwrap();
  a.apply(vec![rename(s, "y")], 2).unwrap();
  assert_eq!(seen_written(&a), [Some(BTreeMap::new()), None, None]);

  b.apply(vec![create_section(SectionId::new(), "b0", "T")], 2).unwrap();
  b.apply(vec![create_section(SectionId::new(), "b1", "U")], 2).unwrap();
  sync(&b, &mut a);
  a.apply(vec![rename(s, "z"), rename(s, "zz")], 3).unwrap();
  a.apply(vec![rename(s, "zzz")], 3).unwrap();
  let after_refresh = Some(BTreeMap::from([(device(2), 2)]));
  assert_eq!(seen_written(&a)[3..], [after_refresh.clone(), None, None]);

  // what was written last survives a restart, from the logs and from a snapshot
  let mut from_logs = Store::open(a.storage().clone(), a.device()).unwrap();
  from_logs.apply(vec![rename(s, "logs")], 4).unwrap();
  assert_eq!(seen_written(&from_logs).last(), Some(&None));
  a.write_snapshot().unwrap();
  let mut from_snapshot = restart(&a);
  from_snapshot.apply(vec![rename(s, "snapshot")], 4).unwrap();
  assert_eq!(seen_written(&from_snapshot).last(), Some(&None));
}

#[test]
fn conflicts_after_a_snapshot_are_reported() {
  let (mut a, mut b, _, p) = pair();
  a.apply(vec![retitle(p, "from a")], 2).unwrap();
  b.apply(vec![retitle(p, "from b")], 2).unwrap();
  a.write_snapshot().unwrap();
  let mut a = restart(&a);
  // b's edit sorts after the snapshot; a's edit it overwrites is inside it
  sync(&b, &mut a);
  assert_eq!(conflicts(&a).len(), 1);
  // and one that a snapshot covers
  sync(&a, &mut b);
  b.write_snapshot().unwrap();
  let b = restart(&b);
  assert!(b.cache_warm());
  assert_eq!(conflicts(&b), conflicts(&a));
}

#[test]
fn shared_device_id_with_different_seen_reports_the_same_in_any_order() {
  let (s, p) = (Uuid::from_u128(10), Uuid::from_u128(11));
  let knew = retitle_line(1, 4, &format!(r#""seen":{{"{}":3}},"#, device(1)), p, "knew");
  let blind = retitle_line(1, 4, r#""seen":{},"#, p, "blind");
  // two installations of device 2 wrote seq 1 with different `seen`
  let [one, two] = [(&knew, &blind), (&blind, &knew)].map(|(first, second)| {
    let storage = folder(&[
      (device(1), 0, base_lines(s, p)),
      (device(2), 0, vec![first.clone()]),
      (device(2), 1, vec![second.clone()]),
    ]);
    Store::open(storage, device(9)).unwrap()
  });
  assert_eq!(conflicts(&one), conflicts(&two));
  assert!(one.notebook() == two.notebook());
  for store in [one, two] {
    let devices = store.sync_status().devices;
    assert_eq!(
      devices.iter().find(|d| d.device == device(2)).unwrap().clashes,
      [(1, 1)]
    );
  }
}

#[test]
fn modified_time_is_not_a_conflict() {
  let (mut a, mut b, _, p) = pair();
  let touch = |ms, title: Option<&str>| Op::UpdatePage {
    id: p,
    title: title.map(str::to_string),
    level: None,
    section: None,
    pos: None,
    modified_ms: Some(ms),
  };
  a.apply(vec![touch(10, None)], 2).unwrap();
  b.apply(vec![touch(20, None)], 2).unwrap();
  exchange(&mut a, &mut b);
  assert_eq!(conflicts(&a), []);
  assert_eq!(conflicts(&b), []);
  // a title edit that also bumps the time reports the title only
  a.apply(vec![touch(30, Some("from a"))], 3).unwrap();
  b.apply(vec![touch(40, Some("from b"))], 3).unwrap();
  exchange(&mut a, &mut b);
  let fields: Vec<_> = conflicts(&a).into_iter().map(|c| c.field).collect();
  assert_eq!(fields, [Some("title".to_string())]);
}

fn set_background(p: PageId, spacing: f32) -> Op {
  Op::SetPageBackground {
    page: p,
    background: Some(PageBackground {
      color: None,
      lines: Some(RuleLines {
        horizontal: Some(LineSet {
          spacing,
          color: Color::rgb(0xca, 0xeb, 0xfd),
        }),
        vertical: None,
        margin: None,
      }),
    }),
  }
}

fn spacing_of(store: &Store<MemoryStorage>) -> Option<f32> {
  let nb = store.notebook();
  let page = nb.pages().next()?;
  page.background.as_ref()?.lines.as_ref()?.horizontal.map(|h| h.spacing)
}

#[test]
fn concurrent_page_backgrounds_later_op_wins() {
  let (d1, d2) = (Uuid::from_u128(1 << 96 | 1), Uuid::from_u128(2 << 96 | 2));
  let (mut a, mut b, _, p) = pair_of(d1, d2);
  a.apply(vec![set_background(p, 13.43)], 2).unwrap();
  b.apply(vec![set_background(p, 23.76)], 2).unwrap();
  exchange(&mut a, &mut b);
  // equal clocks: the larger device id sorts later
  assert_eq!(spacing_of(&a), Some(23.76));
  let reported: Vec<_> = conflicts(&a)
    .into_iter()
    .map(|c| (c.kind, c.item, c.field, c.winner.device, c.loser.device))
    .collect();
  assert_eq!(
    reported,
    [(ConflictKind::Overwritten, p.0, Some("background".into()), d2, d1)]
  );

  // a higher clock wins regardless of the device id, and `null` removes the background
  a.apply(
    vec![
      set_background(p, 33.12),
      Op::SetPageBackground {
        page: p,
        background: None,
      },
    ],
    3,
  )
  .unwrap();
  b.apply(vec![set_background(p, 46.8)], 3).unwrap();
  exchange(&mut a, &mut b);
  assert_eq!(b.notebook().pages().next().unwrap().background, None);
}

#[test]
fn page_background_on_a_deleted_page_is_ignored() {
  let (mut a, mut b, _, p) = pair();
  a.apply(vec![Op::DeletePage { id: p }], 2).unwrap();
  b.apply(vec![set_background(p, 12.0), set_background(p, 28.35)], 2)
    .unwrap();
  exchange(&mut a, &mut b);
  assert_eq!(a.notebook().pages().count(), 0);
  assert!(
    conflicts(&a).iter().all(|c| c.kind == ConflictKind::DeleteWon),
    "{:?}",
    conflicts(&a)
  );
}

/// The same folder replayed in full from the logs, without a snapshot.
fn full_replay(store: &Store<MemoryStorage>) -> Store<MemoryStorage> {
  Store::open(store.storage().clone(), store.device()).unwrap()
}

#[test]
fn delete_page_conflict_after_snapshot_reopen_with_deleted_block() {
  let (mut a, mut b, p, id) = pair_with_ink();
  let second = ink_block(vec![stroke(9.0)]);
  let second_id = second.id;
  a.apply(
    vec![Op::CreateBlock {
      page: p,
      pos: "a1".into(),
      block: second,
    }],
    3,
  )
  .unwrap();
  sync(&a, &mut b);
  // a deletes one block and snapshots; b, offline, draws on both blocks
  a.apply(vec![Op::DeleteBlock { id: second_id }], 4).unwrap();
  b.apply(vec![add_strokes(id), add_strokes(second_id)], 4).unwrap();
  a.write_snapshot().unwrap();
  let mut a = restart(&a);
  a.set_page_cache_budget(0);
  a.pin_page(None).unwrap();
  assert!(a.page_data(p).is_none());
  // a deletes the page without loading it, then b's edits arrive
  a.apply(vec![Op::DeletePage { id: p }], 5).unwrap();
  assert!(a.page_data(p).is_none());
  exchange(&mut a, &mut b);
  let found = conflicts(&a);
  assert!(
    found
      .iter()
      .any(|c| c.kind == ConflictKind::DeleteWon && c.item == second_id.0),
    "{found:?}"
  );
  assert_eq!(found, conflicts(&full_replay(&a)));
  assert_eq!(conflicts(&b), conflicts(&full_replay(&b)));
  assert_eq!(found, conflicts(&b));
  // and again from a snapshot taken now, with the deleted page's blocks in the cache
  a.write_snapshot().unwrap();
  let again = restart(&a);
  assert_eq!(again.notebook(), full_replay(&a).notebook());
  sync(&b, &mut a);
  let mut later = restart(&a);
  b.apply(vec![add_strokes(id)], 6).unwrap();
  sync(&b, &mut later);
  assert_eq!(later.notebook(), full_replay(&later).notebook());
  assert_eq!(conflicts(&later), conflicts(&full_replay(&later)));
}

#[test]
fn op_on_block_of_deleted_page_after_snapshot_reopen() {
  let (mut a, mut b, p, id) = pair_with_ink();
  let s = a.meta().pages[&p].section;
  a.apply(vec![Op::DeletePage { id: p }], 3).unwrap();
  a.write_snapshot().unwrap();
  let mut a = restart(&a);
  assert_eq!(a.loaded_page_count(), 0);
  // b has not seen the delete: its strokes go to a block whose page is gone, and it adds and moves a new block there
  let fresh = ink_block(vec![stroke(3.0)]);
  let fresh_id = fresh.id;
  b.apply(vec![add_strokes(id)], 3).unwrap();
  b.apply(
    vec![Op::CreateBlock {
      page: p,
      pos: "a2".into(),
      block: fresh,
    }],
    4,
  )
  .unwrap();
  b.apply(
    vec![Op::UpdateBlock {
      id: fresh_id,
      position: Some(oxnote_core::Point::new(9.0, 9.0)),
      size: None,
      anchor: None,
      pos: None,
      content: None,
    }],
    5,
  )
  .unwrap();
  sync(&b, &mut a);
  let full = full_replay(&a);
  assert_eq!(a.notebook(), full.notebook());
  assert_eq!(a.block(id).unwrap(), full.block(id).unwrap());
  assert_eq!(conflicts(&a), conflicts(&full));
  assert!(!conflicts(&a).is_empty());
  assert!(
    conflicts(&a)
      .iter()
      .all(|c| c.kind == ConflictKind::DeleteWon && c.item == p.0),
    "{:?}",
    conflicts(&a)
  );
  // creating the page again (same id) matches a full replay: a deleted id stays deleted
  a.write_snapshot().unwrap();
  let mut a = restart(&a);
  a.apply(vec![create_page(p, s, "a0", "back")], 5).unwrap();
  let full = full_replay(&a);
  assert_eq!(a.notebook(), full.notebook());
  assert_eq!(a.notebook().pages().count(), 0);
  assert_eq!(a.block(id).unwrap(), full.block(id).unwrap());
}

#[test]
fn deleting_an_unloaded_page_forgets_its_block_writes() {
  // a page delete makes the last writes to its blocks part of the delete; a later delete of such a block by a device
  // that never saw the write is then no conflict, also when the page was not in memory at the delete
  let (mut a, mut b, p, id) = pair_with_ink();
  let mut c = replica(device(3));
  sync(&a, &mut c);
  // c works elsewhere (its clock moves past the others), then goes offline
  let other = SectionId::new();
  c.apply(vec![create_section(other, "a1", "c")], 3).unwrap();
  for i in 0..4 {
    c.apply(vec![rename(other, &format!("c{i}"))], 4 + i).unwrap();
  }
  sync(&c, &mut b);
  a.apply(vec![add_strokes(id)], 3).unwrap();
  sync(&a, &mut b);
  b.write_snapshot().unwrap();
  let mut b = restart(&b);
  b.set_page_cache_budget(0);
  b.pin_page(None).unwrap();
  assert!(b.page_data(p).is_none());
  b.apply(vec![Op::DeletePage { id: p }], 9).unwrap();
  // c, not knowing a's strokes or b's delete, deletes the block; it sorts after b's delete
  c.apply(vec![Op::DeleteBlock { id }], 9).unwrap();
  let before = b.op_count();
  sync(&c, &mut b);
  assert!(b.cache_warm(), "applied on top, not replayed");
  assert_eq!(b.op_count(), before + 1);
  assert!(b.warnings().is_empty(), "{:?}", b.warnings());
  let full = full_replay(&b);
  assert_eq!(b.notebook(), full.notebook());
  assert_eq!(conflicts(&b), conflicts(&full));
  assert!(conflicts(&b).iter().all(|c| c.item != id.0), "{:?}", conflicts(&b));
}

#[test]
fn a_deleted_blocks_writes_do_not_count_for_its_page() {
  let (mut a, mut b, p, _) = pair_with_ink();
  let second = ink_block(vec![stroke(9.0)]);
  let second_id = second.id;
  a.apply(
    vec![Op::CreateBlock {
      page: p,
      pos: "a1".into(),
      block: second,
    }],
    3,
  )
  .unwrap();
  sync(&a, &mut b);
  // b draws on a block and deletes it; a, not knowing, deletes the page later
  b.apply(vec![add_strokes(second_id)], 4).unwrap();
  b.apply(vec![Op::DeleteBlock { id: second_id }], 5).unwrap();
  let s = SectionId::new();
  a.apply(vec![create_section(s, "a1", "other")], 4).unwrap();
  for i in 0..3 {
    a.apply(vec![rename(s, &format!("a{i}"))], 5 + i).unwrap();
  }
  a.apply(vec![Op::DeletePage { id: p }], 8).unwrap();
  exchange(&mut a, &mut b);
  // b's strokes went with b's own delete, so the page delete overrode nothing b still had
  assert_eq!(conflicts(&a), []);
  assert_eq!(conflicts(&b), []);
}

#[test]
fn edits_lost_with_a_delete_of_several_pages_are_all_listed() {
  let (mut a, mut b, s, p) = pair();
  let q = PageId::new();
  a.apply(vec![create_page(q, s, "a9", "q")], 2).unwrap();
  exchange(&mut a, &mut b);
  let edits = [p, q].map(|id| Op::DeletePage { id });
  a.apply(vec![Op::TreeEdits { edits: edits.into() }], 3).unwrap();
  let title = |id| Op::UpdatePage {
    id,
    title: Some("late".into()),
    level: None,
    section: None,
    pos: None,
    modified_ms: None,
  };
  b.apply([p, q].map(title).into(), 3).unwrap();
  exchange(&mut a, &mut b);
  for store in [&a, &b] {
    let status = store.sync_status();
    let lost = status.conflicts.iter().filter(|c| c.kind == ConflictKind::DeleteWon);
    let mut lost: Vec<_> = lost.map(|c| c.item).collect();
    lost.sort();
    let mut want = vec![p.0, q.0];
    want.sort();
    assert_eq!(lost, want);
  }
}
