//! The text box being typed into: an in-memory copy of its content with caret and selection. Only top-level
//! paragraphs take the caret; tables and inline objects between them are kept (and removed by a selection that spans
//! them).

use oxnote_core::{BlockId, PageId, Paragraph, Point, TextContent, TextHit, TextItem, TextStyle};
use oxnote_store::text::TextBase;

use crate::text_pointer::TextUnit;
use crate::{text, words};

/// Caret position: index of a paragraph in the block's top-level items, and a character offset in it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TextPos {
  pub item: usize,
  pub offset: usize,
}

impl TextPos {
  pub fn new(item: usize, offset: usize) -> Self {
    Self { item, offset }
  }
}

/// Caret movements the editor handles itself. Up/down and line-wise home/end need the layout: the host computes the
/// target and calls [`crate::Editor::text_set_caret`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
  Left,
  Right,
  /// Start of the paragraph.
  Home,
  /// End of the paragraph.
  End,
  DocStart,
  DocEnd,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TitleKey {
  Keep,
  Cancel,
}

/// What a press took first. It stays selected while the pointer drags on, by `unit`.
#[derive(Clone, Copy, Debug)]
struct Grip {
  unit: TextUnit,
  from: TextPos,
  to: TextPos,
}

/// What the host draws for the active text box.
#[derive(Clone, Debug, PartialEq)]
pub struct TextCaret {
  pub block: BlockId,
  pub caret: TextPos,
  /// The other end of the selection, if any.
  pub anchor: Option<TextPos>,
  /// Style that typed text gets (toolbar state).
  pub style: TextStyle,
}

#[derive(Clone, Debug)]
pub struct TextBox {
  /// Original name for a header edit. Its block id is only a key for the layout.
  pub original_title: Option<String>,
  pub block: BlockId,
  pub page: PageId,
  /// Whether the block exists in the store (false for a box clicked into existence and not written yet).
  pub stored: bool,
  pub pos: String,
  pub position: Point,
  pub content: TextContent,
  pub caret: TextPos,
  pub anchor: Option<TextPos>,
  /// Style toggled with nothing selected, for the next typed text; reset when the caret moves.
  pub typing: Option<TextStyle>,
  pub dirty: bool,
  pub last_edit: i64,
  /// The stored text that `content` was typed into; `None` for a box that was never written.
  pub base: Option<TextBase>,
  grip: Option<Grip>,
  /// Whether it is this user's doing if nothing is in the box: they made it in this visit, or something was in it when
  /// they opened it, when another device last changed it, or since.
  ours_if_empty: bool,
}

impl TextBox {
  pub fn new(block: BlockId, page: PageId, stored: bool, pos: String, position: Point, content: TextContent) -> Self {
    let mut t = Self {
      original_title: None,
      block,
      page,
      stored,
      pos,
      position,
      content,
      caret: TextPos::default(),
      anchor: None,
      typing: None,
      dirty: false,
      last_edit: 0,
      base: None,
      grip: None,
      ours_if_empty: !stored,
    };
    t.ours_if_empty |= !t.is_empty();
    if !t.content.items.iter().any(|i| matches!(i, TextItem::Paragraph(_))) {
      t.content.items.push(TextItem::Paragraph(Paragraph::default()));
    }
    t.motion(Motion::DocEnd, false);
    t
  }

  /// A box not written yet with the same text, under a new id.
  pub fn renew(&mut self) {
    self.block = BlockId::new();
    self.stored = false;
    self.base = None;
  }

  fn is_para(&self, i: usize) -> bool {
    matches!(self.content.items.get(i), Some(TextItem::Paragraph(_)))
  }

  fn para(&self, i: usize) -> &Paragraph {
    match &self.content.items[i] {
      TextItem::Paragraph(p) => p,
      _ => unreachable!("caret positions are on paragraphs"),
    }
  }

  fn para_mut(&mut self, i: usize) -> &mut Paragraph {
    match &mut self.content.items[i] {
      TextItem::Paragraph(p) => p,
      _ => unreachable!("caret positions are on paragraphs"),
    }
  }

  fn prev_para(&self, i: usize) -> Option<usize> {
    (0..i).rev().find(|&j| self.is_para(j))
  }

  fn next_para(&self, i: usize) -> Option<usize> {
    (i + 1..self.content.items.len()).find(|&j| self.is_para(j))
  }

