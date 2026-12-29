//! Three replicas edit at random, exchange files in random order and in partial states (torn tails, segments not
//! there yet); once everything arrived, all of them and a fresh reader materialize the same notebook.

mod common;

use common::*;
use oxnote_core::{BlockId, Color, PageId, Point, SectionGroupId, SectionId, Size};
use oxnote_store::{Envelope, MemoryStorage, More, Op, Store, key_between, parse_segment};
use uuid::Uuid;

struct Rng(u64);

impl Rng {
  fn next(&mut self) -> u64 {
    // xorshift64*
    self.0 ^= self.0 >> 12;
    self.0 ^= self.0 << 25;
    self.0 ^= self.0 >> 27;
    self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
  }

  fn below(&mut self, n: usize) -> usize {
    (self.next() % n.max(1) as u64) as usize
  }

  fn chance(&mut self, percent: u64) -> bool {
    self.next() % 100 < percent
  }

  fn pick<T: Copy>(&mut self, items: &[T]) -> Option<T> {
    (!items.is_empty()).then(|| items[self.below(items.len())])
  }

  fn uuid(&mut self) -> Uuid {
    Uuid::from_u64_pair(self.next(), self.next())
  }
}

fn sorted<T: Ord + Copy>(it: impl Iterator<Item = T>) -> Vec<T> {
  let mut v: Vec<T> = it.collect();
  v.sort();
  v
}

fn random_pos(rng: &mut Rng, store: &Store<MemoryStorage>) -> String {
  let st = store.meta();
  let blocks = store.blocks().unwrap();
  let mut keys: Vec<&str> = st
    .entries
    .values()
    .map(|e| e.pos.as_str())
    .chain(st.pages.values().map(|p| p.pos.as_str()))
    .chain(blocks.iter().map(|b| b.pos.as_str()))
    .collect();
  keys.sort();
  keys.dedup();
  let i = rng.below(keys.len() + 1);
  let a = i.checked_sub(1).map(|j| keys[j]);
  key_between(a, keys.get(i).copied()).unwrap()
}

