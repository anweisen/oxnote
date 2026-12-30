//! Laying out a page a bit at a time, for a host whose only thread also takes the input.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use oxnote_core::{
  AssetId, BlockContent, BlockId, InkContent, InkTool, Page, PageContext, Point, Rect, Stroke, TextItem,
};

use crate::HeaderDateFormat;
use crate::detail::{self, LEVELS};
use crate::fonts::Fonts;
use crate::parts::{Pool, flat_runs};
use crate::print::print;
use crate::scene::{
  Builder, Cmd, ImageInfo, MOTION_SHAPES, Paused, Run, Scene, TextBox, hidden_blocks, placeholders_print,
  resolve_origins, shape_runs,
};
use crate::shape;

/// Points of strokes to expand at once: well under a millisecond.
const STEP_POINTS: usize = 4096;
/// Bytes of text to shape at once, and for a text to be shaped bit by bit.
const STEP_TEXT: usize = 2000;

/// What the layout of a page reads besides the page.
pub struct Sources<'a> {
  pub context: &'a dyn PageContext,
  pub fonts: &'a mut Fonts,
  pub images: &'a HashMap<AssetId, ImageInfo>,
}

/// A page being laid out: [`Self::go_on`] until it returns the scene.
pub struct Layout {
  straight: bool,
  origins: HashMap<BlockId, Point>,
  hidden: HashSet<BlockId>,
  header_date: HeaderDateFormat,
  /// Full-detail segments of ink that is no highlighter.
  segments: usize,
  /// Full-detail ink goes into tiles.
  tiled: bool,
  /// How many of `detail::MOTION_TOLERANCES` were tried.
  tried: usize,
  paused: Paused,
  ink_bounds: Option<Rect>,
  /// Paragraphs of a long text, shaped before the text is laid out.
  shaped: Vec<TextBox>,
  next: Next,
}

enum Next {
  Start,
  /// Block of the page, and how many of its strokes or text items are done.
  Block(usize, usize),
  End,
  Runs(usize),
  Prints(usize),
}

impl Layout {
  /// With more than `ink_tile_threshold` full-detail ink segments, full-detail ink goes into tiles
  /// ([`crate::ink_tiles`]) and never into one page-sized buffer.
  pub fn new(page: &Page, context: &dyn PageContext, header_date: HeaderDateFormat, ink_tile_threshold: usize) -> Self {
    let segments = lines(page)
      .map(|s| {
        let spans = s.points.len().max(2) - 1;
        // a curve needs about a fifth fewer points than lines, and some of its spans take several instances
        if s.is_curved() { spans * 5 / 4 } else { spans }
      })
      .sum();
    Self {
      straight: false,
      origins: resolve_origins(page),
      hidden: hidden_blocks(page, context),
      header_date,
      segments,
      tiled: segments > ink_tile_threshold,
      tried: 0,
      paused: Paused::default(),
      ink_bounds: None,
      shaped: Vec::new(),
      next: Next::Start,
    }
  }

  pub fn straight(mut self, straight: bool) -> Self {
    self.straight = straight;
    self
  }

  /// Lays out more of `page`, always the same one, until it is done or `pause` says so between two steps.
  /// Without `pause` it does everything at once.
  pub fn go_on(
    &mut self,
    page: &Page,
    sources: &mut Sources<'_>,
    mut pause: Option<&mut dyn FnMut() -> bool>,
  ) -> Option<Scene> {
    loop {
      self.next = match self.next {
        Next::Start => self.start(page, sources),
        Next::Block(at, done) if at < page.blocks.len() => self.block(page, at, done, sources, pause.is_some()),
        Next::Block(..) => Next::End,
        Next::End => self.end(),
        Next::Runs(level) if level < LEVELS => {
          self.paused.scene.runs[level] = runs(&self.paused.scene, level);
          Next::Runs(level + 1)
        }
        Next::Runs(_) => Next::Prints(0),
        Next::Prints(level) if level < LEVELS => {
          let scene = &mut self.paused.scene;
          scene.prints.shapes[level] = print(0, bytemuck::cast_slice(&scene.shapes[level]));
          Next::Prints(level + 1)
        }
        Next::Prints(_) => {
          let mut scene = std::mem::take(&mut self.paused).scene;
          scene.prints.flat = print(0, bytemuck::cast_slice(&scene.flat));
          scene.prints.placeholders = placeholders_print(&scene.images);
          scene.prints.highlighter = print(0, bytemuck::cast_slice(&scene.highlighter));
          return Some(scene);
        }
      };
      if pause.as_mut().is_some_and(|p| p()) {
        return None;
      }
    }
  }

