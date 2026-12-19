use std::io::Read;

use onenote_parser::contents::{
  Content, EmbeddedFile, EmbeddedObject, FileDataStatus, Image, OutlineElement, OutlineItem, ParagraphStyling,
  RichText, Table as OneTable,
};
use onenote_parser::page::{
  Page as OnePage, PageBackground as OneBackground, PageContent, RuleLineKind, RuleLines as OneLines,
};
use onenote_parser::property::common::ColorRef;
use onenote_parser::property::rich_text::ParagraphAlignment;
use oxnote_core::{
  Alignment, AssetId, Block, BlockContent, BlockId, Color, FileContent, ImageContent, LineSet, ListKind, ListMarker,
  MarginLine, NodeId, Page, PageBackground, Paragraph, Point, Rect, RuleLines, Size, Table, TableCell, TableRow, Tag,
  TextContent, TextItem, TextRun, TextStyle,
};
use uuid::Uuid;

use crate::printout::PrintoutCandidate;
use crate::{AssetSink, ImportError, Importer, PT_PER_HALF_INCH};

/// Per-page conversion state: deterministic id generation and the page's warning location.
pub(crate) struct PageCtx<'a, 's, S: AssetSink> {
  pub imp: &'a mut Importer<'s, S>,
  ns: Uuid,
  counter: u64,
  pub location: String,
  pub printouts: Vec<PrintoutCandidate>,
  pub pdf_files: Vec<(String, AssetId)>,
}

fn half_inch(v: f32) -> f32 {
  v * PT_PER_HALF_INCH
}

/// OneNote's page XML has no alpha for rule lines, so the stored alpha is ignored.
fn line_color(set: &OneLines) -> Option<Color> {
  set.color().map(|c| Color::rgb(c.r(), c.g(), c.b()))
}

/// One direction of OneNote rule lines: kind, spacing in half inches, colour.
type RawLines = (RuleLineKind, Option<f32>, Option<Color>);

/// Maps OneNote's page colour and rule lines to the model; sets it cannot use are skipped with a warning.
fn background(
  color: Option<ColorRef>,
  horizontal: Option<RawLines>,
  vertical: Option<RawLines>,
  warnings: &mut Vec<String>,
) -> Option<PageBackground> {
  let color = match color {
    Some(ColorRef::Manual { r, g, b }) => Some(Color::rgb(r, g, b)),
    Some(ColorRef::Auto) | None => None,
  };
  let mut lines = RuleLines::default();
  for (set, vertical) in [(horizontal, false), (vertical, true)] {
    let Some((kind, spacing, line_color)) = set else {
      continue;
    };
    match (kind, vertical) {
      (RuleLineKind::Lines, false) => lines.horizontal = line_set(spacing, line_color, warnings),
      (RuleLineKind::Lines, true) => lines.vertical = line_set(spacing, line_color, warnings),
      (RuleLineKind::Margin, true) => match line_color {
        Some(color) => lines.margin = Some(MarginLine { color }),
        None => warnings.push("skipped a margin line without a colour".into()),
      },
      (kind, _) => warnings.push(format!("skipped rule lines of unknown kind {kind:?}")),
    }
  }
  let lines = (lines != RuleLines::default()).then_some(lines);
  (color.is_some() || lines.is_some()).then_some(PageBackground { color, lines })
}

fn line_set(spacing: Option<f32>, color: Option<Color>, warnings: &mut Vec<String>) -> Option<LineSet> {
  let spacing = spacing.map(half_inch).filter(|s| s.is_finite() && *s > 0.0);
  let set = spacing.zip(color).map(|(spacing, color)| LineSet { spacing, color });
  if set.is_none() {
    warnings.push("skipped rule lines without a valid spacing or colour".into());
  }
  set
}

/// Page position of a top-level ink block: the container offset (half inches) plus the stroke bounds (points, from
/// [`PageCtx::ink`]). Strokes are page-relative when the offset is 0 (most pages) and container-relative otherwise
/// (seen in `desktop_missing_ink.one`, `scaled_ink.one` and a recycle-bin section of the fetched Joplin samples).
fn ink_position(offset_h: Option<f32>, offset_v: Option<f32>, stroke_bounds: Option<Rect>) -> Point {
  let origin = stroke_bounds.map(|b| b.origin).unwrap_or(Point::ZERO);
  Point::new(
    half_inch(offset_h.unwrap_or(0.0)) + origin.x,
    half_inch(offset_v.unwrap_or(0.0)) + origin.y,
  )
}

