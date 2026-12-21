//! Integration tests on real OneNote files from `testdata/` (see `testdata/README.md`).

use std::path::{Path, PathBuf};

use oxnote_core::{AssetStore, BlockContent, InkTool, Notebook, SectionEntry, TextItem};
use oxnote_export::{Format, Selection};
use oxnote_import_one::{Import, ImportError, MemoryFiles, import_files, import_path};

fn testdata(rel: &str) -> PathBuf {
  Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata").join(rel)
}

fn import(rel: &str) -> Import {
  let path = testdata(rel);
  import_path(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn paragraphs(nb: &Notebook) -> Vec<&oxnote_core::Paragraph> {
  let mut out = Vec::new();
  for page in nb.pages() {
    for block in &page.blocks {
      if let BlockContent::Text(t) = &block.content {
        t.walk(&mut |item| {
          if let TextItem::Paragraph(p) = item {
            out.push(p);
          }
        });
      }
    }
  }
  out
}

/// A fresh, empty directory under the system temp dir.
fn temp_dir(name: &str) -> PathBuf {
  let dir = std::env::temp_dir().join(format!("oxnote-test-{}-{name}", std::process::id()));
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  dir
}

#[test]
fn import_path_with_sink_matches_import_path_exact() {
  use oxnote_core::ContentHash;
  use oxnote_import_one::import_path_with_sink;
  use std::borrow::Cow;

  #[derive(Default)]
  struct Sink {
    blobs: std::collections::HashMap<ContentHash, Vec<u8>>,
    reads: std::cell::Cell<usize>,
  }
  impl oxnote_import_one::AssetSink for Sink {
    fn put(&mut self, data: Vec<u8>) -> Result<ContentHash, ImportError> {
      let hash = ContentHash::of(&data);
      self.blobs.insert(hash, data);
      Ok(hash)
    }

    fn get(&self, hash: &ContentHash) -> Option<Cow<'_, [u8]>> {
      self.reads.set(self.reads.get() + 1);
      self.blobs.get(hash).cloned().map(Cow::Owned)
    }
  }

  let path = testdata("joplin-converter/Printout.one");
  let expected = import_path(&path).unwrap();
  let mut sink = Sink::default();
  let actual = import_path_with_sink(&path, &mut sink).unwrap();
  assert_eq!(actual.notebook, expected.notebook);
  assert_eq!(actual.warnings, expected.warnings);
  assert_eq!(sink.reads.get(), 1, "read the PDF for its page sizes");
  assert_eq!(sink.blobs.len(), expected.notebook.assets.len());
  for asset in expected.notebook.assets.values() {
    assert_eq!(sink.blobs[&asset.hash], expected.assets.get(&asset.hash).unwrap());
  }
}

#[test]
fn unreadable_sink_pdf_fails_import() {
  use oxnote_core::ContentHash;
  struct Unreadable;
  impl oxnote_import_one::AssetSink for Unreadable {
    fn put(&mut self, data: Vec<u8>) -> Result<ContentHash, ImportError> {
      Ok(ContentHash::of(&data))
    }

    fn get(&self, _: &ContentHash) -> Option<std::borrow::Cow<'_, [u8]>> {
      None
    }
  }
  let result = oxnote_import_one::import_path_with_sink(&testdata("joplin-converter/Printout.one"), &mut Unreadable);
  assert!(result.is_err());
}

#[test]
fn directory_import_propagates_sink_failures() {
  use oxnote_core::ContentHash;
  struct Full;
  impl oxnote_import_one::AssetSink for Full {
    fn put(&mut self, _: Vec<u8>) -> Result<ContentHash, ImportError> {
      Err(ImportError::Io("asset".into(), std::io::Error::other("full")))
    }
    fn get(&self, _: &ContentHash) -> Option<std::borrow::Cow<'_, [u8]>> {
      None
    }
  }
  let dir = temp_dir("sink");
  std::fs::copy(testdata("joplin-converter/Printout.one"), dir.join("a.one")).unwrap();
  std::fs::copy(testdata("joplin-converter/ink.one"), dir.join("b.one")).unwrap();
  let result = oxnote_import_one::import_path_with_sink(&dir, &mut Full);
  std::fs::remove_dir_all(dir).unwrap();
  assert!(matches!(result, Err(ImportError::Io(_, e)) if e.to_string() == "full"));
}

