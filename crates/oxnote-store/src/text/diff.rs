//! Which text stays when one text becomes another (M12-3): a few long stretches rather than many tiny ones, in time
//! linear in both.
//!
//! What both begin and end with stays. Of the rest, few changes are found exactly ([`few_changes`]), and among many
//! the words that both have say where they belong together ([`landmarks`]), which leaves shorter texts between them to
//! compare. What two texts have in common by chance goes at the end ([`thin`]).

use std::cell::Cell;

use super::ascending;
use super::marked::{NEW_BREAK, OLD_BREAK};

/// Bytes `old..old + len` of the one text that are bytes `new..new + len` of the other.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Same {
  pub(super) old: usize,
  pub(super) new: usize,
  pub(super) len: usize,
}

impl Same {
  pub(super) fn old_end(&self) -> usize {
    self.old + self.len
  }

  pub(super) fn new_end(&self) -> usize {
    self.new + self.len
  }
}

/// Whether `c` belongs to the character before it: the usual combining marks, emoji and Hangul.
fn joins(c: char) -> bool {
  matches!(c,
    '\u{300}'..='\u{36f}' | '\u{483}'..='\u{489}' | '\u{591}'..='\u{5bd}' | '\u{64b}'..='\u{65f}'
    | '\u{1160}'..='\u{11ff}' | '\u{1ab0}'..='\u{1aff}' | '\u{1dc0}'..='\u{1dff}' | '\u{200d}'
    | '\u{20d0}'..='\u{20ff}' | '\u{fe00}'..='\u{fe0f}' | '\u{fe20}'..='\u{fe2f}'
    | '\u{1f3fb}'..='\u{1f3ff}' | '\u{e0020}'..='\u{e007f}' | '\u{e0100}'..='\u{e01ef}')
}

/// The characters before and after `at`; `None` inside of one.
fn beside(s: &str, at: usize) -> Option<(Option<char>, Option<char>)> {
  let (before, after) = s.split_at_checked(at)?;
  Some((before.chars().next_back(), after.chars().next()))
}

/// Whether what is before and after `at` are no parts of one character as people see it.
fn is_cut(s: &str, at: usize) -> bool {
  let (a, b) = match beside(s, at) {
    None => return false,
    Some((Some(a), Some(b))) => (a, b),
    Some(_) => return true,
  };
  let flag = |c| matches!(c, '\u{1f1e6}'..='\u{1f1ff}');
  matches!(a, OLD_BREAK | NEW_BREAK)
    || matches!(b, OLD_BREAK | NEW_BREAK)
    || !(joins(b) || a == '\u{200d}' || flag(a) && flag(b))
}

/// Whether `c` is a word by itself, as in Chinese and Japanese, which have no spaces. Emoji are too.
fn is_word(c: char) -> bool {
  c >= '\u{2e80}'
    && !matches!(c, '\u{3000}'..='\u{3004}' | '\u{3008}'..='\u{3020}' | '\u{ac00}'..='\u{d7ff}' | '\u{ff00}'..='\u{ff0f}')
}

fn is_letter(c: char) -> bool {
  c.is_alphanumeric() || c == '_' || joins(c)
}

/// Whether no word goes on from before `at` to behind it.
fn is_edge(s: &str, at: usize) -> bool {
  match beside(s, at) {
    None => false,
    Some((Some(a), Some(b))) => is_word(a) || is_word(b) || !(is_letter(a) && is_letter(b)),
    Some(_) => true,
  }
}

/// How much `a` and `b` begin with that is the same.
fn same_start<T: PartialEq>(a: &[T], b: &[T]) -> usize {
  let blocks = a.as_chunks::<64>().0.iter().zip(b.as_chunks::<64>().0);
  let blocks = blocks.take_while(|(x, y)| x == y).count() * 64;
  let rest = a.iter().zip(b).skip(blocks);
  blocks + rest.take_while(|(x, y)| x == y).count()
}