/// `made`: the blocks that any device made.
fn random_op(rng: &mut Rng, store: &Store<MemoryStorage>, made: &mut Vec<BlockId>) -> Op {
  let st = store.meta();
  let entries = sorted(st.entries.keys().copied());
  let groups = sorted(
    st.entries
      .iter()
      .filter(|(_, e)| e.kind == oxnote_store::state::EntryKind::Group)
      .map(|(id, _)| *id),
  );
  let sections = sorted(
    st.entries
      .iter()
      .filter(|(_, e)| e.kind == oxnote_store::state::EntryKind::Section)
      .map(|(id, _)| SectionId(*id)),
  );
  let pages = sorted(st.pages.keys().copied());
  let blocks = sorted(store.blocks().unwrap().into_iter().map(|b| b.block.id));
  let pos = random_pos(rng, store);
  let n = rng.next();
  let name = format!("n{}", n % 1000);
  let parent = if rng.chance(50) {
    rng.pick(&groups).map(SectionGroupId)
  } else {
    None
  };
  match rng.below(17) {
    0 => Op::SetNotebook {
      name: Some(name),
      color: rng.chance(50).then(|| Some(Color::rgb(n as u8, 0, 0))),
    },
    1 => Op::CreateGroup {
      id: SectionGroupId(rng.uuid()),
      parent,
      pos,
      name,
    },
    2 | 3 => Op::CreateSection {
      id: SectionId(rng.uuid()),
      parent,
      pos,
      name,
      color: None,
    },
    4 => match rng.pick(&entries) {
      Some(id) => Op::UpdateEntry {
        id,
        name: rng.chance(50).then_some(name),
        color: rng
          .chance(30)
          .then(|| rng.chance(50).then(|| Color::rgb(0, n as u8, 0))),
        parent: rng.chance(50).then_some(parent),
        pos: rng.chance(50).then_some(pos),
      },
      None => Op::SetNotebook {
        name: None,
        color: Some(None),
      },
    },
    5 if rng.chance(30) => match rng.pick(&entries) {
      Some(id) => Op::DeleteEntry { id },
      None => Op::SetNotebook {
        name: None,
        color: None,
      },
    },
    6 | 7 => match rng.pick(&sections) {
      Some(section) => create_page(PageId(rng.uuid()), section, &pos, &name),
      None => create_section(SectionId(rng.uuid()), &pos, &name),
    },
    8 => match rng.pick(&pages) {
      Some(id) => Op::UpdatePage {
        id,
        title: rng.chance(60).then_some(name),
        level: rng.chance(20).then_some((n % 3) as u8),
        section: if rng.chance(30) { rng.pick(&sections) } else { None },
        pos: rng.chance(30).then_some(pos),
        modified_ms: Some(n as i64 % 10_000),
      },
      None => Op::SetNotebook {
        name: None,
        color: None,
      },
    },
    9 if rng.chance(30) => match rng.pick(&pages) {
      Some(id) => Op::DeletePage { id },
      None => Op::SetNotebook {
        name: None,
        color: None,
      },
    },
    10 | 11 => match rng.pick(&pages) {
      Some(page) => {
        let mut block = if rng.chance(50) {
          oxnote_core::Block::new(Point::new(n as f32 % 500.0, 1.5), text(&name))
        } else {
          ink_block((0..rng.below(4)).map(|i| stroke(i as f32)).collect())
        };
        block.id = BlockId(rng.uuid());
        made.push(block.id);
        Op::CreateBlock { page, pos, block }
      }
      None => Op::SetNotebook {
        name: None,
        color: None,
      },
    },
    12 => match rng.pick(&blocks) {
      Some(id) => Op::UpdateBlock {
        id,
        position: rng.chance(50).then(|| Point::new((n % 97) as f32, 0.25)),
        size: rng.chance(30).then(|| rng.chance(50).then(|| Size::new(10.0, 20.0))),
        anchor: None,
        pos: rng.chance(30).then_some(pos),
        content: rng.chance(30).then(|| text(&name)),
      },
      None => Op::SetNotebook {
        name: None,
        color: None,
      },
    },
    13 if rng.chance(30) => match rng.pick(&blocks) {
      Some(id) => Op::DeleteBlock { id },
      None => Op::SetNotebook {
        name: None,
        color: None,
      },
    },
    14 => match rng.pick(&blocks) {
      Some(block) => Op::AddStrokes {
        block,
        strokes: (0..1 + rng.below(3)).map(|i| stroke(i as f32)).collect(),
        after: if rng.chance(30) { Some(None) } else { None },
        revive: rng.chance(50),
      },
      None => Op::SetNotebook {
        name: None,
        color: None,
      },
    },
    15 => match rng.pick(&blocks) {
      Some(block) => {
        let ids: Vec<_> = match &store.block(block).unwrap().unwrap().block.content {
          oxnote_core::BlockContent::Ink(ink) => ink.strokes.iter().map(|s| s.id).take(1).collect(),
          _ => Vec::new(),
        };
        Op::RemoveStrokes { block, ids }
      }
      None => Op::SetNotebook {
        name: None,
        color: None,
      },
    },
    16 => {
      made.sort();
      let gone: Vec<_> = made.iter().copied().filter(|id| st.deleted.contains(&id.0)).collect();
      match rng.pick(&gone) {
        Some(id) if rng.chance(50) => Op::RestoreBlock { id },
        Some(id) => Op::UpdateBlock {
          id,
          position: Some(Point::new(1.0, (n % 97) as f32)),
          size: None,
          anchor: None,
          pos: None,
          content: rng.chance(50).then(|| text(&name)),
        },
        None => Op::SetNotebook {
          name: None,
          color: None,
        },
      }
    }
    _ => Op::SetNotebook {
      name: Some(name),
      color: None,
    },
  }
}

/// Copy a random part of what `from` has: some files not at all, some only up to a random byte (torn tail).
fn partial_copy(rng: &mut Rng, from: &MemoryStorage, to: &mut MemoryStorage) {
  for (path, data) in from.files() {
    if !path.starts_with("log/") || path.ends_with(".tmp") || rng.chance(25) {
      continue;
    }
    let have = to.files().get(path).map_or(0, Vec::len);
    if have >= data.len() {
      continue;
    }
    let len = if rng.chance(50) {
      data.len()
    } else {
      have + rng.below(data.len() - have + 1)
    };
    to.put(path, data[..len].to_vec());
  }
}

