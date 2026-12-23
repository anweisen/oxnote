//! Cases that the review of the text format brought up (M12-7), on whole documents: `raw` says what is in one, whatever
//! edits it took to get there.

use oxnote_core::{
  Block, Notebook, NotebookId, Page, PageId, Paragraph, Point, Section, SectionEntry, SectionId, TextRun,
};
use uuid::Uuid;

use super::*;
use crate::text::reading::tests::{GARBAGE, half_an_update};
use crate::text::testing::{Rng, id, is_linear, on_threads, raw};
use crate::text::writer::tests::edited;
use crate::{MemoryStorage, Op, Store, into_ops};

const BLOCK: BlockId = BlockId(Uuid::from_u128(7));

/// A block whose document holds `s`, as from a snapshot.
fn docs(s: &str) -> (TextDocs, TextContent) {
  docs_of(&raw(s))
}

fn docs_of(raw: &str) -> (TextDocs, TextContent) {
  let doc = new_doc(1);
  let text = doc.get_or_insert_text(TEXT);
  text.insert(&mut doc.transact_mut(), 0, raw);
  let state = doc.transact().encode_state_as_update_v1(&StateVector::default());
  let saved = SavedTextDocs {
    docs: [(BLOCK, crate::points::base64(&state))].into(),
    ..Default::default()
  };
  let docs = TextDocs::from_saved(saved);
  let content = docs.docs[&BLOCK].content();
  (docs, content)
}

/// Paragraphs with their ids, `2'` for the second one with id 2.
fn show(c: &TextContent) -> String {
  let mut out = Vec::new();
  for i in &c.items {
    let TextItem::Paragraph(p) = i else { panic!() };
    let runs = p.runs.iter().map(|r| {
      let m = if r.style.bold { "*" } else { "" };
      let f = r.style.font.as_ref().map(|f| format!("<{f}>")).unwrap_or_default();
      format!("{m}{f}{}{m}", r.text)
    });
    let n = p.id.0.as_u128();
    let second = |n: &u128| NodeId::derived(id(*n).0, &1u32.to_le_bytes()) == p.id;
    let n = match (0..101).find(second) {
      Some(n) => format!("{n}'"),
      None if n < 1000 => n.to_string(),
      None => "?".into(),
    };
    out.push(format!(
      "{n}{}:{}",
      "+".repeat(p.level.into()),
      runs.collect::<String>()
    ));
  }
  out.join("|")
}

fn paragraph(c: &mut TextContent, i: usize) -> &mut Paragraph {
  let TextItem::Paragraph(p) = &mut c.items[i] else {
    panic!()
  };
  p
}

fn typed(c: &TextContent, i: usize, s: &str) -> TextContent {
  let mut c = c.clone();
  let p = paragraph(&mut c, i);
  match p.runs.last_mut() {
    Some(r) => r.text.push_str(s),
    None => p.runs.push(TextRun::plain(s)),
  }
  c
}

/// What is in the document after an edit.
fn raw_after(s: &str, f: impl Fn(&TextContent) -> TextContent) -> String {
  let mut device = Device::new(s, 5);
  device.edit(&f(device.shown())).unwrap();
  raw_of(&device.docs)
}

fn raw_of(docs: &TextDocs) -> String {
  docs.docs[&BLOCK].raw()
}

/// `text` as the block of a page.
fn stored(text: TextContent) -> Arc<BlockState> {
  let mut block = Block::new(Point::ZERO, BlockContent::Text(text));
  block.id = BLOCK;
  Arc::new(BlockState {
    page: PageId(Uuid::from_u128(3)),
    pos: "a".into(),
    block,
  })
}

/// One device with what it shows.
struct Device {
  docs: TextDocs,
  writer: WriterSlot,
  block: Arc<BlockState>,
  client: u64,
}

impl Device {
  fn new(s: &str, client: u64) -> Self {
    Self::from_raw(&raw(s), client)
  }