#[test]
fn rich_text_section() {
  let imp = import("onenote-rs/New Section 1.one");
  let page = imp.notebook.pages().next().unwrap();
  assert_eq!(page.title, "Test Page");
  // 2020-10-27 10:47:23 UTC, shown in the canvas page header
  assert_eq!(page.created_ms, Some(1_603_795_643_000));
  assert_eq!(page.modified_ms, Some(1_603_795_959_000));
  let counts = page.block_counts();
  assert_eq!((counts.text, counts.tables, counts.image, counts.ink), (2, 2, 1, 1));
  assert!(counts.paragraphs >= 40);

  let paras = paragraphs(&imp.notebook);
  let runs: Vec<_> = paras.iter().flat_map(|p| &p.runs).collect();
  assert!(runs.iter().any(|r| r.style.bold && r.text == "Lorem"));
  assert!(runs.iter().any(|r| r.style.strikethrough));
  assert!(runs.iter().any(|r| r.style.superscript) && runs.iter().any(|r| r.style.subscript));
  assert!(
    runs
      .iter()
      .any(|r| r.link.as_deref() == Some("https://example.com") && r.text == "magna")
  );
  // the hidden HYPERLINK field code must not leak into visible text
  assert!(
    runs
      .iter()
      .all(|r| !r.text.contains("HYPERLINK") && !r.text.contains('\u{fddf}'))
  );
  assert!(runs.iter().any(|r| r.style.highlight.is_some()));
  let checks: Vec<_> = paras.iter().flat_map(|p| &p.tags).filter_map(|t| t.checked).collect();
  assert_eq!(checks, vec![false, true]);
  assert!(paras.iter().any(|p| {
    p.list
      .as_ref()
      .is_some_and(|l| l.kind == oxnote_core::ListKind::Ordered)
  }));
  assert!(
    paras
      .iter()
      .any(|p| p.list.as_ref().is_some_and(|l| l.kind == oxnote_core::ListKind::Bullet))
  );

  let (_, image) = imp.notebook.assets.iter().next().unwrap();
  assert_eq!(image.media_type, "image/jpeg");
  assert_eq!(imp.assets.get(&image.hash).unwrap().len() as u64, image.size);
}

#[test]
fn ids_are_deterministic() {
  let a = serde_json::to_string(&import("onenote-rs/New Section 1.one").notebook).unwrap();
  let b = serde_json::to_string(&import("onenote-rs/New Section 1.one").notebook).unwrap();
  assert_eq!(a, b);
}

#[test]
fn handwriting_is_spread_over_the_page() {
  let imp = import("onenote-rs/handwriting_recognition.one");
  let page = imp.notebook.pages().next().unwrap();
  assert_eq!(page.block_counts().strokes, 62);
  let mut positions: Vec<(i32, i32)> = page
    .blocks
    .iter()
    .filter(|b| matches!(b.content, BlockContent::Ink(_)))
    .map(|b| (b.position.x as i32, b.position.y as i32))
    .collect();
  positions.sort();
  positions.dedup();
  assert!(
    positions.len() > 50,
    "ink blocks collapsed onto {} positions",
    positions.len()
  );
  for block in &page.blocks {
    if let BlockContent::Ink(ink) = &block.content {
      let b = ink.bounds().unwrap();
      assert!(
        b.origin.x.abs() < 0.01 && b.origin.y.abs() < 0.01,
        "strokes must be block-relative"
      );
      assert!(ink.strokes.iter().all(|s| s.width > 0.0 && s.tool == InkTool::Pen));
    }
  }
}

#[test]
fn ink_colors() {
  let imp = import("joplin-converter/ink.one");
  let colors: std::collections::HashSet<_> = imp
    .notebook
    .pages()
    .flat_map(|p| &p.blocks)
    .filter_map(|b| match &b.content {
      BlockContent::Ink(i) => Some(
        i.strokes
          .iter()
          .map(|s| (s.color.r > 150, s.color.g > 100, s.color.b > 150)),
      ),
      _ => None,
    })
    .flatten()
    .collect();
  // black, red and green handwriting
  assert!(colors.contains(&(false, false, false)));
  assert!(colors.contains(&(true, false, false)));
  assert!(colors.contains(&(false, true, false)));
}

#[test]
fn notebook_with_section_group() {
  let imp = import("onenote-rs/New Section Group/Open Notebook.onetoc2");
  let nb = &imp.notebook;
  assert_eq!(nb.name, "New Section Group");
  let names: Vec<_> = nb.sections().iter().map(|(_, s)| s.name.clone()).collect();
  assert_eq!(names, vec!["New Section 1", "New Section 2"]);
  assert_eq!(nb.pages().count(), 3);
  assert!(nb.entries.iter().all(|e| matches!(e, SectionEntry::Section(_))));
  // the directory form resolves to the same notebook
  let via_dir = import("onenote-rs/New Section Group");
  assert_eq!(via_dir.notebook, imp.notebook);
}