  /// `pos` moved onto the nearest paragraph and into its text.
  pub fn clamp(&self, pos: TextPos) -> TextPos {
    let item = if self.is_para(pos.item) {
      pos.item
    } else {
      self
        .prev_para(pos.item.min(self.content.items.len()))
        .or_else(|| self.next_para(pos.item))
        .unwrap_or(0)
    };
    TextPos::new(item, pos.offset.min(text::len(self.para(item))))
  }

  pub fn is_empty(&self) -> bool {
    self.content.items.iter().all(|i| match i {
      TextItem::Paragraph(p) => p.runs.iter().all(|r| r.text.is_empty()),
      _ => false,
    })
  }

  /// Whether the box is deleted when the user leaves it. One that was empty before they opened it stays: its words may
  /// be in a log that is not here yet.
  pub fn goes_when_left(&self) -> bool {
    self.ours_if_empty && self.is_empty()
  }

  /// The selected range, ordered, if it is not empty.
  pub fn selection(&self) -> Option<(TextPos, TextPos)> {
    let a = self.anchor?;
    (a != self.caret).then(|| (a.min(self.caret), a.max(self.caret)))
  }

  pub fn caret_style(&self) -> TextStyle {
    self
      .typing
      .clone()
      .unwrap_or_else(|| text::style_at(self.para(self.caret.item), self.caret.offset))
  }

  pub fn set_caret(&mut self, pos: TextPos, extend: bool) {
    let pos = self.clamp(pos);
    if extend {
      self.anchor.get_or_insert(self.caret);
    } else {
      self.anchor = None;
    }
    self.caret = pos;
    self.typing = None;
    self.grip = None;
  }

  /// What `unit` takes at a place of the text.
  fn taken(&self, hit: TextHit, unit: TextUnit) -> (TextPos, TextPos) {
    let pos = self.clamp(TextPos::new(hit.item, hit.offset));
    let p = self.para(pos.item);
    let (from, to) = match unit {
      TextUnit::Char => (pos.offset, pos.offset),
      TextUnit::Word => words::around(p, hit.under),
      TextUnit::Paragraph => (0, text::len(p)),
    };
    (TextPos::new(pos.item, from), TextPos::new(pos.item, to))
  }

  /// A pointer went down at `hit` and takes `unit` there; `extend`: from where the selection began up to there.
  pub fn press(&mut self, hit: TextHit, unit: TextUnit, extend: bool) {
    let first = match self.anchor.unwrap_or(self.caret) {
      at if extend => TextHit {
        item: at.item,
        offset: at.offset,
        under: at.offset,
        inside: true,
      },
      _ => hit,
    };
    let (from, to) = self.taken(first, unit);
    self.grip = Some(Grip { unit, from, to });
    self.drag(hit);
  }

  /// The pointer that pressed is at `hit` now. Whether that changed the selection.
  pub fn drag(&mut self, hit: TextHit) -> bool {
    let at = self.anchor.unwrap_or(self.caret);
    // typed meanwhile: on from there
    let grip = *self.grip.get_or_insert(Grip {
      unit: TextUnit::Char,
      from: at,
      to: at,
    });
    let (from, to) = self.taken(hit, grip.unit);
    let (anchor, caret) = match from < grip.from {
      true => (grip.to, from),
      false => (grip.from, to.max(grip.to)),
    };
    let anchor = Some(anchor).filter(|a| *a != caret);
    let moved = (self.caret, self.anchor) != (caret, anchor);
    if moved {
      self.typing = None;
    }
    (self.caret, self.anchor) = (caret, anchor);
    moved
  }

  /// A menu is asked for at `hit`: the word there is selected, or the selection that it is in stays. A drag goes on by
  /// words.
  pub fn pick(&mut self, hit: TextHit) {
    let under = TextPos::new(hit.item, hit.under);
    match self.selection().filter(|(a, b)| (*a..*b).contains(&under)) {
      Some((from, to)) => {
        self.grip = Some(Grip {
          unit: TextUnit::Word,
          from,
          to,
        })
      }
      None => self.press(hit, TextUnit::Word, false),
    }
  }

  pub fn select_all(&mut self) {
    self.motion(Motion::DocStart, false);
    self.motion(Motion::DocEnd, true);
  }

  /// The text is another one: what was pressed in it is no place any more.
  pub fn edited(&mut self) {
    self.grip = None;
  }

