//! The characters of a text by the numbers Yrs gave them (M18-11): these stay the same wherever a character goes, so an
//! edit that is done, undone or tried again later finds its characters between what others wrote meanwhile.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use oxnote_core::{BlockId, TextContent, TextItem};
use yrs::{Any, Out, ReadTxn, Snapshot, Text, Transact};

use super::marked::{self, Piece};
use super::{BASE_CLIENT, TEXT, TextDoc, TextDocs, TextId, tail, unique_ids};

/// Characters next to each other, in a paragraph as among the numbers of who wrote them.
#[derive(Clone, Debug, PartialEq)]
pub struct CharRun {
  /// In the paragraph.
  pub chars: Range<usize>,
  pub client: u64,
  /// The number of the first one; each has the next.
  pub clock: u32,
}

/// What was in a text at one moment, also what was deleted by then.
#[derive(Clone, Debug, PartialEq)]
pub struct KnownChars(Arc<HashMap<u64, u32>>);

impl KnownChars {
  pub fn has(&self, client: u64, clock: u32) -> bool {
    clock < self.end(client)
  }

  /// The first number of `client` that was not there.
  pub fn end(&self, client: u64) -> u32 {
    self.0.get(&client).copied().unwrap_or(0)
  }
}

/// Which characters a text has at one moment.
pub struct TextNames {
  id: TextId,
  /// [`TextDoc::version`], if the text has a document.
  version: Option<u64>,
  known: KnownChars,
  raw: String,
  /// Where in `raw` a run of numbers begins, by whom, and its first one: one for each UTF-16 unit.
  runs: Vec<(usize, u64, u32)>,
  /// Where in `raw` each paragraph ends.
  ends: Vec<usize>,
}

fn ends(pieces: &[Piece]) -> Vec<usize> {
  let mut end = 0;
  let mut next = |p: &Piece| {
    end += p.len as usize;
    end
  };
  pieces.iter().map(&mut next).collect()
}

fn units(s: &str) -> u32 {
  s.encode_utf16().count() as u32
}

impl TextNames {
  fn of_doc(doc: &TextDoc, id: TextId) -> Option<Self> {
    let text = doc.doc.get_or_insert_text(TEXT);
    // nothing is written: only so does Yrs tell the numbers
    let mut txn = doc.doc.transact_mut();
    let now = txn.snapshot();
    let parts = text.diff_range(&mut txn, Some(&now), Some(&Snapshot::default()), |c| c.id);
    drop(txn);
    let mut raw = String::with_capacity(parts.len() * 32);
    let mut runs = Vec::with_capacity(parts.len());
    for part in parts {
      let (Out::Any(Any::String(s)), Some(id)) = (&part.insert, part.ychange) else {
        return None;
      };
      runs.push((raw.len(), id.client.get(), id.clock));
      raw.push_str(s);
    }
    let known = now.state_map.iter().map(|(client, end)| (client.get(), *end));
    Some(Self {
      id,
      version: Some(doc.version),
      known: KnownChars(Arc::new(known.collect())),
      ends: match &doc.pieces {
        Some(pieces) => ends(pieces),
        None => ends(&marked::pieces(&raw, doc.tail)),
      },
      raw,
      runs,
    })
  }

  /// The same of [`TextDoc::base`] without making it, which takes longer.
  fn of_base(block: BlockId, id: TextId, content: &TextContent) -> Option<Self> {
    let mut raw = String::new();
    let mut starts = Vec::with_capacity(content.items.len());
    for item in unique_ids(&content.items).iter() {
      let TextItem::Paragraph(p) = item else { return None };
      starts.push(raw.len());
      marked::encode(p, p.id, &mut raw);
    }
    let (mut runs, mut clock, mut end) = (Vec::with_capacity(starts.len()), 0, raw.len());
    for start in starts.into_iter().rev() {
      runs.push((start, BASE_CLIENT, clock));
      clock += units(raw.get(start..end)?);
      end = start;
    }
    runs.reverse();
    Some(Self {
      id,
      version: None,
      known: KnownChars(Arc::new(HashMap::from([(BASE_CLIENT, clock)]))),
      ends: ends(&marked::pieces(&raw, tail(block, id))),
      raw,
      runs,
    })
  }

  /// Which text it is: a text written anew as a whole has other characters, even if they look the same.
  pub fn id(&self) -> TextId {
    self.id
  }

  pub fn known(&self) -> &KnownChars {
    &self.known
  }

