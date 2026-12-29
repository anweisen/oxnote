//! Where a notebook folder lives. Paths are relative, `/`-separated, and never contain `..`.

use std::collections::BTreeMap;
use std::io::{self, ErrorKind};

use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileStat {
  pub len: u64,
  /// Two equal versions of a path mean that its bytes did not change in between. `None`: only reading can tell.
  pub version: Option<u128>,
}

/// File access the store needs. Writers only ever append to their own logs, create new files or atomically replace
/// their own snapshot, so any sync tool can carry the folder.
pub trait Storage {
  /// Names of the direct children (files and folders) of `dir`; empty if it does not exist.
  fn list(&self, dir: &str) -> io::Result<Vec<String>>;
  /// Children eligible for cache cleanup. Filesystem implementations skip symbolic links.
  fn cache_children(&self, dir: &str, directories: bool) -> Vec<String> {
    self
      .list(dir)
      .unwrap_or_default()
      .into_iter()
      .filter(|name| {
        let path = if dir.is_empty() {
          name.clone()
        } else {
          format!("{dir}/{name}")
        };
        self.len(&path).is_ok_and(|len| len.is_none() == directories)
      })
      .collect()
  }
  /// The whole file, `None` if it does not exist.
  fn read(&self, path: &str) -> io::Result<Option<Vec<u8>>> {
    self.read_from(path, 0)
  }
  /// The file from byte `offset` on (empty if it is shorter), `None` if it does not exist.
  fn read_from(&self, path: &str, offset: u64) -> io::Result<Option<Vec<u8>>>;
  /// File size, `None` if it does not exist.
  fn len(&self, path: &str) -> io::Result<Option<u64>>;
  /// What there is to know about a file without reading it, `None` if it does not exist.
  fn stat(&self, path: &str) -> io::Result<Option<FileStat>> {
    Ok(self.len(path)?.map(|len| FileStat { len, version: None }))
  }
  /// Whether two equal versions of a file mean the same bytes also if somebody else set its times. If not, a refresh
  /// reads the header of the folder each time.
  fn versions_prove(&self) -> bool {
    true
  }
  /// Append to `path`, creating it (and its folders) if needed.
  fn append(&mut self, path: &str, data: &[u8]) -> io::Result<()>;
  /// [`Storage::append`] to a file that is `known` (`None`: missing). Returns its version afterwards if it surely was
  /// that file until then: nothing but `data` changed.
  fn append_to(&mut self, path: &str, data: &[u8], _known: Option<FileStat>) -> io::Result<Option<u128>> {
    self.append(path, data).map(|()| None)
  }
  /// Makes sure that what was written to `path` survives a power cut; a missing file is fine.
  fn sync(&self, _path: &str) -> io::Result<()> {
    Ok(())
  }
  /// Create `path` with `data`; fails with [`ErrorKind::AlreadyExists`] if it exists.
  fn create_new(&mut self, path: &str, data: &[u8]) -> io::Result<()>;
  /// Atomically replace (or create) `path`. Only for files no other device writes.
  fn replace(&mut self, path: &str, data: &[u8]) -> io::Result<()>;
  /// Move a file, replacing `to` if it exists.
  fn rename(&mut self, from: &str, to: &str) -> io::Result<()>;
  /// Delete a file or an empty folder; deleting a missing one is not an error.
  fn remove(&mut self, path: &str) -> io::Result<()>;
  /// When a file or folder last changed, in seconds since the Unix epoch; `None` if missing or not known here.
  fn modified_secs(&self, _path: &str) -> io::Result<Option<u64>> {
    Ok(None)
  }
  /// Marks a file as in use now (sets its modification time) where the storage keeps such times.
  fn touch(&self, _path: &str) -> io::Result<()> {
    Ok(())
  }
}

fn check(path: &str) -> io::Result<()> {
  if path.is_empty() || path.starts_with('/') || path.split('/').any(|c| c.is_empty() || c == "." || c == "..") {
    return Err(io::Error::new(
      ErrorKind::InvalidInput,
      format!("bad storage path {path:?}"),
    ));
  }
  Ok(())
}

/// Everything in memory: tests, and the web target until it has a persistent backend.
#[derive(Clone, Debug, Default)]
pub struct MemoryStorage {
  files: BTreeMap<String, Vec<u8>>,
  versions: BTreeMap<String, u128>,
}

impl PartialEq for MemoryStorage {
  fn eq(&self, other: &Self) -> bool {
    self.files == other.files
  }
}

impl Eq for MemoryStorage {}

impl MemoryStorage {
  pub fn new() -> Self {
    Self::default()
  }

