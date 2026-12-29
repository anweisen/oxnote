//! What a highlighter does on text of a PDF (M18-2) and typed text (M18-11), and how the eraser takes marks on typed text
//! away: the lines of text the host hands in, and what [`crate::textline`] makes of them.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::{Range, RangeInclusive};

use oxnote_core::{
  AssetId, BlockContent, BlockId, Color, InkPoint, InkTool, PageId, PdfPageRef, Point, Rect, Stroke, StrokeId,
  TextBlockLines, TextBoxLine, TextItem, text_layout,
};
use oxnote_ink::{Sample, highlighter_text_color};
use oxnote_pdf::{GLYPH_BREAK, PageLines, glyph_flags, join_words};
use oxnote_store::Storage;
use oxnote_store::text::{TextNames, mergeable};

use super::{Editor, EditorError, Gesture, Tool};
use crate::geom;
use crate::hold::Finished;
use crate::marks::Marks;
use crate::textline::{Line, matched};

/// Memory for PDF text lines. A lecture page takes about 24 KiB, one of 30,000 scattered glyphs (the most a page gets
/// lines for) 1.2 MB. The pages in view stay even above it, at most [`MAX_PAGES_IN_VIEW`] of them.
const BUDGET: usize = 4 * 1024 * 1024;
/// With more PDF pages in view their text is too small to mark, and no lines are asked for.
const MAX_PAGES_IN_VIEW: usize = 16;
/// Of a long text the lines this far (points) above and below a gesture are asked for too, so that an eraser does not ask
/// with every move.
const TEXT_BAND_PAD: f32 = 100.0;

/// A text block and what of its height (from, to, in its own points) to hand in the lines of.
pub type TextLinesRequest = (BlockId, Option<(f32, f32)>);

/// Text lines by PDF asset and page index. Assets never change, so what is here never gets stale: a replaced PDF has
/// another asset, and the pages of the old one go as the least recently used.
#[derive(Default)]
pub(super) struct LineCache {
  pages: HashMap<(AssetId, u32), (PageLines, u64)>,
  bytes: usize,
  /// Asked of the host and not answered.
  asked: HashSet<(AssetId, u32)>,
  clock: u64,
  /// The clock when the host last asked: pages used since are in view.
  in_view: u64,
}

impl LineCache {
  fn insert(&mut self, key: (AssetId, u32), lines: PageLines) {
    self.asked.remove(&key);
    self.clock += 1;
    self.bytes += lines.bytes();
    if let Some((old, _)) = self.pages.insert(key, (lines, self.clock)) {
      self.bytes -= old.bytes();
    }
    self.trim();
  }

  /// Drops the least recently used pages out of view while there is more than the budget.
  fn trim(&mut self) {
    while self.bytes > BUDGET {
      let unseen = self.pages.iter().filter(|(_, (_, used))| *used < self.in_view);
      let Some(oldest) = unseen.min_by_key(|(_, (_, used))| *used).map(|(k, _)| *k) else {
        break;
      };
      if let Some((old, _)) = self.pages.remove(&oldest) {
        self.bytes -= old.bytes();
      }
    }
  }
}

/// The typed text of the open page, for the highlighter and the eraser.
#[derive(Default)]
pub(super) struct TypedText {
  /// Laid-out lines the host handed in, and whether they are known to be those of the block as it is now.
  lines: HashMap<BlockId, (TextBlockLines, bool)>,
  /// Until a block changes.
  places: Option<Places>,
  /// What hides some of a block, from when that is asked for the first time until something moves.
  covers: HashMap<BlockId, Vec<Rect>>,
  /// From when marks are made to when they are stored.
  names: Option<(BlockId, TextNames)>,
}

/// The text boxes from bottom to top.
struct Places {
  all: Vec<Place>,
  at: HashMap<BlockId, usize>,
  /// Until one moves.
  rows: Option<Rows>,
  /// The last answer of [`Places::near`]: the host asks right before the eraser does.
  near: Option<(Rect, Vec<usize>)>,
}

/// Which places reach into each row of the page.
#[derive(Default)]
struct Rows {
  at: HashMap<i32, Vec<usize>>,
  /// Those of more than [`MOST_ROWS`]: a size can be anything.
  tall: Vec<usize>,
}

/// The height of a row in points.
const ROW: f32 = 256.0;
const MOST_ROWS: i64 = 1000;

/// The rows `r` reaches into, if they are not too many.
fn rows(r: &Rect) -> Option<RangeInclusive<i32>> {
  let (a, b) = ((r.origin.y / ROW).floor() as i32, (r.bottom() / ROW).floor() as i32);
  (i64::from(b) - i64::from(a) < MOST_ROWS).then_some(a..=b)
}

