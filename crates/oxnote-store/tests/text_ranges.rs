//! Several changes in one commit of a text box (M12-3): what stays between them is not written again, so it is there
//! once however many devices do that at the same time. `OXNOTE_RANGE_ROUNDS` sets how many random histories are tried.

mod common;

use std::collections::{HashMap, HashSet};

use common::*;
use oxnote_core::{
  Block, BlockContent, BlockId, InkContent, NodeId, PageId, Paragraph, Point, SectionId, TextContent, TextItem, TextRun,
};
use oxnote_store::{MemoryStorage, Op, Store};
use uuid::Uuid;

/// `text` with `|` between its paragraphs. The first ones have the ids of `like`.
fn content(text: &str, like: Option<&TextContent>) -> TextContent {
  let ids = like.into_iter().flat_map(|c| &c.items).filter_map(|i| match i {
    TextItem::Paragraph(p) => Some(p.id),
    _ => None,
  });
  let ids = ids.map(Some).chain(std::iter::repeat(None));
  let items = text.split('|').zip(ids).map(|(text, id)| {
    TextItem::Paragraph(Paragraph {
      id: id.unwrap_or_default(),
      runs: vec![TextRun::plain(text)],
      ..Default::default()
    })
  });
  TextContent { items: items.collect() }
}

fn shown(store: &Store<MemoryStorage>, id: BlockId) -> TextContent {
  let BlockContent::Text(text) = store.block(id).unwrap().unwrap().block.content else {
    panic!("no text")
  };
  text
}

fn stores<const N: usize>(text: &TextContent) -> ([Store<MemoryStorage>; N], BlockId) {
  let mut stores = std::array::from_fn(|n| replica(device(1 + n as u128)));
  let (section, page) = (SectionId::new(), PageId::new());
  let block = Block::new(Point::ZERO, BlockContent::Text(text.clone()));
  let id = block.id;
  let create = Op::CreateBlock {
    page,
    pos: "a0".into(),
    block,
  };
  let ops = vec![
    create_section(section, "a0", "s"),
    create_page(page, section, "a0", "p"),
    create,
  ];
  stores[0].apply(ops, 1).unwrap();
  let (first, rest) = stores.split_at_mut(1);
  rest.iter_mut().for_each(|s| sync(&first[0], s));
  (stores, id)
}

/// Commits `new`, and gives the size of the operation.
fn commit(store: &mut Store<MemoryStorage>, id: BlockId, new: &TextContent) -> usize {
  let op = store.text_update(id, new).unwrap().expect("a text update");
  let size = serde_json::to_string(&op).unwrap().len();
  store.apply(vec![op], 2).unwrap();
  assert_eq!(shown(store, id).plain_text(), new.plain_text());
  size
}

fn plain(text: &TextContent) -> String {
  text.plain_text().trim_end().replace('\n', "|")
}

/// What two devices show that turn `old` into `a` and `b` at the same time.
fn merged(old: &str, a: &str, b: &str) -> String {
  let old = content(old, None);
  let ([mut x, mut y], id) = stores(&old);
  commit(&mut x, id, &content(a, Some(&old)));
  commit(&mut y, id, &content(b, Some(&old)));
  sync(&x, &mut y);
  sync(&y, &mut x);
  assert_eq!(shown(&x, id), shown(&y, id));
  plain(&shown(&x, id))
}

#[test]
fn what_is_between_two_changes_is_there_once() {
  let middle = "the unchanged middle of this text";
  for (old, a, b) in [
    (
      format!("start {middle} end"),
      format!("one {middle} two"),
      format!("three {middle} four"),
    ),
    (middle.into(), format!("A{middle}B"), format!("C{middle}D")),
    (
      format!("start {middle}|end"),
      format!("one {middle}|two"),
      format!("three {middle}|four"),
    ),
    // the end in a paragraph of its own
    (
      format!("start {middle} end"),
      format!("one {middle}|two"),
      format!("three {middle}|four"),
    ),
    // paragraphs joined
    (
      format!("start|{middle}|end"),
      format!("one {middle} two"),
      format!("three {middle} four"),
    ),
    // no words to tell apart
    (
      "m".repeat(33),
      format!("A{}B", "m".repeat(33)),
      format!("C{}D", "m".repeat(33)),
    ),
  ] {
    let got = merged(&old, &a, &b);
    let kept = if old.starts_with('m') { &old } else { middle };
    assert_eq!(got.matches(kept).count(), 1, "{old:?} -> {got:?}");
    let known = [kept, "one", "two", "three", "four", "A", "B", "C", "D", " ", "|"];
    let rest = known.iter().fold(got.clone(), |s, k| s.replace(k, ""));
    assert_eq!(rest, "", "{got:?}");
  }
}