impl<'a, 's, S: AssetSink> PageCtx<'a, 's, S> {
  pub fn new(imp: &'a mut Importer<'s, S>, ns: Uuid, location: String) -> Self {
    Self {
      imp,
      ns,
      counter: 0,
      location,
      printouts: Vec::new(),
      pdf_files: Vec::new(),
    }
  }

  pub fn next_id(&mut self) -> Uuid {
    self.counter += 1;
    Uuid::new_v5(&self.ns, &self.counter.to_le_bytes())
  }

  pub fn warn(&mut self, message: impl Into<String>) {
    let location = self.location.clone();
    self.imp.warn(&location, message);
  }

  pub fn page(&mut self, page: &OnePage, out: &mut Page) -> Result<(), ImportError> {
    out.background = page.background().and_then(|bg| self.background(bg));
    for content in page.contents() {
      let block = match content {
        PageContent::Outline(outline) => {
          let mut items = Vec::new();
          self.outline_items(outline.items(), 0, &mut items)?;
          let position = Point::new(
            half_inch(outline.offset_horizontal().unwrap_or(0.0)),
            half_inch(outline.offset_vertical().unwrap_or(0.0)),
          );
          let mut block = self.block(position, BlockContent::Text(TextContent { items }));
          block.size = outline.layout_max_width().map(|w| Size::new(half_inch(w), 0.0));
          block
        }
        PageContent::Image(image) => {
          let position = Point::new(
            half_inch(image.offset_horizontal().unwrap_or(0.0)),
            half_inch(image.offset_vertical().unwrap_or(0.0)),
          );
          let content = self.image(image)?;
          let block = self.block(position, BlockContent::Image(content));
          self.note_printout(block.id, image);
          block
        }
        PageContent::EmbeddedFile(file) => {
          let position = Point::new(
            half_inch(file.offset_horizontal().unwrap_or(0.0)),
            half_inch(file.offset_vertical().unwrap_or(0.0)),
          );
          let content = self.file(file)?;
          self.block(position, BlockContent::File(content))
        }
        PageContent::Ink(ink) => {
          let (content, bounds) = self.ink(ink);
          if content.strokes.is_empty() {
            continue;
          }
          let position = ink_position(ink.offset_horizontal(), ink.offset_vertical(), bounds);
          self.block(position, BlockContent::Ink(content))
        }
        PageContent::Unknown => {
          self.warn("skipped page element of unknown type");
          continue;
        }
      };
      out.blocks.push(block);
    }
    self.resolve_printouts(out)
  }

  /// The page colour and rule lines; `None` for a plain page.
  fn background(&mut self, bg: &OneBackground) -> Option<PageBackground> {
    let raw = |set: &OneLines| (set.kind(), set.spacing(), line_color(set));
    let mut warnings = Vec::new();
    let out = background(
      bg.color(),
      bg.horizontal().map(raw),
      bg.vertical().map(raw),
      &mut warnings,
    );
    for warning in warnings {
      self.warn(warning);
    }
    out
  }

  fn block(&mut self, position: Point, content: BlockContent) -> Block {
    let mut block = Block::new(position, content);
    block.id = BlockId(self.next_id());
    block
  }

  fn outline_items(&mut self, items: &[OutlineItem], level: u8, out: &mut Vec<TextItem>) -> Result<(), ImportError> {
    for item in items {
      match item {
        OutlineItem::Element(e) => self.element(e, level, out)?,
        OutlineItem::Group(g) => self.outline_items(g.outlines(), level, out)?,
      }
    }
    Ok(())
  }

  fn element(&mut self, element: &OutlineElement, level: u8, out: &mut Vec<TextItem>) -> Result<(), ImportError> {
    let list = element
      .list_contents()
      .first()
      .map(|l| list_marker(l.list_format(), l.list_restart()));
    for content in element.contents() {
      match content {
        Content::RichText(text) => {
          let paragraph = self.paragraph(text, level, list.clone());
          out.push(TextItem::Paragraph(paragraph));
          for object in text.embedded_objects() {
            if let EmbeddedObject::Ink(container) = object {
              let (ink, _) = self.ink(container.ink());
              if !ink.strokes.is_empty() {
                out.push(TextItem::Ink(ink));
              }
            }
          }
          if !text.math_inline_objects().is_empty() {
            self.warn("inline math imported as plain text");
          }
        }
        Content::Table(table) => {
          let t = self.table(table)?;
          out.push(TextItem::Table(t));
        }
        Content::Image(image) => {
          let i = self.image(image)?;
          out.push(TextItem::Image(i));
        }
        Content::EmbeddedFile(file) => {
          let f = self.file(file)?;
          out.push(TextItem::File(f));
        }
        Content::Ink(ink) => {
          let (i, _) = self.ink(ink);
          if !i.strokes.is_empty() {
            out.push(TextItem::Ink(i));
          }
        }
        Content::Unknown => self.warn("skipped outline content of unknown type"),
      }
    }
    self.outline_items(element.children(), level.saturating_add(1), out)
  }