/// The same for their ends.
fn same_end(a: &[u8], b: &[u8]) -> usize {
  let blocks = a.rchunks_exact(64).zip(b.rchunks_exact(64));
  let blocks = blocks.take_while(|(x, y)| x == y).count() * 64;
  let rest = a.iter().rev().zip(b.iter().rev()).skip(blocks);
  blocks + rest.take_while(|(x, y)| x == y).count()
}

/// Bytes that `a` and `b` have in common at the start and, of the rest, at the end.
pub(super) fn common(a: &str, b: &str) -> (usize, usize) {
  let mut start = same_start(a.as_bytes(), b.as_bytes());
  while !(is_cut(a, start) && is_cut(b, start)) {
    start -= 1;
  }
  let rest = |s| str::as_bytes(s).get(start..).unwrap_or_default();
  let mut end = same_end(rest(a), rest(b));
  while !(is_cut(a, a.len() - end) && is_cut(b, b.len() - end)) {
    end -= 1;
  }
  (start, end)
}

/// How much longer a commit may take than one that writes each paragraph again from its first change to its last. All
/// is counted in bytes that could be written in the same time, about 2.5 ns each: comparing takes some, and so does what
/// stays, as Yrs takes the text apart at both ends of it, here and on every device that reads it. What stays is not
/// written, which pays for that.
pub(super) struct Budget(pub(super) isize);

impl Budget {
  /// About 0.06 ms: enough for ten places close to each other at the start of 200 KB.
  const COMMIT: isize = 24_000;
  /// For each step of [`few_changes`].
  const STEP: isize = 3;
  /// So many bytes of each text are compared in the time in which one is written. What one of them has more has to be
  /// written or deleted anyway.
  const COMPARED: isize = 2;
  /// For taking a text apart at one place, and so many bytes behind it, which are copied, for one more.
  const PLACE: isize = 400;
  const COPIED: isize = 100;

  pub(super) fn new() -> Self {
    Self(Self::COMMIT)
  }

  /// What it takes to take a paragraph apart that goes on for `behind` bytes.
  fn split(behind: usize) -> isize {
    Self::PLACE + behind as isize / Self::COPIED
  }
}

/// The text of `old` that stays in `new`, in order and without empty stretches: what both begin and end with, and of
/// what is between as much as `budget` allows, the longest stretches first.
pub(super) fn same(old: &str, new: &str, budget: &mut Budget) -> Vec<Same> {
  let (start, end) = common(old, new);
  let (old_end, new_end) = (old.len() - end, new.len() - end);
  let mut out = Vec::new();
  push(&mut out, 0, 0, start);
  if start < old_end && start < new_end {
    let part = [start, old_end, start, new_end];
    let texts = Texts {
      old,
      new,
      left: Cell::new(budget.0),
    };
    let mut found = Vec::new();
    if budget.0 > 0 {
      texts.compare(part, ROUNDS, &mut found);
    } else {
      found.extend(texts.middle(part));
    }
    texts.cut(&mut found);
    found = thin(&texts, found, part);
    // what one paragraph saves is not for others to use: these are estimates
    budget.0 = affordable(&mut found, part, old.len(), texts.left.get()).min(budget.0);
    texts.grow(found, part, &mut out);
  }
  push(&mut out, old_end, new_end, end);
  slide(old, new, &mut out);
  out
}

fn push(out: &mut Vec<Same>, old: usize, new: usize, len: usize) {
  match out.last_mut() {
    _ if len == 0 => {}
    Some(s) if (s.old_end(), s.new_end()) == (old, new) => s.len += len,
    _ => out.push(Same { old, new, len }),
  }
}

