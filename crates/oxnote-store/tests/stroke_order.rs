//! An erased stroke comes back where it was, on every device and however the logs arrive (M12-6).

mod common;

use common::*;
use oxnote_core::{Block, BlockContent, BlockId, InkContent, PageId, SectionId, Stroke, StrokeId};
use oxnote_store::{MemoryStorage, MovedStrokes, Op, Patch, Store, parse_segment};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

type Replica = Store<MemoryStorage>;

/// `n` devices with a page of one ink block that holds `strokes`.
fn devices(n: u128, strokes: Vec<Stroke>) -> (Vec<Replica>, BlockId) {
  let mut all: Vec<_> = (1..=n).map(|d| replica(device(d))).collect();
  let (section, page, block) = (SectionId::new(), PageId::new(), ink_block(strokes));
  let id = block.id;
  let ops = vec![
    create_section(section, "a0", "S"),
    create_page(page, section, "a0", "P"),
    Op::CreateBlock {
      page,
      pos: "a0".into(),
      block,
    },
  ];
  let (first, others) = all.split_first_mut().unwrap();
  first.apply(ops, 1).unwrap();
  others.iter_mut().for_each(|o| sync(first, o));
  (all, id)
}

fn strokes(store: &Replica, block: BlockId) -> Vec<Stroke> {
  match store.block(block).unwrap().unwrap().block.content {
    BlockContent::Ink(ink) => ink.strokes,
    _ => panic!("not ink"),
  }
}

fn ids(strokes: &[Stroke]) -> Vec<StrokeId> {
  strokes.iter().map(|s| s.id).collect()
}

fn erase(block: BlockId, strokes: &[&Stroke]) -> Op {
  let ids = strokes.iter().map(|s| s.id).collect();
  Op::RemoveStrokes { block, ids }
}

fn revive(block: BlockId, strokes: &[&Stroke], after: Option<&Stroke>) -> Op {
  Op::AddStrokes {
    block,
    strokes: strokes.iter().map(|s| (*s).clone()).collect(),
    after: Some(after.map(|s| s.id)),
    revive: true,
  }
}

/// Raises the clock of `store`: what it writes next sorts after what others write now.
fn get_ahead(store: &mut Replica) {
  let nothing = Op::SetNotebook {
    name: None,
    color: None,
  };
  store.apply(vec![nothing; 20], 2).unwrap();
}

/// Everybody gets everything. The strokes that all of them have then, also from a snapshot and by a full replay.
fn settle(all: &mut [Replica], block: BlockId) -> Vec<StrokeId> {
  let mut folder = all[0].storage().clone();
  all.iter().for_each(|s| copy_files(s.storage(), &mut folder));
  let fresh = Store::open(folder.clone(), device(99)).unwrap();
  let expected = strokes(&fresh, block);
  for store in all.iter_mut() {
    copy_files(&folder, store.storage_mut());
    store.refresh().unwrap();
    assert_eq!(strokes(store, block), expected, "live refresh");
    store.write_snapshot().unwrap();
    let again = restart(store);
    assert!(again.cache_warm());
    assert_eq!(strokes(&again, block), expected, "from a snapshot");
  }
  ids(&expected)
}

/// The report: strokes 1 to 4, this device erases 2 (it followed 1), the other one erases 1, undo here.
#[test]
fn a_stroke_whose_neighbour_was_erased_elsewhere_comes_back_to_its_place() {
  for other_first in [false, true] {
    // before or after the snapshot is read
    for restarted in [false, true] {
      let s: Vec<_> = (0..4).map(|i| stroke(i as f32)).collect();
      let (mut all, block) = devices(2, s.clone());
      let [here, there] = &mut all[..] else { panic!() };
      get_ahead(if other_first { &mut *here } else { &mut *there });
      here.apply(vec![erase(block, &[&s[1]])], 3).unwrap();
      there.apply(vec![erase(block, &[&s[0]])], 3).unwrap();
      sync(there, here);
      if restarted {
        here.write_snapshot().unwrap();
        *here = restart(here);
        assert!(here.cache_warm());
      }
      here.apply(vec![revive(block, &[&s[1]], Some(&s[0]))], 4).unwrap();
      let what = format!("other first: {other_first}, restarted: {restarted}");
      assert_eq!(ids(&strokes(here, block)), [s[1].id, s[2].id, s[3].id], "{what}");
      assert_eq!(settle(&mut all, block), [s[1].id, s[2].id, s[3].id], "{what}");
      // the neighbour comes back later
      let [here, there] = &mut all[..] else { panic!() };
      here.apply(vec![erase(block, &[&s[1]])], 5).unwrap();
      there.apply(vec![revive(block, &[&s[0]], None)], 5).unwrap();
      sync(there, here);
      here.apply(vec![revive(block, &[&s[1]], Some(&s[0]))], 6).unwrap();
      assert_eq!(settle(&mut all, block), ids(&s), "{what}");
    }
  }
}