/// The same history with a line for each operation of a step.
fn one_by_one(storage: &MemoryStorage) -> Store<MemoryStorage> {
  let mut logs = std::collections::BTreeMap::<&str, (u64, Vec<u8>)>::new();
  let mut out = MemoryStorage::new();
  let mut steps = 0;
  for (path, data) in storage.files() {
    let Some((dir, _)) = path.strip_prefix("log/").and_then(|p| p.split_once('/')) else {
      out.put(path, data.clone());
      continue;
    };
    let (seq, log) = logs.entry(dir).or_default();
    for mut line in parse_segment(data, 1).ops {
      let more = std::mem::take(&mut line.more);
      steps += usize::from(!more.is_empty());
      (line.seen, line.missing) = Default::default();
      let mut put = |line: &Envelope| {
        *seq += 1;
        let line = Envelope {
          seq: *seq,
          ..line.clone()
        };
        log.extend(serde_json::to_vec(&line).unwrap());
        log.push(b'\n');
      };
      put(&line);
      for More { text, turn, op } in more {
        (line.text, line.turn, line.op) = (text, turn, op);
        put(&line);
      }
    }
  }
  assert!(steps > 0);
  for (dir, (_, log)) in logs {
    out.put(&format!("log/{dir}/00000000.jsonl"), log);
  }
  Store::open(out, device(99)).unwrap()
}

fn run(seed: u64, steps: usize) -> u64 {
  let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
  let mut replicas: Vec<_> = (1..=3).map(|d| replica(device(d))).collect();
  for r in &mut replicas {
    r.set_segment_limit(1500);
  }
  let mut made = Vec::new();
  for step in 0..steps {
    let i = rng.below(3);
    if rng.chance(70) {
      let ops: Vec<Op> = (0..1 + rng.below(4))
        .map(|_| random_op(&mut rng, &replicas[i], &mut made))
        .collect();
      match rng.chance(50) {
        true => common::step(&mut replicas[i], ops, step as i64),
        false => replicas[i].apply(ops, step as i64),
      }
      .unwrap();
    } else {
      let j = (i + 1 + rng.below(2)) % 3;
      let from = replicas[j].storage().clone();
      partial_copy(&mut rng, &from, replicas[i].storage_mut());
      replicas[i].refresh().unwrap();
    }
    if rng.chance(3) {
      // restart a device, sometimes from its snapshot
      if rng.chance(50) {
        replicas[i].write_snapshot().unwrap();
      }
      replicas[i] = restart(&replicas[i]);
      replicas[i].set_segment_limit(1500);
    }
  }
  // full exchange, in a random order
  for _ in 0..2 {
    for _ in 0..6 {
      let i = rng.below(3);
      let j = (i + 1 + rng.below(2)) % 3;
      let from = replicas[j].storage().clone();
      copy_files(&from, replicas[i].storage_mut());
    }
    for i in 0..3 {
      for j in 0..3 {
        if i != j {
          let from = replicas[j].storage().clone();
          copy_files(&from, replicas[i].storage_mut());
        }
      }
    }
  }
  for r in &mut replicas {
    r.refresh().unwrap();
    assert!(r.warnings().is_empty(), "seed {seed}: {:?}", r.warnings());
  }
  let expected = replicas[0].notebook();
  for (i, r) in replicas.iter().enumerate() {
    assert!(r.notebook() == expected, "seed {seed}: replica {i} diverged");
    assert_eq!(r.op_count(), replicas[0].op_count(), "seed {seed}");
  }
  assert!(
    one_by_one(replicas[0].storage()).notebook() == expected,
    "seed {seed}: steps differ from their operations"
  );
  let fresh = Store::open(replicas[1].storage().clone(), device(99)).unwrap();
  assert!(fresh.notebook() == expected, "seed {seed}: fresh reader diverged");
  replicas[2].write_snapshot().unwrap();
  let from_snapshot = restart(&replicas[2]);
  assert!(from_snapshot.notebook() == expected, "seed {seed}: snapshot diverged");
  // equal op sets give equal conflicts on every device, however they came
  let conflicts = |store: &Store<MemoryStorage>| {
    let status = store.sync_status();
    (status.conflicts, status.conflict_count)
  };
  let expected = conflicts(&fresh);
  for (i, r) in replicas.iter().enumerate() {
    assert_eq!(conflicts(r), expected, "seed {seed}: replica {i} reports others");
    let again = Store::open(r.storage().clone(), r.device()).unwrap();
    assert_eq!(
      conflicts(&again),
      expected,
      "seed {seed}: replica {i} opened again reports others"
    );
  }
  assert_eq!(conflicts(&from_snapshot), expected, "seed {seed}: snapshot");
  expected.1
}

#[test]
fn replicas_converge() {
  let conflicts: u64 = (0..40).map(|seed| run(seed, 300)).sum();
  assert!(conflicts > 0);
}