#[derive(Clone, Copy)]
struct Place {
  block: BlockId,
  rect: Rect,
  /// Whether its text merges per character: one that is replaced as a whole is left alone, or a mark would take back
  /// what another device typed.
  merges: bool,
  /// Whether something in it can be highlighted.
  marked: bool,
}

impl Places {
  /// Those that reach into `area`.
  fn within(&mut self, area: Rect) -> Vec<usize> {
    let index = self.rows.get_or_insert_with(|| {
      let mut index = Rows::default();
      for (i, p) in self.all.iter().enumerate() {
        match rows(&p.rect) {
          Some(rows) => rows.for_each(|row| index.at.entry(row).or_default().push(i)),
          None => index.tall.push(i),
        }
      }
      index
    });
    let mut found: Vec<usize> = match rows(&area) {
      Some(rows) => {
        let there = rows.filter_map(|row| index.at.get(&row)).flatten();
        there.chain(&index.tall).copied().collect()
      }
      None => (0..self.all.len()).collect(),
    };
    found.sort_unstable();
    found.dedup();
    found.retain(|i| geom::overlap(&self.all[*i].rect, &area));
    found
  }

  /// The same from bottom to top, looked up once.
  fn near(&mut self, area: Rect) -> Vec<Place> {
    if self.near.as_ref().is_none_or(|(a, _)| *a != area) {
      self.near = Some((area, self.within(area)));
    }
    let near = self.near.iter().flat_map(|(_, found)| found);
    near.map(|i| self.all[*i]).collect()
  }

  fn moved(&mut self, i: usize, to: Rect) {
    if self.all[i].rect != to {
      self.all[i].rect = to;
      (self.rows, self.near) = (None, None);
    }
  }
}

impl TypedText {
  /// Another page is open.
  pub(super) fn clear(&mut self) {
    *self = Self::default();
  }

  /// Some block changed.
  pub(super) fn changed(&mut self) {
    self.places = None;
    self.covers.clear();
    self.lines.values_mut().for_each(|(_, good)| *good = false);
  }

  /// Only highlights in `block` changed.
  pub(super) fn highlighted(&mut self, block: BlockId) {
    if let Some(places) = &mut self.places
      && let Some(i) = places.at.get(&block)
    {
      places.all[*i].marked = true;
    }
  }

  /// `block`, no ink, is at `to` now.
  pub(super) fn moved(&mut self, block: BlockId, to: Option<Rect>) {
    self.covers.clear();
    let Some(places) = &mut self.places else { return };
    match (places.at.get(&block), to) {
      (Some(i), Some(to)) => places.moved(*i, to),
      (Some(_), None) => self.places = None,
      (None, _) => {}
    }
  }

  pub(super) fn all_moved(&mut self, to: &HashMap<BlockId, Rect>) {
    self.covers.clear();
    let Some(places) = &mut self.places else { return };
    for i in 0..places.all.len() {
      match to.get(&places.all[i].block) {
        Some(to) => places.moved(i, *to),
        None => return self.places = None,
      }
    }
  }
}

/// What becomes of a highlighter stroke.
pub(super) enum Snapped {
  /// It stays as drawn.
  Ink,
  /// Clean strokes on the text of a PDF.
  Strokes(Vec<Stroke>),
  /// Highlights of typed text.
  Text(Marks),
  /// Nothing: the typed text is marked like that already.
  Nothing,
}

impl<S: Storage, C: Storage> Editor<S, C> {
  /// PDF pages (asset, page index) in `visible` (page points) whose text lines a highlighter stroke would need and
  /// that are not here: the host reads them with [`oxnote_pdf::PdfFile::lines`] off the UI thread and answers each
  /// once, with [`Editor::set_pdf_lines`] or [`Editor::pdf_lines_later`]. Empty for the other tools. Until a page's
  /// lines are here, strokes on it stay as drawn.
  pub fn pdf_lines_wanted(&mut self, visible: Rect) -> Result<Vec<(AssetId, u32)>, EditorError> {
    if self.tool != Tool::Highlighter || self.is_read_only() || self.page.is_none() {
      return Ok(Vec::new());
    }
    let mut keys = Vec::new();
    for id in self.cache()?.order.clone() {
      let Some(BlockContent::PdfPage(c)) = self.loaded(id).map(|b| &b.block.content) else {
        continue;
      };
      let page = c.page;
      let Some(r) = self.block_rect(id)? else { continue };
      let seen = r.origin.x < visible.right()
        && r.right() > visible.origin.x
        && r.origin.y < visible.bottom()
        && r.bottom() > visible.origin.y;
      if let Some(key) = seen.then(|| self.pdf_source(page)).flatten()
        && !keys.contains(&key)
      {
        if keys.len() == MAX_PAGES_IN_VIEW {
          return Ok(Vec::new());
        }
        keys.push(key);
      }
    }
    let cache = &mut self.lines;
    cache.clock += 1;
    cache.in_view = cache.clock;
    keys.retain(|k| match cache.pages.get_mut(k) {
      Some((_, used)) => {
        *used = cache.clock;
        false
      }
      None => cache.asked.insert(*k),
    });
    cache.trim();
    Ok(keys)
  }

