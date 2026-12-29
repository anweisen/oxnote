//! Whether a highlighter stroke marks lines of text, those of a PDF (M18-2) or typed ones (M18-11), and the clean marks
//! that replace it. Everything here is in page points. When in doubt the answer is no: the stroke stays as drawn.

use oxnote_core::{BlockId, Rect};
use oxnote_pdf::{GLYPH_BREAK, GLYPH_WORD};

/// Steepest direction, as rise over run: 12 degrees.
const MAX_SLOPE: f32 = 0.2126;
/// Share of the stroke's length that has to lie in the line.
const MIN_INSIDE: f32 = 0.6;
/// Share of the stroke's length that may be steeper than [`MAX_SLOPE`]: a hook or a drift at an end.
const MAX_STEEP: f32 = 0.34;
/// The slope is measured over pieces this many line heights long, so that a shaky hand does not count.
const PIECE: f32 = 2.0;
/// How far outside the line the pen still counts as on it, in line heights.
const SLACK: f32 = 0.15;
/// The same below the line for an underline.
const SLACK_UNDER: f32 = 0.3;
/// Thinner than this many line heights: an underline.
const UNDERLINE: f32 = 1.0 / 3.0;
/// Thicker than this many line heights: every line the stroke covers.
const SEVERAL: f32 = 1.5;
/// Glyphs of other text beside the line that the pen may run over at an end without marking them.
const MAX_OVERRUN: usize = 1;
/// Space above and below the text in a mark, in line heights.
const PADDING: f32 = 0.05;
/// Points along the stroke that are looked at, evenly spaced.
const SAMPLES: usize = 128;
/// Below this speed (pt/s) a mark is slow and keeps letter precision (measured slow pen: 82-215 pt/s).
const WORD_SPEED_LOW: f32 = 200.0;
/// Above this speed (pt/s) a mark is fast and snaps to whole words (measured fast pen: 206-2442 pt/s, overlap around
/// 206-250 pt/s).
const WORD_SPEED_HIGH: f32 = 260.0;
/// In the overlap between [`WORD_SPEED_LOW`] and [`WORD_SPEED_HIGH`], prefer whole words when a cut end lies nearer to
/// its word's edge than this share of the word's width.
const WORD_EDGE_SHARE: f32 = 0.20;
/// Fraction of path length trimmed at each end when measuring speed, so touchdown/lift dwells and hold pauses do not
/// skew the speed.
const SPEED_TRIM: f32 = 0.1;
/// Visual gap (in line heights) treated as a word break when per-glyph flags are absent.
const SPACE_GAP: f32 = 0.15;

/// A line of horizontal text on the page.
pub(crate) struct Line {
  /// The PDF page or text box it is in.
  pub block: BlockId,
  /// Which of its lines.
  pub index: usize,
  pub baseline: f32,
  /// Distances from the baseline, both positive.
  pub ascent: f32,
  pub descent: f32,
  /// Left and right edge of every glyph but spaces, left to right.
  pub glyphs: Vec<[f32; 2]>,
  /// Per-glyph flags ([`GLYPH_WORD`], [`GLYPH_BREAK`]), matching `glyphs`.
  pub flags: Vec<u8>,
}

impl Line {
  pub fn top(&self) -> f32 {
    self.baseline - self.ascent
  }

  pub fn bottom(&self) -> f32 {
    self.baseline + self.descent
  }

  fn height(&self) -> f32 {
    self.ascent + self.descent
  }

  fn span(&self) -> Option<(f32, f32)> {
    Some((self.glyphs.first()?[0], self.glyphs.last()?[1]))
  }

  /// What of the line glyphs `first..=last` take.
  pub fn rect(&self, first: usize, last: usize) -> Rect {
    let (x0, x1) = (self.glyphs[first][0], self.glyphs[last][1]);
    Rect::new(x0, self.top(), x1 - x0, self.height())
  }
}

/// What a stroke marks: at least one line.
pub(crate) struct Match<'a> {
  /// It is so thin that it goes below the text, not over it.
  pub underline: bool,
  /// The lines, top to bottom, with the first and last glyph.
  pub lines: Vec<(&'a Line, usize, usize)>,
}

