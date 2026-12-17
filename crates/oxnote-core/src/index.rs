//! Lightweight notebook tree metadata without page blocks, plus the [`PageContext`] trait for rendering and
//! resolving assets and PDF documents without holding a full [`Notebook`].

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::asset::Asset;
use crate::background::PageBackground;
use crate::geom::Color;
use crate::id::{AssetId, DocumentId, NotebookId, PageId, SectionGroupId, SectionId};
use crate::notebook::{BlockCounts, Notebook};
use crate::pdf::{PdfDocument, PdfPageRef};

/// Tree and shared resources of a notebook, without any page blocks.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NotebookIndex {
  pub id: NotebookId,
  pub name: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub color: Option<Color>,
  pub entries: Vec<IndexEntry>,
  #[serde(default)]
  pub assets: BTreeMap<AssetId, Asset>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub documents: Vec<PdfDocument>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum IndexEntry {
  Group(IndexGroup),
  Section(IndexSection),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IndexGroup {
  pub id: SectionGroupId,
  pub name: String,
  pub entries: Vec<IndexEntry>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IndexSection {
  pub id: SectionId,
  pub name: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub color: Option<Color>,
  pub pages: Vec<PageSummary>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PageSummary {
  pub id: PageId,
  pub title: String,
  #[serde(default)]
  pub level: u8,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub created_ms: Option<i64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub modified_ms: Option<i64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub author: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub background: Option<PageBackground>,
  #[serde(default)]
  pub counts: BlockCounts,
  #[serde(default)]
  pub ink_points: usize,
}

impl PageSummary {
  /// The title, or "Untitled" for a page without one, for lists and exports.
  pub fn display_title(&self) -> &str {
    let t = self.title.trim();
    if t.is_empty() { "Untitled" } else { &self.title }
  }
}

impl NotebookIndex {
  /// All sections depth-first, each with the names of the groups containing it.
  pub fn sections(&self) -> Vec<(Vec<&str>, &IndexSection)> {
    let mut out = Vec::new();
    collect_sections(&self.entries, &mut Vec::new(), &mut out);
    out
  }

  pub fn pages(&self) -> impl Iterator<Item = &PageSummary> {
    self.sections().into_iter().flat_map(|(_, s)| s.pages.iter())
  }

  pub fn page(&self, id: PageId) -> Option<&PageSummary> {
    self.pages().find(|p| p.id == id)
  }

  pub fn resources(&self) -> PageResources {
    PageResources {
      assets: self.assets.clone(),
      documents: self.documents.clone(),
    }
  }
}

fn collect_sections<'a>(
  entries: &'a [IndexEntry],
  path: &mut Vec<&'a str>,
  out: &mut Vec<(Vec<&'a str>, &'a IndexSection)>,
) {
  for entry in entries {
    match entry {
      IndexEntry::Section(s) => out.push((path.clone(), s)),
      IndexEntry::Group(g) => {
        path.push(&g.name);
        collect_sections(&g.entries, path, out);
        path.pop();
      }
    }
  }
}

/// Asset and PDF document lookup tables for rendering one page without carrying the notebook tree.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PageResources {
  #[serde(default)]
  pub assets: BTreeMap<AssetId, Asset>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub documents: Vec<PdfDocument>,
}

/// Shared notebook resources needed to lay out and render a [`crate::Page`].
pub trait PageContext {
  fn asset(&self, id: AssetId) -> Option<&Asset>;
  fn document(&self, id: DocumentId) -> Option<&PdfDocument>;

  /// Resolve a page reference to its document and current source index.
  fn resolve_pdf_page(&self, r: PdfPageRef) -> Option<(&PdfDocument, u32)> {
    let doc = self.document(r.document)?;
    Some((doc, doc.page(r.page)?.source_index))
  }

  /// Whether `r` names a removed (hidden) page; its block and everything anchored to it are not shown.
  fn is_pdf_page_removed(&self, r: PdfPageRef) -> bool {
    self.document(r.document).is_some_and(|d| d.is_removed(r.page))
  }
}

impl PageContext for Notebook {
  fn asset(&self, id: AssetId) -> Option<&Asset> {
    Notebook::asset(self, id)
  }

  fn document(&self, id: DocumentId) -> Option<&PdfDocument> {
    Notebook::document(self, id)
  }
}

impl PageContext for NotebookIndex {
  fn asset(&self, id: AssetId) -> Option<&Asset> {
    self.assets.get(&id)
  }

  fn document(&self, id: DocumentId) -> Option<&PdfDocument> {
    self.documents.iter().find(|d| d.id == id)
  }
}

impl PageContext for PageResources {
  fn asset(&self, id: AssetId) -> Option<&Asset> {
    self.assets.get(&id)
  }

  fn document(&self, id: DocumentId) -> Option<&PdfDocument> {
    self.documents.iter().find(|d| d.id == id)
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::{
    Block, BlockContent, Color, ContentHash, InkContent, InkPoint, InkTool, Notebook, Page, Paragraph, PdfDocument,
    PdfPageContent, Point, Section, SectionEntry, SectionGroup, SectionGroupId, SectionId, Stroke, StrokeId,
    StrokePoints, TextContent, TextItem, TextRun,
  };

  #[test]
  fn notebook_index_matches_notebook_tree_and_counts() {
    let mut nb = Notebook::new("Physics");
    nb.color = Some(Color::rgb(10, 20, 30));
    let pdf = nb.add_asset(
      ContentHash::of(b"%PDF-1.7"),
      8,
      "application/pdf".into(),
      Some("slides.pdf".into()),
    );
    let doc = PdfDocument::new(pdf, 2);
    let page_ref = doc.page_ref(0).unwrap();
    nb.documents.push(doc);

    let mut page = Page::new("Kinematics");
    page.level = 1;
    page.created_ms = Some(1000);
    page.modified_ms = Some(2000);
    page.author = Some("Author".into());
    page.blocks.push(Block::new(
      Point::ZERO,
      BlockContent::Text(TextContent {
        items: vec![
          TextItem::Paragraph(Paragraph {
            runs: vec![TextRun::plain("hello")],
            ..Default::default()
          }),
          TextItem::Ink(InkContent {
            strokes: vec![Stroke {
              id: StrokeId::new(),
              tool: InkTool::Pen,
              color: Color::BLACK,
              width: 1.0,
              fit_to_curve: false,
              points: StrokePoints::from(vec![InkPoint::new(0.0, 0.0), InkPoint::new(1.0, 1.0)]),
            }],
          }),
        ],
      }),
    ));
    page.blocks.push(Block::new(
      Point::ZERO,
      BlockContent::Ink(InkContent {
        strokes: vec![Stroke {
          id: StrokeId::new(),
          tool: InkTool::Pen,
          color: Color::BLACK,
          width: 2.0,
          fit_to_curve: false,
          points: StrokePoints::from(vec![
            InkPoint::with_pressure(0.0, 0.0, 0.5),
            InkPoint::with_pressure(5.0, 5.0, 0.5),
            InkPoint::with_pressure(10.0, 10.0, 0.5),
          ]),
        }],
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

    let untitled = Page::new("   ");
    let page_id = page.id;
    let untitled_id = untitled.id;

    nb.entries.push(SectionEntry::Group(SectionGroup {
      id: SectionGroupId::new(),
      name: "Term 1".into(),
      entries: vec![SectionEntry::Section(Section {
        id: SectionId::new(),
        name: "Mechanics".into(),
        color: Some(Color::rgb(1, 2, 3)),
        pages: vec![page, untitled],
      })],
    }));

    let idx = nb.index();
    assert_eq!(idx.id, nb.id);
    assert_eq!(idx.name, nb.name);
    assert_eq!(idx.color, nb.color);
    assert_eq!(idx.assets, nb.assets);
    assert_eq!(idx.documents, nb.documents);

    let sections = idx.sections();
    assert_eq!(sections.len(), 1);
    assert_eq!(sections[0].0, vec!["Term 1"]);
    assert_eq!(sections[0].1.name, "Mechanics");
    assert_eq!(sections[0].1.pages.len(), 2);

    let s0 = idx.page(page_id).unwrap();
    assert_eq!(s0.display_title(), "Kinematics");
    assert_eq!(s0.level, 1);
    assert_eq!(s0.counts, nb.pages().next().unwrap().block_counts());
    assert_eq!(s0.ink_points, 5);

    let s1 = idx.page(untitled_id).unwrap();
    assert_eq!(s1.display_title(), "Untitled");
    assert_eq!(s1.ink_points, 0);

    let res = PageResources {
      assets: nb.assets.clone(),
      documents: nb.documents.clone(),
    };
    assert_eq!(
      PageContext::resolve_pdf_page(&nb, page_ref),
      Some((&nb.documents[0], 0))
    );
    assert_eq!(
      PageContext::resolve_pdf_page(&idx, page_ref),
      Some((&idx.documents[0], 0))
    );
    assert_eq!(
      PageContext::resolve_pdf_page(&res, page_ref),
      Some((&res.documents[0], 0))
    );
    assert!(!PageContext::is_pdf_page_removed(&idx, page_ref));
    assert_eq!(PageContext::asset(&res, pdf), nb.asset(pdf));
  }
}