#[test]
fn a_paste_between_two_changes_leaves_the_rest() {
  let words = |from: usize, n: usize| (from..from + n).map(|i| format!("w{i}")).collect::<Vec<_>>().join(" ");
  let (a, b) = (words(100, 40), words(200, 40));
  let old = format!("first {a} {b} last");
  let mine = format!("mine {a} {} {b} too", words(1000, 2000));
  let other = format!("other {a} {} {b} also", words(5000, 300));
  let got = merged(&old, &mine, &other);
  assert_eq!(got.matches(&a).count(), 1);
  assert_eq!(got.matches(&b).count(), 1);
}

/// Ten places in each of two long paragraphs, others on each device.
#[test]
fn many_changes_in_long_paragraphs_leave_the_rest() {
  let paragraph = |n: usize| {
    (0..12_500)
      .map(|i| format!("{:07} ", n * 100_000 + i))
      .collect::<String>()
  };
  let old = [paragraph(1), paragraph(2)].join("|");
  let edit = |word: &str, from: usize| {
    let mut out = old.clone();
    for n in (0..20).rev() {
      let at = 8 * (1250 * n + from) + usize::from(n >= 10);
      out.replace_range(at..at + 7, word);
    }
    out
  };
  let got = merged(&old, &edit("mine", 300), &edit("other", 900));
  let count = |word| got.split([' ', '|']).filter(|w| *w == word).count();
  assert_eq!((count("mine"), count("other")), (20, 20));
  let mut rest: Vec<&str> = got.split([' ', '|']).filter(|w| w.len() == 7).collect();
  assert_eq!(rest.len(), 25_000 - 40);
  rest.dedup();
  assert!(rest.is_sorted() && rest.len() == 25_000 - 40);
}

/// Also when the text that stays has another style, or no spaces.
#[test]
fn the_size_of_an_operation_does_not_grow_with_what_stays() {
  let prose = |n: usize| (0..n).map(|i| format!("word{} ", i * 7919 % 1009)).collect::<String>();
  let solid = |n: usize| prose(n).replace(' ', "");
  let same = |n: usize| "ha ".repeat(2 * n);
  let texts: [&dyn Fn(usize) -> String; 3] = [&prose, &solid, &same];
  for text in texts {
    for bold in [false, true] {
      let size = |n: usize| {
        let old = content(&format!("a{}z", text(n)), None);
        let ([mut store], id) = stores(&old);
        let mut new = content(&format!("Q{}new end", text(n)), Some(&old));
        if let TextItem::Paragraph(p) = &mut new.items[0] {
          p.runs[0].style.bold = bold;
        }
        commit(&mut store, id, &new)
      };
      let (small, large) = (size(50), size(5000));
      assert!(large < small + 30, "{small} -> {large}: {:?}", text(3));
      assert!(large < 330, "{large}: {:?}", text(3));
    }
  }
}

struct Rng(u64);

impl Rng {
  fn below(&mut self, n: usize) -> usize {
    self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = self.0;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    ((z ^ (z >> 31)) % n as u64) as usize
  }
}

/// A word that no other place has, or the start of a paragraph.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Tok {
  Word(u32, bool),
  Start(NodeId),
}
use Tok::{Start, Word};

/// Words are CJK characters, or of letters with a space behind them.
fn to_text(toks: &[Tok], cjk: bool) -> TextContent {
  let mut items: Vec<Paragraph> = Vec::new();
  for t in toks {
    match t {
      Start(id) => items.push(Paragraph {
        id: *id,
        ..Default::default()
      }),
      Word(n, bold) => {
        let text = match char::from_u32(0x4e00 + n) {
          Some(c) if cjk => c.to_string(),
          _ => format!("{} ", name(*n)),
        };
        let mut run = TextRun::plain(text);
        run.style.bold = *bold;
        items.last_mut().unwrap().runs.push(run);
      }
    }
  }
  let items = items.into_iter().map(TextItem::Paragraph);
  TextContent { items: items.collect() }
}

/// Three times a letter that no other word has.
fn name(n: u32) -> String {
  let letters = (0x370..0x1000).chain(0x1200..0x2000).filter_map(char::from_u32);
  let mut letters = letters.filter(|c| c.is_alphabetic());
  letters.nth(n as usize).expect("few words").to_string().repeat(3)
}

