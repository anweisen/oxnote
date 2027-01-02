//! Turns a page into draw lists, GPU-free: resolved block positions, ink segments, rectangles, laid-out text and
//! image quads, in drawing order. Everything is in page points.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use glyphon::cosmic_text::{Align, LayoutGlyph};
use glyphon::{Affinity, Attrs, Buffer, Family, Metrics, Shaping, Style, Weight, Wrap};
use oxnote_core::{
  Alignment, Anchor, AssetId, Block, BlockContent, BlockId, Color, ContentHash, FileContent, ImageContent, InkTool,
  ListKind, Page, PageBackground, PageContext, PageId, Paragraph, Point, Rect, Size, StrokeId, Table, Tag,
  TextBlockLines, TextBoxLine, TextHit, TextItem, text_layout,
};
use oxnote_ink::index::{FastMap, FastSet};

use crate::HeaderDateFormat;
use crate::blocks::PlacedBlock;
use crate::detail::{self, DETAIL_TOLERANCE_PT, LEVELS};
use crate::fonts::{Fonts, InstalledFont, is_math_font};
use crate::header;
use crate::ink_tiles::{InkLayer, InkTiles, TileStroke, stroke_print};
use crate::layout::{Layout, Sources};
use crate::parts::{Counts, Edges, Laid, Part, PartKind, Pool, no_text};
use crate::pdf::PdfSlot;
use crate::places::InkAt;
use crate::print::{Prints, print};
use crate::shape::{self, Shape, rgba};

pub const DEFAULT_FONT_SIZE: f32 = 11.0;
pub const LINE_HEIGHT: f32 = 1.2;
pub const PARAGRAPH_GAP: f32 = 2.0;
pub const INDENT: f32 = 18.0;
pub const MARKER_WIDTH: f32 = 18.0;
pub const TAG_WIDTH: f32 = 15.0;
pub const CELL_PADDING: f32 = 4.0;
pub const BORDER_WIDTH: f32 = 0.75;
/// Column width of a table without stored widths in a block without a wrap width.
pub const DEFAULT_COLUMN: f32 = 120.0;
pub const FILE_BOX_HEIGHT: f32 = 26.0;
/// Size of a PDF page whose size is unknown (US Letter).
pub const DEFAULT_PDF_PAGE: Size = Size {
  width: 612.0,
  height: 792.0,
};
/// Size of a missing image without a stored size.
pub const PLACEHOLDER_IMAGE: Size = Size {
  width: 96.0,
  height: 72.0,
};
/// Points per image pixel when an image has no display size (96 dpi).
pub const PT_PER_IMAGE_PX: f32 = 0.75;
/// Font size of sub- and superscript runs relative to their stored size.
pub const SCRIPT_SCALE: f32 = 0.65;
/// Baseline shift of superscripts (up) and subscripts (down) in units of the run's stored size.
pub const SUPERSCRIPT_RISE: f32 = 0.35;
pub const SUBSCRIPT_DROP: f32 = 0.15;

const TEXT_COLOR: Color = Color::rgb(0, 0, 0);
const LINK_COLOR: Color = Color::rgb(5, 99, 193);
const FRAME: Color = Color::rgb(170, 170, 170);
const PLACEHOLDER_FILL: Color = Color::rgb(236, 236, 236);
const PLACEHOLDER_MARK: Color = Color::rgb(190, 190, 190);
const FILE_FILL: Color = Color::rgb(245, 245, 245);
const TAG_COLOR: Color = Color::rgb(230, 140, 20);
const CHECK_COLOR: Color = Color::rgb(40, 120, 60);

/// An image to draw: decoded with the page (`texture`), or loaded on demand by content hash.
#[derive(Clone, Copy, Debug)]
pub struct ImageInfo {
  /// Index in the decoded images of the page; `None` when the host decodes it on demand.
  pub texture: Option<usize>,
  pub asset: AssetId,
  pub hash: ContentHash,
  /// Largest side worth decoding it at.
  pub max_side: u32,
  /// Pixel size of the source, if known.
  pub size_px: Option<(u32, u32)>,
  /// No size is stored and the bytes are not here yet to read it from: laid out at the placeholder size.
  pub pending_size: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Cmd {
  /// Ink: instances of `Scene::shapes[level]`, one range per level.
  Shapes([Range<u32>; LEVELS]),
  /// Other shapes: instances of `Scene::flat`, the same at every level.
  Flat(Range<u32>),
  /// Ink layer `Scene::ink.layers[i]` of a tiled page: full detail from its tiles, coarse levels from
  /// `Scene::shapes`.
  InkTiles(usize),
  Image(usize),
  Text(Range<usize>),
  /// Rendered tiles of `Scene::pdf[i]`, drawn over its preview or placeholder.
  Pdf(usize),
  /// The highlighter ink over `Scene::boxes[i]`, whose shapes come right before.
  Box(usize),
}

pub struct TextBox {
  pub buffer: Buffer,
  /// Fingerprint of what the buffer was shaped from.
  pub print: u64,
  pub origin: Point,
  pub size: Size,
}

impl TextBox {
  pub fn rect(&self) -> Rect {
    Rect {
      origin: self.origin,
      size: self.size,
    }
  }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ImageQuad {
  pub rect: Rect,
  /// See [`ImageInfo::texture`].
  pub texture: Option<usize>,
  pub asset: AssetId,
  pub hash: ContentHash,
  pub max_side: u32,
  /// See [`ImageInfo::size_px`].
  pub size_px: Option<(u32, u32)>,
  /// Laid out at the placeholder size: its pixel size is not known until its bytes arrive.
  pub pending_size: bool,
  /// Shapes drawn in place of an image loaded on demand while it is missing or after it failed.
  pub placeholder: Option<ImagePlaceholder>,
  /// Instances of `Scene::highlighter` from blocks below the image.
  pub highlighter_below: u32,
}

/// A solid box in place of a picture.
#[derive(Clone, Debug, PartialEq)]
pub struct PlaceholderBox {
  pub rect: Rect,
  /// The image loaded on demand that it stands for; drawn only while that is missing.
  pub image: Option<usize>,
  /// Instances of `Scene::highlighter` from blocks below the box.
  pub highlighter_below: u32,
}

/// A placeholder box drawn after an on-demand image.
#[derive(Clone, Debug, PartialEq)]
pub struct ImagePlaceholder {
  /// In `Scene::flat`.
  pub range: Range<u32>,
  /// The box with its frame and cross (failed); without the cross while loading.
  pub failed: Vec<Shape>,
  pub loading: Vec<Shape>,
}

#[derive(Default)]
pub struct Scene {
  pub straight: bool,
  pub motion_tolerance: Option<f32>,
  /// The page this was built from.
  pub page: Option<PageId>,
  /// The header and the blocks in drawing order, with what each has in the lists below.
  pub parts: Vec<Part>,
  /// Blocks below their place until the page asked for is there: ink around it is drawn at once.
  pub low: HashSet<BlockId>,
  /// Ink per level of detail ([`crate::detail`]): level 0 is full detail; coarser levels hold the same strokes in the
  /// same order, simplified. It carries its stroke links ([`crate::owners::link_strokes`]).
  /// On a tiled page level 0 holds no ink (it is in `ink`). Taken by the renderer once the page is shown.
  pub shapes: [Vec<Shape>; LEVELS],
  /// All shapes that are not ink; stays, a changed block replaces its own.
  pub flat: Vec<Shape>,
  /// Shapes of `flat` that no part uses any more.
  pub flat_waste: usize,
  /// Full-detail ink of a page with more than the tile threshold of segments; empty otherwise.
  pub ink: InkTiles,
  /// Strokes erased or lifted since the upload: tiles uploaded later leave them out.
  pub hidden_strokes: FastSet<(BlockId, StrokeId)>,
  /// Those erased, and where they come back to when that is undone.
  pub erased: FastMap<(BlockId, StrokeId), StrokeShapes>,
  /// Highlighter ink, drawn first into its own layer.
  pub highlighter: Vec<Shape>,
  pub highlighter_runs: Vec<Run>,
  pub texts: Vec<TextBox>,
  pub images: Vec<ImageQuad>,
  /// The pictures of the page as prepared, for blocks laid out again, and those whose bytes were not there.
  pub image_infos: HashMap<AssetId, ImageInfo>,
  pub images_missing: HashSet<AssetId>,
  pub boxes: Vec<PlaceholderBox>,
  pub cmds: Vec<Cmd>,
  pub bounds: Option<Rect>,
  /// The same as the edges it comes from.
  pub edges: Edges,
  /// Resolved page rectangle of every top-level block.
  pub blocks: HashMap<BlockId, Rect>,
  /// Origin of every top-level ink block, for strokes added later in block coordinates.
  pub ink_origins: HashMap<BlockId, Point>,
  /// Instances of every stroke of a top-level ink block, so it can be hidden without a rebuild.
  pub strokes: FastMap<(BlockId, StrokeId), StrokeShapes>,
  /// PDF page blocks whose document is known, rendered from tiles the host supplies.
  pub pdf: Vec<PdfSlot>,
  /// PDF assets with a page here whose preview is not drawn (left out for the tiles, or its bytes missing).
  pub pdf_without_preview: HashSet<AssetId>,
  /// Page colour and rule lines, drawn below everything.
  pub background: Option<PageBackground>,
  /// Per level, one entry per `cmds` entry: the range of an ink command cut into runs of [`RUN_SHAPES`] with their
  /// bounds, so a frame draws only the runs in view; that of a `Cmd::Flat` at level 0; empty for other commands.
  pub runs: [Vec<Vec<Run>>; LEVELS],
  pub prints: Prints,
}

/// A range of consecutive shapes.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
  pub range: Range<u32>,
  /// The union of their bounds.
  pub bounds: Rect,
  /// The largest [`Shape::off_chord`] of them.
  pub off_chord: f32,
}

/// Consecutive shapes per culling run: small enough that a view of part of a huge page skips most of its ink, large
/// enough that a whole-page view stays a few thousand draw calls.
pub const RUN_SHAPES: u32 = 256;

/// `range` of `shapes` cut into runs of [`RUN_SHAPES`], each with the union of its shapes' bounds.
pub fn shape_runs(shapes: &[Shape], range: Range<u32>) -> Vec<Run> {
  // shapes without finite bounds draw nothing, but a run of only those must not hide anything else
  const EVERYWHERE: Rect = Rect {
    origin: Point { x: -1e30, y: -1e30 },
    size: Size {
      width: 2e30,
      height: 2e30,
    },
  };
  (range.start..range.end)
    .step_by(RUN_SHAPES as usize)
    .map(|start| {
      let end = (start + RUN_SHAPES).min(range.end);
      let shapes = &shapes[start as usize..end as usize];
      let bounds = shapes.iter().fold(None, |acc, s| union(acc, s.bounds()));
      Run {
        range: start..end,
        bounds: bounds.unwrap_or(EVERYWHERE),
        off_chord: shape::off_chord(shapes),
      }
    })
    .collect()
}

/// Instance ranges of the runs that intersect `visible`, in order, adjacent ones merged into one draw.
pub fn visible_runs(runs: &[Run], visible: Rect) -> Vec<Range<u32>> {
  let mut out: Vec<Range<u32>> = Vec::new();
  for Run { range, .. } in runs.iter().filter(|r| crate::render::intersects(r.bounds, visible)) {
    match out.last_mut() {
      Some(last) if last.end == range.start => last.end = range.end,
      _ => out.push(range.clone()),
    }
  }
  out
}

/// Where a stroke's instances are: in `Scene::highlighter` (`ranges[0]`; highlighters have no coarse levels, their
/// other ranges are empty) or in `Scene::shapes`, one range per level; full detail in tile `tile` if it has one.
#[derive(Clone, Debug, PartialEq)]
pub struct StrokeShapes {
  pub highlighter: bool,
  pub ranges: [Range<u32>; LEVELS],
  pub tile: Option<u32>,
  /// What its instances cover on the page.
  pub bounds: Option<Rect>,
  /// Of the stroke they were made from, see [`stroke_print`]; of a [`TileStroke`] if it has a tile.
  pub print: u64,
}

impl StrokeShapes {
  /// Whether `stroke` of a block at `origin` is the one they were made from.
  pub fn is_of(&self, stroke: &oxnote_core::Stroke, origin: Point) -> bool {
    self.print
      == match self.tile {
        Some(_) => TileStroke::new(None, origin, stroke).print(),
        None => stroke_print(stroke, origin, None),
      }
  }
}

/// Expands strokes at every level of detail the way `Scene::build` does, reusing its buffers.
#[derive(Default)]
pub struct StrokeLevels {
  pub straight: bool,
  pub motion_tolerance: Option<f32>,
  curve: shape::CurveLine,
  simple: [Vec<oxnote_core::InkPoint>; LEVELS],
  /// Instances per level from the last [`Self::expand`], each linked as one stroke; highlighters only at level 0 and
  /// unlinked.
  pub out: [Vec<Shape>; LEVELS],
}

impl StrokeLevels {
  /// `stroke` moved by `offset` into `out`: full detail, and with `coarse` the simplified levels.
  pub fn expand(&mut self, stroke: &oxnote_core::Stroke, offset: Point, coarse: bool) {
    let stroke = &shape::for_device(stroke, self.straight);
    let Self { curve, simple, out, .. } = self;
    out.iter_mut().for_each(Vec::clear);
    if stroke.tool == InkTool::Highlighter || !coarse {
      shape::expand_stroke(stroke, offset, &mut out[0]);
      if stroke.tool != InkTool::Highlighter {
        crate::owners::link_strokes(&mut out[0]);
      }
      return;
    }
    let points = shape::expand_stroke_and_polyline(stroke, offset, &mut out[0], curve);
    crate::owners::link_strokes(&mut out[0]);
    if let Some(tolerance) = self.motion_tolerance {
      let level = detail::MOTION_LEVEL;
      detail::motion(&points, stroke.has_variable_width(), tolerance, &mut simple[level]);
      shape::expand_points(stroke, &simple[level], offset, &mut out[level]);
      crate::owners::link_strokes(&mut out[level]);
    }
    // Keep the drawn width within the pixel budget of each coarse level.
    let width = stroke.has_variable_width().then_some(stroke.width);
    for level in 1..detail::MOTION_LEVEL {
      // each level from the one before: the same result bound, over far fewer points
      let [.., finer, coarse] = &mut simple[..=level] else {
        unreachable!()
      };
      if level == 1 {
        detail::coarsen(
          &points,
          &points,
          0.0,
          DETAIL_TOLERANCE_PT[0],
          width,
          stroke.flat_ends,
          coarse,
        );
      } else {
        detail::coarsen(
          &points,
          &finer[..],
          DETAIL_TOLERANCE_PT[level - 2],
          DETAIL_TOLERANCE_PT[level - 1],
          width,
          stroke.flat_ends,
          coarse,
        );
      }
      shape::expand_points(stroke, coarse, offset, &mut out[level]);
      crate::owners::link_strokes(&mut out[level]);
    }
  }
}

/// Bounds of the shapes with finite bounds.
pub(crate) fn shapes_bounds(shapes: &[Shape]) -> Option<Rect> {
  let mut b = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
  for r in shapes.iter().map(Shape::bounds).filter(finite) {
    b = [
      b[0].min(r.origin.x),
      b[1].min(r.origin.y),
      b[2].max(r.right()),
      b[3].max(r.bottom()),
    ];
  }
  (b[0] <= b[2]).then(|| Rect::new(b[0], b[1], b[2] - b[0], b[3] - b[1]))
}

/// Absolute origin of every block: its position, plus the origin of what it is anchored to.
pub fn resolve_origins(page: &Page) -> HashMap<BlockId, Point> {
  let by_id: HashMap<BlockId, &Block> = page.blocks.iter().map(|b| (b.id, b)).collect();
  let mut out = HashMap::new();
  for block in &page.blocks {
    resolve(block, &by_id, page, &mut out, 0);
  }
  out
}

fn resolve(
  block: &Block,
  by_id: &HashMap<BlockId, &Block>,
  page: &Page,
  out: &mut HashMap<BlockId, Point>,
  depth: usize,
) -> Point {
  if let Some(p) = out.get(&block.id) {
    return *p;
  }
  let target = match block.anchor {
    _ if depth > 32 => None,
    None => None,
    Some(Anchor::Block { block: id }) => by_id.get(&id).copied().filter(|b| b.id != block.id),
    Some(Anchor::PdfPage { page: r }) => page
      .blocks
      .iter()
      .find(|b| matches!(&b.content, BlockContent::PdfPage(p) if p.page == r) && b.id != block.id),
  };
  let base = target.map_or(Point::ZERO, |t| resolve(t, by_id, page, out, depth + 1));
  let p = Point::new(base.x + block.position.x, base.y + block.position.y);
  out.insert(block.id, p);
  p
}

// An optional, always resident level. Fall back to the original tile path when it cannot fit.
pub const MOTION_SHAPES: usize = 16 * 1024 * 1024 / size_of::<Shape>();

impl Scene {
  /// The caret before character `offset` of top-level paragraph `item` of text block `block`, as a zero-width line in
  /// page points (x, top, height). At a soft line break it sits at the start of the next line.
  pub fn caret_rect(&self, block: BlockId, item: usize, offset: usize) -> Option<Rect> {
    let at = self.part_of(block)?;
    let paragraphs = &self.parts[at].paragraphs;
    let i = paragraphs.binary_search_by_key(&item, |p| p.0).ok()?;
    let tb = &self.texts[self.before(at).texts + paragraphs[i].1];
    let (line, rest) = line_of(tb, offset);
    let text = tb.buffer.lines.get(line).map_or("", |l| l.text());
    let byte = byte_of(text, rest);
    let mut found: Option<(f32, f32, f32)> = None;
    let mut first_line = None;
    for run in tb.buffer.layout_runs().filter(|r| r.line_i == line) {
      first_line.get_or_insert((run.line_top, run.line_height));
      for (k, g) in run.glyphs.iter().enumerate() {
        if g.start <= byte && byte < g.end || g.start == byte {
          let x = if run.rtl { g.x + g.w } else { g.x };
          return Some(caret(tb, x, run.line_top, run.line_height));
        }
        if g.end == byte && k + 1 == run.glyphs.len() {
          found = Some((g.x + g.w, run.line_top, run.line_height));
        }
      }
    }
    let (x, top, height) = found.unwrap_or_else(|| {
      let (top, height) = first_line.unwrap_or((0.0, tb.buffer.metrics().line_height));
      (0.0, top, height)
    });
    Some(caret(tb, x, top, height))
  }

