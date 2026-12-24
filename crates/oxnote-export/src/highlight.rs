//! The highlighter ink of a page in the HTML export. As on the canvas, ink that overlaps counts once, whichever blocks
//! it is in (M18-5): all of it is drawn in shared layers, one below everything and one on each picture or PDF page
//! that has ink above it. The layer of a picture is cut to it, and ink above a picture is cut out of the layers below.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write;

use oxnote_core::{Block, BlockContent, BlockId, InkTool, Point, Rect, Stroke, TextItem};
use oxnote_ink::{HIGHLIGHTER_OPACITY, max_radius};

use crate::svg::{num, stroke_svg};

/// What a block does to the highlighter ink below it.
pub(crate) enum Cover {
  Nothing,
  /// Hides it in this part of the page.
  Picture(Rect),
  /// May hide some of it, where is not known: ink above it is drawn above all of it, and counted for itself.
  Unknown,
}

/// Whether the text of a block has something in it that is not see-through.
pub(crate) fn text_covers(items: &[TextItem]) -> bool {
  items.iter().any(|item| match item {
    TextItem::Paragraph(p) => p.runs.iter().any(|r| r.style.highlight.is_some()),
    TextItem::Table(t) => {
      let mut cells = t.rows.iter().flat_map(|r| &r.cells);
      cells.any(|c| c.background.is_some() || text_covers(&c.items))
    }
    TextItem::Image(_) | TextItem::File(_) => true,
    TextItem::Ink(_) => false,
  })
}

fn overlap(a: &Rect, b: &Rect) -> bool {
  a.origin.x < b.right() && b.origin.x < a.right() && a.origin.y < b.bottom() && b.origin.y < a.bottom()
}

fn inside(outer: &Rect, r: &Rect) -> bool {
  outer.origin.x <= r.origin.x
    && outer.origin.y <= r.origin.y
    && outer.right() >= r.right()
    && outer.bottom() >= r.bottom()
}

fn common(a: &Rect, b: &Rect) -> Rect {
  let (x, y) = (a.origin.x.max(b.origin.x), a.origin.y.max(b.origin.y));
  let (r, bottom) = (a.right().min(b.right()), a.bottom().min(b.bottom()));
  Rect::new(x, y, (r - x).max(0.0), (bottom - y).max(0.0))
}

/// Part of a layer: a stroke, where its block is, and what to cut (pictures by their number, whether to keep the
/// inside).
struct Piece<'a> {
  stroke: &'a Stroke,
  origin: Point,
  cuts: Vec<(usize, bool)>,
  /// Its number if it is in several layers: written once, and used in the others.
  shared: Option<usize>,
}

/// What the document has already.
#[derive(Default)]
struct Written {
  cuts: HashSet<(usize, bool)>,
  strokes: HashSet<usize>,
}

#[derive(Default)]
struct Layer<'a> {
  pieces: Vec<Piece<'a>>,
  area: Option<Rect>,
}