/// The words in `text`, also those without a space between them: two devices that each replace a word leave its space
/// where one of them has it.
fn words_of(text: &TextContent, cjk: bool) -> Vec<String> {
  let chars: Vec<char> = text.plain_text().chars().filter(|c| !c.is_whitespace()).collect();
  let words = chars.chunks_exact(if cjk { 1 } else { 3 });
  assert_eq!(words.remainder(), [' '; 0]);
  words.map(|w| w.iter().collect()).collect()
}

struct Typist {
  /// Everything but the client ids of Yrs, which are random.
  r: Rng,
  next: u32,
}

impl Typist {
  fn start(&mut self) -> Tok {
    let half = |r: &mut Rng| r.below(usize::MAX) as u64;
    Start(NodeId(Uuid::from_u64_pair(half(&mut self.r), half(&mut self.r))))
  }

  fn word(&mut self) -> Tok {
    self.next += 1;
    Word(self.next, self.r.below(5) == 0)
  }

  /// One of several edits of a commit, anywhere in the text.
  fn edit(&mut self, d: &mut Vec<Tok>) {
    let at = 1 + self.r.below(d.len());
    let end = (at + 1 + self.r.below(4)).min(d.len());
    match self.r.below(8) {
      0..=2 => {
        let n = 1 + self.r.below(4);
        let new: Vec<_> = (0..n).map(|_| self.word()).collect();
        d.splice(at..at, new);
      }
      3 => drop(d.drain(at..end)),
      4 => {
        let new = [self.word(), self.word()];
        d.splice(at..end, new);
      }
      5 => d.insert(at, self.start()),
      6 => {
        for t in &mut d[at..end] {
          if let Word(_, bold) = t {
            *bold = !*bold;
          }
        }
      }
      _ => {
        let n = 5 + self.r.below(30);
        let mut new: Vec<_> = (0..n).map(|_| self.word()).collect();
        new.insert(self.r.below(n), self.start());
        d.splice(at..at, new);
      }
    }
  }
}

/// `N` devices change several places in one commit at the same time, three times in a row.
fn history<const N: usize>(seed: u64, cjk: bool) {
  let mut t = Typist { r: Rng(seed), next: 0 };
  let mut toks = vec![t.start()];
  for _ in 0..10 + t.r.below(60) {
    let new = if t.r.below(9) == 0 { t.start() } else { t.word() };
    toks.push(new);
  }
  let (mut stores, id) = stores::<N>(&to_text(&toks, cjk));
  for round in 0..3 {
    let base: HashSet<u32> = numbers(&toks).collect();
    let mut stay: Vec<u32> = base.iter().copied().collect();
    let mut new = Vec::new();
    let mut texts = vec![to_text(&toks, cjk).plain_text()];
    for store in &mut stores {
      let mut mine = toks.clone();
      for _ in 0..1 + t.r.below(5) {
        t.edit(&mut mine);
      }
      let text = to_text(&mine, cjk);
      if let Some(op) = store.text_update(id, &text).unwrap() {
        store.apply(vec![op], 2 + round).unwrap();
      }
      assert_eq!(shown(store, id).plain_text(), text.plain_text());
      texts.push(text.plain_text());
      let there: HashSet<u32> = numbers(&mine).collect();
      stay.retain(|n| there.contains(n));
      new.extend(there.difference(&base));
    }
    // each gets the files of the others in another order
    let files = stores.each_ref().map(|s| s.storage().clone());
    for (n, store) in stores.iter_mut().enumerate() {
      for i in 1..N {
        copy_files(
          &files[(n + i * (1 + round as usize % 2) * (N - 1)) % N],
          store.storage_mut(),
        );
        store.refresh().unwrap();
      }
      files.iter().for_each(|f| copy_files(f, store.storage_mut()));
      store.refresh().unwrap();
    }
    let got = shown(&stores[0], id);
    for store in &stores {
      assert_eq!(shown(store, id), got, "round {round}");
      assert_eq!(shown(&restart(store), id), got, "round {round}, opened again");
    }
    let mut count: HashMap<String, usize> = HashMap::new();
    words_of(&got, cjk)
      .into_iter()
      .for_each(|w| *count.entry(w).or_default() += 1);
    for n in stay.iter().chain(&new) {
      let word = match char::from_u32(0x4e00 + n) {
        Some(c) if cjk => c.to_string(),
        _ => name(*n),
      };
      assert_eq!(
        count.get(&word),
        Some(&1),
        "round {round}: {word} in {:?}, of {texts:#?}",
        got.plain_text()
      );
    }
    // the next round goes on from what is shown
    let by_name: HashMap<String, u32> = (1..=t.next)
      .map(|n| match char::from_u32(0x4e00 + n) {
        Some(c) if cjk => (c.to_string(), n),
        _ => (name(n), n),
      })
      .collect();
    toks.clear();
    for item in &got.items {
      let TextItem::Paragraph(p) = item else { panic!() };
      toks.push(Start(p.id));
      for run in &p.runs {
        let text = TextContent {
          items: vec![TextItem::Paragraph(Paragraph {
            runs: vec![run.clone()],
            ..Default::default()
          })],
        };
        toks.extend(words_of(&text, cjk).iter().map(|w| Word(by_name[w], run.style.bold)));
      }
    }
    // with a space behind each word again
    let (first, rest) = stores.split_at_mut(1);
    if let Some(op) = first[0].text_update(id, &to_text(&toks, cjk)).unwrap() {
      first[0].apply(vec![op], 3 + round).unwrap();
      rest.iter_mut().for_each(|s| sync(&first[0], s));
    }
  }
}