  /// The characters of paragraph `item`, in order and without gaps.
  pub fn paragraph(&self, item: usize) -> Vec<CharRun> {
    let mut out: Vec<CharRun> = Vec::new();
    let Some(end) = self.ends.get(item) else { return out };
    let start = item.checked_sub(1).and_then(|i| self.ends.get(i)).copied().unwrap_or(0);
    let mut at = 0;
    for part in marked::shown_text(self.raw.get(start..*end).unwrap_or_default()) {
      let part = start + part.start..start + part.end;
      let first = self.runs.partition_point(|r| r.0 <= part.start).saturating_sub(1);
      let runs = self.runs.get(first..).unwrap_or_default();
      let ends = runs.iter().skip(1).map(|r| r.0).chain([self.raw.len()]);
      for ((from, client, clock), to) in runs.iter().zip(ends).take_while(|((from, ..), _)| *from < part.end) {
        let text = |range: Range<usize>| self.raw.get(range).unwrap_or_default();
        let mut clock = clock + units(text(*from..part.start.max(*from)));
        for c in text(part.start.max(*from)..part.end.min(to)).chars() {
          match out.last_mut() {
            Some(last) if last.client == *client && last.clock + last.chars.len() as u32 == clock => {
              last.chars.end += 1
            }
            _ => out.push(CharRun {
              chars: at..at + 1,
              client: *client,
              clock,
            }),
          }
          at += 1;
          clock += c.len_utf16() as u32;
        }
      }
    }
    out
  }

  /// The paragraphs that may have characters for which `has` is true, asked for ranges of the numbers of one client.
  pub fn paragraphs_with(&self, has: impl Fn(u64, Range<u32>) -> bool) -> Vec<usize> {
    let ends = self.runs.iter().skip(1).map(|r| r.0).chain([self.raw.len()]);
    let mut out: Vec<usize> = Vec::new();
    for ((from, client, clock), to) in self.runs.iter().zip(ends) {
      // no more numbers than bytes: only few are counted
      if !has(*client, *clock..clock + (to - from) as u32) {
        continue;
      }
      let mut clock = *clock;
      let mut from = *from;
      let mut item = self.ends.partition_point(|end| *end <= from);
      while from < to
        && let Some(end) = self.ends.get(item)
      {
        let part = self.raw.get(from..to.min(*end)).unwrap_or_default();
        let next = clock + units(part);
        if has(*client, clock..next) && out.last() != Some(&item) {
          out.push(item);
        }
        (from, clock, item) = (*end, next, item + 1);
      }
    }
    out
  }
}

impl TextDocs {
  /// The names of the characters of `block`, whose text is `content`; `None` if it cannot merge.
  pub(crate) fn names(&self, block: BlockId, content: &TextContent) -> Option<TextNames> {
    let id = self.id(block)?;
    let names = match self.docs.get(&block) {
      Some(doc) => TextNames::of_doc(doc, id)?,
      None => TextNames::of_base(block, id, content)?,
    };
    (names.ends.len() == content.items.len()).then_some(names)
  }

  /// Whether `names` still are what [`TextDocs::names`] gives.
  pub(crate) fn same_names(&self, block: BlockId, names: &TextNames) -> bool {
    self.id(block) == Some(names.id) && self.docs.get(&block).map(|d| d.version) == names.version
  }
}

#[cfg(test)]
mod tests {
  use std::time::Instant;

  use oxnote_core::{Paragraph, TextRun};
  use yrs::{Assoc, IndexedSequence};

  use super::super::testing::{Rng, is_linear, on_threads};
  use super::*;

  fn paragraph(rng: &mut Rng) -> TextItem {
    let run = |rng: &mut Rng| {
      let words = ["ab", "ä", "🙂", " ", "x\u{1}y", "日本", ""];
      let mut run = TextRun::plain(
        (0..rng.below(4))
          .map(|_| words[rng.below(words.len())])
          .collect::<String>(),
      );
      run.style.bold = rng.one_in(3);
      run
    };
    TextItem::Paragraph(Paragraph {
      runs: (0..rng.below(4)).map(|_| run(rng)).collect(),
      ..Default::default()
    })
  }

  fn chars(content: &TextContent, item: usize) -> usize {
    let TextItem::Paragraph(p) = &content.items[item] else {
      unreachable!()
    };
    p.plain_text().chars().count()
  }