#[test]
fn several_neighbours_gone_and_a_new_stroke_behind_an_erased_one() {
  let s: Vec<_> = (0..6).map(|i| stroke(i as f32)).collect();
  let (mut all, block) = devices(1, s.clone());
  let one = &mut all[0];
  one.apply(vec![erase(block, &[&s[3], &s[1], &s[2]])], 3).unwrap();
  let new = stroke(9.0);
  // where stroke 2 was
  one.apply(vec![revive(block, &[&new], Some(&s[2]))], 3).unwrap();
  assert_eq!(ids(&strokes(one, block)), [s[0].id, new.id, s[4].id, s[5].id]);
  one.apply(vec![erase(block, &[&s[0]])], 3).unwrap();
  one.apply(vec![revive(block, &[&s[3], &s[1]], Some(&s[2]))], 3).unwrap();
  let expected = [s[1].id, new.id, s[3].id, s[4].id, s[5].id];
  assert_eq!(ids(&strokes(one, block)), expected);
  one.apply(vec![revive(block, &[&s[0], &s[2]], None)], 3).unwrap();
  let expected = [s[0].id, s[1].id, s[2].id, new.id, s[3].id, s[4].id, s[5].id];
  assert_eq!(settle(&mut all, block), expected);
}

/// A damaged log can hold a stroke twice in one block: the snapshot of that is still read back.
#[test]
fn a_block_that_holds_a_stroke_twice_comes_back_from_a_snapshot() {
  let s: Vec<_> = (0..4).map(|i| stroke(i as f32)).collect();
  let twice = vec![s[0].clone(), s[1].clone(), s[0].clone(), s[2].clone(), s[3].clone()];
  for gone in [0, 1, 2] {
    let (mut all, block) = devices(1, twice.clone());
    let store = &mut all[0];
    store.apply(vec![erase(block, &[&s[gone]])], 1).unwrap();
    let page = store.block(block).unwrap().unwrap().page;
    store.write_snapshot().unwrap();
    let mut again = restart(store);
    assert!(again.cache_warm());
    let order = |store: &Replica| store.read_page(page).unwrap().unwrap().stroke_order(block);
    assert_eq!(order(&again), order(store), "erased {gone}");
    assert_eq!(strokes(&again, block), strokes(store, block));
    assert_eq!(again.warnings(), []);
    store.apply(vec![revive(block, &[&s[gone]], None)], 2).unwrap();
    again.apply(vec![revive(block, &[&s[gone]], None)], 2).unwrap();
    assert_eq!(strokes(&again, block), strokes(store, block));
  }
}

