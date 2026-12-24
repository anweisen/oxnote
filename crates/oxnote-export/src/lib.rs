//! Export oxnote notebooks, sections or single pages to JSON (the core model), Markdown and HTML.
//!
//! Output layout under the target directory:
//! - `json`: `notebook.json` plus `assets/`.
//! - `md` / `html`: `index.<ext>`, one file per page under `<group>/<section>/`, and `assets/` holding referenced
//!   assets as `<sha256>.<ext>` and rendered ink as `ink-<block id>.svg` (Markdown only; HTML inlines ink).

mod highlight;
mod html;
mod markdown;
mod svg;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use oxnote_core::{
  Anchor, AssetId, AssetSource, Block, BlockContent, BlockId, Notebook, Page, PageId, Point, Section, SectionEntry,
  SectionId,
};

pub use html::page_html;
pub use markdown::page_markdown;
pub use svg::ink_svg;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
  Json,
  Markdown,
  Html,
}

impl Format {
  pub fn extension(self) -> &'static str {
    match self {
      Format::Json => "json",
      Format::Markdown => "md",
      Format::Html => "html",
    }
  }
}

/// What part of the notebook to export.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selection {
  Notebook,
  Section(SectionId),
  Page(PageId),
}

#[derive(Debug, thiserror::Error)]
pub enum ExportError {
  #[error("{0}: {1}")]
  Io(PathBuf, #[source] std::io::Error),
  #[error("serializing JSON: {0}")]
  Json(#[from] serde_json::Error),
  #[error("{0} not found in notebook")]
  NotFound(String),
}

#[derive(Debug, Default)]
pub struct ExportSummary {
  pub files: Vec<PathBuf>,
  /// Assets referenced by the model but missing from the store.
  pub missing_assets: Vec<AssetId>,
}

/// A file produced while rendering a page, relative to the assets directory.
pub struct ExtraFile {
  /// File name inside the assets directory.
  pub name: String,
  pub data: Vec<u8>,
}

/// Copy of `nb` reduced to `selection`, with only the assets and PDF documents it still references.
pub fn select(nb: &Notebook, selection: Selection) -> Result<Notebook, ExportError> {
  let mut out = nb.clone();
  match selection {
    Selection::Notebook => {}
    Selection::Section(id) => {
      let section = nb
        .sections()
        .into_iter()
        .find(|(_, s)| s.id == id)
        .map(|(_, s)| s.clone());
      let section = section.ok_or_else(|| ExportError::NotFound(format!("section {id}")))?;
      out.entries = vec![SectionEntry::Section(section)];
    }
    Selection::Page(id) => {
      let (section, page) = nb
        .sections()
        .into_iter()
        .find_map(|(_, s)| s.pages.iter().find(|p| p.id == id).map(|p| (s, p)))
        .ok_or_else(|| ExportError::NotFound(format!("page {id}")))?;
      out.entries = vec![SectionEntry::Section(Section {
        pages: vec![page.clone()],
        ..section.clone()
      })];
    }
  }
  let mut used: BTreeSet<AssetId> = BTreeSet::new();
  let mut docs = HashSet::new();
  for page in out.pages() {
    for block in &page.blocks {
      used.extend(block.content.asset_refs());
      if let oxnote_core::BlockContent::PdfPage(p) = &block.content {
        docs.insert(p.page.document);
      }
    }
  }
  out.documents.retain(|d| docs.contains(&d.id));
  used.extend(out.documents.iter().map(|d| d.asset));
  out.assets.retain(|id, _| used.contains(id));
  Ok(out)
}

/// Export `selection` of `nb` in `format` into `out_dir` (created if needed).
pub fn export(
  nb: &Notebook,
  store: &dyn AssetSource,
  selection: Selection,
  format: Format,
  out_dir: &Path,
) -> Result<ExportSummary, ExportError> {
  let nb = select(nb, selection)?;
  let mut summary = ExportSummary::default();
  let mut writer = Writer {
    root: out_dir,
    summary: &mut summary,
  };
  writer.assets(&nb, store)?;
  match format {
    Format::Json => {
      let json = serde_json::to_vec_pretty(&nb)?;
      writer.write(Path::new("notebook.json"), &json)?;
    }
    Format::Markdown | Format::Html => writer.documents(&nb, format)?,
  }
  Ok(summary)
}

struct Writer<'a> {
  root: &'a Path,
  summary: &'a mut ExportSummary,
}

impl Writer<'_> {
  fn write(&mut self, rel: &Path, data: &[u8]) -> Result<(), ExportError> {
    let path = self.root.join(rel);
    if let Some(parent) = path.parent() {
      fs::create_dir_all(parent).map_err(|e| ExportError::Io(parent.to_path_buf(), e))?;
    }
    fs::write(&path, data).map_err(|e| ExportError::Io(path.clone(), e))?;
    self.summary.files.push(path);
    Ok(())
  }

  fn assets(&mut self, nb: &Notebook, store: &dyn AssetSource) -> Result<(), ExportError> {
    for asset in nb.assets.values() {
      match store.asset_bytes(&asset.hash) {
        Some(data) => self.write(&Path::new("assets").join(asset.stored_file_name()), &data)?,
        None => self.summary.missing_assets.push(asset.id),
      }
    }
    Ok(())
  }