  fn paragraph(&mut self, text: &RichText, level: u8, list: Option<ListMarker>) -> Paragraph {
    Paragraph {
      id: NodeId(self.next_id()),
      level,
      list,
      alignment: match text.paragraph_alignment() {
        ParagraphAlignment::Center => Alignment::Center,
        ParagraphAlignment::Right => Alignment::Right,
        _ => Alignment::Left,
      },
      runs: runs(text),
      tags: text
        .note_tags()
        .iter()
        .filter_map(|tag| {
          let def = tag.definition()?;
          let checkbox = format!("{:?}", def.shape()).contains("CheckBox");
          Some(Tag {
            label: def.label().to_string(),
            checked: checkbox.then(|| tag.item_status().completed()),
          })
        })
        .collect(),
    }
  }

  fn table(&mut self, table: &OneTable) -> Result<Table, ImportError> {
    let id = NodeId(self.next_id());
    let rows = table
      .contents()
      .iter()
      .map(|row| {
        let id = NodeId(self.next_id());
        let cells = row
          .contents()
          .iter()
          .map(|cell| {
            let id = NodeId(self.next_id());
            let mut items = Vec::new();
            for element in cell.contents() {
              self.element(element, 0, &mut items)?;
            }
            Ok(TableCell {
              id,
              items,
              background: cell.background_color().map(|c| Color::rgb(c.r(), c.g(), c.b())),
            })
          })
          .collect::<Result<_, ImportError>>()?;
        Ok(TableRow { id, cells })
      })
      .collect::<Result<_, ImportError>>()?;
    Ok(Table {
      id,
      column_widths: table.col_widths().iter().map(|w| half_inch(*w)).collect(),
      borders: table.borders_visible(),
      rows,
    })
  }

  fn image(&mut self, image: &Image) -> Result<ImageContent, ImportError> {
    let primary = match image.data_status() {
      FileDataStatus::Available => image.read().and_then(|r| self.read_all(r, "image")),
      status => {
        self.warn(format!("image without data ({status:?})"));
        None
      }
    };
    let mut ext = image
      .extension()
      .map(|e| e.trim_start_matches('.').to_ascii_lowercase());
    let mut data = primary;
    // EMF/WMF/TIFF do not display in browsers; OneNote may store a PNG fallback next to them.
    let needs_fallback = matches!(ext.as_deref(), Some("emf" | "wmf" | "tif" | "tiff")) || data.is_none();
    if needs_fallback
      && let Some(web) = image.web_picture()
      && web.data_status() == FileDataStatus::Available
      && let Some(bytes) = self.read_all(web.read(), "image fallback")
    {
      data = Some(bytes);
      ext = web.extension().map(|e| e.trim_start_matches('.').to_ascii_lowercase());
    }
    if !image.embeds().is_empty() {
      self.warn("embedded web content (iframe) on image not imported");
    }
    let file_name = image
      .image_filename()
      .map(str::to_string)
      .or_else(|| ext.as_ref().map(|e| format!("image.{e}")));
    let asset = data.map(|d| self.imp.store_asset(d, file_name)).transpose()?;
    let size = display_size(
      image.picture_width().zip(image.picture_height()),
      image.layout_max_width().zip(image.layout_max_height()),
      image.displayed_page_number().is_some(),
    );
    Ok(ImageContent {
      asset,
      size,
      alt_text: image
        .alt_text()
        .or(image.text())
        .map(str::to_string)
        .filter(|s| !s.trim().is_empty()),
      link: image.hyperlink_url().map(str::to_string),
      background: image.is_background(),
    })
  }

