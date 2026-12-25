//! A deleted block keeps its content out of sight, and is itself again when it is restored (M12-14).

mod common;

use common::*;
use oxnote_core::{Block, BlockContent, BlockId, PageId, Point, SectionId, Stroke, StrokeId};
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

fn ids_of(block: Option<BlockState>) -> Vec<StrokeId> {
  match block.unwrap().block.content {
    BlockContent::Ink(ink) => ink.strokes.iter().map(|s| s.id).collect(),
    _ => panic!("not ink"),
  }
}

fn put(block: BlockId, stroke: &Stroke, revive: bool) -> Op {
  Op::AddStrokes {
    block,
    strokes: vec![stroke.clone()],
    after: None,
    revive,
  }
}

fn move_stroke(from: BlockId, to: BlockId, s: &Stroke) -> Op {
  Op::MoveStrokes {
    from: vec![from],
    to: vec![MovedStrokes {
      block: to,
      strokes: vec![s.clone()],
      after: None,
    }],
  }
}

fn erase(block: BlockId, s: &Stroke) -> Op {
  Op::RemoveStrokes { block, ids: vec![s.id] }
}

/// The delete of a device that had not read that the block was deleted and is back.
#[test]
fn a_delete_that_does_nothing_makes_no_page() {
  let ink = ink_block(vec![stroke(0.0)]);
  let id = ink.id;
  let mut all = devices(2, std::slice::from_ref(&ink));
  all[0]
    .apply(vec![Op::DeleteBlock { id }, Op::RestoreBlock { id }], 2)
    .unwrap();
  get_ahead(&mut all[1]);
  let (one, two) = all.split_at_mut(1);
  sync(&two[0], &mut one[0]);
  // without the page that the first delete made
  one[0].write_snapshot().unwrap();
  let mut store = restart(&one[0]);
  store.load_page(PAGE).unwrap();
  write(&mut two[0], Op::DeleteBlock { id });
  sync(&two[0], &mut store);
  assert!(store.block(id).unwrap().is_some());
  assert_eq!(store.loaded_page_count(), 1);
}

/// Large blocks fill a page of deleted blocks each. Nothing of those is left when the blocks are back.
#[test]
fn deleting_and_restoring_large_blocks_does_not_fill_the_memory() {
  let large = || ink_block((0..4000).map(|i| stroke(i as f32)).collect());
  let blocks: Vec<Block> = (0..3).map(|_| large()).collect();
  let deletes = || blocks.iter().map(|b| Op::DeleteBlock { id: b.id });
  let restores = || blocks.iter().map(|b| Op::RestoreBlock { id: b.id });
  let small = ink_block(vec![stroke(0.0)]);
  for cached in [false, true] {
    let mut store = devices(1, &blocks).remove(0);
    write(&mut store, create(&small, "b0"));
    if !cached {
      store = Store::open(store.storage().clone(), store.device()).unwrap();
    }
    let round = |store: &mut Replica, one_by_one: bool| {
      if one_by_one {
        deletes().zip(restores()).for_each(|(d, r)| {
          write(store, d);
          write(store, r);
        });
      } else {
        store.apply(deletes().collect(), 2).unwrap();
        // the pages of the deleted ones are in the snapshot
        store.write_snapshot().unwrap();
        store.apply(restores().collect(), 2).unwrap();
      }
    };
    round(&mut store, false);
    round(&mut store, true);
    let (whole, bytes) = (store.notebook(), store.cached_page_bytes());
    for i in 0..20 {
      round(&mut store, i % 2 == 0);
    }
    assert_eq!(store.cached_page_bytes(), bytes, "cached: {cached}");
    if !store.write_snapshot().unwrap() {
      continue;
    }
    assert_eq!(store.cached_page_bytes(), bytes);
    let mut again = restart(&store);
    assert_eq!(again.notebook(), whole);
    // what stays deleted is still found
    write(&mut again, Op::DeleteBlock { id: small.id });
    write(&mut again, Op::DeleteBlock { id: blocks[0].id });
    write(&mut again, Op::RestoreBlock { id: blocks[0].id });
    again.write_snapshot().unwrap();
    let mut again = restart(&again);
    write(&mut again, Op::RestoreBlock { id: small.id });
    assert_eq!(again.notebook(), whole);
  }
}

