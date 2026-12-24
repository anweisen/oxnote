//! Edits in a file that came after a later one: a device that wrote before that had not read them, and says so.

mod common;

use common::*;
use oxnote_core::{Block, BlockContent, PageId, Point, SectionId};
use oxnote_store::{MAX_MISSING, MemoryStorage, Missing, Op, Storage, Store, parse_segment};

type Replica = Store<MemoryStorage>;

fn title(id: PageId, title: &str) -> Op {
  Op::UpdatePage {
    id,
    title: Some(title.into()),
    level: None,
    section: None,
    pos: None,
    modified_ms: None,
  }
}

fn file(n: u32) -> String {
  format!("log/{}/{n:08}.jsonl", device(1))
}

/// Everything of `from` but these files of device 1.
fn sync_without(from: &Replica, to: &mut Replica, late: &[u32]) {
  let mut there = from.storage().clone();
  for n in late {
    assert!(there.files().contains_key(&file(*n)), "{n}");
    there.remove(&file(*n)).unwrap();
  }
  copy_files(&there, to.storage_mut());
  to.refresh().unwrap();
}

/// Two devices with `count` pages that the first one made. From now on each of its edits is a file of its own, from
/// 1 on.
fn pages(count: usize) -> (Replica, Replica, Vec<PageId>) {
  let (mut a, mut b) = (replica(device(1)), replica(device(2)));
  let (s, pages) = (SectionId::new(), (0..count).map(|_| PageId::new()).collect::<Vec<_>>());
  let mut ops = vec![create_section(s, "a0", "S")];
  ops.extend(pages.iter().map(|p| create_page(*p, s, "a0", "P")));
  a.apply(ops, 1).unwrap();
  sync(&a, &mut b);
  a.set_segment_limit(1);
  (a, b, pages)
}

fn count(store: &Replica) -> u64 {
  store.sync_status().conflict_count
}

/// Both sync all. How many conflicts they and a third device report.
fn settle(a: &mut Replica, b: &mut Replica) -> u64 {
  sync(a, b);
  sync(b, a);
  assert_eq!(a.notebook(), b.notebook());
  let fresh = Store::<MemoryStorage>::open(b.storage().clone(), device(9)).unwrap();
  let all = [&*a, &*b, &fresh].map(|s| s.sync_status());
  assert!(all.iter().all(|s| s.conflicts == all[0].conflicts), "{all:?}");
  assert!(all.iter().all(|s| s.conflict_count == all[0].conflict_count));
  all[0].conflict_count
}

/// What each operation of `store` names as missing of device 1.
fn missing(store: &Replica) -> Vec<Vec<(u64, u64)>> {
  let own = format!("log/{}/", store.device());
  let logs = store.storage().files().iter().filter(|(p, _)| p.starts_with(&own));
  let ops = logs.flat_map(|(_, data)| parse_segment(data, 1).ops);
  let of_first = |m: Missing| m.get(&device(1)).cloned().unwrap_or_default();
  ops.map(|e| of_first(e.missing)).collect()
}

#[test]
fn an_edit_that_came_late_is_reported_as_lost() {
  for what in ["delete", "title", "replace"] {
    for late in [false, true] {
      let (mut a, mut b, p) = pages(2);
      let block = Block::new(Point::ZERO, text("hello"));
      let id = block.id;
      let create = Op::CreateBlock {
        page: p[1],
        pos: "a0".into(),
        block,
      };
      a.apply(vec![create], 1).unwrap();
      sync(&a, &mut b);
      if what == "replace" {
        let BlockContent::Text(new) = text("hello, important words") else {
          panic!()
        };
        let typed = a.text_update(id, &new).unwrap().unwrap();
        a.apply(vec![typed], 2).unwrap();
      } else {
        a.apply(vec![title(p[0], "typed by A")], 2).unwrap();
      }
      a.apply(vec![title(p[1], "other")], 3).unwrap();
      sync_without(&a, &mut b, if late { &[2] } else { &[] });
      let op = match what {
        "delete" => Op::DeletePage { id: p[0] },
        "title" => title(p[0], "by B"),
        _ => Op::UpdateBlock {
          id,
          position: None,
          size: None,
          anchor: None,
          pos: None,
          content: Some(text("other words")),
        },
      };
      b.apply(vec![op], 4).unwrap();
      assert_eq!(settle(&mut a, &mut b), u64::from(late), "{what}, late: {late}");
    }
  }
}

