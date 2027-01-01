use serde::{Deserialize, Serialize};

use crate::block::{Block, BlockContent, FileContent, ImageContent};
use crate::geom::{Color, Point};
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

/// One laid-out line of a text block, in the block's points, y down.
#[derive(Clone, Debug, PartialEq)]
pub struct TextBoxLine {
  /// The paragraph it belongs to, in [`TextContent::items`].
  pub item: usize,
  pub baseline: f32,
  /// Distances from the baseline, both positive.
  pub ascent: f32,
  pub descent: f32,
  /// Left and right edge of every glyph but spaces, left to right.
  pub glyphs: Box<[[f32; 2]]>,
  /// The characters of the paragraph that each glyph shows (from, to).
  pub chars: Box<[(u32, u32)]>,
}

impl TextBoxLine {
  pub fn top(&self) -> f32 {
    self.baseline - self.ascent
  }

  pub fn bottom(&self) -> f32 {
    self.baseline + self.descent
  }

  pub fn height(&self) -> f32 {
    self.ascent + self.descent
  }

  pub fn span(&self) -> Option<(f32, f32)> {
    Some((self.glyphs.first()?[0], self.glyphs.last()?[1]))
  }
}

/// The place in a laid-out text that is nearest to a point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextHit {
  /// Which of the top-level items, a paragraph.
  pub item: usize,
  /// Where the caret goes: the characters before it.
  pub offset: usize,
  /// The character that the point is on, or the nearest one.
  pub under: usize,
  /// The point is on a line of the text, not beside it.
  pub inside: bool,
}

/// The laid-out lines of one text block.
#[derive(Clone, Debug, PartialEq)]
pub struct TextBlockLines {
  /// [`text_layout`] of the block they were laid out from: they are of no use for another one.
  pub layout: u64,
  /// Where on the page the block was.
  pub origin: Point,
  /// The part of the block's height they cover (from, to), `None` for all of it.
  pub band: Option<(f32, f32)>,
  /// In the order of the text.
  pub lines: Vec<TextBoxLine>,
}

impl TextBlockLines {
  /// Whether all of the lines can be some of `text`: only then their numbers are places in it.
  pub fn are_in(&self, text: &TextContent) -> bool {
    let mut last = None;
    self.lines.iter().all(|l| {
      let len = match last {
        Some((item, len)) if item == l.item => len,
        _ => match text.items.get(l.item) {
          Some(TextItem::Paragraph(p)) => p.runs.iter().map(|r| r.text.chars().count()).sum(),
          _ => return false,
        },
      };
      last = Some((l.item, len));
      l.glyphs.len() == l.chars.len() && l.chars.iter().all(|(a, b)| a <= b && *b as usize <= len)
    })
  }
}

/// A number for all that decides where in its block each glyph of a text is: another one if any of that is another. Text
/// colours and highlights do not count. `None` if there is more than paragraphs in it.
pub fn text_layout(block: &Block) -> Option<u64> {
  let BlockContent::Text(text) = &block.content else {
    return None;
  };
  let mut hash = LayoutHash::default();
  hash.number(block.size.map_or(u64::MAX, |s| u64::from(s.width.to_bits())));
  for item in &text.items {
    let TextItem::Paragraph(p) = item else { return None };
    let Paragraph {
      id: _,
      level,
      list,
      alignment,
      runs,
      tags,
    } = p;
    let fields = u64::from(*level) | (*alignment as u64) << 8 | u64::from(list.is_some()) << 15;
    hash.number(fields | (tags.len() as u64) << 16);
    if let Some(ListMarker { kind, format, start }) = list {
      hash.number(1 + *kind as u64);
      hash.text(format.as_deref().unwrap_or_default());
      hash.number(start.map_or(u64::MAX, |n| u64::from(n.unsigned_abs()) << 1 | u64::from(n < 0)));
    }
    let mut style = None;
    for run in runs {
      let now = LayoutStyle::of(run);
      // a run that only a colour splits is laid out as one
      if style.as_ref() != Some(&now) {
        hash.number(now.flags);
        hash.text(now.font);
        hash.number(0);
        style = Some(now);
      }
      hash.text(&run.text);
    }
    hash.number(u64::MAX);
  }
  Some(hash.end())
}

#[derive(PartialEq)]
struct LayoutStyle<'a> {
  /// The switches, and the bits of the size.
  flags: u64,
  font: &'a str,
}