  fn start(&mut self, page: &Page, sources: &mut Sources<'_>) -> Next {
    let tolerance = match detail::MOTION_TOLERANCES.get(self.tried) {
      Some(t) if self.tiled => {
        self.tried += 1;
        // Avoid building an entire extra buffer only to discard it on pages with poorly compressible ink.
        if motion_share(page, *t) * self.segments as f64 > MOTION_SHAPES as f64 {
          return Next::Start;
        }
        Some(*t)
      }
      _ => None,
    };
    let mut b = Builder::new(sources.fonts, sources.images, sources.context);
    b.begin_page(page, self.tiled, tolerance);
    b.scene.straight = self.straight;
    b.levels.straight = self.straight;
    if !self.tiled {
      // a page of ink is mostly segments: one allocation instead of doubling a buffer of 100 MB and more
      b.scene.shapes[0].reserve(self.segments);
    }
    b.header(page, self.header_date);
    b.end_part();
    self.paused = b.pause();
    Next::Block(0, 0)
  }

  /// Lays out block `at` of the page, or more of it if `done` of its strokes or text items are.
  fn block(&mut self, page: &Page, at: usize, done: usize, sources: &mut Sources<'_>, in_steps: bool) -> Next {
    let block = &page.blocks[at];
    if self.hidden.contains(&block.id) {
      return Next::Block(at + 1, 0);
    }
    let origin = self.origins.get(&block.id).copied().unwrap_or(block.position);
    if let BlockContent::Text(t) = &block.content
      && in_steps
      && done < t.items.len()
    {
      let more = text_step(&t.items, done);
      // a text of one step is laid out right away
      if done > 0 || more.end < t.items.len() {
        let width = block.size.map(|s| s.width).filter(|w| *w > 0.0);
        let b = Builder::new(sources.fonts, sources.images, sources.context);
        self.shaped.extend(b.shape_items(&t.items[more.clone()], width));
        return Next::Block(at, more.end);
      }
    }
    let paused = std::mem::take(&mut self.paused);
    let mut b = Builder::go_on(paused, sources.fonts, sources.images, sources.context);
    let mut next = Next::Block(at + 1, 0);
    let rect = match &block.content {
      BlockContent::Ink(ink) => {
        if done == 0 {
          b.begin_part(block, origin);
        }
        let more = stroke_step(&ink.strokes, done);
        let strokes = &ink.strokes[more.clone()];
        b.ink(strokes, origin, Some(block.id));
        self.ink_bounds = InkContent::extend_bounds(self.ink_bounds, strokes);
        if more.end < ink.strokes.len() {
          next = Next::Block(at, more.end);
          None
        } else {
          let rect = b.ink_rect(self.ink_bounds.take(), block.id, origin);
          b.end_part();
          Some(rect)
        }
      }
      _ => {
        b.pool = Pool::new(&mut self.shaped);
        Some(b.block_part(block, origin))
      }
    };
    if let Some(rect) = rect {
      b.scene.blocks.insert(block.id, rect);
    }
    self.paused = b.pause();
    self.shaped.clear();
    next
  }

  fn end(&mut self) -> Next {
    let Paused { scene, levels, .. } = &mut self.paused;
    scene.fit();
    scene.ink.finish();
    let motion = &mut scene.shapes[detail::MOTION_LEVEL];
    if self.tiled && (levels.motion_tolerance.is_none() || motion.len() > MOTION_SHAPES) {
      if self.tried < detail::MOTION_TOLERANCES.len() {
        // Drop the underestimated build before retrying so page buffers never coexist.
        self.paused = Paused::default();
        return Next::Start;
      }
      levels.motion_tolerance = None;
      *motion = Vec::new();
      for stroke in scene.strokes.values_mut() {
        stroke.ranges[detail::MOTION_LEVEL] = 0..0;
      }
    }
    scene.motion_tolerance = levels.motion_tolerance;
    scene.highlighter_runs = shape_runs(&scene.highlighter, 0..scene.highlighter.len() as u32);
    Next::Runs(0)
  }
}