  fn file(&mut self, file: &EmbeddedFile) -> Result<FileContent, ImportError> {
    let name = file.filename().to_string();
    let asset = match file.data_status() {
      FileDataStatus::Available => self
        .read_all(file.read(), "attachment")
        .map(|d| {
          let is_pdf = d.starts_with(b"%PDF-");
          let id = self.imp.store_asset(d, Some(name.clone()))?;
          if is_pdf {
            self.pdf_files.push((name.clone(), id));
          }
          Ok(id)
        })
        .transpose()?,
      status => {
        self.warn(format!(
          "attachment {name:?} without data ({status:?}), possibly stored in a _onefiles folder"
        ));
        None
      }
    };
    Ok(FileContent { asset, file_name: name })
  }

  fn read_all(&mut self, mut reader: Box<dyn Read>, what: &str) -> Option<Vec<u8>> {
    let mut buf = Vec::new();
    match reader.read_to_end(&mut buf) {
      Ok(_) => Some(buf),
      Err(e) => {
        self.warn(format!("failed to read {what}: {e}"));
        None
      }
    }
  }
}

fn list_marker(format: &[char], restart: Option<i32>) -> ListMarker {
  // MS-ONE 2.3.20: U+FFFD marks where the item number is substituted, so its presence means an ordered list
  let ordered = format.contains(&'\u{fffd}');
  let text: String = format.iter().filter(|c| **c != '\u{fffd}' && !c.is_control()).collect();
  ListMarker {
    kind: if ordered { ListKind::Ordered } else { ListKind::Bullet },
    format: (!text.is_empty()).then_some(text),
    start: restart,
  }
}

fn color(c: Option<ColorRef>) -> Option<Color> {
  match c? {
    ColorRef::Manual { r, g, b } => Some(Color::rgb(r, g, b)),
    ColorRef::Auto => None,
  }
}

fn style(s: &ParagraphStyling) -> TextStyle {
  TextStyle {
    bold: s.bold(),
    italic: s.italic(),
    underline: s.underline(),
    strikethrough: s.strikethrough(),
    superscript: s.superscript(),
    subscript: s.subscript(),
    font: s.font().map(str::to_string),
    size: s.font_size().map(|half_points| half_points as f32 / 2.0),
    color: color(s.font_color()),
    highlight: color(s.highlight()),
  }
}

/// Split the paragraph text at the UTF-16 run boundaries OneNote stores, drop hidden hyperlink markers and attach
/// link targets to the visible runs.
fn runs(text: &RichText) -> Vec<TextRun> {
  let s = text.text();
  // byte offset of every UTF-16 code unit, plus the end
  let mut offsets = Vec::with_capacity(s.len() + 1);
  for (byte, ch) in s.char_indices() {
    for _ in 0..ch.len_utf16() {
      offsets.push(byte);
    }
  }
  offsets.push(s.len());
  let total = (offsets.len() - 1) as u32;
  let byte_at = |unit: u32| offsets.get(unit.min(total) as usize).copied().unwrap_or(s.len());

  let formatting = text.text_run_formatting();
  let indices = text.text_run_indices();
  let links = text.hyperlinks();

  let mut spans: Vec<(u32, u32, Option<&ParagraphStyling>)> = Vec::new();
  if formatting.is_empty() {
    spans.push((0, total, None));
  } else {
    let mut start = 0;
    for (i, f) in formatting.iter().enumerate() {
      let end = indices.get(i).copied().unwrap_or(total).clamp(start, total);
      spans.push((start, end, Some(f)));
      start = end;
    }
    if start < total {
      spans.push((start, total, formatting.last()));
    }
  }

  let base = style(text.paragraph_style());
  let mut out: Vec<TextRun> = Vec::new();
  for (start, end, f) in spans {
    if start >= end || f.is_some_and(|f| f.hidden()) {
      continue;
    }
    let raw = &s[byte_at(start)..byte_at(end)];
    if raw.starts_with('\u{fddf}') {
      // unmarked hyperlink field code; the visible text follows in its own run
      continue;
    }
    let chunk = raw.replace('\u{fddf}', "").replace('\u{000b}', "\n");
    if chunk.is_empty() {
      continue;
    }
    let style = f.map(style).unwrap_or_else(|| base.clone());
    let link = links
      .iter()
      .find(|l| l.start() <= start && start < l.end())
      .map(|l| l.target().to_string());
    match out.last_mut() {
      Some(prev) if prev.style == style && prev.link == link => prev.text.push_str(&chunk),
      _ => out.push(TextRun {
        text: chunk,
        style,
        link,
      }),
    }
  }
  out
}

