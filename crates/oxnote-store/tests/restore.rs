//! A deleted block keeps its content out of sight, and is itself again when it is restored (M12-14).

mod common;

use common::*;
use oxnote_core::{Block, BlockContent, BlockId, PageId, Point, SectionId, Stroke};
use oxnote_store::{BlockState, Conflict, ConflictKind, MemoryStorage, MovedStrokes, Op, Store, parse_segment};

type Replica = Store<MemoryStorage>;

const PAGE: PageId = PageId(uuid::Uuid::from_u128(0x100));

fn create(block: &Block, pos: &str) -> Op {
  Op::CreateBlock {
    page: PAGE,
    pos: pos.into(),
    block: block.clone(),
  }
}

/// `n` devices that have read a page with `blocks`, each of them with an own edit, so that its log is there.
fn devices(n: u128, blocks: &[Block]) -> Vec<Replica> {
  let mut all: Vec<_> = (1..=n).map(|d| replica(device(d))).collect();
  let section = SectionId::new();
  let mut ops = vec![
    create_section(section, "a0", "S"),
    create_page(PAGE, section, "a0", "P"),
  ];
  ops.extend(blocks.iter().enumerate().map(|(i, b)| create(b, &format!("a{i}"))));
  all[0].apply(ops, 1).unwrap();
  let (first, others) = all.split_first_mut().unwrap();
  others.iter_mut().for_each(|o| sync(first, o));
  all
}

fn nothing() -> Op {
  Op::SetNotebook {
    name: None,
    color: None,
  }
}

fn write(store: &mut Replica, op: Op) {
  store.apply(vec![op], 2).unwrap();
}

/// What `store` writes next sorts after what others write now.
fn get_ahead(store: &mut Replica) {
  store.apply(vec![nothing(); 20], 2).unwrap();
}

fn move_to(id: BlockId, x: f32) -> Op {
  Op::UpdateBlock {
    id,
    position: Some(Point::new(x, 0.0)),
    size: None,
    anchor: None,
    pos: None,
    content: None,
  }
}

fn draw(block: BlockId, stroke: Stroke) -> Op {
  Op::AddStrokes {
    block,
    strokes: vec![stroke],
    after: None,
    revive: false,
  }
}

fn typed(store: &mut Replica, block: BlockId, new: &str) {
  let BlockContent::Text(new) = with_first_id(store, block, new) else {
    unreachable!()
  };
  let op = store.text_update(block, &new).unwrap().unwrap();
  write(store, op);
}

/// `new` in the paragraph that the block has.
fn with_first_id(store: &Replica, block: BlockId, new: &str) -> BlockContent {
  let mut content = store.block(block).unwrap().unwrap().block.content;
  let BlockContent::Text(t) = &mut content else { panic!() };
  let oxnote_core::TextItem::Paragraph(p) = &mut t.items[0] else {
    panic!()
  };
  p.runs = vec![oxnote_core::TextRun::plain(new)];
  content
}

fn orders(n: usize) -> Vec<Vec<usize>> {
  if n == 0 {
    return vec![Vec::new()];
  }
  let shorter = orders(n - 1);
  let with = |o: &Vec<usize>, at: usize| {
    let mut o = o.clone();
    o.insert(at, n - 1);
    o
  };
  shorter.iter().flat_map(|o| (0..n).map(move |at| with(o, at))).collect()
}

/// Brings the logs of all together, in every order of the files, each time also through a snapshot, and with a cache
/// that holds no page; returns the block and what is reported.
fn settle(all: &mut [Replica], id: BlockId) -> (Option<BlockState>, Vec<Conflict>) {
  let mut folder = all[0].storage().clone();
  all.iter().for_each(|s| copy_files(s.storage(), &mut folder));
  let fresh = Store::open(folder.clone(), device(99)).unwrap();
  let expected = (fresh.block(id).unwrap(), fresh.sync_status().conflicts);
  let files: Vec<_> = folder.files().iter().filter(|(p, _)| p.starts_with("log/")).collect();
  for order in orders(files.len()) {
    let mut late = replica(device(98));
    late.set_page_cache_budget(0);
    for i in &order {
      late.storage_mut().put(files[*i].0, files[*i].1.clone());
      late.refresh().unwrap();
      late.write_snapshot().unwrap();
      late = restart(&late);
      assert!(late.cache_warm());
      late.set_page_cache_budget(0);
    }
    assert_eq!(late.notebook(), fresh.notebook(), "{order:?}");
    assert_eq!(late.sync_status().conflicts, expected.1, "{order:?}");
  }
  for store in all {
    copy_files(&folder, store.storage_mut());
    store.refresh().unwrap();
    assert_eq!(store.notebook(), fresh.notebook());
    assert_eq!(store.sync_status().conflicts, expected.1);
  }
  expected
}

