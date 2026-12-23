//! Random edits of one text on several devices at the same time (M12-7): nothing typed may get lost, and all devices
//! have to show the same, whatever way the updates took. `OXNOTE_MERGE_ROUNDS` sets how many histories each test does.

mod common;

use std::collections::{HashMap, HashSet};

use common::*;
use oxnote_core::{
  Alignment, Block, BlockContent, BlockId, ListKind, ListMarker, NodeId, PageId, Paragraph, Point, SectionId, Tag,
  TextContent, TextItem, TextRun,
};
use oxnote_store::text::TextDocs;
use oxnote_store::{MemoryStorage, Op, Store};
use uuid::Uuid;

struct Rng(u64);

impl Rng {
  fn next(&mut self) -> u64 {
    self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = self.0;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
  }

  fn below(&mut self, n: usize) -> usize {
    (self.next() % n as u64) as usize
  }

  fn one_in(&mut self, n: usize) -> bool {
    self.below(n) == 0
  }

  fn id(&mut self) -> NodeId {
    NodeId(Uuid::from_u64_pair(self.next(), self.next()))
  }
}

fn rounds(default: u64) -> u64 {
  let given = std::env::var("OXNOTE_MERGE_ROUNDS").ok().and_then(|n| n.parse().ok());
  given.unwrap_or(default)
}

fn on_threads<T: Send>(rounds: u64, f: impl Fn(u64) -> T + Sync) -> Vec<T> {
  std::thread::scope(|s| {
    let f = &f;
    let threads: Vec<_> = (0..4)
      .map(|t| s.spawn(move || (t..rounds).step_by(4).map(f).collect::<Vec<_>>()))
      .collect();
    threads.into_iter().flat_map(|t| t.join().unwrap()).collect()
  })
}

/// A start of a paragraph, without its text, or a character, bold and italic or not. No character comes twice.
#[derive(Clone, Debug, PartialEq)]
enum Tok {
  P(Paragraph),
  C(char, bool, bool),
}
use Tok::{C, P};

fn to_text(toks: &[Tok]) -> TextContent {
  let mut items: Vec<Paragraph> = Vec::new();
  for t in toks {
    match t {
      P(p) => items.push(p.clone()),
      C(c, bold, italic) => {
        let runs = &mut items.last_mut().unwrap().runs;
        match runs.last_mut() {
          Some(r) if (r.style.bold, r.style.italic) == (*bold, *italic) => r.text.push(*c),
          _ => {
            let mut r = TextRun::plain(*c);
            (r.style.bold, r.style.italic) = (*bold, *italic);
            runs.push(r);
          }
        }
      }
    }
  }
  TextContent {
    items: items.into_iter().map(TextItem::Paragraph).collect(),
  }
}

fn flat(text: &TextContent) -> Vec<Tok> {
  let mut out = Vec::new();
  for item in &text.items {
    let TextItem::Paragraph(p) = item else {
      panic!("{item:?}")
    };
    out.push(P(Paragraph {
      runs: Vec::new(),
      ..p.clone()
    }));
    for r in &p.runs {
      out.extend(r.text.chars().map(|c| C(c, r.style.bold, r.style.italic)));
    }
  }
  out
}

#[derive(Clone, Copy)]
enum Edit {
  Type,
  Delete,
  Style,
  Split,
  New,
  Remove,
  Field,
  Move,
}

const EDITS: [Edit; 12] = [
  Edit::Type,
  Edit::Type,
  Edit::Type,
  Edit::Delete,
  Edit::Delete,
  Edit::Style,
  Edit::Style,
  Edit::Split,
  Edit::New,
  Edit::Remove,
  Edit::Field,
  Edit::Field,
];
const EDITS_AND_MOVES: [Edit; 13] = {
  let mut all = [Edit::Move; 13];
  let mut i = 0;
  while i < EDITS.len() {
    all[i] = EDITS[i];
    i += 1;
  }
  all
};

struct Typist {
  r: Rng,
  next: u32,
  edits: &'static [Edit],
  /// All edits are near this place.
  focus: usize,
}

impl Typist {
  fn new(seed: u64, edits: &'static [Edit]) -> Self {
    Self {
      r: Rng(seed),
      next: 0x4e00,
      edits,
      focus: 1,
    }
  }

  fn typed(&mut self) -> char {
    self.next += 1;
    char::from_u32(self.next).unwrap()
  }

