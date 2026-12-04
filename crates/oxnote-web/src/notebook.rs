//! Opening what the browser hands over (every file of a picked folder, or single files) and the page tree. No
//! browser APIs here, so it is tested natively.

use oxnote_core::{AssetSource, Notebook, PageId, SectionEntry};
use oxnote_import_one::MemoryFiles;
use oxnote_store::{MemoryStorage, Store};
use serde::Serialize;

pub struct Opened {
  pub notebook: Notebook,
  pub assets: Box<dyn AssetSource>,
  pub warnings: Vec<String>,
}

/// An oxnote notebook folder if an `oxnote.json` is among the files (its folder is the notebook's root), else OneNote
/// files for the importer. Paths use `/`, as browsers report them (`webkitRelativePath`).
pub fn open_files(files: Vec<(String, Vec<u8>)>) -> Result<Opened, String> {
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
    // a viewer never writes, so it needs no device id
    let store = Store::open(storage, uuid::Uuid::nil()).map_err(|e| e.to_string())?;
    return Ok(Opened {
      notebook: store.notebook(),
      warnings: store.warnings().iter().map(ToString::to_string).collect(),
      assets: Box::new(store),
    });
  }
  let mut set = MemoryFiles::new();
  for (path, bytes) in files {
    set.insert(&path, bytes).map_err(|e| e.to_string())?;
  }
  let import = oxnote_import_one::import_files(&set).map_err(|e| e.to_string())?;
  Ok(Opened {
    notebook: import.notebook,
    warnings: import.warnings.iter().map(ToString::to_string).collect(),
    assets: Box::new(import.assets),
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

  #[test]
  fn onenote_folder_opens_through_the_importer() {
    let files = folder(&testdata("onenote-rs/New Section Group"), "New Section Group/");
    let opened = open_files(files).unwrap();
    let native = oxnote_import_one::import_path(&testdata("onenote-rs/New Section Group")).unwrap();
    assert_eq!(opened.notebook, native.notebook);
    let (rows, pages) = tree(&opened.notebook);
    assert_eq!(pages.len(), opened.notebook.pages().count());
    assert!(rows.iter().any(|r| r.page.is_none()), "sections are rows too");
    let json = serde_json::to_string(&rows).unwrap();
    assert!(json.contains("\"page\":0"));
  }

  #[test]
  fn notebook_folder_opens_as_a_store_wherever_it_sits() {
    let import = oxnote_import_one::import_path(&testdata("onenote-rs/New Section 1.one")).unwrap();
    let mut storage = MemoryStorage::new();
    let mut store = Store::create(storage, import.notebook.id, uuid::Uuid::new_v4()).unwrap();
    for asset in import.notebook.assets.values() {
      let bytes = oxnote_core::AssetStore::get(&import.assets, &asset.hash)
        .unwrap()
        .to_vec();
      store.put_asset(&bytes).unwrap();
    }
    store.apply(oxnote_store::into_ops(import.notebook.clone()), 1).unwrap();
    storage = store.into_storage();
    let files: Vec<_> = storage
      .files()
      .iter()
      .map(|(p, b)| (format!("picked/Notes.oxnote/{p}"), b.clone()))
      .collect();
    let opened = open_files(files).unwrap();
    assert_eq!(opened.notebook, import.notebook);
    let hash = &import.notebook.assets.values().next().unwrap().hash;
    assert!(opened.assets.asset_bytes(hash).is_some());
  }

  #[test]
  fn nothing_readable_is_an_error() {
    assert!(open_files(Vec::new()).is_err());
    assert!(open_files(vec![("notes.txt".into(), b"hi".to_vec())]).is_err());
  }
}