/// Text put in or taken out can often be said to begin a few characters earlier: `ab |ac |ad` or `ab a|c a|d`. Then it
/// begins where a word does, so that what another device puts in at the same place does not come into a word.
fn slide(old: &str, new: &str, same: &mut [Same]) {
  for i in 1..same.len() {
    let Some([a, b]) = same.get_mut(i - 1..=i).and_then(|s| s.first_chunk_mut::<2>()) else {
      return;
    };
    let (text, from, to) = match (b.old - a.old_end(), b.new - a.new_end()) {
      (0, _) => (new, a.new_end(), b.new),
      (_, 0) => (old, a.old_end(), b.old),
      _ => continue,
    };
    if is_edge(text, from) && is_edge(text, to) {
      continue;
    }
    let bytes = text.as_bytes();
    let steps = (1..a.len).take_while(|n| n <= &64 && bytes.get(from - n) == bytes.get(to - n));
    let fits = |n: &usize| {
      [from - n, to - n]
        .iter()
        .all(|at| is_edge(text, *at) && is_cut(text, *at))
    };
    if let Some(n) = steps.into_iter().find(fits) {
      a.len -= n;
      (b.old, b.new, b.len) = (b.old - n, b.new - n, b.len + n);
    }
  }
}

/// How often the texts between [`landmarks`] are compared again.
const ROUNDS: usize = 5;
/// Up to that many bytes, and four times as many in the other text, each word is a landmark.
const SHORT: usize = 256;
/// Texts that have less than that part in common, and more than a few changes, are different ones.
const FEW: usize = 8;

/// From, to in the old text, and from, to in the new one.
type Part = [usize; 4];

struct Texts<'a> {
  old: &'a str,
  new: &'a str,
  /// Of the [`Budget`].
  left: Cell<isize>,
}

