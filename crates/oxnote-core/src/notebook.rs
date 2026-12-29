use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::asset::{Asset, ContentHash};
use crate::background::PageBackground;
use crate::block::{Block, BlockContent};
use crate::geom::Color;
use crate::id::{AssetId, DocumentId, NotebookId, PageId, SectionGroupId, SectionId};
use crate::index::{IndexEntry, IndexGroup, IndexSection, NotebookIndex, PageSummary};
use crate::pdf::{PdfDocument, PdfPageRef};
use crate::text::TextItem;

/// Version of the serialized model; bump on incompatible changes.
pub const FORMAT_VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Notebook {
  pub format: u32,
  pub id: NotebookId,
  pub name: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub color: Option<Color>,
  pub entries: Vec<SectionEntry>,
  #[serde(default)]
  pub assets: BTreeMap<AssetId, Asset>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub documents: Vec<PdfDocument>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SectionEntry {
  Section(Section),
  Group(SectionGroup),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SectionGroup {
  pub id: SectionGroupId,
  pub name: String,
  pub entries: Vec<SectionEntry>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Section {
  pub id: SectionId,
  pub name: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub color: Option<Color>,
  pub pages: Vec<Page>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Page {
  pub id: PageId,
  pub title: String,
  /// Sub-page depth: 0 for a top-level page, 1 for its sub-pages, and so on.
  #[serde(default)]
  pub level: u8,
  /// Unix time in milliseconds.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub created_ms: Option<i64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub modified_ms: Option<i64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub author: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub background: Option<PageBackground>,
  pub blocks: Vec<Block>,
}

impl Notebook {
  pub fn new(name: impl Into<String>) -> Self {
    Self {
      format: FORMAT_VERSION,
      id: NotebookId::new(),
      name: name.into(),
      color: None,
      entries: Vec::new(),
      assets: BTreeMap::new(),
      documents: Vec::new(),
    }
  }

  /// Register asset metadata for content with `hash`; returns the existing id if the content is already known.
  pub fn add_asset(&mut self, hash: ContentHash, size: u64, media_type: String, file_name: Option<String>) -> AssetId {
    let id = AssetId::for_hash(&hash);
    self.assets.entry(id).or_insert(Asset {
      id,
      hash,
      size,
      media_type,
      file_name,
    });
    id
  }

  pub fn asset(&self, id: AssetId) -> Option<&Asset> {
    self.assets.get(&id)
  }

  pub fn document(&self, id: DocumentId) -> Option<&PdfDocument> {
    self.documents.iter().find(|d| d.id == id)
  }

  /// Resolve a page reference to its document and current source index.
  pub fn resolve_pdf_page(&self, r: PdfPageRef) -> Option<(&PdfDocument, u32)> {
    crate::PageContext::resolve_pdf_page(self, r)
  }

  /// Whether `r` names a removed (hidden) page; its block and everything anchored to it are not shown.
  pub fn is_pdf_page_removed(&self, r: PdfPageRef) -> bool {
    crate::PageContext::is_pdf_page_removed(self, r)
  }

  /// All sections depth-first, each with the names of the groups containing it.
  pub fn sections(&self) -> Vec<(Vec<&str>, &Section)> {
    collect_sections(&self.entries, |entry| match entry {
      SectionEntry::Section(s) => Ok(s),
      SectionEntry::Group(g) => Err((&g.name, &g.entries)),
    })
  }

  pub fn pages(&self) -> impl Iterator<Item = &Page> {
    self.sections().into_iter().flat_map(|(_, s)| s.pages.iter())
  }

  /// Lightweight index of the notebook's tree, page summaries, assets, and documents.
  pub fn index(&self) -> NotebookIndex {
    NotebookIndex {
      id: self.id,
      name: self.name.clone(),
      color: self.color,
      entries: index_entries(&self.entries),
      assets: self.assets.clone(),
      documents: self.documents.clone(),
    }
  }
}

fn index_entries(entries: &[SectionEntry]) -> Vec<IndexEntry> {
  entries
    .iter()
    .map(|entry| match entry {
      SectionEntry::Group(g) => IndexEntry::Group(IndexGroup {
        id: g.id,
        name: g.name.clone(),
        entries: index_entries(&g.entries),
      }),
      SectionEntry::Section(s) => IndexEntry::Section(IndexSection {
        id: s.id,
        name: s.name.clone(),
        color: s.color,
        pages: s.pages.iter().map(Page::summary).collect(),
      }),
    })
    .collect()
}

pub(crate) fn collect_sections<'a, E, S>(
  entries: &'a [E],
  split: impl Copy + Fn(&'a E) -> Result<&'a S, (&'a str, &'a [E])>,
) -> Vec<(Vec<&'a str>, &'a S)> {
  fn walk<'a, E, S>(
    entries: &'a [E],
    split: impl Copy + Fn(&'a E) -> Result<&'a S, (&'a str, &'a [E])>,
    path: &mut Vec<&'a str>,
    out: &mut Vec<(Vec<&'a str>, &'a S)>,
  ) {
    for entry in entries {
      match split(entry) {
        Ok(s) => out.push((path.clone(), s)),
        Err((name, children)) => {
          path.push(name);
          walk(children, split, path, out);
          path.pop();
        }
      }
    }
  }
  let mut out = Vec::new();
  walk(entries, split, &mut Vec::new(), &mut out);
  out
}

pub(crate) fn display_title(title: &str) -> &str {
  if title.trim().is_empty() { "Untitled" } else { title }
}

/// Number of blocks per kind on a page; nested items inside text blocks are counted separately.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockCounts {
  pub text: usize,
  pub image: usize,
  pub ink: usize,
  pub file: usize,
  pub pdf_page: usize,
  pub paragraphs: usize,
  pub tables: usize,
  pub strokes: usize,
}

impl std::ops::AddAssign for BlockCounts {
  fn add_assign(&mut self, o: Self) {
    self.text += o.text;
    self.image += o.image;
    self.ink += o.ink;
    self.file += o.file;
    self.pdf_page += o.pdf_page;
    self.paragraphs += o.paragraphs;
    self.tables += o.tables;
    self.strokes += o.strokes;
  }
}

impl std::ops::SubAssign for BlockCounts {
  fn sub_assign(&mut self, o: Self) {
    self.text = self.text.saturating_sub(o.text);
    self.image = self.image.saturating_sub(o.image);
    self.ink = self.ink.saturating_sub(o.ink);
    self.file = self.file.saturating_sub(o.file);
    self.pdf_page = self.pdf_page.saturating_sub(o.pdf_page);
    self.paragraphs = self.paragraphs.saturating_sub(o.paragraphs);
    self.tables = self.tables.saturating_sub(o.tables);
    self.strokes = self.strokes.saturating_sub(o.strokes);
  }
}

impl Block {
  /// What this block adds to its page's [`BlockCounts`], and its ink sample points (also inline ink in text).
  pub fn counts_and_points(&self) -> (BlockCounts, usize) {
    let mut c = BlockCounts::default();
    let mut ink_points = 0usize;
    match &self.content {
      BlockContent::Text(t) => {
        c.text += 1;
        t.walk(&mut |item| match item {
          TextItem::Paragraph(_) => c.paragraphs += 1,
          TextItem::Table(_) => c.tables += 1,
          TextItem::Image(_) => c.image += 1,
          TextItem::Ink(i) => {
            c.ink += 1;
            c.strokes += i.strokes.len();
            ink_points += i.strokes.iter().map(|s| s.points.len()).sum::<usize>();
          }
          TextItem::File(_) => c.file += 1,
        });
      }
      BlockContent::Image(_) => c.image += 1,
      BlockContent::Ink(i) => {
        c.ink += 1;
        c.strokes += i.strokes.len();
        ink_points += i.strokes.iter().map(|s| s.points.len()).sum::<usize>();
      }
      BlockContent::File(_) => c.file += 1,
      BlockContent::PdfPage(_) => c.pdf_page += 1,
    }
    (c, ink_points)
  }
}

impl Page {
  pub fn new(title: impl Into<String>) -> Self {
    Self {
      id: PageId::new(),
      title: title.into(),
      level: 0,
      created_ms: None,
      modified_ms: None,
      author: None,
      background: None,
      blocks: Vec::new(),
    }
  }

  /// The title, or "Untitled" for a page without one, for lists and exports.
  pub fn display_title(&self) -> &str {
    display_title(&self.title)
  }

  pub fn block_counts(&self) -> BlockCounts {
    self.counts_and_points().0
  }

  /// Total ink sample points on this page (top-level and inline ink blocks).
  pub fn ink_points(&self) -> usize {
    self.counts_and_points().1
  }

  pub fn summary(&self) -> PageSummary {
    let (counts, ink_points) = self.counts_and_points();
    PageSummary {
      id: self.id,
      title: self.title.clone(),
      level: self.level,
      created_ms: self.created_ms,
      modified_ms: self.modified_ms,
      author: self.author.clone(),
      background: self.background.clone(),
      counts,
      ink_points,
    }
  }

  fn counts_and_points(&self) -> (BlockCounts, usize) {
    let mut c = BlockCounts::default();
    let mut ink_points = 0usize;
    for block in &self.blocks {
      let (bc, bp) = block.counts_and_points();
      c += bc;
      ink_points += bp;
    }
    (c, ink_points)
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::StrokeId;
  use crate::block::{Anchor, ImageContent, PdfPageContent};
  use crate::geom::Point;
  use crate::ink::{InkContent, InkPoint, InkTool, Stroke, StrokePoints};
  use crate::text::{Paragraph, TextContent, TextRun};

  fn sample() -> Notebook {
    let mut nb = Notebook::new("Uni");
    let pdf = nb.add_asset(
      ContentHash::of(b"%PDF-1.7"),
      8,
      "application/pdf".into(),
      Some("lecture.pdf".into()),
    );
    let doc = PdfDocument::new(pdf, 3);
    let page_ref = doc.page_ref(1).unwrap();
    nb.documents.push(doc);

    let mut page = Page::new("Week 1");
    page.blocks.push(Block::new(
      Point::new(36.0, 72.0),
      BlockContent::Text(TextContent {
        items: vec![TextItem::Paragraph(Paragraph {
          runs: vec![TextRun::plain("Hi")],
          ..Default::default()
        })],
      }),
    ));
    page.blocks.push(Block::new(
      Point::ZERO,
      BlockContent::PdfPage(PdfPageContent {
        page: page_ref,
        size: None,
        preview: None,
        text: None,
      }),
    ));
    let mut ink = Block::new(
      Point::new(10.0, 10.0),
      BlockContent::Ink(InkContent {
        strokes: vec![Stroke {
          id: StrokeId::new(),
          tool: InkTool::Highlighter,
          color: Color::rgba(255, 255, 0, 128),
          width: 8.0,
          fit_to_curve: false,
          flat_ends: false,
          points: StrokePoints::from(vec![
            InkPoint::with_pressure(0.0, 0.0, 0.3),
            InkPoint::with_pressure(5.0, 1.0, 0.9),
          ]),
        }],
      }),
    );
    ink.anchor = Some(Anchor::PdfPage { page: page_ref });
    page.blocks.push(ink);
    page.blocks.push(Block::new(
      Point::ZERO,
      BlockContent::Image(ImageContent {
        asset: Some(pdf),
        ..Default::default()
      }),
    ));

    nb.entries.push(SectionEntry::Group(SectionGroup {
      id: SectionGroupId::new(),
      name: "Semester 1".into(),
      entries: vec![SectionEntry::Section(Section {
        id: SectionId::new(),
        name: "Analysis".into(),
        color: None,
        pages: vec![page],
      })],
    }));
    nb
  }

  #[test]
  fn json_roundtrip() {
    let nb = sample();
    let json = serde_json::to_string_pretty(&nb).unwrap();
    let back: Notebook = serde_json::from_str(&json).unwrap();
    assert_eq!(nb, back);
    assert!(json.contains(r#""kind": "pdf_page""#));
    assert!(json.contains(r#""type": "pdf_page""#));
  }

  #[test]
  fn traversal_and_counts() {
    let nb = sample();
    let sections = nb.sections();
    assert_eq!(sections.len(), 1);
    assert_eq!(sections[0].0, vec!["Semester 1"]);
    let counts = nb.pages().next().unwrap().block_counts();
    assert_eq!(
      (
        counts.text,
        counts.paragraphs,
        counts.ink,
        counts.strokes,
        counts.pdf_page
      ),
      (1, 1, 1, 1, 1)
    );
  }

  #[test]
  fn assets_dedupe_and_resolve() {
    let mut nb = sample();
    let before = nb.assets.len();
    nb.add_asset(ContentHash::of(b"%PDF-1.7"), 8, "application/pdf".into(), None);
    assert_eq!(nb.assets.len(), before);
    let page = nb.pages().next().unwrap();
    let BlockContent::PdfPage(p) = &page.blocks[1].content else {
      panic!()
    };
    let (doc, index) = nb.resolve_pdf_page(p.page).unwrap();
    assert_eq!(index, 1);
    assert_eq!(nb.asset(doc.asset).unwrap().file_name.as_deref(), Some("lecture.pdf"));
  }
}
