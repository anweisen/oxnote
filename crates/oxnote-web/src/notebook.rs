//! Opening what the browser hands over (every file of a picked folder, or single files) and the page tree. No
//! browser APIs here, so it is tested natively.

use std::collections::HashMap;

use oxnote_core::{AssetSource, BlockId, Notebook, PageId, Point, SectionEntry};
use oxnote_editor::{Editor, PdfInsert, PdfInserted};
use oxnote_import_one::MemoryFiles;
use oxnote_store::{MemoryStorage, Storage, Store};
use serde::Serialize;

pub struct Opened {
  /// Writable for a notebook folder (as `device`), read-only for OneNote files.
  pub editor: Editor<MemoryStorage>,
  /// The importer's assets for OneNote files; a notebook folder's come from its store.
  imported: Option<Box<dyn AssetSource>>,
  pub warnings: Vec<String>,
  /// Folder prefix of the notebook in the picked paths, and each file's size when it was opened.
  root: String,
  baseline: HashMap<String, usize>,
}

impl Opened {
  pub fn assets(&self) -> &dyn AssetSource {
    match &self.imported {
      Some(a) => a.as_ref(),
      None => self.editor.store().expect("a notebook folder has a store"),
    }
  }

  /// A notebook with what preparing a page reads besides the page: assets and PDF documents.
  pub fn page_context(&self) -> Notebook {
    let state = self.editor.state();
    let mut nb = Notebook::new(state.name.clone());
    nb.assets = state.assets.clone();
    nb.documents = state.documents.clone();
    nb
  }

  /// Files written since the notebook was opened (this device's log, new assets), as paths in the picked folder.
  pub fn changed_files(&self) -> Vec<String> {
    let Some(store) = self.editor.store() else {
      return Vec::new();
    };
    let mut out: Vec<String> = store
      .storage()
      .files()
      .iter()
      .filter(|(p, b)| self.baseline.get(*p) != Some(&b.len()))
      .map(|(p, _)| format!("{}{p}", self.root))
      .collect();
    out.sort();
    out
  }

  /// The first `len` bytes of `path` (as [`Opened::changed_files`] names it) were written back. Only what was written
  /// counts as saved: edits made while the page was writing keep the file changed.
  pub fn mark_saved(&mut self, path: &str, len: usize) {
    if let Some(rel) = path.strip_prefix(&self.root) {
      self.baseline.insert(rel.to_string(), len);
    }
  }

  /// Bytes of a file named by [`Opened::changed_files`].
  pub fn file(&self, path: &str) -> Option<Vec<u8>> {
    let rel = path.strip_prefix(&self.root)?;
    self.editor.store()?.storage().read(rel).ok().flatten()
  }

  /// Inserts a dropped or picked file on the open page: a PDF (by its `%PDF` header) as stacked pages, anything else
  /// as an image if it decodes as one, at most `max_width` points wide. `at` is the top left in page points.
  pub fn insert_file(&mut self, name: &str, bytes: &[u8], at: Point, max_width: f32) -> Result<Inserted, String> {
    if bytes.starts_with(b"%PDF") {
      let options = PdfInsert {
        file_name: Some(name.to_string()),
        ..Default::default()
      };
      return self
        .editor
        .insert_pdf(bytes, at, options)
        .map(Inserted::Pdf)
        .map_err(|e| e.to_string());
    }
    let pixels = oxnote_canvas::image_size(bytes).ok_or_else(|| format!("{name}: not an image or PDF"))?;
    // decoding more could fail to allocate, which aborts the module with every unsaved edit
    if u64::from(pixels.0) * u64::from(pixels.1) > oxnote_canvas::MAX_IMAGE_PIXELS {
      return Err(format!(
        "{name}: image too large ({} x {} pixels, at most {} megapixels)",
        pixels.0,
        pixels.1,
        oxnote_canvas::MAX_IMAGE_PIXELS >> 20
      ));
    }
    self
      .editor
      .insert_image(bytes, pixels, at, max_width, Some(name))
      .map(Inserted::Image)
      .map_err(|e| e.to_string())
  }
}

/// What [`Opened::insert_file`] placed.
#[derive(Debug)]
pub enum Inserted {
  Pdf(PdfInserted),
  Image(BlockId),
}