  /// The top-level paragraph of text block `block` nearest to page point `p`, and the place in it.
  pub fn text_hit(&self, block: BlockId, p: Point) -> Option<TextHit> {
    let at = self.part_of(block)?;
    self.hit_in(at, p)
  }

  pub fn title_hit(&self, p: Point, min_height: f32) -> Option<TextHit> {
    let part = self.parts.first()?;
    let title = (part.counts.texts > 0).then(|| &self.texts[0]);
    let width = title.map_or(0.0, |t| t.size.width);
    let right = header::layout(header::Line { width, baseline: 0.0 }).rule.right();
    let top = title.map_or(header::TITLE_BASELINE - header::TITLE_SIZE, |t| t.origin.y);
    let extra = (min_height - (header::RULE_Y - top)).max(0.0) / 2.0;
    if !(header::LEFT..=right).contains(&p.x)
      || !(top - extra..=header::RULE_Y + extra).contains(&p.y)
      || self
        .blocks
        .values()
        .any(|r| (r.origin.x..=r.right()).contains(&p.x) && (r.origin.y..=r.bottom()).contains(&p.y))
    {
      return None;
    }
    Some(self.hit_in(0, p).unwrap_or(TextHit {
      item: 0,
      offset: 0,
      under: 0,
      inside: false,
    }))
  }

  fn hit_in(&self, at: usize, p: Point) -> Option<TextHit> {
    const BESIDE: f32 = 3.0;
    let first = self.before(at).texts;
    let paragraphs = &self.parts[at].paragraphs;
    let text = |i: usize| &self.texts[first + paragraphs[i].1];
    let bottom = |t: &TextBox| t.origin.y + t.size.height;
    // they stand below each other
    let below = paragraphs.partition_point(|(_, t)| bottom(&self.texts[first + t]) < p.y);
    let i = match below {
      0 => 0,
      n if n == paragraphs.len() => n.checked_sub(1)?,
      n if p.y - bottom(text(n - 1)) <= text(n).origin.y - p.y => n - 1,
      n => n,
    };
    let item = paragraphs.get(i)?.0;
    let tb = text(i);
    let (x, y) = (p.x - tb.origin.x, p.y - tb.origin.y);
    let inside = tb.buffer.layout_runs().any(|r| {
      let ends = |(a, b): (f32, f32), g: &LayoutGlyph| (a.min(g.x), b.max(g.x + g.w));
      let (left, right) = r.glyphs.iter().fold((f32::MAX, f32::MIN), ends);
      (r.line_top..r.line_top + r.line_height).contains(&y) && (left - BESIDE..right + BESIDE).contains(&x)
    });
    let Some(c) = tb.buffer.hit(x, y.clamp(0.0, (tb.size.height - 0.01).max(0.0))) else {
      let chars = tb.buffer.lines.last().map_or(0, |l| l.text().chars().count());
      let offset = chars_before(tb, tb.buffer.lines.len().saturating_sub(1)) + chars;
      return Some(TextHit {
        item,
        offset,
        under: offset,
        inside: false,
      });
    };
    let text = tb.buffer.lines.get(c.line).map_or("", |l| l.text());
    let offset = chars_before(tb, c.line) + text.get(..c.index).unwrap_or(text).chars().count();
    Some(TextHit {
      item,
      offset,
      under: offset - usize::from(c.affinity == Affinity::Before && c.index > 0),
      inside,
    })
  }

  /// What the text from `from` to `to` (paragraph and character offset) of text block `block` covers of the page, a
  /// rectangle for each line, of those that reach into `band` (from, to). The end of a line that the selection goes
  /// over shows a little beside the text, so that an empty one shows, too.
  pub fn text_range(
    &self,
    block: BlockId,
    from: (usize, usize),
    to: (usize, usize),
    (y0, y1): (f32, f32),
  ) -> Option<Vec<Rect>> {
    /// Of the height of the line.
    const LINE_END: f32 = 0.3;
    let at = self.part_of(block)?;
    let paragraphs = &self.parts[at].paragraphs;
    let first = self.before(at).texts;
    let text = |t: &usize| &self.texts[first + t];
    let start = paragraphs.partition_point(|(item, t)| *item < from.0 || text(t).origin.y + text(t).size.height < y0);
    let mut out: Vec<Rect> = Vec::new();
    for (item, t) in &paragraphs[start..] {
      let tb = text(t);
      if *item > to.0 || tb.origin.y > y1 {
        break;
      }
      let a = if *item == from.0 { from.1 } else { 0 };
      let b = if *item == to.0 { to.1 } else { usize::MAX };
      // of the part between two soft breaks: its characters before, and the selected bytes of it
      let (mut line, mut before, mut bytes) = (usize::MAX, 0, (0, 0));
      let mut runs = tb.buffer.layout_runs().peekable();
      while let Some(run) = runs.next() {
        let top = tb.origin.y + run.line_top;
        if top > y1 {
          break;
        }
        if top + run.line_height < y0 {
          continue;
        }
        if run.line_i != line {
          line = run.line_i;
          before = chars_before(tb, line);
          let byte = |at: usize| byte_of(run.text, at.saturating_sub(before));
          bytes = (byte(a), byte(b));
        }
        let row = out.len();
        let mut add = |x: f32, w: f32| match out[row..].last_mut() {
          // on either side: the glyphs of Arabic or Hebrew come from right to left
          Some(last) if (x - last.right()).abs() < 0.1 || (x + w - last.origin.x).abs() < 0.1 => {
            let (from, to) = (last.origin.x.min(x), last.right().max(x + w));
            *last = Rect::new(from, top, to - from, run.line_height);
          }
          _ => out.push(Rect::new(x, top, w, run.line_height)),
        };
        for g in run.glyphs.iter().filter(|g| g.start < bytes.1 && g.end > bytes.0) {
          // text in two directions has gaps in what is selected
          add(tb.origin.x + g.x, g.w);
        }
        let last = runs.peek().is_none_or(|next| next.line_i != line);
        let length = before + run.text.chars().count();
        if last && a <= length && b > length {
          let right = run.glyphs.iter().map(|g| g.x + g.w).fold(0.0, f32::max);
          add(tb.origin.x + right, LINE_END * run.line_height);
        }
      }
    }
    Some(out)
  }

  /// Laid-out lines of text block `block` in its own points, for a highlighter or eraser on it (M18-11), of a long text
  /// only those near `band` (from, to). `None` for a text with more than paragraphs in it, which neither changes.
  pub fn text_lines(&self, block: BlockId, band: Option<(f32, f32)>) -> Option<TextBlockLines> {
    const SHORT: usize = 32;
    let at = self.part_of(block)?;
    let part = &self.parts[at];
    let layout = part.layout?;
    let band = band.filter(|_| part.paragraphs.len() > SHORT);
    let first = self.before(at).texts;
    let text = |(item, t): &(usize, usize)| (*item, &self.texts[first + t]);
    let (y0, y1) = band.map_or((f32::MIN, f32::MAX), |(a, b)| (part.origin.y + a, part.origin.y + b));
    let from = part.paragraphs.partition_point(|p| {
      let (_, t) = text(p);
      t.origin.y + t.size.height < y0
    });
    let mut lines = Vec::new();
    for (item, t) in part.paragraphs[from..]
      .iter()
      .map(text)
      .take_while(|(_, t)| t.origin.y <= y1)
    {
      box_lines(t, item, part.origin, (y0, y1), &mut lines);
    }
    Some(TextBlockLines {
      layout,
      origin: part.origin,
      band,
      lines,
    })
  }
}

/// The characters of a paragraph before part `line` of it: parts end at soft breaks.
fn chars_before(tb: &TextBox, line: usize) -> usize {
  let lines = tb.buffer.lines.iter().take(line);
  lines
    .map(|l| l.text().chars().count() + l.ending().as_str().chars().count().max(1))
    .sum()
}

/// The part of a paragraph that character offset `offset` is in, and the offset there.
fn line_of(tb: &TextBox, mut offset: usize) -> (usize, usize) {
  let last = tb.buffer.lines.len().saturating_sub(1);
  for (i, l) in tb.buffer.lines.iter().enumerate() {
    let chars = l.text().chars().count();
    if offset <= chars || i == last {
      return (i, offset);
    }
    offset = offset.saturating_sub(chars + l.ending().as_str().chars().count().max(1));
  }
  (0, offset)
}

fn byte_of(text: &str, chars: usize) -> usize {
  text.char_indices().nth(chars).map_or(text.len(), |(b, _)| b)
}

/// The lines of paragraph `item`, laid out as `tb`, that reach into `y0..y1`, relative to `origin`.
fn box_lines(tb: &TextBox, item: usize, origin: Point, (y0, y1): (f32, f32), out: &mut Vec<TextBoxLine>) {
  let (ox, oy) = (tb.origin.x - origin.x, tb.origin.y - origin.y);
  // the characters before each part between soft breaks
  let mut before = Vec::with_capacity(tb.buffer.lines.len());
  let mut chars = 0;
  for l in &tb.buffer.lines {
    before.push(chars);
    chars += l.text().chars().count() + l.ending().as_str().chars().count().max(1);
  }
  // one glyph is mostly beside the last one: counted on from there
  let mut seen = (usize::MAX, 0, 0);
  let mut char_at = |line: usize, text: &str, byte: usize| {
    let (_, at, chars) = if seen.0 == line { seen } else { (line, 0, before[line]) };
    let chars = match at <= byte {
      true => chars + text[at..byte].chars().count(),
      false => chars - text[byte..at].chars().count(),
    };
    seen = (line, byte, chars);
    chars as u32
  };
  for run in tb.buffer.layout_runs() {
    let (top, bottom) = (oy + run.line_top, oy + run.line_top + run.line_height);
    if bottom < y0 - origin.y || top > y1 - origin.y {
      continue;
    }
    let shown = |g: &&LayoutGlyph| {
      let text = run.text.get(g.start..g.end).unwrap_or_default();
      g.w > 0.0 && g.w.is_finite() && g.x.is_finite() && !text.trim().is_empty()
    };
    let mut found: Vec<([f32; 2], (u32, u32))> = (run.glyphs.iter().filter(shown))
      .map(|g| {
        let chars = (
          char_at(run.line_i, run.text, g.start),
          char_at(run.line_i, run.text, g.end),
        );
        ([ox + g.x, ox + g.x + g.w], chars)
      })
      .collect();
    if found.is_empty() {
      continue;
    }
    found.sort_by(|a, b| a.0[0].total_cmp(&b.0[0]));
    // as the lines of a PDF: an accent goes with its letter, and none reaches into the next
    found.dedup_by(|(g, c), (last, chars)| {
      let same = g[0] - last[0] < 0.25 * (last[1] - last[0]);
      if same {
        last[1] = last[1].max(g[1]);
        *chars = (chars.0.min(c.0), chars.1.max(c.1));
      } else {
        last[1] = last[1].min(g[0]);
      }
      same
    });
    let (glyphs, chars): (Vec<_>, Vec<_>) = found.into_iter().unzip();
    let baseline = oy + run.line_y;
    out.push(TextBoxLine {
      item,
      baseline,
      ascent: (baseline - top).max(0.1),
      descent: (bottom - baseline).max(0.1),
      glyphs: glyphs.into(),
      chars: chars.into(),
    });
  }
}

fn caret(tb: &TextBox, x: f32, top: f32, height: f32) -> Rect {
  Rect::new(tb.origin.x + x, tb.origin.y + top, 0.0, height)
}

/// Blocks not shown: PDF pages hidden by a replace or delete (`PdfDocument::removed`) and everything anchored to them,
/// directly or through other blocks.
pub fn hidden_blocks(page: &Page, context: &(impl PageContext + ?Sized)) -> HashSet<BlockId> {
  let by_id: HashMap<BlockId, &Block> = page.blocks.iter().map(|b| (b.id, b)).collect();
  let mut memo = HashMap::new();
  page
    .blocks
    .iter()
    .filter(|b| is_hidden(b, &by_id, context, &mut memo, 0))
    .map(|b| b.id)
    .collect()
}

fn is_hidden(
  block: &Block,
  by_id: &HashMap<BlockId, &Block>,
  context: &(impl PageContext + ?Sized),
  memo: &mut HashMap<BlockId, bool>,
  depth: usize,
) -> bool {
  if let Some(&h) = memo.get(&block.id) {
    return h;
  }
  let hidden = match (&block.content, block.anchor) {
    (BlockContent::PdfPage(p), _) if context.is_pdf_page_removed(p.page) => true,
    (_, Some(Anchor::PdfPage { page })) => context.is_pdf_page_removed(page),
    // anchor cycles are cut off like in `resolve_origins`
    (_, Some(Anchor::Block { block: target })) if depth < 64 => by_id
      .get(&target)
      .is_some_and(|t| is_hidden(t, by_id, context, memo, depth + 1)),
    _ => false,
  };
  memo.insert(block.id, hidden);
  hidden
}

fn finite(b: &Rect) -> bool {
  b.origin.x.is_finite() && b.origin.y.is_finite() && b.size.width.is_finite() && b.size.height.is_finite()
}

/// The missing-image box: fill, frame, then the two diagonals last.
fn placeholder_shapes(rect: Rect) -> Vec<Shape> {
  let mut out = vec![Shape::rect(rect, rgba(PLACEHOLDER_FILL))];
  Shape::outline(rect, BORDER_WIDTH, rgba(FRAME), &mut out);
  let (x0, y0, x1, y1) = (rect.origin.x, rect.origin.y, rect.right(), rect.bottom());
  let mark = rgba(PLACEHOLDER_MARK);
  out.push(Shape::segment(Point::new(x0, y0), Point::new(x1, y1), 1.0, mark));
  out.push(Shape::segment(Point::new(x1, y0), Point::new(x0, y1), 1.0, mark));
  out
}

fn union(a: Option<Rect>, b: Rect) -> Option<Rect> {
  if !finite(&b) {
    return a;
  }
  Some(a.map_or(b, |a| a.union(&b)))
}

/// Fingerprint of where the placeholders of pictures are.
pub fn placeholders_print(images: &[ImageQuad]) -> u64 {
  let mut ranges = Vec::new();
  for p in images.iter().map(|i| &i.placeholder) {
    ranges.push(u32::from(p.is_some()));
    ranges.extend(p.iter().flat_map(|p| [p.range.start, p.range.end]));
  }
  print(0, bytemuck::cast_slice(&ranges))
}

/// Characters to shape at once for a block laid out alone: several pages of text, in 6 ms.
const MOST_SHAPED: usize = 20_000;

pub struct Builder<'a> {
  fonts: &'a mut Fonts,
  images: &'a HashMap<AssetId, ImageInfo>,
  context: &'a dyn PageContext,
  pub scene: Scene,
  /// The top-level text block whose paragraphs are being laid out (not inside a table).
  text_block: Option<BlockId>,
  /// Index in `Scene::texts` of the last paragraph's main buffer.
  last_paragraph: Option<usize>,
  /// Full-detail ink goes into `Scene::ink` tiles instead of `Scene::shapes[0]`.
  tiled: bool,
  pub(crate) levels: StrokeLevels,
  /// The part being laid out, and what the parts before it have.
  part: Part,
  start: Counts,
  pub pool: Pool<'a>,
  /// Characters that may still be shaped; `None` once there were too many.
  shapes_left: Option<usize>,
}

