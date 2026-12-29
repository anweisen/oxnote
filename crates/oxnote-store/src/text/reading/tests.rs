//! Reading updates in runs, or in part, against reading each one on its own with all of the text.

use oxnote_core::{TextItem, TextRun};
use uuid::Uuid;
use yrs::updates::decoder::Decode;
use yrs::{Doc, ReadTxn, StateVector, Text, Update, WriteTxn};

use super::*;
use crate::text::testing::{Rng, on_threads};
use crate::text::tests::counted;
use crate::text::writer::tests::{edited, paragraph, text};
use crate::text::{BaseText, raw};

const BLOCK: BlockId = BlockId(Uuid::from_u128(1));

/// One update after the other, each tried on a copy of the document: Yrs says whether it lacks something.
struct OneByOne {
  doc: Doc,
  applied: Vec<Vec<u8>>,
  waiting: Vec<Vec<u8>>,
  /// Whether something is to be deleted that is not there.
  late: bool,
  shown: TextContent,
}

fn copy(doc: &Doc) -> Doc {
  let copy = new_doc(random_client());
  copy.get_or_insert_text(TEXT);
  let state = doc.transact().encode_diff_v1(&StateVector::default());
  copy
    .transact_mut()
    .apply_update(Update::decode_v1(&state).unwrap())
    .unwrap();
  copy
}

impl OneByOne {
  fn new(shown: &TextContent) -> Self {
    Self {
      doc: TextDoc::base(BLOCK, 0, shown).unwrap().doc,
      applied: Vec::new(),
      waiting: Vec::new(),
      late: false,
      shown: shown.clone(),
    }
  }

  fn apply(&mut self, update: &[u8]) {
    if is_damaged(update) {
      return;
    }
    self.waiting.push(update.to_vec());
    let before = self.applied.len();
    let mut at = 0;
    while at < self.waiting.len() {
      let doc = copy(&self.doc);
      let tried = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut txn = doc.transact_mut();
        txn.apply_update(Update::decode_v1(&self.waiting[at]).ok()?).ok()?;
        Some(txn.store().pending_update().is_none())
      }));
      if let Ok(Some(false)) = tried {
        at += 1;
        continue;
      }
      let update = self.waiting.remove(at);
      if let Ok(Some(true)) = tried {
        doc.transact_mut().prune_pending();
        self.doc = doc;
        self.applied.push(update);
        self.delete();
        at = 0;
      }
    }
    if self.applied.len() > before {
      self.shown = read(&raw(&self.doc), crate::text::tail(BLOCK, 0)).0;
    }
  }

  /// Everything that any update deletes and that is there by now.
  fn delete(&mut self) {
    self.late = false;
    for update in &self.applied {
      let mut txn = self.doc.transact_mut();
      txn.apply_update(Update::decode_v1(update).unwrap()).unwrap();
      self.late |= txn.prune_pending().is_some();
    }
  }
}

/// No updates: Yrs refuses the first two and panics on the others, if built with overflow checks.
pub(in crate::text) const GARBAGE: [&[u8]; 5] = [
  &[208, 211, 151, 198, 191],
  &[201, 45, 139, 178, 219, 11],
  &[114, 100, 183, 147, 239, 176, 137, 142, 245, 84, 2],
  &[65, 36, 207, 202, 129, 136, 162, 217, 217, 222, 23, 66],
  &[103, 16, 172, 172, 194, 185, 200, 251, 217, 56, 20, 127, 168, 255],
];

/// An update of `client` (below 128) that fails after its first character is in the text: the second one is to go
/// inside the first.
pub(in crate::text) fn half_an_update(client: u8) -> Vec<u8> {
  vec![1, 2, client, 0, 4, 1, 1, b't', 1, b'Z', 4, 0, client, 0, 1, b'Q', 0]
}

/// An update that goes inside character `at` of `client` (below 128), which Yrs refuses only once that is there.
pub(in crate::text) fn into_a_character(client: u8, at: u8) -> Vec<u8> {
  vec![1, 1, 50, 0, 4, 0, client, at, 1, b'Q', 0]
}