impl Texts<'_> {
  fn bytes(&self, [a, b, c, d]: Part) -> (&[u8], &[u8]) {
    let old = self.old.as_bytes().get(a..b).unwrap_or_default();
    (old, self.new.as_bytes().get(c..d).unwrap_or_default())
  }

  fn compare(&self, part: Part, rounds: usize, out: &mut Vec<Same>) {
    let [from, to, new_from, new_to] = part;
    let (a, b) = self.bytes(part);
    if a.is_empty() || b.is_empty() || self.left.get() < 0 {
      return;
    }
    let at = |s: Same| Same {
      old: s.old + from,
      new: s.new + new_from,
      len: s.len,
    };
    let mut steps = 0;
    let few = if a.is_ascii() && b.is_ascii() {
      few_changes(a, b, &mut steps)
    } else {
      self.few_characters(part, &mut steps)
    };
    let took = steps as isize * Budget::STEP + a.len().min(b.len()) as isize / Budget::COMPARED;
    self.left.set(self.left.get() - took);
    if let Some(found) = few {
      return out.extend(found.into_iter().map(at));
    }
    if rounds == 0 {
      return;
    }
    let mut found: Vec<Same> = Vec::new();
    for (i, j) in landmarks(a, b) {
      let last = found.last().map_or((0, 0), |s| (s.old_end(), s.new_end()));
      if i < last.0 || j < last.1 {
        continue;
      }
      let (behind, other_behind) = (a.get(i..).unwrap_or_default(), b.get(j..).unwrap_or_default());
      let len = same_start(behind, other_behind);
      if len > 0 {
        let before = a.get(last.0..i).unwrap_or_default();
        let more = same_end(before, b.get(last.1..j).unwrap_or_default());
        push(&mut found, i - more, j - more, more + len);
      }
    }
    let mut found = found.into_iter().map(at).collect();
    self.cut(&mut found);
    let found = thin(self, found, part);
    if found.iter().map(|s| s.len).sum::<usize>() < a.len().min(b.len()) / FEW {
      return;
    }
    let (mut old_at, mut new_at) = (from, new_from);
    for s in found {
      self.compare([old_at, s.old, new_at, s.new], rounds - 1, out);
      out.push(s);
      (old_at, new_at) = (s.old_end(), s.new_end());
    }
    if (old_at, new_at) != (from, new_from) {
      self.compare([old_at, to, new_at, new_to], rounds - 1, out);
    }
  }

  /// What is around the middle of the old text, if the new one has that at about the same place: most of a text of which
  /// only the ends change. Takes next to no time.
  fn middle(&self, part: Part) -> Option<Same> {
    const KEY: usize = 8;
    const FAR: usize = 64;
    let (old, new) = self.bytes(part);
    let at = old.len() / 2;
    let key = old.get(at..)?.first_chunk::<KEY>()?;
    let there = (at + new.len()).saturating_sub(old.len());
    let from = at.min(there).saturating_sub(FAR);
    let near = new.get(from..new.len().min(at.max(there) + FAR + KEY))?;
    let there = from + near.windows(KEY).position(|w| w == key)?;
    let before = same_end(old.get(..at)?, new.get(..there)?);
    let [from, _, new_from, _] = part;
    Some(Same {
      old: from + at - before,
      new: new_from + there - before,
      len: before + same_start(old.get(at..)?, new.get(there..)?),
    })
  }

  /// [`few_changes`] for text whose characters have several bytes.
  fn few_characters(&self, [from, to, new_from, new_to]: Part, steps: &mut usize) -> Option<Vec<Same>> {
    let old: Vec<char> = self.old.get(from..to)?.chars().collect();
    let new: Vec<char> = self.new.get(new_from..new_to)?.chars().collect();
    let mut found = few_changes(&old, &new, steps)?;
    let bytes = |s: &[char]| s.iter().map(|c| c.len_utf8()).sum::<usize>();
    let mut last = Same { old: 0, new: 0, len: 0 };
    let (mut old_at, mut new_at) = (0, 0);
    for s in &mut found {
      let chars = *s;
      let len = bytes(old.get(chars.old..chars.old_end())?);
      old_at += bytes(old.get(last.old_end()..chars.old)?);
      new_at += bytes(new.get(last.new_end()..chars.new)?);
      *s = Same {
        old: old_at,
        new: new_at,
        len,
      };
      (old_at, new_at, last) = (old_at + len, new_at + len, chars);
    }
    Some(found)
  }

  /// Puts `found` into `out`, longer where the texts between go on alike.
  fn grow(&self, found: Vec<Same>, [from, to, new_from, new_to]: Part, out: &mut Vec<Same>) {
    let (mut old_at, mut new_at) = (from, new_from);
    let end = Same {
      old: to,
      new: new_to,
      len: 0,
    };
    for s in found.into_iter().chain([end]) {
      if let (Some(a), Some(b)) = (self.old.get(old_at..s.old), self.new.get(new_at..s.new)) {
        let (start, end) = common(a, b);
        push(out, old_at, new_at, start);
        push(out, s.old - end, s.new - end, end);
      }
      push(out, s.old, s.new, s.len);
      (old_at, new_at) = (s.old_end(), s.new_end());
    }
  }

  /// Takes off the ends of `found` what is a part of a character.
  fn cut(&self, found: &mut Vec<Same>) {
    let is_cut = |old, new| is_cut(self.old, old) && is_cut(self.new, new);
    found.retain_mut(|s| {
      while s.len > 0 && !is_cut(s.old, s.new) {
        (s.old, s.new, s.len) = (s.old + 1, s.new + 1, s.len - 1);
      }
      while s.len > 0 && !is_cut(s.old_end(), s.new_end()) {
        s.len -= 1;
      }
      s.len > 0
    });
  }

  /// Whether there is a word in `s` that is a whole one in both texts.
  fn has_word(&self, s: &Same) -> bool {
    let Some(text) = self.old.get(s.old..s.old_end()) else {
      return false;
    };
    let is_edge = |at: usize| is_edge(self.old, s.old + at) && is_edge(self.new, s.new + at);
    let mut open = is_edge(0);
    let mut in_word = false;
    for c in text.chars() {
      if is_word(c) {
        return true;
      }
      let letter = is_letter(c);
      if in_word && !letter && open {
        return true;
      }
      open |= !letter;
      in_word = letter;
    }
    in_word && open && is_edge(s.len)
  }
}