  pub fn motion(&mut self, m: Motion, extend: bool) {
    if !extend
      && matches!(m, Motion::Left | Motion::Right)
      && let Some((a, b)) = self.selection()
    {
      self.set_caret(if m == Motion::Left { a } else { b }, false);
      return;
    }
    let c = self.caret;
    let len = text::len(self.para(c.item));
    let target = match m {
      Motion::Left if c.offset > 0 => TextPos::new(c.item, c.offset - 1),
      Motion::Left => self
        .prev_para(c.item)
        .map_or(c, |p| TextPos::new(p, text::len(self.para(p)))),
      Motion::Right if c.offset < len => TextPos::new(c.item, c.offset + 1),
      Motion::Right => self.next_para(c.item).map_or(c, |n| TextPos::new(n, 0)),
      Motion::Home => TextPos::new(c.item, 0),
      Motion::End => TextPos::new(c.item, len),
      Motion::DocStart => TextPos::new(self.first_para().unwrap_or(0), 0),
      Motion::DocEnd => {
        let last = self.prev_para(self.content.items.len()).unwrap_or(0);
        TextPos::new(last, usize::MAX)
      }
    };
    self.set_caret(target, extend);
  }

  fn first_para(&self) -> Option<usize> {
    (0..self.content.items.len()).find(|&j| self.is_para(j))
  }

  /// Shows `content` (the box's text merged with other devices' edits); caret and selection keep their place in the
  /// text around them.
  pub fn rebase(&mut self, content: TextContent) {
    let pairs = matching(&tokens(&self.content), &tokens(&content));
    // a position follows the last kept character before it
    let map = |off: usize| match pairs.partition_point(|(i, _)| *i < off) {
      0 => 0,
      n => pairs[n - 1].1 + 1,
    };
    let (caret, anchor) = (map(self.linear(self.caret)), self.anchor.map(|p| map(self.linear(p))));
    let grip = self
      .grip
      .map(|g| (g.unit, map(self.linear(g.from)), map(self.linear(g.to))));
    let was_empty = self.is_empty();
    self.content = content;
    self.ours_if_empty = match self.is_empty() {
      true => was_empty && self.ours_if_empty,
      false => true,
    };
    if !self.content.items.iter().any(|i| matches!(i, TextItem::Paragraph(_))) {
      self.content.items.push(TextItem::Paragraph(Paragraph::default()));
    }
    self.caret = self.pos_at(caret);
    self.anchor = anchor.map(|p| self.pos_at(p)).filter(|p| *p != self.caret);
    self.grip = grip.map(|(unit, from, to)| Grip {
      unit,
      from: self.pos_at(from),
      to: self.pos_at(to),
    });
    self.typing = None;
  }

  fn linear(&self, pos: TextPos) -> usize {
    let before: usize = self.content.items[..pos.item]
      .iter()
      .map(|i| match i {
        TextItem::Paragraph(p) => text::len(p) + 1,
        _ => 1,
      })
      .sum();
    before + pos.offset
  }

  fn pos_at(&self, mut at: usize) -> TextPos {
    for (i, item) in self.content.items.iter().enumerate() {
      match item {
        TextItem::Paragraph(p) if at <= text::len(p) => return TextPos::new(i, at),
        TextItem::Paragraph(p) => at -= text::len(p) + 1,
        _ if at == 0 => {
          return match self.next_para(i) {
            Some(n) => TextPos::new(n, 0),
            None => self.clamp(TextPos::new(i, usize::MAX)),
          };
        }
        _ => at -= 1,
      }
    }
    self.clamp(TextPos::new(self.content.items.len(), usize::MAX))
  }

  /// Removes the selection; false if there was none.
  pub fn delete_selection(&mut self) -> bool {
    let Some((a, b)) = self.selection() else {
      self.anchor = None;
      return false;
    };
    if a.item == b.item {
      text::delete(self.para_mut(a.item), a.offset, b.offset);
    } else {
      let tail = text::split_off(self.para_mut(b.item), b.offset);
      let first = self.para_mut(a.item);
      text::split_off(first, a.offset);
      text::append(first, tail);
      self.content.items.drain(a.item + 1..=b.item);
    }
    self.caret = a;
    self.anchor = None;
    true
  }