fn is_damaged(update: &[u8]) -> bool {
  matches!(
    update,
    [1, 1, 50, 0, 4, 0, ..] | [1, 2, _, 0, 4, 1, 1, b't', 1, b'Z', ..]
  )
}

#[test]
fn garbage_is_what_it_is_said_to_be() {
  let apply = |bytes: &[u8]| {
    std::panic::catch_unwind(|| {
      let doc = new_doc(9);
      let text = doc.get_or_insert_text(TEXT);
      let done = Update::decode_v1(bytes).map(|u| doc.transact_mut().apply_update(u).is_ok());
      (done.ok(), text.len(&doc.transact()))
    })
  };
  assert!(GARBAGE[..2].iter().all(|g| apply(g).is_ok_and(|a| a.0.is_none())));
  if cfg!(debug_assertions) {
    assert!(GARBAGE[2..].iter().all(|g| apply(g).is_err()));
  }
  assert_eq!(apply(&half_an_update(50)).unwrap(), (Some(false), 1));
}

/// A reader warns of an update that is no update, and tells that before it is applied.
#[test]
fn what_can_be_read_can_be_decoded() {
  let mut r = Rng(5);
  let start = text(&mut r, 5);
  let good = history(&mut r, &start, 60, true);
  assert!(good.iter().all(|u| is_update(u)));
  assert!(!GARBAGE[..2].iter().any(|g| is_update(g)));
  let mut damaged = 0;
  for _ in 0..20_000 {
    let mut update = good[r.below(good.len())].clone();
    match r.below(3) {
      0 => update.truncate(r.below(update.len())),
      1 => drop(update.remove(r.below(update.len()))),
      _ => {}
    }
    if !update.is_empty() && r.one_in(2) {
      let at = r.below(update.len());
      update[at] = r.below(256) as u8;
    }
    let decodes = std::panic::catch_unwind(|| Update::decode_v1(&update).is_ok()).unwrap_or(false);
    let readable = is_update(&update);
    assert!(decodes || !readable, "{update:?}");
    damaged += usize::from(!readable);
  }
  assert!(damaged > 1000, "{damaged}");
}

/// What three devices write that know some of each other's updates, in an order in which some are missing for a while,
/// some come twice, and with garbage in between.
fn history(r: &mut Rng, start: &TextContent, steps: usize, tidy: bool) -> Vec<Vec<u8>> {
  let mut devices: Vec<_> = (0..3).map(|_| (TextDocs::default(), start.clone(), 0)).collect();
  let mut written: Vec<Vec<u8>> = Vec::new();
  for _ in 0..steps {
    let d = if r.one_in(3) { r.below(3) } else { 0 };
    let (docs, shown, known) = &mut devices[d];
    if r.one_in(2) {
      for update in &written[*known..] {
        *shown = docs.apply(BLOCK, shown, update).unwrap_or_else(|| shown.clone());
      }
      *known = written.len();
    }
    let new = edited(r, shown);
    if let Some(update) = docs.update(BLOCK, shown, &new, 100 + d as u64) {
      *shown = docs.apply(BLOCK, shown, &update).unwrap();
      written.push(update);
    }
  }
  if tidy {
    return written;
  }
  let mut out = written.clone();
  for _ in 0..r.below(4) {
    if out.len() > 1 {
      let from = r.below(out.len());
      let late = out.remove(from);
      out.insert((from + r.below(6)).min(out.len()), late);
    }
  }
  for _ in 0..r.below(6) {
    if written.is_empty() {
      break;
    }
    let good = &written[r.below(written.len())];
    let bytes = match r.below(6) {
      0 => good.clone(),
      1 => good[..r.below(good.len())].to_vec(),
      2 => half_an_update(20 + r.below(100) as u8),
      3 => into_a_character(100 + r.below(3) as u8, r.below(60) as u8),
      _ => GARBAGE[r.below(GARBAGE.len())].to_vec(),
    };
    out.insert(r.below(out.len() + 1), bytes);
  }
  out
}

