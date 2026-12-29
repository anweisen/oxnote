//! Page text from the glyphs hayro's interpreter shows: spaces where the gap to the previous glyph is wider than a
//! fraction of the font size, line breaks where the baseline moves.

use hayro::hayro_interpret::font::GlyphRun;
use hayro::hayro_interpret::hayro_cmap::{BfString, WritingMode};
use hayro::hayro_interpret::hayro_syntax::page::Page;
use hayro::hayro_interpret::util::TransformExt;
use hayro::hayro_interpret::{
  BlendMode, ClipPath, Context, Device, DrawMode, DrawProps, Image, ImageDrawProps, InterpreterCache,
  InterpreterSettings, RenderContent, SoftMask, interpret_page,
};
use hayro::kurbo::{Affine, BezPath, Point, Rect, Vec2};
use oxnote_core::Size;

use crate::lines::{Collector, GLYPH_WORD, PageLines, PlacedGlyph, glyph_flags};

/// Glyph widths are in 1/1000 of the font size (hayro's `UNITS_PER_EM`).
const UNITS: f64 = 1000.0;
/// A gap wider than this many font sizes is a space.
const SPACE_GAP: f64 = 0.15;
/// Moving the baseline by more than this many font sizes starts a new line.
const LINE_MOVE: f64 = 0.5;

/// Text whose direction rises or falls by more than this per unit is not horizontal.
const HORIZONTAL: f64 = 0.004;

pub(crate) fn page_text<'a>(page: &Page<'a>, cache: &InterpreterCache<'a>) -> String {
  let mut device = TextDevice::default();
  interpret(page, cache, &mut device);
  device.text
}

/// The horizontal text lines of `page` as displayed.
pub(crate) fn page_lines<'a>(page: &Page<'a>, size: Size, cache: &InterpreterCache<'a>) -> PageLines {
  let mut device = LineDevice {
    size,
    glyphs: Collector::default(),
  };
  interpret(page, cache, &mut device);
  device.glyphs.finish(size)
}

fn interpret<'a>(page: &Page<'a>, cache: &InterpreterCache<'a>, device: &mut impl Device<'a>) {
  let (w, h) = page.render_dimensions();
  let settings = InterpreterSettings {
    render_content: RenderContent::PAGE,
    ..Default::default()
  };
  let mut ctx = Context::new(
    page.initial_transform(true).to_kurbo(),
    Rect::new(0.0, 0.0, w as f64, h as f64),
    cache,
    page.xref(),
    settings,
  );
  interpret_page(page, &mut ctx, device);
}

#[derive(Default)]
struct TextDevice {
  text: String,
  /// End of the previous glyph (where the next one starts without a gap), its baseline direction and font size.
  last: Option<(Point, Vec2, f64)>,
  /// First glyph origin and glyph count of the previous run, to skip the stroke pass of fill-and-stroke text.
  last_run: Option<(Point, usize)>,
}

impl TextDevice {
  fn push_glyph(&mut self, t: Affine, advance: f64, s: Option<BfString>) {
    let origin = t * Point::ZERO;
    let end = t * Point::new(advance, 0.0);
    let dir = end - origin;
    let size = (t * Point::new(0.0, UNITS) - origin).hypot();
    if !(origin.x.is_finite() && origin.y.is_finite() && size.is_finite()) || size <= 0.0 {
      return;
    }
    let s = match s {
      Some(BfString::Char(c)) => c.to_string(),
      Some(BfString::String(s)) => s,
      None => return,
    };
    if let Some((prev_end, prev_dir, prev_size)) = self.last {
      let em = size.max(prev_size);
      let d = origin - prev_end;
      // distance along and across the previous glyph's baseline
      let unit = match prev_dir.hypot() {
        l if l > 1e-9 => prev_dir / l,
        _ => Vec2::new(1.0, 0.0),
      };
      let along = d.dot(unit);
      let across = d.cross(unit).abs();
      let ends_in_space = self.text.ends_with(char::is_whitespace) || self.text.is_empty();
      if across > LINE_MOVE * em || along < -2.0 * em {
        if !self.text.ends_with('\n') {
          self.text.truncate(self.text.trim_end_matches([' ', '\t']).len());
          self.text.push('\n');
        }
      } else if along > SPACE_GAP * em && !ends_in_space && !s.starts_with(char::is_whitespace) {
        self.text.push(' ');
      }
    }
    for c in s.chars() {
      match c {
        '\0' => {}
        c if c.is_whitespace() => {
          if !self.text.is_empty() && !self.text.ends_with(char::is_whitespace) {
            self.text.push(' ');
          }
        }
        c => self.text.push(c),
      }
    }
    self.last = Some((end, dir, size));
  }
}

