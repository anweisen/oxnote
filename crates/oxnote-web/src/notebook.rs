//! Opening what the browser hands over (every file of a picked folder, or single files) and the page tree. No
//! browser APIs here, so it is tested natively.

use std::collections::HashMap;

use oxnote_core::{AssetSource, Notebook, PageId, SectionEntry};
use oxnote_editor::Editor;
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

  /// After the changed files were written back: they count as unchanged from now on.
  pub fn mark_saved(&mut self) {
    if let Some(store) = self.editor.store() {
      self.baseline = store
        .storage()
        .files()
        .iter()
        .map(|(p, b)| (p.clone(), b.len()))
        .collect();
    }
  }

  /// Bytes of a file named by [`Opened::changed_files`].
  pub fn file(&self, path: &str) -> Option<Vec<u8>> {
    let rel = path.strip_prefix(&self.root)?;
    self.editor.store()?.storage().read(rel).ok().flatten()
  }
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
    opened.mark_saved();
    assert!(opened.changed_files().is_empty(), "saved files are not listed again");
  }

  #[test]
  fn nothing_readable_is_an_error() {
    assert!(open_files(Vec::new(), DEVICE).is_err());
    assert!(open_files(vec![("notes.txt".into(), b"hi".to_vec())], DEVICE).is_err());
  }
}