  /// The text lines of page `index` of PDF `asset`; empty ones for a page that cannot be read.
  pub fn set_pdf_lines(&mut self, asset: AssetId, index: u32, lines: PageLines) {
    self.lines.insert((asset, index), lines);
  }

  /// The PDF cannot be read now (not synced yet): the page is asked for again.
  pub fn pdf_lines_later(&mut self, asset: AssetId, index: u32) {
    self.lines.asked.remove(&(asset, index));
  }

  /// What was asked for and not answered is lost: it is asked for again.
  pub fn pdf_lines_lost(&mut self) {
    self.lines.asked.clear();
  }

  /// Bytes the text lines take.
  pub fn pdf_lines_bytes(&self) -> usize {
    self.lines.bytes
  }

  /// The laid-out lines of a text block, as `Canvas::text_lines` gives them for [`Editor::text_lines_for_lift`] and
  /// [`Editor::text_lines_for_eraser`]. Those of another text or place than the block has now are not used.
  pub fn set_text_lines(&mut self, block: BlockId, lines: TextBlockLines) {
    self.typed.lines.insert(block, (lines, false));
  }

  /// The text blocks whose laid-out lines the lift of the running highlighter stroke needs, to be asked for right before
  /// it. Without them the stroke stays as drawn.
  pub fn text_lines_for_lift(&mut self) -> Result<Vec<TextLinesRequest>, EditorError> {
    let Some(Gesture::Ink(ink)) = &self.gesture else {
      return Ok(Vec::new());
    };
    let wet = ink.wet();
    if wet.style.tool != InkTool::Highlighter {
      return Ok(Vec::new());
    }
    let drawn = wet.points[..wet.committed].iter().map(|p| Point::new(p.x, p.y));
    let Some(bounds) = Rect::bounding(drawn) else {
      return Ok(Vec::new());
    };
    self.text_lines_wanted(grown(bounds, wet.style.width.max(16.0)), false)
  }

  /// The same for an eraser that comes down on `samples` or goes on through them; nothing during another gesture.
  pub fn text_lines_for_eraser(&mut self, samples: &[Sample]) -> Result<Vec<TextLinesRequest>, EditorError> {
    let last = match &self.gesture {
      Some(Gesture::Erase { last, .. }) => Some(*last),
      Some(_) => return Ok(Vec::new()),
      None => None,
    };
    let samples = samples.iter().filter(|s| !s.predicted);
    let path = last.into_iter().chain(samples.map(|s| Point::new(s.x, s.y)));
    let Some(bounds) = Rect::bounding(path) else {
      return Ok(Vec::new());
    };
    self.text_lines_wanted(grown(bounds, self.eraser_radius), true)
  }

  fn text_lines_wanted(&mut self, area: Rect, marked: bool) -> Result<Vec<TextLinesRequest>, EditorError> {
    let mut wanted = Vec::new();
    for b in self.text_places_in(area)? {
      if !b.merges || marked && !b.marked {
        continue;
      }
      let y = self.origin(b.block)?.y;
      let (y0, y1) = (area.origin.y - y, area.bottom() - y);
      let covers = |l: &TextBlockLines| l.band.is_none_or(|(a, b)| a <= y0 && b >= y1);
      if !self.lines_now(b.block)?.is_some_and(covers) {
        wanted.push((b.block, Some((y0 - TEXT_BAND_PAD, y1 + TEXT_BAND_PAD))));
      }
    }
    Ok(wanted)
  }