/// One device erases a stroke before another one moves it to a second block, and takes that back. The move is the later
/// one and does nothing then, but what the second device does with the stroke afterwards names the second block.
#[test]
fn a_stroke_that_was_erased_when_it_was_moved_comes_back_once() {
  let s: Vec<_> = (0..2).map(|i| stroke(i as f32)).collect();
  let (mut all, block) = devices(2, s.clone());
  let [here, there] = &mut all[..] else { panic!() };
  let page = here.block(block).unwrap().unwrap().page;
  let layer = ink_block(Vec::new());
  let to = layer.id;
  let pos = "a1".into();
  let create = Op::CreateBlock {
    page,
    pos,
    block: layer,
  };
  there.apply(vec![erase(block, &[&s[0]])], 3).unwrap();
  get_ahead(here);
  let strokes_of = |s: &Stroke| vec![s.clone()];
  let go = Op::MoveStrokes {
    from: vec![block],
    to: vec![MovedStrokes {
      block: to,
      strokes: strokes_of(&s[0]),
      after: None,
    }],
  };
  here.apply(vec![create, go], 3).unwrap();
  let before = here.storage().clone();
  // brought back where it was by the one, then changed in the new layer by the other
  copy_files(&before, there.storage_mut());
  there.refresh().unwrap();
  there.apply(vec![revive(block, &[&s[0]], None)], 4).unwrap();
  get_ahead(here);
  get_ahead(here);
  let add = Op::AddStrokes {
    block: to,
    strokes: strokes_of(&s[0]),
    after: None,
    revive: false,
  };
  here.apply(vec![add], 5).unwrap();
  assert_eq!(settle(&mut all, block), [s[1].id]);
  assert_eq!(settle(&mut all, to), [s[0].id]);
}

/// One move takes strokes from several blocks, also those that another device moved on meanwhile.
#[test]
fn a_move_from_several_blocks_leaves_each_stroke_there_once() {
  for later in [false, true] {
    let s: Vec<_> = (0..6).map(|i| stroke(i as f32)).collect();
    let (mut all, a) = devices(2, s[..3].to_vec());
    let [here, there] = &mut all[..] else { panic!() };
    let page = here.block(a).unwrap().unwrap().page;
    let blocks = [ink_block(s[3..].to_vec()), ink_block(Vec::new()), ink_block(Vec::new())];
    let [b, to, other] = [0, 1, 2].map(|i| blocks[i].id);
    let create = blocks.into_iter().enumerate().map(|(i, block)| Op::CreateBlock {
      page,
      pos: format!("a{}", i + 1),
      block,
    });
    here.apply(create.collect(), 3).unwrap();
    sync(here, there);
    get_ahead(if later { &mut *there } else { &mut *here });
    let go = |from: Vec<BlockId>, to: BlockId, strokes: &[usize]| Op::MoveStrokes {
      from,
      to: vec![MovedStrokes {
        block: to,
        strokes: strokes.iter().map(|i| s[*i].clone()).collect(),
        after: None,
      }],
    };
    here.apply(vec![go(vec![a, b], to, &[0, 2, 3, 5])], 4).unwrap();
    there.apply(vec![go(vec![b, a], other, &[2, 5])], 4).unwrap();
    let of = |list: &[usize]| list.iter().map(|i| s[*i].id).collect::<Vec<_>>();
    assert_eq!(settle(&mut all, a), of(&[1]));
    assert_eq!(settle(&mut all, b), of(&[4]));
    let (in_to, in_other) = match later {
      true => (&[0, 3][..], &[2, 5][..]),
      false => (&[0, 2, 3, 5][..], &[][..]),
    };
    assert_eq!(settle(&mut all, to), of(in_to));
    assert_eq!(settle(&mut all, other), of(in_other));
  }
}

/// An erase that names a deleted block misses the stroke that was moved out of it. Brought back in another block, the
/// stroke is only there.
#[test]
fn a_stroke_that_an_erase_missed_comes_back_once() {
  let s = vec![stroke(0.0)];
  let (mut all, block) = devices(1, s.clone());
  let one = &mut all[0];
  let page = one.block(block).unwrap().unwrap().page;
  let (to, again) = (ink_block(Vec::new()), ink_block(Vec::new()));
  let (to_id, again_id) = (to.id, again.id);
  let create = |pos: &str, block: Block| Op::CreateBlock {
    page,
    pos: pos.into(),
    block,
  };
  let go = Op::MoveStrokes {
    from: vec![block],
    to: vec![MovedStrokes {
      block: to_id,
      strokes: s.clone(),
      after: None,
    }],
  };
  let ops = vec![
    create("a1", to),
    go,
    Op::DeleteBlock { id: block },
    erase(block, &[&s[0]]),
    create("a2", again),
  ];
  one.apply(ops, 3).unwrap();
  // also from a snapshot
  one.write_snapshot().unwrap();
  let mut later = restart(one);
  for store in [one, &mut later] {
    store.apply(vec![revive(again_id, &[&s[0]], None)], 4).unwrap();
    assert_eq!(strokes(store, to_id), []);
    assert_eq!(strokes(store, again_id), s);
  }
}