  fn start(&mut self) -> Vec<Tok> {
    let mut out = Vec::new();
    for _ in 0..3 {
      out.push(P(Paragraph {
        id: self.r.id(),
        level: self.r.below(2) as u8,
        ..Default::default()
      }));
      for _ in 0..1 + self.r.below(3) {
        let (bold, italic) = (self.r.one_in(3), self.r.one_in(4));
        for _ in 0..1 + self.r.below(4) {
          out.push(C(self.typed(), bold, italic));
        }
      }
    }
    self.focus = 1 + self.r.below(out.len());
    out
  }

  /// As the editor does it: the first of two joined paragraphs stays, a split leaves the first half as it was.
  fn edit(&mut self, d: &mut Vec<Tok>) {
    let n = d.len();
    let at = (self.focus + self.r.below(5)).saturating_sub(2).clamp(1, n);
    let end = (at + 1 + self.r.below(4)).min(n);
    let is_start = |t: &Tok| matches!(t, P(_));
    let from = d[..at].iter().rposition(is_start).unwrap();
    let to = d[at..].iter().position(is_start).map_or(n, |i| at + i);
    let here = move |d: &mut Vec<Tok>, f: &mut dyn FnMut(&mut Paragraph)| {
      if let P(p) = &mut d[from] {
        f(p);
      }
    };
    match self.edits[self.r.below(self.edits.len())] {
      Edit::Type => {
        let style = [Some(&d[at - 1]), d.get(at)]
          .into_iter()
          .flatten()
          .find_map(|t| match t {
            C(_, bold, italic) => Some((*bold, *italic)),
            P(_) => None,
          });
        let (bold, italic) = style.unwrap_or_default();
        for i in 0..1 + self.r.below(3) {
          d.insert(at + i, C(self.typed(), bold, italic));
        }
      }
      Edit::Delete => drop(d.drain(at..end)),
      Edit::Style => {
        let is_bold = self.r.one_in(2);
        let on = |t: &Tok| matches!(t, C(_, bold, italic) if !if is_bold { *bold } else { *italic });
        let on = d[at..end].iter().any(on);
        for t in &mut d[at..end] {
          if let C(_, bold, italic) = t {
            *if is_bold { bold } else { italic } = on;
          }
        }
      }
      Edit::Split => {
        let mut new = Paragraph {
          id: self.r.id(),
          ..Default::default()
        };
        here(d, &mut |p| new.level = p.level);
        d.insert(at, P(new));
      }
      Edit::New => {
        let mut new = vec![P(Paragraph {
          id: self.r.id(),
          ..Default::default()
        })];
        new.extend((0..1 + self.r.below(3)).map(|_| C(self.typed(), false, false)));
        d.splice(to..to, new);
      }
      Edit::Remove => {
        if to - from < n {
          d.drain(from..to);
        }
      }
      Edit::Field => {
        let r = &mut self.r;
        here(d, &mut |p| match r.below(4) {
          0 => p.level = (p.level + 1 + r.below(2) as u8) % 4,
          1 => p.list = LISTS[r.below(3)].clone(),
          2 => p.alignment = [Alignment::Left, Alignment::Center, Alignment::Right][r.below(3)],
          _ => {
            let tag = |label: &str, checked| Tag {
              label: label.into(),
              checked,
            };
            let all = [tag("todo", Some(false)), tag("star", None), tag("todo", Some(true))];
            p.tags = all.into_iter().filter(|_| r.one_in(2)).collect();
          }
        });
      }
      Edit::Move => {
        let moved: Vec<_> = d.drain(from..to).collect();
        let places: Vec<_> = (0..=d.len()).filter(|i| d.get(*i).is_none_or(is_start)).collect();
        let to = places[self.r.below(places.len())];
        d.splice(to..to, moved);
      }
    }
  }
}

const LISTS: [Option<ListMarker>; 3] = [
  None,
  Some(ListMarker {
    kind: ListKind::Bullet,
    format: None,
    start: None,
  }),
  Some(ListMarker {
    kind: ListKind::Ordered,
    format: None,
    start: Some(3),
  }),
];

/// By character: its style and its place in the text.
fn chars(toks: &[Tok]) -> HashMap<char, ([bool; 2], usize)> {
  let all = toks.iter().enumerate().filter_map(|(i, t)| match t {
    C(c, bold, italic) => Some((*c, ([*bold, *italic], i))),
    P(_) => None,
  });
  all.collect()
}