/// An oxnote notebook folder if an `oxnote.json` is among the files (its folder is the notebook's root), else OneNote
/// files for the importer. Paths use `/`, as browsers report them (`webkitRelativePath`). Edits to a notebook folder
/// are written as `device`.
pub fn open_files(files: Vec<(String, Vec<u8>)>, device: uuid::Uuid) -> Result<Opened, String> {
  if files.is_empty() {
    return Err("no files".into());
  }
  let root = files
    .iter()
    .filter_map(|(p, _)| p.strip_suffix("oxnote.json"))
    .filter(|prefix| prefix.is_empty() || prefix.ends_with('/'))
    .min_by_key(|prefix| prefix.len())
    .map(str::to_owned);
  if let Some(root) = root {
    let mut storage = MemoryStorage::new();
    for (path, bytes) in files {
      if let Some(rel) = path.strip_prefix(&root) {
        storage.put(rel, bytes);
      }
    }
    let baseline = storage.files().iter().map(|(p, b)| (p.clone(), b.len())).collect();
    let store = Store::open(storage, device).map_err(|e| e.to_string())?;
    return Ok(Opened {
      warnings: store.warnings().iter().map(ToString::to_string).collect(),
      editor: Editor::new(store),
      imported: None,
      root,
      baseline,
    });
  }
  let mut set = MemoryFiles::new();
  for (path, bytes) in files {
    set.insert(&path, bytes).map_err(|e| e.to_string())?;
  }
  let import = oxnote_import_one::import_files(&set).map_err(|e| e.to_string())?;
  Ok(Opened {
    editor: Editor::without_store(&import.notebook),
    warnings: import.warnings.iter().map(ToString::to_string).collect(),
    imported: Some(Box::new(import.assets)),
    root: String::new(),
    baseline: HashMap::new(),
  })
}

/// One line of the tree the page shows: a group, a section or a page (`page` = index into the page list).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Row {
  pub depth: usize,
  pub label: String,
  pub page: Option<usize>,
}

/// The tree rows and the pages in the same order.
pub fn tree(notebook: &Notebook) -> (Vec<Row>, Vec<PageId>) {
  let mut rows = Vec::new();
  let mut pages = Vec::new();
  walk(&notebook.entries, 0, &mut rows, &mut pages);
  (rows, pages)
}