impl Match<'_> {
  /// The clean marks for a stroke of `width`.
  pub fn rects(&self, width: f32) -> Vec<Rect> {
    let rect = |(l, a, b): &(&Line, usize, usize)| {
      let mut r = l.rect(*a, *b);
      if self.underline {
        (r.origin.y, r.size.height) = (l.baseline - 0.5 * width, width);
      } else {
        r.origin.y -= PADDING * l.height();
        r.size.height *= 1.0 + 2.0 * PADDING;
      }
      r
    };
    self.lines.iter().map(rect).collect()
  }
}

/// What a stroke along `path` (with sample timestamps `times` in ms from touchdown) of `width` marks in `block`, given
/// all lines near it; `None` if it stays as drawn.
pub(crate) fn matched<'a>(
  path: &[[f32; 2]],
  times: &[Option<u32>],
  width: f32,
  lines: &'a [Line],
  block: BlockId,
) -> Option<Match<'a>> {
  let steps = steps(path);
  let total = steps.iter().sum();
  let samples = resample(path, &steps, total)?;
  let y = median(samples.iter().map(|p| p[1]));
  let own = || lines.iter().filter(|l| l.block == block);
  let line = own()
    .filter_map(|l| Some((distance(l, y, width)?, l)))
    .filter(|(_, l)| on_line(&samples, y, width, l))
    .min_by(|a, b| a.0.total_cmp(&b.0))?
    .1;
  if !straight(&samples, total, line.height()) {
    return None;
  }
  let (x0, x1) = extent(path);
  let (left, right) = covered(line, x0, x1)?;
  let glyphs = line.glyphs.get(left..=right)?;
  let glyph = glyphs.iter().map(|g| g[1] - g[0]).sum::<f32>() / glyphs.len() as f32;
  if x1 - x0 < glyph || backtrack(path) > glyph || over_other_text(&samples, width, line, lines) {
    return None;
  }
  let stroke_speed = speed(times, &steps, total);
  let thickness = width / line.height();
  let underline = thickness < UNDERLINE;
  if thickness <= SEVERAL {
    let (left, right) = snap_words(line, (left, right), x0, x1, stroke_speed);
    return Some(Match {
      underline,
      lines: vec![(line, left, right)],
    });
  }
  let (from, to) = line.span()?;
  let covers = |l: &&Line| {
    // the same column
    overlap(l, y, width) > 0.5 * l.height() && l.span().is_some_and(|(a, b)| a < to && b > from)
  };
  let mark = |l: &'a Line| {
    let range = covered(l, x0, x1)?;
    let (a, b) = snap_words(l, range, x0, x1, stroke_speed);
    Some((l, a, b))
  };
  let lines: Vec<_> = own().filter(covers).filter_map(mark).collect();
  (!lines.is_empty()).then_some(Match { underline, lines })
}

/// Stroke speed in page points per second over the moving middle of a path of `total` length in `steps`
/// (`SPEED_TRIM..1-SPEED_TRIM` of arc length). Returns `None` when real monotonic times are missing.
fn speed(times: &[Option<u32>], steps: &[f32], total: f32) -> Option<f32> {
  if steps.is_empty() || times.len() != steps.len() + 1 {
    return None;
  }
  let t0 = (*times.first()?)?;
  let (s0, s1) = (SPEED_TRIM * total, (1.0 - SPEED_TRIM) * total);
  let (mut at0, mut at1) = (None, None);
  let (mut done, mut before) = (0.0f32, 0i32);
  for (&l, &t) in steps.iter().zip(times.get(1..)?) {
    let now = t?.wrapping_sub(t0) as i32;
    if now < before {
      return None;
    }
    if l > 0.0 {
      let time_at = |target: f32| {
        let f = ((target - done) / l).clamp(0.0, 1.0);
        before as f32 + f * (now - before) as f32
      };
      if at0.is_none() && done + l >= s0 {
        at0 = Some(time_at(s0));
      }
      if at1.is_none() && done + l >= s1 {
        at1 = Some(time_at(s1));
      }
    }
    done += l;
    before = now;
  }
  let end = before as f32;
  let dt_ms = at1.unwrap_or(end) - at0.unwrap_or(end);
  (dt_ms.is_finite() && dt_ms > 0.0).then(|| (s1 - s0) / (dt_ms / 1000.0))
}