/// The newest write of a device to a page does not stand for one before it that was not read.
#[test]
fn a_late_edit_is_lost_though_a_newer_one_of_the_same_page_was_read() {
  let (mut a, mut b, p) = pages(1);
  for n in 1..=3 {
    a.apply(vec![title(p[0], &format!("{n}"))], n).unwrap();
  }
  sync_without(&a, &mut b, &[2]);
  b.apply(vec![Op::DeletePage { id: p[0] }], 4).unwrap();
  assert_eq!(settle(&mut a, &mut b), 1);
  let lost = b.sync_status().conflicts[0].clone();
  assert_eq!((lost.item, lost.loser.device, lost.loser.seq), (p[0].0, device(1), 4));
}

/// A file that never comes says nothing about what came after it.
#[test]
fn a_gap_that_stays_reports_nothing() {
  let (mut a, mut b, p) = pages(3);
  a.apply(vec![title(p[0], "never seen")], 2).unwrap();
  for (n, p) in p.iter().enumerate() {
    a.apply(vec![title(*p, "read")], 3 + n as i64).unwrap();
  }
  sync_without(&a, &mut b, &[1]);
  for p in &p {
    b.apply(vec![Op::DeletePage { id: *p }], 9).unwrap();
  }
  assert_eq!(missing(&b), [vec![(5, 5)], vec![], vec![]]);
  assert_eq!(count(&b), 0);
  let fresh = Store::<MemoryStorage>::open(b.storage().clone(), device(9)).unwrap();
  assert_eq!(count(&fresh), 0);
  // had it come after all, only the page it was for lost something
  assert_eq!(settle(&mut a, &mut b), 1);
}

/// Written once per change like `seen`, also after a restart, and no more once the file is there.
#[test]
fn what_is_missing_is_named_until_it_is_read() {
  let (mut a, mut b, p) = pages(1);
  for n in 1..=5 {
    a.apply(vec![title(p[0], "x")], n).unwrap();
  }
  let edit = |b: &mut Replica| b.apply(vec![title(p[0], "y")], 9).map(drop).unwrap();
  sync_without(&a, &mut b, &[1, 2, 4]);
  edit(&mut b);
  edit(&mut b);
  b.write_snapshot().unwrap();
  let mut b = restart(&b);
  assert!(b.cache_warm());
  edit(&mut b);
  let mut b = Store::open_with_cache(b.into_storage(), MemoryStorage::new(), device(2)).unwrap();
  edit(&mut b);
  sync_without(&a, &mut b, &[4]);
  edit(&mut b);
  sync(&a, &mut b);
  edit(&mut b);
  let none = Vec::new;
  assert_eq!(
    missing(&b),
    [vec![(3, 4), (6, 6)], none(), none(), none(), vec![(6, 6)], none()]
  );
}

/// A device that has the whole log reads an operation of one that had gaps.
#[test]
fn a_store_that_read_everything_learns_of_a_gap_from_others() {
  let (mut a, mut b, p) = pages(1);
  for n in 1..=3 {
    a.apply(vec![title(p[0], &format!("{n}"))], n).unwrap();
  }
  let mut c = replica(device(3));
  sync(&a, &mut c);
  c.write_snapshot().unwrap();
  sync_without(&a, &mut b, &[2]);
  b.apply(vec![Op::DeletePage { id: p[0] }], 4).unwrap();
  let mut warm = restart(&c);
  assert!(warm.cache_warm());
  for c in [&mut c, &mut warm] {
    copy_files(b.storage(), c.storage_mut());
    c.refresh().unwrap();
    assert_eq!(count(c), 1);
    c.write_snapshot().unwrap();
    assert_eq!(count(&restart(c)), 1);
  }
}

/// More gaps than an operation names: the oldest are one range, so too much counts as not read, never too little.
#[test]
fn many_gaps_report_every_edit_in_them() {
  let gaps = MAX_MISSING + 20;
  let (mut a, mut b, p) = pages(2 * gaps);
  for (n, p) in p.iter().enumerate() {
    a.apply(vec![title(*p, "edited")], n as i64).unwrap();
  }
  // every other one is late
  let late: Vec<u32> = (0..gaps as u32).map(|n| 1 + 2 * n).collect();
  sync_without(&a, &mut b, &late);
  b.apply(p.iter().map(|p| Op::DeletePage { id: *p }).collect(), 99)
    .unwrap();
  let named = &missing(&b)[0];
  assert_eq!(named.len(), MAX_MISSING);
  settle(&mut a, &mut b);
  let status = b.sync_status();
  let lost = |p: &PageId| status.conflicts.iter().any(|c| c.item == p.0);
  assert!(p.iter().step_by(2).all(lost), "every edit that was not read");
  let known = p.iter().skip(1).step_by(2).filter(|p| lost(p)).count();
  assert_eq!(known, gaps - MAX_MISSING, "between the gaps that are one range");
}