/// A builder between two parts, or two strokes of one, without what it borrows.
#[derive(Default)]
pub struct Paused {
  pub scene: Scene,
  pub levels: StrokeLevels,
  tiled: bool,
  part: Part,
  start: Counts,
}

impl Scene {
  /// Lays out `page` at once ([`Layout`]).
  pub fn build(
    page: &Page,
    context: &dyn PageContext,
    fonts: &mut Fonts,
    images: &HashMap<AssetId, ImageInfo>,
    header_date: HeaderDateFormat,
    ink_tile_threshold: usize,
    straight: bool,
  ) -> Scene {
    let mut layout = Layout::new(page, context, header_date, ink_tile_threshold).straight(straight);
    let mut sources = Sources { context, fonts, images };
    layout.go_on(page, &mut sources, None).expect("nothing pauses it")
  }

  /// Lays out a block that holds no ink and is no PDF page alone, using the text of part `old` again. `None` if there
  /// is too much new text for that.
  pub fn lay_out(
    &mut self,
    old: Option<usize>,
    now: &PlacedBlock<'_>,
    context: &dyn PageContext,
    fonts: &mut Fonts,
  ) -> Option<Laid> {
    let texts = old.map_or(0..0, |i| {
      let start = self.before(i).texts;
      start..start + self.parts[i].counts.texts
    });
    let mut b = Builder {
      pool: Pool::new(&mut self.texts[texts]),
      shapes_left: Some(MOST_SHAPED),
      ..Builder::new(fonts, &self.image_infos, context)
    };
    let rect = b.block_part(now.block, now.origin);
    if b.shapes_left.is_none() {
      b.pool.put_back(b.scene.texts);
      return None;
    }
    Some(Laid { scene: b.scene, rect })
  }

  /// Stroke `key` with its instances per level as built; only before the page is shown.
  pub fn stroke_levels(&self, key: &(BlockId, StrokeId)) -> Option<(StrokeShapes, [Vec<Shape>; LEVELS])> {
    let s = self.strokes.get(key)?;
    let levels = std::array::from_fn(|level| {
      let r = s.ranges[level].start as usize..s.ranges[level].end as usize;
      let copy = |shapes: &[Shape]| shapes.get(r.clone()).map(<[Shape]>::to_vec).unwrap_or_default();
      match (s.highlighter, level, s.tile) {
        (true, 0, _) => copy(&self.highlighter),
        (true, ..) => Vec::new(),
        (false, 0, Some(t)) => self.ink.tiles[t as usize]
          .stroke_shapes(&s.ranges[0])
          .unwrap_or_default(),
        _ => copy(&self.shapes[level]),
      }
    });
    Some((s.clone(), levels))
  }

  /// Bytes held by `shapes` and `highlighter`.
  pub fn cpu_shape_bytes(&self) -> usize {
    let n: usize = self.shapes.iter().map(Vec::capacity).sum::<usize>() + self.highlighter.capacity();
    n * std::mem::size_of::<Shape>()
  }
}

impl<'a> Builder<'a> {
  pub fn new(fonts: &'a mut Fonts, images: &'a HashMap<AssetId, ImageInfo>, context: &'a dyn PageContext) -> Self {
    Self {
      fonts,
      images,
      context,
      scene: Scene::default(),
      text_block: None,
      last_paragraph: None,
      tiled: false,
      levels: StrokeLevels::default(),
      part: Part::default(),
      start: Counts::default(),
      pool: Pool::default(),
      shapes_left: Some(usize::MAX),
    }
  }

  pub fn begin_page(&mut self, page: &Page, tiled: bool, motion_tolerance: Option<f32>) {
    self.tiled = tiled;
    self.levels.motion_tolerance = motion_tolerance;
    self.scene.page = Some(page.id);
    self.scene.background = page.background.clone();
  }

  pub fn pause(self) -> Paused {
    Paused {
      scene: self.scene,
      levels: self.levels,
      tiled: self.tiled,
      part: self.part,
      start: self.start,
    }
  }

  pub fn go_on(
    paused: Paused,
    fonts: &'a mut Fonts,
    images: &'a HashMap<AssetId, ImageInfo>,
    context: &'a dyn PageContext,
  ) -> Self {
    Self {
      scene: paused.scene,
      levels: paused.levels,
      tiled: paused.tiled,
      part: paused.part,
      start: paused.start,
      ..Self::new(fonts, images, context)
    }
  }

  /// The paragraphs and tables of `items` as shaped in a box of `width`, for a [`Pool`]; where they are does not count.
  pub fn shape_items(mut self, items: &[TextItem], width: Option<f32>) -> Vec<TextBox> {
    for item in items {
      match item {
        TextItem::Paragraph(p) => {
          let Shaped { buffer, print } = self.paragraph_text(p, width);
          self.scene.texts.push(TextBox {
            buffer,
            print,
            origin: Point::ZERO,
            size: Size::default(),
          });
        }
        TextItem::Table(t) => drop(self.table(t, Point::ZERO, width)),
        _ => {}
      }
    }
    self.scene.texts
  }

  /// The title, a rule under it and the created date with the time (see [`header`]); nothing for a page without a
  /// title.
  pub fn header(&mut self, page: &Page, header_date: HeaderDateFormat) {
    self.title_line(page.title.trim(), page.created_ms, header_date, None);
  }

  pub fn title_line(&mut self, title: &str, created: Option<i64>, header_date: HeaderDateFormat, hint: Option<&str>) {
    if title.is_empty() && hint.is_none() {
      return;
    }
    let (label, color) = if title.is_empty() {
      (hint.unwrap_or_default(), header::DATE_COLOR)
    } else {
      (title, header::TITLE_COLOR)
    };
    let (buffer, size, baseline) = self.header_text(label, header::TITLE_SIZE, header::TITLE_FONT, color);
    self.part.paragraphs.push((0, 0));
    let l = header::layout(header::Line {
      width: size.width,
      baseline,
    });
    self.text(buffer, l.title, size);
    self.shape(Shape::rect(l.rule, rgba(header::RULE_COLOR)));
    let Some(ms) = created else { return };
    let created = header_date(ms);
    let (date, date_size, date_baseline) =
      self.header_text(&created.date, header::DATE_SIZE, header::DATE_FONT, header::DATE_COLOR);
    let (time, time_size, time_baseline) =
      self.header_text(&created.time, header::DATE_SIZE, header::DATE_FONT, header::DATE_COLOR);
    let (date_at, time_at) = header::date_layout(
      header::Line {
        width: date_size.width,
        baseline: date_baseline,
      },
      time_baseline,
    );
    self.text(date, date_at, date_size);
    self.text(time, time_at, time_size);
  }

  /// One line of header text, its size and the distance from its top to its baseline.
  fn header_text(&mut self, text: &str, size: f32, family: &str, color: Color) -> (Shaped, Size, f32) {
    let (buffer, measured) = self.styled(text, size, None, Some(family), color);
    let baseline = buffer.buffer.layout_runs().next().map_or(size, |r| r.line_y);
    (buffer, measured, baseline)
  }

  /// Lays out `block` as a part of its own.
  pub fn block_part(&mut self, block: &Block, origin: Point) -> Rect {
    self.begin_part(block, origin);
    let rect = self.block(block, origin);
    self.end_part();
    rect
  }

  /// What is laid out until [`Self::end_part`] is `block`.
  pub fn begin_part(&mut self, block: &Block, origin: Point) {
    let part = &mut self.part;
    part.block = Some(block.id);
    part.origin = origin;
    part.anchor = Part::anchor_of(block);
    part.layout = text_layout(block);
    part.kind = match &block.content {
      BlockContent::Ink(_) => PartKind::Ink { joined: false },
      BlockContent::PdfPage(_) => PartKind::Fixed,
      _ => PartKind::Loose,
    };
    // the previews left out for the PDF have no info
    let drawn = |p: &oxnote_core::PdfPageContent| p.preview.is_some_and(|a| self.images.contains_key(&a));
    crate::block_images(block, &drawn, &mut part.pictures);
  }

  /// What was laid out since the last call is one part.
  pub fn end_part(&mut self) {
    let (scene, start) = (&mut self.scene, self.start);
    let mut part = std::mem::take(&mut self.part);
    let now = Counts {
      cmds: scene.cmds.len(),
      texts: scene.texts.len(),
      images: scene.images.len(),
      boxes: scene.boxes.len(),
    };
    part.counts = Counts {
      cmds: now.cmds - start.cmds,
      texts: now.texts - start.texts,
      images: now.images - start.images,
      boxes: now.boxes - start.boxes,
    };
    let flat = scene.parts.last().map_or(0, |p| p.flat.end);
    part.flat = flat..scene.flat.len() as u32;
    part.highlighter_end = scene.highlighter.len() as u32;
    part.ink_end = InkAt(std::array::from_fn(|l| scene.shapes[l].len() as u32), None);
    self.start = now;
    scene.parts.push(part);
  }

  /// The last command if ink goes on with it: one of this part, or of the ink block before this one.
  fn ink_cmd(&mut self) -> Option<&mut Cmd> {
    if self.scene.cmds.len() == self.start.cmds {
      let PartKind::Ink { joined } = &mut self.part.kind else {
        return None;
      };
      if !*joined {
        // past ink that added no command, not past an empty text: what is typed there lies in between
        let last = self.scene.parts.iter().rev().find(|p| !p.is_ink() || p.counts.cmds > 0);
        *joined =
          last.is_some_and(Part::is_ink) && matches!(self.scene.cmds.last(), Some(Cmd::Shapes(_) | Cmd::InkTiles(_)));
      }
      if !*joined {
        return None;
      }
    }
    self.scene.cmds.last_mut()
  }

  fn grow(&mut self, r: Rect) {
    self.part.bounds.add(r);
  }

  /// A shape that is not ink.
  fn shape(&mut self, s: Shape) {
    self.grow(s.bounds());
    let at = self.scene.flat.len() as u32;
    self.scene.flat.push(s);
    let own = self.scene.cmds.len() > self.start.cmds;
    match self.scene.cmds.last_mut() {
      Some(Cmd::Flat(r)) if own => r.end = at + 1,
      _ => self.scene.cmds.push(Cmd::Flat(at..at + 1)),
    }
  }