/// `found` without what the texts seem to have in common by chance: what is no longer than what goes beside it and than
/// what comes there. That is no more than twice of what changes in all, so an edit stays as small as what it does. Whole
/// words count more than letters and spaces.
fn thin(texts: &Texts, found: Vec<Same>, [from, to, new_from, new_to]: Part) -> Vec<Same> {
  let stays = |(i, s): (usize, &Same)| {
    let before = i.checked_sub(1).and_then(|i| found.get(i));
    let (old_before, new_before) = before.map_or((from, new_from), |s| (s.old_end(), s.new_end()));
    let (old_behind, new_behind) = found.get(i + 1).map_or((to, new_to), |s| (s.old, s.new));
    let goes = (old_behind.saturating_sub(old_before)).saturating_sub(s.len);
    let comes = (new_behind.saturating_sub(new_before)).saturating_sub(s.len);
    let around = goes.min(comes);
    s.len > around || texts.has_word(s)
  };
  let kept: Vec<bool> = found.iter().enumerate().map(stays).collect();
  let kept = found.iter().zip(kept).filter(|(_, stays)| *stays);
  kept.map(|(s, _)| *s).collect()
}

/// Leaves of `found` what is written faster than the text is taken apart around it, and of the rest, the longest first,
/// what `left` still pays for. Gives what is left then.
fn affordable(found: &mut Vec<Same>, [from, to, ..]: Part, len: usize, mut left: isize) -> isize {
  let mut order: Vec<usize> = (0..found.len()).collect();
  order.sort_by_key(|i| std::cmp::Reverse(found.get(*i).map(|s| s.len)));
  let mut stay = vec![false; found.len()];
  let stays = |stay: &[bool], i: usize| stay.get(i).is_some_and(|s| *s);
  for i in order {
    let Some(s) = found.get(i) else { continue };
    let before = i.checked_sub(1).filter(|i| stays(&stay, *i)).and_then(|i| found.get(i));
    let behind = found.get(i + 1).filter(|_| stays(&stay, i + 1));
    // where it is not taken apart anyway
    let start = (s.old != before.map_or(from, Same::old_end)).then(|| Budget::split(len - s.old));
    let end = (s.old_end() != behind.map_or(to, |s| s.old)).then(|| Budget::split(len - s.old_end()));
    let gain = s.len as isize - start.unwrap_or(0) - end.unwrap_or(0);
    if (gain >= 0 || left + gain >= 0)
      && let Some(stay) = stay.get_mut(i)
    {
      *stay = true;
      left += gain;
    }
  }
  let mut stay = stay.into_iter();
  found.retain(|_| stay.next().unwrap_or_default());
  left
}