/// A revive aimed at what is no layer brings nothing back, so the stroke stays erased where it was.
#[test]
fn a_revive_in_a_block_that_is_no_layer_changes_nothing() {
  let s = stroke(0.0);
  let (ink, words) = (ink_block(vec![s.clone()]), Block::new(Point::ZERO, text("words")));
  for target in [BlockId::new(), words.id] {
    let mut all = devices(1, &[ink.clone(), words.clone()]);
    write(&mut all[0], erase(ink.id, &s));
    write(&mut all[0], put(target, &s, true));
    // a move or a new colour of a device that has not read the erase
    write(&mut all[0], put(ink.id, &s, false));
    assert_eq!(ids_of(settle(&mut all, ink.id).0), []);
  }
}

/// A stroke that was moved out of a layer before that was deleted: what others write for it in that layer is for the
/// stroke where it is. The order of the log decides whether it is erased.
#[test]
fn a_deleted_layer_takes_no_ink_out_of_sight() {
  let (s, other, last) = (stroke(0.0), stroke(1.0), stroke(2.0));
  let changed = Stroke {
    width: 9.0,
    ..s.clone()
  };
  for (undone, erased_after) in [(false, false), (true, false), (true, true)] {
    let (one, two) = (ink_block(vec![s.clone()]), ink_block(vec![other.clone(), last.clone()]));
    let mut all = devices(2, &[one.clone(), two.clone()]);
    let into = MovedStrokes {
      block: two.id,
      strokes: vec![s.clone()],
      after: Some(Some(other.id)),
    };
    let go = Op::MoveStrokes {
      from: vec![one.id],
      to: vec![into],
    };
    all[0].apply(vec![go, Op::DeleteBlock { id: one.id }], 2).unwrap();
    if undone {
      write(&mut all[0], erase(two.id, &s));
    }
    get_ahead(&mut all[1]);
    write(&mut all[1], put(one.id, &changed, undone));
    if erased_after {
      write(&mut all[1], erase(one.id, &s));
    }
    let what = format!("undone: {undone}, erased after: {erased_after}");
    let there = if erased_after {
      vec![other.id, last.id]
    } else {
      vec![other.id, s.id, last.id]
    };
    let (found, lost) = settle(&mut all, two.id);
    if !erased_after {
      let BlockContent::Ink(ink) = &found.as_ref().unwrap().block.content else {
        panic!()
      };
      assert_eq!(ink.strokes[1].width, 9.0, "{what}");
      assert_eq!(lost, [], "{what}");
    }
    assert_eq!(ids_of(found), there, "{what}");
    write(&mut all[0], Op::RestoreBlock { id: one.id });
    assert_eq!(ids_of(settle(&mut all, one.id).0), [], "{what}");
    assert_eq!(ids_of(settle(&mut all, two.id).0), there, "{what}");
  }
}

/// A stroke that never left the layer comes back with it, if its erase came before the undo of it.
#[test]
fn erased_and_brought_back_in_a_deleted_layer_goes_by_the_order_of_the_log() {
  let (s, other) = (stroke(0.0), stroke(1.0));
  for back in [false, true] {
    let ink = ink_block(vec![s.clone(), other.clone()]);
    let mut all = devices(2, std::slice::from_ref(&ink));
    write(&mut all[0], Op::DeleteBlock { id: ink.id });
    get_ahead(&mut all[1]);
    let (gone, revived) = (erase(ink.id, &s), put(ink.id, &s, true));
    let ops = if back { vec![gone, revived] } else { vec![revived, gone] };
    all[1].apply(ops, 2).unwrap();
    let (found, lost) = settle(&mut all, ink.id);
    assert_eq!(found, None);
    assert_eq!(lost.len(), 1, "{lost:?}");
    write(&mut all[0], Op::RestoreBlock { id: ink.id });
    let there = if back { vec![s.id, other.id] } else { vec![other.id] };
    assert_eq!(ids_of(settle(&mut all, ink.id).0), there);
  }
}