/// The strokes of a page that are no highlighter.
fn lines(page: &Page) -> impl Iterator<Item = &Stroke> {
  let ink = page.blocks.iter().filter_map(|b| match &b.content {
    BlockContent::Ink(ink) => Some(&ink.strokes),
    _ => None,
  });
  ink.flatten().filter(|s| s.tool != InkTool::Highlighter)
}

/// How much of the ink's segments `tolerance` keeps, from the first strokes.
fn motion_share(page: &Page, tolerance: f32) -> f64 {
  let (mut sample, mut kept) = (0, 0);
  let (mut curve, mut simple) = (shape::CurveLine::default(), Vec::new());
  for stroke in lines(page).take(256) {
    let line = shape::stroke_polyline(stroke, &mut curve);
    detail::motion(&line, stroke.has_variable_width(), tolerance, &mut simple);
    sample += stroke.points.len().max(2) - 1;
    kept += simple.len().max(2) - 1;
  }
  if sample == 0 { 0.0 } else { kept as f64 / sample as f64 }
}

/// The items from `from` on that `size` allows for one step, at least one.
fn step<T>(items: &[T], from: usize, most: usize, size: impl Fn(&T) -> usize) -> Range<usize> {
  let mut sum = 0;
  let more = items[from..].iter().take_while(|i| {
    let first = sum == 0;
    sum += size(i).max(1);
    first || sum <= most
  });
  from..from + more.count()
}

fn stroke_step(strokes: &[Stroke], from: usize) -> Range<usize> {
  step(strokes, from, STEP_POINTS, |s| s.points.len())
}

fn text_step(items: &[TextItem], from: usize) -> Range<usize> {
  step(items, from, STEP_TEXT, text_len)
}

fn text_len(item: &TextItem) -> usize {
  match item {
    TextItem::Paragraph(p) => p.runs.iter().map(|r| r.text.len()).sum(),
    TextItem::Table(t) => {
      let cells = t.rows.iter().flat_map(|r| &r.cells);
      cells.flat_map(|c| &c.items).map(text_len).sum()
    }
    _ => 0,
  }
}

/// The culling runs of each command at `level`.
fn runs(scene: &Scene, level: usize) -> Vec<Vec<Run>> {
  let of = |cmd: &Cmd| match cmd {
    Cmd::Flat(_) if level == 0 => flat_runs(&scene.flat, cmd),
    _ if scene.shapes[level].is_empty() => Vec::new(),
    Cmd::Shapes(ranges) => shape_runs(&scene.shapes[level], ranges[level].clone()),
    Cmd::InkTiles(i) if level > 0 => shape_runs(&scene.shapes[level], scene.ink.layers[*i].coarse[level].clone()),
    _ => Vec::new(),
  };
  scene.cmds.iter().map(of).collect()
}

#[cfg(test)]
mod tests {
  use super::*;
  use oxnote_core::{
    Block, Color, InkContent, InkPoint, Notebook, PageId, Paragraph, Size, StrokeId, Table, TableCell, TableRow,
    TextContent, TextRun,
  };

  fn paragraph(i: usize) -> TextItem {
    TextItem::Paragraph(Paragraph {
      runs: vec![TextRun::plain(format!(
        "{i} {}",
        "some words to break into lines ".repeat(6)
      ))],
      ..Default::default()
    })
  }

  fn text(x: f32, items: Vec<TextItem>) -> Block {
    let mut b = Block::new(Point::new(x, 40.0), BlockContent::Text(TextContent { items }));
    b.size = Some(Size::new(200.0, 0.0));
    b
  }