/// A stroke that one device erased comes back when another takes back that it deleted the layer. It is in sight then, so
/// it can be moved, and it is there once however it goes on.
#[test]
fn a_stroke_in_the_content_of_a_new_block_is_not_erased() {
  let s = vec![stroke(0.0)];
  let (mut all, block) = devices(1, s.clone());
  let one = &mut all[0];
  let page = one.block(block).unwrap().unwrap().page;
  let (again, to) = (ink_block(s.clone()), ink_block(Vec::new()));
  let (again_id, to_id) = (again.id, to.id);
  let create = |pos: &str, block: Block| Op::CreateBlock {
    page,
    pos: pos.into(),
    block,
  };
  let go = Op::MoveStrokes {
    from: vec![again_id],
    to: vec![MovedStrokes {
      block: to_id,
      strokes: s.clone(),
      after: None,
    }],
  };
  let ops = vec![
    erase(block, &[&s[0]]),
    Op::DeleteBlock { id: block },
    create("a0", again),
    create("a1", to),
    go,
  ];
  one.apply(ops, 3).unwrap();
  assert_eq!((strokes(one, again_id), strokes(one, to_id)), (vec![], s.clone()));
  one.apply(vec![revive(again_id, &[&s[0]], None)], 4).unwrap();
  assert_eq!((strokes(one, again_id), strokes(one, to_id)), (s, vec![]));
  restart(one);
}

/// What is kept of moved strokes counts for the memory of the page.
#[test]
fn moved_strokes_count_for_the_memory_of_a_page() {
  let s: Vec<_> = (0..1000).map(|i| stroke(i as f32)).collect();
  let (mut all, block) = devices(1, s.clone());
  let store = &mut all[0];
  let page = store.block(block).unwrap().unwrap().page;
  store
    .apply(vec![erase(block, &s.iter().collect::<Vec<_>>())], 3)
    .unwrap();
  let bytes = |store: &Replica| store.page_data(page).unwrap().approx_bytes();
  let before = bytes(store);
  // erased ones stay erased: nothing but the note that they were to move is new
  let go = Op::MoveStrokes {
    from: vec![block],
    to: vec![MovedStrokes {
      block,
      strokes: s,
      after: None,
    }],
  };
  store.apply(vec![go], 4).unwrap();
  let more = bytes(store) - before;
  assert!((16_000..64_000).contains(&more), "{more} bytes for 1000 strokes");
}

struct Rng(u64);

impl Rng {
  fn below(&mut self, n: usize) -> usize {
    self.0 ^= self.0 >> 12;
    self.0 ^= self.0 << 25;
    self.0 ^= self.0 >> 27;
    (self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 33) as usize % n.max(1)
  }

  fn pick<T: Clone>(&mut self, items: &[T]) -> Option<T> {
    (!items.is_empty()).then(|| items[self.below(items.len())].clone())
  }
}

/// The rule by itself: every stroke the block ever had, in order, and whether it is there.
#[derive(Default)]
struct Model {
  order: Vec<(StrokeId, bool)>,
}

impl Model {
  fn at(&self, id: StrokeId) -> Option<usize> {
    self.order.iter().position(|s| s.0 == id)
  }

  fn insert(&mut self, id: StrokeId, after: Patch<StrokeId>) {
    let at = match after {
      None => self.order.len(),
      Some(None) => 0,
      Some(Some(a)) => self.at(a).map_or(self.order.len(), |i| i + 1),
    };
    self.order.insert(at, (id, true));
  }