  fn from_raw(raw: &str, client: u64) -> Self {
    let (docs, now) = docs_of(raw);
    Self {
      docs,
      writer: WriterSlot::default(),
      block: stored(now),
      client,
    }
  }

  fn shown(&self) -> &TextContent {
    let BlockContent::Text(text) = &self.block.block.content else {
      panic!()
    };
    text
  }

  /// What it shows is what opening it again or another device shows.
  fn check(&self) {
    assert_eq!(
      self.shown(),
      &self.docs.docs[&BLOCK].content(),
      "{:?}",
      raw_of(&self.docs)
    );
    let again = TextDocs::from_saved(self.docs.to_saved());
    assert_eq!(self.shown(), &again.docs[&BLOCK].content());
  }

  /// An edit with the kept writer.
  fn edit(&mut self, new: &TextContent) -> Option<Vec<u8>> {
    let update = self.docs.update_with(&mut self.writer, &self.block, new, self.client)?;
    assert!(self.docs.apply_own(&mut self.writer, &mut self.block, &update));
    self.check();
    assert!(
      marked::same_items(&self.shown().items, &new.items),
      "typed {new:?}, got {:?}",
      self.shown()
    );
    Some(update)
  }

  fn take(&mut self, updates: &[Vec<u8>]) {
    let shown = self.shown().clone();
    if let Some(reading) = self.docs.apply_all(BLOCK, &shown, updates) {
      let BlockContent::Text(text) = &mut Arc::make_mut(&mut self.block).block.content else {
        panic!()
      };
      reading.put(text);
    }
    self.check();
  }
}

/// Both edits at the same time, merged on both devices and on a third one, whichever client id is the lower one.
fn merged(
  s: &str,
  a: impl Fn(&TextContent) -> TextContent,
  b: impl Fn(&TextContent) -> TextContent,
) -> [TextContent; 2] {
  [(11, 12), (12, 11)].map(|(one, two)| {
    let mut devices = [Device::new(s, one), Device::new(s, two)];
    let new = [a(devices[0].shown()), b(devices[1].shown())];
    let ups: Vec<_> = devices
      .iter_mut()
      .zip(&new)
      .map(|(d, n)| d.edit(n).into_iter().collect::<Vec<_>>())
      .collect();
    devices[0].take(&ups[1]);
    devices[1].take(&ups[0]);
    let mut third = Device::new(s, 13);
    ups.iter().for_each(|u| third.take(u));
    assert_eq!(devices[0].shown(), third.shown());
    assert_eq!(devices[1].shown(), third.shown());
    third.shown().clone()
  })
}

#[test]
fn an_edit_elsewhere_leaves_paragraphs_with_one_id_alone() {
  let twins = "[1]^foo|[2]{level:1}^bar|[2]{level:1}^bar|[100]^baz|";
  for got in merged(twins, |c| typed(c, 0, "A"), |c| typed(c, 3, "B")) {
    assert_eq!(show(&got), "1:fooA|2+:bar|2'+:bar|100:bazB");
  }
  // nor does an edit in one of them write the id that it shows
  let after = raw_after(twins, |c| typed(c, 2, "!"));
  assert_eq!(after, raw("[1]^foo|[2]{level:1}^bar|[2]{level:1}^bar!|[100]^baz|"));
  for got in merged(twins, |c| typed(c, 1, "A"), |c| typed(c, 2, "B")) {
    assert_eq!(show(&got), "1:foo|2+:barA|2'+:barB|100:baz");
  }
}

#[test]
fn a_repeated_id_does_not_take_that_of_a_later_paragraph() {
  let twins = "[1]^foo|[2]{level:1}^bar|[2]{level:1}^bar|[3]^baz|";
  for got in merged(twins, |c| typed(c, 0, "A"), |c| typed(c, 3, "B")) {
    assert_eq!(show(&got), "1:fooA|2+:bar|2'+:bar|3:bazB");
  }
}