  fn ink(strokes: usize) -> Block {
    let stroke = |i: usize| Stroke {
      id: StrokeId::new(),
      tool: [InkTool::Pen, InkTool::Highlighter, InkTool::Pen][i % 3],
      color: Color::BLACK,
      width: 1.5,
      fit_to_curve: false,
      flat_ends: false,
      points: (0..300)
        .map(|p| InkPoint::new(p as f32, 9.0 * i as f32 + (p as f32 * 0.2).sin() * 8.0))
        .collect::<Vec<_>>()
        .into(),
    };
    let strokes = (0..strokes).map(stroke).collect();
    Block::new(Point::new(300.0, 10.0), BlockContent::Ink(InkContent { strokes }))
  }

  /// Curves have fewer points than the lines they replaced: a page of them must not lose its tiles and the level for
  /// whole-page views to that, which made it slower at 100 % (M18-8).
  #[test]
  fn a_page_of_curves_gets_tiles_as_early_as_one_of_lines() {
    let tiled = |curve: bool, points: usize| {
      let mut page = Page::new("");
      let mut block = ink(1);
      let BlockContent::Ink(ink) = &mut block.content else {
        unreachable!()
      };
      for s in &mut ink.strokes {
        s.fit_to_curve = curve;
        s.points = s.points.iter().take(points).collect();
      }
      page.blocks.push(block);
      Layout::new(&page, &Notebook::new("t"), crate::format_header_date, 160).tiled
    };
    assert_eq!([tiled(false, 161), tiled(false, 162)], [false, true]);
    assert_eq!([tiled(true, 129), tiled(true, 130)], [false, true]);
  }

  /// A page laid out in steps is the one laid out at once, and no step takes a whole block of ink or a whole long text.
  #[test]
  fn steps_make_the_same_page() {
    let row = |i| TableRow {
      cells: vec![TableCell {
        items: vec![paragraph(i)],
        ..Default::default()
      }],
      ..Default::default()
    };
    let table = TextItem::Table(Table {
      rows: (0..4).map(row).collect(),
      ..Default::default()
    });
    let long = (0..60)
      .map(paragraph)
      .chain([table])
      .chain((0..20).map(paragraph))
      .collect();
    let page = Page {
      id: PageId::new(),
      title: "Title".into(),
      level: 0,
      created_ms: Some(0),
      modified_ms: None,
      author: None,
      background: None,
      blocks: vec![
        ink(1),
        text(0.0, vec![paragraph(1)]),
        text(210.0, long),
        ink(90),
        ink(0),
        text(0.0, vec![]),
      ],
    };
    let nb = Notebook::new("t");
    let images = HashMap::new();
    for threshold in [usize::MAX, 1] {
      let mut fonts = Fonts::new(false);
      let date = crate::format_header_date;
      let whole = Scene::build(&page, &nb, &mut fonts, &images, date, threshold, false);
      let mut layout = Layout::new(&page, &nb, date, threshold);
      let mut sources = Sources {
        context: &nb,
        fonts: &mut fonts,
        images: &images,
      };
      let mut steps = 1;
      let scene = loop {
        if let Some(scene) = layout.go_on(&page, &mut sources, Some(&mut || true)) {
          break scene;
        }
        steps += 1;
      };
      // the ink has 27 000 points, the long text 16 000 bytes
      assert!(steps > 6 + 13 + 8, "{threshold}: {steps} steps");
      assert_eq!(scene.prints, whole.prints);
      assert_eq!(scene.cmds, whole.cmds);
      assert_eq!(scene.runs, whole.runs);
      assert_eq!(scene.highlighter_runs, whole.highlighter_runs);
      assert_eq!(scene.strokes, whole.strokes);
      assert_eq!(scene.blocks, whole.blocks);
      assert_eq!(scene.bounds, whole.bounds);
      assert_eq!(scene.motion_tolerance, whole.motion_tolerance);
      assert_eq!(format!("{:?}", scene.parts), format!("{:?}", whole.parts));
      let texts = |s: &Scene| -> Vec<_> { s.texts.iter().map(|t| (t.print, t.origin, t.size)).collect() };
      assert_eq!(texts(&scene), texts(&whole));
    }
  }
}