  pub fn insert(&mut self, s: &str) {
    self.delete_selection();
    let s = s.replace("\r\n", "\n").replace('\r', "\n");
    for (i, line) in s.split('\n').enumerate() {
      if i > 0 {
        self.enter();
      }
      let line: String = line.chars().filter(|c| !c.is_control() || *c == '\t').collect();
      if line.is_empty() {
        continue;
      }
      let style = self.caret_style();
      let c = self.caret;
      text::insert(self.para_mut(c.item), c.offset, &line, &style);
      self.caret.offset += line.chars().count();
      self.ours_if_empty = true;
    }
  }

  pub fn enter(&mut self) {
    self.delete_selection();
    let c = self.caret;
    let style = self.typing.take();
    let p = self.para_mut(c.item);
    let mut next = text::successor(p);
    next.runs = text::split_off(p, c.offset);
    self.content.items.insert(c.item + 1, TextItem::Paragraph(next));
    self.caret = TextPos::new(c.item + 1, 0);
    self.typing = style;
  }

  pub fn backspace(&mut self) {
    if self.delete_selection() {
      return;
    }
    let c = self.caret;
    if c.offset > 0 {
      text::delete(self.para_mut(c.item), c.offset - 1, c.offset);
      self.caret.offset -= 1;
    } else if c.item > 0 && self.is_para(c.item - 1) {
      self.join(c.item - 1);
    }
    self.typing = None;
  }

  pub fn delete_forward(&mut self) {
    if self.delete_selection() {
      return;
    }
    let c = self.caret;
    if c.offset < text::len(self.para(c.item)) {
      text::delete(self.para_mut(c.item), c.offset, c.offset + 1);
    } else if self.is_para(c.item + 1) {
      self.join(c.item);
    }
    self.typing = None;
  }

  /// Appends paragraph `i + 1` to paragraph `i`; the caret goes to the seam.
  fn join(&mut self, i: usize) {
    let TextItem::Paragraph(next) = self.content.items.remove(i + 1) else {
      unreachable!("checked by the callers")
    };
    let p = self.para_mut(i);
    let seam = text::len(p);
    text::append(p, next.runs);
    self.caret = TextPos::new(i, seam);
    self.anchor = None;
  }

  pub fn selected_text(&self) -> Option<String> {
    let (a, b) = self.selection()?;
    let mut out = String::new();
    for i in a.item..=b.item {
      if !self.is_para(i) {
        continue;
      }
      let p = self.para(i);
      let from = if i == a.item { a.offset } else { 0 };
      let to = if i == b.item { b.offset } else { text::len(p) };
      if i != a.item {
        out.push('\n');
      }
      out.push_str(&text::slice(p, from, to));
    }
    Some(out)
  }

  /// Bold or italic: on the selection (all set -> clear, else set), or for the next typed text.
  pub fn toggle(&mut self, get: fn(&TextStyle) -> bool, set: fn(&mut TextStyle, bool)) {
    let Some((a, b)) = self.selection() else {
      let mut s = self.caret_style();
      let v = !get(&s);
      set(&mut s, v);
      self.typing = Some(s);
      return;
    };
    let range = |i: usize, p: &Paragraph| {
      (
        if i == a.item { a.offset } else { 0 },
        if i == b.item { b.offset } else { text::len(p) },
      )
    };
    let paras: Vec<usize> = (a.item..=b.item).filter(|&i| self.is_para(i)).collect();
    let all_set = paras.iter().all(|&i| {
      let p = self.para(i);
      let (x, y) = range(i, p);
      x >= y || text::all(p, x, y, get)
    });
    for i in paras {
      let (x, y) = range(i, self.para(i));
      text::restyle(self.para_mut(i), x, y, &|s| set(s, !all_set));
    }
  }
}

/// The content as characters, one token per paragraph end and per object between paragraphs.
fn tokens(content: &TextContent) -> Vec<Option<char>> {
  let mut out = Vec::new();
  for item in &content.items {
    if let TextItem::Paragraph(p) = item {
      out.extend(p.runs.iter().flat_map(|r| r.text.chars()).map(Some));
    }
    out.push(None);
  }
  out
}

/// Edits longer than this keep only the common prefix and suffix as matches.
const MAX_DIFF: usize = 512;