/// As when both take back the deletion of one paragraph.
#[test]
fn what_two_devices_bring_back_stays_twice_and_no_more() {
  let mut devices = [
    Device::new("[1]^foo|[100]^baz|", 11),
    Device::new("[1]^foo|[100]^baz|", 12),
  ];
  let back = |d: &Device| {
    let mut c = d.shown().clone();
    let bar = Paragraph {
      id: id(2),
      level: 1,
      runs: vec![TextRun::plain("bar")],
      ..Default::default()
    };
    c.items.insert(1, TextItem::Paragraph(bar));
    c
  };
  let mut round = |f: &dyn Fn(usize, &Device) -> TextContent| {
    let new = [f(0, &devices[0]), f(1, &devices[1])];
    let ups: Vec<_> = devices
      .iter_mut()
      .zip(&new)
      .map(|(d, n)| [d.edit(n).unwrap()])
      .collect();
    devices[0].take(&ups[1]);
    devices[1].take(&ups[0]);
    assert_eq!(devices[0].shown(), devices[1].shown());
    show(devices[0].shown())
  };
  assert_eq!(round(&|_, d| back(d)), "1:foo|2+:bar|2'+:bar|100:baz");
  for n in 1..5 {
    let got = round(&|i, d| typed(d.shown(), i * 3, "x"));
    let x = "x".repeat(n);
    assert_eq!(got, format!("1:foo{x}|2+:bar|2'+:bar|100:baz{x}"));
  }
}

#[test]
fn a_replaced_paragraph_and_a_join_keep_the_style() {
  let replace = |c: &TextContent| {
    let mut c = c.clone();
    let p = paragraph(&mut c, 1);
    (p.id, p.level) = (id(3), 1);
    c
  };
  let join = |c: &TextContent| {
    let mut c = c.clone();
    c.items.pop();
    let mut hi = TextRun::plain("hi");
    hi.style.bold = true;
    paragraph(&mut c, 0).runs.push(hi);
    c
  };
  // the device that joins keeps `hi`, the other one writes it again with its paragraph
  for got in merged("[1]^zero|[2]^hi|", replace, join) {
    let got = show(&got);
    assert!(got.contains("*hi*"), "{got}");
    assert!(!got.contains("3:"), "a level is lost: {got}");
  }
}

#[test]
fn a_style_ahead_of_the_body_or_of_a_field_counts() {
  let (_, c) = docs("[1]{level:1}{bold:true}^a|{bold:true}{level:2}b{bold}c|");
  let shown = show(&c);
  assert!(shown.starts_with("1+:*a*|?++:*b*c"), "{shown}");
  let after = raw_after("{bold:true}{level:2}b{bold}c|", |c| {
    let mut c = typed(c, 0, "d");
    paragraph(&mut c, 0).level = 3;
    c
  });
  assert_eq!(after, raw("{bold:true}{level:3}b{bold}cd|"));
}

fn notebook(items: Vec<TextItem>) -> Notebook {
  let block = Block::clone(&stored(TextContent { items }).block);
  let page = Page {
    id: PageId(Uuid::from_u128(3)),
    blocks: vec![block],
    ..Page::new("p")
  };
  let section = Section {
    id: SectionId(Uuid::from_u128(2)),
    pages: vec![page],
    name: "s".into(),
    color: None,
  };
  Notebook {
    id: NotebookId(Uuid::from_u128(1)),
    entries: vec![SectionEntry::Section(section)],
    ..Notebook::new("n")
  }
}

fn text_of(store: &mut Store<MemoryStorage>) -> TextContent {
  store.text_base(BLOCK).unwrap().unwrap().content().clone()
}