fn check(docs: &TextDocs, shown: &TextContent, one: &OneByOne, at: &str) {
  let doc = &docs.docs[&BLOCK];
  // neighbours can be two items in one of them and one in the other
  let held = |doc: &Doc| {
    let update = Update::decode_v1(&doc.transact().encode_diff_v1(&StateVector::default())).unwrap();
    (raw(doc), update.insertions(true), format!("{:?}", update.delete_set()))
  };
  assert!(held(&doc.doc) == held(&one.doc), "{at}: documents");
  let sorted = |mut updates: Vec<Vec<u8>>| {
    updates.retain(|u| u[0] > 0);
    updates.sort();
    updates
  };
  assert_eq!(sorted(doc.waiting.updates()), sorted(one.waiting.clone()), "{at}");
  assert_eq!(doc.is_missing_updates(), one.late || !one.waiting.is_empty(), "{at}");
  let (a, b) = (shown, &one.shown);
  for (i, (a, b)) in a.items.iter().zip(&b.items).enumerate() {
    assert_eq!(a, b, "{at}: paragraph {i}");
  }
  assert_eq!(a.items.len(), b.items.len(), "{at}: paragraphs");
}

/// Reads as many updates at once as `run` says; returns how many runs of one were read only in part.
fn compare(seed: u64, tidy: bool, run: impl Fn(&mut Rng) -> usize) -> (usize, usize) {
  let r = &mut Rng(seed);
  let n = 1 + r.below(12);
  let start = text(r, n);
  let updates = history(r, &start, 30, tidy);
  let (mut docs, mut shown) = (TextDocs::default(), start.clone());
  let mut one = OneByOne::new(&start);
  let (mut parts, mut singles) = (0, 0);
  let mut rest = &updates[..];
  while !rest.is_empty() {
    let (now, later) = rest.split_at(run(r).min(rest.len()));
    now.iter().for_each(|u| one.apply(u));
    let reading = docs.apply_all(BLOCK, &shown, now);
    singles += usize::from(now.len() == 1);
    parts += usize::from(matches!(&reading, Some(Reading::Parts(_))));
    if let Some(reading) = reading {
      reading.put(&mut shown);
    }
    let at = format!("seed {seed}, {} updates left, {} at once", later.len(), now.len());
    check(&docs, &shown, &one, &at);
    if r.one_in(6) {
      docs = TextDocs::from_saved(docs.to_saved());
    } else if r.one_in(6) {
      // the store holds a document that somebody else holds too
      let doc = TextDoc::clone(&docs.docs[&BLOCK]);
      docs.docs.insert(BLOCK, Arc::new(doc));
    }
    rest = later;
  }
  (parts, singles)
}

#[test]
fn updates_read_at_once_give_what_they_give_one_by_one() {
  on_threads(400, |seed| {
    compare(seed, false, |r| 1 + r.below(12));
  });
}

#[test]
fn an_update_read_in_part_gives_what_reading_all_gives() {
  on_threads(400, |seed| {
    compare(seed, false, |_| 1);
  });
  let (parts, singles) = (0..40)
    .map(|seed| compare(5000 + seed, true, |_| 1))
    .fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
  println!("{parts} of {singles} read in part");
  assert!(parts * 3 > singles, "{parts} of {singles}");
}

/// A text of 40 paragraphs, updates for it and what they make of it.
fn typed(updates: usize) -> (TextContent, Vec<Vec<u8>>, TextContent) {
  let r = &mut Rng(1);
  let start = text(r, 40);
  let (mut writer, mut now) = (TextDocs::default(), start.clone());
  let updates = (0..updates)
    .map(|i| {
      let mut new = now.clone();
      match &mut new.items[i % 40] {
        TextItem::Paragraph(p) if i % 3 > 0 => p.runs.push(TextRun::plain("x")),
        _ => new.items.insert(i % 40, paragraph(vec![TextRun::plain("new")])),
      }
      let update = writer.update(BLOCK, &now, &new, 5).unwrap();
      now = writer.apply(BLOCK, &now, &update).unwrap();
      update
    })
    .collect();
  (start, updates, now)
}