/// What stays if `a` becomes `b` with the fewest changes (Myers' diff); `None` if that are many for texts as long.
fn few_changes<T: PartialEq>(a: &[T], b: &[T], steps: &mut usize) -> Option<Vec<Same>> {
  /// After so many changes, texts that belong together have got further than four times as far.
  const EARLY: usize = 16;
  let (n, m) = (a.len(), b.len());
  let limit = ((n + m) / 3 + 2).min(((n + m) / 16).isqrt().clamp(48, 96));
  if n.abs_diff(m) > limit {
    return None;
  }
  // Row d has for each i up to d how far one gets in `a` with d changes, of which i take one out and the others put
  // one in: that is at i - (d - i) more than in `b`.
  let mut rows: Vec<u32> = Vec::with_capacity(4 * limit);
  let (mut last, mut now): (Vec<u32>, Vec<u32>) = (Vec::with_capacity(limit + 1), Vec::with_capacity(limit + 1));
  let row = |d: usize| d * (d + 1) / 2;
  let end = |d: usize, i: usize, x: usize| x + d - 2 * i;
  let mut left = 8 * (n + m);
  let mut found = None;
  for d in 0..=limit {
    let mut furthest = 0;
    let mut taken_out = None;
    now.clear();
    for (i, put_in) in last.iter().copied().map(Some).chain([None]).enumerate() {
      let mut x = put_in.max(taken_out).unwrap_or(0) as usize;
      taken_out = put_in.map(|x| x + 1);
      let mut y = end(d, i, x);
      // most of the time they differ at once
      if let (Some(a), Some(b)) = (a.get(x..), b.get(y..))
        && a.first() == b.first()
      {
        let len = same_start(a, b);
        left = left.saturating_sub(len);
        (x, y) = (x + len, y + len);
      }
      now.push(x as u32);
      if (x, y) == (n, m) {
        found = Some((d, i));
        break;
      }
      furthest = furthest.max(x + y);
    }
    rows.extend_from_slice(&now);
    *steps = rows.len();
    if found.is_some() {
      break;
    }
    if left == 0 || d == EARLY && furthest < 4 * EARLY {
      return None;
    }
    std::mem::swap(&mut last, &mut now);
  }
  let (mut d, mut i) = found?;
  let mut out = Vec::new();
  loop {
    let x = rows.get(row(d) + i).copied().unwrap_or_default();
    let before = d
      .checked_sub(1)
      .and_then(|d| rows.get(row(d)..row(d + 1)))
      .unwrap_or_default();
    let put_in = before.get(i).copied();
    let taken_out = i.checked_sub(1).and_then(|i| before.get(i)).map(|x| x + 1);
    let from = put_in.max(taken_out).unwrap_or(0);
    if x > from {
      out.push(Same {
        old: from as usize,
        new: end(d, i, from as usize),
        len: (x - from) as usize,
      });
    }
    if d == 0 {
      break;
    }
    (d, i) = (d - 1, i - usize::from(put_in < taken_out));
  }
  out.reverse();
  Some(out)
}

/// Places in `a` and `b` that seem to belong together, both ascending. Of long texts only some are tried: which ones
/// depends on nothing but the text there, so they are the same ones in both.
fn landmarks(a: &[u8], b: &[u8]) -> Vec<(usize, usize)> {
  let (shorter, longer) = (b.len(), a.len());
  if shorter > longer {
    // the table is of the shorter one
    return landmarks(b, a).into_iter().map(|(j, i)| (i, j)).collect();
  }
  let (a, b) = if shorter <= SHORT && longer <= 4 * SHORT {
    (words(a), words(b))
  } else {
    // about 64 of them, and 16 of a much shorter one, but no more than each fourth place
    let share = (256 * 64 / longer).max(256 * 16 / shorter.max(1)).clamp(1, 64);
    (samples(a, share), samples(b, share))
  };
  // for each key in `b` how often it is in both, and its first landmark there, in a table with free places
  let slots = (2 * b.len()).next_power_of_two();
  let shift = 32u32.saturating_sub(slots.ilog2()).min(31);
  let mut table: Vec<Option<Landmark>> = vec![None; slots];
  let place = |table: &[Option<Landmark>], key: u32| {
    let mut at = (key.wrapping_mul(0x9e37_79b1) >> shift) as usize & (slots - 1);
    while let Some(Some(l)) = table.get(at)
      && l.key != key
    {
      at = (at + 1) & (slots - 1);
    }
    at
  };
  let new = |key| Landmark {
    key,
    old: 0,
    new: 0,
    first: u32::MAX,
  };
  let mut next: Vec<u32> = vec![u32::MAX; b.len()];
  for (i, (key, _)) in b.iter().enumerate().rev() {
    let at = place(&table, *key);
    if let (Some(slot), Some(next)) = (table.get_mut(at), next.get_mut(i)) {
      let l = slot.get_or_insert(new(*key));
      *next = l.first;
      (l.first, l.new) = (i as u32, l.new + 1);
    }
  }
  let mut places = Vec::with_capacity(a.len());
  for (key, from) in &a {
    let at = place(&table, *key);
    if let Some(Some(l)) = table.get_mut(at) {
      l.old += 1;
      places.push((at, *from));
    }
  }
  // Words that are there again and again are in any text. They only count if there are no others.
  let is_rare = |l: &Landmark| l.old <= 2 && l.new <= 2;
  let any_rare = places
    .iter()
    .any(|p| matches!(table.get(p.0), Some(Some(l)) if is_rare(l)));
  // the first with the first, the second with the second
  let pairs = places.iter().filter_map(|(at, from)| {
    let l = table.get_mut(*at)?.as_mut().filter(|l| !any_rare || is_rare(l))?;
    let i = l.first as usize;
    let (_, to) = b.get(i)?;
    l.first = *next.get(i)?;
    Some((*from, *to))
  });
  ascending(&pairs.collect::<Vec<_>>())
}