#[test]
fn imported_text_is_the_same_live_and_reopened() {
  let p = |n, s: &str| {
    TextItem::Paragraph(Paragraph {
      id: id(n),
      runs: vec![TextRun::plain(s)],
      ..Default::default()
    })
  };
  // one id twice, and characters that mean something in the format
  let nb = notebook(vec![p(42, "first"), p(42, "my\u{1}bold\u{2}word\u{5}\u{3}")]);
  let mut store = Store::create(MemoryStorage::new(), nb.id, Uuid::from_u128(9)).unwrap();
  store.apply(into_ops(nb), 0).unwrap();
  let mut same = |new: TextContent| {
    let op = store.text_update(BLOCK, &new).unwrap().unwrap();
    assert!(matches!(op, Op::TextUpdate { .. }));
    store.apply(vec![op], 1).unwrap();
    let mut again = Store::open(store.storage().clone(), Uuid::from_u128(8)).unwrap();
    let live = text_of(&mut store);
    assert_eq!(live, text_of(&mut again));
    live
  };
  let live = same(TextContent {
    items: vec![p(42, "first!"), p(42, "my\u{1}bold\u{2}word\u{5}\u{3}")],
  });
  assert_eq!(show(&live), "42:first!|42':my bold word  ");
  let live = same(typed(&live, 1, "?"));
  let live = same(TextContent {
    items: live.items[1..].to_vec(),
  });
  assert_eq!(show(&live), "42':my bold word  ?");
}

#[test]
fn text_before_a_start_and_repeated_ids_are_read_in_part() {
  let s = "hello[1]^world|[1]^twin|";
  // another device: the text in front goes, then the paragraph behind it
  let mut other = Device::new(s, 5);
  let mut device = Device::new(s, 6);
  for shown in ["1:world|1':twin", "1:twin"] {
    let new = TextContent {
      items: other.shown().items[1..].to_vec(),
    };
    let update = other.edit(&new).unwrap();
    device.take(&[update]);
    assert_eq!(show(device.shown()), shown);
  }
}

#[test]
fn text_without_a_start_is_edited_in_place() {
  for got in merged("hello world", |c| typed(c, 0, "1"), |c| typed(c, 0, "2")) {
    assert_eq!(got.items.len(), 1);
    assert_eq!(got.plain_text().matches("hello world").count(), 1, "{}", show(&got));
    assert_eq!(got.plain_text().len(), "hello world12".len());
  }
}

/// What two paragraphs without a start have between them has to stay a fence.
#[test]
fn a_paragraph_before_one_without_a_start_goes_alone() {
  for s in [
    "[1]^first|[2]^second|{bold:true}tail",
    "[1]^first|{bold:true}{bold}[2]^second|{level:2}tail",
    "[1]^first[2]^second|tail",
  ] {
    let mut device = Device::new(s, 5);
    let mut new = device.shown().clone();
    let tail = new.items[2].clone();
    new.items.remove(1);
    device.edit(&new);
    assert_eq!(device.shown().items[1..], [tail]);
    device.edit(&typed(device.shown(), 1, "!"));
    device.edit(&typed(device.shown(), 0, "!"));
  }
}

#[test]
fn what_is_not_known_survives_an_edit_elsewhere() {
  let s = "[1]{when:7}^hello{glow:42} ~eq:{\u{201c}x\u{201d}}wor{bold:123}ld{glow}|";
  let after = raw_after(s, |c| typed(c, 0, "!"));
  assert_eq!(after, raw(&s.replace("ld{glow}", "ld!{glow}")));
  let after = raw_after(s, |c| {
    let mut c = c.clone();
    paragraph(&mut c, 0).level = 2;
    c
  });
  assert_eq!(after, raw(&s.replace("{when:7}", "{when:7}{level:2}")));
}

/// A mark holds behind the text that it stands in.
#[test]
fn what_is_not_known_survives_the_text_around_it() {
  let cut = |from: usize, to: usize| {
    move |c: &TextContent| {
      let mut c = c.clone();
      let text = &mut paragraph(&mut c, 0).runs[0].text;
      text.replace_range(from..to, "");
      c
    }
  };
  let s = "[1]^one t{glow:1}{glow:2}wo four{glow}|";
  assert_eq!(raw_after(s, cut(4, 8)), raw("[1]^one {glow:2}four{glow}|"));
  let whole = |c: &TextContent| TextContent {
    items: c.items[1..].to_vec(),
  };
  assert_eq!(raw_after("[1]^one{glow:1}|[2]^two|", whole), raw("[2]^two|"));
}