/// The layers by the ink block they are drawn right before.
pub(crate) fn layers<'a>(
  blocks: &'a [Block],
  at: impl Fn(&Block) -> Point,
  cover: impl Fn(&Block) -> Cover,
) -> HashMap<BlockId, String> {
  let mut out: HashMap<BlockId, String> = HashMap::new();
  let mut pictures: Vec<Rect> = Vec::new();
  // pictures from here on lie above the last block of unknown cover
  let mut start = 0;
  let mut open: BTreeMap<usize, (BlockId, Layer<'a>)> = BTreeMap::new();
  let mut written = Written::default();
  let mut shared = 0;
  let mut close = |open: &mut BTreeMap<usize, (BlockId, Layer<'a>)>, pictures: &[Rect]| {
    for (block, layer) in std::mem::take(open).into_values() {
      write_layer(&layer, pictures, &mut written, out.entry(block).or_default());
    }
  };
  for block in blocks {
    let BlockContent::Ink(ink) = &block.content else {
      match cover(block) {
        Cover::Nothing => {}
        Cover::Picture(r) => pictures.push(r),
        Cover::Unknown => {
          close(&mut open, &pictures);
          start = pictures.len();
        }
      }
      continue;
    };
    let origin = at(block);
    for stroke in ink.strokes.iter().filter(|s| s.tool == InkTool::Highlighter) {
      let (Some(b), m) = (stroke.bounds(), max_radius(stroke)) else {
        continue;
      };
      // square caps reach further than round ones, at most by the half diagonal
      let m = m * std::f32::consts::SQRT_2;
      let (x, y) = (b.origin.x + origin.x - m, b.origin.y + origin.y - m);
      let painted = Rect::new(x, y, b.size.width + 2.0 * m, b.size.height + 2.0 * m);
      let on = pictures.iter().enumerate().skip(start);
      let on: Vec<usize> = on.filter(|(_, r)| overlap(r, &painted)).map(|(i, _)| i).collect();
      // the page itself, then every picture below the ink
      let mut parts = Vec::with_capacity(1);
      for n in 0..=on.len() {
        let (own, above) = (n.checked_sub(1).map(|n| on[n]), &on[n..]);
        if above.iter().any(|i| inside(&pictures[*i], &painted)) {
          continue;
        }
        let cut_to = own.filter(|i| !inside(&pictures[*i], &painted));
        let cuts = cut_to.map(|i| (i, true)).into_iter();
        let cuts: Vec<_> = cuts.chain(above.iter().map(|i| (*i, false))).collect();
        parts.push((own, cuts));
      }
      shared += 1;
      let number = (parts.len() > 1).then_some(shared);
      for (own, cuts) in parts {
        let area = own.map_or(painted, |i| common(&pictures[i], &painted));
        let key = own.map_or(0, |i| i + 1);
        let (_, layer) = open.entry(key).or_insert_with(|| (block.id, Layer::default()));
        layer.area = Some(layer.area.map_or(area, |a| a.union(&area)));
        layer.pieces.push(Piece {
          stroke,
          origin,
          cuts,
          shared: number,
        });
      }
    }
  }
  close(&mut open, &pictures);
  out
}

fn write_layer(layer: &Layer<'_>, pictures: &[Rect], written: &mut Written, out: &mut String) {
  let Some(area) = layer.area else { return };
  // browsers draw an SVG at a whole pixel, 0.75 pt: elsewhere the parts of a stroke in two layers would not meet
  let whole = |v: f32| (v / 3.0).floor() * 3.0;
  let (left, top) = (whole(area.origin.x), whole(area.origin.y));
  let (x, y) = (num(left), num(top));
  let (w, h) = (num((area.right() - left).max(1.0)), num((area.bottom() - top).max(1.0)));
  let _ = write!(
    out,
    r#"<div class="block highlighter" style="left:{x}pt;top:{y}pt"><svg xmlns="http://www.w3.org/2000/svg" width="{w}pt" height="{h}pt" viewBox="{x} {y} {w} {h}" fill="none" stroke-linecap="round" stroke-linejoin="round">"#
  );
  for &(i, keep) in layer.pieces.iter().flat_map(|p| &p.cuts) {
    if !written.cuts.insert((i, keep)) {
      continue;
    }
    let r = &pictures[i];
    let picture = format!(
      "M{} {}H{}V{}H{}Z",
      num(r.origin.x),
      num(r.origin.y),
      num(r.right()),
      num(r.bottom()),
      num(r.origin.x)
    );
    let path = match keep {
      true => picture,
      false => format!("M-1e6 -1e6H1e6V1e6H-1e6Z{picture}"),
    };
    let _ = write!(
      out,
      r#"<clipPath id="{}"><path d="{path}" clip-rule="evenodd"/></clipPath>"#,
      cut_name(i, keep)
    );
  }
  // one opacity for all, so strokes that overlap do not add up
  let _ = write!(out, r#"<g opacity="{HIGHLIGHTER_OPACITY}">"#);
  let mut last: Option<&Piece<'_>> = None;
  let close = |p: &Piece<'_>, out: &mut String| (0..=p.cuts.len()).for_each(|_| out.push_str("</g>"));
  for p in &layer.pieces {
    if last.is_none_or(|l| l.cuts != p.cuts || l.origin != p.origin) {
      if let Some(l) = last {
        close(l, out);
      }
      for &(i, keep) in &p.cuts {
        let _ = write!(out, r##"<g clip-path="url(#{})">"##, cut_name(i, keep));
      }
      let _ = write!(
        out,
        r#"<g transform="translate({} {})">"#,
        num(p.origin.x),
        num(p.origin.y)
      );
    }
    match p.shared {
      None => stroke_svg(p.stroke, out),
      Some(n) if written.strokes.insert(n) => {
        let _ = write!(out, r#"<g id="mark-{n}">"#);
        stroke_svg(p.stroke, out);
        out.push_str("</g>");
      }
      Some(n) => _ = write!(out, r##"<use href="#mark-{n}"/>"##),
    }
    last = Some(p);
  }
  if let Some(l) = last {
    close(l, out);
  }
  out.push_str("</g></svg></div>\n");
}

fn cut_name(picture: usize, keep: bool) -> String {
  format!("{}-{picture}", if keep { "on" } else { "off" })
}