  fn documents(&mut self, nb: &Notebook, format: Format) -> Result<(), ExportError> {
    let ext = format.extension();
    let mut index = Vec::new();
    let mut used_dirs = HashSet::new();
    for (groups, section) in nb.sections() {
      let mut dir = PathBuf::new();
      for g in &groups {
        dir.push(safe_name(g));
      }
      let dir = unique(dir.join(safe_name(&section.name)), &mut used_dirs);
      let mut pages = Vec::new();
      let mut used = HashSet::new();
      for (i, page) in section.pages.iter().enumerate() {
        let name = unique(
          PathBuf::from(format!("{:02} {}.{ext}", i + 1, safe_name(page.display_title()))),
          &mut used,
        );
        let rel = dir.join(&name);
        let depth = rel.components().count() - 1;
        let assets_prefix = format!("{}assets/", "../".repeat(depth));
        let (text, extra) = render(nb, page, format, &assets_prefix);
        self.write(&rel, text.as_bytes())?;
        for file in extra {
          self.write(&Path::new("assets").join(file.name), &file.data)?;
        }
        pages.push((page, rel));
      }
      index.push((groups, section, pages));
    }
    let text = match format {
      Format::Html => html::index_html(nb, &index),
      _ => markdown::index_markdown(nb, &index),
    };
    self.write(Path::new(&format!("index.{ext}")), text.as_bytes())
  }
}

pub(crate) type IndexEntry<'a> = (Vec<&'a str>, &'a Section, Vec<(&'a Page, PathBuf)>);

fn render(nb: &Notebook, page: &Page, format: Format, assets_prefix: &str) -> (String, Vec<ExtraFile>) {
  match format {
    Format::Html => (html::page_html(nb, page, assets_prefix), Vec::new()),
    _ => markdown::render(nb, page, assets_prefix),
  }
}

/// Page-space position of every block, following anchors. Unresolvable anchors fall back to the stored position.
pub(crate) fn absolute_positions(page: &Page) -> HashMap<BlockId, Point> {
  let mut out = HashMap::new();
  for block in &page.blocks {
    out.insert(block.id, resolve(page, block, 0));
  }
  out
}

fn resolve(page: &Page, block: &Block, depth: u8) -> Point {
  let base = match block.anchor {
    _ if depth > 8 => None,
    None => None,
    Some(Anchor::Block { block: target }) => page.blocks.iter().find(|b| b.id == target),
    Some(Anchor::PdfPage { page: r }) => page
      .blocks
      .iter()
      .find(|b| matches!(&b.content, BlockContent::PdfPage(p) if p.page == r)),
  };
  match base {
    Some(b) => {
      let o = resolve(page, b, depth + 1);
      Point::new(o.x + block.position.x, o.y + block.position.y)
    }
    None => block.position,
  }
}

/// Blocks in reading order: top to bottom, then left to right.
pub(crate) fn reading_order(page: &Page) -> Vec<(&Block, Point)> {
  let pos = absolute_positions(page);
  let mut blocks: Vec<_> = page.blocks.iter().map(|b| (b, pos[&b.id])).collect();
  blocks.sort_by(|a, b| a.1.y.total_cmp(&b.1.y).then(a.1.x.total_cmp(&b.1.x)));
  blocks
}

/// A file-system-safe name: no path separators, control or reserved characters, bounded length.
pub fn safe_name(name: &str) -> String {
  let cleaned: String = name
    .chars()
    .map(|c| {
      if c.is_control() || r#"/\:*?"<>|"#.contains(c) {
        '_'
      } else {
        c
      }
    })
    .collect::<String>()
    .split_whitespace()
    .collect::<Vec<_>>()
    .join(" ");
  let trimmed = cleaned.trim_matches(|c: char| c == '.' || c == ' ');
  let mut out: String = trimmed.chars().take(80).collect();
  if out.is_empty() {
    out = "untitled".into();
  }
  out
}

fn unique(path: PathBuf, used: &mut HashSet<PathBuf>) -> PathBuf {
  if used.insert(path.clone()) {
    return path;
  }
  let stem = path
    .file_stem()
    .map(|s| s.to_string_lossy().into_owned())
    .unwrap_or_default();
  let ext = path
    .extension()
    .map(|e| format!(".{}", e.to_string_lossy()))
    .unwrap_or_default();
  for n in 2.. {
    let candidate = path.with_file_name(format!("{stem} ({n}){ext}"));
    if used.insert(candidate.clone()) {
      return candidate;
    }
  }
  unreachable!()
}

/// Relative URL for a path inside the export, percent-encoding what browsers and Markdown renderers choke on.
pub(crate) fn url_path(path: &Path) -> String {
  let mut out = String::new();
  for (i, comp) in path.components().enumerate() {
    if i > 0 {
      out.push('/');
    }
    for b in comp.as_os_str().to_string_lossy().bytes() {
      match b {
        b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'(' | b')' => out.push(b as char),
        _ => out.push_str(&format!("%{b:02X}")),
      }
    }
  }
  out
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn safe_names() {
    assert_eq!(safe_name("a/b\\c: d?"), "a_b_c_ d_");
    assert_eq!(safe_name("  ..  "), "untitled");
    assert_eq!(safe_name("../../etc"), "_.._etc");
    assert_eq!(safe_name(&"x".repeat(200)).len(), 80);
  }

  #[test]
  fn unique_paths() {
    let mut used = HashSet::new();
    assert_eq!(unique("a.md".into(), &mut used), PathBuf::from("a.md"));
    assert_eq!(unique("a.md".into(), &mut used), PathBuf::from("a (2).md"));
  }

  #[test]
  fn url_encoding() {
    assert_eq!(
      url_path(Path::new("My Section/01 Ä.html")),
      "My%20Section/01%20%C3%84.html"
    );
  }
}