  /// Appends ink to one level, extending the current shapes command (or starting one).
  fn push(&mut self, level: usize, shapes: &[Shape]) {
    if shapes.is_empty() {
      return;
    }
    if !matches!(self.ink_cmd(), Some(Cmd::Shapes(_))) {
      let ranges = std::array::from_fn(|l| {
        let n = self.scene.shapes[l].len() as u32;
        n..n
      });
      self.scene.cmds.push(Cmd::Shapes(ranges));
    }
    self.scene.shapes[level].extend_from_slice(shapes);
    if let Some(Cmd::Shapes(ranges)) = self.scene.cmds.last_mut() {
      ranges[level].end = self.scene.shapes[level].len() as u32;
    }
  }

  /// A shape slot filled in later with [`Self::fill`], to draw something below content laid out after it.
  fn reserve(&mut self) -> usize {
    self.shape(Shape::rect(Rect::new(0.0, 0.0, 0.0, 0.0), [0.0; 4]));
    self.scene.flat.len() - 1
  }

  fn fill(&mut self, slot: usize, s: Shape) {
    self.grow(s.bounds());
    self.scene.flat[slot] = s;
  }

  fn text(&mut self, text: Shaped, origin: Point, size: Size) {
    let tb = TextBox {
      buffer: text.buffer,
      print: text.print,
      origin,
      size,
    };
    self.grow(tb.rect());
    let i = self.scene.texts.len();
    self.scene.texts.push(tb);
    let own = self.scene.cmds.len() > self.start.cmds;
    match self.scene.cmds.last_mut() {
      Some(Cmd::Text(r)) if own && r.end == i => r.end += 1,
      _ => self.scene.cmds.push(Cmd::Text(i..i + 1)),
    }
  }

  /// Appends coarse-level ink to the current `Cmd::InkTiles` layer (or starts one); returns the layer.
  fn ink_layer(&mut self) -> usize {
    if let Some(Cmd::InkTiles(i)) = self.ink_cmd() {
      return *i;
    }
    let i = self.scene.ink.layers.len();
    self.scene.ink.layers.push(InkLayer {
      coarse: std::array::from_fn(|l| {
        let n = self.scene.shapes[l].len() as u32;
        n..n
      }),
      ..Default::default()
    });
    self.scene.cmds.push(Cmd::InkTiles(i));
    i
  }

  /// Strokes at full detail and simplified per coarse level; highlighters only at full detail.
  pub fn ink(&mut self, strokes: &[oxnote_core::Stroke], offset: Point, block: Option<BlockId>) {
    if block.is_none() {
      self.part.kind = PartKind::Fixed;
    }
    let mut lv = std::mem::take(&mut self.levels);
    for stroke in strokes {
      lv.expand(stroke, offset, true);
      let highlighter = stroke.tool == InkTool::Highlighter;
      let mut ranges: [Range<u32>; LEVELS] = Default::default();
      let mut tile = None;
      let bounds = shapes_bounds(&lv.out[0]);
      if let Some(b) = bounds {
        self.grow(b);
      }
      let mut print = None;
      if highlighter {
        let start = self.scene.highlighter.len() as u32;
        self.scene.highlighter.append(&mut lv.out[0]);
        ranges[0] = start..self.scene.highlighter.len() as u32;
      } else if self.tiled {
        let layer = self.ink_layer();
        if self.scene.shapes[detail::MOTION_LEVEL].len() + lv.out[detail::MOTION_LEVEL].len() > MOTION_SHAPES {
          lv.motion_tolerance = None;
          lv.out[detail::MOTION_LEVEL].clear();
        }
        for (level, range) in ranges.iter_mut().enumerate().skip(1) {
          let shapes = &mut self.scene.shapes[level];
          let start = shapes.len() as u32;
          shapes.extend_from_slice(&lv.out[level]);
          *range = start..shapes.len() as u32;
          self.scene.ink.layers[layer].coarse[level].end = range.end;
        }
        if let Some(b) = bounds {
          let key = block.map(|b| (b, stroke.id));
          let mut source = TileStroke::new(key, offset, stroke);
          source.straight = lv.straight;
          let of = *print.insert(source.print());
          let (t, range) = self.scene.ink.add(layer, source, of, &lv.out, ranges[1].clone(), b);
          tile = Some(t);
          ranges[0] = range;
        }
      } else {
        for (level, range) in ranges.iter_mut().enumerate() {
          let start = self.scene.shapes[level].len() as u32;
          self.push(level, &lv.out[level]);
          *range = start..self.scene.shapes[level].len() as u32;
        }
      }
      if let Some(block) = block {
        self.scene.strokes.insert(
          (block, stroke.id),
          StrokeShapes {
            highlighter,
            ranges,
            tile,
            bounds,
            print: print.unwrap_or_else(|| stroke_print(stroke, offset, None)),
          },
        );
      }
    }
    self.levels = lv;
  }

  /// The rect of an ink block whose strokes are laid out.
  pub fn ink_rect(&mut self, bounds: Option<Rect>, block: BlockId, origin: Point) -> Rect {
    self.scene.ink_origins.insert(block, origin);
    let b = bounds.unwrap_or_default();
    Rect::new(
      origin.x + b.origin.x,
      origin.y + b.origin.y,
      b.size.width,
      b.size.height,
    )
  }

  fn block(&mut self, block: &Block, origin: Point) -> Rect {
    match &block.content {
      BlockContent::Text(t) => {
        let width = block.size.map(|s| s.width).filter(|w| *w > 0.0);
        self.text_block = Some(block.id);
        let size = self.items(&t.items, origin, width);
        self.text_block = None;
        Rect { origin, size }
      }
      BlockContent::Image(img) => {
        let size = self.image_size(img, block.size, None);
        let rect = Rect { origin, size };
        self.image(img.asset, rect);
        rect
      }
      BlockContent::Ink(ink) => {
        self.ink(&ink.strokes, origin, Some(block.id));
        self.ink_rect(ink.bounds(), block.id, origin)
      }
      BlockContent::File(f) => self.file(f, origin),
      BlockContent::PdfPage(p) => {
        let resolved = self.context.resolve_pdf_page(p.page);
        let size = p
          .size
          .or(block.size)
          .or_else(|| resolved.and_then(|(doc, _)| doc.page(p.page.page)?.size))
          .unwrap_or(DEFAULT_PDF_PAGE);
        let rect = Rect { origin, size };
        let tiles = resolved.map(|(doc, index)| PdfSlot {
          rect,
          asset: doc.asset,
          index,
          pdf_size: doc.page(p.page.page).and_then(|pg| pg.size).unwrap_or(size),
          highlighter_below: self.scene.highlighter.len() as u32,
        });
        let slot = |b: &mut Self| {
          if let Some(t) = tiles {
            b.scene.pdf.push(t);
            b.scene.cmds.push(Cmd::Pdf(b.scene.pdf.len() - 1));
          }
        };
        match p.preview.and_then(|a| self.images.get(&a)).copied() {
          Some(info) => {
            self.image_quad(rect, info);
            slot(self);
            let mut frame = Vec::new();
            Shape::outline(rect, BORDER_WIDTH, rgba(FRAME), &mut frame);
            frame.into_iter().for_each(|s| self.shape(s));
          }
          None => {
            let label = match resolved {
              Some((doc, index)) => match &doc.title {
                Some(t) => format!("{t}, page {}", index + 1),
                None => format!("PDF page {}", index + 1),
              },
              None => "PDF page (missing)".to_string(),
            };
            self.placeholder(rect, Some(&label));
            slot(self);
            if p.preview.is_some() {
              if let Some((doc, _)) = resolved {
                self.scene.pdf_without_preview.insert(doc.asset);
              }
              // the preview was skipped for the PDF tiles: framed like a preview
              let mut frame = Vec::new();
              Shape::outline(rect, BORDER_WIDTH, rgba(FRAME), &mut frame);
              frame.into_iter().for_each(|s| self.shape(s));
            }
          }
        }
        rect
      }
    }
  }

  fn image_size(&self, img: &ImageContent, block_size: Option<Size>, max_width: Option<f32>) -> Size {
    let intrinsic = img
      .asset
      .and_then(|a| self.images.get(&a)?.size_px)
      .map(|(w, h)| Size::new(w as f32 * PT_PER_IMAGE_PX, h as f32 * PT_PER_IMAGE_PX));
    let mut size = img
      .size
      .or(block_size)
      .filter(|s| s.width > 0.0 && s.height > 0.0)
      .or(intrinsic)
      .unwrap_or(PLACEHOLDER_IMAGE);
    if let Some(max) = max_width.filter(|m| *m > 0.0 && size.width > *m) {
      size = Size::new(max, size.height * max / size.width);
    }
    size
  }

  fn image(&mut self, asset: Option<AssetId>, rect: Rect) {
    match asset.and_then(|a| self.images.get(&a)).copied() {
      Some(info) => self.image_quad(rect, info),
      None => self.placeholder(rect, None),
    }
  }

  /// An image quad; one loaded on demand gets a placeholder after it, shown while the image is missing.
  fn image_quad(&mut self, rect: Rect, info: ImageInfo) {
    self.grow(rect);
    let index = self.scene.images.len();
    self.scene.images.push(ImageQuad {
      rect,
      texture: info.texture,
      asset: info.asset,
      hash: info.hash,
      max_side: info.max_side,
      size_px: info.size_px,
      pending_size: info.pending_size,
      placeholder: None,
      highlighter_below: self.scene.highlighter.len() as u32,
    });
    self.scene.cmds.push(Cmd::Image(index));
    if info.texture.is_none() {
      let start = self.scene.flat.len() as u32;
      let failed = placeholder_shapes(rect);
      failed.iter().for_each(|s| self.shape(*s));
      let mut loading = failed.clone();
      // the cross marks a broken image; a loading one shows the box only
      let n = loading.len();
      loading[n - 2..].fill(bytemuck::Zeroable::zeroed());
      self.scene.images[index].placeholder = Some(ImagePlaceholder {
        range: start..self.scene.flat.len() as u32,
        failed,
        loading,
      });
      self.placeholder_box(rect, Some(index));
    }
  }

  fn placeholder_box(&mut self, rect: Rect, image: Option<usize>) {
    self.scene.boxes.push(PlaceholderBox {
      rect,
      image,
      highlighter_below: self.scene.highlighter.len() as u32,
    });
    self.scene.cmds.push(Cmd::Box(self.scene.boxes.len() - 1));
  }

  /// A grey box with a cross, or with `label` in its corner.
  fn placeholder(&mut self, rect: Rect, label: Option<&str>) {
    placeholder_shapes(rect).into_iter().for_each(|s| self.shape(s));
    let (x0, y0) = (rect.origin.x, rect.origin.y);
    if let Some(label) = label {
      let (buffer, size) = self.plain(label, DEFAULT_FONT_SIZE, Some(rect.size.width - 16.0));
      let o = Point::new(x0 + 8.0, y0 + 8.0);
      self.shape(Shape::rect(
        Rect::new(o.x - 3.0, o.y - 2.0, size.width + 6.0, size.height + 4.0),
        rgba(PLACEHOLDER_FILL),
      ));
      self.text(buffer, o, size);
    }
    self.placeholder_box(rect, None);
  }

  /// An attachment: a box with a document icon and the file name.
  fn file(&mut self, f: &FileContent, origin: Point) -> Rect {
    let name = if f.file_name.is_empty() {
      "attachment"
    } else {
      &f.file_name
    };
    let (buffer, text) = self.plain(name, DEFAULT_FONT_SIZE, None);
    let h = FILE_BOX_HEIGHT.max(text.height + 8.0);
    let rect = Rect::new(origin.x, origin.y, 8.0 + 12.0 + 6.0 + text.width + 8.0, h);
    self.shape(Shape::rect(rect, rgba(FILE_FILL)));
    let mut frame = Vec::new();
    Shape::outline(rect, BORDER_WIDTH, rgba(FRAME), &mut frame);
    // the icon: a page with a folded corner
    let (ix, iy) = (origin.x + 8.0, origin.y + (h - 15.0) * 0.5);
    let line = |a: (f32, f32), b: (f32, f32)| {
      Shape::segment(
        Point::new(ix + a.0, iy + a.1),
        Point::new(ix + b.0, iy + b.1),
        1.0,
        rgba(Color::rgb(90, 90, 90)),
      )
    };
    frame.extend([
      line((0.0, 0.0), (8.0, 0.0)),
      line((8.0, 0.0), (12.0, 4.0)),
      line((12.0, 4.0), (12.0, 15.0)),
      line((12.0, 15.0), (0.0, 15.0)),
      line((0.0, 15.0), (0.0, 0.0)),
      line((8.0, 0.0), (8.0, 4.0)),
      line((8.0, 4.0), (12.0, 4.0)),
    ]);
    frame.into_iter().for_each(|s| self.shape(s));
    self.text(buffer, Point::new(ix + 18.0, origin.y + (h - text.height) * 0.5), text);
    rect
  }

  /// One line or paragraph of plain text in the default style.
  fn plain(&mut self, text: &str, size: f32, width: Option<f32>) -> (Shaped, Size) {
    self.styled(text, size, width, None, TEXT_COLOR)
  }

  /// Like [`Self::plain`], in font `family` if installed and color `color`.
  fn styled(
    &mut self,
    text: &str,
    size: f32,
    width: Option<f32>,
    family: Option<&str>,
    color: Color,
  ) -> (Shaped, Size) {
    let mut key = TextKey::new(1);
    key
      .text(text)
      .number(size)
      .size(width)
      .text(family.unwrap_or_default())
      .color(Some(color));
    let print = key.print();
    if let Some(buffer) = self.shaped_before(print, text.len()) {
      let size = measure(&buffer, size * LINE_HEIGHT);
      return (Shaped { buffer, print }, size);
    }
    let family = self.fonts.installed(family);
    let fs = &mut self.fonts.system;
    let mut buffer = Buffer::new(fs, Metrics::new(size, size * LINE_HEIGHT));
    buffer.set_wrap(Wrap::WordOrGlyph);
    buffer.set_size(width.map(|w| w.max(1.0)), None);
    let mut attrs = Attrs::new().color(text_color(color));
    if let Some(font) = &family {
      attrs = attrs.family(Family::Name(&font.family));
      if let Some(weight) = font.weight {
        attrs = attrs.weight(weight);
      }
    }
    buffer.set_text(text, &attrs, Shaping::Advanced, None);
    buffer.shape_until_scroll(fs, false);
    let size = measure(&buffer, size * LINE_HEIGHT);
    (Shaped { buffer, print }, size)
  }

  /// The buffer the block had for the same text, or an empty one once too much of it is new.
  fn shaped_before(&mut self, print: u64, len: usize) -> Option<Buffer> {
    if let Some(buffer) = self.pool.take(print) {
      return Some(buffer);
    }
    self.shapes_left = self.shapes_left.and_then(|left| left.checked_sub(len));
    self.shapes_left.is_none().then(no_text)
  }