/// Printout pages (`DisplayedPageNumber` set) carry a 0.72 pt (0.01 in) border per side in OneNote's layout,
/// adding 1.44 pt (0.04 half inches) to both width and height on top of `LayoutMaxWidth`/`LayoutMaxHeight`.
/// oxnote enlarges the image box by this amount rather than drawing a separate frame (scaling the bitmap ~0.3 %,
/// below 1 px at 100 % zoom).
const PRINTOUT_BORDER_PT: f32 = 1.44;

/// Size an image is shown at, from OneNote's half-inch values: the `layout` box when there is one, else the
/// picture's natural size (its pixels at the image's dpi, or at 96 dpi). Printout pages (`printout = true`,
/// `DisplayedPageNumber` set) enlarge the box by [`PRINTOUT_BORDER_PT`] per axis to match OneNote's page XML.
/// Checked against OneNote's COM page XML on a real notebook (all 348 page-level images exact: 201 printout pages
/// +1.44 pt, 111 user-resized and 36 unresized non-printout images unchanged) and the public sample. User-resized
/// printouts are unmeasured: `onenote_parser` parses `IsLayoutSizeSetByUser` (`0x08001CBD`) internally but does not
/// expose it on `Image`, so they cannot be distinguished yet.
fn display_size(picture: Option<(f32, f32)>, layout: Option<(f32, f32)>, printout: bool) -> Option<Size> {
  let ok = |(w, h): (f32, f32)| (w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0).then_some((w, h));
  let (w, h) = layout.and_then(ok).or(picture.and_then(ok))?;
  let border = if printout { PRINTOUT_BORDER_PT } else { 0.0 };
  Some(Size::new(half_inch(w) + border, half_inch(h) + border))
}

#[cfg(test)]
mod size_tests {
  use super::*;

  fn assert_near(actual: Size, w: f32, h: f32) {
    assert!(
      (actual.width - w).abs() < 0.01 && (actual.height - h).abs() < 0.01,
      "got {actual:?}, expected ({w}, {h})"
    );
  }

  #[test]
  fn printout_images_add_onenotes_border() {
    // public sample (New Section Group, Test Page 3): layout 446.25 x 631.5 pt -> OneNote 447.69 x 632.94 pt
    let s = display_size(Some((18.583334, 26.3125)), Some((12.395833, 17.541666)), true).unwrap();
    assert_near(s, 447.69, 632.94);

    // 127.7 dpi A4 printout scan (M9-1): layout 595.32 x 841.92 pt -> OneNote 596.76 x 843.36 pt (596.8 x 843.4)
    let s = display_size(Some((12.376587, 17.530886)), Some((16.536667, 23.386635)), true).unwrap();
    assert_near(s, 596.76, 843.36);

    // 75 % A4 printout: layout 446.49 x 631.44 pt -> OneNote 447.93 x 632.88 pt
    let s = display_size(Some((18.583334, 26.291666)), Some((12.4025, 17.539999)), true).unwrap();
    assert_near(s, 447.93, 632.88);
  }

  #[test]
  fn non_printout_images_use_exact_layout_box() {
    // auto-fit to 360 pt wide
    let s = display_size(Some((21.208334, 27.041666)), Some((10.0, 12.750491)), false).unwrap();
    assert_near(s, 360.0, 459.01767);

    // unresized image smaller than the auto-fit box (layout equals picture)
    let s = display_size(Some((9.416667, 4.9166665)), Some((9.416667, 4.9166665)), false).unwrap();
    assert_near(s, 339.0, 177.0);

    // user-resized picture
    let s = display_size(Some((26.895834, 53.604168)), Some((6.6950407, 13.343406)), false).unwrap();
    assert_near(s, 241.02147, 480.3626);
  }

  #[test]
  fn display_size_fallbacks_and_invalid_values() {
    assert_eq!(display_size(None, Some((2.0, 1.0)), false), Some(Size::new(72.0, 36.0)));
    assert_eq!(
      display_size(Some((2.0, 1.0)), Some((f32::NAN, 1.0)), false),
      Some(Size::new(72.0, 36.0))
    );
    assert_eq!(display_size(Some((0.0, 1.0)), None, true), None);
    let s = display_size(Some((2.0, 1.0)), None, true).unwrap();
    assert_near(s, 73.44, 37.44);
  }
}

#[cfg(test)]
mod ink_position_tests {
  use super::*;