fn paragraphs(toks: &[Tok]) -> HashMap<NodeId, &Paragraph> {
  let all = toks.iter().filter_map(|t| match t {
    P(p) => Some((p.id, p)),
    C(..) => None,
  });
  all.collect()
}

/// Whether `id` is shown for a paragraph with the id of one of `known`, of which there are several.
fn is_repeat<'a>(id: NodeId, mut known: impl Iterator<Item = &'a NodeId>) -> bool {
  let repeat = |k: &NodeId, n: u32| NodeId::derived(k.0, &n.to_le_bytes()) == id;
  known.any(|k| *k == id || (1..8).any(|n| repeat(k, n)))
}

/// What an edit on one side, or none, makes of a value. `mid` is what the devices had in between: one that changes a
/// value and changes it back edited it too.
fn is_merged<T: PartialEq>(base: &T, a: &T, b: &T, mid: [&T; 2], got: &T) -> bool {
  if a == base && mid[0] == base {
    got == b
  } else if b == base && mid[1] == base {
    got == a
  } else {
    got == a || got == b
  }
}

/// What two devices, `a` and `b`, did to a text at the same time, and what came of it.
struct Merge<'a> {
  base: &'a [Tok],
  a: &'a [Tok],
  b: &'a [Tok],
  /// What each of them had after its first edit.
  mid: [&'a [Tok]; 2],
  got: &'a [Tok],
}

#[derive(Debug, Default)]
struct Styles {
  /// Characters with a style that nobody gave them.
  wrong: usize,
  /// Of these, those typed neither beside text that the other device deleted nor beside text that it restyled.
  unexplained: usize,
}

impl Merge<'_> {
  /// Characters that `got` has more than once. None may be missing that nobody deleted.
  fn doubled(&self) -> usize {
    let [base, a, b, got] = [self.base, self.a, self.b, self.got].map(chars);
    for c in base.keys().chain(a.keys()).chain(b.keys()) {
      let stays = !base.contains_key(c) || a.contains_key(c) && b.contains_key(c);
      assert!(!stays || got.contains_key(c), "{c:?} is lost");
    }
    self.got.iter().filter(|t| matches!(t, C(..))).count() - got.len()
  }

  fn styles(&self) -> Styles {
    let [base, a, b, got] = [self.base, self.a, self.b, self.got].map(chars);
    let mut out = Styles::default();
    for (c, (style, _)) in &got {
      let wrong = match (base.get(c), a.get(c), b.get(c)) {
        (Some(x), Some(y), Some(z)) => (0..2).any(|i| {
          let (y, z) = (&y.0[i], &z.0[i]);
          !is_merged(&x.0[i], y, z, [y, z], &style[i])
        }),
        (None, Some(v), _) | (None, _, Some(v)) => v.0 != *style,
        _ => false,
      };
      out.wrong += usize::from(wrong);
      let (mine, at, other) = match (base.get(c), a.get(c), b.get(c)) {
        (None, Some(v), _) => (self.a, v.1, &b),
        (None, _, Some(v)) => (self.b, v.1, &a),
        _ => {
          out.unexplained += usize::from(wrong);
          continue;
        }
      };
      let changed = |t: &Tok| match t {
        C(n, ..) => base.get(n).map(|old| other.get(n).is_none_or(|new| new.0 != old.0)),
        P(_) => Some(false),
      };
      let beside = [
        mine[..at].iter().rev().find_map(changed),
        mine[at..].iter().find_map(changed),
      ];
      out.unexplained += usize::from(wrong && !beside.contains(&Some(true)));
    }
    out
  }

  /// Each paragraph is there once, with the fields that it got, and none that nobody made.
  fn check_paragraphs(&self, left: NodeId) {
    let [base, a, b, got] = [self.base, self.a, self.b, self.got].map(paragraphs);
    let mid = self.mid.map(paragraphs);
    let starts = self.got.iter().filter(|t| matches!(t, P(_))).count();
    assert_eq!(starts, got.len(), "ids are repeated");
    for id in base.keys().chain(a.keys()).chain(b.keys()) {
      let stays = !base.contains_key(id) || a.contains_key(id) && b.contains_key(id);
      assert!(!stays || got.contains_key(id), "paragraph {id:?} is lost");
    }
    for (id, p) in &got {
      let same = |x: &Paragraph, y: &Paragraph, z: &Paragraph| {
        let [m, n] = [(&mid[0], y), (&mid[1], z)].map(|(mid, end)| mid.get(id).copied().unwrap_or(end));
        is_merged(&x.level, &y.level, &z.level, [&m.level, &n.level], &p.level)
          && is_merged(&x.list, &y.list, &z.list, [&m.list, &n.list], &p.list)
          && is_merged(
            &x.alignment,
            &y.alignment,
            &z.alignment,
            [&m.alignment, &n.alignment],
            &p.alignment,
          )
          && is_merged(&x.tags, &y.tags, &z.tags, [&m.tags, &n.tags], &p.tags)
      };
      let right = match (base.get(id), a.get(id), b.get(id)) {
        (Some(x), Some(y), Some(z)) => same(x, y, z),
        (None, Some(x), _) | (None, _, Some(x)) => same(x, x, x),
        // whatever the other device still typed into one that goes
        (None, None, None) => is_repeat(*id, [left].iter()),
        _ => false,
      };
      assert!(right, "paragraph {p:?}");
    }
  }
}