/// First and last glyph index of the word (glyphs with [`GLYPH_WORD`] and no break between them) containing `idx`;
/// `None` if `idx` is punctuation at the edge of a word or a symbol.
fn word_bounds(l: &Line, idx: usize) -> Option<(usize, usize)> {
  let n = l.glyphs.len();
  if idx >= n {
    return None;
  }
  let has_flags = l.flags.len() == n;
  let is_word = |i: usize| !has_flags || (l.flags[i] & GLYPH_WORD != 0);
  let has_break = |i: usize| {
    if i == 0 {
      return true;
    }
    if has_flags {
      l.flags[i] & GLYPH_BREAK != 0
    } else {
      l.glyphs[i][0] - l.glyphs[i - 1][1] > SPACE_GAP * l.height()
    }
  };
  if !is_word(idx) {
    return None;
  }
  let mut start = idx;
  while start > 0 && !has_break(start) && is_word(start - 1) {
    start -= 1;
  }
  let mut end = idx;
  while end + 1 < n && !has_break(end + 1) && is_word(end + 1) {
    end += 1;
  }
  Some((start, end))
}

/// Expands `(left, right)` to whole words for fast marks, keeps letters for slow marks or when times are absent, and in
/// the overlap band prefers whole words when a cut end lies nearer to its word's edge than [`WORD_EDGE_SHARE`].
fn snap_words(l: &Line, (left, right): (usize, usize), x0: f32, x1: f32, stroke_speed: Option<f32>) -> (usize, usize) {
  let Some(v) = stroke_speed else {
    return (left, right);
  };
  if v < WORD_SPEED_LOW {
    return (left, right);
  }
  let lw = word_bounds(l, left);
  let rw = word_bounds(l, right);
  let whole = if v > WORD_SPEED_HIGH {
    true
  } else {
    let near_edge = |w: Option<(usize, usize)>, cuts: bool, x: f32| {
      let Some((ws, we)) = w.filter(|_| cuts) else {
        return false;
      };
      let (wx0, wx1) = (l.glyphs[ws][0], l.glyphs[we][1]);
      let ww = wx1 - wx0;
      ww > 0.0 && (x - wx0).min(wx1 - x).max(0.0) < WORD_EDGE_SHARE * ww
    };
    near_edge(lw, lw.is_some_and(|(ws, _)| left > ws), x0) || near_edge(rw, rw.is_some_and(|(_, we)| right < we), x1)
  };
  if whole {
    (lw.map_or(left, |(ws, _)| ws), rw.map_or(right, |(_, we)| we))
  } else {
    (left, right)
  }
}

/// How much of the height of `l` a stroke at height `y` covers.
fn overlap(l: &Line, y: f32, width: f32) -> f32 {
  l.bottom().min(y + 0.5 * width) - l.top().max(y - 0.5 * width)
}

/// Whether the ink also covers text left or right of `line`, which no mark would cover then: another column, box or
/// page. What lies behind `line` does not count.
fn over_other_text(samples: &[[f32; 2]], width: f32, line: &Line, lines: &[Line]) -> bool {
  let Some((from, to)) = line.span() else { return false };
  let covers = |l: &Line, y: f32| overlap(l, y, width) > SLACK * l.height() || distance(l, y, width).is_some();
  lines.iter().any(|l| {
    if l.block == line.block && l.span().is_none_or(|(a, b)| a < to && b > from) {
      return false;
    }
    let on = samples.iter().filter(|p| covers(l, p[1])).map(|p| p[0]);
    let (x0, x1) = on.fold((f32::INFINITY, f32::NEG_INFINITY), |(a, b), x| (a.min(x), b.max(x)));
    let Some((a, b)) = covered(l, x0, x1) else { return false };
    let beside = l.glyphs[a..=b]
      .iter()
      .map(|g| 0.5 * (g[0] + g[1]))
      .filter(|x| *x < from || *x > to);
    let beside = beside.count();
    beside > MAX_OVERRUN || beside > 0 && beside == l.glyphs.len()
  })
}

/// How far a stroke at height `y` is from the line it would mark, `None` if it is not on it: the pen has to be on the
/// line, or a stroke over several lines has to cover more than half of it.
fn distance(l: &Line, y: f32, width: f32) -> Option<f32> {
  let h = l.height();
  if width > SEVERAL * h {
    return (overlap(l, y, width) > 0.5 * h).then(|| (y - 0.5 * (l.top() + l.bottom())).abs());
  }
  let under = width < UNDERLINE * h;
  let slack = if under { SLACK_UNDER } else { SLACK };
  (y >= l.top() - SLACK * h && y <= l.bottom() + slack * h).then(|| match under {
    true => (y - l.baseline).abs(),
    false => (y - 0.5 * (l.top() + l.bottom())).abs(),
  })
}