  fn add(&mut self, strokes: &[Stroke], after: Patch<StrokeId>) {
    let mut last = None;
    for s in strokes {
      match self.at(s.id) {
        Some(i) if self.order[i].1 => continue,
        Some(i) => self.order[i].1 = true,
        None => self.insert(s.id, last.map_or(after, |l| Some(Some(l)))),
      }
      last = Some(s.id);
    }
  }

  fn replace(&mut self, content: &BlockContent) {
    let BlockContent::Ink(ink) = content else { panic!() };
    let old = std::mem::take(&mut self.order);
    let there = |id: &StrokeId| ink.strokes.iter().any(|s| s.id == *id);
    // each one that is missing stays behind the one before it
    let mut last = None;
    let mut behind = Vec::new();
    for (id, _) in old {
      if there(&id) {
        last = Some(id);
      } else {
        behind.push((last, id));
      }
    }
    for place in std::iter::once(None).chain(ink.strokes.iter().map(|s| Some(s.id))) {
      self.order.extend(place.map(|id| (id, true)));
      let gone = behind.iter().filter(|(p, _)| *p == place);
      self.order.extend(gone.map(|(_, id)| (*id, false)));
    }
  }
}

/// The ink blocks of a page.
#[derive(Default)]
struct PageModel {
  blocks: BTreeMap<BlockId, Model>,
  /// Of the deleted ones, or the block that took them over.
  kept: HashMap<BlockId, Result<Vec<StrokeId>, BlockId>>,
  erased: HashSet<StrokeId>,
  /// Erased under the id of a block that was gone.
  missed: HashSet<StrokeId>,
  deleted: HashSet<BlockId>,
  /// The strokes that went from one block to another, or were to.
  moved: HashSet<StrokeId>,
}

impl PageModel {
  /// Of `ids` those that were moved and that `block` has not, though nobody erased them.
  fn moved_away(&self, block: BlockId, ids: impl Iterator<Item = StrokeId>) -> Vec<StrokeId> {
    let Some(m) = self.blocks.get(&block) else {
      return Vec::new();
    };
    let has = |id| m.at(id).is_some_and(|i| m.order[i].1);
    ids
      .filter(|id| self.moved.contains(id) && !has(*id) && (!self.erased.contains(id) || self.missed.contains(id)))
      .collect()
  }

  fn take_elsewhere(&mut self, ids: &[StrokeId], block: BlockId) {
    let others = self.blocks.iter_mut().filter(|(id, _)| **id != block);
    for s in others.flat_map(|(_, m)| &mut m.order) {
      s.1 &= !ids.contains(&s.0);
    }
  }

  fn take_strokes_of(&mut self, block: BlockId, content: &BlockContent) {
    let BlockContent::Ink(ink) = content else { panic!() };
    let mut ids = ids(&ink.strokes);
    // in sight again
    self.erased.retain(|id| !ids.contains(id));
    self.missed.retain(|id| !ids.contains(id));
    ids.retain(|id| self.moved.contains(id));
    self.take_elsewhere(&ids, block);
  }

  /// The block that has the strokes of a deleted one now.
  fn owner(&self, mut block: BlockId) -> BlockId {
    while let Some(Err(to)) = self.kept.get(&block) {
      block = *to;
    }
    block
  }

  fn order_of(&self, block: BlockId) -> Option<Vec<StrokeId>> {
    let order = match self.blocks.get(&block) {
      Some(m) => m.order.iter().map(|s| s.0).collect(),
      None => self.kept.get(&block)?.clone().ok()?,
    };
    (!order.is_empty()).then_some(order)
  }