/// One encoding and one reading for a run, neither for a single update after that.
#[test]
fn a_run_of_updates_is_read_once() {
  let (mut shown, updates, end) = typed(60);
  let mut docs = TextDocs::default();
  let mut read = |docs: &mut TextDocs, updates: &[Vec<u8>]| {
    let ((), counts) = counted(|| docs.apply_all(BLOCK, &shown, updates).unwrap().put(&mut shown));
    (counts.encoded, counts.read)
  };
  assert_eq!(read(&mut docs, &updates[..50]), (1, 1));
  assert_eq!(read(&mut docs, &updates[50..57]), (0, 1));
  assert_eq!(read(&mut docs, &updates[57..58]), (0, 0));
  // nor for the first one after opening from a snapshot
  let mut docs = TextDocs::from_saved(docs.to_saved());
  assert_eq!(read(&mut docs, &updates[58..59]), (0, 0));
  assert_eq!(read(&mut docs, &updates[59..]), (0, 0));
  assert_eq!(shown, end);
}

/// What is kept as a way back does not grow with every update.
#[test]
fn updates_are_kept_until_a_new_state_is_worth_it() {
  let (mut shown, updates, end) = typed(1500);
  let mut docs = TextDocs::default();
  let ((), counts) = counted(|| {
    for update in updates.chunks(1) {
      docs.apply_all(BLOCK, &shown, update).unwrap().put(&mut shown);
      let kept = &docs.docs[&BLOCK].journal.as_ref().unwrap().saved;
      let since: usize = kept.updates.iter().map(Vec::len).sum();
      assert!(since <= kept.state.len() / 4 + JOURNAL_BYTES);
    }
  });
  assert!((2..20).contains(&counts.encoded), "{counts:?}");
  assert_eq!(shown, end);
}

/// Only the paragraphs that changed are read again, and those that begin or end where nothing says so.
#[test]
fn a_paragraph_is_read_in_part_wherever_it_changed() {
  use Step::{Insert, Keep, Remove};
  let one = |text: &str| {
    let mut raw = String::new();
    let TextItem::Paragraph(p) = paragraph(vec![TextRun::plain(text)]) else {
      panic!()
    };
    marked::encode(&p, p.id, &mut raw);
    raw
  };
  let old = [one("one"), one("two"), "left\u{5}".into(), one("three")];
  let len = |i: usize| old[i].len();
  let places = |steps: &[Step], new: &str| -> Vec<(Range<usize>, String)> {
    let pieces = marked::pieces(&old.concat(), NodeId(Uuid::nil()));
    let places = changed_places(&pieces, steps, new).unwrap();
    places.into_iter().map(|p| (p.items, new[p.text].into())).collect()
  };
  let [a, b, c, d] = &old;
  let typed = b.replace("two", "two!");
  assert_eq!(
    places(&[Keep(len(0) + 27), Insert(1)], &[a, &*typed, c, d].concat()),
    [(1..2, typed)]
  );
  let new = one("new");
  assert_eq!(
    places(&[Keep(len(0)), Insert(new.len())], &[a, &*new, b, c, d].concat()),
    [(1..1, new.clone())]
  );
  assert_eq!(
    places(&[Insert(new.len())], &[&*new, a, b, c, d].concat()),
    [(0..0, new)]
  );
  assert_eq!(
    places(
      &[Remove(len(0)), Keep(len(1) + len(2)), Remove(len(3))],
      &[&**b, c].concat()
    ),
    [(0..1, String::new()), (3..4, String::new())]
  );
  // without its fence it goes on with what has no start
  let open = &b[..len(1) - 1];
  assert_eq!(
    places(&[Keep(len(0) + len(1) - 1), Remove(1)], &[a, open, c, d].concat()),
    [(1..3, open.to_string() + c)]
  );
  let mark = "\u{1}level:1\u{2}";
  assert_eq!(
    places(
      &[Keep(len(0) + len(1)), Insert(mark.len())],
      &[a, b, mark, c, d].concat()
    ),
    [(2..3, mark.to_string() + c)]
  );
}

