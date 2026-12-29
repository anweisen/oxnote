//! Highlights on typed text as undo steps (M18-11): by the numbers of the characters they are on, so that they are found
//! again whatever others typed, deleted or marked meanwhile. The text itself is only worked out from the one that is
//! there when they are done.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;

use oxnote_core::{BlockId, Color, NodeId, PageId, Paragraph, TextContent, TextItem};
use oxnote_store::text::{CharRun, KnownChars, TextId, TextNames};

use crate::text;

/// Other highlights for some characters of a text block.
#[derive(Clone, Debug, PartialEq)]
pub struct Marks {
  pub id: BlockId,
  pub page: PageId,
  /// Items of the whole text.
  pub items: usize,
  text: TextId,
  /// What was in the text then: all else came later.
  known: KnownChars,
  paragraphs: Vec<Known>,
  /// In the order of their numbers.
  spans: Vec<Span>,
  twins: Vec<Twin>,
}

/// A paragraph with marks as it was then. One that looks the same has its characters at the same places, also if undo
/// wrote some of them again, which are others for the log.
#[derive(Clone, Debug, PartialEq)]
struct Known {
  item: usize,
  id: NodeId,
  looks: u64,
}

#[derive(Clone, Debug, PartialEq)]
struct Span {
  client: u64,
  clocks: Range<u32>,
  /// The first one's place, in which of `Marks::paragraphs`.
  paragraph: usize,
  char: usize,
  from: Option<Color>,
  to: Option<Color>,
  /// The number of its word, if there are [`Twin`]s of it.
  word: Option<usize>,
}

/// The word of a mark once more in its paragraph, where the mark does not change it. What another device deletes is worked
/// out from the text before and after, so where one of two equal words goes, the log can name the other one: only a
/// different highlight tells which one it was.
#[derive(Clone, Debug, PartialEq)]
struct Twin {
  word: usize,
  /// Who wrote its first character, and the number of that.
  client: u64,
  clock: u32,
  color: Option<Color>,
}

/// Characters of a paragraph, their highlight and what becomes of it.
#[derive(Clone)]
struct Recolored {
  chars: Range<usize>,
  from: Option<Color>,
  to: Option<Color>,
  word: Option<usize>,
}

/// Characters next to each other that are alike for some marks.
struct Part {
  run: CharRun,
  color: Option<Color>,
  /// What the marks make of them.
  span: Option<usize>,
  later: bool,
  becomes: Option<Option<Color>>,
}

impl Marks {
  /// `to` on the characters `ranges` of paragraphs of `text`, which has `names`; `None` if they have it.
  pub fn new(
    (id, page): (BlockId, PageId),
    text: &TextContent,
    names: &TextNames,
    on: impl IntoIterator<Item = (usize, Vec<Range<usize>>)>,
    to: Option<Color>,
  ) -> Option<Self> {
    let mut out = Self::none((id, page), text, names);
    for (item, ranges) in on {
      let Some(TextItem::Paragraph(p)) = text.items.get(item) else {
        continue;
      };
      let runs = names.paragraph(item);
      let colors = colored(p, &runs)?;
      let chars: Vec<char> = p.runs.iter().flat_map(|r| r.text.chars()).collect();
      let mut spans = Vec::new();
      for range in &ranges {
        for (run, from) in colors.iter().filter(|(_, from)| *from != to) {
          let chars = run.chars.start.max(range.start)..run.chars.end.min(range.end);
          let (from, word) = (*from, None);
          spans.extend((!chars.is_empty()).then_some(Recolored { chars, from, to, word }));
        }
      }
      let spans = with_twins(spans, &chars, &colors, &mut out.twins);
      out.push(item, p, &runs, &spans);
    }
    out.in_order()
  }

  fn none((id, page): (BlockId, PageId), text: &TextContent, names: &TextNames) -> Self {
    Self {
      id,
      page,
      items: text.items.len(),
      text: names.id(),
      known: names.known().clone(),
      paragraphs: Vec::new(),
      spans: Vec::new(),
      twins: Vec::new(),
    }
  }