  fn apply(&mut self, op: &Op) {
    match op {
      Op::CreateBlock { block, .. } if !self.deleted.contains(&block.id) => {
        self.take_strokes_of(block.id, &block.content);
        // another device may have taken them over since
        let kept = self.order_of(self.owner(block.id)).unwrap_or_default();
        self.kept.remove(&block.id);
        let model = self.blocks.entry(block.id).or_insert_with(|| Model {
          order: kept.into_iter().map(|id| (id, false)).collect(),
        });
        model.replace(&block.content);
      }
      Op::UpdateBlock {
        id, content: Some(c), ..
      } if self.blocks.contains_key(id) => {
        self.take_strokes_of(*id, c);
        self.blocks.get_mut(id).into_iter().for_each(|m| m.replace(c));
      }
      Op::DeleteBlock { id } => {
        self.deleted.insert(*id);
        if let Some(m) = self.blocks.remove(id)
          && !m.order.is_empty()
        {
          self.kept.insert(*id, Ok(m.order.iter().map(|s| s.0).collect()));
        }
      }
      Op::TakeStrokeOrder { block, from, .. } => {
        if self.blocks.contains_key(block) || self.kept.contains_key(block) {
          return;
        }
        let owner = self.owner(*from);
        let Some(order) = self.order_of(owner) else { return };
        if self.kept.contains_key(&owner) {
          self.kept.insert(owner, Err(*block));
        }
        self.kept.insert(*block, Ok(order));
      }
      Op::MoveStrokes { from, to } => {
        let mut to = to.clone();
        let named = to.iter().map(|t| &t.block).chain(from);
        if named.into_iter().any(|b| self.blocks.contains_key(b)) {
          self.moved.extend(to.iter().flat_map(|t| &t.strokes).map(|s| s.id));
        }
        to.retain(|t| self.blocks.contains_key(&t.block));
        for t in &mut to {
          t.strokes.retain(|s| !self.erased.contains(&s.id));
        }
        let mut absent: Vec<_> = to.iter().flat_map(|t| ids(&t.strokes)).collect();
        for b in from {
          for s in self.blocks.get_mut(b).into_iter().flat_map(|m| &mut m.order) {
            if s.1 && absent.contains(&s.0) {
              s.1 = false;
              absent.retain(|id| *id != s.0);
            }
          }
        }
        for t in &to {
          let there = &self.blocks[&t.block].order;
          absent.retain(|id| !there.contains(&(*id, true)) || t.strokes.iter().all(|s| s.id != *id));
        }
        for s in self.blocks.values_mut().flat_map(|m| &mut m.order) {
          s.1 &= !absent.contains(&s.0);
        }
        for t in to {
          self.blocks.get_mut(&t.block).unwrap().add(&t.strokes, t.after);
        }
      }
      Op::RemoveStrokes { block, ids } => {
        let away = self.moved_away(*block, ids.iter().copied());
        self.take_elsewhere(&away, *block);
        self.erased.extend(ids);
        if !self.blocks.contains_key(block) {
          self.missed.extend(ids);
        }
        for s in self.blocks.get_mut(block).into_iter().flat_map(|m| &mut m.order) {
          s.1 &= !ids.contains(&s.0);
        }
      }
      Op::AddStrokes {
        block,
        strokes,
        after,
        revive,
      } => {
        let away = self.moved_away(*block, strokes.iter().map(|s| s.id));
        self.take_elsewhere(&away, *block);
        let mut strokes = strokes.clone();
        match revive {
          true => {
            for s in &strokes {
              self.erased.remove(&s.id);
              self.missed.remove(&s.id);
            }
          }
          false => strokes.retain(|s| !self.erased.contains(&s.id)),
        }
        self
          .blocks
          .get_mut(block)
          .into_iter()
          .for_each(|m| m.add(&strokes, *after));
      }
      _ => {}
    }
  }
}

/// All operations of a folder in the common order.
fn model_of(folder: &MemoryStorage) -> PageModel {
  let mut ops = Vec::new();
  for (path, data) in folder.files().iter().filter(|(p, _)| p.starts_with("log/")) {
    let device: Uuid = path.split('/').nth(1).unwrap().parse().unwrap();
    for e in parse_segment(data, 1).ops {
      ops.push(((e.clock, device, e.seq), e.op));
    }
  }
  ops.sort_by_key(|(key, _)| *key);
  let mut model = PageModel::default();
  ops.iter().for_each(|(_, op)| model.apply(op));
  model
}

