use std::collections::HashMap;
use std::fmt::Write;

use oxnote_core::{
  Alignment, AssetId, Block, BlockContent, FileContent, ImageContent, InkContent, ListKind, Notebook, Page,
  PdfPageContent, Point, Rect, TextItem, TextRun,
};

use crate::highlight::{Cover, layers, text_covers};
use crate::svg::{has_highlighter, ink_painted_bounds, num, svg};
use crate::{IndexEntry, absolute_positions, url_path};

/// The canvas size above is an estimate (text height is unknown without layout); with scripts enabled, fit it to the
/// rendered blocks.
const FIT: &str = "(function(){var c=document.querySelector('.canvas'),w=0,h=0;c.querySelectorAll('.block').forEach(function(b){w=Math.max(w,b.offsetLeft+b.scrollWidth);h=Math.max(h,b.offsetTop+b.scrollHeight);});c.style.width=(w+32)+'px';c.style.height=(h+32)+'px';})();";

const STYLE: &str = r#"
:root { color-scheme: light; }
body { margin: 0; min-width: max-content; background: #f3f3f3; font-family: Calibri, Carlito, "Segoe UI", sans-serif; font-size: 11pt; color: #111; }
header { padding: 12pt 24pt; background: #fff; border-bottom: 1px solid #ddd; }
header h1 { margin: 0; font-size: 20pt; font-weight: 400; }
header .meta { color: #666; font-size: 9pt; }
.canvas { position: relative; margin: 24pt; background: #fff; box-shadow: 0 1px 3px rgba(0,0,0,.15); }
.block { position: absolute; }
.block p { margin: 0 0 2pt 0; white-space: pre-wrap; }
.block .marker { display: inline-block; min-width: 14pt; }
.block table { border-collapse: collapse; margin: 2pt 0; }
.block table.borders td { border: 1px solid #999; }
.block td { padding: 2pt 4pt; vertical-align: top; }
.block img { display: block; }
.block svg { display: block; overflow: visible; }
.strokes, .strokes > svg { position: relative; }
.highlighter { position: absolute; left: 0; top: 0; mix-blend-mode: multiply; }
.file { display: inline-block; padding: 4pt 8pt; border: 1px solid #ccc; border-radius: 4pt; background: #fafafa; }
.missing { padding: 4pt; border: 1px dashed #c33; color: #c33; font-size: 9pt; }
.pdf-page { outline: 1px solid #ccc; }
.tag { font-size: 9pt; color: #555; margin-right: 4pt; }
"#;

/// Render a page as a standalone HTML document with absolutely positioned blocks (1 CSS pt per model point).
/// Ink is inlined as SVG; assets are referenced as `<assets_prefix><sha256>.<ext>`.
pub fn page_html(nb: &Notebook, page: &Page, assets_prefix: &str) -> String {
  let positions = absolute_positions(page);
  // the canvas is unbounded; shift so nothing sits at negative coordinates and leave a margin
  let margin = 24.0;
  let min_x = positions.values().map(|p| p.x).fold(0.0f32, f32::min);
  let min_y = positions.values().map(|p| p.y).fold(0.0f32, f32::min);
  let shift = Point::new(margin - min_x, margin - min_y);

  let mut body = String::new();
  let (mut max_x, mut max_y) = (600.0f32, 400.0f32);
  let r = Renderer {
    nb,
    prefix: assets_prefix,
  };
  let at = |block: &Block| {
    let p = positions[&block.id];
    Point::new(p.x + shift.x, p.y + shift.y)
  };
  let mut highlighter = layers(&page.blocks, at, |b| r.cover(b, at(b)));
  for block in &page.blocks {
    let Point { x, y } = at(block);
    body.extend(highlighter.remove(&block.id));
    let (inner, w, h) = r.block(&block.content, block.size.map(|s| s.width).filter(|w| *w > 0.0));
    max_x = max_x.max(x + w.unwrap_or(300.0));
    max_y = max_y.max(y + h.unwrap_or(40.0));
    let width = block
      .size
      .map(|s| s.width)
      .filter(|w| *w > 0.0 && matches!(block.content, BlockContent::Text(_)));
    let _ = write!(
      body,
      r#"<div class="block {}" id="b-{}" style="left:{}pt;top:{}pt{}">{inner}</div>"#,
      block.content.kind_name(),
      block.id,
      num(x),
      num(y),
      width.map(|w| format!(";width:{}pt", num(w))).unwrap_or_default()
    );
    body.push('\n');
  }

  let mut meta = Vec::new();
  if let Some(author) = &page.author {
    meta.push(escape(author));
  }
  if let Some(ms) = page.modified_ms.or(page.created_ms) {
    meta.push(format!("modified {}", date(ms)));
  }
  format!(
    "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<title>{title}</title>\n<style>{STYLE}</style>\n</head>\n<body>\n<header><h1>{title}</h1><div class=\"meta\">{meta}</div></header>\n<main class=\"canvas\" style=\"width:{w}pt;height:{h}pt\">\n{body}</main>\n<script>{FIT}</script>\n</body>\n</html>\n",
    title = escape(page.display_title()),
    meta = meta.join(" · "),
    w = num(max_x + margin),
    h = num(max_y + margin * 4.0),
  )
}

struct Renderer<'a> {
  nb: &'a Notebook,
  prefix: &'a str,
}

impl Renderer<'_> {
  /// Inner HTML plus the width and height it occupies, where known (text height is estimated).
  fn block(&self, content: &BlockContent, wrap: Option<f32>) -> (String, Option<f32>, Option<f32>) {
    match content {
      BlockContent::Text(t) => {
        let html = self.items(&t.items);
        let lines = t.plain_text().lines().count().max(1) as f32;
        (html, wrap.or(Some(400.0)), Some(lines * 16.0))
      }
      BlockContent::Image(i) => {
        let (w, h) = i.size.map(|s| (Some(s.width), Some(s.height))).unwrap_or((None, None));
        (self.image(i), w, h)
      }
      BlockContent::Ink(i) => {
        let b = i.bounds().unwrap_or_default();
        (self.ink(i, false), Some(b.size.width), Some(b.size.height))
      }
      BlockContent::File(f) => (self.file(f), Some(150.0), Some(24.0)),
      BlockContent::PdfPage(p) => {
        let (w, h) = p
          .size
          .map(|s| (Some(s.width), Some(s.height)))
          .unwrap_or((Some(612.0), Some(792.0)));
        (self.pdf_page(p), w, h)
      }
    }
  }

  fn asset_url(&self, id: Option<AssetId>) -> Option<String> {
    let asset = self.nb.asset(id?)?;
    Some(format!("{}{}", self.prefix, asset.stored_file_name()))
  }

  fn items(&self, items: &[TextItem]) -> String {
    let mut out = String::new();
    let mut numbers: HashMap<u8, i32> = HashMap::new();
    for item in items {
      match item {
        TextItem::Paragraph(p) => {
          let mut style = format!("margin-left:{}pt", p.level as u32 * 18);
          match p.alignment {
            Alignment::Left => {}
            Alignment::Center => style.push_str(";text-align:center"),
            Alignment::Right => style.push_str(";text-align:right"),
            Alignment::Justify => style.push_str(";text-align:justify"),
          }
          let marker = match &p.list {
            Some(list) if list.kind == ListKind::Ordered => {
              let n = numbers.entry(p.level).or_insert(0);
              if let Some(start) = list.start {
                *n = start - 1;
              }
              *n += 1;
              let n = *n;
              numbers.retain(|level, _| *level <= p.level);
              format!(r#"<span class="marker">{n}.</span>"#)
            }
            Some(list) => {
              numbers.retain(|level, _| *level < p.level);
              let glyph = list
                .format
                .as_deref()
                .filter(|f| f.chars().all(|c| !c.is_ascii_control()))
                .unwrap_or("•");
              // Symbol/Wingdings bullets map to private-use code points that render as boxes
              let glyph = if glyph.chars().any(|c| ('\u{e000}'..='\u{f8ff}').contains(&c)) {
                "•"
              } else {
                glyph
              };
              format!(r#"<span class="marker">{}</span>"#, escape(glyph))
            }
            None => {
              numbers.clear();
              String::new()
            }
          };
          let tags: String = p
            .tags
            .iter()
            .map(|t| match t.checked {
              Some(c) => format!(
                r#"<input type="checkbox" disabled{}> "#,
                if c { " checked" } else { "" }
              ),
              None => format!(r#"<span class="tag">[{}]</span>"#, escape(&t.label)),
            })
            .collect();
          let _ = write!(out, r#"<p style="{style}">{marker}{tags}{}</p>"#, runs(&p.runs));
        }
        TextItem::Table(t) => {
          let _ = write!(out, r#"<table class="{}">"#, if t.borders { "borders" } else { "" });
          for row in &t.rows {
            out.push_str("<tr>");
            for (i, cell) in row.cells.iter().enumerate() {
              let mut style = String::new();
              if let Some(w) = t.column_widths.get(i) {
                let _ = write!(style, "width:{}pt;", num(*w));
              }
              if let Some(bg) = cell.background {
                let _ = write!(style, "background:{};", bg.hex_rgb());
              }
              let _ = write!(out, r#"<td style="{style}">{}</td>"#, self.items(&cell.items));
            }
            out.push_str("</tr>");
          }
          out.push_str("</table>");
        }
        TextItem::Image(i) => out.push_str(&self.image(i)),
        TextItem::Ink(i) => out.push_str(&self.ink(i, true)),
        TextItem::File(f) => out.push_str(&self.file(f)),
      }
    }
    out
  }

  fn image(&self, image: &ImageContent) -> String {
    let Some(url) = self.asset_url(image.asset) else {
      return r#"<div class="missing">image missing</div>"#.into();
    };
    let size = image
      .size
      .map(|s| format!(r#" style="width:{}pt;height:{}pt""#, num(s.width), num(s.height)))
      .unwrap_or_default();
    let alt = escape(image.alt_text.as_deref().unwrap_or(""));
    let img = format!(r#"<img src="{url}" alt="{alt}"{size}>"#);
    match &image.link {
      Some(link) => format!(r#"<a href="{}">{img}</a>"#, escape(link)),
      None => img,
    }
  }

  /// What `block`, drawn at `at`, does to the highlighter ink below it.
  fn cover(&self, block: &Block, at: Point) -> Cover {
    let size = match &block.content {
      BlockContent::Image(i) => i.size.filter(|_| self.asset_url(i.asset).is_some()),
      // without a preview only the frame of a page is drawn
      BlockContent::PdfPage(p) if self.nb.resolve_pdf_page(p.page).is_none() || self.asset_url(p.preview).is_none() => {
        return Cover::Nothing;
      }
      BlockContent::PdfPage(p) => p.size,
      BlockContent::Text(t) if !text_covers(&t.items) => return Cover::Nothing,
      BlockContent::Text(_) | BlockContent::File(_) => None,
      BlockContent::Ink(_) => return Cover::Nothing,
    };
    size.map_or(Cover::Unknown, |s| {
      Cover::Picture(Rect::new(at.x, at.y, s.width, s.height))
    })
  }

  /// The strokes of an ink block or of ink in a text. The highlighter ink of blocks is in [`layers`].
  fn ink(&self, ink: &InkContent, highlighter: bool) -> String {
    // the SVG's viewBox starts at the painted bounds, so shift it back to keep strokes at their block offsets
    let b = ink_painted_bounds(ink);
    let (x, y) = (num(b.origin.x), num(b.origin.y));
    // blending in an SVG stays inside it, so highlighter ink is a layer of its own over the page
    let highlighter = match highlighter && has_highlighter(ink) {
      true => format!(r#"<div class="highlighter">{}</div>"#, svg(ink, true, false)),
      false => String::new(),
    };
    format!(
      r#"<div class="strokes" style="margin-left:{x}pt;margin-top:{y}pt">{highlighter}{}</div>"#,
      svg(ink, false, true)
    )
  }

  fn file(&self, file: &FileContent) -> String {
    match self.asset_url(file.asset) {
      Some(url) => format!(
        r#"<a class="file" href="{url}" download="{0}">{0}</a>"#,
        escape(&file.file_name)
      ),
      None => format!(
        r#"<span class="file missing">{} (missing)</span>"#,
        escape(&file.file_name)
      ),
    }
  }

  fn pdf_page(&self, p: &PdfPageContent) -> String {
    let Some((doc, index)) = self.nb.resolve_pdf_page(p.page) else {
      return r#"<div class="missing">PDF page missing</div>"#.into();
    };
    let label = format!("{} page {}", doc.title.as_deref().unwrap_or("PDF"), index + 1);
    let size = p
      .size
      .map(|s| format!(r#" style="width:{}pt;height:{}pt""#, num(s.width), num(s.height)))
      .unwrap_or_default();
    let inner = match self.asset_url(p.preview) {
      Some(url) => format!(r#"<img class="pdf-page" src="{url}" alt="{}"{size}>"#, escape(&label)),
      None => format!(r#"<div class="pdf-page"{size}>{}</div>"#, escape(&label)),
    };
    match self.asset_url(Some(doc.asset)) {
      Some(url) => format!(
        r#"<a href="{url}#page={}" title="{}">{inner}</a>"#,
        index + 1,
        escape(&label)
      ),
      None => inner,
    }
  }
}

fn runs(runs: &[TextRun]) -> String {
  let mut out = String::new();
  for run in runs {
    let s = &run.style;
    let mut css = String::new();
    if let Some(font) = &s.font {
      let _ = write!(css, "font-family:'{}';", font.replace(['\'', '"', ';', '<', '>'], ""));
    }
    if let Some(size) = s.size {
      let _ = write!(css, "font-size:{}pt;", num(size));
    }
    if let Some(c) = s.color {
      let _ = write!(css, "color:{};", c.hex_rgb());
    }
    if let Some(c) = s.highlight {
      if c.a == 255 {
        let _ = write!(css, "background:{};", c.hex_rgb());
      } else {
        let _ = write!(css, "background:rgba({},{},{},{:.3});", c.r, c.g, c.b, c.opacity());
      }
    }
    let mut html = escape(&run.text);
    for (on, tag) in [
      (s.bold, "b"),
      (s.italic, "i"),
      (s.underline, "u"),
      (s.strikethrough, "s"),
      (s.superscript, "sup"),
      (s.subscript, "sub"),
    ] {
      if on {
        html = format!("<{tag}>{html}</{tag}>");
      }
    }
    if !css.is_empty() {
      html = format!(r#"<span style="{css}">{html}</span>"#);
    }
    if let Some(link) = &run.link {
      html = format!(r#"<a href="{}">{html}</a>"#, escape(link));
    }
    out.push_str(&html);
  }
  out
}

pub(crate) fn escape(s: &str) -> String {
  let mut out = String::with_capacity(s.len());
  for c in s.chars() {
    match c {
      '&' => out.push_str("&amp;"),
      '<' => out.push_str("&lt;"),
      '>' => out.push_str("&gt;"),
      '"' => out.push_str("&quot;"),
      '\'' => out.push_str("&#39;"),
      c => out.push(c),
    }
  }
  out
}

/// `YYYY-MM-DD` (UTC) from Unix milliseconds, without a date library.
fn date(ms: i64) -> String {
  let days = ms.div_euclid(86_400_000);
  // Howard Hinnant's civil_from_days
  let z = days + 719_468;
  let era = z.div_euclid(146_097);
  let doe = z - era * 146_097;
  let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
  let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
  let mp = (5 * doy + 2) / 153;
  let d = doy - (153 * mp + 2) / 5 + 1;
  let m = if mp < 10 { mp + 3 } else { mp - 9 };
  let y = yoe + era * 400 + i64::from(m <= 2);
  format!("{y:04}-{m:02}-{d:02}")
}

pub(crate) fn index_html(nb: &Notebook, index: &[IndexEntry]) -> String {
  let mut body = String::new();
  for (groups, section, pages) in index {
    let mut heading: Vec<String> = groups.iter().map(|g| escape(g)).collect();
    heading.push(escape(&section.name));
    let _ = write!(body, "<h2>{}</h2>\n<ul>\n", heading.join(" / "));
    for (page, path) in pages {
      let counts = page.block_counts();
      let _ = writeln!(
        body,
        r#"<li style="margin-left:{}pt"><a href="{}">{}</a> <small>({} blocks, {} strokes)</small></li>"#,
        page.level as u32 * 18,
        url_path(path),
        escape(page.display_title()),
        page.blocks.len(),
        counts.strokes
      );
    }
    body.push_str("</ul>\n");
  }
  format!(
    "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<title>{0}</title>\n<style>body {{ font-family: sans-serif; margin: 24pt; }} li {{ list-style: none; }}</style>\n</head>\n<body>\n<h1>{0}</h1>\n{body}</body>\n</html>\n",
    escape(&nb.name)
  )
}

#[cfg(test)]
mod tests {
  use super::*;
  use oxnote_core::{
    Anchor, Block, Color, ContentHash, InkPoint, InkTool, Paragraph, PdfDocument, Size, Stroke, StrokeId, TextContent,
    TextStyle,
  };

  #[test]
  fn dates() {
    assert_eq!(date(0), "1970-01-01");
    assert_eq!(date(1_764_720_000_000), "2025-12-03");
    assert_eq!(date(951_782_400_000), "2000-02-29");
  }

  #[test]
  fn page_with_text_ink_and_pdf() {
    let mut nb = Notebook::new("nb");
    let pdf = nb.add_asset(
      ContentHash::of(b"%PDF"),
      4,
      "application/pdf".into(),
      Some("l.pdf".into()),
    );
    let mut doc = PdfDocument::new(pdf, 2);
    doc.title = Some("l.pdf".into());
    let page_ref = doc.page_ref(1).unwrap();
    nb.documents.push(doc);

    let mut page = Page::new("A <b> page");
    let red = TextRun {
      style: TextStyle {
        bold: true,
        color: Some(Color::rgb(255, 0, 0)),
        size: Some(14.0),
        ..Default::default()
      },
      link: Some("https://x.y/?a=1&b=2".into()),
      ..TextRun::plain("Hello & bye")
    };
    page.blocks.push(Block::new(
      Point::new(36.0, 72.0),
      BlockContent::Text(TextContent {
        items: vec![TextItem::Paragraph(Paragraph {
          runs: vec![red],
          ..Default::default()
        })],
      }),
    ));
    page.blocks.push(Block::new(
      Point::new(0.0, 200.0),
      BlockContent::PdfPage(PdfPageContent {
        page: page_ref,
        size: None,
        preview: None,
        text: None,
      }),
    ));
    let mut ink = Block::new(
      Point::new(10.0, 20.0),
      BlockContent::Ink(InkContent {
        strokes: vec![Stroke {
          id: StrokeId::new(),
          tool: InkTool::Pen,
          color: Color::rgb(0, 0, 255),
          width: 2.0,
          fit_to_curve: false,
          flat_ends: false,
          points: vec![
            InkPoint::with_pressure(0.0, 0.0, 0.5),
            InkPoint::with_pressure(10.0, 10.0, 1.0),
          ]
          .into(),
        }],
      }),
    );
    ink.anchor = Some(Anchor::PdfPage { page: page_ref });
    page.blocks.push(ink);

    let html = page_html(&nb, &page, "../assets/");
    assert!(html.contains("<title>A &lt;b&gt; page</title>"));
    assert!(html.contains(r#"<a href="https://x.y/?a=1&amp;b=2"><span style="font-size:14pt;color:#ff0000;"><b>Hello &amp; bye</b></span></a>"#), "{html}");
    // text at (36,72) shifted by the 24pt margin
    assert!(html.contains("left:60pt;top:96pt"), "{html}");
    // ink anchored to the PDF page at (0,200): (10,20) relative becomes (34,244) after the margin
    assert!(html.contains("left:34pt;top:244pt"), "{html}");
    assert!(
      html.contains("<svg") && html.contains(r#"stroke-width="2.75""#),
      "{html}"
    );
    // shifted back by the SVG's padding, the radius of the hardest point (p 1: 1.75 x half of 2 pt)
    assert!(html.contains("margin-left:-1.75pt;margin-top:-1.75pt"), "{html}");
    assert!(
      html.contains(&format!("{}.pdf#page=2", ContentHash::of(b"%PDF").hex())),
      "{html}"
    );
    assert!(html.contains("l.pdf page 2"));
  }

  /// Highlighter ink is multiplied over what is below its block, as on the canvas, so a picture keeps its black.
  #[test]
  fn highlighter_ink_is_multiplied_over_the_page() {
    let stroke = |tool, color| Stroke {
      id: StrokeId::new(),
      tool,
      color,
      width: 2.0,
      fit_to_curve: false,
      flat_ends: false,
      points: vec![InkPoint::new(1.0, 1.0), InkPoint::new(9.0, 1.0)].into(),
    };
    let marker = stroke(InkTool::Highlighter, Color::rgb(255, 255, 0));
    let pen = stroke(InkTool::Pen, Color::rgb(0, 0, 255));
    let html = |strokes: Vec<Stroke>| {
      let mut page = Page::new("p");
      let ink = BlockContent::Ink(InkContent { strokes });
      page.blocks.push(Block::new(Point::ZERO, ink));
      page_html(&Notebook::new("nb"), &page, "")
    };
    let both = html(vec![pen.clone(), marker]);
    // positioned elements are painted in document order, above all others: the pen ink is one, too. A z-index would
    // keep the blending inside.
    assert!(
      both.contains(".strokes, .strokes > svg { position: relative; }")
        && both.contains(".highlighter { position: absolute; left: 0; top: 0; mix-blend-mode: multiply; }")
        && !both.contains("z-index"),
      "{both}"
    );
    let (_, ink) = both.split_once(r#"<div class="block highlighter""#).expect("a layer");
    let (layer, rest) = ink.split_once("</div>").unwrap();
    assert!(
      layer.contains("#ffff00") && layer.contains(r#"<g opacity="0.45">"#),
      "{layer}"
    );
    assert!(!layer.contains("#0000ff"), "{layer}");
    assert!(rest.contains("#0000ff") && !rest.contains("#ffff00"), "{rest}");
    assert!(!html(vec![pen.clone()]).contains(r#"highlighter""#));

    // ink inside a text keeps a layer of its own, in the box that carries the margin of both
    let mut page = Page::new("p");
    let marker = stroke(InkTool::Highlighter, Color::rgb(255, 255, 0));
    let items = vec![TextItem::Ink(InkContent {
      strokes: vec![pen, marker],
    })];
    let text = BlockContent::Text(TextContent { items });
    page.blocks.push(Block::new(Point::ZERO, text));
    let html = page_html(&Notebook::new("nb"), &page, "");
    assert!(
      html.contains(r#"<div class="strokes" style="margin-left:0pt;margin-top:0pt"><div class="highlighter"><svg"#),
      "{html}"
    );
  }

  /// The parts of the page in drawing order: `H` and its strokes for a layer of highlighter ink, else the kind.
  fn drawn(blocks: Vec<Block>, nb: &Notebook) -> Vec<String> {
    let mut page = Page::new("p");
    page.blocks = blocks;
    let html = page_html(nb, &page, "");
    let parts = html.split(r#"<div class="block "#).skip(1);
    let part = |p: &str| {
      let kind = p.split('"').next().unwrap();
      let again = p.matches("<use ").map(|_| "again");
      let widths = p.split("stroke-width=\"").skip(1).map(|w| w.split('"').next().unwrap());
      let cuts = p.split("url(#").skip(1).map(|c| c.split(')').next().unwrap());
      match kind {
        "highlighter" => {
          assert_eq!(p.matches("<g opacity=").count(), 1, "counted once: {p}");
          let (widths, cuts): (Vec<_>, Vec<_>) = (widths.chain(again).collect(), cuts.collect());
          format!("H {} {}", widths.join(","), cuts.join(","))
            .trim_end()
            .to_string()
        }
        kind => kind.to_string(),
      }
    };
    parts.map(part).collect()
  }

  /// A highlighter stroke named by its width.
  fn mark(width: f32, x0: f32, x1: f32) -> Block {
    let stroke = Stroke {
      id: StrokeId::new(),
      tool: InkTool::Highlighter,
      color: Color::rgb(255, 255, 0),
      width,
      fit_to_curve: false,
      flat_ends: false,
      points: vec![InkPoint::new(x0, 50.0), InkPoint::new(x1, 50.0)].into(),
    };
    Block::new(Point::ZERO, BlockContent::Ink(InkContent { strokes: vec![stroke] }))
  }

  /// Highlighter ink of several blocks counts once where it overlaps, as on the canvas, and stays above and below the
  /// pictures it is above and below (M18-5).
  #[test]
  fn highlighter_ink_of_several_blocks_counts_once() {
    let mut nb = Notebook::new("nb");
    let asset = nb.add_asset(ContentHash::of(b"png"), 3, "image/png".into(), None);
    let picture = |x: f32, size: Option<Size>| {
      let content = ImageContent {
        asset: Some(asset),
        size,
        ..Default::default()
      };
      Block::new(Point::new(x, 0.0), BlockContent::Image(content))
    };
    let at = |x: f32| picture(x, Some(Size::new(100.0, 100.0)));
    let text = |highlight| {
      let mut run = TextRun::plain("text");
      run.style.highlight = highlight;
      let p = Paragraph {
        runs: vec![run],
        ..Default::default()
      };
      let items = vec![TextItem::Paragraph(p)];
      Block::new(Point::ZERO, BlockContent::Text(TextContent { items }))
    };

    let got = drawn(vec![mark(3.0, 0.0, 50.0), text(None), mark(4.0, 20.0, 90.0)], &nb);
    assert_eq!(got, ["H 3,4", "ink", "text", "ink"]);
    // beside the picture, across its edge twice and on it
    let on = vec![
      mark(3.0, 0.0, 50.0),
      at(100.0),
      mark(4.0, 20.0, 150.0),
      mark(5.0, 120.0, 180.0),
    ];
    let got = drawn(on, &nb);
    // the one across the edge is written once
    assert_eq!(got, ["H 3,4 off-0", "ink", "image", "H 5,again on-0", "ink", "ink"]);
    // on two pictures of which one covers a part of the other, and across the edge between them
    let got = drawn(
      vec![at(0.0), mark(3.0, 20.0, 80.0), at(50.0), mark(4.0, 20.0, 90.0)],
      &nb,
    );
    assert_eq!(got, ["image", "H 3,4 off-1", "ink", "image", "H again on-1", "ink"]);
    // where it is not known what a block covers, the ink above it is above it
    for block in [picture(0.0, None), text(Some(Color::rgb(0, 255, 0)))] {
      let kind = block.content.kind_name();
      let got = drawn(vec![mark(3.0, 0.0, 50.0), block, mark(4.0, 20.0, 90.0)], &nb);
      assert_eq!(got, ["H 3", "ink", kind, "H 4", "ink"]);
    }
  }

  #[test]
  fn flat_ended_highlighter_exports_with_butt_cap_and_exact_bounds_in_html() {
    let nb = Notebook::new("nb");
    let mut flat = Stroke {
      id: StrokeId::new(),
      tool: InkTool::Highlighter,
      color: Color::rgb(255, 235, 0),
      width: 14.0,
      fit_to_curve: false,
      flat_ends: true,
      points: vec![InkPoint::new(12.0, 27.0), InkPoint::new(60.0, 27.0)].into(),
    };
    let mut page = Page::new("P");
    page.blocks.push(Block::new(
      Point::ZERO,
      BlockContent::Ink(InkContent {
        strokes: vec![flat.clone()],
      }),
    ));
    let html = page_html(&nb, &page, "");
    assert!(html.contains(r#"stroke-linecap="butt""#), "{html}");
    // 24 pt page margin + 12 pt stroke start = 36 pt, width 48 pt (no round-cap overhang)
    assert!(
      html.contains(r#"left:36pt;top:42pt"#) && html.contains(r#"width="48pt""#),
      "{html}"
    );
    flat.flat_ends = false;
    page.blocks[0] = Block::new(Point::ZERO, BlockContent::Ink(InkContent { strokes: vec![flat] }));
    let html = page_html(&nb, &page, "");
    assert!(!html.contains(r#"stroke-linecap="butt""#), "{html}");
    assert!(!html.contains(r#"stroke-linecap="square""#), "{html}");
  }
}
