//! The kept [`TextWriter`] against [`TextDocs::apply`], which reads the whole document back: a store that edits with it
//! has to hold what any device makes of its log, down to the bytes of the documents.

use std::collections::HashMap;
use std::io;

use oxnote_core::{Block, NotebookId, PageId, Paragraph, Point, SectionId, TextRun};
use uuid::Uuid;

use super::*;
use crate::text::TextRef;
use crate::text::is_update;
use crate::text::reading::tests::{GARBAGE, half_an_update};
use crate::text::testing::{Rng, is_linear, on_threads};
use crate::text::tests::{Counts, counted};
use crate::text::waiting::Waiting;
use crate::text::{TextBase, TextId};
use crate::{FileStat, MemoryStorage, Op, Storage, Store};

const PAGES: [PageId; 2] = [PageId(Uuid::from_u128(1)), PageId(Uuid::from_u128(2))];
const BLOCKS: [BlockId; 3] = [
  BlockId(Uuid::from_u128(11)),
  BlockId(Uuid::from_u128(12)),
  BlockId(Uuid::from_u128(13)),
];

/// A folder whose next append can fail, with this many percent of it written.
#[derive(Clone, Default)]
struct Folder {
  files: MemoryStorage,
  fail: Option<usize>,
}

impl Storage for Folder {
  fn list(&self, dir: &str) -> io::Result<Vec<String>> {
    self.files.list(dir)
  }
  fn read_from(&self, path: &str, offset: u64) -> io::Result<Option<Vec<u8>>> {
    self.files.read_from(path, offset)
  }
  fn len(&self, path: &str) -> io::Result<Option<u64>> {
    self.files.len(path)
  }
  fn stat(&self, path: &str) -> io::Result<Option<FileStat>> {
    self.files.stat(path)
  }
  fn append(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    let Some(percent) = self.fail.take() else {
      return self.files.append(path, data);
    };
    self.files.append(path, &data[..data.len() * percent / 100])?;
    Err(io::Error::other("disk full"))
  }
  fn create_new(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    self.files.create_new(path, data)
  }
  fn replace(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    self.files.replace(path, data)
  }
  fn rename(&mut self, from: &str, to: &str) -> io::Result<()> {
    self.files.rename(from, to)
  }
  fn remove(&mut self, path: &str) -> io::Result<()> {
    self.files.remove(path)
  }
}

type Notes = Store<Folder, MemoryStorage>;

fn device(n: u128) -> Uuid {
  Uuid::from_u128(0xd0 + n)
}

pub(in crate::text) fn paragraph(runs: Vec<TextRun>) -> TextItem {
  TextItem::Paragraph(Paragraph {
    id: NodeId::new(),
    runs,
    ..Default::default()
  })
}

/// Characters of one to four bytes, some of which start or end with the same bytes, and some that only show together.
const PIECES: [&str; 14] = [
  "a",
  "b",
  "ab ",
  "ä",
  "ö",
  "a\u{308}",
  "\u{308}",
  "é",
  "€",
  "😀",
  "😁",
  "👨\u{200d}👩\u{200d}👧",
  "\u{200d}",
  "👍🏽",
];

fn run(r: &mut Rng) -> TextRun {
  let mut run = TextRun::plain(
    (0..1 + r.below(3))
      .map(|_| PIECES[r.below(PIECES.len())])
      .collect::<String>(),
  );
  run.style.bold = r.one_in(3);
  run.style.italic = r.one_in(4);
  run
}

pub(in crate::text) fn text(r: &mut Rng, paragraphs: usize) -> TextContent {
  let items = (0..paragraphs).map(|_| paragraph((0..r.below(4)).map(|_| run(r)).collect()));
  TextContent { items: items.collect() }
}

/// What one commit of a text box can do, in one to three places.
pub(in crate::text) fn edited(r: &mut Rng, text: &TextContent) -> TextContent {
  let mut items = text.items.clone();
  for _ in 0..1 + r.below(3) {
    let at = r.below(items.len() + 1);
    match r.below(8) {
      0 => items.insert(at, paragraph((0..r.below(3)).map(|_| run(r)).collect())),
      1 if at < items.len() => drop(items.remove(at)),
      2 if at < items.len() => {
        let moved = items.remove(at);
        let to = r.below(items.len() + 1);
        items.insert(to, moved);
      }
      3 if at + 1 < items.len() => {
        // joins two paragraphs
        if let (TextItem::Paragraph(p), TextItem::Paragraph(q)) = (items.remove(at + 1), &mut items[at]) {
          q.runs.extend(p.runs);
        }
      }
      _ => {
        let Some(TextItem::Paragraph(p)) = items.get_mut(at) else {
          continue;
        };
        match r.below(6) {
          0 => p.level = r.below(3) as u8,
          1 => p.runs.push(run(r)),
          2 if !p.runs.is_empty() => {
            let i = r.below(p.runs.len());
            p.runs[i].style.bold ^= true;
          }
          _ => {
            let Some(run) = p.runs.first_mut() else { continue };
            let chars: Vec<char> = run.text.chars().collect();
            let from = r.below(chars.len() + 1);
            let to = from + r.below(chars.len() - from + 1).min(2);
            let new = if r.one_in(3) { "" } else { PIECES[r.below(PIECES.len())] };
            run.text = chars[..from].iter().chain(&chars[to..]).collect();
            let byte = chars[..from].iter().map(|c| c.len_utf8()).sum();
            run.text.insert_str(byte, new);
          }
        }
      }
    }
  }
  TextContent { items }
}

fn new_notes(r: &mut Rng) -> Notes {
  let mut store = Store::create(Folder::default(), NotebookId::new(), device(0))
    .unwrap()
    .with_cache(MemoryStorage::new());
  let section = SectionId::new();
  let mut ops = vec![Op::CreateSection {
    id: section,
    parent: None,
    pos: "a".into(),
    name: "s".into(),
    color: None,
  }];
  ops.extend(PAGES.map(|id| Op::CreatePage {
    id,
    section,
    pos: "a".into(),
    title: "p".into(),
    level: 0,
    created_ms: None,
    modified_ms: None,
    author: None,
    background: None,
  }));
  for (i, id) in BLOCKS.into_iter().enumerate() {
    // one of them long enough for `WriterSlot::prepare`
    let len = if i == 0 { LONG_TEXT / 2 } else { 1 + r.below(12) };
    let mut block = Block::new(Point::new(0.0, 0.0), BlockContent::Text(text(r, len)));
    block.id = id;
    ops.push(Op::CreateBlock {
      page: PAGES[i % 2],
      pos: "a".into(),
      block,
    });
  }
  store.apply(ops, 0).unwrap();
  store
}

/// Every text and its document: as shown, its id, encoded.
type Texts = Vec<(BlockId, TextContent, Option<(TextId, Vec<u8>)>)>;

fn text_id(store: &mut Notes, id: BlockId) -> Option<TextId> {
  let page = store.load_block(id).unwrap()?;
  store.page_data(page).unwrap().texts.id(id)
}