/// Index pairs of the tokens `a` and `b` have in common, ascending (Myers' diff).
fn matching<T: PartialEq>(a: &[T], b: &[T]) -> Vec<(usize, usize)> {
  let prefix = a.iter().zip(b).take_while(|(x, y)| x == y).count();
  let suffix = a[prefix..]
    .iter()
    .rev()
    .zip(b[prefix..].iter().rev())
    .take_while(|(x, y)| x == y)
    .count();
  let (ma, mb) = (&a[prefix..a.len() - suffix], &b[prefix..b.len() - suffix]);
  let mut out: Vec<(usize, usize)> = (0..prefix).map(|i| (i, i)).collect();
  out.extend(
    myers(ma, mb)
      .into_iter()
      .flatten()
      .map(|(i, j)| (prefix + i, prefix + j)),
  );
  out.extend((0..suffix).map(|s| (a.len() - suffix + s, b.len() - suffix + s)));
  out
}

fn myers<T: PartialEq>(a: &[T], b: &[T]) -> Option<Vec<(usize, usize)>> {
  let (n, m) = (a.len() as isize, b.len() as isize);
  let off = MAX_DIFF as isize + 1;
  let mut v = vec![0isize; 2 * MAX_DIFF + 3];
  let mut trace = Vec::new();
  let down =
    |v: &[isize], k: isize, d: isize| k == -d || (k != d && v[(k - 1 + off) as usize] < v[(k + 1 + off) as usize]);
  for d in 0..=MAX_DIFF as isize {
    trace.push(v.clone());
    for k in (-d..=d).step_by(2) {
      let mut x = match down(&v, k, d) {
        true => v[(k + 1 + off) as usize],
        false => v[(k - 1 + off) as usize] + 1,
      };
      let mut y = x - k;
      while x < n && y < m && a[x as usize] == b[y as usize] {
        x += 1;
        y += 1;
      }
      v[(k + off) as usize] = x;
      if x >= n && y >= m {
        let mut pairs = Vec::new();
        let (mut x, mut y) = (n, m);
        for d in (0..=d).rev() {
          let v = &trace[d as usize];
          let k = x - y;
          let pk = if down(v, k, d) { k + 1 } else { k - 1 };
          let px = v[(pk + off) as usize];
          let py = px - pk;
          while x > px && y > py {
            x -= 1;
            y -= 1;
            pairs.push((x as usize, y as usize));
          }
          (x, y) = (px, py);
        }
        pairs.reverse();
        return Some(pairs);
      }
    }
  }
  None
}

#[cfg(test)]
mod tests {
  use super::*;
  use oxnote_core::TextRun;

  fn tb(paras: &[&str]) -> TextBox {
    let items = paras
      .iter()
      .map(|t| {
        TextItem::Paragraph(Paragraph {
          runs: vec![TextRun::plain(*t)],
          ..Default::default()
        })
      })
      .collect();
    TextBox::new(
      BlockId::new(),
      PageId::new(),
      true,
      "a0".into(),
      Point::ZERO,
      TextContent { items },
    )
  }

  fn texts(t: &TextBox) -> Vec<String> {
    t.content
      .items
      .iter()
      .map(|i| match i {
        TextItem::Paragraph(p) => p.plain_text(),
        _ => "#".into(),
      })
      .collect()
  }

  #[test]
  fn rebase_keeps_caret_and_selection_in_their_text() {
    let mut t = tb(&["hello world", "end"]);
    t.set_caret(TextPos::new(0, 6), false);
    t.set_caret(TextPos::new(0, 11), true);
    // text inserted before the selection, a new paragraph after it
    t.rebase(tb(&["oh hello world", "new", "end"]).content);
    assert_eq!(texts(&t), ["oh hello world", "new", "end"]);
    assert_eq!(t.selection(), Some((TextPos::new(0, 9), TextPos::new(0, 14))));
    t.insert("there");
    assert_eq!(texts(&t), ["oh hello there", "new", "end"]);

    // the caret's own paragraph removed: it lands where the removed text was
    let mut t = tb(&["a", "bcd", "e"]);
    t.set_caret(TextPos::new(1, 2), false);
    t.rebase(tb(&["a", "e"]).content);
    assert_eq!(t.caret, TextPos::new(1, 0));
    t.rebase(TextContent::default());
    assert_eq!((texts(&t), t.caret), (vec![String::new()], TextPos::new(0, 0)));
  }

  #[test]
  fn rebase_next_to_objects_and_drops_the_typing_style() {
    let mut t = tb(&["ab", "cd"]);
    t.content.items.insert(1, TextItem::Image(Default::default()));
    t.content.items.push(TextItem::Image(Default::default()));
    // right before an object: the next paragraph's start, or the previous paragraph's end when none follows
    assert_eq!(t.pos_at(3), TextPos::new(2, 0));
    assert_eq!(t.pos_at(7), TextPos::new(2, 2));
    t.set_caret(TextPos::new(0, 1), false);
    t.toggle(|s: &TextStyle| s.bold, |s, v| s.bold = v);
    assert!(t.typing.is_some());
    let content = t.content.clone();
    t.rebase(content);
    assert_eq!((t.caret, t.typing.clone()), (TextPos::new(0, 1), None));
  }