  /// Adds `spans` of paragraph `item`, which is `p` now and has the characters `runs`.
  fn push(&mut self, item: usize, p: &Paragraph, runs: &[CharRun], spans: &[Recolored]) {
    if spans.is_empty() {
      return;
    }
    for Recolored { chars, from, to, word } in spans {
      let first = runs.partition_point(|r| r.chars.end <= chars.start);
      for run in runs[first..].iter().take_while(|r| r.chars.start < chars.end) {
        let (a, b) = (run.chars.start.max(chars.start), run.chars.end.min(chars.end));
        let clock = |char: usize| run.clock + (char - run.chars.start) as u32;
        self.spans.push(Span {
          client: run.client,
          clocks: clock(a)..clock(b),
          paragraph: self.paragraphs.len(),
          char: a,
          from: *from,
          to: *to,
          word: *word,
        });
      }
    }
    let (id, looks) = (p.id, looks(p));
    self.paragraphs.push(Known { item, id, looks });
  }

  fn in_order(mut self) -> Option<Self> {
    self.spans.sort_unstable_by_key(|s| (s.client, s.clocks.start));
    self.spans.dedup_by(|b, a| {
      let same = (a.client, a.paragraph, a.from, a.to, a.word) == (b.client, b.paragraph, b.from, b.to, b.word);
      let on = same && (a.clocks.end, a.char + a.clocks.len()) == (b.clocks.start, b.char);
      if on {
        a.clocks.end = b.clocks.end;
      }
      on
    });
    (!self.spans.is_empty()).then_some(self)
  }

  /// Does it to `text`, which has `names` and may be another one by now. Characters that are gone are left out. With
  /// `check` (undo and redo) only where the highlight still is what it was, and also to what was typed since and is only
  /// marked because it stands in this mark. Returns what was done, and whether nothing was refused.
  pub fn apply(&self, text: &mut TextContent, names: &TextNames, check: bool) -> (Option<Self>, bool) {
    let mut done = Self::none((self.id, self.page), text, names);
    done.twins.clone_from(&self.twins);
    let mut all = true;
    let mut found = vec![None; self.paragraphs.len()];
    for (k, known) in self.paragraphs.iter().enumerate() {
      let is_it = |i: &TextItem| matches!(i, TextItem::Paragraph(p) if p.id == known.id);
      let there = text.items.get(known.item).is_some_and(is_it).then_some(known.item);
      let there = there.or_else(|| text.items.iter().position(is_it));
      if let Some(item) = there
        && let Some(TextItem::Paragraph(p)) = text.items.get_mut(item)
        && looks(p) == known.looks
      {
        let of_it = self.spans.iter().filter(|s| s.paragraph == k);
        let spans = of_it.map(|s| Recolored {
          chars: s.char..s.char + s.clocks.len(),
          from: s.from,
          to: s.to,
          word: s.word,
        });
        done.recolor(item, p, &names.paragraph(item), &spans.collect::<Vec<_>>());
        found[k] = Some(item);
      }
    }
    if found.contains(&None) {
      if names.id() != self.text {
        return (None, false);
      }
      let has = |client, clocks: Range<u32>| {
        let span = self.spans.get(self.first_after(client, clocks.start));
        span.is_some_and(|s| s.client == client && s.clocks.start < clocks.end)
      };
      for item in names.paragraphs_with(has) {
        if found.contains(&Some(item)) {
          continue;
        }
        let Some(TextItem::Paragraph(p)) = text.items.get_mut(item) else {
          return (None, false);
        };
        let runs = names.paragraph(item);
        let Some((spans, complete)) = self.recolored(p, &runs, check) else {
          return (None, false);
        };
        all &= complete;
        done.recolor(item, p, &runs, &spans);
      }
    }
    let done = done.in_order();
    let all = all && done.is_some();
    (done, all)
  }

  /// Does `spans` to `p` and notes it as done.
  fn recolor(&mut self, item: usize, p: &mut Paragraph, runs: &[CharRun], spans: &[Recolored]) {
    for s in spans.chunk_by(|a, b| a.chars.end == b.chars.start && a.to == b.to) {
      let (from, end) = (s[0].chars.start, s[s.len() - 1].chars.end);
      text::restyle(p, from, end, &|style| style.highlight = s[0].to);
    }
    self.push(item, p, runs, spans);
  }

