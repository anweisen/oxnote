//! `oxnote probe`: a reader-neutral summary of an imported notebook for the OneNote test harness
//! (`tools/onenote-harness`), which compares it with what OfficeIMO and OneNote itself report. Also reads oxnote
//! notebook folders, so a store can be compared with the OneNote file it was imported from.

use std::path::Path;

use oxnote_core::{Block, BlockContent, Page, SectionEntry, Size, Stroke, TextItem};
use oxnote_import_one::import_path;
use serde::Serialize;

#[derive(Serialize)]
pub struct Probe {
  reader: &'static str,
  source: String,
  sections: Vec<ProbeSection>,
  errors: Vec<String>,
  notes: Vec<String>,
}

#[derive(Serialize)]
struct ProbeSection {
  path: Vec<String>,
  pages: Vec<ProbePage>,
}

#[derive(Serialize, Default)]
struct ProbePage {
  title: String,
  level: u8,
  texts: Vec<String>,
  tables: Vec<Vec<Vec<String>>>,
  images: u32,
  files: u32,
  ink_objects: u32,
  ink_strokes: Option<u32>,
  /// Strokes with pressure on their points; null in OneNote and OfficeIMO probes.
  ink_pressure_strokes: Option<u32>,
  /// Strokes drawn fit-to-curve; null in OneNote and OfficeIMO probes.
  ink_curve_strokes: Option<u32>,
  /// `[x, y, w, h]` in pt of page-level images (incl. PDF printout pages) and ink blocks; anchored blocks skipped.
  image_rects: Option<Vec<[f32; 4]>>,
  ink_rects: Option<Vec<[f32; 4]>>,
}

pub fn probe(path: &Path, cache: bool) -> Probe {
  let mut probe = Probe {
    reader: "oxnote",
    source: path.display().to_string(),
    sections: Vec::new(),
    errors: Vec::new(),
    notes: Vec::new(),
  };
  if crate::source::is_store(path) {
    match crate::source::load(path, cache) {
      Ok(loaded) => {
        probe.notes = loaded.warnings.iter().map(|w| format!("warning: {w}")).collect();
        walk(&loaded.notebook.entries, &mut Vec::new(), &mut probe.sections);
      }
      Err(e) => probe.errors.push(format!("{e:#}")),
    }
    return probe;
  }
  match import_path(path) {
    Ok(import) => {
      probe.notes = import.warnings.iter().map(|w| format!("warning: {w}")).collect();
      walk(&import.notebook.entries, &mut Vec::new(), &mut probe.sections);
    }
    Err(e) => probe.errors.push(format!("{e:#}")),
  }
  probe
}

fn walk(entries: &[SectionEntry], prefix: &mut Vec<String>, out: &mut Vec<ProbeSection>) {
  for entry in entries {
    if let SectionEntry::Section(s) = entry {
      let mut path = prefix.clone();
      path.push(s.name.clone());
      out.push(ProbeSection {
        path,
        pages: s.pages.iter().map(page).collect(),
      });
    }
  }
  // Groups after sections, like OneNote's hierarchy and OfficeIMO's model.
  for entry in entries {
    if let SectionEntry::Group(g) = entry {
      prefix.push(g.name.clone());
      walk(&g.entries, prefix, out);
      prefix.pop();
    }
  }
}

fn page(p: &Page) -> ProbePage {
  let mut pp = ProbePage {
    title: norm(&p.title),
    level: p.level,
    image_rects: Some(Vec::new()),
    ink_rects: Some(Vec::new()),
    ..Default::default()
  };
  for block in &p.blocks {
    match &block.content {
      BlockContent::Text(t) => items(&mut pp, &t.items, None),
      BlockContent::Image(_) | BlockContent::PdfPage(_) => pp.images += 1,
      BlockContent::Ink(ink) => add_ink(&mut pp, &ink.strokes),
      BlockContent::File(_) => pp.files += 1,
    }
    if block.anchor.is_none() {
      rect(&mut pp, block);
    }
  }
  pp
}

fn rect(pp: &mut ProbePage, block: &Block) {
  let (x, y) = (block.position.x, block.position.y);
  // The probe does not decode assets, so an image without a stored size reports 0 x 0.
  let sized = |s: Option<Size>| s.map_or([x, y, 0.0, 0.0], |s| [x, y, s.width, s.height]);
  let (rects, r) = match &block.content {
    BlockContent::Image(i) => (&mut pp.image_rects, sized(i.size.or(block.size))),
    BlockContent::PdfPage(p) => (&mut pp.image_rects, sized(p.size.or(block.size))),
    BlockContent::Ink(ink) => {
      let b = ink.bounds().unwrap_or_default();
      (
        &mut pp.ink_rects,
        [x + b.origin.x, y + b.origin.y, b.size.width, b.size.height],
      )
    }
    BlockContent::Text(_) | BlockContent::File(_) => return,
  };
  rects.get_or_insert_with(Vec::new).push(r);
}

fn add_ink(pp: &mut ProbePage, strokes: &[Stroke]) {
  let count = |f: fn(&Stroke) -> bool| strokes.iter().filter(|s| f(s)).count() as u32;
  pp.ink_objects += 1;
  *pp.ink_strokes.get_or_insert(0) += strokes.len() as u32;
  *pp.ink_pressure_strokes.get_or_insert(0) += count(|s| s.points.iter().any(|p| p.pressure.is_some()));
  *pp.ink_curve_strokes.get_or_insert(0) += count(|s| s.fit_to_curve);
}

fn items(pp: &mut ProbePage, items_: &[TextItem], mut cell: Option<&mut Vec<String>>) {
  for item in items_ {
    match item {
      TextItem::Paragraph(para) => {
        let text = norm(&para.plain_text());
        if text.is_empty() {
          continue;
        }
        match cell.as_deref_mut() {
          Some(parts) => parts.push(text),
          None => pp.texts.push(text),
        }
      }
      TextItem::Table(t) => {
        let rows = t
          .rows
          .iter()
          .map(|r| {
            r.cells
              .iter()
              .map(|c| {
                let mut parts = Vec::new();
                items(pp, &c.items, Some(&mut parts));
                parts.join(" ")
              })
              .collect()
          })
          .collect();
        pp.tables.push(rows);
      }
      TextItem::Image(_) => pp.images += 1,
      TextItem::Ink(ink) => add_ink(pp, &ink.strokes),
      TextItem::File(_) => pp.files += 1,
    }
  }
}

/// Same normalization as the harness: no-break space to space, zero-width space removed, whitespace collapsed.
/// (The harness also applies Unicode NFC; oxnote has no normalization crate, so composed input is assumed.)
fn norm(s: &str) -> String {
  s.replace('\u{a0}', " ")
    .replace('\u{200b}', "")
    .split_whitespace()
    .collect::<Vec<_>>()
    .join(" ")
}