fn assert_model(store: &Replica, page: PageId, what: &str) {
  let model = model_of(store.storage());
  let data = store.read_page(page).unwrap().unwrap_or_default();
  let mut there: Vec<_> = data.blocks.keys().copied().collect();
  there.sort();
  assert_eq!(there, model.blocks.keys().copied().collect::<Vec<_>>(), "{what}");
  for (id, m) in &model.blocks {
    let expected: Vec<_> = m.order.iter().filter(|s| s.1).map(|s| s.0).collect();
    assert_eq!(ids(&strokes(store, *id)), expected, "{what}");
    let every: Vec<_> = m.order.iter().map(|s| s.0).collect();
    assert_eq!(data.stroke_order(*id).unwrap(), every, "{what}, with the erased ones");
    assert_eq!(data.last_stroke(*id), every.last().copied(), "{what}");
  }
}

fn random_history(seed: u64) {
  let mut rng = Rng((seed + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15));
  // with and without a lookup table
  let first = [3, 20, 60][rng.below(3)];
  let mut known: Vec<Stroke> = (0..first).map(|i| stroke(i as f32)).collect();
  let (mut all, block) = devices(3, known.clone());
  type Erased = (BlockId, Vec<Stroke>, Option<StrokeId>);
  // what each device erased, with the neighbours, as an undo history
  let mut undo: Vec<Vec<Erased>> = vec![Vec::new(); 3];
  let page = all[0].block(block).unwrap().unwrap().page;
  let mut gone = Vec::new();
  for step in 0..90 {
    let i = rng.below(3);
    let what = format!("seed {seed}, step {step}");
    let data = all[i].read_page(page).unwrap().unwrap_or_default();
    let mut blocks: Vec<BlockId> = data.blocks.keys().copied().collect();
    blocks.sort();
    // one that was deleted, if there is none
    let block = rng.pick(&blocks).unwrap_or(block);
    let now = if blocks.is_empty() {
      Vec::new()
    } else {
      strokes(&all[i], block)
    };
    let op = match rng.below(29) {
      0 | 1 => {
        let from = all[(i + 1 + rng.below(2)) % 3].storage().clone();
        copy_files(&from, all[i].storage_mut());
        all[i].refresh().unwrap();
        None
      }
      2 => {
        all[i].write_snapshot().unwrap();
        all[i] = restart(&all[i]);
        all[i].set_page_cache_budget(rng.below(2) * 1_000_000);
        None
      }
      3..=9 if !now.is_empty() => {
        // some next to each other, or anywhere
        let n = 1 + rng.below(4);
        let from = rng.below(now.len());
        let gone: Vec<Stroke> = match rng.below(2) {
          0 => now.iter().skip(from).take(n).cloned().collect(),
          _ => vec![now[from].clone()],
        };
        let anchor = from.checked_sub(1).map(|a| now[a].id);
        let op = erase(block, &gone.iter().collect::<Vec<_>>());
        undo[i].push((block, gone, anchor));
        Some(op)
      }
      10..=14 => undo[i].pop().map(|(block, back, anchor)| Op::AddStrokes {
        block,
        strokes: back,
        after: Some(anchor),
        revive: true,
      }),
      15..=17 => {
        let after = match rng.below(4) {
          0 => None,
          1 => Some(None),
          _ => Some(rng.pick(&known).map(|s| s.id)),
        };
        let mut strokes: Vec<_> = (0..1 + rng.below(3)).map(|_| stroke(step as f32)).collect();
        known.extend(strokes.iter().cloned());
        // and some that are there or were
        for _ in 0..rng.below(3) {
          strokes.insert(rng.below(strokes.len() + 1), rng.pick(&known).unwrap());
        }
        Some(Op::AddStrokes {
          block,
          strokes,
          after,
          revive: rng.below(3) > 0,
        })
      }
      18 => {
        let mut content: Vec<_> = known.iter().filter(|_| rng.below(3) > 0).cloned().collect();
        if rng.below(2) == 0 {
          content.reverse();
        }
        Some(Op::UpdateBlock {
          id: block,
          position: None,
          size: None,
          anchor: None,
          pos: None,
          content: Some(BlockContent::Ink(InkContent { strokes: content })),
        })
      }
      19 if !blocks.is_empty() => {
        gone.push(data.blocks[&block].block.clone());
        Some(Op::DeleteBlock { id: block })
      }
      20 | 21 => rng.pick(&gone).map(|mut old| {
        // the caller writes two operations
        let from = std::mem::replace(&mut old.id, BlockId(Uuid::from_u128(1 + step as u128)));
        let take = Op::TakeStrokeOrder {
          page,
          block: old.id,
          from,
        };
        if let BlockContent::Ink(ink) = &mut old.content {
          ink.strokes.retain(|_| rng.below(4) > 0);
        }
        // now and then the block does not follow, as after a write that failed half way
        if rng.below(8) > 0 {
          all[i].apply(vec![take.clone()], step).unwrap();
          undo[i].iter_mut().filter(|u| u.0 == from).for_each(|u| u.0 = old.id);
          return Op::CreateBlock {
            page,
            pos: "a1".into(),
            block: old,
          };
        }
        take
      }),
      _ if blocks.is_empty() => None,
      23 if blocks.len() < 4 => {
        let mut second = ink_block(Vec::new());
        second.id = BlockId(Uuid::from_u128(1000 + step as u128));
        let pos = "a2".into();
        Some(Op::CreateBlock {
          page,
          pos,
          block: second,
        })
      }
      24..=28 => {
        // from where they are or were, now and then to a block that is gone
        let mut strokes: Vec<_> = now.iter().skip(rng.below(now.len())).take(3).cloned().collect();
        strokes.extend((0..rng.below(2)).map(|_| rng.pick(&known).unwrap()));
        let gone: Vec<_> = gone.iter().map(|b| b.id).collect();
        let others = if rng.below(6) == 0 { &gone } else { &blocks };
        let after = (rng.below(2) == 0).then(|| rng.pick(&known).map(|s| s.id));
        let mut from = vec![block];
        for _ in 0..rng.below(3) {
          from.extend(rng.pick(&blocks));
          let last = from.last().and_then(|b| all[i].block(*b).unwrap());
          if let Some(BlockContent::Ink(ink)) = last.map(|b| b.block.content) {
            strokes.extend(rng.pick(&ink.strokes));
          }
        }
        // each stroke once
        let mut seen = HashSet::new();
        strokes.retain(|s| seen.insert(s.id));
        // sometimes into two blocks, of which one may be named twice
        let rest = strokes.split_off(rng.below(2 * strokes.len()).min(strokes.len()));
        let (one, two) = (rng.pick(others), rng.pick(&blocks));
        one.zip(two).map(|(one, two)| Op::MoveStrokes {
          from,
          to: vec![
            MovedStrokes {
              block: one,
              strokes,
              after,
            },
            MovedStrokes {
              block: two,
              strokes: rest,
              after: None,
            },
          ],
        })
      }
      _ => {
        let old = all[i].block(block).unwrap().unwrap();
        let mut again = old.block;
        if let BlockContent::Ink(ink) = &mut again.content {
          ink.strokes.truncate(rng.below(2) * 10);
        }
        Some(Op::CreateBlock {
          page: old.page,
          pos: old.pos,
          block: again,
        })
      }
    };
    if let Some(op) = op {
      all[i].apply(vec![op], step).unwrap();
    }
    assert_model(&all[i], page, &what);
  }
  let mut folder = all[0].storage().clone();
  all.iter().for_each(|s| copy_files(s.storage(), &mut folder));
  for store in &mut all {
    copy_files(&folder, store.storage_mut());
    store.refresh().unwrap();
    store.write_snapshot().unwrap();
    assert_model(store, page, &format!("seed {seed}, end"));
    assert_model(&restart(store), page, &format!("seed {seed}, restarted"));
  }
}

/// `OXNOTE_STROKE_ORDER=5000` runs that many.
#[test]
fn random_histories_keep_every_stroke_in_its_place() {
  let rounds = std::env::var("OXNOTE_STROKE_ORDER").map_or(120, |n| n.parse().unwrap());
  std::thread::scope(|s| {
    for t in 0..6 {
      s.spawn(move || (t..rounds).step_by(6).for_each(random_history));
    }
  });
}