/// Strokes that were erased when others moved them with their layer have no place where those are now. The undo of the
/// erase names the one below, and brings them back above it.
#[test]
fn an_erased_stroke_that_followed_its_layer_comes_back_above_the_one_below() {
  let s: Vec<_> = (0..4).map(|i| stroke(i as f32)).collect();
  let id = |i: usize| s[i].id;
  let back = |block: BlockId| Op::AddStrokes {
    block,
    strokes: s[1..3].to_vec(),
    after: Some(Some(id(0))),
    revive: true,
  };
  let whole = |block: BlockId| Op::UpdateBlock {
    id: block,
    position: None,
    size: None,
    anchor: None,
    pos: None,
    content: Some(ink_block(s.clone()).content),
  };
  let in_place = vec![id(0), id(1), id(2), id(3)];
  // the one below is not there, or not named
  let (on_top, all_on_top) = (vec![id(3), id(1), id(2)], vec![id(0), id(3), id(1), id(2)]);
  for (moved, undo, expected) in [
    (&s[..], &back as &dyn Fn(BlockId) -> Op, &in_place),
    (&s[..], &whole, &all_on_top),
    (&s[1..], &back, &on_top),
  ] {
    let (one, two) = (ink_block(s.clone()), ink_block(vec![]));
    let mut all = devices(2, &[one.clone(), two.clone()]);
    let gone = Op::RemoveStrokes {
      block: one.id,
      ids: vec![id(1), id(2)],
    };
    write(&mut all[0], gone);
    get_ahead(&mut all[1]);
    let into = MovedStrokes {
      block: two.id,
      strokes: moved.to_vec(),
      after: None,
    };
    let go = Op::MoveStrokes {
      from: vec![one.id],
      to: vec![into],
    };
    all[1].apply(vec![go, Op::DeleteBlock { id: one.id }], 2).unwrap();
    get_ahead(&mut all[0]);
    get_ahead(&mut all[0]);
    write(&mut all[0], undo(one.id));
    assert_eq!(ids_of(settle(&mut all, two.id).0), *expected);
  }
}

/// A change that went to where the stroke is by now is lost with that block, and back with it: also if that was deleted
/// before the change, which must not take the stroke out of it.
#[test]
fn a_change_that_followed_a_stroke_goes_where_that_goes() {
  for delete_last in [false, true] {
    let s = stroke(0.0);
    let changed = Stroke {
      width: 9.0,
      ..s.clone()
    };
    let (one, two) = (ink_block(vec![s.clone()]), ink_block(vec![]));
    let mut all = devices(3, &[one.clone(), two.clone()]);
    let ops = vec![move_stroke(one.id, two.id, &s), Op::DeleteBlock { id: one.id }];
    all[0].apply(ops, 2).unwrap();
    let folder = all[0].storage().clone();
    copy_files(&folder, all[2].storage_mut());
    all[2].refresh().unwrap();
    get_ahead(&mut all[1]);
    if delete_last {
      get_ahead(&mut all[2]);
      get_ahead(&mut all[2]);
    }
    write(&mut all[1], put(one.id, &changed, false));
    write(&mut all[2], Op::DeleteBlock { id: two.id });
    let expected = [(ConflictKind::DeleteWon, two.id.0, device(2))];
    let short = |lost: &[Conflict]| -> Vec<_> { lost.iter().map(|c| (c.kind, c.item, c.loser.device)).collect() };
    assert_eq!(short(&settle(&mut all, two.id).1), expected, "{delete_last}");
    // it has nothing to do with that one any more
    write(&mut all[0], Op::RestoreBlock { id: one.id });
    let (back, lost) = settle(&mut all, one.id);
    assert_eq!((ids_of(back), short(&lost)), (vec![], expected.to_vec()));
    write(&mut all[2], Op::RestoreBlock { id: two.id });
    let (back, lost) = settle(&mut all, two.id);
    let BlockContent::Ink(ink) = back.unwrap().block.content else {
      panic!()
    };
    assert_eq!((ink.strokes[0].width, ink.strokes.len(), lost), (9.0, 1, vec![]));
  }
}