fn load(docs: &TextDocs) -> TextDocs {
  TextDocs::from_saved(docs.to_saved())
}

/// Two devices edit a text at the same time and merge that, three times in a row.
fn two_devices(seed: u64, edits: &'static [Edit], undo: bool) -> Styles {
  let t = &mut Typist::new(seed, edits);
  let block = BlockId(Uuid::from_u128(u128::from(seed)));
  let left = NodeId::derived(block.0, b"tail\0\0\0\0\0\0\0\0");
  let mut now = to_text(&t.start());
  let mut docs = TextDocs::default();
  let mut styles = Styles::default();
  for round in 0..3 {
    let base = flat(&now);
    t.focus = t.focus.clamp(1, base.len().max(1));
    if base.is_empty() {
      break;
    }
    let swap = t.r.below(2) as u64;
    let mut device = |n: u64| {
      let (mut docs, mut now, mut toks) = (docs.clone(), now.clone(), base.clone());
      let mut updates = Vec::new();
      let mut mid = Vec::new();
      for _ in 0..2 {
        mid.clone_from(&toks);
        if undo && !updates.is_empty() && t.r.one_in(4) {
          toks = base.clone();
        } else {
          t.edit(&mut toks);
        }
        if let Some(update) = docs.update(block, &now, &to_text(&toks), 100 + 2 * round + (n ^ swap)) {
          now = docs.apply(block, &now, &update).unwrap();
          updates.push(update);
        }
      }
      (toks, updates, mid)
    };
    let (a, b) = (device(0), device(1));
    let merge = |updates: [&[Vec<u8>]; 2], saved: bool| {
      let (mut docs, mut now) = (docs.clone(), now.clone());
      for update in updates.into_iter().flatten() {
        now = docs.apply(block, &now, update).unwrap_or(now);
        if saved {
          docs = load(&docs);
        }
      }
      (docs, now)
    };
    let (merged, got) = merge([&a.1, &b.1], false);
    assert_eq!(got, merge([&b.1, &a.1], false).1, "the other way round");
    assert_eq!(got, merge([&a.1, &b.1], true).1, "saved in between");
    let toks = flat(&got);
    let merge = Merge {
      base: &base,
      a: &a.0,
      b: &b.0,
      mid: [&a.2, &b.2],
      got: &toks,
    };
    let doubled = merge.doubled();
    if edits.len() == EDITS.len() && !undo {
      assert_eq!(doubled, 0, "text is doubled");
      if !paragraphs(&base).keys().any(|id| is_repeat(*id, [left].iter())) {
        merge.check_paragraphs(left);
      }
    } else {
      let [x, y, z] = [&base, &a.0, &b.0].map(|t| paragraphs(t));
      for id in paragraphs(&toks).keys() {
        let known = x.keys().chain(y.keys()).chain(z.keys()).chain([&left]);
        assert!(is_repeat(*id, known), "nobody made {id:?}");
      }
    }
    if doubled > 0 {
      break;
    }
    let s = merge.styles();
    styles.wrong += s.wrong;
    styles.unexplained += s.unexplained;
    (docs, now) = (merged, got);
  }
  styles
}

/// Says which history it was if one fails.
fn named<T>(seed: u64, f: impl FnOnce() -> T) -> T {
  struct Name(u64);
  impl Drop for Name {
    fn drop(&mut self) {
      if std::thread::panicking() {
        eprintln!("in history {}", self.0);
      }
    }
  }
  let _name = Name(seed);
  f()
}