  /// The text boxes that reach into `area`, from bottom to top.
  fn text_places_in(&mut self, area: Rect) -> Result<Vec<Place>, EditorError> {
    if self.is_read_only() || self.page.is_none() {
      return Ok(Vec::new());
    }
    if self.typed.places.is_none() {
      let cache = self.cache()?;
      let ids: Vec<BlockId> = cache.texts.iter().map(|i| cache.order[*i]).collect();
      let mut all = Vec::with_capacity(ids.len());
      for block in ids {
        let Some(rect) = self.block_rect(block)? else { continue };
        let Some(BlockContent::Text(text)) = self.loaded(block).map(|b| &b.block.content) else {
          continue;
        };
        let merges = mergeable(text);
        let highlighted = |i: &TextItem| {
          let TextItem::Paragraph(p) = i else { return false };
          p.runs.iter().any(|r| r.style.highlight.is_some())
        };
        all.push(Place {
          block,
          rect,
          merges,
          marked: merges && text.items.iter().any(highlighted),
        });
      }
      self.typed.places = Some(Places {
        at: all.iter().enumerate().map(|(i, p)| (p.block, i)).collect(),
        all,
        rows: None,
        near: None,
      });
    }
    Ok(self.typed.places.as_mut().map_or_else(Vec::new, |p| p.near(area)))
  }

  /// What hides some of `r`, a part of `block`: pictures and PDF pages above it. A text box with a picture counts as a
  /// whole ([`geom::hides_ink`]).
  fn covers_of(&mut self, block: BlockId, r: &Rect) -> Result<Vec<Rect>, EditorError> {
    if !self.typed.covers.contains_key(&block) {
      let cache = self.cache()?;
      let at = cache.order.iter().rposition(|b| *b == block);
      let above = cache.hiding.iter().rev().take_while(|i| at.is_some_and(|at| **i > at));
      let above: Vec<BlockId> = above.map(|i| cache.order[*i]).collect();
      let mut covers = Vec::new();
      if let Some(rect) = self.block_rect(block)? {
        for id in above {
          covers.extend(self.block_rect(id)?.filter(|c| hides(c, &rect)));
        }
      }
      self.typed.covers.insert(block, covers);
    }
    let covers = self.typed.covers.get(&block).into_iter().flatten();
    Ok(covers.filter(|c| hides(c, r)).copied().collect())
  }

  /// The lines of a text block, if they are those of the block as it is now.
  fn lines_now(&mut self, block: BlockId) -> Result<Option<&TextBlockLines>, EditorError> {
    if let Some((_, false)) = self.typed.lines.get(&block) {
      let at = self.origin(block)?;
      let is_now = |lines: &TextBlockLines| {
        let there = (at.x - lines.origin.x).abs() < 0.01 && (at.y - lines.origin.y).abs() < 0.01;
        let block = self.loaded(block).filter(|_| there)?;
        let BlockContent::Text(text) = &block.block.content else {
          return None;
        };
        Some(text_layout(&block.block) == Some(lines.layout) && lines.are_in(text))
      };
      let good = self.typed.lines.get(&block).and_then(|(lines, _)| is_now(lines)) == Some(true);
      match self.typed.lines.entry(block) {
        Entry::Occupied(mut e) if good => e.get_mut().1 = true,
        Entry::Occupied(e) => drop(e.remove()),
        Entry::Vacant(_) => {}
      }
    }
    Ok(self.typed.lines.get(&block).map(|(lines, _)| lines))
  }

  /// The asset and page index a PDF page is shown from.
  fn pdf_source(&self, page: PdfPageRef) -> Option<(AssetId, u32)> {
    let doc = self.document(page.document)?;
    Some((doc.asset, doc.page(page.page)?.source_index))
  }