  /// Each character's number, looked up one by one in the document.
  fn slow(doc: &TextDoc, names: &TextNames, item: usize) -> Vec<(u64, u32)> {
    let start = item.checked_sub(1).map_or(0, |i| names.ends[i]);
    let text = doc.doc.get_or_insert_text(TEXT);
    let txn = doc.doc.transact();
    let raw = &names.raw[start..names.ends[item]];
    let parts =
      marked::shown_text(raw).flat_map(|r| raw[r.clone()].char_indices().map(move |(i, _)| start + r.start + i));
    let id = |at: usize| *text.sticky_index(&txn, at as u32, Assoc::After).unwrap().id().unwrap();
    parts.map(id).map(|id| (id.client.get(), id.clock)).collect()
  }

  #[test]
  fn names_are_those_of_the_document() {
    on_threads(400, |seed| {
      let mut rng = Rng(seed);
      let block = BlockId::new();
      let mut now = TextContent {
        items: (0..=rng.below(3)).map(|_| paragraph(&mut rng)).collect(),
      };
      let mut docs = TextDocs::default();
      docs.replaced(block, Some(7));
      let base = TextDoc::base(block, 7, &now).unwrap();
      let (a, b) = (docs.names(block, &now).unwrap(), TextNames::of_doc(&base, 7).unwrap());
      assert_eq!((&a.raw, &a.ends, &a.known), (&b.raw, &b.ends, &b.known));
      (0..now.items.len()).for_each(|i| assert_eq!(a.paragraph(i), b.paragraph(i)));

      let mut before: Option<(Vec<Vec<CharRun>>, KnownChars)> = None;
      for client in 10..16 {
        let mut next = now.clone();
        match rng.below(3) {
          0 => next.items.insert(rng.below(next.items.len() + 1), paragraph(&mut rng)),
          1 if !next.items.is_empty() => drop(next.items.remove(rng.below(next.items.len()))),
          _ => {
            let at = rng.below(next.items.len().max(1));
            if let (Some(TextItem::Paragraph(p)), TextItem::Paragraph(new)) =
              (next.items.get_mut(at), paragraph(&mut rng))
            {
              p.runs.extend(new.runs);
            }
          }
        }
        let Some(update) = docs.update(block, &now, &next, client) else {
          continue;
        };
        now = docs.apply(block, &now, &update).unwrap_or(now);
        let names = docs.names(block, &now).unwrap();
        let all: Vec<Vec<CharRun>> = (0..now.items.len()).map(|i| names.paragraph(i)).collect();
        for (i, runs) in all.iter().enumerate() {
          let one = |r: &CharRun| {
            (r.clock..r.clock + r.chars.len() as u32)
              .map(|n| (r.client, n))
              .collect::<Vec<_>>()
          };
          let flat: Vec<_> = runs.iter().flat_map(one).collect();
          assert_eq!(flat, slow(&docs.docs[&block], &names, i), "seed {seed}");
          assert_eq!(flat.len(), chars(&now, i));
          assert!(flat.iter().all(|(c, n)| names.known().has(*c, *n)));
          for (client, clock) in flat {
            let found = names.paragraphs_with(|c, range| c == client && range.contains(&clock));
            assert_eq!(found, [i], "seed {seed}");
          }
        }
        // who is new was not known before
        if let Some((old, known)) = before.replace((all.clone(), names.known().clone())) {
          for r in all.iter().flatten() {
            let was =
              |o: &&CharRun| o.client == r.client && (o.clock..o.clock + o.chars.len() as u32).contains(&r.clock);
            assert_eq!(
              old.iter().flatten().any(|o| was(&o)),
              known.has(r.client, r.clock),
              "seed {seed}"
            );
          }
        }
      }
    });
  }

  #[test]
  fn names_of_a_long_text_take_linear_time() {
    assert!(is_linear(500, |n| {
      let block = BlockId::new();
      let item = |i: usize| {
        TextItem::Paragraph(Paragraph {
          runs: vec![TextRun::plain(format!("paragraph {i} with some words"))],
          ..Default::default()
        })
      };
      let old = TextContent {
        items: (0..n).map(item).collect(),
      };
      let mut new = old.clone();
      for item in new.items.iter_mut().step_by(2) {
        if let TextItem::Paragraph(p) = item {
          p.runs.push(TextRun::plain("!"));
        }
      }
      let mut docs = TextDocs::default();
      docs.replaced(block, Some(7));
      let update = docs.update(block, &old, &new, 9).unwrap();
      let now = docs.apply(block, &old, &update).unwrap();
      let start = Instant::now();
      let names = docs.names(block, &now).unwrap();
      assert_eq!(names.paragraphs_with(|c, _| c == 9).len(), n.div_ceil(2));
      start.elapsed().as_secs_f64() * 1e3
    }));
  }
}
