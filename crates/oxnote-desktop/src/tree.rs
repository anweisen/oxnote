//! The notebook tree flattened into rows: section groups, sections, pages (sub-pages indented).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};

use oxnote_core::{IndexEntry, NotebookIndex, PageId, PageSummary};

#[derive(Clone, Copy, Hash, Debug, PartialEq, Eq)]
pub enum RowKind {
  Group(oxnote_core::SectionGroupId),
  Section(oxnote_core::SectionId),
  Page(PageId),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
  pub depth: usize,
  pub label: String,
  pub kind: RowKind,
}

impl Row {
  pub fn display(&self, lang: oxnote_i18n::Lang) -> &str {
    if matches!(self.kind, RowKind::Page(_)) && self.label.is_empty() {
      oxnote_i18n::msg::untitled(lang)
    } else {
      &self.label
    }
  }
}

/// Rows made from the notebook so far, on screen or not.
#[cfg(gui_test)]
pub static WALKED: AtomicU64 = AtomicU64::new(0);

pub fn rows(index: &NotebookIndex) -> Vec<Row> {
  let mut out = Vec::new();
  walk(&index.entries, 0, &mut out);
  #[cfg(gui_test)]
  WALKED.fetch_add(out.len() as u64, Ordering::Relaxed);
  out
}

fn walk(entries: &[IndexEntry], depth: usize, out: &mut Vec<Row>) {
  for entry in entries {
    match entry {
      IndexEntry::Group(g) => {
        out.push(Row {
          depth,
          label: g.name.clone(),
          kind: RowKind::Group(g.id),
        });
        walk(&g.entries, depth + 1, out);
      }
      IndexEntry::Section(s) => {
        out.push(Row {
          depth,
          label: s.name.clone(),
          kind: RowKind::Section(s.id),
        });
        for page in &s.pages {
          out.push(Row {
            depth: depth + 1 + page.level as usize,
            label: if page.title.trim().is_empty() {
              String::new()
            } else {
              page.title.clone()
            },
            kind: RowKind::Page(page.id),
          });
        }
      }
    }
  }
}

pub fn visible(rows: &[Row], collapsed: &HashSet<RowKind>) -> Vec<usize> {
  let mut hidden_below = usize::MAX;
  rows
    .iter()
    .enumerate()
    .filter_map(|(i, row)| {
      if row.depth > hidden_below {
        return None;
      }
      hidden_below = if collapsed.contains(&row.kind) {
        row.depth
      } else {
        usize::MAX
      };
      Some(i)
    })
    .collect()
}

/// The sidebar's rows, those that show, and the one among them that the keyboard is on.
pub struct Tree {
  pub rows: Vec<Row>,
  pub visible: Vec<usize>,
  pub cursor: usize,
  pub collapsed: HashSet<RowKind>,
  revision: u64,
}

/// Never the same for two trees or two states of one, the cursor aside.
fn next_revision() -> u64 {
  static LAST: AtomicU64 = AtomicU64::new(0);
  LAST.fetch_add(1, Ordering::Relaxed) + 1
}

impl Tree {
  pub fn revision(&self) -> u64 {
    self.revision
  }

  pub fn new(index: &NotebookIndex) -> Self {
    let rows = rows(index);
    Self {
      visible: (0..rows.len()).collect(),
      rows,
      cursor: 0,
      collapsed: HashSet::new(),
      revision: next_revision(),
    }
  }

  /// The cursor stays on its row; if that is gone, it goes to the nearest one before it that is left.
  pub fn rebuild(&mut self, index: &NotebookIndex) {
    let before = std::mem::replace(&mut self.rows, rows(index));
    let shown = std::mem::replace(&mut self.visible, visible(&self.rows, &self.collapsed));
    self.revision = next_revision();
    let now: HashMap<_, _> = (self.visible.iter().enumerate())
      .map(|(at, i)| (self.rows[*i].kind, at))
      .collect();
    let old = shown.iter().take(self.cursor + 1).rev();
    self.cursor = old
      .filter_map(|i| now.get(&before[*i].kind))
      .next()
      .copied()
      .unwrap_or(0);
  }