  /// All files with their contents, sorted by path.
  pub fn files(&self) -> &BTreeMap<String, Vec<u8>> {
    &self.files
  }

  /// Put a file as a sync client would: create it or overwrite it with whatever version arrived.
  pub fn put(&mut self, path: &str, data: Vec<u8>) {
    self.changed(path);
    self.files.insert(path.to_string(), data);
  }

  /// Returns what the file held.
  pub fn delete(&mut self, path: &str) -> Option<Vec<u8>> {
    self.versions.remove(path);
    self.files.remove(path)
  }

  /// Random, so that no two processes give one version to different bytes.
  fn changed(&mut self, path: &str) {
    self.versions.insert(path.to_string(), Uuid::new_v4().as_u128());
  }
}

impl Storage for MemoryStorage {
  fn list(&self, dir: &str) -> io::Result<Vec<String>> {
    let prefix = if dir.is_empty() {
      String::new()
    } else {
      format!("{dir}/")
    };
    let mut out: Vec<String> = Vec::new();
    for path in self.files.range(prefix.clone()..).map(|(k, _)| k) {
      let Some(rest) = path.strip_prefix(&prefix) else { break };
      let name = rest.split('/').next().unwrap_or(rest);
      if out.last().map(String::as_str) != Some(name) {
        out.push(name.to_string());
      }
    }
    Ok(out)
  }

  fn read_from(&self, path: &str, offset: u64) -> io::Result<Option<Vec<u8>>> {
    Ok(
      self
        .files
        .get(path)
        .map(|d| d.get(offset as usize..).unwrap_or(&[]).to_vec()),
    )
  }

  fn len(&self, path: &str) -> io::Result<Option<u64>> {
    Ok(self.files.get(path).map(|d| d.len() as u64))
  }

  fn stat(&self, path: &str) -> io::Result<Option<FileStat>> {
    Ok(self.files.get(path).map(|d| FileStat {
      len: d.len() as u64,
      version: self.versions.get(path).copied(),
    }))
  }

  fn append(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    check(path)?;
    self.changed(path);
    self.files.entry(path.to_string()).or_default().extend_from_slice(data);
    Ok(())
  }

  fn append_to(&mut self, path: &str, data: &[u8], known: Option<FileStat>) -> io::Result<Option<u128>> {
    let same = self.stat(path)? == known;
    self.append(path, data)?;
    Ok(self.versions.get(path).copied().filter(|_| same))
  }

  fn create_new(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    check(path)?;
    if self.files.contains_key(path) {
      return Err(io::Error::new(ErrorKind::AlreadyExists, path.to_string()));
    }
    self.put(path, data.to_vec());
    Ok(())
  }

  fn replace(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    check(path)?;
    self.put(path, data.to_vec());
    Ok(())
  }

  fn rename(&mut self, from: &str, to: &str) -> io::Result<()> {
    check(to)?;
    let data = self
      .files
      .remove(from)
      .ok_or_else(|| io::Error::new(ErrorKind::NotFound, from.to_string()))?;
    self.versions.remove(from);
    self.put(to, data);
    Ok(())
  }

  fn remove(&mut self, path: &str) -> io::Result<()> {
    self.delete(path);
    Ok(())
  }
}

#[cfg(not(target_arch = "wasm32"))]
pub use fs::FsStorage;

#[cfg(not(target_arch = "wasm32"))]
mod fs {
  use std::fs::{self, File, OpenOptions};
  use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
  use std::path::{Path, PathBuf};
  use std::time::{Duration, SystemTime, UNIX_EPOCH};

  use super::{FileStat, Storage, check};

  /// A notebook folder on the local file system (or a synced/network folder).
  #[derive(Clone, Debug)]
  pub struct FsStorage {
    root: PathBuf,
  }

  impl FsStorage {
    pub fn new(root: impl Into<PathBuf>) -> Self {
      Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
      &self.root
    }

    fn path(&self, rel: &str) -> io::Result<PathBuf> {
      if !rel.is_empty() {
        check(rel)?;
      }
      let mut p = PathBuf::with_capacity(self.root.as_os_str().len() + 1 + rel.len());
      p.push(&self.root);
      p.extend(rel.split('/').filter(|c| !c.is_empty()));
      Ok(p)
    }

    fn parent_dirs(path: &Path) -> io::Result<()> {
      match path.parent() {
        Some(parent) => fs::create_dir_all(parent),
        None => Ok(()),
      }
    }
  }

  /// File times can be this coarse (FAT): a younger file may change again without getting a new one.
  const TIME_STEP: Duration = Duration::from_secs(3);