  /// All lines of text that a stroke painting `painted` can be on, of PDF pages and of `boxes`.
  fn lines_near(&mut self, painted: Rect, boxes: &[Place]) -> Result<Vec<Line>, EditorError> {
    let mut out = Vec::new();
    let mut add =
      |block: BlockId, index: usize, at: Point, scale: f32, y: [f32; 3], glyphs: &[[f32; 2]], flags: &[u8]| {
        let [baseline, ascent, descent] = y;
        let mut line = Line {
          block,
          index,
          baseline: at.y + baseline * scale,
          ascent: ascent * scale,
          descent: descent * scale,
          glyphs: Vec::new(),
          flags: Vec::new(),
        };
        let h = line.ascent + line.descent;
        if line.bottom() + h >= painted.origin.y && line.top() - h <= painted.bottom() {
          let glyphs = glyphs.iter().map(|[a, b]| [at.x + a * scale, at.x + b * scale]);
          line.glyphs = glyphs.collect();
          line.flags = flags.to_vec();
          out.push(line);
        }
      };
    for b in boxes.iter().filter(|b| b.merges) {
      let at = self.origin(b.block)?;
      let near = |l: &TextBoxLine| {
        let h = l.height();
        at.y + l.bottom() + h >= painted.origin.y && at.y + l.top() - h <= painted.bottom()
      };
      let box_lines: Vec<(usize, TextBoxLine)> = (self.lines_now(b.block)?.iter())
        .flat_map(|l| l.lines.iter().enumerate())
        .filter(|(_, l)| near(l))
        .map(|(i, l)| (i, l.clone()))
        .collect();
      let para_chars = |item: usize| -> Vec<char> {
        match self.loaded(b.block).map(|b| &b.block.content) {
          Some(BlockContent::Text(t)) => match t.items.get(item) {
            Some(TextItem::Paragraph(p)) => p.runs.iter().flat_map(|r| r.text.chars()).collect(),
            _ => Vec::new(),
          },
          _ => Vec::new(),
        }
      };
      let mut cached_item: Option<(usize, Vec<char>)> = None;
      for (i, l) in &box_lines {
        let text = match &cached_item {
          Some((item, chars)) if *item == l.item => chars,
          _ => {
            cached_item = Some((l.item, para_chars(l.item)));
            &cached_item.as_ref().expect("set above").1
          }
        };
        let flags = typed_glyph_flags(l, text);
        add(
          b.block,
          *i,
          at,
          1.0,
          [l.baseline, l.ascent, l.descent],
          &l.glyphs,
          &flags,
        );
      }
    }
    if self.lines.pages.is_empty() {
      return Ok(out);
    }
    let cache = self.cache()?;
    let solid: Vec<BlockId> = cache.solid.iter().map(|i| cache.order[*i]).collect();
    for block in solid {
      let Some(BlockContent::PdfPage(p)) = self.loaded(block).map(|b| &b.block.content) else {
        continue;
      };
      let page = p.page;
      let Some(rect) = self.block_rect(block)?.filter(|r| geom::overlap(r, &painted)) else {
        continue;
      };
      let Some((lines, _)) = self.pdf_source(page).and_then(|key| self.lines.pages.get(&key)) else {
        continue;
      };
      // the canvas shows a page scaled by its width
      let scale = rect.size.width / lines.size.width;
      if !(scale.is_finite() && scale > 0.0) {
        continue;
      }
      for (i, l) in lines.lines.iter().enumerate() {
        add(
          block,
          i,
          rect.origin,
          scale,
          [l.baseline, l.ascent, l.descent],
          &l.glyphs,
          &l.flags,
        );
      }
    }
    Ok(out)
  }

  /// What becomes of a finished highlighter stroke: judged by the ink as drawn, also when it was held and is a straight
  /// line by now.
  pub(super) fn snap(&mut self, stroke: &Finished) -> Result<Snapped, EditorError> {
    let drawn = &stroke.drawn;
    let (Some(page), Some(painted), Some(first)) = (self.page, geom::painted(drawn), drawn.points.first()) else {
      return Ok(Snapped::Ink);
    };
    let boxes = self.text_places_in(painted)?;
    // where the text of a table or beside a picture is, nobody knows here
    let on = |r: &Rect| stroke.path.iter().any(|[x, y]| geom::contains(r, Point::new(*x, *y)));
    if boxes.iter().any(|b| !b.merges && on(&b.rect)) {
      return Ok(Snapped::Ink);
    }
    let lines = self.lines_near(painted, &boxes)?;
    if lines.is_empty() {
      return Ok(Snapped::Ink);
    }
    let mut widths: Vec<f32> = (0..drawn.points.len()).map(|i| drawn.points.factor_at(i)).collect();
    let mid = widths.len() / 2;
    let width = match widths.is_empty() {
      true => drawn.width,
      false => drawn.width * *widths.select_nth_unstable_by(mid, f32::total_cmp).1,
    };

    let typed = boxes.iter().rev().map(|b| b.block);
    let pdf = self.pdf_page_at(Point::new(first.x, first.y))?.map(|(block, _)| block);
    for block in typed.chain(pdf) {
      let Some(found) = matched(&stroke.path, &stroke.times, width, &lines, block) else {
        continue;
      };
      let is_pdf = Some(block) == pdf;
      // the highlight of a text is as high as its line: thin ink would become thick
      if found.underline && !is_pdf {
        continue;
      }
      let found_at: Vec<Rect> = found.lines.iter().map(|(l, a, b)| l.rect(*a, *b)).collect();
      let covers: Vec<Vec<Rect>> = found_at
        .iter()
        .map(|r| self.covers_of(block, r))
        .collect::<Result<_, _>>()?;
      let whole = |(r, covers): (&Rect, &Vec<Rect>)| {
        let end = Point::new(r.right(), r.bottom());
        covers
          .iter()
          .any(|c| geom::contains(c, r.origin) && geom::contains(c, end))
      };
      if found_at.iter().zip(&covers).all(whole) {
        continue;
      }
      if covers.iter().any(|c| !c.is_empty()) {
        return Ok(Snapped::Ink);
      }
      if is_pdf {
        let ids = std::iter::once(drawn.id).chain(std::iter::repeat_with(StrokeId::new));
        let rects = found.rects(width).into_iter().zip(ids);
        return Ok(Snapped::Strokes(rects.map(|(r, id)| filling(r, drawn, id)).collect()));
      }
      let color = Some(highlighter_text_color(drawn.color));
      let mut on: BTreeMap<usize, Vec<(u32, u32)>> = BTreeMap::new();
      for (l, a, b) in &found.lines {
        let l = self.lines_now(block)?.and_then(|t| t.lines.get(l.index));
        let Some((l, chars)) = l.and_then(|l| Some((l, l.chars.get(*a..=*b)?))) else {
          continue;
        };
        on.entry(l.item).or_default().extend(chars);
      }
      let marks = self.marks_on(block, page, on, color, |_, chars, text| joined(chars, text))?;
      return Ok(marks.map_or(Snapped::Nothing, Snapped::Text));
    }
    Ok(Snapped::Ink)
  }