  /// Lays out a flow of text items at `origin`; returns the size used.
  fn items(&mut self, items: &[TextItem], origin: Point, width: Option<f32>) -> Size {
    let mut y = origin.y;
    let mut used_width: f32 = 0.0;
    let mut numbers: HashMap<u8, i32> = HashMap::new();
    for (i, item) in items.iter().enumerate() {
      if i > 0 {
        y += PARAGRAPH_GAP;
      }
      let size = match item {
        TextItem::Paragraph(p) => {
          let marker = marker_text(p, &mut numbers);
          let size = self.paragraph(p, marker.as_deref(), Point::new(origin.x, y), width);
          if let (Some(_), Some(t)) = (self.text_block, self.last_paragraph.take()) {
            self.part.paragraphs.push((i, t - self.start.texts));
          }
          size
        }
        TextItem::Table(t) => {
          numbers.clear();
          let block = self.text_block.take();
          let size = self.table(t, Point::new(origin.x, y), width);
          self.text_block = block;
          size
        }
        TextItem::Image(img) => {
          let size = self.image_size(img, None, width);
          self.image(img.asset, Rect::new(origin.x, y, size.width, size.height));
          size
        }
        TextItem::Ink(ink) => {
          self.ink(&ink.strokes, Point::new(origin.x, y), None);
          let b = ink.bounds().unwrap_or_default();
          Size::new(b.right().max(0.0), b.bottom().max(0.0))
        }
        TextItem::File(f) => self.file(f, Point::new(origin.x, y)).size,
      };
      used_width = used_width.max(size.width);
      y += size.height;
    }
    Size::new(width.unwrap_or(used_width), y - origin.y)
  }

  fn paragraph(&mut self, p: &Paragraph, marker: Option<&str>, origin: Point, width: Option<f32>) -> Size {
    let x_indent = p.level as f32 * INDENT;
    let x_marker = x_indent + p.tags.len() as f32 * TAG_WIDTH;
    let (x_text, text_width) = text_place(p, width);
    let first_size = first_size(p);
    let Shaped { buffer, print } = self.paragraph_text(p, width);
    let mut size = measure(&buffer, first_size * LINE_HEIGHT);
    if let Some(w) = text_width {
      size.width = w;
    }
    let text_origin = Point::new(origin.x + x_text, origin.y);
    let first_baseline = buffer.layout_runs().next().map_or(first_size, |r| r.line_y);

    // highlights below the text, decorations on top
    let mut highlights = Vec::new();
    let mut decorations = Vec::new();
    let mut scripts = Vec::new();
    for run in buffer.layout_runs() {
      let mut i = 0;
      while i < run.glyphs.len() {
        let meta = run.glyphs[i].metadata;
        let mut j = i;
        while j < run.glyphs.len() && run.glyphs[j].metadata == meta {
          j += 1;
        }
        if let Some(hl) = p.runs.get(meta).and_then(|r| r.style.highlight) {
          let x0 = run.glyphs[i..j].iter().map(|g| g.x).fold(f32::MAX, f32::min);
          let x1 = run.glyphs[i..j].iter().map(|g| g.x + g.w).fold(f32::MIN, f32::max);
          highlights.push(Shape::rect(
            Rect::new(
              text_origin.x + x0,
              text_origin.y + run.line_top,
              x1 - x0,
              run.line_height,
            ),
            rgba(hl),
          ));
        }
        if let Some(r) = p.runs.get(meta)
          && script_shift(&r.style, 1.0) != 0.0
        {
          let g = &run.glyphs[i..j];
          let start = g.iter().map(|g| g.start).min().unwrap_or(0);
          let end = g.iter().map(|g| g.end).max().unwrap_or(0);
          let x0 = g.iter().map(|g| g.x).fold(f32::MAX, f32::min);
          let baseline = run.line_y - script_shift(&r.style, run_size(&r.style));
          scripts.push((meta, run.text[start..end].to_string(), Point::new(x0, baseline)));
        }
        i = j;
      }
      for d in run.decorations {
        let glyphs = &run.glyphs[d.glyph_range.clone()];
        if glyphs.is_empty() {
          continue;
        }
        let x0 = glyphs.iter().map(|g| g.x).fold(f32::MAX, f32::min);
        let x1 = glyphs.iter().map(|g| g.x + g.w).fold(f32::MIN, f32::max);
        let first = p.runs.get(glyphs[0].metadata);
        let shift = first.map_or(0.0, |r| script_shift(&r.style, run_size(&r.style)));
        let run_color = text_color(first.map_or(TEXT_COLOR, run_color));
        let color = |c: Option<glyphon::Color>| {
          let c = c.unwrap_or(run_color);
          [
            c.r() as f32 / 255.0,
            c.g() as f32 / 255.0,
            c.b() as f32 / 255.0,
            c.a() as f32 / 255.0,
          ]
        };
        let td = &d.data.text_decoration;
        let mut line = |m: &glyphon::cosmic_text::DecorationMetrics, c: [f32; 4]| {
          let thickness = (m.thickness * d.font_size).max(0.5);
          let y = text_origin.y + run.line_y - shift - m.offset * d.font_size;
          decorations.push(Shape::rect(
            Rect::new(text_origin.x + x0, y - thickness * 0.5, x1 - x0, thickness),
            c,
          ));
        };
        if td.underline != glyphon::cosmic_text::UnderlineStyle::None {
          line(&d.data.underline_metrics, color(td.underline_color_opt));
        }
        if td.strikethrough {
          line(&d.data.strikethrough_metrics, color(td.strikethrough_color_opt));
        }
      }
    }
    for s in highlights {
      self.shape(s);
    }

    for (i, tag) in p.tags.iter().enumerate() {
      let x = origin.x + x_indent + i as f32 * TAG_WIDTH;
      self.tag(tag, Point::new(x, origin.y + first_baseline), first_size);
    }
    if let Some(marker) = marker {
      let (mut mbuf, mut msize) = self.plain(marker, first_size, None);
      if has_missing_glyph(&mbuf.buffer) {
        (mbuf, msize) = self.plain("\u{2022}", first_size, None);
      }
      let m_baseline = mbuf.buffer.layout_runs().next().map_or(first_size, |r| r.line_y);
      let mo = Point::new(origin.x + x_marker, origin.y + first_baseline - m_baseline);
      self.text(mbuf, mo, msize);
    }
    self.last_paragraph = Some(self.scene.texts.len());
    self.text(Shaped { buffer, print }, text_origin, size);
    for (i, text, at) in scripts {
      let family = self.fonts.installed(p.runs[i].style.font.as_deref());
      let a = run_attrs(p, i, family.as_ref());
      let fs = &mut self.fonts.system;
      let size = run_size(&p.runs[i].style) * SCRIPT_SCALE;
      let mut b = Buffer::new(fs, Metrics::new(size, size * LINE_HEIGHT));
      b.set_text(&text, &a, Shaping::Advanced, None);
      b.shape_until_scroll(fs, false);
      let own_baseline = b.layout_runs().next().map_or(0.0, |r| r.line_y);
      let s = measure(&b, 0.0);
      self.text(
        // shaped again each time: few and short
        Shaped { buffer: b, print: 0 },
        Point::new(text_origin.x + at.x, text_origin.y + at.y - own_baseline),
        s,
      );
    }
    for s in decorations {
      self.shape(s);
    }
    Size::new(x_text + size.width, size.height)
  }

  /// The text of `p` in a box of `width`, without its marker and tags.
  fn paragraph_text(&mut self, p: &Paragraph, width: Option<f32>) -> Shaped {
    let (_, text_width) = text_place(p, width);
    let first_size = first_size(p);
    let print = paragraph_print(p, text_width, first_size);
    let len = p.runs.iter().map(|r| r.text.len()).sum();
    if let Some(buffer) = self.shaped_before(print, len) {
      return Shaped { buffer, print };
    }
    let families: Vec<Option<InstalledFont>> = p
      .runs
      .iter()
      .map(|r| self.fonts.installed(r.style.font.as_deref()))
      .collect();
    let fs = &mut self.fonts.system;
    // sub- and superscripts take their place in the line but are invisible there; they are drawn again, shifted,
    // as separate text (cosmic-text has no baseline shift)
    let spans = p.runs.iter().enumerate().map(|(i, run)| {
      let s = &run.style;
      let mut a = run_attrs(p, i, families[i].as_ref());
      if script_shift(s, 1.0) != 0.0 {
        let c = run_color(run);
        a = a.color(glyphon::Color::rgba(c.r, c.g, c.b, 0));
      }
      if s.underline || run.link.is_some() {
        a = a.underline(glyphon::cosmic_text::UnderlineStyle::Single);
      }
      if s.strikethrough {
        a = a.strikethrough();
      }
      (run.text.as_str(), a)
    });
    let align = match p.alignment {
      Alignment::Left => Align::Left,
      Alignment::Center => Align::Center,
      Alignment::Right => Align::Right,
      Alignment::Justify => Align::Justified,
    };
    let default = Attrs::new().color(text_color(TEXT_COLOR));
    let mut buffer = Buffer::new(fs, Metrics::new(first_size, first_size * LINE_HEIGHT));
    buffer.set_wrap(Wrap::WordOrGlyph);
    buffer.set_size(text_width, None);
    buffer.set_rich_text(spans, &default, Shaping::Advanced, Some(align));
    buffer.shape_until_scroll(fs, false);
    Shaped { buffer, print }
  }

  /// A tag in front of a paragraph: a checkbox for to-do tags, a dot otherwise. `baseline` is the first line's.
  fn tag(&mut self, tag: &Tag, baseline: Point, font_size: f32) {
    let side = (font_size * 0.8).max(6.0);
    let rect = Rect::new(baseline.x + 1.0, baseline.y - side, side, side);
    match tag.checked {
      Some(checked) => {
        let mut frame = Vec::new();
        Shape::outline(rect, 1.0, rgba(Color::rgb(80, 80, 80)), &mut frame);
        frame.into_iter().for_each(|s| self.shape(s));
        if checked {
          let (x, y, s) = (rect.origin.x, rect.origin.y, side);
          let c = rgba(CHECK_COLOR);
          let a = Point::new(x + 0.2 * s, y + 0.55 * s);
          let m = Point::new(x + 0.42 * s, y + 0.8 * s);
          let b = Point::new(x + 0.85 * s, y + 0.2 * s);
          self.shape(Shape::segment(a, m, 1.6, c));
          self.shape(Shape::segment(m, b, 1.6, c));
        }
      }
      None => {
        let c = Point::new(rect.origin.x + side * 0.5, rect.origin.y + side * 0.5);
        self.shape(Shape::dot(c, side * 0.4, rgba(TAG_COLOR)));
      }
    }
  }

  fn table(&mut self, t: &Table, origin: Point, width: Option<f32>) -> Size {
    let cols = t.rows.iter().map(|r| r.cells.len()).max().unwrap_or(0);
    if cols == 0 {
      return Size::default();
    }
    let widths: Vec<f32> = if t.column_widths.len() >= cols && t.column_widths.iter().all(|w| *w > 0.0) {
      t.column_widths[..cols].to_vec()
    } else {
      match width {
        Some(w) => vec![(w / cols as f32).max(2.0 * CELL_PADDING + 8.0); cols],
        None => vec![DEFAULT_COLUMN; cols],
      }
    };
    let total: f32 = widths.iter().sum();
    let mut y = origin.y;
    let mut row_tops = vec![y];
    for row in &t.rows {
      let mut x = origin.x;
      let mut height: f32 = 0.0;
      let mut backgrounds = Vec::new();
      for (c, cell) in row.cells.iter().enumerate() {
        let w = widths[c];
        if let Some(bg) = cell.background {
          backgrounds.push((self.reserve(), x, w, bg));
        }
        let inner = (w - 2.0 * CELL_PADDING).max(1.0);
        let size = self.items(&cell.items, Point::new(x + CELL_PADDING, y + CELL_PADDING), Some(inner));
        height = height.max(size.height + 2.0 * CELL_PADDING);
        x += w;
      }
      let height = height.max(DEFAULT_FONT_SIZE * LINE_HEIGHT + 2.0 * CELL_PADDING);
      for (slot, x, w, bg) in backgrounds {
        self.fill(slot, Shape::rect(Rect::new(x, y, w, height), rgba(bg)));
      }
      y += height;
      row_tops.push(y);
    }
    if t.borders {
      let c = rgba(FRAME);
      for &ry in &row_tops {
        self.shape(Shape::segment(
          Point::new(origin.x, ry),
          Point::new(origin.x + total, ry),
          BORDER_WIDTH,
          c,
        ));
      }
      let mut x = origin.x;
      for w in std::iter::once(0.0).chain(widths.iter().copied()) {
        x += w;
        self.shape(Shape::segment(
          Point::new(x, origin.y),
          Point::new(x, y),
          BORDER_WIDTH,
          c,
        ));
      }
    }
    Size::new(total, y - origin.y)
  }
}

/// Laid-out text with the fingerprint of what it was shaped from.
struct Shaped {
  buffer: Buffer,
  print: u64,
}

/// Collects what text is shaped from.
struct TextKey(Vec<u8>);

impl TextKey {
  fn new(kind: u8) -> Self {
    Self(vec![kind])
  }

  fn text(&mut self, s: &str) -> &mut Self {
    self.0.extend_from_slice(&(s.len() as u64).to_le_bytes());
    self.0.extend_from_slice(s.as_bytes());
    self
  }

  fn number(&mut self, v: f32) -> &mut Self {
    self.0.extend_from_slice(&v.to_bits().to_le_bytes());
    self
  }

  fn size(&mut self, v: Option<f32>) -> &mut Self {
    self.0.push(u8::from(v.is_some()));
    self.number(v.unwrap_or_default())
  }

  fn color(&mut self, c: Option<Color>) -> &mut Self {
    self.0.push(u8::from(c.is_some()));
    self.0.extend(c.map_or([0; 4], |c| [c.r, c.g, c.b, c.a]));
    self
  }

  fn flags(&mut self, flags: &[bool]) -> &mut Self {
    self.0.extend(flags.iter().map(|f| u8::from(*f)));
    self
  }

  /// Never 0, which stands for text that is not used again.
  fn print(&self) -> u64 {
    print(0, &self.0).max(1)
  }
}

/// Where the text of `p` starts in a box of `width`, and how wide it may be.
fn text_place(p: &Paragraph, width: Option<f32>) -> (f32, Option<f32>) {
  let marker = if p.list.is_some() { MARKER_WIDTH } else { 0.0 };
  let x = p.level as f32 * INDENT + p.tags.len() as f32 * TAG_WIDTH + marker;
  (x, width.map(|w| (w - x).max(8.0)))
}