  #[test]
  fn matching_finds_separate_edits_and_gives_up_on_huge_ones() {
    let (a, b): (Vec<char>, Vec<char>) = ("abcdef".chars().collect(), "xabdeyf".chars().collect());
    assert_eq!(matching(&a, &b), [(0, 1), (1, 2), (3, 3), (4, 4), (5, 6)]);
    let a: Vec<u32> = (0..3000).collect();
    let b: Vec<u32> = (0..3000).map(|i| if i % 2 == 0 { i } else { i + 10_000 }).collect();
    let pairs = matching(&a, &b);
    assert!(pairs.iter().all(|(i, j)| a[*i] == b[*j]));
  }

  #[test]
  fn typing_enter_backspace() {
    let mut t = tb(&[]);
    assert_eq!(t.caret, TextPos::new(0, 0));
    t.insert("hello");
    t.enter();
    t.insert("world");
    assert_eq!(texts(&t), ["hello", "world"]);
    t.motion(Motion::Home, false);
    t.backspace();
    assert_eq!(texts(&t), ["helloworld"]);
    assert_eq!(t.caret, TextPos::new(0, 5));
    t.insert("\r\na\nb");
    assert_eq!(texts(&t), ["hello", "a", "bworld"]);
    t.motion(Motion::DocStart, false);
    t.motion(Motion::End, false);
    t.delete_forward();
    assert_eq!(texts(&t), ["helloa", "bworld"]);
  }

  #[test]
  fn selection_across_paragraphs_and_objects() {
    let mut t = tb(&["one", "two", "three"]);
    t.content.items.insert(2, TextItem::Image(Default::default()));
    t.set_caret(TextPos::new(0, 1), false);
    t.set_caret(TextPos::new(3, 2), true);
    assert_eq!(t.selected_text().as_deref(), Some("ne\ntwo\nth"));
    t.insert("X");
    assert_eq!(texts(&t), ["oXree"]);
    t.motion(Motion::DocEnd, false);
    t.motion(Motion::Left, true);
    t.motion(Motion::Left, true);
    assert_eq!(t.selected_text().as_deref(), Some("ee"));
    t.motion(Motion::Left, false);
    assert_eq!((t.caret, t.anchor), (TextPos::new(0, 3), None));
  }

  #[test]
  fn arrows_cross_paragraphs() {
    let mut t = tb(&["ab", "c"]);
    t.set_caret(TextPos::new(0, 2), false);
    t.motion(Motion::Right, false);
    assert_eq!(t.caret, TextPos::new(1, 0));
    t.motion(Motion::Left, false);
    assert_eq!(t.caret, TextPos::new(0, 2));
    t.motion(Motion::DocEnd, false);
    t.motion(Motion::Right, false);
    assert_eq!(t.caret, TextPos::new(1, 1));
    assert_eq!(t.clamp(TextPos::new(9, 9)), TextPos::new(1, 1));
  }

  #[test]
  fn bold_toggles() {
    let mut t = tb(&["hello"]);
    t.set_caret(TextPos::new(0, 1), false);
    t.set_caret(TextPos::new(0, 3), true);
    let get: fn(&TextStyle) -> bool = |s| s.bold;
    let set: fn(&mut TextStyle, bool) = |s, v| s.bold = v;
    t.toggle(get, set);
    let TextItem::Paragraph(p) = &t.content.items[0] else {
      panic!()
    };
    assert_eq!(p.runs.len(), 3);
    assert!(p.runs[1].style.bold && p.runs[1].text == "el");
    t.toggle(get, set);
    let TextItem::Paragraph(p) = &t.content.items[0] else {
      panic!()
    };
    assert_eq!(p.runs.len(), 1);
    t.motion(Motion::End, false);
    t.toggle(get, set);
    t.insert("!");
    t.insert("?");
    let TextItem::Paragraph(p) = &t.content.items[0] else {
      panic!()
    };
    assert_eq!(p.runs[1].text, "!?");
    assert!(p.runs[1].style.bold);
  }
}
