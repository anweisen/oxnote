//! The notebook tree flattened into rows: section groups, sections, pages (sub-pages indented).

use oxnote_core::{IndexEntry, NotebookIndex, PageId, PageSummary};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowKind {
  Group,
  Section,
  Page(PageId),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
  pub depth: usize,
  pub label: String,
  pub kind: RowKind,
}

pub fn rows(index: &NotebookIndex) -> Vec<Row> {
  let mut out = Vec::new();
  walk(&index.entries, 0, &mut out);
  out
}

fn walk(entries: &[IndexEntry], depth: usize, out: &mut Vec<Row>) {
  for entry in entries {
    match entry {
      IndexEntry::Group(g) => {
        out.push(Row {
          depth,
          label: g.name.clone(),
          kind: RowKind::Group,
        });
        walk(&g.entries, depth + 1, out);
      }
      IndexEntry::Section(s) => {
        out.push(Row {
          depth,
          label: s.name.clone(),
          kind: RowKind::Section,
        });
        for page in &s.pages {
          out.push(Row {
            depth: depth + 1 + page.level as usize,
            label: page.display_title().to_string(),
            kind: RowKind::Page(page.id),
          });
        }
      }
    }
  }
}

pub fn page(index: &NotebookIndex, id: PageId) -> Option<&PageSummary> {
  index.page(id)
}

/// All pages in tree order.
pub fn pages(index: &NotebookIndex) -> Vec<PageId> {
  rows(index)
    .into_iter()
    .filter_map(|r| match r.kind {
      RowKind::Page(p) => Some(p),
      _ => None,
    })
    .collect()
}

#[cfg(test)]
mod tests {
  use super::*;
  use oxnote_core::{
    Block, BlockContent, Color, InkContent, InkPoint, InkTool, Notebook, Page, Point, Section, SectionEntry,
    SectionGroup, SectionGroupId, SectionId, Stroke, StrokeId,
  };

  fn page(title: &str, level: u8) -> Page {
    let mut p = Page::new(title);
    p.level = level;
    p
  }

  fn section(name: &str, pages: Vec<Page>) -> SectionEntry {
    SectionEntry::Section(Section {
      id: SectionId::new(),
      name: name.into(),
      color: None,
      pages,
    })
  }

  #[test]
  fn tree_builds_from_notebook_index_without_blocks() {
    let mut nb = Notebook::new("nb");
    let mut inked = page("p", 0);
    let stroke = Stroke {
      id: StrokeId::new(),
      tool: InkTool::Pen,
      color: Color::BLACK,
      width: 1.0,
      fit_to_curve: false,
      points: vec![InkPoint::new(0.0, 0.0), InkPoint::new(1.0, 1.0)].into(),
    };
    inked.blocks.push(Block::new(
      Point::ZERO,
      BlockContent::Ink(InkContent { strokes: vec![stroke] }),
    ));
    let group = SectionGroup {
      id: SectionGroupId::new(),
      name: "Group".into(),
      entries: vec![section("Inner", vec![page("a", 0)])],
    };
    nb.entries
      .push(section("Top", vec![inked, page("sub", 1), page("", 0)]));
    nb.entries.push(SectionEntry::Group(group));
    let index = nb.index();
    let rows = rows(&index);
    let shape: Vec<_> = rows.iter().map(|r| (r.depth, r.label.as_str())).collect();
    assert_eq!(
      shape,
      [
        (0, "Top"),
        (1, "p"),
        (2, "sub"),
        (1, "Untitled"),
        (0, "Group"),
        (1, "Inner"),
        (2, "a")
      ]
    );
    let ids = pages(&index);
    let expected: Vec<PageId> = nb.pages().map(|p| p.id).collect();
    assert_eq!(ids, expected);
    assert_eq!(super::page(&index, ids[1]).unwrap().title, "sub");
    assert_eq!(super::page(&index, ids[3]).unwrap().title, "a");
    assert_eq!(
      super::page(&index, ids[0]).unwrap().ink_points,
      2,
      "summaries carry the page's size"
    );
    assert!(super::page(&index, PageId::new()).is_none());
  }
}