fn texts(store: &mut Notes) -> Texts {
  let mut out = Vec::new();
  for id in BLOCKS {
    let Some(page) = store.load_block(id).unwrap() else {
      continue;
    };
    let page = store.page_data(page).unwrap();
    let BlockContent::Text(text) = &page.blocks[&id].block.content else {
      panic!("not a text");
    };
    let text = text.clone();
    let doc = page
      .texts
      .docs
      .get(&id)
      .map(|d| (page.texts.id(id).unwrap(), d.saved().state));
    out.push((id, text, doc));
  }
  out
}

/// `state` with its blocks as long as they can be. Yrs cuts one to put something there, and if that goes elsewhere in the
/// end, whether it joins them again depends on what else is in the transaction.
fn joined(state: &[u8]) -> Vec<u8> {
  let doc = new_doc(1);
  let mut txn = doc.transact_mut();
  txn.apply_update(Update::decode_v1(state).unwrap()).unwrap();
  drop(txn);
  let txn = doc.transact();
  txn.encode_state_as_update_v1(&StateVector::default())
}

/// Says what differs, without printing whole texts.
fn check(a: &Texts, b: &Texts, at: &str) {
  assert_eq!(a.len(), b.len(), "{at}: blocks");
  for (x, y) in a.iter().zip(b) {
    let at = format!("{at}, block {}", x.0.0.as_u128());
    for (i, (p, q)) in x.1.items.iter().zip(&y.1.items).enumerate() {
      assert_eq!(p, q, "{at}, paragraph {i}");
    }
    assert_eq!(x.1.items.len(), y.1.items.len(), "{at}: paragraphs");
    let id = |t: &(BlockId, TextContent, Option<(TextId, Vec<u8>)>)| t.2.as_ref().map(|d| d.0);
    assert_eq!(id(x), id(y), "{at}: text id");
    let same = match (&x.2, &y.2) {
      (Some((_, p)), Some((_, q))) => p == q || joined(p) == joined(q),
      (p, q) => p == q,
    };
    assert!(same, "{at}: encoded documents");
  }
}

/// What a device makes of the log that never saw the edits being made.
fn replayed(store: &Notes) -> Texts {
  let folder = Folder {
    files: store.storage().files.clone(),
    fail: None,
  };
  texts(&mut Store::open(folder, device(9)).unwrap().with_cache(MemoryStorage::new()))
}

fn shown(store: &mut Notes, id: BlockId) -> TextContent {
  match store.block(id).unwrap().unwrap().block.content {
    BlockContent::Text(text) => text,
    _ => panic!("not a text"),
  }
}

fn same_text(a: &TextContent, b: &TextContent) -> bool {
  marked::same_items(&a.items, &b.items)
}

fn send(from: &Notes, to: &mut Notes) {
  for (path, data) in from.storage().files.files() {
    let files = &mut to.storage_mut().files;
    if files.files().get(path).is_none_or(|d| d.len() < data.len()) {
      files.put(path, data.clone());
    }
  }
  to.refresh().unwrap();
}

/// Edits with `store`, whose folder may fail.
fn edit_block(r: &mut Rng, store: &mut Notes, id: BlockId, may_fail: bool) {
  let old = shown(store, id);
  if r.one_in(4) {
    store.prepare_text_update(id);
  }
  if r.one_in(3) {
    // an edit that is worked out and never written
    let _ = store.text_update(id, &edited(r, &old)).unwrap();
  }
  let new = edited(r, &old);
  store.prepare_edit().unwrap();
  let Some(op) = store.text_update(id, &new).unwrap() else {
    return;
  };
  if may_fail && r.one_in(4) {
    let before = texts(store);
    store.storage_mut().fail = Some([0, 50, 100][r.below(3)]);
    assert!(store.apply_prepared(vec![op], 0).is_err());
    check(&texts(store), &before, "a failed edit");
    if r.one_in(2) {
      store.prepare_edit().unwrap();
    } else {
      store.refresh().unwrap();
      store.prepare_edit().unwrap();
    }
    return;
  }
  store.apply_prepared(vec![op], 0).unwrap();
  let now = shown(store, id);
  assert!(same_text(&now, &new), "typed {new:?}, got {now:?}");
}

fn round(seed: u64, steps: usize) {
  let mut r = Rng(seed);
  let r = &mut r;
  let mut a = new_notes(r);
  let mut b = {
    let folder = a.storage().clone();
    Store::open(folder, device(1)).unwrap().with_cache(MemoryStorage::new())
  };
  let mut id = BLOCKS[0];
  for step in 0..steps {
    if r.one_in(4) {
      id = BLOCKS[r.below(3)];
    }
    match r.below(18) {
      0 => {
        edit_block(r, &mut b, id, false);
        if r.one_in(2) {
          send(&b, &mut a);
        }
      }
      1 => send(&a, &mut b),
      2 => send(&b, &mut a),
      3 => {
        // moves every page but one out of memory
        a.set_page_cache_limit(1);
        a.pin_page(Some(PAGES[r.below(2)])).unwrap();
        a.set_page_cache_limit(usize::MAX);
      }
      4 => drop(a.write_snapshot().unwrap()),
      5 => {
        let (folder, cache) = (a.storage().clone(), a.cache().unwrap().clone());
        let cache = if r.one_in(2) { cache } else { MemoryStorage::new() };
        a = Store::open_with_cache(folder, cache, device(0)).unwrap();
      }
      6 => {
        let content = r.one_in(2).then(|| BlockContent::Text(text(r, 5)));
        let op = Op::UpdateBlock {
          id,
          position: Some(Point::new(r.below(9) as f32, 0.0)),
          size: None,
          anchor: None,
          pos: None,
          content,
        };
        a.apply(vec![op], 0).unwrap();
      }
      7 => {
        let mut block = Block::new(Point::new(0.0, 0.0), BlockContent::Text(shown(&mut a, id)));
        block.id = id;
        let page = PAGES[r.below(2)];
        let pos = "a".into();
        a.apply(vec![Op::CreateBlock { page, pos, block }], 0).unwrap();
      }
      // what comes next may be about another block, or change this one
      8 => a.prepare_text_update(id),
      9 => {
        let update = GARBAGE[r.below(GARBAGE.len())].to_vec();
        let text = text_id(&mut a, id).unwrap();
        // from another device: this one writes none
        let op = Op::TextUpdate {
          text: TextRef { block: id, id: text },
          update,
        };
        let op = serde_json::to_string(&op).unwrap();
        let n = step + 1;
        let line = format!("{{\"seq\":{n},\"clock\":{},\"time\":0,\"op\":{op}}}\n", n * 1000);
        let path = format!("log/{}/{step:08}.jsonl", device(8));
        a.storage_mut().files.put(&path, line.into_bytes());
        a.refresh().unwrap();
      }
      _ => edit_block(r, &mut a, id, true),
    }
    check(&texts(&mut a), &replayed(&a), &format!("seed {seed}, step {step}"));
  }
  for _ in 0..2 {
    send(&a, &mut b);
    send(&b, &mut a);
  }
  check(&texts(&mut a), &texts(&mut b), &format!("seed {seed}, two devices"));
  check(&texts(&mut a), &replayed(&a), &format!("seed {seed}, end"));
}

