//! Text lines of a page as boxes, for snapping a highlighter to them.
//!
//! hayro gives no font metrics, and those in PDF files are often missing or wrong, so the height of a line comes from
//! its font size alone. Where the size cannot be right either (Type 3 fonts may keep it in their own matrix), the
//! line is left out.

use std::cell::Cell;

use oxnote_core::Size;

/// Height above and below the baseline in font sizes: covers b, d, brackets and capitals, and g, p, q of text fonts.
const ASCENT: f32 = 0.75;
const DESCENT: f32 = 0.22;
/// Glyphs whose baselines differ by at most this many font sizes are on one line.
const SAME_BASELINE: f32 = 0.2;
/// Glyphs on one baseline are one line up to this ratio of their sizes.
const SAME_SIZE: f32 = 1.5;
/// A gap wider than this many line heights ends a line: the next column, a table cell.
const MAX_GAP: f32 = 2.0;
/// A script is smaller than its line by at least the first ratio; more than the second is a drop cap.
const SCRIPT: (f32, f32) = (1.2, 2.2);
/// Mean glyph widths a font size can have; outside, the size says nothing about the height.
const PLAUSIBLE_WIDTH: (f32, f32) = (0.1, 1.6);
/// A page with more glyphs is a drawing made of text or an attack; it gets no lines.
const MAX_GLYPHS: usize = 30_000;
/// Above this many pieces scripts are not looked for (it is quadratic).
const MAX_PIECES: usize = 4096;
/// Glyphs to make room for at the start of a piece: most lines of text fit without growing.
const ROOM: usize = 128;
/// Rows a glyph is compared with, latest first.
const OPEN_ROWS: usize = 16;

/// A gap wider than this many font sizes separates words on a line (same as `text.rs`).
const SPACE_GAP: f32 = 0.15;
/// Per-glyph flag in [`TextLine::flags`]: the glyph is part of a word: a letter, a digit, or what [`join_words`] adds.
pub const GLYPH_WORD: u8 = 1;
/// Per-glyph flag in [`TextLine::flags`]: a space or word break precedes this glyph.
pub const GLYPH_BREAK: u8 = 2;
/// From [`glyph_flags`] until [`join_words`]: part of a word only between two letters or digits.
const GLYPH_JOIN: u8 = 4;

/// The flags of a glyph that shows `chars`, before [`join_words`].
pub fn glyph_flags(chars: impl IntoIterator<Item = char>) -> u8 {
  // apostrophes, hyphens (no dashes), the signs in "3.14", "12:30" and "z.B", and accents drawn as glyphs of their own
  let joins = |c| {
    matches!(
      c,
      '\'' | '\u{2019}' | '\u{2bc}' | '-' | '\u{ad}' | '\u{2010}' | '\u{2011}' | '.' | ',' | ':' | '_'
    ) || matches!(c, '\u{b7}' | '`' | '\u{a8}' | '\u{b4}' | '\u{2c6}'..='\u{2dd}' | '\u{300}'..='\u{36f}')
  };
  chars.into_iter().fold(0, |f, c| match c {
    c if c.is_alphanumeric() => f | GLYPH_WORD,
    c if joins(c) => f | GLYPH_JOIN,
    _ => f,
  })
}

/// Makes single punctuation inside a word part of it ("don't", "3.14", "E-Mail"). At the edge of a word it stays out.
pub fn join_words(flags: &mut [u8]) {
  for w in Cell::from_mut(&mut *flags).as_slice_of_cells().windows(3) {
    let [before, at, after] = w else { continue };
    let inside = (at.get() | after.get()) & GLYPH_BREAK == 0 && before.get() & after.get() & GLYPH_WORD != 0;
    if inside && at.get() & GLYPH_JOIN != 0 {
      at.set(at.get() | GLYPH_WORD);
    }
  }
  flags.iter_mut().for_each(|f| *f &= !GLYPH_JOIN);
}