  /// The modification time, which sync clients set as they like, and the time the system keeps by itself: of the last
  /// change on Unix, of the creation elsewhere.
  fn version(meta: &fs::Metadata) -> Option<u128> {
    let modified = meta.modified().ok()?;
    #[cfg(unix)]
    let system = {
      use std::os::unix::fs::MetadataExt;
      let since = Duration::new(meta.ctime().try_into().ok()?, meta.ctime_nsec().try_into().ok()?);
      UNIX_EPOCH.checked_add(since)?
    };
    #[cfg(not(unix))]
    let system = meta.created().unwrap_or(modified);
    let now = SystemTime::now();
    let settled = |t: SystemTime| match now.duration_since(t) {
      Ok(age) => age > TIME_STEP,
      Err(ahead) => ahead.duration() > TIME_STEP,
    };
    if !settled(modified) || !settled(system) {
      return None;
    }
    let nanos = |t: SystemTime| Some(t.duration_since(UNIX_EPOCH).ok()?.as_nanos() as u64);
    Some((u128::from(nanos(modified)?) << 64) | u128::from(nanos(system)?))
  }

  fn none_if_missing<T>(r: io::Result<T>) -> io::Result<Option<T>> {
    match r {
      Ok(v) => Ok(Some(v)),
      Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
      Err(e) => Err(e),
    }
  }

  impl Storage for FsStorage {
    /// On Unix they have the time of the last change, which nobody can set.
    fn versions_prove(&self) -> bool {
      cfg!(unix)
    }

    fn list(&self, dir: &str) -> io::Result<Vec<String>> {
      let Some(entries) = none_if_missing(fs::read_dir(self.path(dir)?))? else {
        return Ok(Vec::new());
      };
      let mut out = Vec::new();
      for entry in entries {
        if let Ok(name) = entry?.file_name().into_string() {
          out.push(name);
        }
      }
      out.sort();
      Ok(out)
    }

    fn cache_children(&self, dir: &str, directories: bool) -> Vec<String> {
      if !dir.is_empty() && check(dir).is_err() {
        return Vec::new();
      }
      let mut path = self.root.clone();
      for part in dir.split('/').filter(|p| !p.is_empty()) {
        path.push(part);
        if !fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir()) {
          return Vec::new();
        }
      }
      let Ok(entries) = fs::read_dir(path) else {
        return Vec::new();
      };
      entries
        .flatten()
        .filter(|e| {
          e.file_type()
            .is_ok_and(|t| if directories { t.is_dir() } else { t.is_file() })
        })
        .filter_map(|e| e.file_name().into_string().ok())
        .collect()
    }

    fn read_from(&self, path: &str, offset: u64) -> io::Result<Option<Vec<u8>>> {
      let Some(mut file) = none_if_missing(File::open(self.path(path)?))? else {
        return Ok(None);
      };
      let len = file.metadata()?.len();
      let mut out = Vec::with_capacity(len.saturating_sub(offset) as usize);
      if offset < len {
        file.seek(SeekFrom::Start(offset))?;
        file.read_to_end(&mut out)?;
      }
      Ok(Some(out))
    }

    fn len(&self, path: &str) -> io::Result<Option<u64>> {
      Ok(none_if_missing(fs::metadata(self.path(path)?))?.map(|m| m.len()))
    }

    fn stat(&self, path: &str) -> io::Result<Option<FileStat>> {
      let meta = none_if_missing(fs::metadata(self.path(path)?))?;
      Ok(meta.map(|m| FileStat {
        len: m.len(),
        version: version(&m),
      }))
    }

    fn append(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
      let path = self.path(path)?;
      // creating costs more, also when the file is there
      let mut file = match OpenOptions::new().append(true).open(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == ErrorKind::NotFound => {
          Self::parent_dirs(&path)?;
          OpenOptions::new().create(true).append(true).open(&path)?
        }
        Err(e) => return Err(e),
      };
      file.write_all(data)
    }

    fn sync(&self, path: &str) -> io::Result<()> {
      // Windows flushes only what is open for writing
      let file = OpenOptions::new().append(true).open(self.path(path)?);
      none_if_missing(file)?.map_or(Ok(()), |f| f.sync_all())
    }

    fn create_new(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
      let path = self.path(path)?;
      Self::parent_dirs(&path)?;
      let mut file = OpenOptions::new().write(true).create_new(true).open(&path)?;
      file.write_all(data)?;
      file.sync_all()
    }