#[test]
fn edits_with_a_kept_writer_are_what_the_log_says() {
  on_threads(24, |seed| round(seed, 40));
}

/// Two devices that edit at the same time, with updates in between that do not apply or only in part.
fn history(r: &mut Rng, steps: usize) -> MemoryStorage {
  let mut a = new_notes(r);
  let folder = a.storage().clone();
  let mut b = Store::open(folder, device(1)).unwrap().with_cache(MemoryStorage::new());
  for _ in 0..steps {
    let (from, to) = if r.one_in(3) {
      (&mut b, &mut a)
    } else {
      (&mut a, &mut b)
    };
    let id = BLOCKS[r.below(6).min(2)];
    let op = match r.below(20) {
      0 => {
        send(from, to);
        continue;
      }
      1..=3 => {
        let update = match r.below(4) {
          0 => half_an_update(20 + r.below(100) as u8),
          _ => GARBAGE[r.below(GARBAGE.len())].to_vec(),
        };
        text_id(from, id).map(|text| Op::TextUpdate {
          text: TextRef { block: id, id: text },
          update,
        })
      }
      4 => Some(Op::UpdateBlock {
        id,
        position: Some(Point::new(r.below(9) as f32, 0.0)),
        size: None,
        anchor: None,
        pos: None,
        content: r.one_in(3).then(|| BlockContent::Text(text(r, 5))),
      }),
      5 => {
        let mut block = Block::new(Point::new(0.0, 0.0), BlockContent::Text(text(r, 5)));
        block.id = id;
        let page = PAGES[r.below(2)];
        let pos = "a".into();
        Some(Op::CreateBlock { page, pos, block })
      }
      6 if r.one_in(8) => Some(Op::DeleteBlock { id }),
      _ => from.block(id).unwrap().and_then(|b| {
        let BlockContent::Text(old) = b.block.content else {
          panic!("not a text");
        };
        from.text_update(id, &edited(r, &old)).unwrap()
      }),
    };
    // a line with one that cannot be read is skipped as a whole
    let readable = |op: &Op| !matches!(op, Op::TextUpdate { update, .. } if !is_update(update));
    from.apply(op.into_iter().filter(readable).collect(), 0).unwrap();
  }
  send(&a, &mut b);
  b.storage().files.clone()
}

/// The log lines of all devices in the order in which they apply, with their paths.
fn lines(log: &MemoryStorage) -> Vec<(String, Vec<u8>)> {
  let mut out = Vec::new();
  for (path, data) in log.files().iter().filter(|(p, _)| p.starts_with("log/")) {
    for line in data.split_inclusive(|b| *b == b'\n') {
      let op: crate::Envelope = serde_json::from_slice(line).unwrap();
      out.push(((op.clock, path.clone(), op.seq), line.to_vec()));
    }
  }
  out.sort();
  out.into_iter().map(|((_, path, _), line)| (path, line)).collect()
}

/// Runs of updates are read once, but nothing between them may see a text without them.
#[test]
fn a_log_gives_the_same_op_by_op_and_at_once() {
  on_threads(100, |seed| {
    let r = &mut Rng(seed);
    let log = history(r, 60);
    let lines = lines(&log);
    let empty = || {
      let mut files = MemoryStorage::new();
      for (path, data) in log.files().iter().filter(|(p, _)| !p.starts_with("log/")) {
        files.put(path, data.clone());
      }
      let folder = Folder { files, fail: None };
      Store::open(folder, device(9)).unwrap().with_cache(MemoryStorage::new())
    };
    let feed = |store: &mut Notes, lines: &[(String, Vec<u8>)]| {
      for (path, line) in lines {
        store.storage_mut().files.append(path, line).unwrap();
      }
      assert_eq!(store.refresh().unwrap(), lines.len());
    };
    let (mut one, mut runs, mut all) = (empty(), empty(), empty());
    let mut rest = &lines[..];
    while !rest.is_empty() {
      let (now, later) = rest.split_at((1 + r.below(12)).min(rest.len()));
      now.iter().for_each(|line| feed(&mut one, std::slice::from_ref(line)));
      feed(&mut runs, now);
      let at = format!("seed {seed}, {} ops left", later.len());
      check(&texts(&mut runs), &texts(&mut one), &at);
      if r.one_in(6) {
        runs.set_page_cache_limit(1);
        runs.set_page_cache_limit(usize::MAX);
      }
      rest = later;
    }
    feed(&mut all, &lines);
    let opened = Folder {
      files: log.clone(),
      fail: None,
    };
    let mut opened = Store::open(opened, device(9)).unwrap().with_cache(MemoryStorage::new());
    let (texts_of_one, status) = (texts(&mut one), one.sync_status());
    for (store, how) in [(&mut runs, "in runs"), (&mut all, "at once"), (&mut opened, "opened")] {
      check(&texts(store), &texts_of_one, &format!("seed {seed}, {how}"));
      let now = store.sync_status();
      assert_eq!(now.conflict_count, status.conflict_count, "seed {seed}, {how}");
      assert_eq!(now.conflicts, status.conflicts, "seed {seed}, {how}");
    }
  });
}

/// Opening and refreshing read a text once for all updates that follow each other.
#[test]
fn a_run_of_updates_in_the_log_is_read_once() {
  let r = &mut Rng(3);
  let mut store = new_notes(r);
  let folder = store.storage().clone();
  let mut other = Store::open(folder, device(1)).unwrap().with_cache(MemoryStorage::new());
  let work = |c: Counts| (c.encoded, c.read);
  let mut type_and_send = |n: usize, other: &mut Notes| {
    for i in 0..n {
      append(&mut store, BLOCKS[i % 2], "x");
    }
    work(counted(|| send(&store, other)).1)
  };
  assert_eq!(type_and_send(100, &mut other), (2, 2));
  assert_eq!(type_and_send(20, &mut other), (0, 2));
  // one update: only the paragraph it changes
  assert_eq!(type_and_send(1, &mut other), (0, 0));
  let folder = other.storage().clone();
  let opened = counted(|| Store::open(folder, device(9)).unwrap()).1;
  assert_eq!(work(opened), (2, 2));
}

/// The same updates give the same document, whether they came one by one or as a saved document in between.
#[test]
fn a_saved_document_goes_on_like_the_live_one() {
  let id = BLOCKS[1];
  for seed in 0..80 {
    let r = &mut Rng(1000 + seed);
    let mut now = text(r, 6);
    let mut as_saved = now.clone();
    let (mut live, mut saved) = (TextDocs::default(), TextDocs::default());
    for step in 0..40 {
      let new = edited(r, &now);
      let Some(update) = live.update(id, &now, &new, 5 + step / 7) else {
        continue;
      };
      if r.one_in(3) {
        saved = TextDocs::from_saved(saved.to_saved());
      }
      now = live.apply(id, &now, &update).unwrap();
      as_saved = saved.apply(id, &as_saved, &update).unwrap();
      assert!(same_text(&now, &new), "seed {seed}, step {step}");
      assert_eq!(now, as_saved, "seed {seed}, step {step}");
      let state = |docs: &TextDocs| docs.docs[&id].saved().state;
      assert!(
        state(&live) == state(&saved),
        "seed {seed}, step {step}: encoded documents"
      );
    }
  }
}