/// One line of horizontal text, page points of the displayed PDF page (y down).
#[derive(Clone, Debug, PartialEq)]
pub struct TextLine {
  pub baseline: f32,
  /// Distances from the baseline, both positive.
  pub ascent: f32,
  pub descent: f32,
  /// Left and right edge of every glyph but spaces, left to right.
  pub glyphs: Box<[[f32; 2]]>,
  /// Per-glyph flags ([`GLYPH_WORD`], [`GLYPH_BREAK`]), same length as `glyphs`.
  pub flags: Box<[u8]>,
}

impl TextLine {
  pub fn top(&self) -> f32 {
    self.baseline - self.ascent
  }

  pub fn bottom(&self) -> f32 {
    self.baseline + self.descent
  }

  pub fn height(&self) -> f32 {
    self.ascent + self.descent
  }

  /// Left and right edge of the line.
  pub fn span(&self) -> Option<(f32, f32)> {
    Some((self.glyphs.first()?[0], self.glyphs.last()?[1]))
  }
}

/// The text lines of one PDF page of `size`; none for a page without a text layer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PageLines {
  pub size: Size,
  pub lines: Vec<TextLine>,
}

impl PageLines {
  /// Heap and own size, for memory budgets.
  pub fn bytes(&self) -> usize {
    let glyphs: usize = self
      .lines
      .iter()
      .map(|l| size_of_val(&*l.glyphs) + size_of_val(&*l.flags))
      .sum();
    size_of::<Self>() + self.lines.capacity() * size_of::<TextLine>() + glyphs
  }

  /// As plain numbers, to hand from a web worker to the page.
  pub fn to_numbers(&self) -> Vec<f32> {
    let mut out = vec![self.size.width, self.size.height];
    for l in &self.lines {
      out.extend([l.baseline, l.ascent, l.descent, l.glyphs.len() as f32]);
      out.extend(l.glyphs.iter().flatten());
      // Pack 12 two-bit glyph flags per float (24 bits fits exactly in an IEEE-754 f32 integer).
      for chunk in l.flags.chunks(12) {
        let mut word = 0u32;
        for (k, &f) in chunk.iter().enumerate() {
          word |= u32::from(f & 3) << (2 * k);
        }
        out.push(word as f32);
      }
    }
    out
  }

  /// The inverse of [`PageLines::to_numbers`]; `None` if `n` is not from there.
  pub fn from_numbers(n: &[f32]) -> Option<Self> {
    let (&[width, height], mut rest) = n.split_first_chunk()?;
    let mut lines = Vec::new();
    while !rest.is_empty() {
      let (&[baseline, ascent, descent, count], tail) = rest.split_first_chunk()?;
      let count = count as usize;
      let (glyphs, tail) = tail.split_at_checked(count.checked_mul(2)?)?;
      let flag_words = count.div_ceil(12);
      let (packed, tail) = tail.split_at_checked(flag_words)?;
      let mut flags = Vec::with_capacity(count);
      for (i, &w) in packed.iter().enumerate() {
        let bits = w as u32;
        let take = (count - i * 12).min(12);
        for k in 0..take {
          flags.push(((bits >> (2 * k)) & 3) as u8);
        }
      }
      lines.push(TextLine {
        baseline,
        ascent,
        descent,
        glyphs: glyphs.as_chunks::<2>().0.into(),
        flags: flags.into(),
      });
      rest = tail;
    }
    Some(Self {
      size: Size::new(width, height),
      lines,
    })
  }
}

/// A glyph on a horizontal baseline.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PlacedGlyph {
  pub x0: f32,
  pub x1: f32,
  pub baseline: f32,
  /// Font size as displayed.
  pub size: f32,
  /// From [`glyph_flags`].
  pub flags: u8,
}

/// Collects glyphs up to [`MAX_GLYPHS`].
#[derive(Default)]
pub(crate) struct Collector {
  glyphs: Vec<PlacedGlyph>,
  overflow: bool,
}

impl Collector {
  pub fn push(&mut self, g: PlacedGlyph) {
    match self.glyphs.len() < MAX_GLYPHS {
      true => self.glyphs.push(g),
      false => self.overflow = true,
    }
  }

