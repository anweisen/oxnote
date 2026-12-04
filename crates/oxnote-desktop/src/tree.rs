//! The notebook tree flattened into rows: section groups, sections, pages (sub-pages indented).

use oxnote_core::{Notebook, Page, SectionEntry};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowKind {
  Group,
  Section,
  Page(PageRef),
}

/// Path to a page: indices through groups, then section index, then page index.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PageRef {
  pub entries: Vec<usize>,
  pub page: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
  pub depth: usize,
  pub label: String,
  pub kind: RowKind,
}

pub fn rows(notebook: &Notebook) -> Vec<Row> {
  let mut out = Vec::new();
  walk(&notebook.entries, 0, &mut Vec::new(), &mut out);
  out
}

fn walk(entries: &[SectionEntry], depth: usize, path: &mut Vec<usize>, out: &mut Vec<Row>) {
  for (i, entry) in entries.iter().enumerate() {
    path.push(i);
    match entry {
      SectionEntry::Group(g) => {
        out.push(Row {
          depth,
          label: g.name.clone(),
          kind: RowKind::Group,
        });
        walk(&g.entries, depth + 1, path, out);
      }
      SectionEntry::Section(s) => {
        out.push(Row {
          depth,
          label: s.name.clone(),
          kind: RowKind::Section,
        });
        for (p, page) in s.pages.iter().enumerate() {
          out.push(Row {
            depth: depth + 1 + page.level as usize,
            label: if page.title.trim().is_empty() {
              "Untitled page".into()
            } else {
              page.title.clone()
            },
            kind: RowKind::Page(PageRef {
              entries: path.clone(),
              page: p,
            }),
          });
        }
      }
    }
    path.pop();
  }
}

pub fn page<'a>(notebook: &'a Notebook, r: &PageRef) -> Option<&'a Page> {
  let mut entries = &notebook.entries;
  let (last, groups) = r.entries.split_last()?;
  for &i in groups {
    match entries.get(i)? {
      SectionEntry::Group(g) => entries = &g.entries,
      SectionEntry::Section(_) => return None,
    }
  }
  match entries.get(*last)? {
    SectionEntry::Section(s) => s.pages.get(r.page),
    SectionEntry::Group(_) => None,
  }
}

/// All pages in tree order.
pub fn pages(notebook: &Notebook) -> Vec<PageRef> {
  rows(notebook)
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
  use oxnote_core::{Section, SectionGroup, SectionGroupId, SectionId};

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
  fn flattens_groups_sections_and_subpages() {
    let mut nb = Notebook::new("nb");
    let group = SectionGroup {
      id: SectionGroupId::new(),
      name: "Group".into(),
      entries: vec![section("Inner", vec![page("a", 0)])],
    };
    nb.entries
      .push(section("Top", vec![page("p", 0), page("sub", 1), page("", 0)]));
    nb.entries.push(SectionEntry::Group(group));
    let rows = rows(&nb);
    let shape: Vec<_> = rows.iter().map(|r| (r.depth, r.label.as_str())).collect();
    assert_eq!(
      shape,
      [
        (0, "Top"),
        (1, "p"),
        (2, "sub"),
        (1, "Untitled page"),
        (0, "Group"),
        (1, "Inner"),
        (2, "a")
      ]
    );
    let refs = pages(&nb);
    assert_eq!(refs.len(), 4);
    assert_eq!(super::page(&nb, &refs[1]).unwrap().title, "sub");
    assert_eq!(super::page(&nb, &refs[3]).unwrap().title, "a");
  }
}