/// The first edit reads all of the text, the next ones only what they change.
#[test]
fn the_next_edit_of_a_long_text_takes_what_it_changes() {
  let r = &mut Rng(1);
  let mut store = new_notes(r);
  let id = BLOCKS[0];
  let mut edit = |places: &[usize], failing: bool| {
    let mut new = shown(&mut store, id);
    for i in places {
      if let TextItem::Paragraph(p) = &mut new.items[*i] {
        p.runs.push(TextRun::plain("x"));
      }
    }
    store.prepare_edit().unwrap();
    let (_, counts) = counted(|| {
      let op = store.text_update(id, &new).unwrap().unwrap();
      store.storage_mut().fail = failing.then_some(0);
      assert_eq!(store.apply_prepared(vec![op], 0).is_err(), failing);
    });
    counts
  };
  let first = edit(&[7], false);
  assert!(first.flattened >= LONG_TEXT / 2, "{first:?}");
  for places in [&[7][..], &[8], &[200], &[0, 100, 249]] {
    let expected = Counts {
      encoded: 0,
      read: 0,
      flattened: 2 * places.len(),
      ranges: places.len(),
      tried: 0,
      freed: 0,
    };
    assert_eq!(edit(places, false), expected);
  }
  edit(&[3], true);
  assert_eq!(edit(&[3], false).encoded, 1, "the writer holds an edit that failed");
  assert_eq!(edit(&[3], false).encoded, 0);
}

/// `count` paragraphs of `size` bytes, and what the commit that makes `change` in each of them counts and takes, in ms.
fn many_changes(size: usize, count: usize, change: impl Fn(&str) -> String) -> (Counts, f64) {
  let mut store = new_notes(&mut Rng(1));
  let id = BLOCKS[0];
  let mut r = Rng(2);
  let mut text = || -> String { (0..size / 8).map(|_| format!("{:07} ", r.below(10_000_000))).collect() };
  let runs: Vec<_> = (0..count).map(|_| text()).collect();
  let content = |change: &dyn Fn(&str) -> String| TextContent {
    items: (1..)
      .zip(&runs)
      .map(|(n, text)| {
        TextItem::Paragraph(Paragraph {
          id: NodeId(Uuid::from_u128(n)),
          runs: vec![TextRun::plain(change(text))],
          ..Default::default()
        })
      })
      .collect(),
  };
  let op = Op::UpdateBlock {
    id,
    position: None,
    size: None,
    anchor: None,
    pos: None,
    content: Some(BlockContent::Text(content(&str::to_string))),
  };
  store.apply(vec![op], 0).unwrap();
  let new = content(&change);
  let t = std::time::Instant::now();
  let ((), counts) = counted(|| {
    let op = store.text_update(id, &new).unwrap().unwrap();
    store.apply(vec![op], 0).unwrap();
  });
  let time = t.elapsed().as_secs_f64() * 1000.0;
  assert!(same_text(&shown(&mut store, id), &new));
  (counts, time)
}

/// In about each 16th word.
fn each(text: &str) -> String {
  text.replace("77", "x")
}

/// A letter for another one each `n` bytes.
fn each_bytes(text: &str, n: usize) -> String {
  let mut out = text.to_string();
  for at in (n / 2..text.len()).step_by(n) {
    out.replace_range(at..at + 1, "x");
  }
  out
}

/// (M12-3) However many places change, a commit takes the text apart in a few beside the one in each paragraph: each
/// place costs a copy of what is behind it, here and on every other device.
#[test]
fn a_commit_writes_a_limited_number_of_ranges() {
  let words = |text: &str| {
    let word = |(i, w)| if i % 60 == 30 { "another" } else { w };
    text.split(' ').enumerate().map(word).collect::<Vec<_>>().join(" ")
  };
  type Change<'a> = &'a dyn Fn(&str) -> String;
  let letters: Change = &|text| each_bytes(text, 270);
  for (size, count, change) in [
    (8000, 1, &each as Change),
    (16_000, 1, &each),
    (200_000, 1, &each),
    (480, 20, &each),
    (480, 400, &each),
    // stretches that are long, but not long enough to pay for themselves
    (2700, 75, letters),
    (2700, 370, letters),
    (200_000, 1, letters),
    (2000, 100, &words),
    (2000, 500, &words),
    (5000, 200, &words),
  ] {
    let ranges = many_changes(size, count, change).0.ranges;
    assert!(
      (count..=count + 50).contains(&ranges),
      "{ranges} in {count} of {size} bytes"
    );
  }
  // what is ordinary has a range for each place, wherever it is
  let ten = |text: &str| {
    let mut out = text.to_string();
    for n in (0..10).rev() {
      out.insert_str(8 * (n + 1), "new ");
    }
    out
  };
  for size in [100, 4000, 200_000] {
    assert_eq!(many_changes(size, 1, ten).0.ranges, 10);
  }
  // the long middle of a paragraph stays in all of them
  let ends = |text: &str| format!("new {}end", &text[4..]);
  assert!((800..=810).contains(&many_changes(480, 400, ends).0.ranges));
}

/// All of a commit, not only the comparison (`large_texts_take_linear_time`). What Yrs copies for each range is too fast
/// to show here: that is what the number of ranges is counted for.
#[test]
fn many_changes_take_linear_time() {
  assert!(is_linear(25_000, |n| many_changes(n, 1, each).1));
  assert!(is_linear(50, |n| many_changes(480, n, each).1));
}

fn append(store: &mut Notes, id: BlockId, typed: &str) {
  let mut new = shown(store, id);
  if let TextItem::Paragraph(p) = &mut new.items[0] {
    p.runs.push(TextRun::plain(typed));
  }
  let op = store.text_update(id, &new).unwrap().unwrap();
  store.apply(vec![op], 0).unwrap();
  assert!(same_text(&shown(store, id), &new));
}

/// Notes whose first two texts are long, the first one just edited, and what another device has of them.
fn two_long_texts() -> (Notes, Notes) {
  let r = &mut Rng(1);
  let mut store = new_notes(r);
  let content = Some(BlockContent::Text(text(r, LONG_TEXT)));
  let op = Op::UpdateBlock {
    id: BLOCKS[1],
    position: None,
    size: None,
    anchor: None,
    pos: None,
    content,
  };
  store.apply(vec![op], 0).unwrap();
  append(&mut store, BLOCKS[0], "a");
  let other = Store::open(store.storage().clone(), device(1)).unwrap();
  (store, other.with_cache(MemoryStorage::new()))
}

