//! Strokes of an ink layer keep their order, whoever erases, draws, undoes or makes the layer again (M12-6).

use oxnote_core::*;
use oxnote_editor::{Editor, Item};
use oxnote_store::{MemoryStorage, Op, Store, into_ops};
use std::collections::HashSet;
use uuid::Uuid;

type Ed = Editor<MemoryStorage>;

const FIRST: u128 = 1000;

fn stroke(i: usize) -> Stroke {
  let x = (i % 100) as f32;
  Stroke {
    id: StrokeId(Uuid::from_u128(FIRST + i as u128)),
    tool: InkTool::Pen,
    color: Color::BLACK,
    width: 1.5,
    fit_to_curve: false,
    points: vec![InkPoint::new(x, 1.0), InkPoint::new(x + 9.0, 4.0)].into(),
  }
}

fn copy_logs(from: &Ed, to: &mut Ed) {
  let files = from.store().unwrap().storage().clone();
  let to = to.store_mut().unwrap().storage_mut();
  for (path, data) in files.files().iter().filter(|(p, _)| !p.ends_with(".tmp")) {
    if to.files().get(path).is_none_or(|old| old.len() < data.len()) {
      to.put(path, data.clone());
    }
  }
}

fn sync(from: &Ed, to: &mut Ed) {
  copy_logs(from, to);
  to.refresh().unwrap();
}

fn layers(ed: &Ed) -> Vec<(BlockId, Vec<usize>)> {
  let number = |s: &Stroke| (s.id.0.as_u128() - FIRST) as usize;
  let blocks = ed.page().unwrap().blocks;
  let ink = blocks.iter().filter_map(|b| match &b.content {
    BlockContent::Ink(ink) => Some((b.id, ink.strokes.iter().map(number).collect())),
    _ => None,
  });
  ink.collect()
}

/// The strokes of the only layer.
fn order(ed: &Ed) -> Vec<usize> {
  layers(ed).pop().map(|l| l.1).unwrap_or_default()
}

fn erase(ed: &mut Ed, strokes: &[usize]) {
  let layer = layers(ed)[0].0;
  let items = strokes.iter().map(|i| Item::Stroke(layer, stroke(*i).id));
  ed.select(items.collect());
  ed.delete_selection().unwrap();
}

fn delete_layer(ed: &mut Ed) {
  ed.select(vec![Item::Block(layers(ed)[0].0)]);
  ed.delete_selection().unwrap();
}

/// Two devices with a page of one layer that the first one drew.
fn two(strokes: usize) -> [Ed; 2] {
  let page = Page::new("");
  let id = page.id;
  let mut nb = Notebook::new("n");
  nb.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "S".into(),
    color: None,
    pages: vec![page],
  }));
  let mut store = Store::create(MemoryStorage::new(), nb.id, Uuid::from_u128(1)).unwrap();
  store.apply(into_ops(nb), 0).unwrap();
  let mut a = Editor::new(store);
  a.open_page(id).unwrap();
  (0..strokes).for_each(|i| a.add_stroke(stroke(i)).unwrap());
  let b = Store::open(a.store().unwrap().storage().clone(), Uuid::from_u128(2)).unwrap();
  let mut b = Editor::new(b);
  b.open_page(id).unwrap();
  [a, b]
}

#[test]
fn a_new_stroke_stays_above_the_ones_erased_when_it_was_drawn() {
  // `other_first`: whether the second erase sorts before the new stroke
  for other_first in [true, false] {
    let [mut a, mut b] = two(2);
    erase(&mut b, &[1]);
    sync(&b, &mut a);
    let nothing = Op::SetNotebook {
      name: None,
      color: None,
    };
    let ahead = if other_first { &mut a } else { &mut b };
    ahead.store_mut().unwrap().apply(vec![nothing; 5], 1).unwrap();
    a.add_stroke(stroke(9)).unwrap();
    erase(&mut b, &[0]);
    sync(&a, &mut b);
    assert_eq!(order(&b), [9]);
    b.undo().unwrap();
    b.undo().unwrap();
    assert_eq!(order(&b), [0, 1, 9], "other first: {other_first}");
    sync(&b, &mut a);
    assert_eq!(order(&a), [0, 1, 9]);
  }
}

#[test]
fn a_layer_made_again_takes_back_its_strokes_in_any_order() {
  let [mut a, _] = two(5);
  erase(&mut a, &[2]);
  erase(&mut a, &[3]);
  delete_layer(&mut a);
  a.undo().unwrap();
  assert_eq!(order(&a), [0, 1, 4]);
  a.undo().unwrap();
  assert_eq!(order(&a), [0, 1, 3, 4]);
  a.undo().unwrap();
  assert_eq!(order(&a), [0, 1, 2, 3, 4]);
}

#[test]
fn another_device_erases_in_a_layer_made_again() {
  let [mut a, mut b] = two(5);
  erase(&mut a, &[2]);
  erase(&mut a, &[3]);
  delete_layer(&mut a);
  a.undo().unwrap();
  a.undo().unwrap();
  sync(&a, &mut b);
  erase(&mut b, &[3]);
  sync(&b, &mut a);
  a.undo().unwrap();
  assert_eq!(order(&a), [0, 1, 2, 4]);
  sync(&a, &mut b);
  b.undo().unwrap();
  assert_eq!(order(&b), [0, 1, 2, 3, 4]);
}