/// No update is known that Yrs panics on once it is partly in the text; an observer panics there instead, and goes with
/// the document, so there is one update at a time.
#[test]
fn an_update_that_panics_half_way_leaves_nothing() {
  let r = &mut Rng(2);
  let start = text(r, 5);
  let write = |client: u64, typed: &str| {
    let mut new = start.clone();
    new.items.push(paragraph(vec![TextRun::plain(typed)]));
    TextDocs::default().update(BLOCK, &start, &new, client).unwrap()
  };
  let (first, bad, last) = (write(5, "first"), write(6, "bad"), write(7, "last"));
  let (mut docs, mut shown) = (TextDocs::default(), start.clone());
  let mut one = OneByOne::new(&start);
  for update in [first, bad, last] {
    let base = TextDoc::base(BLOCK, 0, &start).unwrap();
    let doc = docs.docs.entry(BLOCK).or_insert_with(|| Arc::new(base));
    doc.doc.get_or_insert_text(TEXT).observe("panic", |txn, event| {
      let is_bad = |d: &Delta| matches!(d, Delta::Inserted(Out::Any(Any::String(s)), _) if s.contains("bad"));
      assert!(!event.delta(txn).iter().any(is_bad), "half way");
    });
    match docs.apply_all(BLOCK, &shown, std::slice::from_ref(&update)) {
      Some(reading) => {
        reading.put(&mut shown);
        one.apply(&update);
      }
      None => assert!(String::from_utf8_lossy(&update).contains("bad")),
    }
    check(&docs, &shown, &one, "after a panic");
  }
  assert!(!shown.plain_text().contains("bad"));
}

/// Of updates that wait for each other Yrs forgets what one of them waits for, and leaves all of them out for good:
/// here the fourth waits for the third, and that for the second.
#[test]
fn updates_that_wait_for_each_other_are_not_left_out() {
  let write = |doc: &Doc, at: u32, typed: &str| {
    let text = doc.get_or_insert_text(TEXT);
    let mut txn = doc.transact_mut();
    text.insert(&mut txn, at, typed);
    txn.encode_update_v1()
  };
  let (a, b) = (new_doc(10), new_doc(11));
  let first = write(&a, 0, "ri");
  let second = write(&a, 1, "uq");
  for update in [&first, &second] {
    b.transact_mut()
      .apply_update(Update::decode_v1(update).unwrap())
      .unwrap();
  }
  let third = write(&b, 1, "lif");
  a.transact_mut()
    .apply_update(Update::decode_v1(&third).unwrap())
    .unwrap();
  let fourth = write(&a, 3, "gfr");
  let updates = [fourth, third, first, second];
  let start = TextContent { items: Vec::new() };
  for at_once in 1..5 {
    let (mut docs, mut shown) = (TextDocs::default(), start.clone());
    for now in updates.chunks(at_once) {
      if let Some(reading) = docs.apply_all(BLOCK, &shown, now) {
        reading.put(&mut shown);
      }
    }
    assert_eq!(shown.plain_text(), "rligfrfuqi", "{at_once} at once");
    assert!(!docs.docs[&BLOCK].is_missing_updates());
  }
}