/// Whatever makes the kept documents of a long text useless, they are not freed where the user waits for it.
#[test]
fn a_long_text_is_freed_on_another_thread() {
  type Step = fn(&mut Notes);
  let steps: [(&str, Step); 7] = [
    ("a key in another long text", |s| s.prepare_text_update(BLOCKS[1])),
    ("an edit of it without a key before", |s| append(s, BLOCKS[1], "b")),
    ("an edit of a short text", |s| append(s, BLOCKS[2], "b")),
    ("its page leaves memory", |s| {
      s.set_page_cache_limit(1);
      s.pin_page(Some(PAGES[1])).unwrap();
      assert_eq!(s.loaded_page_count(), 1);
    }),
    ("a key after an edit of another device", |s| {
      s.refresh().unwrap();
      s.prepare_text_update(BLOCKS[0]);
    }),
    ("an edit after an edit of another device", |s| {
      s.refresh().unwrap();
      append(s, BLOCKS[0], "b");
    }),
    ("the notebook is closed", |s| {
      let empty = Store::create(Folder::default(), NotebookId::new(), device(0)).unwrap();
      *s = empty.with_cache(MemoryStorage::new());
    }),
  ];
  let mut here = Vec::new();
  for (name, step) in steps {
    let (mut store, mut other) = two_long_texts();
    append(&mut other, BLOCKS[0], "c");
    for (path, data) in other.storage().files.files() {
      if path.contains(&device(1).to_string()) {
        store.storage_mut().files.put(path, data.clone());
      }
    }
    let ((), counts) = counted(|| step(&mut store));
    if counts.freed > 0 {
      here.push(name);
    }
  }
  assert!(here.is_empty(), "freed where it is waited for: {here:?}");
}

fn stored(text: TextContent) -> Arc<BlockState> {
  let mut block = Block::new(Point::ZERO, BlockContent::Text(text));
  block.id = BLOCKS[0];
  Arc::new(BlockState {
    page: PAGES[0],
    pos: "a".into(),
    block,
  })
}

/// A writer that is made ahead can fail to be: the edit makes its own then.
#[test]
fn an_edit_does_without_the_writer_made_ahead() {
  let mut r = Rng(1);
  let old = text(&mut r, 6);
  let mut new = old.clone();
  new.items.insert(2, paragraph(vec![run(&mut r)]));
  let block = stored(old.clone());
  let threads: [fn() -> Option<TextWriter>; 2] = [|| None, || panic!("expected in this test")];
  for thread in threads {
    let mut docs = TextDocs::default();
    let mut slot = WriterSlot::Making(Arc::clone(&block), std::thread::spawn(thread));
    let update = docs.update_with(&mut slot, &block, &new, 5).unwrap();
    let mut now = Arc::clone(&block);
    assert!(docs.apply_own(&mut slot, &mut now, &update));
    let mut plain = TextDocs::default();
    let expected = plain.apply(BLOCKS[0], &old, &update).unwrap();
    assert_eq!(now.block.content, BlockContent::Text(expected));
  }
}

/// An update that does not apply after all, whether it is refused or panics, leaves document and text as typed.
#[test]
fn a_failed_own_update_loses_nothing() {
  let mut r = Rng(1);
  let mut refused = [0; 2];
  for n in 0..200 {
    let mut block = stored(text(&mut r, 6));
    let (mut docs, mut slot) = (TextDocs::default(), WriterSlot::default());
    for step in 0..3 {
      let BlockContent::Text(old) = &block.block.content else {
        panic!("not a text");
      };
      let new = edited(&mut r, old);
      let Some(mut update) = docs.update_with(&mut slot, &block, &new, 5) else {
        continue;
      };
      if step == 1 {
        let panics = loop {
          update = (0..r.below(64)).map(|_| r.below(256) as u8).collect();
          let applied = std::panic::catch_unwind(|| {
            let update = Update::decode_v1(&update).ok()?;
            new_doc(9).transact_mut().apply_update(update).ok()
          });
          if !matches!(applied, Ok(Some(()))) {
            break applied.is_err();
          }
        };
        refused[usize::from(panics)] += 1;
        let WriterSlot::Ready(w) = &mut slot else {
          panic!("no writer")
        };
        w.edit.as_mut().unwrap().edited.update = update.clone();
      }
      let own = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        docs.apply_own(&mut slot, &mut block, &update)
      }));
      assert!(own.is_ok_and(|own| own), "text {n}, step {step}");
      let BlockContent::Text(now) = &block.block.content else {
        panic!("not a text");
      };
      assert!(same_text(now, &new), "text {n}, step {step}");
      assert_eq!(&docs.docs[&BLOCKS[0]].content(), now, "text {n}, step {step}");
    }
  }
  assert!(refused[0] > 0, "{refused:?}");
  if cfg!(debug_assertions) {
    assert!(refused[1] > 0, "{refused:?}");
  }
}

/// Two documents with the same updates can differ in where Yrs cuts its items, if one was loaded while an update was
/// missing: this is what they hold apart from that.
fn without_cuts(mut texts: Texts) -> Texts {
  for (_, state) in texts.iter_mut().filter_map(|t| t.2.as_mut()) {
    let update = Update::decode_v1(state).unwrap();
    let (known, deleted) = (update.state_vector(), format!("{:?}", update.delete_set()));
    let known: std::collections::BTreeMap<_, _> = known.iter().map(|(c, n)| (c.get(), *n)).collect();
    let doc = new_doc(7);
    doc.transact_mut().apply_update(update).unwrap();
    *state = format!("{} {known:?} {deleted}", crate::text::raw(&doc)).into_bytes();
  }
  texts
}

/// Updates that are there and could be applied, but are not.
fn left_out(store: &mut Notes) -> bool {
  BLOCKS.into_iter().any(|id| {
    let page = store.load_block(id).unwrap().unwrap();
    let Some(doc) = store.page_data(page).unwrap().texts.docs.get(&id) else {
      return false;
    };
    doc.waiting.updates().iter().any(|update| {
      let copy = TextDoc::clone(doc);
      let mut txn = copy.doc.transact_mut();
      txn.apply_update(Update::decode_v1(update).unwrap()).unwrap();
      let changed = !txn.insert_set().is_empty() || !txn.delete_set().is_empty();
      changed && txn.store().pending_update().is_none()
    })
  })
}

fn add_files<'a>(from: impl IntoIterator<Item = (&'a String, &'a Vec<u8>)>, to: &mut Notes) {
  for (path, data) in from {
    let files = &mut to.storage_mut().files;
    if files.files().get(path).is_none_or(|d| d.len() < data.len()) {
      files.put(path, data.clone());
    }
  }
}