#[test]
fn embedded_file() {
  let imp = import("interop/OneWithFileData.one");
  let file = imp
    .notebook
    .pages()
    .flat_map(|p| &p.blocks)
    .find_map(|b| match &b.content {
      BlockContent::Text(t) => t.items.iter().find_map(|i| match i {
        TextItem::File(f) => Some(f.clone()),
        _ => None,
      }),
      BlockContent::File(f) => Some(f.clone()),
      _ => None,
    })
    .expect("attachment");
  let asset = imp.notebook.asset(file.asset.unwrap()).unwrap();
  assert!(asset.size > 0);
  assert_eq!(imp.assets.get(&asset.hash).unwrap().len() as u64, asset.size);
}

/// A page without a title keeps an empty title in the model (no header on the canvas); lists and exports say "Untitled".
#[test]
fn untitled_page_keeps_an_empty_title() {
  let imp = import("interop/OneWithFileData.one");
  let page = imp.notebook.pages().next().unwrap();
  assert_eq!(page.title, "");
  assert_eq!(page.display_title(), "Untitled");
  assert!(page.created_ms.is_some());
  let (md, _) = oxnote_export::page_markdown(&imp.notebook, page, "assets");
  assert!(md.starts_with("# Untitled\n"), "{md}");
  assert!(oxnote_export::page_html(&imp.notebook, page, "assets").contains("<title>Untitled</title>"));
}

#[test]
fn printout_becomes_pdf_document() {
  let imp = import("joplin-converter/Printout.one");
  let nb = &imp.notebook;
  assert_eq!(nb.documents.len(), 1);
  let doc = &nb.documents[0];
  assert_eq!(doc.title.as_deref(), Some("test4.pdf"));
  let pdf = nb.asset(doc.asset).unwrap();
  assert_eq!(pdf.media_type, "application/pdf");
  assert!(imp.assets.get(&pdf.hash).unwrap().starts_with(b"%PDF-"));

  let page = nb.pages().next().unwrap();
  let pdf_page = page
    .blocks
    .iter()
    .find_map(|b| match &b.content {
      BlockContent::PdfPage(p) => Some(p),
      _ => None,
    })
    .expect("printout page block");
  let (resolved, index) = nb.resolve_pdf_page(pdf_page.page).unwrap();
  assert_eq!((resolved.id, index), (doc.id, 0));
  assert_eq!(nb.asset(pdf_page.preview.unwrap()).unwrap().media_type, "image/png");
  assert!(pdf_page.text.as_deref().unwrap().contains("Test"));
  assert!(imp.warnings.is_empty(), "{:?}", imp.warnings);
}

/// The canvas scales a PDF page into its block by the page's own size; without it the page was drawn at 1 pt per
/// point, larger than the printout image and the ink on it whenever OneNote shows the printout smaller (M9-1).
#[test]
fn printout_pages_carry_the_pdf_page_size() {
  let imp = import("joplin-converter/Printout.one");
  let doc = &imp.notebook.documents[0];
  let bytes = imp.assets.get(&imp.notebook.asset(doc.asset).unwrap().hash).unwrap();
  let file = oxnote_pdf::open(bytes.to_vec()).unwrap();
  let sizes: Vec<_> = doc.pages.iter().map(|p| p.size).collect();
  let expected: Vec<_> = doc.pages.iter().map(|p| file.page_size(p.source_index).ok()).collect();
  assert!(expected.iter().all(Option::is_some), "{expected:?}");
  assert_eq!(sizes, expected);
}

#[test]
fn export_all_formats() {
  for (rel, expect_svg) in [
    ("onenote-rs/New Section 1.one", true),
    ("onenote-rs/handwriting_recognition.one", true),
    ("onenote-rs/New Section Group/Open Notebook.onetoc2", false),
    ("interop/OneWithFileData.one", false),
    ("joplin-converter/Printout.one", false),
    ("joplin-converter/ink.one", true),
  ] {
    let imp = import(rel);
    let name = rel.replace(['/', ' '], "_");

    let dir = temp_dir(&format!("{name}-json"));
    oxnote_export::export(&imp.notebook, &imp.assets, Selection::Notebook, Format::Json, &dir).unwrap();
    let back: Notebook = serde_json::from_slice(&std::fs::read(dir.join("notebook.json")).unwrap()).unwrap();
    assert_eq!(back, imp.notebook, "{rel}: JSON roundtrip");
    for asset in imp.notebook.assets.values() {
      assert!(
        dir.join("assets").join(asset.stored_file_name()).is_file(),
        "{rel}: asset file"
      );
    }
    std::fs::remove_dir_all(&dir).unwrap();

    let dir = temp_dir(&format!("{name}-html"));
    let summary = oxnote_export::export(&imp.notebook, &imp.assets, Selection::Notebook, Format::Html, &dir).unwrap();
    assert!(summary.missing_assets.is_empty());
    let pages: Vec<String> = summary
      .files
      .iter()
      .filter(|f| f.extension().is_some_and(|e| e == "html") && !f.ends_with("index.html"))
      .map(|f| std::fs::read_to_string(f).unwrap())
      .collect();
    assert_eq!(pages.len(), imp.notebook.pages().count(), "{rel}");
    assert_eq!(
      pages.iter().any(|p| p.contains("<svg")),
      expect_svg,
      "{rel}: inline ink"
    );
    assert!(
      std::fs::read_to_string(dir.join("index.html"))
        .unwrap()
        .contains("<a href=")
    );
    std::fs::remove_dir_all(&dir).unwrap();

    let dir = temp_dir(&format!("{name}-md"));
    oxnote_export::export(&imp.notebook, &imp.assets, Selection::Notebook, Format::Markdown, &dir).unwrap();
    let svgs = std::fs::read_dir(dir.join("assets"))
      .map(|d| {
        d.filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().starts_with("ink-"))
          .count()
      })
      .unwrap_or(0);
    assert_eq!(svgs > 0, expect_svg, "{rel}: ink svg files");
    std::fs::remove_dir_all(&dir).unwrap();
  }
}