/// A document shows what one shows that is opened again from the same updates in the order of the logs, whatever order
/// they came in, also while some are missing.
#[test]
fn updates_in_any_order_give_what_the_logs_give() {
  on_threads(400, |seed| {
    let r = &mut Rng(seed);
    let n = 1 + r.below(4);
    let start = text(r, n);
    let updates = history(r, &start, 24, true);
    let open = |there: &[bool]| {
      let there: Vec<_> = updates
        .iter()
        .zip(there)
        .filter(|u| *u.1)
        .map(|u| u.0.clone())
        .collect();
      let (mut docs, mut shown) = (TextDocs::default(), start.clone());
      if let Some(reading) = docs.apply_all(BLOCK, &shown, &there) {
        reading.put(&mut shown);
      }
      let missing = docs.docs.get(&BLOCK).is_some_and(|d| d.is_missing_updates());
      (shown, missing)
    };
    let mut order: Vec<usize> = (0..updates.len()).collect();
    for i in (1..order.len()).rev() {
      order.swap(i, r.below(i + 1));
    }
    let mut there = vec![false; updates.len()];
    let (mut docs, mut shown) = (TextDocs::default(), start.clone());
    let mut rest = &order[..];
    while !rest.is_empty() {
      let (now, later) = rest.split_at((1 + r.below(4)).min(rest.len()));
      now.iter().for_each(|i| there[*i] = true);
      let mut run: Vec<_> = now.iter().map(|i| updates[*i].clone()).collect();
      if r.one_in(4) {
        run.insert(r.below(run.len() + 1), half_an_update(20 + r.below(70) as u8));
      }
      if r.one_in(3) {
        let damaged = into_a_character(100 + r.below(3) as u8, r.below(60) as u8);
        run.insert(r.below(run.len() + 1), damaged);
      }
      if let Some(reading) = docs.apply_all(BLOCK, &shown, &run) {
        reading.put(&mut shown);
      }
      let at = format!("seed {seed}, {} updates left", later.len());
      let (expected, missing) = open(&there);
      assert!(
        shown == expected,
        "{at}: {:?} for {:?}",
        shown.plain_text(),
        expected.plain_text()
      );
      assert_eq!(docs.docs[&BLOCK].is_missing_updates(), missing, "{at}");
      if r.one_in(5) {
        docs = TextDocs::from_saved(docs.to_saved());
      }
      // an open text box can have updates that the block does not have
      let mut either = there.clone();
      let more: Vec<_> = (0..updates.len()).filter(|_| r.one_in(3)).collect();
      more.iter().for_each(|i| either[*i] = true);
      let (mut ahead, mut boxed) = (TextDocs::default(), start.clone());
      for i in more {
        if let Some(reading) = ahead.apply_all(BLOCK, &boxed, std::slice::from_ref(&updates[i])) {
          reading.put(&mut boxed);
        }
      }
      let base = ahead.base_with(BLOCK, BaseText::Own(boxed.clone()));
      let merged = docs.rebase(BLOCK, &shown, &base, &boxed).unwrap();
      // a block shows the runs it was written with until an update applies
      let same = marked::same_items(&merged.content().items, &open(&either).0.items);
      assert!(same, "{at}: the open box");
      rest = later;
    }
    assert!(
      !docs.docs.get(&BLOCK).is_some_and(|d| d.is_missing_updates()),
      "seed {seed}"
    );
  });
}

/// What waits can be damaged. It goes, not what comes for it.
#[test]
fn a_damaged_update_that_waits_takes_nothing_along() {
  let r = &mut Rng(3);
  let start = text(r, 1);
  let (mut writer, mut now) = (TextDocs::default(), start.clone());
  let mut updates = vec![into_a_character(70, 1)];
  for typed in ["A", "B", "C", "D"] {
    let mut new = now.clone();
    new.items.push(paragraph(vec![TextRun::plain(typed)]));
    let update = writer.update(BLOCK, &now, &new, 70).unwrap();
    now = writer.apply(BLOCK, &now, &update).unwrap();
    updates.push(update);
  }
  for at_once in 1..=updates.len() {
    let (mut docs, mut shown) = (TextDocs::default(), start.clone());
    for run in updates.chunks(at_once) {
      if let Some(reading) = docs.apply_all(BLOCK, &shown, run) {
        reading.put(&mut shown);
      }
    }
    assert_eq!(shown, now, "{at_once} at once");
    assert!(!docs.docs[&BLOCK].is_missing_updates());
  }
}