/// Three devices write, and a fourth one, which types as well, gets their segments in any order, some in part first,
/// and some go again for a while. It shows what a store shows that is opened then, with a snapshot or without.
fn late_segments(seed: u64) {
  let r = &mut Rng(seed);
  let mut writers = vec![new_notes(r)];
  for n in 1..3 {
    let folder = writers[0].storage().clone();
    writers.push(Store::open(folder, device(n)).unwrap().with_cache(MemoryStorage::new()));
  }
  let start = writers[0].storage().clone();
  for w in &mut writers {
    w.set_segment_limit(200 + r.below(1500) as u64);
  }
  for _ in 0..30 {
    let at = r.below(3);
    if r.one_in(2) {
      let from = writers[r.below(3)].storage().files.clone();
      add_files(from.files(), &mut writers[at]);
      writers[at].refresh().unwrap();
    }
    let id = BLOCKS[1 + r.below(2)];
    edit_block(r, &mut writers[at], id, false);
  }
  let mut late: Vec<(String, Vec<u8>)> = Vec::new();
  for w in &writers {
    let own = format!("log/{}/", w.device());
    for (path, data) in w.storage().files.files().iter().filter(|(p, _)| p.starts_with(&own)) {
      if start.files.files().get(path) == Some(data) {
        continue;
      }
      if r.one_in(3) {
        late.push((path.clone(), data[..r.below(data.len())].to_vec()));
      }
      late.push((path.clone(), data.clone()));
    }
  }
  for i in (1..late.len()).rev() {
    late.swap(i, r.below(i + 1));
  }

  let mut store = Store::open(start, device(8)).unwrap().with_cache(MemoryStorage::new());
  let id = BLOCKS[1];
  let mut open_box = None;
  let mut away: Vec<(String, Vec<u8>)> = Vec::new();
  while let Some((path, data)) = late.pop().or_else(|| away.pop()) {
    let goes = !late.is_empty() && r.one_in(5);
    add_files([(&path, &data)], &mut store);
    if !goes && r.one_in(3) {
      continue;
    }
    store.refresh().unwrap();
    let at = format!("seed {seed}, {} segments left", late.len());
    assert!(!left_out(&mut store), "{at}: something is left out");
    let expected = without_cuts(replayed(&store));
    // what was read of a file stays when it goes
    if away.is_empty() {
      check(&without_cuts(texts(&mut store)), &expected, &at);
    }
    if r.one_in(4) {
      store.write_snapshot().unwrap();
      let (folder, cache) = (store.storage().clone(), store.cache().unwrap().clone());
      store = Store::open_with_cache(folder, cache, store.device()).unwrap();
      assert!(!left_out(&mut store), "{at}: something is left out after a restart");
      check(&without_cuts(texts(&mut store)), &expected, &format!("{at}, restarted"));
    }
    // a box stays open while the text changes below it, and can then have more than the store
    open_box = match open_box.take() {
      Some(base) => store.rebase_text(id, &base, base.content()).unwrap(),
      None => store.text_base(id).unwrap(),
    };
    if r.one_in(6)
      && let Some(base) = open_box.take()
    {
      let new = edited(r, base.content());
      let ops = store.text_update_from(id, &base, &new).unwrap();
      store.apply(ops, 0).unwrap();
    }
    if goes {
      let files = &mut store.storage_mut().files;
      let data = files.files()[&path].clone();
      files.remove(&path).unwrap();
      away.push((path, data));
    }
  }
  store.refresh().unwrap();
  let end = format!("seed {seed}, all there");
  check(&without_cuts(texts(&mut store)), &without_cuts(replayed(&store)), &end);
  for id in BLOCKS {
    let page = store.load_block(id).unwrap().unwrap();
    let doc = store.page_data(page).unwrap().texts.docs.get(&id);
    assert!(!doc.is_some_and(|d| d.is_missing_updates()), "{end}: something waits");
  }
}

#[test]
fn segments_in_any_order_give_what_a_reopened_store_shows() {
  on_threads(100, late_segments);
}

/// The characters that an update brings, by client and number, if they are ASCII and not deleted yet. Yrs only gives
/// them out as text for debugging: `(<client#number>, len: 2, origin-l: .., origin-r: ..: 'ab')`.
fn characters(update: &[u8]) -> Vec<((u64, u32), char)> {
  let text = format!("{:?}", Update::decode_v1(update).unwrap());
  let mut out = Vec::new();
  for item in text.split("(<").skip(1) {
    let (id, rest) = item.split_once(">, len: ").unwrap();
    let (client, number) = id.split_once('#').unwrap();
    let (client, number): (u64, u32) = (client.parse().unwrap(), number.parse().unwrap());
    let len: usize = rest[..rest.find(|c: char| !c.is_ascii_digit()).unwrap()]
      .parse()
      .unwrap();
    if let Some((_, content)) = rest.split_once('\'') {
      out.extend(
        content
          .chars()
          .take(len)
          .enumerate()
          .map(|(i, c)| ((client, number + i as u32), c)),
      );
    }
  }
  out
}

/// In no text do two characters have the same number of one client, whichever logs they are in.
fn check_numbers(log: &MemoryStorage, at: &str) {
  let mut known: HashMap<(TextId, u64, u32), char> = HashMap::new();
  let lines = log
    .files()
    .iter()
    .flat_map(|(path, data)| data.split(|b| *b == b'\n').map(move |line| (path, line)));
  for (path, line) in lines {
    // a write that failed can leave a part of a line
    let line = serde_json::from_slice::<crate::Envelope>(line);
    if let Ok(Op::TextUpdate { text, update, .. }) = line.map(|l| l.op) {
      for ((client, number), c) in characters(&update) {
        let before = *known.entry((text.id, client, number)).or_insert(c);
        assert_eq!(before, c, "{at}: {path}: number {number} of {client} twice");
      }
    }
  }
}

/// The text of the block, in which all is of one letter: that of the text as it was last written as a whole.
fn letter(store: &mut Notes, id: BlockId, at: &str) -> Option<char> {
  let text = shown(store, id).plain_text();
  let mut letters = text.chars().filter(|c| *c != '\n');
  let first = letters.next()?;
  assert!(letters.all(|c| c == first), "{at}: two texts in one: {text:?}");
  Some(first)
}

fn letters(r: &mut Rng, c: char, text: &TextContent) -> TextContent {
  let mut items = text.items.clone();
  let some = |r: &mut Rng| TextRun::plain(c.to_string().repeat(1 + r.below(3)));
  let at = r.below(items.len() + 1);
  let Some(TextItem::Paragraph(p)) = items.get_mut(at).filter(|_| !r.one_in(4)) else {
    items.insert(at, paragraph(vec![some(r)]));
    return TextContent { items };
  };
  match r.below(5) {
    0 => p.level = r.below(4) as u8,
    1 if p.runs.len() > 1 => drop(p.runs.remove(0)),
    2 => p.runs.iter_mut().for_each(|run| run.style.bold ^= true),
    _ => p.runs.insert(r.below(p.runs.len() + 1), some(r)),
  }
  TextContent { items }
}