#[test]
fn a_value_that_does_not_parse_is_skipped() {
  let (_, c) = docs("[1]{level:2}{level:\"bad\"}^{font:\"Arial\"}a{font:123}b{font}{bold:true}c{bold:123}d|");
  assert_eq!(show(&c), "1++:<Arial>ab*cd*");
}

#[test]
fn a_start_without_an_id_is_no_start() {
  let s = "[1]^a|<hello world and some more text|";
  let (_, before) = docs(s);
  assert_eq!(before.plain_text(), "a\nhello world and some more text");
  assert_eq!(raw_after(s, |c| typed(c, 1, "!")), raw(&s.replace("text", "text!")));
  let bold = |c: &TextContent| {
    let mut c = c.clone();
    paragraph(&mut c, 1).runs[0].style.bold = true;
    c
  };
  let mut device = Device::new(s, 5);
  device.edit(&bold(device.shown()));
  assert!(raw_of(&device.docs).contains("hello world and some more text"));
}

#[test]
fn an_edit_does_not_cut_a_character_people_see() {
  for (old, a, b) in [
    ("e\u{301}", "e\u{300}", "a"),
    ("\u{1f469}\u{200d}\u{1f4bb}", "\u{1f469}\u{200d}\u{1f52c}", ""),
    ("\u{1f1e9}\u{1f1ea}", "\u{1f1e9}\u{1f1f0}", "\u{1f1eb}\u{1f1f7}"),
    ("\u{1f44d}\u{1f3fb}", "\u{1f44d}\u{1f3ff}", "x"),
    ("\u{1f600}", "\u{1f601}", "\u{1f602}"),
  ] {
    let to = |s: &'static str| {
      move |c: &TextContent| {
        let mut c = c.clone();
        paragraph(&mut c, 0).runs = vec![TextRun::plain(s)];
        c
      }
    };
    for got in merged(&format!("[1]^{old}|"), to(a), to(b)) {
      let got = got.plain_text();
      assert!(
        got == format!("{a}{b}") || got == format!("{b}{a}"),
        "{old:?} -> {a:?} and {b:?}: {got:?}"
      );
    }
  }
}

/// Everything in bold, and a word in one long paragraph.
#[test]
fn a_restyle_takes_linear_time() {
  let time = |paragraphs: usize, len: usize, bold: fn(&mut Vec<TextRun>)| {
    let s: String = (1..=paragraphs)
      .map(|n| format!("[{n}]^{}|", "word ".repeat(len)))
      .collect();
    let mut device = Device::new(&s, 5);
    let plain = device.shown().clone();
    let mut new = plain.clone();
    (0..paragraphs).for_each(|i| bold(&mut paragraph(&mut new, i).runs));
    let mut once = |text: &TextContent| {
      let t = std::time::Instant::now();
      let update = device
        .docs
        .update_with(&mut device.writer, &device.block, text, 5)
        .unwrap();
      let t = t.elapsed().as_secs_f64() * 1000.;
      assert!(device.docs.apply_own(&mut device.writer, &mut device.block, &update));
      t
    };
    once(&new).min(once(&plain))
  };
  let all = |runs: &mut Vec<TextRun>| runs[0].style.bold = true;
  let word = |runs: &mut Vec<TextRun>| {
    let mut rest = runs[0].text.split_off(20);
    let mut word = TextRun::plain(rest.drain(..4).collect::<String>());
    word.style.bold = true;
    runs.extend([word, TextRun::plain(rest)]);
  };
  assert!(is_linear(500, |n| time(n, 2, all)));
  assert!(is_linear(5000, |n| time(1, n, word)));
}

/// A text of tokens as they can be left by merges, and of parts of them that nothing should leave.
fn any_raw(r: &mut Rng) -> String {
  const PARTS: [&str; 24] = [
    "a",
    "bc",
    "ä",
    "\u{1f600}",
    "e\u{301}",
    "[1]^",
    "[1]^",
    "[2]^",
    "[3]{level:1}^",
    "[4]",
    "^",
    "|",
    "|",
    "|",
    "|",
    "{bold:true}",
    "{bold}",
    "{italic:true}",
    "{italic}",
    "{level:2}",
    "{glow:1}",
    "{",
    "<",
    "~eq:1}",
  ];
  let parts = (0..r.below(24)).map(|_| PARTS[r.below(PARTS.len())]);
  raw(&parts.collect::<String>())
}

