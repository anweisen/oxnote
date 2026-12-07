//! An in-memory set of notebook files, for targets without a file system (the web) and for fuzzing.

use std::collections::BTreeMap;
use std::io::{Error, ErrorKind, Read};
use std::path::{Component, Path, PathBuf};

use onenote_parser::FileSystem;
use typed_path::{TypedPath, TypedPathBuf};

use crate::ImportError;

/// Files by relative path, directories implied by the paths (`Notebook/Group/Section.one`). Read-only once built.
///
/// Paths use `/` or `\` as separators. Absolute paths, drive prefixes and `..` are rejected on insert, so nothing
/// read from a `.onetoc2` can name a file outside the set; there is no host file system behind it, so reserved
/// Windows device names are plain names here.
#[derive(Clone, Debug, Default)]
pub struct MemoryFiles {
  files: BTreeMap<String, Vec<u8>>,
}

impl MemoryFiles {
  pub fn new() -> Self {
    Self::default()
  }

  /// Adds a file. Fails on an absolute, empty or traversing path, and on a path that would make a file and a
  /// directory share a name.
  pub fn insert(&mut self, path: &str, data: Vec<u8>) -> Result<(), ImportError> {
    let invalid = |reason: &'static str| ImportError::InvalidPath {
      path: path.to_string(),
      reason,
    };
    if path.starts_with(['/', '\\']) {
      return Err(invalid("absolute path"));
    }
    let mut parts = Vec::new();
    for part in path.split(['/', '\\']) {
      match part {
        "" | "." => {}
        ".." => return Err(invalid("parent directory component")),
        p if p.contains(':') => return Err(invalid("drive prefix or stream name")),
        p => parts.push(p),
      }
    }
    if parts.is_empty() {
      return Err(invalid("empty path"));
    }
    let key = parts.join("/");
    let clash = (1..parts.len()).any(|n| parts.get(..n).is_some_and(|p| self.files.contains_key(&p.join("/"))))
      || self.is_dir_key(&key);
    if clash {
      return Err(invalid("a file and a directory share this name"));
    }
    self.files.insert(key, data);
    Ok(())
  }

  pub fn len(&self) -> usize {
    self.files.len()
  }

  pub fn is_empty(&self) -> bool {
    self.files.is_empty()
  }

  fn is_dir_key(&self, key: &str) -> bool {
    if key.is_empty() {
      return true;
    }
    let prefix = format!("{key}/");
    self
      .files
      .range(prefix.clone()..)
      .next()
      .is_some_and(|(k, _)| k.starts_with(&prefix))
  }

  /// Names directly inside the directory `key` (files and directories), sorted, without duplicates.
  fn children(&self, key: &str) -> Vec<String> {
    let prefix = if key.is_empty() {
      String::new()
    } else {
      format!("{key}/")
    };
    let mut out: Vec<String> = Vec::new();
    for k in self.files.range(prefix.clone()..).map(|(k, _)| k) {
      let Some(rest) = k.strip_prefix(&prefix) else { break };
      let child = format!("{prefix}{}", rest.split('/').next().unwrap_or(rest));
      if out.last() != Some(&child) {
        out.push(child);
      }
    }
    out
  }

  pub(crate) fn is_dir(&self, path: &Path) -> bool {
    path_key(path).is_some_and(|k| self.is_dir_key(&k))
  }

  pub(crate) fn is_file(&self, path: &Path) -> bool {
    path_key(path).is_some_and(|k| self.files.contains_key(&k))
  }

  pub(crate) fn read_dir(&self, dir: &Path) -> Vec<PathBuf> {
    path_key(dir)
      .map(|k| self.children(&k).into_iter().map(PathBuf::from).collect())
      .unwrap_or_default()
  }
}

/// Key of a path the importer built from this set's own entries.
pub(crate) fn path_key(path: &Path) -> Option<String> {
  let mut parts = Vec::new();
  for c in path.components() {
    match c {
      Component::Normal(name) => parts.push(name.to_str()?),
      Component::CurDir => {}
      _ => return None,
    }
  }
  Some(parts.join("/"))
}