    fn replace(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
      let target = self.path(path)?;
      Self::parent_dirs(&target)?;
      let mut tmp = target.clone().into_os_string();
      // per process: two processes sharing a cache folder may replace the same file at once
      tmp.push(format!(".{}.tmp", std::process::id()));
      let tmp = PathBuf::from(tmp);
      let mut file = File::create(&tmp)?;
      let written = file.write_all(data).and_then(|()| file.sync_all());
      drop(file);
      let replaced = written.and_then(|()| fs::rename(&tmp, &target));
      if replaced.is_err() {
        let _ = fs::remove_file(&tmp);
      }
      replaced
    }

    fn rename(&mut self, from: &str, to: &str) -> io::Result<()> {
      let to = self.path(to)?;
      Self::parent_dirs(&to)?;
      fs::rename(self.path(from)?, to)
    }

    fn remove(&mut self, path: &str) -> io::Result<()> {
      let path = self.path(path)?;
      if path.is_dir() {
        return none_if_missing(fs::remove_dir(path)).map(|_| ());
      }
      none_if_missing(fs::remove_file(path)).map(|_| ())
    }

    fn modified_secs(&self, path: &str) -> io::Result<Option<u64>> {
      let Some(meta) = none_if_missing(fs::metadata(self.path(path)?))? else {
        return Ok(None);
      };
      Ok(meta.modified()?.duration_since(UNIX_EPOCH).ok().map(|d| d.as_secs()))
    }

    fn touch(&self, path: &str) -> io::Result<()> {
      OpenOptions::new()
        .write(true)
        .open(self.path(path)?)?
        .set_modified(SystemTime::now())
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn exercise(s: &mut dyn Storage) {
    assert!(s.list("").unwrap().is_empty());
    assert!(s.list("log/x").unwrap().is_empty());
    assert_eq!(s.read("a.json").unwrap(), None);
    s.create_new("a.json", b"{}").unwrap();
    assert_eq!(
      s.create_new("a.json", b"[]").unwrap_err().kind(),
      ErrorKind::AlreadyExists
    );
    s.append("log/d/00000000.jsonl", b"one\n").unwrap();
    s.append("log/d/00000000.jsonl", b"two\n").unwrap();
    assert_eq!(s.read("log/d/00000000.jsonl").unwrap().unwrap(), b"one\ntwo\n");
    assert_eq!(s.read_from("log/d/00000000.jsonl", 4).unwrap().unwrap(), b"two\n");
    assert_eq!(s.read_from("log/d/00000000.jsonl", 99).unwrap().unwrap(), b"");
    assert_eq!(s.len("log/d/00000000.jsonl").unwrap(), Some(8));
    assert_eq!(s.len("nope").unwrap(), None);
    s.replace("snapshots/d.json", b"1").unwrap();
    s.replace("snapshots/d.json", b"2").unwrap();
    assert_eq!(s.read("snapshots/d.json").unwrap().unwrap(), b"2");
    s.create_new("log/d/x.tmp", b"bytes").unwrap();
    s.rename("log/d/x.tmp", "assets/ab/abcd").unwrap();
    assert_eq!(s.read("log/d/x.tmp").unwrap(), None);
    assert_eq!(s.read("assets/ab/abcd").unwrap().unwrap(), b"bytes");
    let mut root = s.list("").unwrap();
    root.retain(|n| !n.starts_with('.'));
    assert_eq!(root, vec!["a.json", "assets", "log", "snapshots"]);
    assert_eq!(s.list("snapshots").unwrap(), vec!["d.json"]);
    s.remove("a.json").unwrap();
    s.remove("a.json").unwrap();
    assert!(s.append("../x", b"").is_err());
    assert!(s.append("a//b", b"").is_err());
  }

  #[test]
  fn memory_storage() {
    exercise(&mut MemoryStorage::new());
  }

  #[cfg(not(target_arch = "wasm32"))]
  #[test]
  fn fs_storage() {
    let dir = std::env::temp_dir().join(format!("oxnote-storage-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    exercise(&mut FsStorage::new(&dir));
    std::fs::remove_dir_all(&dir).unwrap();
  }

  #[cfg(not(target_arch = "wasm32"))]
  #[test]
  fn a_failed_replace_leaves_no_temporary_file() {
    let dir = std::env::temp_dir().join(format!("oxnote-replace-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    // a folder with something in it cannot be replaced by a file
    std::fs::create_dir_all(dir.join("index.bin/x")).unwrap();
    let mut s = FsStorage::new(&dir);
    assert!(s.replace("index.bin", b"1").is_err());
    assert_eq!(s.list("").unwrap(), vec!["index.bin"]);
    std::fs::remove_dir_all(&dir).unwrap();
  }
}