fn walk(entries: &[SectionEntry], depth: usize, rows: &mut Vec<Row>, pages: &mut Vec<PageId>) {
  for entry in entries {
    match entry {
      SectionEntry::Group(g) => {
        rows.push(Row {
          depth,
          label: g.name.clone(),
          page: None,
        });
        walk(&g.entries, depth + 1, rows, pages);
      }
      SectionEntry::Section(s) => {
        rows.push(Row {
          depth,
          label: s.name.clone(),
          page: None,
        });
        for p in &s.pages {
          rows.push(Row {
            depth: depth + 1 + p.level as usize,
            label: if p.title.is_empty() {
              "Untitled".into()
            } else {
              p.title.clone()
            },
            page: Some(pages.len()),
          });
          pages.push(p.id);
        }
      }
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use oxnote_core::{BlockContent, Size};
  use std::path::Path;

  fn folder(dir: &Path, prefix: &str) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
      for e in std::fs::read_dir(&d).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
          stack.push(p);
        } else {
          let rel = p.strip_prefix(dir).unwrap().to_string_lossy().replace('\\', "/");
          out.push((format!("{prefix}{rel}"), std::fs::read(&p).unwrap()));
        }
      }
    }
    out
  }

  fn testdata(rel: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata").join(rel)
  }

  const DEVICE: uuid::Uuid = uuid::Uuid::from_u128(7);

  #[test]
  fn onenote_folder_opens_through_the_importer() {
    let files = folder(&testdata("onenote-rs/New Section Group"), "New Section Group/");
    let opened = open_files(files, DEVICE).unwrap();
    let native = oxnote_import_one::import_path(&testdata("onenote-rs/New Section Group")).unwrap();
    let nb = opened.editor.notebook();
    assert_eq!(nb.pages().count(), native.notebook.pages().count());
    assert!(opened.editor.is_read_only(), "OneNote files are not written");
    let (rows, pages) = tree(&nb);
    assert_eq!(pages.len(), nb.pages().count());
    assert!(rows.iter().any(|r| r.page.is_none()), "sections are rows too");
    let json = serde_json::to_string(&rows).unwrap();
    assert!(json.contains("\"page\":0"));
    assert!(opened.changed_files().is_empty());
  }

  fn notebook_folder(prefix: &str) -> (Vec<(String, Vec<u8>)>, Notebook) {
    let import = oxnote_import_one::import_path(&testdata("onenote-rs/New Section 1.one")).unwrap();
    let mut store = Store::create(MemoryStorage::new(), import.notebook.id, uuid::Uuid::new_v4()).unwrap();
    for asset in import.notebook.assets.values() {
      let bytes = oxnote_core::AssetStore::get(&import.assets, &asset.hash)
        .unwrap()
        .to_vec();
      store.put_asset(&bytes).unwrap();
    }
    store.apply(oxnote_store::into_ops(import.notebook.clone()), 1).unwrap();
    let files = store
      .into_storage()
      .files()
      .iter()
      .map(|(p, b)| (format!("{prefix}{p}"), b.clone()))
      .collect();
    (files, import.notebook)
  }

  #[test]
  fn notebook_folder_opens_as_a_store_wherever_it_sits() {
    let (files, original) = notebook_folder("picked/Notes.oxnote/");
    let opened = open_files(files, DEVICE).unwrap();
    assert_eq!(opened.editor.notebook(), original);
    let hash = &original.assets.values().next().unwrap().hash;
    assert!(opened.assets().asset_bytes(hash).is_some());
    assert!(opened.changed_files().is_empty());
  }

  #[test]
  fn edits_show_up_as_changed_files_to_save() {
    let (files, original) = notebook_folder("Notes.oxnote/");
    let mut opened = open_files(files, DEVICE).unwrap();
    let page = original.pages().next().unwrap().id;
    let ed = &mut opened.editor;
    ed.open_page(page).unwrap();
    ed.set_tool(oxnote_editor::Tool::Pen).unwrap();
    ed.pointer_down(
      oxnote_editor::PointerKind::Mouse,
      oxnote_editor::Sample::new(10.0, 10.0, 0),
    )
    .unwrap();
    ed.pointer_move(&[oxnote_editor::Sample::new(40.0, 30.0, 16)]).unwrap();
    ed.pointer_up().unwrap();
    let changed = opened.changed_files();
    assert_eq!(changed.len(), 1, "{changed:?}");
    assert!(
      changed[0].starts_with(&format!("Notes.oxnote/log/{DEVICE}/")),
      "{changed:?}"
    );
    let log = String::from_utf8(opened.file(&changed[0]).unwrap()).unwrap();
    assert!(log.contains("add_strokes"));
    assert!(opened.file("elsewhere/log").is_none());
    opened.mark_saved(&changed[0], log.len());
    assert!(opened.changed_files().is_empty(), "saved files are not listed again");
  }

  fn stroke(ed: &mut Editor<MemoryStorage>, y: f32) {
    use oxnote_editor::{PointerKind, Sample, Tool};
    ed.set_tool(Tool::Pen).unwrap();
    ed.pointer_down(PointerKind::Mouse, Sample::new(10.0, y, 0)).unwrap();
    ed.pointer_move(&[Sample::new(40.0, y + 20.0, 16)]).unwrap();
    ed.pointer_up().unwrap();
  }

  #[test]
  fn edits_while_saving_stay_unsaved() {
    let mut opened = opened_notebook();
    stroke(&mut opened.editor, 10.0);
    let changed = opened.changed_files();
    let written = opened.file(&changed[0]).unwrap();
    // the page writes those bytes; meanwhile another stroke lands in the log
    stroke(&mut opened.editor, 60.0);
    opened.mark_saved(&changed[0], written.len());
    assert_eq!(opened.changed_files(), changed, "the second stroke still needs saving");
    let now = opened.file(&changed[0]).unwrap();
    assert!(now.len() > written.len());
    opened.mark_saved(&changed[0], now.len());
    assert!(opened.changed_files().is_empty());
    opened.mark_saved("elsewhere/log", 3);
    assert!(
      opened.changed_files().is_empty(),
      "paths outside the notebook are ignored"
    );
  }

  fn png(w: u32, h: u32) -> Vec<u8> {
    let mut out = Vec::new();
    image::RgbaImage::from_pixel(w, h, image::Rgba([0, 0, 0, 255]))
      .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
      .unwrap();
    out
  }

  fn opened_notebook() -> Opened {
    let (files, original) = notebook_folder("Notes.oxnote/");
    let mut opened = open_files(files, DEVICE).unwrap();
    opened.editor.open_page(original.pages().next().unwrap().id).unwrap();
    opened
  }

  #[test]
  fn inserting_an_image_writes_an_asset_and_a_block() {
    let mut opened = opened_notebook();
    let inserted = opened
      .insert_file("dot.png", &png(200, 100), Point::new(10.0, 20.0), 50.0)
      .unwrap();
    let Inserted::Image(id) = inserted else {
      panic!("{inserted:?}")
    };
    let block = opened.editor.block(id).unwrap();
    assert_eq!(block.position, Point::new(10.0, 20.0));
    let BlockContent::Image(img) = &block.content else {
      panic!("{:?}", block.content)
    };
    assert_eq!(img.size, Some(Size::new(50.0, 25.0)));
    assert!(opened.editor.page().unwrap().blocks.iter().any(|b| b.id == id));
    let changed = opened.changed_files();
    assert_eq!(changed.len(), 2, "{changed:?}");
    let asset = changed
      .iter()
      .find_map(|p| p.strip_prefix("Notes.oxnote/assets/"))
      .expect("an asset");
    let (dir, name) = asset.split_once('/').unwrap();
    let hex = |s: &str, n: usize| s.len() == n && s.bytes().all(|b| b.is_ascii_hexdigit());
    assert!(hex(dir, 2) && hex(name, 64), "{asset}");
    assert!(
      changed
        .iter()
        .any(|p| p.starts_with(&format!("Notes.oxnote/log/{DEVICE}/")))
    );
  }

  #[test]
  fn inserting_a_pdf_stacks_its_pages() {
    let mut opened = opened_notebook();
    let bytes = std::fs::read(testdata("pdf/lecture-v1.pdf")).unwrap();
    let pages = oxnote_pdf::open(bytes.clone()).unwrap().page_count();
    let inserted = opened
      .insert_file("lecture.pdf", &bytes, Point::new(0.0, 0.0), 400.0)
      .unwrap();
    let Inserted::Pdf(pdf) = inserted else {
      panic!("{inserted:?}")
    };
    assert_eq!(pdf.blocks.len(), pages as usize);
    assert!(pages > 1);
  }

  #[test]
  fn inserting_text_is_refused() {
    let mut opened = opened_notebook();
    let err = opened
      .insert_file("notes.txt", b"hello", Point::new(0.0, 0.0), 400.0)
      .unwrap_err();
    assert_eq!(err, "notes.txt: not an image or PDF");
    assert!(opened.changed_files().is_empty());
  }

  /// A BMP header only (no pixel data) of `w` x `h` pixels.
  fn bmp_header(w: i32, h: i32) -> Vec<u8> {
    let mut out = b"BM".to_vec();
    for v in [0u32, 0, 54, 40] {
      out.extend(v.to_le_bytes());
    }
    out.extend(w.to_le_bytes());
    out.extend(h.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(24u16.to_le_bytes());
    out.extend([0u8; 24]);
    out
  }

  #[test]
  fn inserting_a_huge_image_is_refused_before_decoding() {
    assert_eq!(oxnote_canvas::image_size(&bmp_header(9000, 8000)), Some((9000, 8000)));
    let mut opened = opened_notebook();
    let err = opened
      .insert_file("huge.bmp", &bmp_header(9000, 8000), Point::new(0.0, 0.0), 400.0)
      .unwrap_err();
    assert_eq!(
      err,
      "huge.bmp: image too large (9000 x 8000 pixels, at most 64 megapixels)"
    );
    assert!(opened.changed_files().is_empty());
  }

  #[test]
  fn inserting_into_onenote_import_is_read_only() {
    let files = folder(&testdata("onenote-rs/New Section Group"), "New Section Group/");
    let mut opened = open_files(files, DEVICE).unwrap();
    let page = opened.editor.notebook().pages().next().unwrap().id;
    opened.editor.open_page(page).unwrap();
    let err = opened
      .insert_file("dot.png", &png(4, 4), Point::new(0.0, 0.0), 400.0)
      .unwrap_err();
    assert_eq!(err, oxnote_editor::EditorError::ReadOnly.to_string());
  }

  #[test]
  fn nothing_readable_is_an_error() {
    assert!(open_files(Vec::new(), DEVICE).is_err());
    assert!(open_files(vec![("notes.txt".into(), b"hi".to_vec())], DEVICE).is_err());
  }
}