  /// `color` on the characters that `ranges` makes of those `on` each paragraph of `block`.
  fn marks_on(
    &mut self,
    block: BlockId,
    page: PageId,
    on: BTreeMap<usize, Vec<(u32, u32)>>,
    color: Option<Color>,
    mut ranges: impl FnMut(usize, Vec<(u32, u32)>, &[char]) -> Vec<Range<usize>>,
  ) -> Result<Option<Marks>, EditorError> {
    if on.is_empty() {
      return Ok(None);
    }
    let names = self.text_names(block)?;
    let content = self.loaded(block).map(|b| &b.block.content);
    let (Some(names), Some(BlockContent::Text(text))) = (names, content) else {
      return Ok(None);
    };
    let on = on.into_iter().filter_map(|(item, chars)| {
      let TextItem::Paragraph(p) = text.items.get(item)? else {
        return None;
      };
      let text: Vec<char> = p.runs.iter().flat_map(|r| r.text.chars()).collect();
      Some((item, ranges(item, chars, &text)))
    });
    let marks = Marks::new((block, page), text, &names, on, color);
    self.typed.names = Some((block, names));
    Ok(marks)
  }

  /// The names of the characters of `block`: those that its marks were made with, if they still are the same.
  pub(super) fn text_names(&mut self, block: BlockId) -> Result<Option<TextNames>, EditorError> {
    let last = self.typed.names.take();
    let Some(store) = self.store_mut() else { return Ok(None) };
    match last {
      Some((b, names)) if b == block && store.same_text_names(block, &names) => Ok(Some(names)),
      _ => Ok(store.text_names(block)?),
    }
  }

  /// The highlights of typed text that the eraser takes away along `path`: those of the words it touches, as far as they
  /// can be seen.
  pub(super) fn marks_touched(&mut self, path: &[Point]) -> Result<Vec<Marks>, EditorError> {
    let (Some(page), Some(bounds)) = (self.page, Rect::bounding(path.iter().copied())) else {
      return Ok(Vec::new());
    };
    let r = self.eraser_radius;
    let area = grown(bounds, r);
    let mut out = Vec::new();
    for b in self.text_places_in(area)? {
      if !b.marked {
        continue;
      }
      let at = self.origin(b.block)?;
      let near = |l: &&TextBoxLine| at.y + l.bottom() >= area.origin.y && at.y + l.top() <= area.bottom();
      let lines = self.lines_now(b.block)?.map_or(&[][..], |l| &l.lines);
      let near: Vec<TextBoxLine> = lines.iter().filter(near).cloned().collect();
      let mut on: BTreeMap<usize, Vec<(u32, u32)>> = BTreeMap::new();
      for l in near {
        let (top, bottom) = (at.y + l.top(), at.y + l.bottom());
        let reached: Vec<(f32, f32)> = path
          .windows(2)
          .filter_map(|s| reach(s[0], s[1], r, top, bottom))
          .map(|(x0, x1)| (x0 - at.x, x1 - at.x))
          .collect();
        if reached.is_empty() {
          continue;
        }
        let covers = self.covers_of(b.block, &line_rect(&l, at))?;
        let on = on.entry(l.item).or_default();
        for (x, chars, space) in glyphs_and_gaps(&l) {
          // a gap only if it touches none of the letters beside it
          let touched = |(x0, x1): &(f32, f32)| match space {
            false => x[1] >= *x0 && x[0] <= *x1,
            true => x[0] <= *x0 && x[1] >= *x1,
          };
          if reached.iter().any(touched) && !is_hidden(&covers, &l, at, x) {
            on.push(chars);
          }
        }
      }
      on.retain(|_, chars| !chars.is_empty());
      if on.is_empty() {
        continue;
      }
      let hidden = self.hidden_chars(b.block, at, &on)?;
      let visible = |item: usize, chars: Vec<(u32, u32)>, text: &[char]| {
        let hidden = hidden.get(&item).map_or(&[][..], |h| h);
        without(words(chars, text), hidden)
      };
      out.extend(self.marks_on(b.block, page, on, None, visible)?);
    }
    Ok(out)
  }

