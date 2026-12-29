use std::collections::HashMap;

use oxnote_core::{
  BlockContent, FileContent, ImageContent, InkContent, ListKind, Notebook, Page, PdfPageContent, TextItem, TextRun,
  TextStyle,
};

use crate::svg::ink_svg;
use crate::{ExtraFile, IndexEntry, reading_order, url_path};

/// Render a page as Markdown. Ink becomes SVG files (returned as extra files for the assets directory); assets are
/// linked as `<assets_prefix><sha256>.<ext>`.
pub fn page_markdown(nb: &Notebook, page: &Page, assets_prefix: &str) -> (String, Vec<ExtraFile>) {
  render(nb, page, assets_prefix)
}

pub(crate) fn render(nb: &Notebook, page: &Page, assets_prefix: &str) -> (String, Vec<ExtraFile>) {
  let mut r = Renderer {
    nb,
    prefix: assets_prefix,
    out: String::new(),
    extra: Vec::new(),
    ink_count: 0,
  };
  r.out.push_str(&format!("# {}\n\n", escape(page.display_title())));
  for (block, _) in reading_order(page) {
    let id = block.id.to_string();
    match &block.content {
      BlockContent::Text(t) => r.items(&t.items, &id),
      BlockContent::Image(i) => r.image(i),
      BlockContent::Ink(i) => r.ink(i, &id),
      BlockContent::File(f) => r.file(f),
      BlockContent::PdfPage(p) => r.pdf_page(p),
    }
  }
  let text = r.out.trim_end().to_string() + "\n";
  (text, r.extra)
}

struct Renderer<'a> {
  nb: &'a Notebook,
  prefix: &'a str,
  out: String,
  extra: Vec<ExtraFile>,
  ink_count: usize,
}

impl Renderer<'_> {
  fn items(&mut self, items: &[TextItem], block_id: &str) {
    let mut numbers: HashMap<u8, i32> = HashMap::new();
    let mut in_list = false;
    // Markdown nesting is relative, and ordered items need four spaces, so indent from the run's shallowest level
    let mut base = 0u8;
    for item in items {
      match item {
        TextItem::Paragraph(p) => {
          let text = runs(&p.runs);
          let checkbox = p
            .tags
            .iter()
            .find_map(|t| t.checked)
            .map(|c| if c { "[x] " } else { "[ ] " });
          match (&p.list, checkbox) {
            (Some(list), _) => {
              base = if in_list { base.min(p.level) } else { p.level };
              let indent = "    ".repeat((p.level - base) as usize);
              let marker = match list.kind {
                ListKind::Bullet => "-".to_string(),
                ListKind::Ordered => {
                  let n = numbers.entry(p.level).or_insert(list.start.unwrap_or(1) - 1);
                  if let Some(start) = list.start {
                    *n = start - 1;
                  }
                  *n += 1;
                  format!("{n}.")
                }
              };
              numbers.retain(|level, _| *level <= p.level);
              self
                .out
                .push_str(&format!("{indent}{marker} {}{text}\n", checkbox.unwrap_or("")));
              in_list = true;
            }
            (None, Some(cb)) => {
              base = if in_list { base.min(p.level) } else { p.level };
              self
                .out
                .push_str(&format!("{}- {cb}{text}\n", "    ".repeat((p.level - base) as usize)));
              in_list = true;
            }
            (None, None) => {
              if in_list {
                self.out.push('\n');
                in_list = false;
              }
              numbers.clear();
              if !text.trim().is_empty() {
                self.out.push_str(&text);
                self.out.push_str("\n\n");
              }
            }
          }
        }
        other => {
          if in_list {
            self.out.push('\n');
            in_list = false;
          }
          match other {
            TextItem::Table(t) => {
              let rows: Vec<Vec<String>> = t
                .rows
                .iter()
                .map(|row| row.cells.iter().map(|c| cell_text(&c.items)).collect())
                .collect();
              let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
              if cols == 0 {
                continue;
              }
              for (i, row) in rows.iter().enumerate() {
                let mut cells = row.clone();
                cells.resize(cols, String::new());
                self.out.push_str(&format!("| {} |\n", cells.join(" | ")));
                if i == 0 {
                  self.out.push_str(&format!("|{}\n", " --- |".repeat(cols)));
                }
              }
              self.out.push('\n');
            }
            TextItem::Image(i) => self.image(i),
            TextItem::Ink(i) => self.ink(i, block_id),
            TextItem::File(f) => self.file(f),
            TextItem::Paragraph(_) => unreachable!(),
          }
        }
      }
    }
    if in_list {
      self.out.push('\n');
    }
  }

  fn asset_url(&self, id: Option<oxnote_core::AssetId>) -> Option<String> {
    let asset = self.nb.asset(id?)?;
    Some(format!("{}{}", self.prefix, asset.stored_file_name()))
  }

  fn image(&mut self, image: &ImageContent) {
    let alt = image
      .alt_text
      .as_deref()
      .map(|a| a.replace(['\n', '\r'], " "))
      .unwrap_or_else(|| "image".into());
    match self.asset_url(image.asset) {
      Some(url) => self.out.push_str(&format!("![{}]({url})\n\n", escape(alt.trim()))),
      None => self.out.push_str("*(image missing)*\n\n"),
    }
  }

  fn ink(&mut self, ink: &InkContent, block_id: &str) {
    self.ink_count += 1;
    let name = format!("ink-{block_id}-{}.svg", self.ink_count);
    self.extra.push(ExtraFile {
      name: name.clone(),
      data: ink_svg(ink).into_bytes(),
    });
    self.out.push_str(&format!(
      "![handwriting, {} strokes]({}{})\n\n",
      ink.strokes.len(),
      self.prefix,
      url_path(name.as_ref())
    ));
  }

  fn file(&mut self, file: &FileContent) {
    match self.asset_url(file.asset) {
      Some(url) => self
        .out
        .push_str(&format!("Attachment: [{}]({url})\n\n", escape(&file.file_name))),
      None => self
        .out
        .push_str(&format!("Attachment: {} *(missing)*\n\n", escape(&file.file_name))),
    }
  }

  fn pdf_page(&mut self, p: &PdfPageContent) {
    let Some((doc, index)) = self.nb.resolve_pdf_page(p.page) else {
      self.out.push_str("*(PDF page missing)*\n\n");
      return;
    };
    let title = doc.title.as_deref().unwrap_or("PDF");
    let label = format!("{} page {}", title, index + 1);
    if let Some(url) = self.asset_url(p.preview) {
      self.out.push_str(&format!("![{}]({url})\n", escape(&label)));
    }
    match self.asset_url(Some(doc.asset)) {
      Some(url) => self
        .out
        .push_str(&format!("[{}]({url}#page={})\n\n", escape(&label), index + 1)),
      None => self.out.push_str(&format!("{}\n\n", escape(&label))),
    }
  }
}