#[test]
fn a_neighbour_is_back_before_the_layer_goes() {
  for layer in [true, false] {
    let [mut a, mut b] = two(4);
    erase(&mut b, &[1]);
    sync(&b, &mut a);
    erase(&mut a, &[2]); // follows 0
    b.undo().unwrap();
    sync(&b, &mut a);
    assert_eq!(order(&a), [0, 1, 3]);
    if layer {
      delete_layer(&mut a);
      a.undo().unwrap();
    }
    a.undo().unwrap();
    assert_eq!(order(&a), [0, 1, 2, 3], "layer: {layer}");
  }
}

/// Undoing erases all over a page at once is one operation, not one for each stroke, which would move all behind it.
#[test]
fn erases_all_over_a_layer_come_back_in_one_operation() {
  let [mut a, mut b] = two(400);
  for i in (0..400).step_by(2).rev() {
    erase(&mut a, &[i]);
  }
  sync(&a, &mut b);
  erase(&mut b, &[101, 201, 301]);
  sync(&b, &mut a);
  let ops = |ed: &Ed| ed.store().unwrap().op_count();
  let before = ops(&a);
  a.undo_many(200).unwrap();
  assert_eq!(ops(&a) - before, 1);
  let expected: Vec<usize> = (0..400).filter(|i| ![101, 201, 301].contains(i)).collect();
  assert_eq!(order(&a), expected);
}

struct Rng(u64);

impl Rng {
  fn below(&mut self, n: usize) -> usize {
    self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = self.0;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    ((z ^ (z >> 31)) >> 1) as usize % n.max(1)
  }
}

/// Two strokes seen in one order in a layer are never seen in the other one, and the editors show what a fresh replay
/// shows.
fn random_history(seed: u64) {
  let mut rng = Rng(seed * 31 + 5);
  let first = [3, 8, 45][rng.below(3)];
  let mut eds = two(first);
  let page = eds[0].page().unwrap().id;
  let mut seen: HashSet<(usize, usize)> = HashSet::new();
  let mut trace = Vec::new();
  for step in 0..70 {
    let i = usize::from(rng.below(3) == 0);
    let now = layers(&eds[i]);
    let burst = |rng: &mut Rng| (1 + rng.below(12), rng.below(2) == 0);
    let what = match rng.below(12) {
      0 | 1 => {
        let [a, b] = &mut eds;
        if i == 0 {
          sync(b, a)
        } else {
          sync(a, b)
        }
        "sync"
      }
      2 | 3 => {
        eds[i].add_stroke(stroke(first + step)).unwrap();
        "draw"
      }
      4..=6 => {
        let all = now
          .iter()
          .flat_map(|(b, s)| s.iter().map(|s| Item::Stroke(*b, stroke(*s).id)));
        let all: Vec<Item> = all.collect();
        let (at, n) = (rng.below(all.len()), 1 + rng.below(4));
        eds[i].select(match rng.below(9) {
          0 => all,
          _ => all.into_iter().skip(at).take(n).collect(),
        });
        eds[i].delete_selection().unwrap();
        "erase"
      }
      7 if !now.is_empty() => {
        eds[i].select(vec![Item::Block(now[rng.below(now.len())].0)]);
        eds[i].delete_selection().unwrap();
        "delete layer"
      }
      8 | 9 => {
        let (n, at_once) = burst(&mut rng);
        if at_once {
          eds[i].undo_many(n).unwrap();
        } else {
          for _ in 0..n {
            eds[i].undo().unwrap();
          }
        }
        "undo"
      }
      _ => {
        let (n, at_once) = burst(&mut rng);
        if at_once {
          eds[i].redo_many(n).unwrap();
        } else {
          for _ in 0..n {
            eds[i].redo().unwrap();
          }
        }
        "redo"
      }
    };
    let now = layers(&eds[i]);
    trace.push(format!(
      "{step} device {i} {what} {:?}",
      now.iter().map(|l| &l.1).collect::<Vec<_>>()
    ));
    let what = || format!("seed {seed}\n{}", trace.join("\n"));
    let fresh = Store::open(eds[i].store().unwrap().storage().clone(), Uuid::from_u128(9)).unwrap();
    let mut fresh = Editor::new(fresh);
    fresh.open_page(page).unwrap();
    assert_eq!(now, layers(&fresh), "replay, {}", what());
    for (_, strokes) in &now {
      for (n, a) in strokes.iter().enumerate() {
        for b in &strokes[n + 1..] {
          assert!(!seen.contains(&(*b, *a)), "{a} and {b} changed places, {}", what());
          seen.insert((*a, *b));
        }
      }
    }
  }
}

/// `OXNOTE_LAYER_ORDER=3000` runs that many. Seeds 7065 and 19286 fail: both devices delete a layer in which one drew
/// after the other had deleted it (a known limit, see "conflict rules" in the store design).
#[test]
fn two_editors_never_see_strokes_change_places() {
  let rounds = std::env::var("OXNOTE_LAYER_ORDER").map_or(200, |n| n.parse().unwrap());
  std::thread::scope(|s| {
    for t in 0..6 {
      s.spawn(move || (t..rounds).step_by(6).for_each(random_history));
    }
  });
}