  /// Which characters of the paragraphs `on` are below something, in order. With something on the block those count too
  /// that are not in the lines at hand.
  fn hidden_chars(
    &mut self,
    block: BlockId,
    at: Point,
    on: &BTreeMap<usize, Vec<(u32, u32)>>,
  ) -> Result<BTreeMap<usize, Vec<(u32, u32)>>, EditorError> {
    let mut out: BTreeMap<usize, Vec<(u32, u32)>> = BTreeMap::new();
    let Some(rect) = self.block_rect(block)? else {
      return Ok(out);
    };
    if self.covers_of(block, &rect)?.is_empty() {
      return Ok(out);
    }
    let Some(all) = self.lines_now(block)? else {
      return Ok(out);
    };
    if let (Some(_), Some(first), Some(last)) = (all.band, all.lines.first(), all.lines.last()) {
      let start = first.chars.iter().map(|c| c.0).min().unwrap_or(0);
      let end = last.chars.iter().map(|c| c.1).max().unwrap_or(0);
      out.entry(first.item).or_default().push((0, start));
      out.entry(last.item).or_default().push((end, u32::MAX));
    }
    let lines: Vec<TextBoxLine> = all.lines.iter().filter(|l| on.contains_key(&l.item)).cloned().collect();
    for l in lines {
      let covers = self.covers_of(block, &line_rect(&l, at))?;
      let hidden = glyphs_and_gaps(&l).filter(|(x, ..)| is_hidden(&covers, &l, at, *x));
      out.entry(l.item).or_default().extend(hidden.map(|(_, chars, _)| chars));
    }
    out.values_mut().for_each(|chars| chars.sort_unstable());
    Ok(out)
  }
}

/// Per-glyph word/break flags for a laid-out line of a text box, from its paragraph's characters.
fn typed_glyph_flags(l: &TextBoxLine, text: &[char]) -> Vec<u8> {
  let mut out = Vec::with_capacity(l.glyphs.len());
  let space_gap = 0.15 * l.height();
  for i in 0..l.glyphs.len() {
    let (a, b) = l.chars.get(i).copied().unwrap_or((0, 0));
    let mut f = glyph_flags(text.get(a as usize..b as usize).unwrap_or_default().iter().copied());
    if i > 0 {
      let (pa, pb) = l.chars.get(i - 1).copied().unwrap_or((0, 0));
      let has_ws = (pb < a
        && text
          .get(pb as usize..a as usize)
          .is_some_and(|s| s.iter().any(|c| c.is_whitespace())))
        || (b < pa
          && text
            .get(b as usize..pa as usize)
            .is_some_and(|s| s.iter().any(|c| c.is_whitespace())))
        || l.glyphs[i][0] - l.glyphs[i - 1][1] > space_gap;
      if has_ws {
        f |= GLYPH_BREAK;
      }
    }
    out.push(f);
  }
  join_words(&mut out);
  out
}

/// The letters of a line and the spaces between two of them: from where to where, which characters, and whether it is
/// spaces.
fn glyphs_and_gaps(l: &TextBoxLine) -> impl Iterator<Item = ([f32; 2], (u32, u32), bool)> {
  let glyphs = l.glyphs.iter().zip(&l.chars).map(|(x, chars)| (*x, *chars, false));
  let gaps = l.glyphs.windows(2).zip(l.chars.windows(2)).map(|(x, chars)| {
    let spaces = (chars[0].1, chars[1].0);
    ([x[0][1], x[1][0]], spaces, true)
  });
  glyphs.chain(gaps.filter(|(_, (a, b), _)| a < b))
}

fn line_rect(l: &TextBoxLine, at: Point) -> Rect {
  let (x0, x1) = l.span().unwrap_or_default();
  Rect::new(at.x + x0, at.y + l.top(), x1 - x0, l.height())
}

/// Whether one of `covers` hides some of `l` from `x[0]` to `x[1]`.
fn is_hidden(covers: &[Rect], l: &TextBoxLine, at: Point, x: [f32; 2]) -> bool {
  let r = Rect::new(at.x + x[0], at.y + l.top(), x[1] - x[0], l.height());
  covers.iter().any(|c| hides(c, &r))
}