#[derive(Clone, Copy)]
struct Landmark {
  key: u32,
  /// How often it is in the old text, and in the new one.
  old: u32,
  new: u32,
  /// The first one in the new text that has no counterpart yet.
  first: u32,
}

/// Where words begin, and a key for each.
fn words(s: &[u8]) -> Vec<(u32, usize)> {
  let mut out = Vec::with_capacity(s.len() / 4);
  let mut key = 0u32;
  let mut from = None;
  for (at, b) in s.iter().enumerate() {
    // a character from U+0800 on begins a word, as most of them are words
    let goes_on = b.is_ascii_alphanumeric() || (0x80..0xe0).contains(b);
    if !goes_on || from.is_none() {
      out.extend(from.take().map(|from| (key, from)));
      key = 0;
      from = (goes_on || *b >= 0xe0).then_some(at);
    }
    key = key.wrapping_mul(0x0100_0193) ^ u32::from(*b);
  }
  out.extend(from.map(|from| (key, from)));
  out
}

/// About `share` of 256 places, and what is there as a key.
fn samples(s: &[u8], share: usize) -> Vec<(u32, usize)> {
  const KEY: usize = 8;
  // the same byte in all eight
  let all = |b: u8| u64::from_ne_bytes([b; 8]);
  let words = |s: &[u8; 64]| -> [u64; 8] {
    let mut out = [0; 8];
    for (out, w) in out.iter_mut().zip(s.as_chunks::<8>().0) {
      *out = u64::from_le_bytes(*w);
    }
    out
  };
  let mask = all((256 / share.next_power_of_two() - 1) as u8);
  let mut out = Vec::new();
  let mut from = 0;
  while from + KEY < s.len() {
    // the last ones again together with some before them
    let first = from.min(s.len().saturating_sub(64 + 3));
    let at = |n: usize| s.get(first + n..).and_then(|s| s.first_chunk::<64>());
    let (Some(a), Some(b), Some(c), Some(d)) = (at(0), at(1), at(2), at(3)) else {
      break;
    };
    // Eight places at a time, as the web has no wider instructions. The bits of letters and digits that differ are moved
    // to all of a byte. A place is picked if none of those in `mask` is set; that is the highest bit of `picked` then.
    let mut picked = [0u64; 8];
    for ((((p, a), b), c), d) in picked
      .iter_mut()
      .zip(words(a))
      .zip(words(b))
      .zip(words(c))
      .zip(words(d))
    {
      let b = (b & all(0x3f)) << 2;
      let c = (c & all(0x07)) << 5 | c >> 3 & all(0x1f);
      let d = (d & all(0x03)) << 6 | d >> 2 & all(0x3f);
      let mix = (a ^ b ^ c ^ d) & mask;
      *p = !(((mix & all(0x7f)) + all(0x7f)) | mix | all(0x7f));
    }
    for (n, bits) in picked.iter().enumerate() {
      let mut bits = *bits;
      while bits != 0 {
        let at = first + 8 * n + bits.trailing_zeros() as usize / 8;
        bits &= bits - 1;
        if at >= from
          && let Some(key) = s.get(at..).and_then(|s| s.first_chunk::<KEY>())
        {
          let key = u64::from_le_bytes(*key).wrapping_mul(0x9e37_79b9_7f4a_7c15);
          out.push(((key >> 32) as u32, at));
        }
      }
    }
    from = first + 64;
  }
  out
}

#[cfg(test)]
mod tests;