#[test]
fn export_single_page_and_section() {
  let imp = import("onenote-rs/New Section Group/Open Notebook.onetoc2");
  let section = imp.notebook.sections()[1].1.clone();
  let page = &section.pages[1];
  let selected = oxnote_export::select(&imp.notebook, Selection::Page(page.id)).unwrap();
  assert_eq!(selected.pages().count(), 1);
  // only the attachment on that page survives, not the image on its sibling page
  assert_eq!(selected.assets.len(), 1);
  let selected = oxnote_export::select(&imp.notebook, Selection::Section(section.id)).unwrap();
  assert_eq!(selected.pages().count(), 2);
  assert_eq!(selected.assets.len(), 2);
  assert!(oxnote_export::select(&imp.notebook, Selection::Page(oxnote_core::PageId::new())).is_err());
}

/// Ink containers with a nonzero offset hold container-relative strokes; the block lands at offset + stroke bounds,
/// next to the outlines it annotates (fetched fixture, skipped without `scripts/fetch-testdata.sh`).
#[test]
fn container_offsets_place_ink() {
  let path = testdata("fetched/joplin/desktop_missing_ink.one");
  if !path.is_file() {
    eprintln!("skipping: {} missing, run scripts/fetch-testdata.sh", path.display());
    return;
  }
  let imp = import_path(&path).unwrap();
  let page = imp.notebook.pages().next().unwrap();
  let ink: Vec<_> = page
    .blocks
    .iter()
    .filter_map(|b| match &b.content {
      BlockContent::Ink(i) => Some((b.position, i.strokes.len())),
      _ => None,
    })
    .collect();
  let near = |x: f32, y: f32, n: usize| {
    ink
      .iter()
      .any(|(p, s)| *s == n && (p.x - x).abs() < 0.5 && (p.y - y).abs() < 0.5)
  };
  // offsets (5.333, 37.675) and (7.987, 42.383) half inches, strokes from 50 ink units
  assert!(near(193.4, 1357.7, 13) && near(288.9, 1527.2, 1), "{ink:?}");
}

/// The ink container is scaled (sx 1.0, sy 7.18), but OneNote draws both strokes at the nominal pen width (2.8346 pt,
/// times the pressure curve): it never scales the pen with the drawing (M15-2 oracle).
#[test]
fn scaled_ink_keeps_nominal_width() {
  let path = testdata("fetched/joplin/scaled_ink.one");
  if !path.is_file() {
    eprintln!("skipping: {} missing, run scripts/fetch-testdata.sh", path.display());
    return;
  }
  let imp = import_path(&path).unwrap();
  let strokes: Vec<_> = imp
    .notebook
    .pages()
    .flat_map(|p| &p.blocks)
    .filter_map(|b| match &b.content {
      BlockContent::Ink(i) => Some(&i.strokes),
      _ => None,
    })
    .flatten()
    .collect();
  let widths: Vec<f32> = strokes.iter().map(|s| s.width).collect();
  assert_eq!(widths.len(), 2, "{widths:?}");
  assert!(widths.iter().all(|w| (w - 2.8346).abs() < 0.001), "{widths:?}");
  // OneNote draws 3.9 pt = 2.8346 pt x 1.375, the pressure-curve factor at the strokes' p 0.75
  let peak = strokes
    .iter()
    .flat_map(|s| s.points.iter())
    .filter_map(|p| p.pressure)
    .fold(0.0, f32::max);
  assert!((peak - 0.75).abs() < 0.001, "{peak}");
}

