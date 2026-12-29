//! A notebook folder whose calls can fail, and editors on it.
#![allow(dead_code)]

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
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
  /// So many bytes.
  Bytes(usize),
}

/// What a sync client writes into as well.
#[derive(Clone, Default)]
pub struct Files(RefCell<MemoryStorage>);

impl Files {
  pub fn put(&self, path: &str, data: Vec<u8>) {
    self.0.borrow_mut().put(path, data);
  }
  pub fn delete(&self, path: &str) -> Option<Vec<u8>> {
    self.0.borrow_mut().delete(path)
  }
  pub fn files(&mut self) -> &BTreeMap<String, Vec<u8>> {
    self.0.get_mut().files()
  }
  pub fn get_mut(&mut self) -> &mut MemoryStorage {
    self.0.get_mut()
  }
  pub fn copy(&self) -> MemoryStorage {
    self.0.borrow().clone()
  }
}

impl From<MemoryStorage> for Files {
  fn from(files: MemoryStorage) -> Self {
    Self(RefCell::new(files))
  }
}

/// What a sync client brings: the new content of a file made from the one there, `None` for nothing.
pub type Delivery = std::rc::Rc<dyn Fn(Option<&Vec<u8>>) -> Option<Vec<u8>>>;

/// A notebook folder whose calls can fail.
#[derive(Clone, Default)]
pub struct Folder {
  pub files: Files,
  /// Appends fail.
  pub full: Option<Lands>,
  /// Nothing whose path starts with this can be read.
  pub away: Option<String>,
  /// The n-th call from now fails.
  pub fail_in: Cell<usize>,
  pub lands: Option<Lands>,
  /// What comes before the call after so many more, and into which file.
  pub mail: RefCell<Vec<(usize, String, Delivery)>>,
}

impl Folder {
  pub fn new(files: MemoryStorage) -> Self {
    Self {
      files: files.into(),
      ..Self::default()
    }
  }

  /// The files, after a sync client had its turn.
  fn now(&self) -> std::cell::RefMut<'_, MemoryStorage> {
    let mut files = self.files.0.borrow_mut();
    self.mail.borrow_mut().retain_mut(|(calls, path, delivery)| {
      let due = *calls == 0;
      *calls = calls.saturating_sub(1);
      if due && let Some(data) = delivery(files.files().get(path)) {
        files.put(path, data);
      }
      !due
    });
    files
  }

  /// All that is under way arrives now.
  pub fn receive(&self) {
    self.mail.borrow_mut().iter_mut().for_each(|m| m.0 = 0);
    drop(self.now());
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
    self.now().list(dir)
  }
  fn read_from(&self, path: &str, offset: u64) -> io::Result<Option<Vec<u8>>> {
    self.call(path)?;
    self.now().read_from(path, offset)
  }
  fn len(&self, path: &str) -> io::Result<Option<u64>> {
    self.call(path)?;
    self.now().len(path)
  }
  fn stat(&self, path: &str) -> io::Result<Option<FileStat>> {
    self.call(path)?;
    self.now().stat(path)
  }
  fn append(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    let lands = match self.due() {
      true => Some(self.lands.unwrap_or(Lands::Nothing)),
      false => self.full,
    };
    let part = match lands {
      Some(Lands::Nothing) => 0,
      Some(Lands::Half) => data.len() / 2,
      Some(Lands::Bytes(n)) => n.min(data.len()),
      Some(Lands::All) | None => data.len(),
    };
    self.now().append(path, &data[..part])?;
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
    self.now().create_new(path, data)
  }
  fn replace(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    assert!(!path.ends_with(".jsonl"), "{path} replaced");
    self.call(path)?;
    self.now().replace(path, data)
  }
  fn rename(&mut self, from: &str, to: &str) -> io::Result<()> {
    assert!(
      !from.ends_with(".jsonl") && !to.ends_with(".jsonl"),
      "{from} moved to {to}"
    );
    self.call(from)?;
    self.now().rename(from, to)
  }
  fn remove(&mut self, path: &str) -> io::Result<()> {
    assert!(!path.ends_with(".jsonl"), "{path} removed");
    self.call(path)?;
    self.now().remove(path)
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
  ed.store().unwrap().storage().files.copy()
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
  store.into_storage().files.copy()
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