/// Three devices type in a text that each of them now and then replaces as a whole, by a text of another letter. Their
/// segments reach the others in any order and in part, writes fail or are given up, boxes stay open, stores restart.
fn replaced_texts(seed: u64) {
  let r = &mut Rng(seed);
  let id = BLOCKS[1];
  let mut next = ('a'..='z').chain('A'..='Z').chain('0'..='9').cycle();
  let whole = |new| Op::UpdateBlock {
    id,
    position: None,
    size: None,
    anchor: None,
    pos: None,
    content: Some(BlockContent::Text(new)),
  };
  let empty = TextContent { items: Vec::new() };
  let mut stores = vec![new_notes(r)];
  let first = letters(r, next.next().unwrap(), &empty);
  stores[0].apply(vec![whole(first)], 0).unwrap();
  for n in 1..3 {
    let folder = stores[0].storage().clone();
    stores.push(Store::open(folder, device(n)).unwrap().with_cache(MemoryStorage::new()));
  }
  let mut boxes: [[Option<TextBase>; 2]; 3] = Default::default();
  for step in 0..40 {
    let at = format!("seed {seed}, step {step}");
    let d = r.below(3);
    if r.one_in(3) {
      let from = stores[r.below(3)].storage().files.clone();
      let mut some: Vec<_> = from.files().iter().filter(|_| !r.one_in(3)).collect();
      let cut;
      if let Some((path, data)) = some.pop() {
        cut = data[..data.len() - r.below(data.len().clamp(1, 200))].to_vec();
        add_files([(path, &cut)], &mut stores[d]);
      }
      add_files(some, &mut stores[d]);
      stores[d].refresh().unwrap();
    }
    let store = &mut stores[d];
    if step < 3 {
      store.set_segment_limit(300 + r.below(1500) as u64);
    }
    let now = letter(store, id, &at);
    let what = if now.is_none() { 0 } else { r.below(14) };
    let c = now.unwrap_or('?');
    let old = shown(store, id);
    match what {
      0 | 1 => {
        let c = next.next().unwrap();
        let new = letters(r, c, &empty);
        let state = store.block(id).unwrap().unwrap();
        let mut block = state.block.clone();
        block.content = BlockContent::Text(new.clone());
        let page = if r.one_in(2) { state.page } else { PAGES[r.below(2)] };
        let pos = state.pos;
        let op = match r.one_in(2) {
          true => Op::CreateBlock { page, pos, block },
          false => whole(new),
        };
        store.apply(vec![op], 0).unwrap();
      }
      2 => {
        // may have reached the log in part or as a whole
        store.prepare_edit().unwrap();
        if let Some(op) = store.text_update(id, &letters(r, c, &old)).unwrap() {
          store.storage_mut().fail = Some([0, 50, 100][r.below(3)]);
          assert!(store.apply_prepared(vec![op], 0).is_err());
          store.prepare_edit().unwrap();
        }
      }
      3 => drop(store.text_update(id, &letters(r, c, &old)).unwrap()),
      4 => {
        // two edits of the same state, both written
        let edits = [letters(r, c, &old), letters(r, c, &old)];
        let ops = edits.map(|new| store.text_update(id, &new).unwrap());
        store.apply(ops.into_iter().flatten().collect(), 0).unwrap();
      }
      5 => {
        let (folder, cache) = (store.storage().clone(), store.cache().unwrap().clone());
        let cache = if r.one_in(2) { cache } else { MemoryStorage::new() };
        *store = Store::open_with_cache(folder, cache, device(d as u128)).unwrap();
      }
      6 => drop(store.write_snapshot().unwrap()),
      7 | 8 => {
        let open = &mut boxes[d][r.below(2)];
        *open = match open.take() {
          Some(base) if r.one_in(2) => store.rebase_text(id, &base, base.content()).unwrap(),
          Some(base) => {
            // also into a base that is older than what the store has
            if store.text_base(id).unwrap().is_some_and(|b| b.id == base.id) {
              let new = letters(r, c, base.content());
              let ops = store.text_update_from(id, &base, &new).unwrap();
              store.apply(ops, 0).unwrap();
            }
            None
          }
          None => store.text_base(id).unwrap(),
        };
      }
      _ => {
        if let Some(op) = store.text_update(id, &letters(r, c, &old)).unwrap() {
          store.apply(vec![op], 0).unwrap();
        }
      }
    }
    letter(store, id, &at);
  }
  let at = format!("seed {seed}, all there");
  let mut all = MemoryStorage::new();
  for store in &stores {
    for (path, data) in store.storage().files.files() {
      if all.files().get(path).is_none_or(|d| d.len() < data.len()) {
        all.put(path, data.clone());
      }
    }
  }
  check_numbers(&all, &at);
  let expected = {
    let folder = Folder {
      files: all.clone(),
      ..Default::default()
    };
    without_cuts(texts(
      &mut Store::open(folder, device(9)).unwrap().with_cache(MemoryStorage::new()),
    ))
  };
  for store in &mut stores {
    add_files(all.files(), store);
    store.refresh().unwrap();
    letter(store, id, &at);
    check(&without_cuts(texts(store)), &expected, &at);
    assert!(!left_out(store), "{at}: something is left out");
    let page = store.load_block(id).unwrap().unwrap();
    let doc = store.page_data(page).unwrap().texts.docs.get(&id);
    assert!(!doc.is_some_and(|d| d.is_missing_updates()), "{at}: something waits");
  }
}

#[test]
fn nothing_typed_into_a_text_comes_into_the_one_that_replaced_it() {
  on_threads(200, replaced_texts);
}

/// A store whose block `BLOCKS[1]` has one paragraph "aaa".
fn three_letters() -> Notes {
  let mut store = new_notes(&mut Rng(1));
  write_whole(&mut store, "aaa");
  store
}

fn write_whole(store: &mut Notes, text: &str) {
  let content = TextContent {
    items: vec![paragraph(vec![TextRun::plain(text)])],
  };
  let op = Op::UpdateBlock {
    id: BLOCKS[1],
    position: None,
    size: None,
    anchor: None,
    pos: None,
    content: Some(BlockContent::Text(content)),
  };
  store.apply(vec![op], 0).unwrap();
}

/// `text` with `new` at the end of its first paragraph.
fn with_end(text: &TextContent, new: &str) -> TextContent {
  let mut text = text.clone();
  let TextItem::Paragraph(p) = &mut text.items[0] else {
    panic!()
  };
  p.runs[0].text.push_str(new);
  text
}