  pub fn finish(self, size: Size) -> PageLines {
    let mut lines = match self.overflow {
      true => Vec::new(),
      false => group(self.glyphs),
    };
    lines.shrink_to_fit();
    PageLines { size, lines }
  }
}

/// Glyphs of one baseline and size without a wide gap.
struct Piece {
  baseline: f32,
  size: f32,
  x0: f32,
  x1: f32,
  glyphs: Vec<PlacedGlyph>,
}

fn group(mut glyphs: Vec<PlacedGlyph>) -> Vec<TextLine> {
  glyphs.sort_by(|a, b| a.baseline.total_cmp(&b.baseline));
  let mut rows: Vec<Vec<PlacedGlyph>> = Vec::new();
  for g in glyphs {
    let row = rows.iter_mut().rev().take(OPEN_ROWS).find(|row| {
      row.first().is_some_and(|f| {
        (g.baseline - f.baseline).abs() <= SAME_BASELINE * g.size.min(f.size)
          && g.size.max(f.size) <= SAME_SIZE * g.size.min(f.size)
      })
    });
    match row {
      Some(row) => row.push(g),
      None => rows.push(vec![g]),
    }
  }
  let mut pieces: Vec<Piece> = rows.into_iter().flat_map(split).collect();
  if pieces.len() <= MAX_PIECES {
    attach_scripts(&mut pieces);
  }
  let mut lines: Vec<TextLine> = pieces.into_iter().filter_map(line).collect();
  lines.sort_by(|a, b| a.baseline.total_cmp(&b.baseline));
  lines
}

/// Cuts a row at wide gaps.
fn split(mut row: Vec<PlacedGlyph>) -> Vec<Piece> {
  row.sort_by(|a, b| a.x0.total_cmp(&b.x0));
  let mut out: Vec<Piece> = Vec::new();
  let count = row.len();
  for (i, g) in row.into_iter().enumerate() {
    match out.last_mut() {
      Some(p) if g.x0 - p.x1 <= MAX_GAP * (ASCENT + DESCENT) * g.size.max(p.size) => {
        p.x1 = p.x1.max(g.x1);
        p.glyphs.push(g);
      }
      _ => {
        let mut glyphs = Vec::with_capacity((count - i).min(ROOM));
        let (baseline, size, x0, x1) = (g.baseline, g.size, g.x0, g.x1);
        glyphs.push(g);
        out.push(Piece {
          baseline,
          size,
          x0,
          x1,
          glyphs,
        });
      }
    }
  }
  for p in &mut out {
    p.baseline = median(p.glyphs.iter().map(|g| g.baseline));
    p.size = median(p.glyphs.iter().map(|g| g.size));
  }
  out
}

fn median(values: impl Iterator<Item = f32> + Clone) -> f32 {
  // most lines have one size and one baseline
  if let Some(first) = values.clone().next()
    && values.clone().all(|v| v.to_bits() == first.to_bits())
  {
    return first;
  }
  let mut v: Vec<f32> = values.collect();
  let mid = v.len() / 2;
  match v.is_empty() {
    true => 0.0,
    false => *v.select_nth_unstable_by(mid, f32::total_cmp).1,
  }
}

/// Moves superscripts, subscripts and smaller words into the line they belong to, whose height stays.
fn attach_scripts(pieces: &mut Vec<Piece>) {
  pieces.sort_by(|a, b| a.size.total_cmp(&b.size));
  for i in 0..pieces.len() {
    let (done, larger) = pieces.split_at_mut(i + 1);
    let Some(s) = done.last_mut() else { continue };
    let (top, bottom) = (s.baseline - ASCENT * s.size, s.baseline + DESCENT * s.size);
    let host = larger
      .iter_mut()
      .filter(|h| {
        let ratio = h.size / s.size;
        let inside = bottom.min(h.baseline + DESCENT * h.size) - top.max(h.baseline - ASCENT * h.size);
        ratio >= SCRIPT.0
          && ratio <= SCRIPT.1
          && inside > 0.5 * (bottom - top)
          && s.x0 <= h.x1 + h.size
          && s.x1 >= h.x0 - h.size
      })
      .min_by(|a, b| {
        (a.baseline - s.baseline)
          .abs()
          .total_cmp(&(b.baseline - s.baseline).abs())
      });
    if let Some(h) = host {
      h.x0 = h.x0.min(s.x0);
      h.x1 = h.x1.max(s.x1);
      h.glyphs.append(&mut s.glyphs);
    }
  }
  pieces.retain(|p| !p.glyphs.is_empty());
}