  /// What is to be done to `p`, which has the characters `runs`, and whether nothing is refused.
  fn recolored(&self, p: &Paragraph, runs: &[CharRun], check: bool) -> Option<(Vec<Recolored>, bool)> {
    let mut parts = self.parts(p, runs)?;
    let gone = self.twins_gone(&parts, runs);
    let mut all = true;
    for part in &mut parts {
      let Some(s) = part.span.map(|i| &self.spans[i]) else {
        continue;
      };
      // a word that may be another one is not of this mark
      if part.color == s.to || gone.iter().any(|t| (Some(t.word), t.color) == (s.word, part.color)) {
        continue;
      }
      // of what another device marked in another colour, undo takes nothing
      if check && part.color != s.from {
        all = false;
        continue;
      }
      part.becomes = Some(s.to);
    }
    if check {
      inherit(&mut parts);
    }
    let spans = parts.into_iter().filter_map(|p| {
      Some(Recolored {
        chars: p.run.chars,
        from: p.color,
        to: p.becomes?,
        word: p.span.and_then(|i| self.spans[i].word),
      })
    });
    Some((spans.collect(), all))
  }

  /// The twins of words of `parts` that are not in the paragraph with the characters `runs` any more, one of each kind:
  /// a word like them with their highlight may be the one that is gone.
  fn twins_gone(&self, parts: &[Part], runs: &[CharRun]) -> Vec<&Twin> {
    let mut words: Vec<usize> = parts.iter().filter_map(|p| self.spans[p.span?].word).collect();
    words.sort_unstable();
    words.dedup();
    let mut there: Vec<_> = runs.iter().map(|r| (r.client, r.clock, r.chars.len())).collect();
    there.sort_unstable();
    let is_there = |t: &Twin| {
      let i = there.partition_point(|r| (r.0, r.1) <= (t.client, t.clock));
      let last = i.checked_sub(1).map(|i| there[i]);
      last.is_some_and(|(client, clock, len)| client == t.client && ((t.clock - clock) as usize) < len)
    };
    let mut gone: Vec<&Twin> = Vec::new();
    for word in words {
      let first = self.twins.partition_point(|t| t.word < word);
      for t in self.twins[first..].iter().take_while(|t| t.word == word) {
        if !is_there(t) && !gone.iter().any(|g| (g.word, g.color) == (word, t.color)) {
          gone.push(t);
        }
      }
    }
    gone
  }

  /// The first span that ends after number `clock` of `client`, or one of a later client.
  fn first_after(&self, client: u64, clock: u32) -> usize {
    (self.spans).partition_point(|s| (s.client, s.clocks.end) <= (client, clock))
  }

  fn parts(&self, p: &Paragraph, runs: &[CharRun]) -> Option<Vec<Part>> {
    let mut parts = Vec::new();
    for (run, color) in colored(p, runs)? {
      let end = run.clock + run.chars.len() as u32;
      let mut at = run.clock;
      while at < end {
        let i = self.first_after(run.client, at);
        let next = self
          .spans
          .get(i)
          .filter(|s| s.client == run.client && s.clocks.start < end);
        let span = next.filter(|s| s.clocks.start <= at).map(|_| i);
        let mut to = match (next, span) {
          (Some(s), Some(_)) => s.clocks.end.min(end),
          (Some(s), None) => s.clocks.start,
          (None, _) => end,
        };
        let later = !self.known.has(run.client, at);
        if !later && !self.known.has(run.client, to - 1) {
          to = self.known.end(run.client);
        }
        let start = run.chars.start + (at - run.clock) as usize;
        parts.push(Part {
          run: CharRun {
            chars: start..start + (to - at) as usize,
            clock: at,
            ..run
          },
          color,
          span,
          later,
          becomes: None,
        });
        at = to;
      }
    }
    Some(parts)
  }

  pub fn into_inverse(mut self) -> Self {
    for s in &mut self.spans {
      std::mem::swap(&mut s.from, &mut s.to);
    }
    self
  }
}