fn strokes_of(block: &Option<BlockState>) -> usize {
  match &block.as_ref().unwrap().block.content {
    BlockContent::Ink(ink) => ink.strokes.len(),
    _ => panic!("not ink"),
  }
}

fn turns(store: &Replica) -> Vec<Option<u32>> {
  let own = format!("log/{}/", store.device());
  let logs = store.storage().files().iter().filter(|(p, _)| p.starts_with(&own));
  let ops = logs.flat_map(|(_, data)| parse_segment(data, 1).ops);
  ops
    .filter(|e| matches!(e.op, Op::DeleteBlock { .. } | Op::RestoreBlock { .. }))
    .map(|e| e.turn)
    .collect()
}

/// Edits of others belong to the block while it is deleted. They are reported as lost until it is back.
#[test]
fn what_others_do_to_a_deleted_block_comes_back_with_it() {
  for ahead in 0..3 {
    let (ink, words) = (ink_block(vec![stroke(0.0)]), Block::new(Point::ZERO, text("one two")));
    let mut all = devices(3, &[ink.clone(), words.clone()]);
    get_ahead(&mut all[ahead]);
    all[0]
      .apply(
        vec![Op::DeleteBlock { id: ink.id }, Op::DeleteBlock { id: words.id }],
        2,
      )
      .unwrap();
    write(&mut all[1], draw(ink.id, stroke(1.0)));
    typed(&mut all[1], words.id, "one and two");
    write(&mut all[2], move_to(ink.id, 7.0));
    typed(&mut all[2], words.id, "one two three");
    let (gone, lost) = settle(&mut all, ink.id);
    assert_eq!(gone, None);
    let won = lost.iter().filter(|c| c.kind == ConflictKind::DeleteWon);
    assert_eq!(won.count(), 4, "{lost:?}");
    all[0]
      .apply(
        vec![Op::RestoreBlock { id: ink.id }, Op::RestoreBlock { id: words.id }],
        3,
      )
      .unwrap();
    let (back, found) = settle(&mut all, ink.id);
    assert_eq!(strokes_of(&back), 2);
    assert_eq!(back.unwrap().block.position, Point::new(7.0, 0.0));
    let BlockContent::Text(t) = all[1].block(words.id).unwrap().unwrap().block.content else {
      panic!()
    };
    assert_eq!(t.plain_text(), "one and two three");
    let kinds: Vec<_> = found.iter().map(|c| c.kind).collect();
    assert_eq!(kinds, [ConflictKind::TextMerged], "ahead: {ahead}");
  }
}

/// Deletes and restores of several devices give the same in every order of the logs: the one that knew the most of the
/// others is the last, whatever the clocks say.
#[test]
fn the_last_turn_wins_and_not_the_last_clock() {
  let ink = ink_block(vec![stroke(0.0)]);
  let id = ink.id;
  for ahead in [None, Some(0), Some(1), Some(2)] {
    let mut all = devices(3, std::slice::from_ref(&ink));
    if let Some(i) = ahead {
      get_ahead(&mut all[i]);
    }
    for store in &mut all {
      write(store, Op::DeleteBlock { id });
    }
    // one brings it back without having read the others' deletes
    write(&mut all[0], Op::RestoreBlock { id });
    assert!(settle(&mut all, id).0.is_some(), "{ahead:?}");
    // two bring it back, one of them deletes it once more
    write(&mut all[1], Op::DeleteBlock { id });
    write(&mut all[1], Op::RestoreBlock { id });
    write(&mut all[1], Op::DeleteBlock { id });
    write(&mut all[2], Op::DeleteBlock { id });
    write(&mut all[2], Op::RestoreBlock { id });
    assert!(settle(&mut all, id).0.is_none(), "{ahead:?}");
    assert_eq!(turns(&all[0]), [Some(1), Some(2)]);
    assert_eq!(turns(&all[1]), [Some(1), Some(3), Some(4), Some(5)]);
    assert_eq!(turns(&all[2]), [Some(1), Some(3), Some(4)]);
    write(&mut all[2], Op::RestoreBlock { id });
    assert_eq!(strokes_of(&settle(&mut all, id).0), 1);
  }
}

/// Several in one call count on each other.
#[test]
fn operations_of_one_call_take_turns() {
  let ink = ink_block(vec![stroke(0.0)]);
  let id = ink.id;
  let mut all = devices(1, std::slice::from_ref(&ink));
  let (delete, restore) = (Op::DeleteBlock { id }, Op::RestoreBlock { id });
  all[0]
    .apply(vec![delete.clone(), restore.clone(), delete, restore.clone()], 2)
    .unwrap();
  assert_eq!(turns(&all[0]), [Some(1), Some(2), Some(3), Some(4)]);
  // it is there already
  write(&mut all[0], restore);
  assert_eq!(turns(&all[0]).last(), Some(&Some(4)));
  assert_eq!(strokes_of(&settle(&mut all, id).0), 1);
}