/// Ids of the starts in a text.
fn started(raw: &str) -> Vec<NodeId> {
  let pieces = marked::pieces(raw, super::tail(BLOCK, 0));
  pieces.iter().filter(|p| p.started).map(|p| p.id).collect()
}

/// Whatever a document holds, three devices that edit it and get each other's updates late show what opening it again
/// shows, and in the end the same. An id is only written with a paragraph that is put in as a whole.
#[test]
fn any_text_is_the_same_live_reopened_and_merged() {
  on_threads(600, |seed| {
    let r = &mut Rng(seed);
    let s = any_raw(r);
    let mut devices = [11, 12, 13].map(|client| Device::from_raw(&s, client));
    let mut waiting: [Vec<Vec<u8>>; 3] = Default::default();
    for _ in 0..12 {
      let at = r.below(3);
      let device = &mut devices[at];
      let old = device.shown().clone();
      let ids = |c: &TextContent| c.items.iter().filter_map(id_of).collect::<Vec<_>>();
      let new = edited(r, &old);
      let before = started(&raw_of(&device.docs));
      if let Some(update) = device.edit(&new) {
        let (old, new) = (ids(&old), ids(&new));
        let in_order = |id: &NodeId| {
          new
            .iter()
            .filter(|n| old.contains(n))
            .eq(old.iter().filter(|o| new.contains(o)))
            && old.contains(id)
        };
        for id in started(&raw_of(&device.docs)) {
          let moved = !in_order(&id) && new.contains(&id);
          let emptied = id == super::tail(BLOCK, 0);
          assert!(
            before.contains(&id) || moved || emptied,
            "seed {seed}: {id:?} is written"
          );
        }
        for (to, waiting) in waiting.iter_mut().enumerate() {
          if to != at {
            waiting.push(update.clone());
          }
        }
      }
      let to = r.below(3);
      let n = r.below(waiting[to].len() + 1);
      let now: Vec<_> = waiting[to].drain(..n).collect();
      if r.one_in(2) {
        devices[to].take(&now);
      } else {
        now.chunks(1).for_each(|u| devices[to].take(u));
      }
    }
    for (device, waiting) in devices.iter_mut().zip(&waiting) {
      device.take(waiting);
    }
    let [a, b, c] = &devices;
    assert_eq!(a.shown(), b.shown(), "seed {seed}");
    assert_eq!(a.shown(), c.shown(), "seed {seed}");
  });
}