/// A number for the text and the highlights of `p`.
fn looks(p: &Paragraph) -> u64 {
  let mut hash = DefaultHasher::new();
  let mut color = None;
  for r in p.runs.iter().filter(|r| !r.text.is_empty()) {
    if r.style.highlight != color {
      color = r.style.highlight;
      // no byte of a text
      hash.write_u8(0xff);
      color.map(|c| [c.r, c.g, c.b, c.a]).hash(&mut hash);
    }
    hash.write(r.text.as_bytes());
  }
  hash.finish()
}

/// How many characters away from a mark a [`Twin`] is looked for.
const NEAR: usize = 1000;

/// `spans` of the paragraph `text`, cut at the words that are near them once more. Those go into `twins`.
fn with_twins(
  spans: Vec<Recolored>,
  text: &[char],
  colors: &[(CharRun, Option<Color>)],
  twins: &mut Vec<Twin>,
) -> Vec<Recolored> {
  let (Some(first), Some(last)) = (spans.first(), spans.last()) else {
    return spans;
  };
  let near = first.chars.start.saturating_sub(NEAR)..text.len().min(last.chars.end + NEAR);
  let (marked, others): (Vec<_>, Vec<_>) = words(text, near).partition(|w| {
    let i = spans.partition_point(|s| s.chars.end <= w.start);
    spans.get(i).is_some_and(|s| s.chars.start < w.end)
  });
  let mut numbers: HashMap<&[char], Option<usize>> = marked.iter().map(|w| (&text[w.clone()], None)).collect();
  let before = twins.len();
  for w in others {
    let of_it = colors.get(colors.partition_point(|(r, _)| r.chars.end <= w.start));
    if let (Some(number), Some((run, color))) = (numbers.get_mut(&text[w.clone()]), of_it) {
      twins.push(Twin {
        word: *number.get_or_insert(twins.len()),
        client: run.client,
        clock: run.clock + (w.start - run.chars.start) as u32,
        color: *color,
      });
    }
  }
  twins[before..].sort_by_key(|t| t.word);
  let mut out = Vec::with_capacity(spans.len());
  for s in spans {
    let mut at = s.chars.start;
    let first = marked.partition_point(|w| w.end <= at);
    for w in marked[first..].iter().take_while(|w| w.start < s.chars.end) {
      let word = numbers[&text[w.clone()]];
      if word.is_some() {
        let (start, end) = (w.start.max(at), w.end.min(s.chars.end));
        out.push(Recolored { chars: at..start, ..s });
        out.push(Recolored {
          chars: start..end,
          word,
          ..s
        });
        at = end;
      }
    }
    out.push(Recolored {
      chars: at..s.chars.end,
      ..s
    });
  }
  out.retain(|s| !s.chars.is_empty());
  out
}

/// Where the words `within` a part of `text` are, without what is around them.
fn words(text: &[char], within: Range<usize>) -> impl Iterator<Item = Range<usize>> {
  let mut end = within.start;
  let parts = text[within].chunk_by(|a, b| a.is_alphanumeric() == b.is_alphanumeric());
  parts.filter_map(move |part| {
    let start = end;
    end += part.len();
    part[0].is_alphanumeric().then_some(start..end)
  })
}

/// Characters typed since that have the highlight of a mark before them, or behind them at its start, go with it. What
/// is typed takes the highlight before it: where that is of older characters that stay, it is theirs.
fn inherit(parts: &mut [Part]) {
  let is_new = |p: &Part| p.later && p.span.is_none();
  let mut start = 0;
  while start < parts.len() {
    if !is_new(&parts[start]) {
      start += 1;
      continue;
    }
    let end = start + parts[start..].iter().take_while(|p| is_new(p)).count();
    let before = start.checked_sub(1).map(|i| (parts[i].color, parts[i].becomes));
    let behind = parts.get(end).map(|p| (p.color, p.becomes));
    match (before, behind) {
      (Some((Some(color), Some(to))), _) => {
        let new = parts[start..end].iter_mut().take_while(|p| p.color == Some(color));
        new.for_each(|p| p.becomes = Some(to));
      }
      (before, Some((Some(color), Some(to)))) if before.is_none_or(|b| b.0 != Some(color)) => {
        let new = parts[start..end]
          .iter_mut()
          .rev()
          .take_while(|p| p.color == Some(color));
        new.for_each(|p| p.becomes = Some(to));
      }
      _ => {}
    }
    start = end;
  }
}