/// Ink that somebody moves into a layer goes with that, and out of a layer it is saved from the delete.
#[test]
fn moved_strokes_are_where_the_last_move_put_them() {
  for ahead in 0..2 {
    let (ours, theirs) = (stroke(0.0), stroke(1.0));
    let (one, two) = (ink_block(vec![ours.clone()]), ink_block(vec![theirs.clone()]));
    let mut all = devices(2, &[one.clone(), two.clone()]);
    get_ahead(&mut all[ahead]);
    write(&mut all[0], Op::DeleteBlock { id: one.id });
    let moves = |from: BlockId, to: BlockId, s: &Stroke| Op::MoveStrokes {
      from: vec![from],
      to: vec![MovedStrokes {
        block: to,
        strokes: vec![s.clone()],
        after: None,
      }],
    };
    write(&mut all[1], moves(two.id, one.id, &theirs));
    write(&mut all[1], moves(one.id, two.id, &ours));
    let ids = |b: Option<BlockState>| match b.unwrap().block.content {
      BlockContent::Ink(ink) => ink.strokes.iter().map(|s| s.id).collect::<Vec<_>>(),
      _ => panic!(),
    };
    assert_eq!(ids(settle(&mut all, two.id).0), [ours.id]);
    write(&mut all[0], Op::RestoreBlock { id: one.id });
    assert_eq!(ids(settle(&mut all, one.id).0), [theirs.id]);
    // an erase under the id of a deleted block reaches the stroke where it is
    write(&mut all[0], Op::DeleteBlock { id: one.id });
    let erase = Op::RemoveStrokes {
      block: one.id,
      ids: vec![ours.id],
    };
    write(&mut all[0], erase);
    assert_eq!(ids(settle(&mut all, two.id).0), []);
  }
}

/// Opening a notebook, showing a page and deleting on it do not read what was deleted before.
#[test]
fn deleted_blocks_are_read_when_they_are_needed() {
  let kept = ink_block(vec![stroke(0.0)]);
  let blocks: Vec<Block> = (0..40)
    .map(|_| ink_block((0..200).map(|i| stroke(i as f32)).collect()))
    .collect();
  let mut all = devices(1, &blocks);
  write(&mut all[0], create(&kept, "b0"));
  let (whole, all_bytes) = (all[0].notebook(), all[0].cached_page_bytes());
  let deletes = blocks.iter().map(|b| Op::DeleteBlock { id: b.id });
  all[0].apply(deletes.collect(), 2).unwrap();
  assert_eq!(all[0].blocks().unwrap().len(), 1);
  all[0].write_snapshot().unwrap();
  let mut store = restart(&all[0]);
  store.load_page(PAGE).unwrap();
  assert_eq!(store.loaded_page_count(), 1);
  assert!(store.cached_page_bytes() < 10_000, "{}", store.cached_page_bytes());
  let id = blocks[7].id;
  assert!(store.deleted_block(id).is_none());
  assert_eq!(store.block(id).unwrap(), None);
  assert_eq!(store.load_block(id).unwrap(), None);
  assert!(store.load_deleted(id).unwrap());
  assert_eq!(store.deleted_block(id).unwrap().block, blocks[7]);
  assert_eq!(store.deleted_stroke_order(id).unwrap().len(), 200);
  assert_eq!(store.block(id).unwrap(), None);
  assert_eq!(store.loaded_page_count(), 1, "shown pages");
  let bytes = store.cached_page_bytes();
  assert!(bytes * 2 < all_bytes, "not all of them: {bytes} of {all_bytes}");
  assert!(!store.load_deleted(kept.id).unwrap());
  store.set_page_cache_budget(0);
  for b in &blocks {
    write(&mut store, Op::RestoreBlock { id: b.id });
  }
  assert_eq!(store.notebook(), whole);
}

/// What names a block that is not there yet, or never was, changes nothing.
#[test]
fn a_restore_of_an_unknown_block_shows_nothing() {
  let ink = ink_block(vec![stroke(0.0)]);
  let id = ink.id;
  let mut all = devices(1, &[]);
  all[0]
    .apply(vec![Op::DeleteBlock { id }, Op::RestoreBlock { id }], 2)
    .unwrap();
  assert_eq!(settle(&mut all, id).0, None);
  assert!(!all[0].load_deleted(id).unwrap());
  // it is made after its delete
  write(&mut all[0], Op::DeleteBlock { id });
  write(&mut all[0], create(&ink, "a0"));
  assert_eq!(settle(&mut all, id).0, None);
  write(&mut all[0], Op::RestoreBlock { id });
  assert_eq!(settle(&mut all, id).0.unwrap().block, ink);
}