/// Local check on private sample P2 (never in CI or the repo): `OXNOTE_PRIVATE_P2=<section.one>` and optionally
/// `OXNOTE_PRIVATE_P2_PAGE` (1-based in `oxnote info` order, default 2). The page has a title, images and ink spread
/// over the page, not bunched at the origin.
#[test]
fn private_sample_p2() {
  let Some(path) = std::env::var_os("OXNOTE_PRIVATE_P2") else {
    eprintln!("skipping: OXNOTE_PRIVATE_P2 not set");
    return;
  };
  let n: usize = std::env::var("OXNOTE_PRIVATE_P2_PAGE").map_or(2, |v| v.parse().unwrap());
  let imp = import_path(Path::new(&path)).unwrap();
  let page = imp.notebook.pages().nth(n - 1).unwrap();
  assert!(!page.title.trim().is_empty());
  let counts = page.block_counts();
  assert!(counts.image > 0, "{counts:?}");
  let ink: Vec<_> = page
    .blocks
    .iter()
    .filter(|b| matches!(b.content, BlockContent::Ink(_)))
    .map(|b| b.position)
    .collect();
  assert!(ink.len() > 10, "{counts:?}");
  let (min_x, max_x) = ink
    .iter()
    .fold((f32::MAX, f32::MIN), |(a, b), p| (a.min(p.x), b.max(p.x)));
  let (min_y, max_y) = ink
    .iter()
    .fold((f32::MAX, f32::MIN), |(a, b), p| (a.min(p.y), b.max(p.y)));
  assert!(
    max_x - min_x > 200.0 && max_y - min_y > 400.0,
    "ink spans only {min_x}..{max_x} x {min_y}..{max_y}"
  );
  let at_origin = ink.iter().filter(|p| p.x < 30.0 && p.y < 30.0).count();
  assert!(
    at_origin * 20 < ink.len(),
    "{at_origin} of {} ink blocks at the origin",
    ink.len()
  );
}

/// Every fetched fixture (see `scripts/fetch-testdata.sh`) imports and exports without error.
#[test]
fn fetched_fixtures() {
  let root = testdata("fetched");
  if !root.is_dir() {
    eprintln!("skipping: {} missing, run scripts/fetch-testdata.sh", root.display());
    return;
  }
  let mut files = Vec::new();
  collect(&root, &mut files);
  assert!(!files.is_empty());
  for path in files {
    let imp = import_path(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let dir = temp_dir("fetched");
    oxnote_export::export(&imp.notebook, &imp.assets, Selection::Notebook, Format::Html, &dir)
      .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    std::fs::remove_dir_all(&dir).unwrap();
  }
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
  for entry in std::fs::read_dir(dir).unwrap() {
    let path = entry.unwrap().path();
    if path.is_dir() {
      collect(&path, out);
    } else if path.file_name().is_some_and(|n| {
      let n = n.to_string_lossy();
      n.ends_with(".one") || n.ends_with(".onetoc2")
    }) {
      out.push(path);
    }
  }
}

/// An 8-page PDF printout (needs `scripts/fetch-testdata.sh --large`).
#[test]
fn multi_page_printout() {
  let path = testdata("fetched/large/Large Desktop.one");
  if !path.is_file() {
    eprintln!(
      "skipping: {} missing, run scripts/fetch-testdata.sh --large",
      path.display()
    );
    return;
  }
  let imp = import_path(&path).unwrap();
  let doc = imp
    .notebook
    .documents
    .iter()
    .find(|d| d.title.as_deref() == Some("image_heavy.pdf"))
    .unwrap();
  let indices: Vec<u32> = doc.pages.iter().map(|p| p.source_index).collect();
  assert_eq!(indices, (0..8).collect::<Vec<_>>());
  let page = imp.notebook.pages().next().unwrap();
  assert_eq!(page.block_counts().pdf_page, 8);
}

#[test]
fn section_from_bytes_matches_section_from_file() {
  for rel in [
    "onenote-rs/New Section 1.one",
    "onenote-rs/handwriting_recognition.one",
    "interop/OneWithFileData.one",
    "joplin-converter/ink.one",
  ] {
    let path = testdata(rel);
    let from_file = import(rel);
    let name = path.file_name().unwrap().to_str().unwrap();
    let from_bytes = oxnote_import_one::import_section_bytes(&std::fs::read(&path).unwrap(), name).unwrap();
    assert_eq!(from_file.notebook, from_bytes.notebook, "{rel}");
    assert_eq!(from_file.warnings.len(), from_bytes.warnings.len(), "{rel}");
  }
}

#[test]
fn crash_seeds_return_errors() {
  // fuzz crash inputs (fuzz/README.md); the parser must reject them on its own, without a panic for `guarded` to catch
  let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/regressions/import_section");
  let mut seeds: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).collect();
  seeds.sort();
  assert!(seeds.len() >= 2, "{seeds:?}");
  for seed in seeds {
    let result = oxnote_import_one::import_section_bytes(&std::fs::read(&seed).unwrap(), "crash.one");
    if let Err(err) = result {
      assert!(
        !matches!(err, ImportError::ParserPanic { .. }),
        "{}: {err}",
        seed.display()
      );
      assert!(err.to_string().starts_with("crash.one: "), "{err}");
    }
  }
}