/// Whether enough of the stroke, at the median height `y`, runs along `l`. A stroke over several lines only has to
/// keep its height.
fn on_line(samples: &[[f32; 2]], y: f32, width: f32, l: &Line) -> bool {
  let Some((x0, x1)) = l.span() else { return false };
  let glyph = (x1 - x0) / l.glyphs.len() as f32;
  let several = width > SEVERAL * l.height();
  let inside = samples.iter().filter(|p| {
    let level = match several {
      true => (p[1] - y).abs() <= (0.5 + SLACK) * l.height(),
      false => distance(l, p[1], width).is_some(),
    };
    level && p[0] >= x0 - glyph && p[0] <= x1 + glyph
  });
  inside.count() as f32 >= MIN_INSIDE * samples.len() as f32
}

fn straight(samples: &[[f32; 2]], length: f32, height: f32) -> bool {
  let steep = |dx: f32, dy: f32| dy.abs() > MAX_SLOPE * dx.abs();
  let n = samples.len() as f32;
  let (mx, my) = (
    samples.iter().map(|p| p[0]).sum::<f32>() / n,
    samples.iter().map(|p| p[1]).sum::<f32>() / n,
  );
  let (sxx, sxy) = samples.iter().fold((0.0, 0.0), |(xx, xy), p| {
    (xx + (p[0] - mx) * (p[0] - mx), xy + (p[0] - mx) * (p[1] - my))
  });
  if sxx <= 0.0 || steep(sxx, sxy) {
    return false;
  }
  let pieces = ((length / (PIECE * height)).round() as usize).clamp(1, samples.len() / 4);
  let at = |i: usize| samples[i * (samples.len() - 1) / pieces];
  let count = (0..pieces)
    .filter(|i| {
      let (a, b) = (at(*i), at(i + 1));
      steep(b[0] - a[0], b[1] - a[1])
    })
    .count();
  count as f32 <= MAX_STEEP * pieces as f32
}

/// First and last glyph of `l` whose middle lies between `x0` and `x1`.
fn covered(l: &Line, x0: f32, x1: f32) -> Option<(usize, usize)> {
  let glyphs = &l.glyphs;
  let middle = |g: &[f32; 2]| 0.5 * (g[0] + g[1]);
  let first = glyphs.partition_point(|g| middle(g) < x0);
  let end = glyphs.partition_point(|g| middle(g) <= x1);
  (first < end).then(|| (first, end - 1))
}

/// The longest way the stroke goes back against its direction.
fn backtrack(path: &[[f32; 2]]) -> f32 {
  let (Some(a), Some(b)) = (path.first(), path.last()) else {
    return 0.0;
  };
  let sign = if b[0] < a[0] { -1.0 } else { 1.0 };
  let (mut far, mut back) = (f32::NEG_INFINITY, 0.0f32);
  for p in path {
    far = far.max(sign * p[0]);
    back = back.max(far - sign * p[0]);
  }
  back
}

fn extent(path: &[[f32; 2]]) -> (f32, f32) {
  path.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |(a, b), p| {
    (a.min(p[0]), b.max(p[0]))
  })
}

/// The distances from each point of `path` to the next.
fn steps(path: &[[f32; 2]]) -> Vec<f32> {
  path
    .windows(2)
    .map(|w| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1]))
    .collect()
}

/// [`SAMPLES`] points evenly spaced along `path`, so that slow parts with many points do not weigh more.
fn resample(path: &[[f32; 2]], steps: &[f32], total: f32) -> Option<Vec<[f32; 2]>> {
  if !(total.is_finite() && total > 0.0) {
    return None;
  }
  let step = total / (SAMPLES - 1) as f32;
  let mut out = Vec::with_capacity(SAMPLES);
  let mut done = 0.0;
  for (w, &l) in path.windows(2).zip(steps) {
    let (a, b) = (w[0], w[1]);
    while out.len() < SAMPLES && l > 0.0 && out.len() as f32 * step <= done + l {
      let t = (out.len() as f32 * step - done) / l;
      out.push([a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1])]);
    }
    done += l;
  }
  // rounding can leave out the end
  while out.len() < SAMPLES {
    out.push(*path.last()?);
  }
  Some(out)
}

fn median(values: impl Iterator<Item = f32>) -> f32 {
  let mut v: Vec<f32> = values.collect();
  let mid = v.len() / 2;
  *v.select_nth_unstable_by(mid, f32::total_cmp).1
}