fn first_size(p: &Paragraph) -> f32 {
  let size = p.runs.first().and_then(|r| r.style.size);
  size.filter(|s| *s > 0.0).unwrap_or(DEFAULT_FONT_SIZE)
}

fn run_attrs<'f>(p: &Paragraph, i: usize, family: Option<&'f InstalledFont>) -> Attrs<'f> {
  let run = &p.runs[i];
  let s = &run.style;
  let size = run_size(s) * if script_shift(s, 1.0) != 0.0 { SCRIPT_SCALE } else { 1.0 };
  let attrs = Attrs::new()
    .metrics(Metrics::new(size, size * LINE_HEIGHT))
    .color(text_color(run_color(run)))
    .metadata(i)
    .weight(match family {
      _ if s.bold => Weight::BOLD,
      Some(InstalledFont { weight: Some(w), .. }) => *w,
      _ => Weight::NORMAL,
    })
    .style(if s.italic && !s.font.as_deref().is_some_and(is_math_font) {
      Style::Italic
    } else {
      Style::Normal
    });
  match family {
    Some(font) => attrs.family(Family::Name(&font.family)),
    None => attrs,
  }
}

/// Of everything the main buffer of `p` is shaped from. A field that is not named here does not compile.
fn paragraph_print(p: &Paragraph, width: Option<f32>, first_size: f32) -> u64 {
  let Paragraph {
    id: _,
    level: _,
    list: _,
    alignment,
    runs,
    tags: _,
  } = p;
  let mut key = TextKey::new(2);
  let align = match alignment {
    Alignment::Left => 0,
    Alignment::Center => 1,
    Alignment::Right => 2,
    Alignment::Justify => 3,
  };
  key.0.push(align);
  key.size(width).number(first_size);
  for oxnote_core::TextRun { text, style, link } in runs {
    let oxnote_core::TextStyle {
      bold,
      italic,
      underline,
      strikethrough,
      superscript,
      subscript,
      font,
      size,
      color,
      highlight: _,
    } = style;
    key.text(text).flags(&[
      *bold,
      *italic,
      *underline,
      *strikethrough,
      *superscript,
      *subscript,
      link.is_some(),
      font.is_some(),
    ]);
    key.text(font.as_deref().unwrap_or_default()).size(*size).color(*color);
  }
  key.print()
}

/// Size of laid-out text: widest line, bottom of the last line (at least one line).
pub fn measure(buffer: &Buffer, min_height: f32) -> Size {
  let mut w: f32 = 0.0;
  let mut h: f32 = 0.0;
  for run in buffer.layout_runs() {
    w = w.max(run.line_w);
    h = h.max(run.line_top + run.line_height);
  }
  Size::new(w, h.max(min_height))
}

/// Stored font size of a run, or the default.
fn run_size(s: &oxnote_core::TextStyle) -> f32 {
  s.size
    .filter(|v| *v > 0.0 && v.is_finite())
    .unwrap_or(DEFAULT_FONT_SIZE)
}

/// How far a run's baseline moves up (positive) or down for a font size of `size`; 0 for normal text.
fn script_shift(s: &oxnote_core::TextStyle, size: f32) -> f32 {
  if s.superscript {
    SUPERSCRIPT_RISE * size
  } else if s.subscript {
    -SUBSCRIPT_DROP * size
  } else {
    0.0
  }
}

fn run_color(run: &oxnote_core::TextRun) -> Color {
  run
    .style
    .color
    .or(run.link.as_ref().map(|_| LINK_COLOR))
    .unwrap_or(TEXT_COLOR)
}

fn text_color(c: Color) -> glyphon::Color {
  glyphon::Color::rgba(c.r, c.g, c.b, c.a)
}

/// The list marker of a paragraph, numbering ordered lists per level like the HTML export.
fn marker_text(p: &Paragraph, numbers: &mut HashMap<u8, i32>) -> Option<String> {
  match &p.list {
    Some(list) if list.kind == ListKind::Ordered => {
      let n = numbers.entry(p.level).or_insert(0);
      if let Some(start) = list.start {
        *n = start - 1;
      }
      *n += 1;
      let n = *n;
      numbers.retain(|level, _| *level <= p.level);
      Some(format!("{n}."))
    }
    Some(list) => {
      numbers.retain(|level, _| *level < p.level);
      let glyph = list
        .format
        .as_deref()
        .filter(|f| !f.is_empty() && f.chars().all(|c| !c.is_control()))
        .filter(|f| !f.chars().any(|c| ('\u{e000}'..='\u{f8ff}').contains(&c)))
        .unwrap_or("\u{2022}");
      Some(glyph.to_string())
    }
    None => {
      numbers.clear();
      None
    }
  }
}

