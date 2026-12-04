//! Character-level editing of paragraphs. Offsets count Unicode scalar values (`char`s).

use oxnote_core::{NodeId, Paragraph, TextRun, TextStyle};

pub fn len(p: &Paragraph) -> usize {
  p.runs.iter().map(|r| r.text.chars().count()).sum()
}

fn byte_at(s: &str, chars: usize) -> usize {
  s.char_indices().nth(chars).map_or(s.len(), |(i, _)| i)
}

/// Run index and offset inside it for paragraph offset `off`; at a boundary the earlier run wins.
fn locate(p: &Paragraph, mut off: usize) -> Option<(usize, usize)> {
  let mut last = None;
  for (i, r) in p.runs.iter().enumerate() {
    let n = r.text.chars().count();
    if off <= n {
      return Some((i, off));
    }
    off -= n;
    last = Some((i, n));
  }
  last
}

/// Style of the character before `off` (the first character at 0), what typed text continues with.
pub fn style_at(p: &Paragraph, off: usize) -> TextStyle {
  locate(p, off.max(1))
    .map(|(i, _)| p.runs[i].style.clone())
    .unwrap_or_default()
}

/// Merge neighbouring runs with equal style and link, drop empty ones.
pub fn normalize(p: &mut Paragraph) {
  let mut out: Vec<TextRun> = Vec::with_capacity(p.runs.len());
  for r in p.runs.drain(..) {
    if r.text.is_empty() {
      continue;
    }
    match out.last_mut() {
      Some(l) if l.style == r.style && l.link == r.link => l.text.push_str(&r.text),
      _ => out.push(r),
    }
  }
  p.runs = out;
}

/// Split runs so that a run boundary falls at `off`; returns the index of the first run after it.
fn split_at(p: &mut Paragraph, off: usize) -> usize {
  let Some((i, o)) = locate(p, off) else { return 0 };
  let run = &mut p.runs[i];
  let n = run.text.chars().count();
  if o == 0 {
    return i;
  }
  if o == n {
    return i + 1;
  }
  let b = byte_at(&run.text, o);
  let tail = TextRun {
    text: run.text[b..].to_string(),
    style: run.style.clone(),
    link: run.link.clone(),
  };
  run.text.truncate(b);
  p.runs.insert(i + 1, tail);
  i + 1
}

pub fn insert(p: &mut Paragraph, off: usize, text: &str, style: &TextStyle) {
  if text.is_empty() {
    return;
  }
  if let Some((i, o)) = locate(p, off)
    && p.runs[i].style == *style
  {
    let b = byte_at(&p.runs[i].text, o);
    p.runs[i].text.insert_str(b, text);
    return;
  }
  let at = split_at(p, off);
  p.runs.insert(
    at,
    TextRun {
      text: text.into(),
      style: style.clone(),
      link: None,
    },
  );
  normalize(p);
}

pub fn delete(p: &mut Paragraph, a: usize, b: usize) {
  if a >= b {
    return;
  }
  let start = split_at(p, a);
  let end = split_at(p, b);
  p.runs.drain(start..end.max(start));
  normalize(p);
}

/// Text from `off` on, removed from `p`.
pub fn split_off(p: &mut Paragraph, off: usize) -> Vec<TextRun> {
  let at = split_at(p, off);
  let tail = p.runs.split_off(at);
  normalize(p);
  tail
}

pub fn append(p: &mut Paragraph, runs: Vec<TextRun>) {
  p.runs.extend(runs);
  normalize(p);
}

/// Change the style of `a..b`.
pub fn restyle(p: &mut Paragraph, a: usize, b: usize, f: &impl Fn(&mut TextStyle)) {
  if a >= b {
    return;
  }
  let start = split_at(p, a);
  let end = split_at(p, b);
  for r in &mut p.runs[start..end] {
    f(&mut r.style);
  }
  normalize(p);
}

/// Whether every character in `a..b` satisfies `f` (false for an empty range).
pub fn all(p: &Paragraph, a: usize, b: usize, f: impl Fn(&TextStyle) -> bool) -> bool {
  if a >= b {
    return false;
  }
  let mut pos = 0;
  let mut any = false;
  for r in &p.runs {
    let n = r.text.chars().count();
    if pos < b && pos + n > a {
      any = true;
      if !f(&r.style) {
        return false;
      }
    }
    pos += n;
  }
  any
}

pub fn slice(p: &Paragraph, a: usize, b: usize) -> String {
  p.runs
    .iter()
    .flat_map(|r| r.text.chars())
    .skip(a)
    .take(b.saturating_sub(a))
    .collect()
}

/// An empty paragraph continuing `p`'s level, list and alignment (what Enter creates).
pub fn successor(p: &Paragraph) -> Paragraph {
  Paragraph {
    id: NodeId::new(),
    level: p.level,
    list: p.list.clone(),
    alignment: p.alignment,
    runs: Vec::new(),
    tags: Vec::new(),
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn bold() -> TextStyle {
    TextStyle {
      bold: true,
      ..Default::default()
    }
  }

  fn para(runs: &[(&str, bool)]) -> Paragraph {
    Paragraph {
      id: NodeId(Default::default()),
      runs: runs
        .iter()
        .map(|(t, b)| TextRun {
          text: t.to_string(),
          style: if *b { bold() } else { TextStyle::default() },
          link: None,
        })
        .collect(),
      ..Default::default()
    }
  }

  #[test]
  fn insert_delete_and_styles() {
    let mut p = para(&[("héllo", false), (" wörld", true)]);
    let id = p.id;
    let para = |r: &[(&str, bool)]| Paragraph { id, ..para(r) };
    assert_eq!(len(&p), 11);
    insert(&mut p, 5, "!", &TextStyle::default());
    assert_eq!(p, para(&[("héllo!", false), (" wörld", true)]));
    insert(&mut p, 6, "?", &bold());
    assert_eq!(p, para(&[("héllo!", false), ("? wörld", true)]));
    insert(&mut p, 2, "X", &bold());
    assert_eq!(
      p,
      para(&[("hé", false), ("X", true), ("llo!", false), ("? wörld", true)])
    );
    delete(&mut p, 2, 3);
    assert_eq!(p, para(&[("héllo!", false), ("? wörld", true)]));
    delete(&mut p, 4, 8);
    assert_eq!(p, para(&[("héll", false), ("wörld", true)]));
    restyle(&mut p, 0, 9, &|s| s.bold = true);
    assert_eq!(p, para(&[("héllwörld", true)]));
    assert!(all(&p, 0, 9, |s| s.bold));
    assert!(!all(&p, 3, 3, |s| s.bold));
    assert_eq!(slice(&p, 2, 6), "llwö");
    let tail = split_off(&mut p, 4);
    assert_eq!(p, para(&[("héll", true)]));
    append(&mut p, tail);
    assert_eq!(p, para(&[("héllwörld", true)]));
    assert_eq!(style_at(&p, 0), bold());
    assert_eq!(style_at(&Paragraph::default(), 0), TextStyle::default());
  }
}