  /// Puts the cursor on a row, if it shows.
  pub fn go_to(&mut self, kind: RowKind) {
    let at = self.visible.iter().position(|i| self.rows[*i].kind == kind);
    self.cursor = at.unwrap_or(self.cursor);
  }

  /// Folds or unfolds a row, which a refresh may have moved or removed since it was drawn.
  pub fn disclose(&mut self, kind: RowKind) {
    let Some(i) = self.rows.iter().position(|r| r.kind == kind) else {
      return;
    };
    self.revision = next_revision();
    if !self.collapsed.insert(kind) {
      self.collapsed.remove(&kind);
    }
    self.visible = visible(&self.rows, &self.collapsed);
    self.cursor = self.visible.binary_search(&i).unwrap_or_default();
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

  #[test]
  fn a_rename_and_a_disclosure_are_new_revisions() {
    let mut nb = Notebook::new("N");
    nb.entries.push(section("A", vec![page("a", 1)]));
    let mut tree = Tree::new(&nb.index());
    let mut seen = vec![tree.revision(), Tree::new(&nb.index()).revision()];
    nb.entries[0] = section("B", vec![page("b", 1)]);
    tree.rebuild(&nb.index());
    seen.push(tree.revision());
    tree.disclose(tree.rows[0].kind);
    seen.push(tree.revision());
    let distinct: HashSet<_> = seen.iter().collect();
    assert_eq!(distinct.len(), seen.len(), "{seen:?}");
  }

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
      flat_ends: false,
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
    let shape: Vec<_> = rows
      .iter()
      .map(|r| (r.depth, r.display(oxnote_i18n::Lang::En)))
      .collect();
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
    assert_eq!(visible(&rows, &[rows[1].kind, rows[4].kind].into()), [0, 1, 3, 4]);
    assert_eq!(visible(&rows, &[rows[0].kind].into()), [0, 4, 5, 6]);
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

  fn two_sections() -> Notebook {
    let mut nb = Notebook::new("nb");
    nb.entries.push(section("A", vec![page("a1", 0), page("a2", 0)]));
    nb.entries.push(section("B", vec![page("b1", 0), page("b2", 0)]));
    nb
  }

  fn at_cursor(tree: &Tree) -> &str {
    &tree.rows[tree.visible[tree.cursor]].label
  }

  #[test]
  fn the_cursor_stays_on_its_row_when_others_come_and_go() {
    let mut nb = two_sections();
    let mut tree = Tree::new(&nb.index());
    tree.cursor = 4;
    assert_eq!(at_cursor(&tree), "b1");
    nb.entries.insert(0, section("New", vec![page("n", 0)]));
    tree.rebuild(&nb.index());
    assert_eq!(at_cursor(&tree), "b1", "rows above it came");
    nb.entries.drain(..2);
    tree.rebuild(&nb.index());
    assert_eq!(at_cursor(&tree), "b1", "rows above it went");
    let SectionEntry::Section(b) = &mut nb.entries[0] else {
      unreachable!()
    };
    b.pages.remove(0);
    tree.rebuild(&nb.index());
    assert_eq!(at_cursor(&tree), "B", "the row before the one that went");
    nb.entries.clear();
    tree.rebuild(&nb.index());
    assert_eq!((tree.cursor, tree.visible.len()), (0, 0));
  }

  #[test]
  fn a_click_from_before_a_refresh_folds_the_row_it_was_on() {
    let mut nb = two_sections();
    let mut tree = Tree::new(&nb.index());
    let kind = tree.rows[3].kind;
    nb.entries.remove(0);
    tree.rebuild(&nb.index());
    tree.disclose(kind);
    assert_eq!(tree.collapsed, [kind].into());
    assert_eq!(at_cursor(&tree), "B");
    nb.entries.clear();
    tree.rebuild(&nb.index());
    tree.disclose(kind);
    assert_eq!(tree.collapsed, [kind].into(), "it is gone: nothing to fold");
  }
}