/// The numbers of a page are those of its blocks when a layer that is made after its delete takes strokes from it.
#[test]
fn a_deleted_layer_made_again_keeps_the_numbers_of_the_page() {
  let (s, new) = (stroke(0.0), stroke(1.0));
  let (one, two) = (ink_block(vec![s.clone()]), ink_block(vec![]));
  let mut all = devices(1, &[one.clone(), two.clone()]);
  let mut again = ink_block(vec![s.clone(), new]);
  again.id = BlockId::new();
  write(&mut all[0], Op::DeleteBlock { id: again.id });
  // known to have moved
  write(&mut all[0], move_stroke(one.id, two.id, &s));
  write(&mut all[0], create(&again, "a5"));
  let strokes = |store: &Replica| {
    let page = store.read_page(PAGE).unwrap().unwrap();
    let there: usize = page
      .blocks
      .values()
      .map(|b| strokes_of(&Some(b.as_ref().clone())))
      .sum();
    (store.meta().pages[&PAGE].counts.strokes, there)
  };
  let (noted, there) = strokes(&all[0]);
  assert_eq!(noted, there);
}

/// What a delete took is one entry: it is not listed again as overwritten or merged, whichever came first, until the
/// block is back.
#[test]
fn an_edit_that_a_delete_took_is_listed_once() {
  for ahead in 0..3 {
    let words = Block::new(Point::ZERO, text("one two"));
    let id = words.id;
    let mut all = devices(3, std::slice::from_ref(&words));
    get_ahead(&mut all[ahead]);
    for (i, new) in [(1, "one and two"), (2, "one two three")] {
      write(&mut all[i], move_to(id, i as f32));
      typed(&mut all[i], id, new);
    }
    get_ahead(&mut all[ahead]);
    write(&mut all[0], Op::DeleteBlock { id });
    let mut lost: Vec<_> = settle(&mut all, id)
      .1
      .iter()
      .map(|c| (c.kind, c.loser.device))
      .collect();
    lost.sort_by_key(|l| l.1);
    let both = [
      (ConflictKind::DeleteWon, device(2)),
      (ConflictKind::DeleteWon, device(3)),
    ];
    assert_eq!(lost, both, "ahead: {ahead}");
    assert_eq!(all[0].sync_status().conflict_count, 2);
    for round in 0..2 {
      write(&mut all[0], Op::RestoreBlock { id });
      let found = settle(&mut all, id).1;
      let mut kinds: Vec<_> = found.iter().map(|c| c.kind).collect();
      kinds.sort_by_key(|k| *k == ConflictKind::TextMerged);
      let kept = [ConflictKind::Overwritten, ConflictKind::TextMerged];
      assert_eq!(kinds, kept, "ahead: {ahead}, round {round}");
      assert_eq!(all[0].sync_status().conflict_count, 2);
      // now it knows them: nothing is lost, and what was overwritten before stays listed
      write(&mut all[0], Op::DeleteBlock { id });
      assert_eq!(settle(&mut all, id).1, found);
    }
  }
}