/// `runs`, all characters of `p`, in pieces of one highlight; `None` if `p` has others.
fn colored(p: &Paragraph, runs: &[CharRun]) -> Option<Vec<(CharRun, Option<Color>)>> {
  let mut out = Vec::with_capacity(runs.len());
  let mut styles = p.runs.iter().map(|r| (r.text.chars().count(), r.style.highlight));
  let (mut left, mut color) = (0, None);
  for run in runs {
    let mut at = run.chars.start;
    while at < run.chars.end {
      while left == 0 {
        (left, color) = styles.next()?;
      }
      let end = run.chars.end.min(at + left);
      left -= end - at;
      let clock = run.clock + (at - run.chars.start) as u32;
      let chars = at..end;
      out.push((CharRun { chars, clock, ..*run }, color));
      at = end;
    }
  }
  (left == 0 && styles.all(|s| s.0 == 0)).then_some(out)
}

#[cfg(test)]
mod tests {
  use oxnote_core::{Block, BlockContent, Notebook, Page, Point, Section, SectionEntry, SectionId, TextRun};
  use oxnote_store::{MemoryStorage, Store, into_ops};

  use super::*;

  const YELLOW: Option<Color> = Some(Color::rgb(255, 235, 0));
  const GREEN: Option<Color> = Some(Color::rgb(0, 235, 0));

