//! One test per conflict rule of the spec (`docs/superpowers/specs/m2-store.md`, "Conflict rules").

mod common;

use common::*;
use oxnote_core::{BlockContent, Notebook, PageId, SectionEntry, SectionGroupId, SectionId};
use oxnote_store::{MemoryStorage, Op, Store};

/// Two replicas that share a section with one page and exchanged everything.
fn pair() -> (Store<MemoryStorage>, Store<MemoryStorage>, SectionId, PageId) {
  let mut a = replica(device(1));
  let mut b = replica(device(2));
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
  assert!(a.state().pages.contains_key(&p));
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
    }],
    3,
  )
  .unwrap();
  b.apply(
    vec![
      Op::AddStrokes {
        block: id,
        strokes: vec![sb.clone()],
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