/// A layer that is made after its delete, as when the log of the first create is missing: a stroke in it that was moved
/// elsewhere stays there and gets the change, which is lost with that block.
#[test]
fn a_layer_made_after_its_delete_takes_no_ink_out_of_sight() {
  let (s, new) = (stroke(0.0), stroke(1.0));
  let changed = Stroke {
    width: 9.0,
    ..s.clone()
  };
  let (one, two) = (ink_block(vec![s.clone()]), ink_block(vec![]));
  let mut again = ink_block(vec![changed, new.clone()]);
  again.id = BlockId::new();
  for made_twice in [false, true] {
    let mut all = devices(3, &[one.clone(), two.clone()]);
    let ops = vec![Op::DeleteBlock { id: again.id }, move_stroke(one.id, two.id, &s)];
    all[0].apply(ops, 2).unwrap();
    settle(&mut all, two.id);
    if made_twice {
      let mut empty = ink_block(vec![]);
      empty.id = again.id;
      write(&mut all[0], create(&empty, "a5"));
      settle(&mut all, two.id);
    }
    write(&mut all[1], create(&again, "a5"));
    write(&mut all[2], Op::DeleteBlock { id: two.id });
    let (_, lost) = settle(&mut all, two.id);
    let two_lost: Vec<_> = lost.iter().filter(|c| c.item == two.id.0).collect();
    assert_eq!(two_lost.len(), 1, "{made_twice} {lost:?}");
    assert_eq!(
      (two_lost[0].kind, two_lost[0].loser.device),
      (ConflictKind::DeleteWon, device(2))
    );
    write(&mut all[0], Op::RestoreBlock { id: two.id });
    let (found, _) = settle(&mut all, two.id);
    let BlockContent::Ink(ink) = found.unwrap().block.content else {
      panic!()
    };
    assert_eq!((ink.strokes.len(), ink.strokes[0].width), (1, 9.0), "{made_twice}");
    write(&mut all[0], Op::RestoreBlock { id: again.id });
    assert_eq!(ids_of(settle(&mut all, again.id).0), [new.id], "{made_twice}");
  }
}

/// Strokes written to a deleted block that is no layer are nowhere, so they are no edit of the block that has one of
/// them.
#[test]
fn strokes_for_a_deleted_text_are_no_edit_of_a_layer() {
  let s = stroke(0.0);
  let (one, two) = (ink_block(vec![s.clone()]), ink_block(vec![]));
  let text = Block::new(Point::new(0.0, 0.0), text("t"));
  let mut all = devices(3, &[one.clone(), two.clone(), text.clone()]);
  let ops = vec![move_stroke(one.id, two.id, &s), Op::DeleteBlock { id: text.id }];
  all[0].apply(ops, 2).unwrap();
  settle(&mut all, two.id);
  write(&mut all[1], put(text.id, &s, false));
  write(&mut all[2], Op::DeleteBlock { id: two.id });
  let (_, lost) = settle(&mut all, two.id);
  assert!(lost.iter().all(|c| c.item != two.id.0), "{lost:?}");
}

/// An erase that names the deleted layer a stroke was moved out of takes it where it is: nothing is lost, unless that
/// block is deleted too.
#[test]
fn an_erase_through_a_deleted_layer_is_not_lost() {
  for stays in [false, true] {
    let (s, kept) = (stroke(0.0), stroke(1.0));
    let mut in_one = vec![s.clone()];
    in_one.extend(stays.then(|| kept.clone()));
    let (one, two) = (ink_block(in_one), ink_block(vec![]));
    let mut all = devices(2, &[one.clone(), two.clone()]);
    let ops = vec![move_stroke(one.id, two.id, &s), Op::DeleteBlock { id: one.id }];
    all[0].apply(ops, 2).unwrap();
    get_ahead(&mut all[1]);
    let ids = [s.id].into_iter().chain(stays.then_some(kept.id)).collect();
    write(&mut all[1], Op::RemoveStrokes { block: one.id, ids });
    let (found, lost) = settle(&mut all, two.id);
    assert_eq!(ids_of(found), []);
    let lost: Vec<_> = lost.iter().map(|c| (c.kind, c.item)).collect();
    // the one that never left is deleted with its layer
    let expected = if stays {
      vec![(ConflictKind::DeleteWon, one.id.0)]
    } else {
      vec![]
    };
    assert_eq!(lost, expected);
  }
}