fn merges(rounds: u64, edits: &'static [Edit], undo: bool) -> [f64; 2] {
  let all = on_threads(rounds, |seed| named(seed, || two_devices(seed, edits, undo)));
  let share = |f: fn(&Styles) -> usize| all.iter().filter(|s| f(s) > 0).count() as f64 / all.len() as f64;
  let shares = [share(|s| s.wrong), share(|s| s.unexplained)];
  println!(
    "wrong and unexplained styles in {shares:.3?} of {} histories",
    all.len()
  );
  shares
}

#[test]
fn edits_at_the_same_time_merge() {
  let [wrong, unexplained] = merges(rounds(400), &EDITS, false);
  assert!(wrong < 0.4 && unexplained < 0.1, "{wrong} {unexplained}");
}

/// A paragraph that both devices move or bring back is there twice, but with an id that all agree on.
#[test]
fn moves_and_undone_edits_merge() {
  merges(rounds(200), &EDITS_AND_MOVES, false);
  merges(rounds(200), &EDITS_AND_MOVES, true);
}

/// The text of a store.
fn shown(store: &mut Store<MemoryStorage>, block: BlockId) -> TextContent {
  let BlockContent::Text(text) = store.block(block).unwrap().unwrap().block.content else {
    panic!("not a text")
  };
  text
}

/// Three devices that get each other's files one by one and late, so that updates come before those they build on.
fn three_stores(seed: u64) {
  let t = &mut Typist::new(seed, &EDITS_AND_MOVES);
  let mut stores = [1, 2, 3].map(|n| replica(device(n)));
  let (section, page) = (SectionId::new(), PageId::new());
  let block = Block::new(Point::ZERO, BlockContent::Text(to_text(&t.start())));
  let id = block.id;
  let ops = vec![
    create_section(section, "a0", "s"),
    create_page(page, section, "a0", "p"),
    Op::CreateBlock {
      page,
      pos: "a0".into(),
      block,
    },
  ];
  stores[0].apply(ops, 1).unwrap();
  let (first, rest) = stores.split_at_mut(1);
  rest.iter_mut().for_each(|s| sync(&first[0], s));

  let mut typed = HashSet::new();
  for now in 2..14 {
    let store = &mut stores[t.r.below(3)];
    let mut toks = flat(&shown(store, id));
    let before = chars(&toks);
    if !toks.is_empty() {
      t.focus = t.focus.min(toks.len());
      t.edit(&mut toks);
    }
    if let Some(op) = store.text_update(id, &to_text(&toks)).unwrap() {
      store.apply(vec![op], now).unwrap();
    }
    let after = chars(&toks);
    typed.extend(after.keys().filter(|c| !before.contains_key(c)));
    typed.retain(|c| after.contains_key(c) || !before.contains_key(c));
    if t.r.one_in(3) {
      let (from, to) = (t.r.below(3), t.r.below(3));
      let mut files = MemoryStorage::new();
      copy_files(stores[from].storage(), &mut files);
      let paths: Vec<_> = files.files().keys().cloned().collect();
      let some = paths.into_iter().filter(|_| t.r.one_in(2));
      let mut part = MemoryStorage::new();
      some.for_each(|p| part.put(&p, files.files()[&p].clone()));
      copy_files(&part, stores[to].storage_mut());
      stores[to].refresh().unwrap();
    }
    if t.r.one_in(6) {
      let at = t.r.below(3);
      stores[at].write_snapshot().unwrap();
      stores[at] = restart(&stores[at]);
    }
  }
  for (from, to) in [(0, 1), (1, 2), (2, 0), (2, 1), (0, 1)] {
    let files = stores[from].storage().clone();
    copy_files(&files, stores[to].storage_mut());
    stores[to].refresh().unwrap();
  }
  let all = shown(&mut stores[0], id);
  for store in &mut stores[1..] {
    assert_eq!(shown(store, id), all);
  }
  let mut fresh = Store::open(stores[0].storage().clone(), device(9)).unwrap();
  assert_eq!(shown(&mut fresh, id), all);
  let mut again = restart(&stores[1]);
  assert_eq!(shown(&mut again, id), all);
  let got = chars(&flat(&all));
  assert!(typed.iter().all(|c| got.contains_key(c)), "typed text is lost");
}

#[test]
fn three_devices_with_late_files_agree() {
  on_threads(rounds(200), |seed| named(seed, || three_stores(seed)));
}