/// It can also fail only once what it waits for is there, after a part of it was seen in the text.
#[test]
fn an_edit_that_lets_a_damaged_update_fail_is_shown() {
  let one = paragraph(vec![TextRun::plain("one")]);
  let mut start = TextContent { items: vec![one] };
  let mut writer = TextDocs::default();
  let change = |now: &TextContent, typed: &str| {
    let mut new = now.clone();
    let TextItem::Paragraph(p) = &mut new.items[0] else {
      panic!()
    };
    p.runs = vec![TextRun::plain(typed)];
    new
  };
  // the block shows the text of its document from the first update on
  let first = writer.update(BLOCK, &start, &change(&start, "onE"), 69).unwrap();
  let mut docs = TextDocs::default();
  writer.apply(BLOCK, &start, &first).unwrap();
  start = docs.apply(BLOCK, &start, &first).unwrap();
  let update = writer.update(BLOCK, &start, &change(&start, "onX"), 70).unwrap();
  // a character behind the X that is deleted again, and two that stand behind each other
  let damaged = [
    vec![3],
    vec![1, 51, 0, 0x84, 70, 0, 1, b'Y'],
    vec![1, 52, 0, 0x84, 53, 0, 1, b'P'],
    vec![1, 53, 0, 0x84, 52, 0, 1, b'Q'],
    vec![1, 51, 1, 0, 1],
  ];
  assert_eq!(docs.apply(BLOCK, &start, &damaged.concat()), None);
  assert!(docs.docs[&BLOCK].is_missing_updates());
  let shown = docs.apply(BLOCK, &start, &update).unwrap();
  assert_eq!(shown.plain_text(), "onX");
  assert_eq!(docs.docs[&BLOCK].content(), shown);
}

/// Nothing has the same neighbour on both sides; Yrs would take it, and show another text after a snapshot.
#[test]
fn an_update_between_a_character_and_itself_is_damaged() {
  let between = |left: u8, right: u8| vec![1, 1, 50, 0, 0xc4, 70, left, 70, right, 1, b'Q', 0];
  assert!(Incoming::read(between(0, 1).into()).is_some());
  assert!(Incoming::read(between(1, 1).into()).is_none());
}

/// Neither typing nor opening takes the time of all that waits more than once, also with a damaged update between them.
#[test]
fn what_waits_is_tried_once() {
  for damaged in [None, Some(into_a_character(5, 200)), Some(half_an_update(50))] {
    let (start, mut updates, end) = typed(300);
    let first = updates.remove(0);
    updates.splice(150..150, damaged);
    let (mut docs, mut shown) = (TextDocs::default(), start.clone());
    let (reading, counts) = counted(|| docs.apply_all(BLOCK, &shown, &updates));
    assert!(counts.tried <= 300, "{counts:?}");
    if let Some(reading) = reading {
      reading.put(&mut shown);
    }
    assert!(docs.docs[&BLOCK].is_missing_updates());
    let mut writer = crate::text::WriterSlot::default();
    let mut block = Arc::new(crate::state::BlockState {
      block: oxnote_core::Block {
        id: BLOCK,
        ..oxnote_core::Block::new(oxnote_core::Point::ZERO, oxnote_core::BlockContent::Text(shown.clone()))
      },
      pos: String::new(),
      page: oxnote_core::PageId::new(),
    });
    for n in 0..5 {
      let mut new = shown.clone();
      new.items.push(paragraph(vec![TextRun::plain("own")]));
      let ((), counts) = counted(|| {
        let update = docs.update_with(&mut writer, &block, &new, 1 << 52).unwrap();
        assert!(docs.apply_own(&mut writer, &mut block, &update));
      });
      assert!(n == 0 || counts.tried == 0, "{counts:?}");
      shown = new;
    }
    let (reading, counts) = counted(|| docs.apply_all(BLOCK, &shown, &[first]));
    assert!(counts.tried <= 600, "{counts:?}");
    reading.unwrap().put(&mut shown);
    shown.items.truncate(shown.items.len() - 5);
    assert!(marked::same_items(&shown.items, &end.items));
    assert!(!docs.docs[&BLOCK].is_missing_updates());
  }
}