fn line(mut piece: Piece) -> Option<TextLine> {
  piece.glyphs.sort_by(|a, b| a.x0.total_cmp(&b.x0));
  let mut glyphs: Vec<[f32; 2]> = Vec::with_capacity(piece.glyphs.len());
  let mut flags: Vec<u8> = Vec::with_capacity(piece.glyphs.len());
  let space = SPACE_GAP * piece.size;
  for g in &piece.glyphs {
    match glyphs.last_mut() {
      // drawn twice, slightly moved: bold or a shadow
      Some(last) if g.x0 - last[0] < 0.25 * (last[1] - last[0]) => {
        last[1] = last[1].max(g.x1);
        if let Some(f) = flags.last_mut() {
          *f |= g.flags;
        }
      }
      last => {
        let mut f = g.flags;
        if let Some(last) = last {
          if g.x0 - last[1] > space {
            f |= GLYPH_BREAK;
          }
          last[1] = last[1].min(g.x0);
        }
        glyphs.push([g.x0, g.x1]);
        flags.push(f);
      }
    }
  }
  join_words(&mut flags);
  let mean = glyphs.iter().map(|[a, b]| b - a).sum::<f32>() / glyphs.len().max(1) as f32;
  let plausible = (PLAUSIBLE_WIDTH.0..=PLAUSIBLE_WIDTH.1).contains(&(mean / piece.size));
  plausible.then(|| TextLine {
    baseline: piece.baseline,
    ascent: ASCENT * piece.size,
    descent: DESCENT * piece.size,
    glyphs: glyphs.into(),
    flags: flags.into(),
  })
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn numbers_round_trip() {
    let line = |y: f32, n: usize| TextLine {
      baseline: y,
      ascent: 7.5,
      descent: 2.2,
      glyphs: (0..n).map(|i| [i as f32, i as f32 + 0.5]).collect(),
      flags: (0..n)
        .map(|i| (u8::from(i % 2 == 0) * GLYPH_WORD) | (u8::from(i % 3 == 0) * GLYPH_BREAK))
        .collect(),
    };
    let lines = PageLines {
      size: Size::new(595.0, 842.0),
      lines: vec![line(10.0, 15), line(20.0, 1)],
    };
    let n = lines.to_numbers();
    assert_eq!(PageLines::from_numbers(&n), Some(lines));
    for bad in [&n[..0], &n[..1], &n[..4], &n[..n.len() - 1]] {
      assert_eq!(PageLines::from_numbers(bad), None);
    }
    assert_eq!(PageLines::from_numbers(&[1.0, 2.0]).map(|l| l.lines.len()), Some(0));
  }

  #[test]
  fn too_many_glyphs_give_no_lines() {
    let page = |n: usize| {
      let mut c = Collector::default();
      for i in 0..n {
        c.push(PlacedGlyph {
          x0: (i % 100) as f32 * 5.0,
          x1: (i % 100) as f32 * 5.0 + 5.0,
          baseline: (i / 100) as f32 * 12.0,
          size: 10.0,
          flags: GLYPH_WORD,
        });
      }
      c.finish(Size::new(500.0, 5000.0))
    };
    assert_eq!(page(MAX_GLYPHS).lines.len(), MAX_GLYPHS / 100);
    assert!(page(MAX_GLYPHS + 1).lines.is_empty());
  }
}
