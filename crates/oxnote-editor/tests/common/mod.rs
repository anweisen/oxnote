//! A notebook folder whose calls can fail, and editors on it.
#![allow(dead_code)]

use std::cell::Cell;
use std::io;

use oxnote_core::{BlockContent, Notebook, NotebookId, PageId, Point, SectionId};
use oxnote_editor::{Editor, Tool};
use oxnote_store::{FileStat, Installation, MemoryInstallation, MemoryStorage, Op, Storage, Store};
use uuid::Uuid;

pub const NOTEBOOK: NotebookId = NotebookId(Uuid::from_u128(0xb00c));
pub const SECTION: SectionId = SectionId(Uuid::from_u128(6));
pub const PAGE: PageId = PageId(Uuid::from_u128(5));
pub const BOX: Point = Point { x: 30.0, y: 30.0 };
pub const ELSEWHERE: Point = Point { x: 300.0, y: 300.0 };

pub fn device(n: u128) -> Uuid {
  Uuid::from_u128(n)
}

/// What a failing append leaves in the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lands {
  Nothing,
  Half,
  All,
}

/// A notebook folder whose calls can fail.
#[derive(Clone, Default)]
pub struct Folder {
  pub files: MemoryStorage,
  /// Appends fail.
  pub full: Option<Lands>,
  /// Nothing whose path starts with this can be read.
  pub away: Option<String>,
  /// The n-th call from now fails.
  pub fail_in: Cell<usize>,
  pub lands: Option<Lands>,
}

impl Folder {
  pub fn new(files: MemoryStorage) -> Self {
    Self {
      files,
      ..Self::default()
    }
  }

  fn due(&self) -> bool {
    let left = self.fail_in.get();
    self.fail_in.set(left.saturating_sub(1));
    left == 1
  }

  fn call(&self, path: &str) -> io::Result<()> {
    let away = self.away.as_ref().is_some_and(|a| path.starts_with(a.as_str()));
    match self.due() || away {
      true => Err(io::Error::other("not available")),
      false => Ok(()),
    }
  }
}

impl Storage for Folder {
  fn list(&self, dir: &str) -> io::Result<Vec<String>> {
    self.call(dir)?;
    self.files.list(dir)
  }
  fn read_from(&self, path: &str, offset: u64) -> io::Result<Option<Vec<u8>>> {
    self.call(path)?;
    self.files.read_from(path, offset)
  }
  fn len(&self, path: &str) -> io::Result<Option<u64>> {
    self.call(path)?;
    self.files.len(path)
  }
  fn stat(&self, path: &str) -> io::Result<Option<FileStat>> {
    self.call(path)?;
    self.files.stat(path)
  }
  fn append(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    let lands = match self.due() {
      true => Some(self.lands.unwrap_or(Lands::Nothing)),
      false => self.full,
    };
    let part = match lands {
      Some(Lands::Nothing) => 0,
      Some(Lands::Half) => data.len() / 2,
      Some(Lands::All) | None => data.len(),
    };
    self.files.append(path, &data[..part])?;
    match lands {
      Some(_) => Err(io::Error::other("disk full")),
      None => Ok(()),
    }
  }
  fn sync(&self, path: &str) -> io::Result<()> {
    self.call(path)
  }
  fn create_new(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    self.call(path)?;
    self.files.create_new(path, data)
  }
  fn replace(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    self.call(path)?;
    self.files.replace(path, data)
  }
  fn rename(&mut self, from: &str, to: &str) -> io::Result<()> {
    self.call(from)?;
    self.files.rename(from, to)
  }
  fn remove(&mut self, path: &str) -> io::Result<()> {
    self.call(path)?;
    self.files.remove(path)
  }
}

pub type Ed = Editor<Folder>;

pub fn copy_of(profile: &MemoryInstallation) -> MemoryInstallation {
  let copy = MemoryInstallation::default();
  copy.load_json(&profile.to_json());
  copy
}

pub fn open(files: MemoryStorage, installation: impl Installation + 'static) -> Ed {
  let mut ed = Editor::new(Store::open_as(Folder::new(files), None, installation).unwrap());
  ed.open_page(PAGE).unwrap();
  ed.set_tool(Tool::Text).unwrap();
  ed.tick(1_000).unwrap();
  ed
}

pub fn folder(ed: &mut Ed) -> &mut Folder {
  ed.store_mut().unwrap().storage_mut()
}

pub fn files(ed: &Ed) -> MemoryStorage {
  ed.store().unwrap().storage().files.clone()
}

/// A notebook with one page and the text box "shared" at [`BOX`], closed again.
pub fn written(installation: impl Installation + 'static) -> MemoryStorage {
  let mut store = Store::create_as(Folder::default(), NOTEBOOK, installation).unwrap();
  let section = Op::CreateSection {
    id: SECTION,
    parent: None,
    pos: "a0".into(),
    name: "S".into(),
    color: None,
  };
  let page = Op::CreatePage {
    id: PAGE,
    section: SECTION,
    pos: "a0".into(),
    title: "P".into(),
    level: 0,
    created_ms: None,
    modified_ms: None,
    author: None,
    background: None,
  };
  store.apply(vec![section, page], 0).unwrap();
  let mut ed = Editor::new(store);
  ed.open_page(PAGE).unwrap();
  ed.set_tool(Tool::Text).unwrap();
  ed.tick(1_000).unwrap();
  ed.text_click(BOX).unwrap();
  ed.text_insert("shared").unwrap();
  let mut store = ed.into_store().unwrap().unwrap();
  store.end_session();
  store.into_storage().files
}

pub fn texts(notebook: &Notebook) -> Vec<String> {
  let blocks = notebook.pages().flat_map(|p| &p.blocks);
  let mut out: Vec<String> = blocks
    .filter_map(|b| match &b.content {
      BlockContent::Text(t) => Some(t.plain_text()),
      _ => None,
    })
    .collect();
  out.sort();
  out
}