/// Key of a path handed in by `onenote_parser`; entries from a `.onetoc2` are already sanitized by the parser, but
/// this is checked again since they are attacker-controlled.
fn typed_key(path: TypedPath) -> Option<String> {
  let bytes = path.as_bytes();
  if bytes.starts_with(b"/") || bytes.starts_with(b"\\") {
    return None;
  }
  let mut parts = Vec::new();
  for part in std::str::from_utf8(bytes).ok()?.split(['/', '\\']) {
    match part {
      "" | "." => {}
      ".." => return None,
      p if p.contains(':') => return None,
      p => parts.push(p),
    }
  }
  Some(parts.join("/"))
}

pub(crate) fn typed(key: &str) -> TypedPathBuf {
  TypedPathBuf::from_unix(key)
}

fn not_found(path: TypedPath) -> Error {
  Error::new(
    ErrorKind::NotFound,
    format!("not in the file set: {}", path.to_string_lossy()),
  )
}

fn read_only() -> Error {
  Error::new(ErrorKind::Unsupported, "the in-memory file set is read-only")
}

impl FileSystem for &MemoryFiles {
  fn is_directory(&self, path: TypedPath) -> Result<bool, Error> {
    Ok(typed_key(path).is_some_and(|k| self.is_dir_key(&k)))
  }

  fn read_dir(&self, path: TypedPath) -> Result<Vec<TypedPathBuf>, Error> {
    match typed_key(path) {
      Some(k) if self.is_dir_key(&k) => Ok(self.children(&k).iter().map(|c| typed(c)).collect()),
      _ => Err(not_found(path)),
    }
  }

  fn read_file(&self, path: TypedPath) -> Result<Vec<u8>, Error> {
    typed_key(path)
      .and_then(|k| self.files.get(&k))
      .cloned()
      .ok_or_else(|| not_found(path))
  }

  fn write_file(&self, _path: TypedPath, _data: &[u8]) -> Result<(), Error> {
    Err(read_only())
  }

  fn stream_to_file(&self, _path: TypedPath, _reader: &mut dyn Read) -> Result<(), Error> {
    Err(read_only())
  }

  fn make_dir(&self, _path: TypedPath) -> Result<(), Error> {
    Err(read_only())
  }

  // no links and no `..` in the set: the lexical form is canonical
  fn canonicalize(&self, path: TypedPath) -> Result<TypedPathBuf, Error> {
    typed_key(path).map(|k| typed(&k)).ok_or_else(|| not_found(path))
  }

  fn exists(&self, path: TypedPath) -> Result<bool, Error> {
    Ok(typed_key(path).is_some_and(|k| self.files.contains_key(&k) || self.is_dir_key(&k)))
  }

  fn is_windows(&self) -> bool {
    false
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn insert_rejects_escaping_paths() {
    let mut files = MemoryFiles::new();
    for bad in [
      "/etc/passwd",
      "\\x.one",
      "C:\\x.one",
      "a/../../x.one",
      "..",
      "",
      "./",
      "a/b:c",
    ] {
      assert!(files.insert(bad, vec![]).is_err(), "{bad:?} accepted");
    }
    assert!(files.is_empty());
  }

  #[test]
  fn directories_are_implied() {
    let mut files = MemoryFiles::new();
    files.insert("Nb/Group\\S 2.one", vec![2]).unwrap();
    files.insert("./Nb/S 1.one", vec![1]).unwrap();
    files.insert("Nb/Groups.one", vec![3]).unwrap();
    assert!(files.insert("Nb/S 1.one/x.one", vec![]).is_err());
    assert!(files.insert("Nb/Group", vec![]).is_err());

    assert!(files.is_dir(Path::new("")) && files.is_dir(Path::new("Nb/Group")));
    assert!(!files.is_dir(Path::new("Nb/Gr")) && !files.is_dir(Path::new("Nb/S 1.one")));
    assert!(files.is_file(Path::new("Nb/S 1.one")) && !files.is_file(Path::new("Nb")));
    assert_eq!(files.children(""), ["Nb"]);
    assert_eq!(files.children("Nb"), ["Nb/Group", "Nb/Groups.one", "Nb/S 1.one"]);

    let fs = &files;
    assert_eq!(fs.read_file(TypedPath::unix("Nb/Group/S 2.one")).unwrap(), [2]);
    assert!(fs.read_file(TypedPath::unix("Nb/../Nb/S 1.one")).is_err());
    assert!(fs.read_file(TypedPath::unix("/Nb/S 1.one")).is_err());
    assert!(fs.exists(TypedPath::windows("Nb\\Group")).unwrap());
    assert!(fs.write_file(TypedPath::unix("x"), &[]).is_err());
  }
}