/// A block does not show its document while none of the updates for it applied. Typing goes on in the document all the
/// same, and nothing is left of an update that failed on the way.
#[test]
fn typing_merges_while_the_block_shows_something_else() {
  let start = |ids: [u128; 3]| {
    let p = |(n, s): (u128, &str)| {
      TextItem::Paragraph(Paragraph {
        id: id(n),
        runs: vec![TextRun::plain(s)],
        ..Default::default()
      })
    };
    TextContent {
      items: ids.into_iter().zip(["one", "two", "three"]).map(p).collect(),
    }
  };
  for ids in [[1, 2, 3], [1, 1, 1], [1, 2, 1]] {
    let start = start(ids);
    // two updates of which the first one gets lost
    let mut other = TextDocs::default();
    let first = other.update(BLOCK, &start, &typed(&start, 1, "?"), 90).unwrap();
    let shown = other.apply(BLOCK, &start, &first).unwrap();
    let second = other.update(BLOCK, &shown, &typed(&shown, 1, "!"), 90).unwrap();
    for (what, before) in [
      ("none", vec![GARBAGE[0].to_vec()]),
      ("half", vec![half_an_update(50)]),
      (
        "half and more",
        vec![half_an_update(50), GARBAGE[1].to_vec(), half_an_update(51)],
      ),
      ("missing", vec![second.clone()]),
      ("missing and half", vec![second.clone(), half_an_update(50)]),
      (
        "missing and half shown",
        vec![second.clone(), half_an_update(50), second.clone(), GARBAGE[0].to_vec()],
      ),
    ] {
      let mut devices = [21, 22].map(|client| {
        let (mut docs, mut now) = (TextDocs::default(), start.clone());
        for u in &before {
          now = docs.apply(BLOCK, &now, u).unwrap_or(now);
        }
        (docs, now, client)
      });
      let ups: Vec<_> = devices
        .iter_mut()
        .zip([(0, " by a"), (2, " by b")])
        .map(|((docs, now, client), (i, s))| {
          let new = typed(now, i, s);
          docs
            .update(BLOCK, now, &new, *client)
            .unwrap_or_else(|| panic!("{ids:?}, {what}: replaced as a whole"))
        })
        .collect();
      let texts = [[0, 1], [1, 0]].map(|order| {
        let (docs, now, _) = &mut devices[order[0]];
        for i in order {
          *now = docs.apply(BLOCK, now, &ups[i]).unwrap();
        }
        now.plain_text()
      });
      println!("{ids:?}, {what}: {:?}", texts[0]);
      for word in ["one by a", "two", "three by b"] {
        assert_eq!(texts[0].matches(word).count(), 1, "{ids:?}, {what}: {texts:?}");
      }
      assert!(!texts[0].contains('Z'), "{ids:?}, {what}: {texts:?}");
      assert_eq!(texts[0], texts[1], "{ids:?}, {what}");
    }
  }
}

/// Nothing of an update that failed half way is in the document: what is typed cannot replace it, or a paragraph
/// with the same id that it put in front.
#[test]
fn a_half_applied_update_does_not_double_what_is_typed() {
  let p = |s: &str| {
    TextItem::Paragraph(Paragraph {
      id: id(1),
      runs: vec![TextRun::plain(s)],
      ..Default::default()
    })
  };
  let start = TextContent {
    items: vec![p("aaa"), p("bbb")],
  };
  // a character of client 50 goes in front, then one inside of it, which fails
  let hidden = raw("[1]^HHH|");
  let mut half = vec![1, 2, 50, 0, 4, 1, 1, b't', hidden.len() as u8];
  half.extend(hidden.as_bytes());
  half.extend([4, 0, 50, 0, 1, b'Q', 0]);
  let mut docs = TextDocs::default();
  let sound = docs.update(BLOCK, &start, &typed(&start, 1, "?"), 60).unwrap();
  assert_eq!(docs.apply(BLOCK, &start, &half), None);
  let now = docs.apply(BLOCK, &start, &sound).unwrap();
  assert_eq!(show(&now), "1:aaa|1':bbb?");
  assert_eq!(docs.apply(BLOCK, &now, &half), None);
  let new = typed(&now, 0, "!");
  let update = docs.update(BLOCK, &now, &new, 61).unwrap();
  assert_eq!(docs.apply(BLOCK, &now, &update).unwrap(), new);
}

/// Two devices that set a field at the same time leave two marks: the last one counts, also for the next change.
#[test]
fn a_field_that_was_set_twice_can_be_changed() {
  let level = |level| {
    move |c: &TextContent| {
      let mut c = c.clone();
      paragraph(&mut c, 0).level = level;
      c
    }
  };
  let twice = "[1]{level:1}{level:2}^ab|";
  assert_eq!(show(&docs(twice).1), "1++:ab");
  assert_eq!(raw_after(twice, level(1)), raw("[1]{level:1}^ab|"));
  assert_eq!(raw_after(twice, level(0)), raw("[1]^ab|"));
  assert_eq!(raw_after(twice, level(3)), raw("[1]{level:3}^ab|"));
  // the rest of the paragraph stays, so that text typed there finds its place
  for got in merged(twice, level(1), |c| typed(c, 0, "x")) {
    assert_eq!(show(&got), "1+:abx");
  }
  for got in merged("[1]^ab|", level(1), level(2)) {
    assert!(["1+:ab", "1++:ab"].contains(&&*show(&got)), "{}", show(&got));
  }
}

