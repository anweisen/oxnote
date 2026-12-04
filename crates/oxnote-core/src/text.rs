use serde::{Deserialize, Serialize};

use crate::block::{FileContent, ImageContent};
use crate::geom::Color;
use crate::id::NodeId;
use crate::ink::InkContent;

/// A rich-text outline: a vertical flow of paragraphs, tables and inline objects.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TextContent {
  pub items: Vec<TextItem>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TextItem {
  Paragraph(Paragraph),
  Table(Table),
  Image(ImageContent),
  Ink(InkContent),
  File(FileContent),
}

impl TextContent {
  /// Visible text, paragraphs separated by newlines, table cells by tabs.
  pub fn plain_text(&self) -> String {
    let mut out = String::new();
    items_plain_text(&self.items, &mut out);
    out.trim_end_matches('\n').to_string()
  }

  /// Snaps inline ink, also in table cells, onto the stored grid, see [`crate::InkPoint::canonical`].
  pub fn canonicalize_ink(&mut self) {
    canonicalize_items(&mut self.items);
  }

  /// Depth-first walk over all items, including those nested in table cells.
  pub fn walk<'a>(&'a self, f: &mut impl FnMut(&'a TextItem)) {
    walk_items(&self.items, f);
  }
}

fn walk_items<'a>(items: &'a [TextItem], f: &mut impl FnMut(&'a TextItem)) {
  for item in items {
    f(item);
    if let TextItem::Table(t) = item {
      for cell in t.rows.iter().flat_map(|r| &r.cells) {
        walk_items(&cell.items, f);
      }
    }
  }
}

fn canonicalize_items(items: &mut [TextItem]) {
  for item in items {
    match item {
      TextItem::Ink(ink) => ink.canonicalize(),
      TextItem::Table(t) => {
        for cell in t.rows.iter_mut().flat_map(|r| &mut r.cells) {
          canonicalize_items(&mut cell.items);
        }
      }
      TextItem::Paragraph(_) | TextItem::Image(_) | TextItem::File(_) => {}
    }
  }
}

fn items_plain_text(items: &[TextItem], out: &mut String) {
  for item in items {
    match item {
      TextItem::Paragraph(p) => {
        out.push_str(&p.plain_text());
        out.push('\n');
      }
      TextItem::Table(t) => {
        for row in &t.rows {
          let cells: Vec<String> = row
            .cells
            .iter()
            .map(|c| {
              let mut s = String::new();
              items_plain_text(&c.items, &mut s);
              s.trim_end().replace('\n', " ")
            })
            .collect();
          out.push_str(&cells.join("\t"));
          out.push('\n');
        }
      }
      TextItem::Image(_) | TextItem::Ink(_) | TextItem::File(_) => {}
    }
  }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Paragraph {
  pub id: NodeId,
  /// Outline indentation level, 0 = top level.
  #[serde(default)]
  pub level: u8,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub list: Option<ListMarker>,
  #[serde(default)]
  pub alignment: Alignment,
  pub runs: Vec<TextRun>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub tags: Vec<Tag>,
}

impl Paragraph {
  pub fn plain_text(&self) -> String {
    self.runs.iter().map(|r| r.text.as_str()).collect()
  }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Alignment {
  #[default]
  Left,
  Center,
  Right,
  Justify,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListMarker {
  pub kind: ListKind,
  /// Literal bullet glyph or numbering template from the source, if any.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub format: Option<String>,
  /// First number of an ordered list when it restarts here.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub start: Option<i32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListKind {
  Bullet,
  Ordered,
}

/// A note tag such as a to-do checkbox or "Important".
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tag {
  pub label: String,
  /// `Some` for checkbox-like tags.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub checked: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TextRun {
  pub text: String,
  #[serde(default, skip_serializing_if = "TextStyle::is_plain")]
  pub style: TextStyle,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub link: Option<String>,
}

impl TextRun {
  pub fn plain(text: impl Into<String>) -> Self {
    Self {
      text: text.into(),
      ..Default::default()
    }
  }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TextStyle {
  #[serde(default, skip_serializing_if = "is_false")]
  pub bold: bool,
  #[serde(default, skip_serializing_if = "is_false")]
  pub italic: bool,
  #[serde(default, skip_serializing_if = "is_false")]
  pub underline: bool,
  #[serde(default, skip_serializing_if = "is_false")]
  pub strikethrough: bool,
  #[serde(default, skip_serializing_if = "is_false")]
  pub superscript: bool,
  #[serde(default, skip_serializing_if = "is_false")]
  pub subscript: bool,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub font: Option<String>,
  /// Font size in points.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub size: Option<f32>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub color: Option<Color>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub highlight: Option<Color>,
}

impl TextStyle {
  pub fn is_plain(&self) -> bool {
    *self == TextStyle::default()
  }
}

fn is_false(b: &bool) -> bool {
  !*b
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Table {
  pub id: NodeId,
  /// Column widths in points, if known.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub column_widths: Vec<f32>,
  #[serde(default)]
  pub borders: bool,
  pub rows: Vec<TableRow>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TableRow {
  pub id: NodeId,
  pub cells: Vec<TableCell>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TableCell {
  pub id: NodeId,
  pub items: Vec<TextItem>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub background: Option<Color>,
}

#[cfg(test)]
mod tests {
  use super::*;

  fn para(text: &str) -> TextItem {
    TextItem::Paragraph(Paragraph {
      runs: vec![TextRun::plain(text)],
      ..Default::default()
    })
  }

  #[test]
  fn plain_text_with_table() {
    let table = Table {
      rows: vec![TableRow {
        cells: vec![
          TableCell {
            items: vec![para("a")],
            ..Default::default()
          },
          TableCell {
            items: vec![para("b"), para("c")],
            ..Default::default()
          },
        ],
        ..Default::default()
      }],
      ..Default::default()
    };
    let content = TextContent {
      items: vec![para("Hello"), TextItem::Table(table), para("End")],
    };
    assert_eq!(content.plain_text(), "Hello\na\tb c\nEnd");
    let mut n = 0;
    content.walk(&mut |_| n += 1);
    assert_eq!(n, 6);
  }

  #[test]
  fn plain_style_is_omitted() {
    let json = serde_json::to_value(TextRun::plain("x")).unwrap();
    assert_eq!(json, serde_json::json!({"text": "x"}));
    let bold = TextRun {
      style: TextStyle {
        bold: true,
        ..Default::default()
      },
      ..TextRun::plain("y")
    };
    let json = serde_json::to_value(&bold).unwrap();
    assert_eq!(json["style"], serde_json::json!({"bold": true}));
  }
}