impl<'a> Device<'a> for TextDevice {
  fn draw_path(&mut self, _: &BezPath, _: DrawProps<'a>, _: &DrawMode) {}
  fn push_clip_path(&mut self, _: &ClipPath) {}
  fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'a>>, _: BlendMode, _: bool, _: bool) {}
  fn draw_image(&mut self, _: Image<'a, '_>, _: ImageDrawProps<'a>) {}
  fn pop_clip(&mut self) {}
  fn pop_transparency_group(&mut self) {}

  fn draw_glyph_run(&mut self, run: &GlyphRun<'_, 'a>, props: DrawProps<'a>, mode: &DrawMode) {
    let glyphs = run.glyphs();
    let Some(first) = glyphs.first() else { return };
    let key = ((props.transform * first.transform()) * Point::ZERO, glyphs.len());
    if matches!(mode, DrawMode::Stroke(_)) && self.last_run == Some(key) {
      return;
    }
    self.last_run = Some(key);
    for g in glyphs {
      let t = props.transform * g.transform();
      let advance = g.advance_width().map_or(UNITS / 2.0, f64::from);
      self.push_glyph(t, advance, g.as_unicode());
    }
  }
}

struct LineDevice {
  size: Size,
  glyphs: Collector,
}

impl LineDevice {
  fn push_glyph(&mut self, t: Affine, advance: f64, flags: u8) {
    let [a, b, c, d, x, y] = t.as_coeffs();
    let (origin, dir, up) = (Point::new(x, y), Vec2::new(a, b) * advance, Vec2::new(c, d) * UNITS);
    let size = up.hypot();
    let on_page =
      (0.0..=f64::from(self.size.width)).contains(&origin.x) && (0.0..=f64::from(self.size.height)).contains(&origin.y);
    // upright and left to right; comparisons with NaN are false
    if on_page && size > 1.0 && size.is_finite() && up.y < 0.0 && dir.x > 0.0 && dir.y.abs() <= HORIZONTAL * dir.x {
      self.glyphs.push(PlacedGlyph {
        x0: origin.x as f32,
        x1: (origin.x + dir.x) as f32,
        baseline: origin.y as f32,
        size: size as f32,
        flags,
      });
    }
  }
}

impl<'a> Device<'a> for LineDevice {
  fn draw_path(&mut self, _: &BezPath, _: DrawProps<'a>, _: &DrawMode) {}
  fn push_clip_path(&mut self, _: &ClipPath) {}
  fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'a>>, _: BlendMode, _: bool, _: bool) {}
  fn draw_image(&mut self, _: Image<'a, '_>, _: ImageDrawProps<'a>) {}
  fn pop_clip(&mut self) {}
  fn pop_transparency_group(&mut self) {}

  fn draw_glyph_run(&mut self, run: &GlyphRun<'_, 'a>, props: DrawProps<'a>, _: &DrawMode) {
    if matches!(run.writing_mode(), WritingMode::Vertical) {
      return;
    }
    // text both filled and stroked comes twice: the lines merge doubled glyphs
    for g in run.glyphs() {
      let (space, flags) = match g.as_unicode() {
        Some(BfString::Char(c)) => (c.is_whitespace() || c == '\0', glyph_flags([c])),
        Some(BfString::String(s)) => (s.chars().all(char::is_whitespace), glyph_flags(s.chars())),
        None => (false, GLYPH_WORD),
      };
      if !space {
        let advance = g.advance_width().map_or(UNITS / 2.0, f64::from);
        self.push_glyph(props.transform * g.transform(), advance, flags);
      }
    }
  }
}

trait AdvanceWidth {
  fn advance_width(&self) -> Option<f32>;
}

impl AdvanceWidth for hayro::hayro_interpret::font::Glyph<'_> {
  fn advance_width(&self) -> Option<f32> {
    use hayro::hayro_interpret::font::Glyph;
    match self {
      Glyph::Outline(g) => g.advance_width(),
      Glyph::Type3(g) => g.advance_width(),
    }
  }
}