fn numbers(toks: &[Tok]) -> impl Iterator<Item = u32> {
  toks.iter().filter_map(|t| match t {
    Word(n, _) => Some(*n),
    Start(_) => None,
  })
}

#[test]
fn what_nobody_deleted_is_there_once() {
  let given = std::env::var("OXNOTE_RANGE_ROUNDS").ok().and_then(|n| n.parse().ok());
  let rounds: u64 = given.unwrap_or(400);
  std::thread::scope(|s| {
    for t in 0..4 {
      s.spawn(move || {
        for seed in (t..rounds).step_by(4) {
          let run = || match seed % 4 {
            0 => history::<2>(seed, false),
            1 => history::<3>(seed, false),
            2 => history::<2>(seed, true),
            _ => history::<3>(seed, true),
          };
          let result = std::panic::catch_unwind(run);
          assert!(result.is_ok(), "in history {seed}");
        }
      });
    }
  });
}

/// One device, several edits per commit, in a text that sometimes has a drawing between its paragraphs: that one is
/// written as a whole. What is shown, also after opening it again and elsewhere, is what was wanted.
#[test]
fn what_is_shown_is_what_was_wanted() {
  let drawing = |n: usize| {
    let mut content = TextContent {
      items: vec![TextItem::Ink(InkContent {
        strokes: (0..=n).map(|i| stroke(i as f32)).collect(),
      })],
    };
    content.canonicalize_ink();
    content.items.remove(0)
  };
  for seed in 0..150 {
    let mut t = Typist { r: Rng(seed), next: 0 };
    let mut toks = vec![t.start()];
    for _ in 0..30 {
      toks.push(t.word());
    }
    let ([mut a, mut b], id) = stores(&to_text(&toks, false));
    let mut merged = 0;
    for step in 0..8 {
      for _ in 0..1 + t.r.below(12) {
        t.edit(&mut toks);
      }
      let mut new = to_text(&toks, false);
      if t.r.below(4) == 0 {
        let at = t.r.below(new.items.len() + 1);
        new.items.insert(at, drawing(t.r.below(4)));
      }
      let op = a.text_update(id, &new).unwrap();
      merged += usize::from(op.is_some());
      let whole = Op::UpdateBlock {
        id,
        position: None,
        size: None,
        anchor: None,
        pos: None,
        content: Some(BlockContent::Text(new.clone())),
      };
      a.apply(vec![op.unwrap_or(whole)], 2 + step).unwrap();
      sync(&a, &mut b);
      for store in [&a, &b, &restart(&a)] {
        assert_eq!(
          joined(shown(store, id)),
          joined(new.clone()),
          "history {seed}, step {step}"
        );
      }
    }
    assert!(merged > 0);
  }
}

/// `text` with neighbouring runs of one style as one.
fn joined(mut text: TextContent) -> TextContent {
  for item in &mut text.items {
    if let TextItem::Paragraph(p) = item {
      let mut runs: Vec<TextRun> = Vec::new();
      for run in std::mem::take(&mut p.runs) {
        match runs.last_mut().filter(|last| last.style == run.style) {
          Some(last) => last.text.push_str(&run.text),
          None => runs.push(run),
        }
      }
      p.runs = runs;
    }
  }
  text
}