/// Whichever way an edit is not in the text when the next one is made, both are there once all are written.
#[test]
fn the_numbers_of_an_edit_are_not_used_again() {
  let id = BLOCKS[1];
  let type_in = |store: &mut Notes, new: &str| {
    let text = with_end(&shown(store, id), new);
    let op = store.text_update(id, &text).unwrap().unwrap();
    store.apply_prepared(vec![op], 0)
  };
  for way in [
    "given up",
    "failed",
    "behind",
    "older base",
    "older base twice",
    "replayed",
  ] {
    let mut store = three_letters();
    type_in(&mut store, "b").unwrap();
    let old = shown(&mut store, id);
    let expected = match way {
      "given up" => {
        // the first one is written last
        let ops = ["c", "d"].map(|new| store.text_update(id, &with_end(&old, new)).unwrap().unwrap());
        store.apply(ops.into_iter().rev().collect(), 0).unwrap();
        "aaabcd"
      }
      "failed" => {
        // all of it is in the file, which cannot be read before the next edit
        store.storage_mut().fail = Some(100);
        assert!(type_in(&mut store, "c").is_err());
        let op = store.text_update(id, &with_end(&old, "d")).unwrap().unwrap();
        store.apply(vec![op], 0).unwrap();
        "aaabcd"
      }
      "behind" => {
        // two open boxes, one of which does not know what the other one wrote
        let mut boxes = [(); 2].map(|()| store.text_base(id).unwrap().unwrap());
        for (base, new) in boxes.iter_mut().zip(["c", "d"]) {
          let typed = with_end(base.content(), new);
          *base = store.rebase_text(id, base, &typed).unwrap().unwrap();
          let ops = store.text_update_from(id, base, base.content()).unwrap();
          store.apply(ops, 0).unwrap();
        }
        "aaabcd"
      }
      "older base" => {
        let base = store.text_base(id).unwrap().unwrap();
        type_in(&mut store, "c").unwrap();
        let ops = store.text_update_from(id, &base, &with_end(&old, "d")).unwrap();
        store.apply(ops, 0).unwrap();
        // it is told that it types into `base`: what it does not have goes
        "aaabd"
      }
      "older base twice" => {
        let base = store.text_base(id).unwrap().unwrap();
        type_in(&mut store, "c").unwrap();
        let ops = ["d", "e"].map(|new| store.text_update_from(id, &base, &with_end(&old, new)).unwrap());
        store.apply(ops.concat(), 0).unwrap();
        "aaabde"
      }
      _ => {
        let (mut other, folder) = (three_letters(), store.storage().clone());
        other = Store::open(folder, device(2))
          .unwrap()
          .with_cache(other.cache().unwrap().clone());
        type_in(&mut other, "c").unwrap();
        type_in(&mut store, "d").unwrap();
        // sorts before what the store has: it starts from the logs again
        send(&other, &mut store);
        type_in(&mut store, "e").unwrap();
        ""
      }
    };
    let text = shown(&mut store, id).plain_text();
    let mut letters: Vec<char> = text.chars().collect();
    letters.sort_unstable();
    let expected = if expected.is_empty() { "aaabcde" } else { expected };
    assert_eq!(letters.into_iter().collect::<String>(), expected, "{way}");
    check_numbers(&store.storage().files, way);
    check(&without_cuts(texts(&mut store)), &without_cuts(replayed(&store)), way);
  }
}

/// Two installations with one device id write the same text at the same place of their logs, and each types into it:
/// these are two texts. One of them stays, the same on every device, with what was typed into it and nothing else.
#[test]
fn two_texts_of_a_shared_device_id_are_not_taken_for_one() {
  let id = BLOCKS[1];
  let start = new_notes(&mut Rng(1)).storage().clone();
  let content = TextContent {
    items: vec![paragraph(vec![TextRun::plain("aaa")])],
  };
  let logs = ["bb", "cc"].map(|new| {
    let mut store = Store::open(start.clone(), device(1))
      .unwrap()
      .with_cache(MemoryStorage::new());
    let op = Op::UpdateBlock {
      id,
      position: None,
      size: None,
      anchor: None,
      pos: None,
      content: Some(BlockContent::Text(content.clone())),
    };
    store.apply(vec![op], 0).unwrap();
    let op = store.text_update(id, &with_end(&content, new)).unwrap().unwrap();
    store.apply(vec![op], 0).unwrap();
    let path = format!("log/{}/", device(1));
    let files = store.storage().files.files();
    let (path, data) = files.iter().find(|f| f.0.starts_with(&path)).unwrap();
    (path.clone(), data.clone())
  });
  let read = |order: [usize; 2]| {
    let mut folder = start.clone();
    let path = &logs[0].0;
    folder.files.put(path, logs[order[0]].1.clone());
    folder
      .files
      .put(&path.replace(".jsonl", " (1).jsonl"), logs[order[1]].1.clone());
    let mut store = Store::open(folder, device(3)).unwrap().with_cache(MemoryStorage::new());
    shown(&mut store, id).plain_text()
  };
  let text = read([0, 1]);
  assert!(["aaabb", "aaacc"].contains(&&*text), "{text}");
  assert_eq!(read([1, 0]), text);
}

/// Boxes of four devices, open on all that was written so far, of which some files are gone when they write. Wherever
/// other files are missing, an update only waits for something that is missing there.
fn boxes_and_missing_files(seed: u64) {
  let r = &mut Rng(seed);
  let start = new_notes(r).storage().files.clone();
  let id = BLOCKS[1];
  let mut written: Vec<(String, Vec<u8>)> = Vec::new();
  let open = |n: u128, files: &[(String, Vec<u8>)], r: &mut Rng, some: bool| {
    let own = format!("log/{}/", device(n));
    let mut folder = Folder {
      files: start.clone(),
      fail: None,
    };
    for (path, data) in files {
      if !some || path.starts_with(&own) || r.one_in(2) {
        folder.files.put(path, data.clone());
      }
    }
    let mut store = Store::open(folder, device(n)).unwrap().with_cache(MemoryStorage::new());
    store.set_segment_limit(1);
    store
  };
  for step in 0..10 {
    let n = 1 + r.below(4) as u128;
    let base = open(n, &written, r, false).text_base(id).unwrap().unwrap();
    let some = r.one_in(2);
    let mut store = open(n, &written, r, some);
    let new = edited(r, base.content());
    let base = store.rebase_text(id, &base, &new).unwrap();
    let base = base.unwrap_or_else(|| store.text_base(id).unwrap().unwrap());
    let before = store.storage().files.clone();
    let ops = store.text_update_from(id, &base, base.content()).unwrap();
    store.apply(ops, 0).unwrap();
    let at = format!("seed {seed}, step {step}");
    assert!(same_text(&shown(&mut store, id), base.content()), "{at}: not as typed");
    for (path, data) in store.storage().files.files() {
      if before.files().get(path) != Some(data) && path.starts_with("log/") {
        written.retain(|(p, _)| p != path);
        written.push((path.clone(), data.clone()));
      }
    }
    for _ in 0..3 {
      let mut store = open(9, &written, r, true);
      let page = store.load_block(id).unwrap().unwrap();
      let Some(doc) = store.page_data(page).unwrap().texts.docs.get(&id) else {
        continue;
      };
      let doc = TextDoc::clone(doc);
      let waiting = Waiting::clone(&doc.waiting).for_each_other(&doc.doc.transact_mut());
      assert_eq!(waiting, 0, "{at}: updates that wait for each other");
    }
  }
}

#[test]
fn what_a_box_brings_along_waits_only_for_what_is_missing() {
  on_threads(200, boxes_and_missing_files);
}