#[test]
fn dir_with_only_unreadable_sections_reports_their_errors() {
  let dir = temp_dir("unreadable");
  std::fs::write(dir.join("broken.one"), b"not a onenote section").unwrap();
  let err = import_path(&dir).err().expect("nothing readable");
  let msg = err.to_string();
  assert!(
    matches!(err, oxnote_import_one::ImportError::NoReadableSections { .. }),
    "{msg}"
  );
  assert!(msg.contains("broken.one"), "{msg}");
  assert!(!msg.contains("unsupported input"), "{msg}");
  let _ = std::fs::remove_dir_all(&dir);
}

/// The files under `testdata/<rel>`, keyed as a browser folder pick names them (`<rel's last part>/...`).
fn memory_files(rel: &str) -> MemoryFiles {
  fn add(files: &mut MemoryFiles, dir: &Path, prefix: &str) {
    for entry in std::fs::read_dir(dir).unwrap() {
      let path = entry.unwrap().path();
      let name = format!("{prefix}/{}", path.file_name().unwrap().to_str().unwrap());
      if path.is_dir() {
        add(files, &path, &name);
      } else {
        files.insert(&name, std::fs::read(&path).unwrap()).unwrap();
      }
    }
  }
  let dir = testdata(rel);
  let mut files = MemoryFiles::new();
  add(&mut files, &dir, dir.file_name().unwrap().to_str().unwrap());
  files
}