  #[test]
  fn page_relative_strokes_sit_at_their_bounds() {
    let b = Rect::new(120.0, 900.0, 40.0, 10.0);
    assert_eq!(ink_position(Some(0.0), Some(0.0), Some(b)), Point::new(120.0, 900.0));
    assert_eq!(ink_position(None, None, Some(b)), Point::new(120.0, 900.0));
  }

  #[test]
  fn container_offsets_move_container_relative_strokes() {
    // values from the fetched desktop_missing_ink.one: offset in half inches, strokes start at 50 ink units
    let first = 50.0 * crate::PT_PER_INK_UNIT;
    let b = Rect::new(first, first, 30.0, 5.0);
    let p = ink_position(Some(7.986877), Some(42.38321), Some(b));
    assert!((p.x - 288.95).abs() < 0.05 && (p.y - 1527.21).abs() < 0.05, "{p:?}");
    // a negative offset (scaled_ink.one) lifts page-far strokes back up
    let b = Rect::new(97.6, 796.4, 10.0, 10.0);
    let p = ink_position(Some(0.0), Some(-19.033731), Some(b));
    assert!((p.y - 111.2).abs() < 0.1, "{p:?}");
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  const BLUE: Color = Color::rgb(0xca, 0xeb, 0xfd);

  fn run(horizontal: Option<RawLines>, vertical: Option<RawLines>) -> (Option<PageBackground>, Vec<String>) {
    let mut warnings = Vec::new();
    let bg = background(None, horizontal, vertical, &mut warnings);
    (bg, warnings)
  }

  #[test]
  fn ruled_lines_with_margin_map_to_points() {
    let (bg, warnings) = run(
      Some((RuleLineKind::Lines, Some(0.66), Some(BLUE))),
      Some((RuleLineKind::Margin, Some(1.5748), Some(Color::rgb(0xff, 0x50, 0x50)))),
    );
    let lines = bg.unwrap().lines.unwrap();
    assert!((lines.horizontal.unwrap().spacing - 23.76).abs() < 1e-3);
    assert_eq!(lines.vertical, None);
    assert_eq!(
      lines.margin,
      Some(MarginLine {
        color: Color::rgb(0xff, 0x50, 0x50)
      })
    );
    assert!(warnings.is_empty(), "{warnings:?}");
  }

  #[test]
  fn margin_line_without_colour_is_skipped_with_a_warning() {
    let (bg, warnings) = run(
      Some((RuleLineKind::Lines, Some(0.66), Some(BLUE))),
      Some((RuleLineKind::Margin, Some(1.5748), None)),
    );
    assert_eq!(bg.unwrap().lines.unwrap().margin, None);
    assert_eq!(warnings, ["skipped a margin line without a colour"]);
  }

  #[test]
  fn unknown_kinds_and_a_horizontal_margin_are_skipped_with_a_warning() {
    let (bg, warnings) = run(
      Some((RuleLineKind::Margin, Some(0.66), Some(BLUE))),
      Some((RuleLineKind::Unknown(2), Some(0.66), Some(BLUE))),
    );
    assert_eq!(bg, None);
    assert_eq!(
      warnings,
      [
        "skipped rule lines of unknown kind Margin",
        "skipped rule lines of unknown kind Unknown(2)"
      ]
    );
  }

  #[test]
  fn invalid_spacing_or_missing_colour_is_skipped_with_a_warning() {
    for (spacing, color) in [
      (Some(0.0), Some(BLUE)),
      (Some(f32::NAN), Some(BLUE)),
      (None, Some(BLUE)),
      (Some(0.66), None),
    ] {
      let (bg, warnings) = run(Some((RuleLineKind::Lines, spacing, color)), None);
      assert_eq!(bg, None, "{spacing:?} {color:?}");
      assert_eq!(warnings, ["skipped rule lines without a valid spacing or colour"]);
    }
  }

  #[test]
  fn automatic_page_colour_alone_is_no_background() {
    let mut warnings = Vec::new();
    assert_eq!(background(Some(ColorRef::Auto), None, None, &mut warnings), None);
    let yellow = background(
      Some(ColorRef::Manual {
        r: 0xff,
        g: 0xf2,
        b: 0xcc,
      }),
      None,
      None,
      &mut warnings,
    );
    assert_eq!(
      yellow,
      Some(PageBackground {
        color: Some(Color::rgb(0xff, 0xf2, 0xcc)),
        lines: None
      })
    );
    assert!(warnings.is_empty());
  }
}