  type Runs<'a> = &'a [(&'a str, Option<Color>)];

  fn set(text: &mut TextContent, runs: Runs) {
    let TextItem::Paragraph(p) = &mut text.items[0] else {
      unreachable!()
    };
    let run = |(text, highlight): &(&str, Option<Color>)| {
      let mut run = TextRun::plain(*text);
      run.style.highlight = *highlight;
      run
    };
    p.runs = runs.iter().map(run).collect();
  }

  /// One paragraph in a store, where it can be edited.
  struct Doc {
    store: Store<MemoryStorage>,
    block: (BlockId, PageId),
  }

  impl Doc {
    fn new(runs: Runs) -> Self {
      let mut text = TextContent {
        items: vec![TextItem::Paragraph(Paragraph::default())],
      };
      set(&mut text, runs);
      let mut page = Page::new("P");
      let block = Block::new(Point::ZERO, BlockContent::Text(text));
      let ids = (block.id, page.id);
      page.blocks.push(block);
      let mut nb = Notebook::new("N");
      nb.entries.push(SectionEntry::Section(Section {
        id: SectionId::new(),
        name: "S".into(),
        color: None,
        pages: vec![page],
      }));
      let mut store = Store::create(MemoryStorage::new(), nb.id, SectionId::new().0).unwrap();
      store.apply(into_ops(nb), 0).unwrap();
      Self { store, block: ids }
    }

    fn text(&mut self) -> TextContent {
      self.store.text_base(self.block.0).unwrap().unwrap().content().clone()
    }

    fn put(&mut self, text: &TextContent) {
      let op = self.store.text_update(self.block.0, text).unwrap();
      self.store.apply(op.into_iter().collect(), 0).unwrap();
    }

    fn edit(&mut self, runs: Runs) {
      let mut text = self.text();
      set(&mut text, runs);
      self.put(&text);
    }

    /// `to` on `chars`.
    fn mark(&mut self, chars: Range<usize>, to: Option<Color>) -> Marks {
      let names = self.store.text_names(self.block.0).unwrap().unwrap();
      Marks::new(self.block, &self.text(), &names, [(0, vec![chars])], to).unwrap()
    }

    fn apply(&mut self, marks: &Marks, check: bool) -> (Option<Marks>, bool) {
      let names = self.store.text_names(self.block.0).unwrap().unwrap();
      let mut text = self.text();
      let done = marks.apply(&mut text, &names, check);
      self.put(&text);
      done
    }

    fn shown(&mut self) -> Vec<(String, Option<Color>)> {
      let text = self.text();
      let TextItem::Paragraph(p) = &text.items[0] else {
        unreachable!()
      };
      let mut out: Vec<(String, Option<Color>)> = Vec::new();
      for r in &p.runs {
        match out.last_mut().filter(|o| o.1 == r.style.highlight) {
          Some(last) => last.0 += &r.text,
          None => out.push((r.text.clone(), r.style.highlight)),
        }
      }
      out
    }
  }

  fn is(runs: Runs) -> Vec<(String, Option<Color>)> {
    runs.iter().map(|(t, c)| (t.to_string(), *c)).collect()
  }

  /// "brown" marked in `before`, then `edits` by others, then undo: what there is then, and whether nothing was refused.
  fn undone(before: Runs, edits: &[Runs]) -> (Vec<(String, Option<Color>)>, bool) {
    let mut doc = Doc::new(before);
    let text: String = before.iter().map(|r| r.0).collect();
    let at = text[..text.find("brown").unwrap()].chars().count();
    let marks = doc.mark(at..at + 5, YELLOW);
    let done = doc.apply(&marks, false).0.unwrap();
    edits.iter().for_each(|e| doc.edit(e));
    let (_, all) = doc.apply(&done.into_inverse(), true);
    (doc.shown(), all)
  }

  #[test]
  fn marks_stay_on_their_characters() {
    let mut doc = Doc::new(&[("ä 🙂 quick brown fox", None)]);
    let marks = doc.mark(10..15, YELLOW);
    doc.edit(&[("ä 🙂 quick brown fox!", None)]);
    doc.edit(&[("brown? The ä 🙂 quick brown fox!", None)]);
    // typed into the word: only its own characters
    doc.edit(&[("brown? The ä 🙂 quick br-own fox!", None)]);
    let (done, all) = doc.apply(&marks, false);
    assert!(all);
    let marked = [
      ("brown? The ä 🙂 quick ", None),
      ("br", YELLOW),
      ("-", None),
      ("own", YELLOW),
      (" fox!", None),
    ];
    assert_eq!(doc.shown(), is(&marked));
    let (done, all) = doc.apply(&done.unwrap().into_inverse(), true);
    assert!(all);
    assert_eq!(doc.shown(), is(&[("brown? The ä 🙂 quick br-own fox!", None)]));
    // the word is gone
    doc.edit(&[("brown? The ä 🙂 quick fox!", None)]);
    assert_eq!(doc.apply(&done.unwrap().into_inverse(), true), (None, false));
  }

  #[test]
  fn undo_takes_what_was_typed_into_the_mark() {
    let start: Runs = &[("a quick brown fox", None)];
    let edits: [(Runs, &str); 3] = [
      (
        &[("a quick ", None), ("brownish", YELLOW), (" fox", None)],
        "a quick brownish fox",
      ),
      (
        &[("a quick ", None), ("redbrown", YELLOW), (" fox", None)],
        "a quick redbrown fox",
      ),
      (
        &[("a quick ", None), ("bro-wn", YELLOW), (" fox", None)],
        "a quick bro-wn fox",
      ),
    ];
    for (edit, text) in edits {
      assert_eq!(undone(start, &[edit]), (is(&[(text, None)]), true));
    }
  }

  /// A limit: with the same colour the text is the same as if it had been typed into the mark.
  #[test]
  fn undo_takes_a_colour_set_on_purpose_on_what_was_typed_right_behind() {
    let start: Runs = &[("news", None), (" brown", None)];
    let typed: Runs = &[("news ", None), ("brown today", YELLOW)];
    let black: Runs = &[("news ", None), ("brown", YELLOW), (" today", GREEN)];
    assert_eq!(
      undone(start, &[typed, black, typed]),
      (is(&[("news brown today", None)]), true)
    );
    assert_eq!(
      undone(start, &[typed, black]).0,
      is(&[("news brown", None), (" today", GREEN)])
    );
  }

  #[test]
  fn undo_leaves_what_others_marked() {
    let start: Runs = &[("a quick brown fox", None)];
    // another colour on some of it
    let green: Runs = &[
      ("a quick ", None),
      ("br", YELLOW),
      ("ow", GREEN),
      ("n", YELLOW),
      (" fox", None),
    ];
    let left: Runs = &[("a quick br", None), ("ow", GREEN), ("n fox", None)];
    assert_eq!(undone(start, &[green]), (is(left), false));
    // the same one on what was there before, and on what is typed behind that
    let more: Runs = &[("a quick ", None), ("brown fox", YELLOW)];
    let typed: Runs = &[("a quick ", None), ("brown foxes", YELLOW)];
    let left: Runs = &[("a quick brown", None), (" foxes", YELLOW)];
    assert_eq!(undone(start, &[more, typed]), (is(left), true));
    // typed behind a highlight from before the mark, right in front of it
    let start: Runs = &[("a ", None), ("quick ", YELLOW), ("brown fox", None)];
    let typed: Runs = &[("a ", None), ("quick red brown", YELLOW), (" fox", None)];
    let left: Runs = &[("a ", None), ("quick red ", YELLOW), ("brown fox", None)];
    assert_eq!(undone(start, &[typed]), (is(left), true));
    // the mark is gone already
    let plain: Runs = &[("a quick brown fox", None)];
    assert_eq!(undone(plain, &[plain]), (is(plain), false));
  }

  #[test]
  fn inverse_gives_every_colour_back() {
    let start: Runs = &[("a ", None), ("quick", YELLOW), (" br", GREEN), ("own fox", None)];
    let mut doc = Doc::new(start);
    let marks = doc.mark(0..14, None);
    let (done, all) = doc.apply(&marks, false);
    assert!(all);
    assert_eq!(doc.shown(), is(&[("a quick brown fox", None)]));
    assert!(doc.apply(&done.unwrap().into_inverse(), true).1);
    assert_eq!(doc.shown(), is(start));
  }

  /// Without "news " or without " news" it is the same text, and the log says for both that the second word went.
  #[test]
  fn a_mark_stays_if_its_word_may_be_another_one() {
    let two: Runs = &[("news ", None), ("news", YELLOW)];
    for (then, left) in [
      (&[("news", YELLOW)] as Runs, YELLOW),
      // the highlight says that it is the marked one that stayed
      (&[("news", GREEN)], GREEN),
    ] {
      let mut doc = Doc::new(two);
      let marks = doc.mark(0..4, YELLOW);
      let done = doc.apply(&marks, false).0.unwrap();
      doc.edit(then);
      assert_eq!(doc.apply(&done.into_inverse(), true), (None, false));
      assert_eq!(doc.shown(), is(&[("news", left)]));
    }
    // both are there, or the other one is marked otherwise
    let mut doc = Doc::new(two);
    let marks = doc.mark(0..4, YELLOW);
    let done = doc.apply(&marks, false).0.unwrap();
    doc.edit(&[("news", YELLOW), (" and ", None), ("news", YELLOW)]);
    assert!(doc.apply(&done.into_inverse(), true).1);
    assert_eq!(doc.shown(), is(&[("news and ", None), ("news", YELLOW)]));
    let mut doc = Doc::new(&[("news news", None)]);
    let marks = doc.mark(0..4, YELLOW);
    let done = doc.apply(&marks, false).0.unwrap();
    doc.edit(&[("news", YELLOW)]);
    assert!(doc.apply(&done.into_inverse(), true).1);
    assert_eq!(doc.shown(), is(&[("news", None)]));
  }

  #[test]
  fn a_text_written_anew_is_left_alone_unless_it_looks_the_same() {
    let again: Runs = &[("a quick brown fox", None)];
    for (new, done) in [(again, true), (&[("a brown fox", None)], false)] {
      let mut doc = Doc::new(again);
      let marks = doc.mark(8..13, YELLOW);
      let mut text = doc.text();
      set(&mut text, new);
      let op = oxnote_store::Op::UpdateBlock {
        id: doc.block.0,
        position: None,
        size: None,
        anchor: None,
        pos: None,
        content: Some(BlockContent::Text(text)),
      };
      doc.store.apply(vec![op], 0).unwrap();
      assert_eq!(doc.apply(&marks, false).1, done);
      let marked: Runs = &[("a quick ", None), ("brown", YELLOW), (" fox", None)];
      assert_eq!(doc.shown(), is(if done { marked } else { new }));
    }
  }
}