/// `ranges` without the characters `cut`, which are in order.
fn without(ranges: Vec<Range<usize>>, cut: &[(u32, u32)]) -> Vec<Range<usize>> {
  let mut out = Vec::with_capacity(ranges.len());
  for r in ranges {
    let mut from = r.start;
    for (a, b) in cut.iter().map(|(a, b)| (*a as usize, *b as usize)) {
      if b > from && a < r.end {
        out.push(from..a.max(from));
        from = b;
      }
    }
    out.push(from..r.end.max(from));
  }
  out.retain(|r| !r.is_empty());
  out
}

/// `chars` as few ranges, with the spaces between them: in text of both directions what is side by side can be apart.
fn joined(mut chars: Vec<(u32, u32)>, text: &[char]) -> Vec<Range<usize>> {
  chars.sort_unstable();
  let mut out: Vec<Range<usize>> = Vec::new();
  for (a, b) in chars {
    let (a, b) = (a as usize, b as usize);
    match out.last_mut() {
      Some(last) if a <= last.end || is_space(text, last.end..a) => last.end = last.end.max(b),
      _ => out.push(a..b),
    }
  }
  out
}

/// The words that `chars` are in, with the spaces around them, so that none is left marked beside an unmarked word.
fn words(chars: Vec<(u32, u32)>, text: &[char]) -> Vec<Range<usize>> {
  let mut out: Vec<Range<usize>> = Vec::new();
  for r in joined(chars, text) {
    if is_space(text, r.clone()) {
      out.push(r);
      continue;
    }
    let (Some(before), Some(behind)) = (text.get(..r.start), text.get(r.end..)) else {
      continue;
    };
    let is_letter = |c: &&char| !c.is_whitespace();
    let start = before
      .iter()
      .rev()
      .skip_while(is_letter)
      .skip_while(|c| c.is_whitespace())
      .count();
    let end = r.end + behind.len()
      - behind
        .iter()
        .skip_while(is_letter)
        .skip_while(|c| c.is_whitespace())
        .count();
    match out.last_mut() {
      Some(last) if start <= last.end => last.end = last.end.max(end),
      _ => out.push(start..end),
    }
  }
  out
}

fn is_space(text: &[char], range: Range<usize>) -> bool {
  text.get(range).is_some_and(|c| c.iter().all(|c| c.is_whitespace()))
}

fn grown(r: Rect, by: f32) -> Rect {
  Rect::new(
    r.origin.x - by,
    r.origin.y - by,
    r.size.width + 2.0 * by,
    r.size.height + 2.0 * by,
  )
}

/// Whether `cover` hides some of `r`, not only touches it.
fn hides(cover: &Rect, r: &Rect) -> bool {
  let w = cover.right().min(r.right()) - cover.origin.x.max(r.origin.x);
  let h = cover.bottom().min(r.bottom()) - cover.origin.y.max(r.origin.y);
  w > 0.0 && h > 0.0
}

/// How far to the left and right an eraser of radius `r` reaches between the heights `top` and `bottom` on its way from
/// `a` to `b`.
fn reach(a: Point, b: Point, r: f32, top: f32, bottom: f32) -> Option<(f32, f32)> {
  if a.y.max(b.y) + r < top || a.y.min(b.y) - r > bottom {
    return None;
  }
  let steps = (b.x - a.x).hypot(b.y - a.y).ceil().clamp(1.0, 1000.0);
  let mut out: Option<(f32, f32)> = None;
  for i in 0..=steps as usize {
    let t = i as f32 / steps;
    let (x, y) = (a.x + t * (b.x - a.x), a.y + t * (b.y - a.y));
    let off = (top - y).max(y - bottom).max(0.0);
    if off <= r {
      let half = (r * r - off * off).sqrt();
      let (x0, x1) = out.unwrap_or((x, x));
      out = Some((x0.min(x - half), x1.max(x + half)));
    }
  }
  out
}

/// A flat-ended stroke like `drawn` that fills `r` exactly from its left edge to its right edge over its full height.
fn filling(r: Rect, drawn: &Stroke, id: StrokeId) -> Stroke {
  let cy = r.origin.y + 0.5 * r.size.height;
  Stroke {
    id,
    tool: drawn.tool,
    color: drawn.color,
    width: r.size.height,
    fit_to_curve: false,
    flat_ends: true,
    points: vec![InkPoint::new(r.origin.x, cy), InkPoint::new(r.right(), cy)].into(),
  }
}