/// As both devices leave it that make a word bold at the same time.
#[test]
fn of_marks_that_say_the_same_one_stays() {
  let without_b = |c: &TextContent| {
    let mut c = c.clone();
    for run in &mut paragraph(&mut c, 0).runs {
      run.text = run.text.replace('b', "");
    }
    c
  };
  let after = raw_after("[1]^a{bold:true}b{bold:true}c{bold}d|", without_b);
  assert_eq!(after, raw("[1]^a{bold:true}c{bold}d|"));
}

/// Only another program puts one in. Yrs counts it, so no place behind it is where the text says.
#[test]
fn a_document_with_an_embedded_item_is_read_but_not_edited() {
  let doc = new_doc(1);
  let text = doc.get_or_insert_text(TEXT);
  text.insert(&mut doc.transact_mut(), 0, &raw("[1]^b\u{e4}r|[2]^two|[3]^three|"));
  let (mut docs, mut now) = (TextDocs::default(), TextContent::default());
  let mut updates = vec![doc.transact().encode_state_as_update_v1(&StateVector::default())];
  let mut change = |f: &dyn Fn(&mut yrs::TransactionMut)| {
    let mut txn = doc.transact_mut();
    f(&mut txn);
    updates.push(txn.encode_update_v1());
  };
  change(&|txn| {
    text.insert_embed(txn, 25, yrs::Any::from(true));
  });
  change(&|txn| text.insert(txn, text.len(txn) - 1, "!"));
  change(&|txn| text.insert(txn, 24, "x"));
  // it goes again
  change(&|txn| text.remove_range(txn, 26, 1));
  change(&|txn| text.insert(txn, text.len(txn) - 1, "?"));
  let mut edited = Vec::new();
  for update in &updates {
    now = docs.apply(BLOCK, &now, update).unwrap_or(now);
    assert_eq!(now, docs.docs[&BLOCK].content());
    let new = typed(&now, 0, "1");
    let update = docs.update(BLOCK, &now, &new, 5);
    edited.push(update.is_some());
    if let Some(update) = update {
      let mut docs = docs.clone();
      assert_eq!(docs.apply(BLOCK, &now, &update).unwrap(), new);
    }
  }
  assert_eq!(edited, [true, false, false, false, true, true]);
  assert_eq!(show(&now), "1:xb\u{e4}r|2:two|3:three!?");
}

/// The same while another program goes on writing around such items.
#[test]
fn text_around_embedded_items_is_the_same_live_and_reopened() {
  on_threads(200, |seed| {
    let r = &mut Rng(seed);
    let doc = new_doc(1);
    let text = doc.get_or_insert_text(TEXT);
    text.insert(&mut doc.transact_mut(), 0, &raw("[1]^one|[2]^two|[3]^three|"));
    let (mut docs, mut now) = (TextDocs::default(), TextContent::default());
    let mut update = doc.transact().encode_state_as_update_v1(&StateVector::default());
    let mut embedded = 0;
    for _ in 0..12 {
      now = docs.apply(BLOCK, &now, &update).unwrap_or(now);
      assert_eq!(now, docs.docs[&BLOCK].content(), "seed {seed}");
      let mut txn = doc.transact_mut();
      let len = text.len(&txn) as usize;
      let at = r.below(len + 1) as u32;
      match r.below(3) {
        0 if embedded < 2 => {
          text.insert_embed(&mut txn, at, yrs::Any::from(true));
          embedded += 1;
        }
        1 if len > 0 => text.remove_range(&mut txn, at.min(len as u32 - 1), 1),
        _ => text.insert(&mut txn, at, ["x", "\u{5}", &raw("[9]^nine|")][r.below(3)]),
      }
      update = txn.encode_update_v1();
    }
  });
}