fn cell_text(items: &[TextItem]) -> String {
  items
    .iter()
    .filter_map(|i| match i {
      TextItem::Paragraph(p) => Some(runs(&p.runs)),
      _ => None,
    })
    .filter(|t| !t.trim().is_empty())
    .collect::<Vec<_>>()
    .join("<br>")
    .replace('\n', "<br>")
}

fn runs(runs: &[TextRun]) -> String {
  let mut out = String::new();
  for run in runs {
    out.push_str(&run_md(run));
  }
  out.replace('\n', "  \n")
}

fn run_md(run: &TextRun) -> String {
  let text = escape(&run.text);
  // emphasis markers must hug non-space characters, so keep surrounding whitespace outside
  let core = text.trim();
  if core.is_empty() {
    return text;
  }
  let lead = &text[..text.len() - text.trim_start().len()];
  let trail = &text[text.trim_end().len()..];
  let mut s = core.to_string();
  let TextStyle {
    bold,
    italic,
    strikethrough,
    underline,
    superscript,
    subscript,
    ..
  } = run.style;
  if underline {
    s = format!("<u>{s}</u>");
  }
  if superscript {
    s = format!("<sup>{s}</sup>");
  }
  if subscript {
    s = format!("<sub>{s}</sub>");
  }
  if strikethrough {
    s = format!("~~{s}~~");
  }
  if italic {
    s = format!("*{s}*");
  }
  if bold {
    s = format!("**{s}**");
  }
  if let Some(link) = &run.link {
    s = format!("[{s}](<{}>)", link.replace(['<', '>'], ""));
  }
  format!("{lead}{s}{trail}")
}

fn escape(s: &str) -> String {
  let mut out = String::with_capacity(s.len());
  for c in s.chars() {
    if r"\`*_[]<>#|~".contains(c) {
      out.push('\\');
    }
    out.push(c);
  }
  out
}