#[test]
fn notebook_from_memory_matches_notebook_from_disk() {
  // a notebook with its TOC, and a folder of sections plus a subfolder (no TOC: scanned)
  for rel in ["onenote-rs/New Section Group", "onenote-rs"] {
    let from_disk = import(rel);
    let from_memory = import_files(&memory_files(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"));
    assert_eq!(from_disk.notebook, from_memory.notebook, "{rel}");
    assert_eq!(from_disk.warnings, from_memory.warnings, "{rel}");
    for asset in from_disk.notebook.assets.values() {
      assert_eq!(
        from_disk.assets.get(&asset.hash),
        from_memory.assets.get(&asset.hash),
        "{rel}"
      );
    }
  }
}

#[test]
fn memory_set_without_notebook_files_is_unsupported() {
  let mut files = MemoryFiles::new();
  files.insert("Nb/readme.txt", b"hi".to_vec()).unwrap();
  let err = import_files(&files).err().expect("nothing to import");
  assert!(matches!(err, ImportError::Unsupported(_)), "{err}");
  assert!(matches!(
    import_files(&MemoryFiles::new()),
    Err(ImportError::Unsupported(_))
  ));
}

#[test]
fn toc_entry_cannot_leave_the_memory_set() {
  // rename the TOC's entry `New Section 1.one` to `..\ Section 1.one`
  let mut toc = std::fs::read(testdata("onenote-rs/New Section Group/Open Notebook.onetoc2")).unwrap();
  let name: Vec<u8> = "New Section 1".encode_utf16().flat_map(u16::to_le_bytes).collect();
  let at = toc.windows(name.len()).position(|w| w == name).unwrap();
  let evil: Vec<u8> = "..\\".encode_utf16().flat_map(u16::to_le_bytes).collect();
  toc[at..at + evil.len()].copy_from_slice(&evil);

  let mut files = MemoryFiles::new();
  files.insert("Open Notebook.onetoc2", toc).unwrap();
  files.insert("New Section 2.one", Vec::new()).unwrap();
  let err = import_files(&files)
    .err()
    .expect("a TOC entry with `..` must not import");
  assert!(matches!(err, ImportError::Parse { .. }), "{err}");
  assert!(err.to_string().contains("invalid path components"), "{err}");
}

#[test]
fn truncated_sections_import_or_fail_without_panic() {
  for rel in ["onenote-rs/New Section 1.one", "joplin-converter/ink.one"] {
    let good = std::fs::read(testdata(rel)).unwrap();
    for cut in (0..good.len()).step_by(good.len() / 29 + 1) {
      if let Err(e) = oxnote_import_one::import_section_bytes(&good[..cut], "cut.one") {
        assert!(e.to_string().starts_with("cut.one: "), "{rel} cut {cut}: {e}");
      }
    }
  }
}

fn strokes(nb: &Notebook) -> Vec<&oxnote_core::Stroke> {
  let mut out = Vec::new();
  for page in nb.pages() {
    for block in &page.blocks {
      match &block.content {
        BlockContent::Ink(ink) => out.extend(&ink.strokes),
        BlockContent::Text(t) => t.walk(&mut |item| {
          if let TextItem::Ink(ink) = item {
            out.extend(&ink.strokes);
          }
        }),
        _ => {}
      }
    }
  }
  out
}

/// 62 pen strokes; 61 carry a pressure channel. The one without it is also the one marked ignore-pressure.
#[test]
fn handwriting_has_pressure() {
  let imp = import("onenote-rs/handwriting_recognition.one");
  let all = strokes(&imp.notebook);
  assert_eq!(all.len(), 62);
  let with: Vec<_> = all.iter().filter(|s| s.points.pressure_at(0).is_some()).collect();
  for s in &all {
    let mut factors = Vec::new();
    oxnote_core::ink::packed::append_factors(&s.points, &mut factors);
    assert!(factors.is_empty());
    for p in s.points.iter() {
      assert_eq!(
        oxnote_ink::point_factor(&p),
        p.pressure.map_or(1., oxnote_ink::pressure_width)
      );
      assert_eq!(p.width_factor, None);
    }
  }
  assert_eq!(with.len(), 61, "pressure on {} strokes", with.len());
  for s in &all {
    let n = s.points.iter().filter(|p| p.pressure.is_some()).count();
    assert!(
      n == 0 || n == s.points.len(),
      "pressure on {n} of {} points",
      s.points.len()
    );
    assert!(
      s.points
        .iter()
        .flat_map(|p| p.pressure)
        .all(|v| (0.0..=1.0).contains(&v))
    );
  }
  assert!(with.iter().any(|s| {
    let first = s.points.pressure_at(0);
    s.points.iter().any(|p| p.pressure != first)
  }));
}

/// Needs the fetched samples for highlighters (none in the vendored ones), so it guards locally only; the
/// ignore-pressure rule itself is unit-tested in `src/ink.rs`.
#[test]
fn highlighters_have_no_pressure() {
  let mut highlighters = 0;
  for rel in ["joplin-converter/ink.one", "onenote-rs/handwriting_recognition.one"] {
    let imp = import(rel);
    for s in strokes(&imp.notebook)
      .into_iter()
      .filter(|s| s.tool == InkTool::Highlighter)
    {
      highlighters += 1;
      assert!(
        s.points
          .iter()
          .all(|p| p.pressure.is_none() && p.width_factor.is_none()),
        "{rel}"
      );
    }
  }
  let quick = testdata("fetched/joplin/aaa/Quick Notes.one");
  if quick.is_file() {
    let imp = import_path(&quick).unwrap();
    for s in strokes(&imp.notebook)
      .into_iter()
      .filter(|s| s.tool == InkTool::Highlighter)
    {
      highlighters += 1;
      assert!(s.points.iter().all(|p| p.pressure.is_none()));
    }
    assert!(highlighters > 0);
  }
}

/// Counts from the M15 upstream evidence: no vendored sample sets fit-to-curve; the fetched Quick Notes section sets
/// it on all 210 strokes. The positive case therefore runs locally only (CI does not fetch).
#[test]
fn fit_to_curve_imported() {
  for rel in ["onenote-rs/handwriting_recognition.one", "joplin-converter/ink.one"] {
    let imp = import(rel);
    assert!(strokes(&imp.notebook).iter().all(|s| !s.fit_to_curve), "{rel}");
  }
  let quick = testdata("fetched/joplin/aaa/Quick Notes.one");
  if !quick.is_file() {
    eprintln!(
      "skipping the fetched part: {} missing, run scripts/fetch-testdata.sh",
      quick.display()
    );
    return;
  }
  let imp = import_path(&quick).unwrap();
  let all = strokes(&imp.notebook);
  assert_eq!(all.len(), 210);
  assert_eq!(all.iter().filter(|s| s.fit_to_curve).count(), 210);
}

/// Each page's background against OneNote's own `PageSettings` for it (`testdata/onenote-oracle/page-backgrounds.xml`,
/// read with the COM API): OneNote's spacing in pt, its `#RRGGBB` colours.
#[test]
fn backgrounds_match_oracle() {
  use oxnote_core::{Color, LineSet, MarginLine, PageBackground, RuleLines};
  let imp = import("onenote-oracle/page-backgrounds.one");
  let pages: Vec<_> = imp.notebook.pages().collect();
  assert_eq!(pages.len(), 16);

  let rgb = |hex: u32| Color::rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8);
  let set = |spacing: f32, hex: u32| LineSet {
    spacing,
    color: rgb(hex),
  };
  let ruled = |spacing: f32, lines: u32, margin: Option<u32>| RuleLines {
    horizontal: Some(set(spacing, lines)),
    vertical: None,
    margin: margin.map(|m| MarginLine { color: rgb(m) }),
  };
  let grid = |spacing: f32, lines: u32| RuleLines {
    horizontal: Some(set(spacing, lines)),
    vertical: Some(set(spacing, lines)),
    margin: None,
  };
  let bg = |color: Option<u32>, lines: Option<RuleLines>| {
    Some(PageBackground {
      color: color.map(rgb),
      lines,
    })
  };
  const BLUE: u32 = 0xCAEBFD;
  const RED: u32 = 0xFF5050;
  let expected = [
    ("01 none", None),
    (
      "02 rule lines size 1 (13.43 pt)",
      bg(None, Some(ruled(13.427715, BLUE, Some(RED)))),
    ),
    (
      "03 rule lines size 2 (23.76 pt)",
      bg(None, Some(ruled(23.76, BLUE, Some(RED)))),
    ),
    (
      "04 rule lines size 3 (33.12 pt)",
      bg(None, Some(ruled(33.12, BLUE, Some(RED)))),
    ),
    (
      "05 rule lines size 4 (46.80 pt)",
      bg(None, Some(ruled(46.8, BLUE, Some(RED)))),
    ),
    ("06 grid size 1 (12 pt)", bg(None, Some(grid(12.0, BLUE)))),
    ("07 grid size 2 (1 cm)", bg(None, Some(grid(28.3464, BLUE)))),
    ("08 grid size 3 (1.5 cm)", bg(None, Some(grid(42.5196, BLUE)))),
    ("09 grid size 4 (2 cm)", bg(None, Some(grid(56.6928, BLUE)))),
    (
      "10 rule lines size 2 without margin line",
      bg(None, Some(ruled(23.76, BLUE, None))),
    ),
    (
      "11 rule lines size 2 green lines, blue margin",
      bg(None, Some(ruled(23.76, 0x00B050, Some(0x0070C0)))),
    ),
    ("12 grid size 2 red lines", bg(None, Some(grid(28.3464, 0xFF0000)))),
    ("13 page colour yellow, no lines", bg(Some(0xFFF2CC), None)),
    (
      "14 page colour blue, rule lines size 2",
      bg(Some(0xDEEBF7), Some(ruled(23.76, BLUE, Some(RED)))),
    ),
    ("15 A4 paper size, grid size 2", bg(None, Some(grid(28.3464, BLUE)))),
    (
      "16 rule lines size 2 with ink",
      bg(None, Some(ruled(23.76, BLUE, Some(RED)))),
    ),
  ];

  // OneNote's XML rounds the spacing differently from the stored f32 (half inches x 36).
  let round = |mut bg: PageBackground| {
    for set in bg
      .lines
      .iter_mut()
      .flat_map(|l| [l.horizontal.as_mut(), l.vertical.as_mut()])
      .flatten()
    {
      set.spacing = (set.spacing * 1000.0).round() / 1000.0;
    }
    bg
  };
  for (page, (title, want)) in pages.iter().zip(expected) {
    assert_eq!(
      (page.title.as_str(), page.background.clone().map(round)),
      (title, want.map(round)),
      "page {title}"
    );
  }
}

/// Printout images (`DisplayedPageNumber` set) carry OneNote's 1.44 pt border per axis; regular images stay exact.
#[test]
fn image_sizes_match_onenote_oracle() {
  let near = |s: oxnote_core::Size, w: f32, h: f32| {
    assert!(
      (s.width - w).abs() < 0.01 && (s.height - h).abs() < 0.01,
      "got {s:?}, expected ({w}, {h})"
    );
  };

  let imp = import("onenote-rs/New Section Group");
  let page3 = imp.notebook.pages().find(|p| p.title == "Test Page 3").unwrap();
  let img = page3
    .blocks
    .iter()
    .find_map(|b| match &b.content {
      BlockContent::Image(i) => Some(i),
      _ => None,
    })
    .unwrap();
  near(img.size.unwrap(), 447.69, 632.94);

  let imp = import("joplin-converter/Printout.one");
  let page = imp.notebook.pages().next().unwrap();
  let pdf_page = page
    .blocks
    .iter()
    .find_map(|b| match &b.content {
      BlockContent::PdfPage(p) => Some(p),
      _ => None,
    })
    .unwrap();
  near(pdf_page.size.unwrap(), 613.44, 793.44);

  let imp = import("onenote-rs/New Section 1.one");
  let mut inline_sizes = Vec::new();
  for page in imp.notebook.pages() {
    for block in &page.blocks {
      if let BlockContent::Text(t) = &block.content {
        t.walk(&mut |item| {
          if let TextItem::Image(i) = item {
            inline_sizes.push(i.size.unwrap());
          }
        });
      }
    }
  }
  assert_eq!(inline_sizes.len(), 1);
  near(inline_sizes[0], 450.0, 253.5);
}