/// True if some glyph is in no installed font (drawn as a box), e.g. a Wingdings bullet without Wingdings.
fn has_missing_glyph(buffer: &Buffer) -> bool {
  buffer.layout_runs().any(|r| r.glyphs.iter().any(|g| g.glyph_id == 0))
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::HeaderDate;
  use oxnote_core::{
    InkContent, InkPoint, InkTool, ListMarker, Notebook, PageId, PdfDocument, PdfPageContent, Stroke, StrokeId,
    TableCell, TableRow, TextContent, TextRun,
  };

  fn page(blocks: Vec<Block>) -> Page {
    Page {
      id: PageId::new(),
      title: String::new(),
      level: 0,
      created_ms: None,
      modified_ms: None,
      author: None,
      background: None,
      blocks,
    }
  }

  fn para(text: &str) -> TextItem {
    TextItem::Paragraph(Paragraph {
      runs: vec![TextRun::plain(text)],
      ..Default::default()
    })
  }

  fn text_block(x: f32, y: f32, width: Option<f32>, items: Vec<TextItem>) -> Block {
    let mut b = Block::new(Point::new(x, y), BlockContent::Text(TextContent { items }));
    b.size = width.map(|w| Size::new(w, 0.0));
    b
  }

  /// What is shaped ahead is what the block then needs, apart from the short markers of its lists.
  #[test]
  fn text_shaped_ahead_is_not_shaped_again() {
    let list = |kind, start| {
      Some(ListMarker {
        kind,
        start,
        format: None,
      })
    };
    let item = |text: &str, level, list| Paragraph {
      runs: vec![TextRun::plain(text)],
      level,
      list,
      ..Default::default()
    };
    let mut tagged = item("a tagged one", 1, list(ListKind::Bullet, None));
    tagged.tags = vec![Tag {
      label: "To do".into(),
      checked: Some(false),
    }];
    let in_cell = TextItem::Paragraph(item("in a cell", 0, list(ListKind::Bullet, None)));
    let table = TextItem::Table(Table {
      rows: vec![TableRow {
        cells: vec![TableCell {
          items: vec![in_cell],
          ..Default::default()
        }],
        ..Default::default()
      }],
      ..Default::default()
    });
    let paragraphs = [
      item("no list", 0, None),
      item("a bullet", 0, list(ListKind::Bullet, None)),
      item("deeper", 2, list(ListKind::Bullet, None)),
      tagged,
      item("the seventh", 0, list(ListKind::Ordered, Some(7))),
      item("the eighth", 0, list(ListKind::Ordered, None)),
    ];
    let items: Vec<_> = paragraphs.into_iter().map(TextItem::Paragraph).chain([table]).collect();
    let markers = 3 * "\u{2022}".len() + "7.".len() + "8.".len();
    for width in [Some(200.0), None] {
      let block = text_block(0.0, 0.0, width, items.clone());
      let (nb, images, mut fonts) = (Notebook::new("t"), HashMap::new(), Fonts::new(false));
      let mut shaped = Builder::new(&mut fonts, &images, &nb).shape_items(&items, width);
      let mut b = Builder {
        pool: Pool::new(&mut shaped),
        shapes_left: Some(1000),
        ..Builder::new(&mut fonts, &images, &nb)
      };
      b.block_part(&block, Point::ZERO);
      assert_eq!(b.shapes_left, Some(1000 - markers), "{width:?}");
    }
  }

  fn build(page: &Page, nb: &Notebook) -> Scene {
    Scene::build(
      page,
      nb,
      &mut Fonts::new(false),
      &HashMap::new(),
      crate::format_header_date,
      crate::ink_tiles::INK_TILE_THRESHOLD_SHAPES,
      false,
    )
  }

  #[test]
  fn header_title_uses_calibri_light_named_by_its_legacy_family() {
    let mut fonts = Fonts::with_fonts(false, crate::fonts::calibri_light_fonts());
    let light = fonts
      .system
      .db()
      .faces()
      .find(|f| f.post_script_name == "Calibri-Light")
      .unwrap()
      .id;
    let nb = Notebook::new("t");
    let mut p = page(Vec::new());
    p.title = "A page title".into();
    let scene = Scene::build(
      &p,
      &nb,
      &mut fonts,
      &HashMap::new(),
      crate::format_header_date,
      usize::MAX,
      false,
    );
    let run = scene.texts[0].buffer.layout_runs().next().unwrap();
    assert!(run.glyphs.iter().all(|g| g.font_id == light));
  }

  #[test]
  fn title_targets_the_line_even_when_empty_and_blocks_win() {
    let nb = Notebook::new("t");
    let mut p = page(Vec::new());
    p.title.clear();
    let scene = build(&p, &nb);
    assert!(scene.texts.is_empty());
    assert_eq!(scene.title_hit(Point::new(36.0, 30.0), 0.0).unwrap().offset, 0);
    assert!(scene.title_hit(Point::new(35.0, 30.0), 0.0).is_none());
    assert!(scene.title_hit(Point::new(244.0, 30.0), 0.0).is_none());
    assert!(scene.title_hit(Point::new(240.0, 10.0), 0.0).is_none());
    assert!(scene.title_hit(Point::new(240.0, 10.0), 44.0).is_some());
    p.title = "long title ".repeat(10);
    p.blocks.push(text_block(70.0, 20.0, Some(90.0), vec![para("body")]));
    let scene = build(&p, &nb);
    assert!(scene.title_hit(Point::new(80.0, 26.0), 0.0).is_none());
    assert!(scene.title_hit(Point::new(260.0, 26.0), 0.0).unwrap().offset > 0);
  }

  #[test]
  fn titled_page_gets_a_header_above_its_content() {
    let nb = Notebook::new("t");
    let block = text_block(36.0, 80.0, Some(200.0), vec![para("body")]);
    let id = block.id;
    let mut p = page(vec![block]);
    p.title = "A page title".into();
    p.created_ms = Some(1_758_012_645_000);
    let scene = build(&p, &nb);
    let baseline = |t: &TextBox| t.origin.y + t.buffer.layout_runs().next().unwrap().line_y;
    let title = &scene.texts[0];
    assert_eq!(title.origin.x, header::LEFT);
    assert!((baseline(title) - header::TITLE_BASELINE).abs() < 1e-3);
    assert_eq!(title.buffer.lines[0].text(), "A page title");
    let (date, time) = (&scene.texts[1], &scene.texts[2]);
    assert_eq!(date.buffer.lines[0].text(), "Tuesday, 16 September 2025");
    assert_eq!(time.buffer.lines[0].text(), "08:50");
    assert_eq!(date.origin.x, header::DATE_LEFT);
    assert!((baseline(date) - header::DATE_BASELINE).abs() < 1e-3);
    assert!((baseline(time) - header::DATE_BASELINE).abs() < 1e-3);
    // the time is set apart from the date's end
    assert!((time.origin.x - (date.origin.x + date.size.width + header::TIME_GAP)).abs() < 1e-3);
    let rule = scene.flat[0].bounds();
    assert_eq!(
      rule.origin,
      Point::new(header::LEFT - header::RULE_LEAD, header::RULE_Y)
    );
    let want = (title.size.width + header::RULE_LEAD + header::RULE_TAIL).max(header::RULE_MIN_WIDTH);
    assert!((rule.size.width - want).abs() < 1e-3);
    assert!(
      rule.bottom() <= date.origin.y + 1.0 && time.rect().bottom() < 80.0,
      "header ends above the content"
    );
    // the content stays where the page puts it
    assert_eq!(scene.blocks[&id].origin, Point::new(36.0, 80.0));
    assert_eq!(scene.bounds.unwrap().origin.y, title.origin.y);

    // the host's formatter, here a German locale
    let local = Scene::build(
      &p,
      &nb,
      &mut Fonts::new(false),
      &HashMap::new(),
      |_| HeaderDate {
        date: "Dienstag, 16. September 2025".into(),
        time: "10:50".into(),
      },
      usize::MAX,
      false,
    );
    assert_eq!(local.texts[1].buffer.lines[0].text(), "Dienstag, 16. September 2025");
    assert_eq!(local.texts[2].buffer.lines[0].text(), "10:50");

    // no created time: title and rule only, no date line; no title: no header at all
    p.created_ms = None;
    let scene = build(&p, &nb);
    assert_eq!((scene.texts.len(), scene.flat.len()), (2, 1));
    assert_eq!(scene.texts[1].buffer.lines[0].text(), "body");
    p.title = "  ".into();
    let scene = build(&p, &nb);
    assert_eq!((scene.texts.len(), scene.flat.len()), (1, 0));
  }

  #[test]
  fn anchors_resolve_to_block_and_pdf_page() {
    let mut nb = Notebook::new("t");
    let doc = PdfDocument::new(AssetId::new(), 1);
    let r = doc.page_ref(0).unwrap();
    nb.documents.push(doc);
    let pdf = Block::new(
      Point::new(100.0, 200.0),
      BlockContent::PdfPage(PdfPageContent {
        page: r,
        size: None,
        preview: None,
        text: None,
      }),
    );
    let mut on_pdf = Block::new(Point::new(5.0, 6.0), BlockContent::Ink(InkContent::default()));
    on_pdf.anchor = Some(Anchor::PdfPage { page: r });
    let mut chained = Block::new(Point::new(1.0, 1.0), BlockContent::Ink(InkContent::default()));
    chained.anchor = Some(Anchor::Block { block: on_pdf.id });
    let mut dangling = Block::new(Point::new(7.0, 8.0), BlockContent::Ink(InkContent::default()));
    dangling.anchor = Some(Anchor::Block {
      block: oxnote_core::BlockId::new(),
    });
    let mut a = Block::new(Point::new(1.0, 0.0), BlockContent::Ink(InkContent::default()));
    let mut b = Block::new(Point::new(0.0, 1.0), BlockContent::Ink(InkContent::default()));
    a.anchor = Some(Anchor::Block { block: b.id });
    b.anchor = Some(Anchor::Block { block: a.id });
    let ids = [pdf.id, on_pdf.id, chained.id, dangling.id];
    let p = page(vec![chained, on_pdf, pdf, dangling, a, b]);
    let o = resolve_origins(&p);
    assert_eq!(o[&ids[0]], Point::new(100.0, 200.0));
    assert_eq!(o[&ids[1]], Point::new(105.0, 206.0));
    assert_eq!(o[&ids[2]], Point::new(106.0, 207.0));
    assert_eq!(o[&ids[3]], Point::new(7.0, 8.0));
    assert_eq!(o.len(), 6, "a cycle still resolves");

    let scene = build(&p, &nb);
    assert_eq!(scene.blocks[&ids[0]], Rect::new(100.0, 200.0, 612.0, 792.0));
  }

  #[test]
  fn caret_and_hit_follow_the_layout() {
    let long = "the quick brown fox jumps over the lazy dog ".repeat(3);
    let block = text_block(
      10.0,
      20.0,
      Some(120.0),
      vec![para("Hello wörld"), para(&long), para("")],
    );
    let id = block.id;
    let scene = build(&page(vec![block]), &Notebook::new("t"));
    let c = |item, off| scene.caret_rect(id, item, off).unwrap();
    // left to right within a line, the end of "Hello wörld" after its last glyph
    let xs: Vec<f32> = (0..=11).map(|o| c(0, o).origin.x).collect();
    assert!(xs.windows(2).all(|w| w[1] > w[0]), "{xs:?}");
    assert!((xs[0] - 10.0).abs() < 0.5, "{xs:?}");
    assert!(c(0, 99).origin.x >= xs[11], "an offset past the end clamps to the end");
    assert!(c(0, 0).size.height > 10.0);
    // the long paragraph wraps: a later offset sits on a lower line, further left
    let (a, b) = (c(1, 2), c(1, long.chars().count() - 2));
    assert!(b.origin.y > a.origin.y + 10.0, "{a:?} {b:?}");
    // an empty paragraph still has a caret, below the others
    assert!(c(2, 0).origin.y > b.origin.y);
    assert!(scene.caret_rect(id, 7, 0).is_none());
    let at = |p| scene.text_hit(id, p).map(|h| (h.item, h.offset));
    // hit testing inverts caret placement
    for (item, off) in [(0, 0), (0, 4), (0, 11), (1, 5), (1, 60), (2, 0)] {
      let r = c(item, off);
      let p = Point::new(r.origin.x + 0.4, r.origin.y + r.size.height / 2.0);
      assert_eq!(at(p), Some((item, off)), "{item} {off}");
    }
    // far below or above picks the nearest paragraph
    assert_eq!(at(Point::new(15.0, 5000.0)).map(|h| h.0), Some(2));
    assert_eq!(at(Point::new(10.5, -50.0)), Some((0, 0)));
  }

  #[test]
  fn a_hit_says_which_character_is_under_the_pointer() {
    let block = text_block(10.0, 20.0, None, vec![para("Hello"), para(""), para("you")]);
    let id = block.id;
    let scene = build(&page(vec![block]), &Notebook::new("t"));
    let c = |item, off| scene.caret_rect(id, item, off).unwrap();
    let (l, r) = (c(0, 4), c(0, 5));
    let y = l.origin.y + l.size.height / 2.0;
    let hit = |x: f32, y: f32| scene.text_hit(id, Point::new(x, y)).unwrap();
    let w = r.origin.x - l.origin.x;
    let (left, right) = (hit(l.origin.x + 0.2 * w, y), hit(r.origin.x - 0.2 * w, y));
    assert_eq!((left.offset, left.under, left.inside), (4, 4, true));
    assert_eq!(
      (right.offset, right.under, right.inside),
      (5, 4, true),
      "the right half of the o"
    );
    assert!(!hit(r.origin.x + 40.0, y).inside, "beside the line");
    assert!(!hit(l.origin.x, c(1, 0).origin.y + 2.0).inside, "an empty line");
    assert!(!hit(l.origin.x, 5000.0).inside);
  }

  #[test]
  fn caret_and_hit_know_the_lines_after_a_soft_break() {
    let block = text_block(10.0, 20.0, None, vec![para("one\ntwo and"), para("three")]);
    let id = block.id;
    let scene = build(&page(vec![block]), &Notebook::new("t"));
    let c = |item, off| scene.caret_rect(id, item, off).unwrap();
    assert!(c(0, 4).origin.y > c(0, 3).origin.y + 5.0, "the next line");
    assert_eq!(c(0, 4).origin.x, c(0, 0).origin.x);
    for off in [0, 3, 4, 7, 11] {
      let r = c(0, off);
      let p = Point::new(r.origin.x + 0.2, r.origin.y + r.size.height / 2.0);
      assert_eq!(scene.text_hit(id, p).map(|h| (h.item, h.offset)), Some((0, off)));
    }
  }

  #[test]
  fn a_range_of_text_covers_its_lines() {
    let long = "the quick brown fox jumps over the lazy dog ".repeat(3);
    let block = text_block(10.0, 20.0, Some(120.0), vec![para(&long), para(""), para("one\ntwo")]);
    let id = block.id;
    let scene = build(&page(vec![block]), &Notebook::new("t"));
    let c = |item, off| scene.caret_rect(id, item, off).unwrap();
    let all = (f32::MIN, f32::MAX);
    let range = |a, b| scene.text_range(id, a, b, all).unwrap();
    let word = range((0, 4), (0, 9));
    assert_eq!(word.len(), 1);
    assert!((word[0].origin.x - c(0, 4).origin.x).abs() < 0.1, "{word:?}");
    assert!((word[0].right() - c(0, 9).origin.x).abs() < 0.1, "{word:?}");
    assert_eq!(
      (word[0].origin.y, word[0].size.height),
      (c(0, 4).origin.y, c(0, 4).size.height)
    );
    assert!(range((0, 4), (0, 4)).is_empty());
    let hebrew = text_block(10.0, 20.0, None, vec![para("שלום עולם")]);
    let rtl = hebrew.id;
    let scene_rtl = build(&page(vec![hebrew]), &Notebook::new("t"));
    let marked = scene_rtl.text_range(rtl, (0, 0), (0, 9), all).unwrap();
    assert_eq!(marked.len(), 1, "one piece, not one for each letter: {marked:?}");
    let whole = range((0, 0), (2, 7));
    let tops: std::collections::BTreeSet<i32> = whole.iter().map(|r| r.origin.y as i32).collect();
    assert_eq!(tops.len(), whole.len(), "one for each line: {whole:?}");
    let empty = whole.iter().find(|r| r.origin.y == c(1, 0).origin.y).unwrap();
    assert!(empty.size.width > 1.0, "an empty line shows");
    assert_eq!(whole.last().unwrap().origin.y, c(2, 4).origin.y, "after the soft break");
    assert!((whole.last().unwrap().right() - c(2, 7).origin.x).abs() < 0.1);
    // only what is asked for is worked out
    let y = c(1, 0).origin.y + 2.0;
    assert_eq!(scene.text_range(id, (0, 0), (2, 7), (y, y)).unwrap(), [*empty]);
  }

  #[test]
  fn text_lines_cover_wrapped_lists_and_mixed_sizes() {
    use oxnote_core::{ListMarker, TextRun, TextStyle};
    let wrapped = "the quick brown fox jumps over the lazy dog and runs away";
    let list_para = Paragraph {
      level: 1,
      list: Some(ListMarker {
        kind: ListKind::Bullet,
        format: None,
        start: None,
      }),
      runs: vec![TextRun::plain("list item äöü")],
      ..Default::default()
    };
    let mixed_para = Paragraph {
      runs: vec![
        TextRun {
          text: "small ".into(),
          style: TextStyle {
            size: Some(10.0),
            ..Default::default()
          },
          link: None,
        },
        TextRun {
          text: "BIG".into(),
          style: TextStyle {
            size: Some(24.0),
            ..Default::default()
          },
          link: None,
        },
      ],
      ..Default::default()
    };
    let soft_break = Paragraph {
      runs: vec![TextRun::plain("line one\nline two")],
      ..Default::default()
    };
    let items = vec![
      para(wrapped),
      TextItem::Paragraph(list_para),
      TextItem::Paragraph(mixed_para),
      TextItem::Paragraph(soft_break),
    ];
    let block = text_block(50.0, 80.0, Some(180.0), items);
    let id = block.id;
    let layout = text_layout(&block);
    let BlockContent::Text(content) = block.content.clone() else {
      unreachable!()
    };
    let mut with_table = text_block(0.0, 0.0, None, vec![para("beside"), TextItem::Table(Table::default())]);
    with_table.id = BlockId::new();
    let table = with_table.id;
    let scene = build(&page(vec![block, with_table]), &Notebook::new("t"));
    assert!(scene.text_lines(table, None).is_none(), "its characters do not merge");
    let extracted = scene.text_lines(id, None).unwrap();
    assert_eq!((extracted.band, Some(extracted.layout)), (None, layout));
    assert_eq!(extracted.origin, Point::new(50.0, 80.0));
    for l in &extracted.lines {
      let TextItem::Paragraph(p) = &content.items[l.item] else {
        panic!("no paragraph")
      };
      let chars: Vec<char> = p.plain_text().chars().collect();
      assert_eq!(l.glyphs.len(), l.chars.len());
      assert!(!l.glyphs.is_empty());
      for (&[x0, x1], &(c0, c1)) in l.glyphs.iter().zip(l.chars.iter()) {
        assert!(x1 > x0);
        let slice: String = chars[c0 as usize..c1 as usize].iter().collect();
        assert!(!slice.is_empty() && !slice.chars().all(char::is_whitespace));
      }
    }
    // Wrapped paragraph splits into at least 2 visual lines with non-overlapping char ranges.
    let wrapped_lines: Vec<_> = extracted.lines.iter().filter(|l| l.item == 0).collect();
    assert!(wrapped_lines.len() >= 2, "{wrapped_lines:?}");
    assert!(wrapped_lines[1].baseline > wrapped_lines[0].baseline + 10.0);
    assert!(wrapped_lines[1].chars[0].0 > wrapped_lines[0].chars.last().unwrap().0);
    // List item is indented past level + marker width.
    let list_line = extracted.lines.iter().find(|l| l.item == 1).unwrap();
    assert!(list_line.glyphs[0][0] >= INDENT + MARKER_WIDTH - 0.5);
    // Mixed size line is taller than normal 11 pt text.
    let mixed_line = extracted.lines.iter().find(|l| l.item == 2).unwrap();
    assert!(mixed_line.height() > 24.0, "{}", mixed_line.height());
    // Soft break produces 2 lines with exact char offsets across `\n`.
    let sb_lines: Vec<_> = extracted.lines.iter().filter(|l| l.item == 3).collect();
    assert_eq!(sb_lines.len(), 2);
    assert_eq!(sb_lines[0].chars[0].0, 0);
    assert_eq!(sb_lines[1].chars[0].0, 9);
  }

  #[test]
  fn paragraph_wraps_at_block_width() {
    let text = "the quick brown fox jumps over the lazy dog ".repeat(4);
    let narrow = build(
      &page(vec![text_block(0.0, 0.0, Some(100.0), vec![para(&text)])]),
      &Notebook::new("t"),
    );
    let wide = build(
      &page(vec![text_block(0.0, 0.0, Some(400.0), vec![para(&text)])]),
      &Notebook::new("t"),
    );
    let (n, w) = (&narrow.texts[0], &wide.texts[0]);
    assert_eq!(n.size.width, 100.0);
    assert!(n.size.height > 2.0 * w.size.height, "{:?} vs {:?}", n.size, w.size);
    let one_line = DEFAULT_FONT_SIZE * LINE_HEIGHT;
    assert!((w.size.height - 3.0 * one_line).abs() < 0.5, "{:?}", w.size);
    let free = build(
      &page(vec![text_block(0.0, 0.0, None, vec![para("short")])]),
      &Notebook::new("t"),
    );
    assert!((free.texts[0].size.height - one_line).abs() < 0.01);
    assert!(free.texts[0].size.width > 10.0 && free.texts[0].size.width < 40.0);
  }

  #[test]
  fn list_markers_indent_and_number() {
    let item = |level: u8, kind: ListKind, start: Option<i32>, format: Option<&str>| {
      TextItem::Paragraph(Paragraph {
        level,
        list: Some(ListMarker {
          kind,
          format: format.map(String::from),
          start,
        }),
        runs: vec![TextRun::plain("x")],
        ..Default::default()
      })
    };
    let items = vec![
      item(0, ListKind::Ordered, None, None),
      item(1, ListKind::Ordered, None, None),
      item(0, ListKind::Ordered, None, None),
      item(0, ListKind::Ordered, Some(7), None),
      item(1, ListKind::Bullet, None, Some("\u{25cb}")),
    ];
    let mut numbers = HashMap::new();
    let markers: Vec<_> = items
      .iter()
      .map(|i| match i {
        TextItem::Paragraph(p) => marker_text(p, &mut numbers),
        _ => None,
      })
      .collect();
    assert_eq!(
      markers.iter().map(|m| m.as_deref().unwrap()).collect::<Vec<_>>(),
      ["1.", "1.", "2.", "7.", "\u{25cb}"]
    );
    let scene = build(
      &page(vec![text_block(10.0, 20.0, Some(300.0), items)]),
      &Notebook::new("t"),
    );
    // marker then content per paragraph
    assert_eq!(scene.texts.len(), 10);
    let (marker, content) = (&scene.texts[2], &scene.texts[3]);
    assert_eq!(marker.origin.x, 10.0 + INDENT);
    assert_eq!(content.origin.x, 10.0 + INDENT + MARKER_WIDTH);
    assert!(content.origin.y > scene.texts[1].origin.y);
    // a bullet the fonts cannot draw falls back to U+2022
    assert!(!has_missing_glyph(&scene.texts[8].buffer));
  }

  #[test]
  fn table_cells_and_borders() {
    let cell = |t: &str| TableCell {
      items: vec![para(t)],
      ..Default::default()
    };
    let table = Table {
      borders: true,
      column_widths: vec![50.0, 80.0],
      rows: vec![
        TableRow {
          cells: vec![cell("a"), cell("b")],
          ..Default::default()
        },
        TableRow {
          cells: vec![
            TableCell {
              background: Some(Color::rgb(255, 0, 0)),
              ..cell("c")
            },
            cell("d"),
          ],
          ..Default::default()
        },
      ],
      ..Default::default()
    };
    let scene = build(
      &page(vec![text_block(0.0, 0.0, Some(400.0), vec![TextItem::Table(table)])]),
      &Notebook::new("t"),
    );
    let origins: Vec<Point> = scene.texts.iter().map(|t| t.origin).collect();
    let row = DEFAULT_FONT_SIZE * LINE_HEIGHT + 2.0 * CELL_PADDING;
    assert_eq!(origins[0], Point::new(CELL_PADDING, CELL_PADDING));
    assert_eq!(origins[1], Point::new(50.0 + CELL_PADDING, CELL_PADDING));
    assert!((origins[2].y - (row + CELL_PADDING)).abs() < 0.01);
    let bg = scene
      .flat
      .iter()
      .find(|s| s.color == [1.0, 0.0, 0.0, 1.0])
      .expect("cell background");
    assert_eq!(bg.kind, crate::shape::KIND_BOX);
    // 3 horizontal and 3 vertical rules
    let rules = scene.flat.iter().filter(|s| s.ra == BORDER_WIDTH * 0.5).count();
    assert_eq!(rules, 6);
    let b = scene.bounds.unwrap();
    assert!(
      (b.size.width - 130.0).abs() < 1.0 && (b.size.height - 2.0 * row).abs() < 1.0,
      "{b:?}"
    );
  }

  #[test]
  fn scripts_shift_their_baseline() {
    let script = |text: &str, sup: bool| TextRun {
      style: oxnote_core::TextStyle {
        superscript: sup,
        subscript: !sup,
        ..Default::default()
      },
      ..TextRun::plain(text)
    };
    let p = Paragraph {
      runs: vec![
        TextRun::plain("x"),
        script("2", true),
        TextRun::plain(" + y"),
        script("i", false),
      ],
      ..Default::default()
    };
    let scene = build(
      &page(vec![text_block(0.0, 0.0, Some(200.0), vec![TextItem::Paragraph(p)])]),
      &Notebook::new("t"),
    );
    assert_eq!(scene.texts.len(), 3, "the line plus one overlay per script run");
    let baseline = |t: &TextBox| t.origin.y + t.buffer.layout_runs().next().unwrap().line_y;
    let (line, sup, sub) = (&scene.texts[0], &scene.texts[1], &scene.texts[2]);
    let size = DEFAULT_FONT_SIZE;
    assert!((baseline(line) - baseline(sup) - SUPERSCRIPT_RISE * size).abs() < 0.01);
    assert!((baseline(sub) - baseline(line) - SUBSCRIPT_DROP * size).abs() < 0.01);
    assert!(sup.origin.x > 4.0 && sub.origin.x > sup.origin.x + 10.0);
    // the line keeps the script glyphs' space but draws them transparent
    let hidden: Vec<_> = line
      .buffer
      .layout_runs()
      .map(|r| {
        r.glyphs
          .iter()
          .filter(|g| g.color_opt.is_some_and(|c| c.a() == 0))
          .count()
      })
      .collect();
    assert_eq!(hidden, vec![2]);
  }

  #[test]
  fn math_symbols_have_glyphs() {
    // what OneNote equations import as: math italic letters and operators in a Cambria Math run
    let run = TextRun {
      style: oxnote_core::TextStyle {
        italic: true,
        font: Some("Cambria Math".into()),
        ..Default::default()
      },
      ..TextRun::plain("\u{1d44e}=\u{1d44f} \u{2211}\u{222b}\u{221a}\u{2264}\u{221e} \u{210f}\u{1d7d9}")
    };
    let p = Paragraph {
      runs: vec![run],
      ..Default::default()
    };
    let scene = build(
      &page(vec![text_block(0.0, 0.0, None, vec![TextItem::Paragraph(p)])]),
      &Notebook::new("t"),
    );
    assert!(!has_missing_glyph(&scene.texts[0].buffer));
  }

  #[test]
  fn highlighter_goes_to_its_own_layer_and_bounds_cover_ink() {
    let ink = InkContent {
      strokes: vec![
        Stroke {
          id: StrokeId::new(),
          tool: InkTool::Highlighter,
          color: Color::rgb(255, 255, 0),
          width: 10.0,
          fit_to_curve: false,
          flat_ends: false,
          points: vec![InkPoint::new(0.0, 0.0), InkPoint::new(50.0, 0.0)].into(),
        },
        Stroke {
          id: StrokeId::new(),
          tool: InkTool::Pen,
          color: Color::BLACK,
          width: 2.0,
          fit_to_curve: false,
          flat_ends: false,
          points: vec![InkPoint::new(0.0, 0.0), InkPoint::new(10.0, 30.0)].into(),
        },
      ],
    };
    let scene = build(
      &page(vec![Block::new(Point::new(20.0, 20.0), BlockContent::Ink(ink))]),
      &Notebook::new("t"),
    );
    assert_eq!((scene.shapes[0].len(), scene.highlighter.len()), (1, 1));
    assert_eq!(scene.cmds, vec![Cmd::Shapes([0..1, 0..1, 0..1, 0..0])]);
    assert_eq!(scene.bounds, Some(Rect::new(15.0, 15.0, 60.0, 36.0)));
  }

  #[test]
  fn stroke_ranges_point_at_their_instances() {
    let s = |tool, n: usize| Stroke {
      id: StrokeId::new(),
      tool,
      color: Color::BLACK,
      width: 2.0,
      fit_to_curve: false,
      flat_ends: false,
      points: (0..n).map(|i| InkPoint::new(i as f32, 0.0)).collect(),
    };
    let strokes = vec![s(InkTool::Pen, 4), s(InkTool::Highlighter, 3), s(InkTool::Pen, 1)];
    let block = Block::new(
      Point::new(7.0, 9.0),
      BlockContent::Ink(InkContent {
        strokes: strokes.clone(),
      }),
    );
    let id = block.id;
    let scene = build(&page(vec![block]), &Notebook::new("t"));
    let r = |i: usize| scene.strokes[&(id, strokes[i].id)].clone();
    let bounds = |i: usize| {
      let mut shapes = Vec::new();
      shape::expand_stroke(&strokes[i], Point::new(7.0, 9.0), &mut shapes);
      shapes_bounds(&shapes)
    };
    assert_eq!(
      r(0),
      StrokeShapes {
        highlighter: false,
        ranges: [0..3, 0..1, 0..1, 0..0],
        tile: None,
        bounds: bounds(0),
        print: stroke_print(&strokes[0], Point::new(7.0, 9.0), None),
      }
    );
    assert_eq!(
      r(1),
      StrokeShapes {
        highlighter: true,
        ranges: [0..2, 0..0, 0..0, 0..0],
        tile: None,
        bounds: bounds(1),
        print: stroke_print(&strokes[1], Point::new(7.0, 9.0), None),
      }
    );
    assert_eq!(
      r(2),
      StrokeShapes {
        highlighter: false,
        ranges: [3..4, 1..2, 1..2, 0..0],
        tile: None,
        bounds: bounds(2),
        print: stroke_print(&strokes[2], Point::new(7.0, 9.0), None),
      }
    );
    assert_eq!(scene.ink_origins[&id], Point::new(7.0, 9.0));
    let mut expected = Vec::new();
    shape::expand_stroke(&strokes[2], Point::new(7.0, 9.0), &mut expected);
    assert_eq!(scene.shapes[0][3..4], expected[..]);
    // 3 pt long: a segment at 2 pt, a dot at 8 pt
    assert_eq!(scene.shapes[1][0].a, [7.0, 9.0]);
    assert_eq!(scene.shapes[1][0].b, [10.0, 9.0]);
    assert_eq!(scene.shapes[2][0].a, scene.shapes[2][0].b);
    assert_eq!(scene.shapes[1][1..2], expected[..]);
  }

  #[test]
  fn missing_image_and_file_box() {
    let img = Block::new(
      Point::new(0.0, 0.0),
      BlockContent::Image(ImageContent {
        asset: Some(AssetId::new()),
        ..Default::default()
      }),
    );
    let file = Block::new(
      Point::new(0.0, 100.0),
      BlockContent::File(FileContent {
        asset: None,
        file_name: "a.pdf".into(),
      }),
    );
    let (ii, fi) = (img.id, file.id);
    let scene = build(&page(vec![img, file]), &Notebook::new("t"));
    assert_eq!(scene.blocks[&ii].size, PLACEHOLDER_IMAGE);
    assert!(scene.images.is_empty());
    let f = scene.blocks[&fi];
    assert_eq!(f.size.height, FILE_BOX_HEIGHT);
    assert!(f.size.width > 40.0);
  }

  fn contains(outer: Rect, inner: Rect) -> bool {
    outer.origin.x <= inner.origin.x
      && outer.origin.y <= inner.origin.y
      && inner.right() <= outer.right()
      && inner.bottom() <= outer.bottom()
  }

  /// The header rule, a table's cell background (below the cell's own ink) and borders are apart from the ink, which
  /// alone is simplified, in the order of the page.
  #[test]
  fn other_shapes_are_apart_from_ink() {
    let blue = Color::rgb(0, 0, 255);
    let ink = |y: f32| InkContent {
      strokes: (0..3)
        .map(|j| Stroke {
          id: StrokeId::new(),
          tool: InkTool::Pen,
          color: blue,
          width: 1.0,
          fit_to_curve: j == 1,
          flat_ends: false,
          points: (0..200)
            .map(|i| InkPoint::new(i as f32 * 0.5, y + j as f32 * 15.0 + (i as f32 * 0.2).sin() * 4.0))
            .collect(),
        })
        .collect(),
    };
    let table = Table {
      borders: true,
      column_widths: vec![120.0, 80.0],
      rows: vec![TableRow {
        cells: vec![
          TableCell {
            background: Some(Color::rgb(255, 0, 0)),
            items: vec![TextItem::Ink(ink(0.0))],
            ..Default::default()
          },
          TableCell {
            items: vec![para("x")],
            ..Default::default()
          },
        ],
        ..Default::default()
      }],
      ..Default::default()
    };
    let mut p = page(vec![
      Block::new(Point::new(0.0, 60.0), BlockContent::Ink(ink(0.0))),
      text_block(0.0, 120.0, Some(200.0), vec![TextItem::Table(table)]),
      Block::new(Point::new(0.0, 300.0), BlockContent::Ink(ink(0.0))),
    ]);
    p.title = "levels".into();
    let scene = build(&p, &Notebook::new("t"));
    // rule; cell background; 2 + 3 borders
    let flat: Vec<_> = scene
      .cmds
      .iter()
      .filter_map(|c| match c {
        Cmd::Flat(r) => Some(r.len()),
        _ => None,
      })
      .collect();
    assert_eq!((flat, scene.flat.len()), (vec![1, 1, 5], 7));
    let kinds: String = scene
      .cmds
      .iter()
      .map(|c| match c {
        Cmd::Flat(_) => 'f',
        Cmd::Shapes(_) => 'i',
        Cmd::Text(_) => 't',
        _ => '?',
      })
      .collect();
    assert_eq!(kinds, "tfifitfi");
    assert!(scene.flat.iter().any(|s| s.color == [1.0, 0.0, 0.0, 1.0]));
    for level in 0..detail::MOTION_LEVEL {
      let ink = &scene.shapes[level];
      assert!(ink.iter().all(|s| s.color == rgba(blue)), "level {level}");
      assert!(
        level == 0 || ink.len() * 4 < scene.shapes[0].len(),
        "level {level}: {}",
        ink.len()
      );
    }
  }

  #[test]
  fn motion_level_is_bounded_on_dense_pressure_changes() {
    // Also cover a cheap sample followed by too much detailed ink to fit the level.
    for prefix in [0, 256] {
      let strokes = (0..400 + prefix)
        .map(|index| Stroke {
          id: StrokeId::new(),
          tool: InkTool::Pen,
          color: Color::BLACK,
          width: 2.,
          fit_to_curve: false,
          flat_ends: false,
          points: (0..1000)
            .map(|i| InkPoint::with_pressure(i as f32, 0., if index < prefix { 1.0 } else { (i % 2) as f32 }))
            .collect(),
        })
        .collect();
      let p = page(vec![Block::new(Point::ZERO, BlockContent::Ink(InkContent { strokes }))]);
      let scene = build(&p, &Notebook::new("t"));
      assert!(!scene.ink.tiles.is_empty());
      assert!(scene.shapes[detail::MOTION_LEVEL].is_empty());
      assert!(
        scene
          .strokes
          .values()
          .all(|s| s.ranges[detail::MOTION_LEVEL].is_empty())
      );
    }
  }

  #[test]
  fn runs_cover_range_in_order() {
    let points: oxnote_core::StrokePoints = (0..2600)
      .map(|i| InkPoint::new(i as f32 * 0.5, 30.0 + (i as f32 * 0.1).sin() * 20.0))
      .collect();
    let ink = InkContent {
      strokes: vec![Stroke {
        id: StrokeId::new(),
        tool: InkTool::Pen,
        color: Color::BLACK,
        width: 2.0,
        fit_to_curve: false,
        flat_ends: false,
        points,
      }],
    };
    let mut p = page(vec![Block::new(Point::new(5.0, 5.0), BlockContent::Ink(ink))]);
    p.title = "runs".into();
    let scene = build(&p, &Notebook::new("t"));
    let mut shape_cmds = 0;
    for level in 0..LEVELS {
      assert_eq!(scene.runs[level].len(), scene.cmds.len());
      for (cmd, runs) in scene.cmds.iter().zip(&scene.runs[level]) {
        let (range, shapes) = match cmd {
          Cmd::Shapes(ranges) => (&ranges[level], &scene.shapes[level]),
          Cmd::Flat(range) if level == 0 => (range, &scene.flat),
          _ => {
            assert!(runs.is_empty());
            continue;
          }
        };
        shape_cmds += 1;
        let mut next = range.start;
        for Run { range: r, bounds, .. } in runs {
          assert_eq!(r.start, next, "runs tile the range in order");
          assert!(r.end > r.start && r.end - r.start <= RUN_SHAPES);
          for s in &shapes[r.start as usize..r.end as usize] {
            assert!(contains(*bounds, s.bounds()), "run bounds contain every shape");
          }
          next = r.end;
        }
        assert_eq!(next, range.end);
      }
    }
    assert!(shape_cmds >= LEVELS);
    let longest = scene.runs[0].iter().map(Vec::len).max().unwrap();
    assert_eq!(longest, 11, "2 599 segments make eleven runs");
  }

  #[test]
  fn visible_runs_merge_adjacent() {
    let runs = [
      (0..1024, 0.0),
      (1024..2048, 100.0),
      (2048..3072, 200.0),
      (3072..3100, 20.0),
    ]
    .map(|(range, x)| Run {
      range,
      bounds: Rect::new(x, 0.0, 10.0, 10.0),
      off_chord: 0.0,
    });
    assert_eq!(
      visible_runs(&runs, Rect::new(0.0, 0.0, 120.0, 10.0)),
      vec![0..2048, 3072..3100]
    );
    assert_eq!(visible_runs(&runs, Rect::new(0.0, 0.0, 300.0, 10.0)), vec![0..3100]);
    assert_eq!(
      visible_runs(&runs, Rect::new(150.0, 0.0, 20.0, 10.0)),
      Vec::<Range<u32>>::new()
    );
    assert_eq!(visible_runs(&runs, Rect::new(205.0, 5.0, 1.0, 1.0)), vec![2048..3072]);
  }
}
