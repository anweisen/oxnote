//! Whether a highlighter stroke marks lines of PDF text, and the clean marks that replace it (M18-2). Everything here
//! is in points of the PDF page. When in doubt the answer is no: the stroke stays as drawn.

use oxnote_core::Rect;
use oxnote_pdf::{PageLines, TextLine};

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

/// The marks for a stroke along `path` of `width`, top to bottom; empty if it stays as drawn.
pub(crate) fn marks(path: &[[f32; 2]], width: f32, page: &PageLines) -> Vec<Rect> {
  decide(path, width, page).unwrap_or_default()
}

fn decide(path: &[[f32; 2]], width: f32, page: &PageLines) -> Option<Vec<Rect>> {
  let samples = resample(path)?;
  let y = median(samples.iter().map(|p| p[1]));
  let line = page
    .lines
    .iter()
    .filter_map(|l| Some((distance(l, y, width)?, l)))
    .filter(|(_, l)| on_line(&samples, y, width, l))
    .min_by(|a, b| a.0.total_cmp(&b.0))?
    .1;
  if !straight(&samples, length(path), line.height()) {
    return None;
  }
  let (x0, x1) = extent(path);
  let (left, right) = covered(line, x0, x1)?;
  let glyphs = line.glyphs.get(left..=right)?;
  let glyph = glyphs.iter().map(|g| g[1] - g[0]).sum::<f32>() / glyphs.len() as f32;
  if x1 - x0 < glyph || backtrack(path) > glyph || over_other_text(&samples, width, line, page) {
    return None;
  }
  let thickness = width / line.height();
  let ends = |l: &TextLine| {
    let (a, b) = covered(l, x0, x1)?;
    Some((l.glyphs.get(a)?[0], l.glyphs.get(b)?[1]))
  };
  if thickness < UNDERLINE {
    let (a, b) = ends(line)?;
    return Some(vec![Rect::new(a, line.baseline - 0.5 * width, b - a, width)]);
  }
  let mark = |l: &TextLine| {
    let (a, b) = ends(l)?;
    let h = l.height();
    Some(Rect::new(a, l.top() - PADDING * h, b - a, (1.0 + 2.0 * PADDING) * h))
  };
  if thickness <= SEVERAL {
    return Some(vec![mark(line)?]);
  }
  let (from, to) = line.span()?;
  let covers = |l: &&TextLine| {
    // the same column
    overlap(l, y, width) > 0.5 * l.height() && l.span().is_some_and(|(a, b)| a < to && b > from)
  };
  Some(page.lines.iter().filter(covers).filter_map(mark).collect())
}

/// How much of the height of `l` a stroke at height `y` covers.
fn overlap(l: &TextLine, y: f32, width: f32) -> f32 {
  l.bottom().min(y + 0.5 * width) - l.top().max(y - 0.5 * width)
}

/// Whether the ink also covers text left or right of `line`, which no mark would cover then: another column or cell.
fn over_other_text(samples: &[[f32; 2]], width: f32, line: &TextLine, page: &PageLines) -> bool {
  let Some((from, to)) = line.span() else { return false };
  let covers = |l: &TextLine, y: f32| overlap(l, y, width) > SLACK * l.height() || distance(l, y, width).is_some();
  page.lines.iter().any(|l| {
    if l.span().is_none_or(|(a, b)| a < to && b > from) {
      return false;
    }
    let on = samples.iter().filter(|p| covers(l, p[1])).map(|p| p[0]);
    let (x0, x1) = on.fold((f32::INFINITY, f32::NEG_INFINITY), |(a, b), x| (a.min(x), b.max(x)));
    covered(l, x0, x1).is_some_and(|(a, b)| b - a >= MAX_OVERRUN || b - a + 1 == l.glyphs.len())
  })
}

/// How far a stroke at height `y` is from the line it would mark, `None` if it is not on it: the pen has to be on the
/// line, or a stroke over several lines has to cover more than half of it.
fn distance(l: &TextLine, y: f32, width: f32) -> Option<f32> {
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
fn on_line(samples: &[[f32; 2]], y: f32, width: f32, l: &TextLine) -> bool {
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
fn covered(l: &TextLine, x0: f32, x1: f32) -> Option<(usize, usize)> {
  let middle = |g: &[f32; 2]| 0.5 * (g[0] + g[1]);
  let first = l.glyphs.partition_point(|g| middle(g) < x0);
  let end = l.glyphs.partition_point(|g| middle(g) <= x1);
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

fn length(path: &[[f32; 2]]) -> f32 {
  path
    .windows(2)
    .map(|w| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1]))
    .sum()
}

/// [`SAMPLES`] points evenly spaced along `path`, so that slow parts with many points do not weigh more.
fn resample(path: &[[f32; 2]]) -> Option<Vec<[f32; 2]>> {
  let total = length(path);
  if !(total.is_finite() && total > 0.0) {
    return None;
  }
  let step = total / (SAMPLES - 1) as f32;
  let mut out = Vec::with_capacity(SAMPLES);
  let mut done = 0.0;
  for w in path.windows(2) {
    let (a, b) = (w[0], w[1]);
    let l = (b[0] - a[0]).hypot(b[1] - a[1]);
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
  v.sort_by(f32::total_cmp);
  v[v.len() / 2]
}