impl<'a> LayoutStyle<'a> {
  fn of(run: &'a TextRun) -> Self {
    let TextStyle {
      bold,
      italic,
      underline,
      strikethrough,
      superscript,
      subscript,
      font,
      size,
      color: _,
      highlight: _,
    } = &run.style;
    let on = [bold, italic, underline, strikethrough, superscript, subscript];
    let on = on.iter().enumerate().map(|(i, on)| u64::from(**on) << i).sum::<u64>();
    Self {
      flags: on | u64::from(size.map_or(u32::MAX, f32::to_bits)) << 32,
      font: font.as_deref().unwrap_or_default(),
    }
  }
}

/// Eight bytes at a time, wherever the pieces of a text begin and end.
#[derive(Default)]
struct LayoutHash {
  state: u64,
  word: u64,
  /// Bytes in `word`.
  filled: u32,
}

impl LayoutHash {
  fn mix(&mut self, word: u64) {
    self.state = (self.state ^ word).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    self.state ^= self.state >> 32;
  }

  fn text(&mut self, text: &str) {
    let (words, rest) = text.as_bytes().as_chunks::<8>();
    for w in words {
      let w = u64::from_le_bytes(*w);
      let at = 8 * self.filled;
      self.mix(self.word | w << at);
      self.word = w.checked_shr(64 - at).unwrap_or(0);
    }
    for b in rest {
      self.word |= u64::from(*b) << (8 * self.filled);
      self.filled += 1;
      if self.filled == 8 {
        self.mix(self.word);
        (self.word, self.filled) = (0, 0);
      }
    }
  }

  /// Ends the text before it.
  fn number(&mut self, n: u64) {
    self.mix(self.word);
    self.mix(u64::from(self.filled));
    (self.word, self.filled) = (0, 0);
    self.mix(n);
  }

  fn end(mut self) -> u64 {
    self.number(0);
    self.state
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

  /// Splitting runs by a highlight leaves the layout as it is, everything that moves glyphs does not.
  #[test]
  fn text_layout_is_that_of_the_glyphs() {
    let text = "a text of several words, wrapped or not";
    let block = |f: &dyn Fn(&mut Paragraph)| {
      let mut p = Paragraph {
        id: NodeId(Default::default()),
        runs: vec![TextRun::plain(text)],
        ..Default::default()
      };
      f(&mut p);
      let items = vec![TextItem::Paragraph(p), para("below")];
      let mut b = Block::new(Point::ZERO, BlockContent::Text(TextContent { items }));
      b.size = Some(crate::Size::new(200.0, 0.0));
      b
    };
    let plain = text_layout(&block(&|_| {})).unwrap();
    for at in 0..=text.len() {
      let split = block(&|p| {
        let mut marked = TextRun::plain(&text[at..]);
        marked.style.highlight = Some(Color::BLACK);
        marked.style.color = Some(Color::BLACK);
        p.runs = vec![TextRun::plain(&text[..at]), marked];
      });
      assert_eq!(text_layout(&split), Some(plain), "split at {at}");
    }
    // what one part ends with is not what the next one begins with
    let set = |font: Option<&str>, text: &str| {
      text_layout(&block(&|p| {
        p.runs[0].text = text.into();
        p.runs[0].style.font = font.map(Into::into);
      }))
    };
    assert_ne!(set(None, "ArialExample"), set(Some("Arial"), "Example"));
    assert_ne!(set(Some("Ari"), "alExample"), set(Some("Arial"), "Example"));
    let marker = |start| ListMarker {
      kind: ListKind::Ordered,
      format: None,
      start,
    };
    let edits: [&dyn Fn(&mut Paragraph); 10] = [
      &|p| p.runs[0].text.push('.'),
      &|p| p.runs[0].text = text.replace("text", "tent"),
      &|p| p.runs[0].style.bold = true,
      &|p| p.runs[0].style.size = Some(12.0),
      &|p| p.runs[0].style.font = Some("Arial".into()),
      &|p| p.level = 1,
      &|p| p.alignment = Alignment::Right,
      &|p| p.list = Some(marker(None)),
      &|p| p.list = Some(marker(Some(3))),
      &|p| p.runs.push(TextRun::plain("\n")),
    ];
    let mut seen = vec![plain];
    seen.extend(edits.iter().map(|f| text_layout(&block(f)).unwrap()));
    let mut narrow = block(&|_| {});
    narrow.size = Some(crate::Size::new(100.0, 0.0));
    seen.push(text_layout(&narrow).unwrap());
    let all = seen.len();
    seen.sort_unstable();
    seen.dedup();
    assert_eq!(seen.len(), all);

    let mut table = block(&|_| {});
    if let BlockContent::Text(t) = &mut table.content {
      t.items.push(TextItem::Table(Table::default()));
    }
    assert_eq!(text_layout(&table), None);
  }
}