pub(crate) fn index_markdown(nb: &Notebook, index: &[IndexEntry]) -> String {
  let mut out = format!("# {}\n\n", escape(&nb.name));
  for (groups, section, pages) in index {
    let mut heading = groups.iter().map(|g| escape(g)).collect::<Vec<_>>();
    heading.push(escape(&section.name));
    out.push_str(&format!("## {}\n\n", heading.join(" / ")));
    for (page, path) in pages {
      let indent = "  ".repeat(page.level as usize);
      out.push_str(&format!(
        "{indent}- [{}]({})\n",
        escape(page.display_title()),
        url_path(path)
      ));
    }
    out.push('\n');
  }
  out.trim_end().to_string() + "\n"
}

#[cfg(test)]
mod tests {
  use super::*;
  use oxnote_core::{
    Block, ContentHash, InkPoint, InkTool, ListMarker, Paragraph, Point, Stroke, StrokeId, Table, TableCell, TableRow,
    Tag, TextContent,
  };

  fn para(runs: Vec<TextRun>) -> Paragraph {
    Paragraph {
      runs,
      ..Default::default()
    }
  }

  #[test]
  fn formatting_lists_tables_links() {
    let mut nb = Notebook::new("nb");
    let img = nb.add_asset(ContentHash::of(b"png"), 3, "image/png".into(), Some("a.png".into()));
    let bold = TextRun {
      style: TextStyle {
        bold: true,
        ..Default::default()
      },
      ..TextRun::plain("bold ")
    };
    let link = TextRun {
      link: Some("https://example.com".into()),
      ..TextRun::plain("link")
    };
    let bullet = |t: &str, level| {
      TextItem::Paragraph(Paragraph {
        level,
        list: Some(ListMarker {
          kind: ListKind::Bullet,
          format: None,
          start: None,
        }),
        ..para(vec![TextRun::plain(t)])
      })
    };
    let ordered = |t: &str| {
      TextItem::Paragraph(Paragraph {
        list: Some(ListMarker {
          kind: ListKind::Ordered,
          format: None,
          start: None,
        }),
        ..para(vec![TextRun::plain(t)])
      })
    };
    let todo = TextItem::Paragraph(Paragraph {
      tags: vec![Tag {
        label: "To Do".into(),
        checked: Some(true),
      }],
      ..para(vec![TextRun::plain("done")])
    });
    let cell = |t: &str| TableCell {
      items: vec![TextItem::Paragraph(para(vec![TextRun::plain(t)]))],
      ..Default::default()
    };
    let table = Table {
      rows: vec![
        TableRow {
          cells: vec![cell("h1"), cell("h|2")],
          ..Default::default()
        },
        TableRow {
          cells: vec![cell("a")],
          ..Default::default()
        },
      ],
      ..Default::default()
    };
    let mut page = Page::new("Title *1*");
    page.blocks.push(Block::new(
      Point::new(0.0, 0.0),
      BlockContent::Text(TextContent {
        items: vec![
          TextItem::Paragraph(para(vec![bold, link, TextRun::plain(" 2*3")])),
          bullet("one", 0),
          bullet("nested", 1),
          ordered("first"),
          ordered("second"),
          todo,
          TextItem::Table(table),
        ],
      }),
    ));
    page.blocks.push(Block::new(
      Point::new(0.0, 500.0),
      BlockContent::Image(ImageContent {
        asset: Some(img),
        alt_text: Some("pic".into()),
        ..Default::default()
      }),
    ));
    page.blocks.push(Block::new(
      Point::new(0.0, 900.0),
      BlockContent::Ink(InkContent {
        strokes: vec![Stroke {
          id: StrokeId::new(),
          tool: InkTool::Pen,
          color: oxnote_core::Color::BLACK,
          width: 1.0,
          fit_to_curve: false,
          flat_ends: false,
          points: vec![InkPoint::new(0.0, 0.0), InkPoint::new(1.0, 1.0)].into(),
        }],
      }),
    ));
    let (md, extra) = render(&nb, &page, "assets/");
    assert!(md.starts_with("# Title \\*1\\*\n"), "{md}");
    assert!(md.contains("**bold** [link](<https://example.com>) 2\\*3"), "{md}");
    assert!(
      md.contains("- one\n    - nested\n1. first\n2. second\n- [x] done\n"),
      "{md}"
    );
    assert!(md.contains("| h1 | h\\|2 |\n| --- | --- |\n| a |  |"), "{md}");
    assert!(
      md.contains(&format!("![pic](assets/{}.png)", ContentHash::of(b"png").hex())),
      "{md}"
    );
    assert_eq!(extra.len(), 1);
    assert!(md.contains(&format!("](assets/{})", extra[0].name)), "{md}");
    assert!(String::from_utf8_lossy(&extra[0].data).starts_with("<svg"));
  }
}
