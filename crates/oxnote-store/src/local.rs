//! Per-installation state kept outside the notebooks: the device id (it names this device's log folder in every
//! notebook), what it wrote as it, the preferences and the snapshot cache directory. Shared by the CLI and the apps, so
//! they write as the same device.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};

use oxnote_core::NotebookId;
use uuid::Uuid;

use crate::installation::{Installation, Lock, OwnLog};
use crate::status::{ConflictId, SeenConflicts};

fn var(name: &str) -> Option<PathBuf> {
  std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// `oxnote/device-id` under the platform config directory (`%APPDATA%`, `~/Library/Application Support`,
/// `$XDG_CONFIG_HOME` or `~/.config`); `None` without one.
pub fn device_id_file() -> Option<PathBuf> {
  let base = if cfg!(windows) {
    var("APPDATA")
  } else if cfg!(target_os = "macos") {
    var("HOME").map(|h| h.join("Library/Application Support"))
  } else {
    var("XDG_CONFIG_HOME").or_else(|| var("HOME").map(|h| h.join(".config")))
  };
  Some(base?.join("oxnote").join("device-id"))
}

/// The preferences of this installation, beside the device id.
pub fn settings_file() -> Option<PathBuf> {
  Some(device_id_file()?.with_file_name("settings.json"))
}

/// Lost conflicts marked as seen for `notebook` on this device, beside the device id.
pub fn seen_conflicts_file(notebook: NotebookId) -> Option<PathBuf> {
  Some(
    device_id_file()?
      .with_file_name("seen-conflicts")
      .join(format!("{}.json", notebook.0)),
  )
}

pub fn load_seen_conflicts_at(path: &Path) -> SeenConflicts {
  std::fs::read_to_string(path)
    .map(|s| SeenConflicts::parse_json(&s))
    .unwrap_or_default()
}

pub fn save_seen_conflicts_at(
  path: &Path,
  seen: &SeenConflicts,
  active: Option<&[ConflictId]>,
) -> io::Result<SeenConflicts> {
  if let Some(dir) = path.parent() {
    std::fs::create_dir_all(dir)?;
  }
  let lock = std::fs::OpenOptions::new()
    .create(true)
    .truncate(false)
    .write(true)
    .open(path.with_added_extension("lock"))?;
  lock.lock()?;
  let mut current: SeenConflicts = match std::fs::read(path) {
    Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
    Err(e) if e.kind() == io::ErrorKind::NotFound => SeenConflicts::default(),
    Err(e) => return Err(e),
  };
  current.join(seen);
  if let Some(active) = active {
    current.retain_reported(active);
  }
  replace_file(path, current.to_json().as_bytes())?;
  Ok(current)
}

pub fn load_seen_conflicts(notebook: NotebookId) -> SeenConflicts {
  seen_conflicts_file(notebook)
    .map(|p| load_seen_conflicts_at(&p))
    .unwrap_or_default()
}

pub fn save_seen_conflicts(
  notebook: NotebookId,
  seen: &SeenConflicts,
  active: Option<&[ConflictId]>,
) -> io::Result<SeenConflicts> {
  let Some(path) = seen_conflicts_file(notebook) else {
    return Err(io::ErrorKind::NotFound.into());
  };
  save_seen_conflicts_at(&path, seen, active)
}

/// `oxnote/snapshots/<notebook>` under the platform cache directory, where `<device>.json` snapshots live. `None`
/// if there is no cache directory.
pub fn snapshot_dir(notebook: NotebookId) -> Option<PathBuf> {
  let base = if cfg!(windows) {
    var("LOCALAPPDATA")
  } else if cfg!(target_os = "macos") {
    var("HOME").map(|h| h.join("Library/Caches"))
  } else {
    var("XDG_CACHE_HOME").or_else(|| var("HOME").map(|h| h.join(".cache")))
  };
  Some(base?.join("oxnote").join("snapshots").join(notebook.0.to_string()))
}

/// The [`Installation`] of the CLI and the desktop app: the id in [`device_id_file`], what was written beside it in
/// `own-logs/<device>/<notebook>.json`, and the [`WriterLock`] of the notebook it is given to, held until it is
/// dropped.
/// Files are replaced as a whole, changes by several processes go one after the other (`device-id.lock`).
pub struct LocalInstallation {
  device_file: PathBuf,
  /// One folder per notebook; `None`: beside the snapshots, or in the temp folder without a cache location.
  lock_dir: Option<PathBuf>,
  held: Option<(NotebookId, Uuid, PathBuf, WriterLock)>,
}

impl LocalInstallation {
  /// Fails without a config directory.
  pub fn new() -> io::Result<Self> {
    let file = device_id_file();
    let file = file.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no config directory"))?;
    Ok(Self {
      device_file: file,
      lock_dir: None,
      held: None,
    })
  }

  /// With its files in `config` and its locks in `locks`.
  pub fn in_dirs(config: &Path, locks: &Path) -> Self {
    Self {
      device_file: config.join("device-id"),
      lock_dir: Some(locks.to_path_buf()),
      held: None,
    }
  }

  fn records(&self, device: Uuid) -> PathBuf {
    self.device_file.with_file_name("own-logs").join(device.to_string())
  }

  fn record(&self, notebook: NotebookId, device: Uuid) -> PathBuf {
    self.records(device).join(format!("{}.json", notebook.0))
  }

  fn locks(&self, notebook: NotebookId) -> PathBuf {
    match &self.lock_dir {
      Some(dir) => dir.join(notebook.0.to_string()),
      None => snapshot_dir(notebook).unwrap_or_else(|| no_cache_lock_dir(notebook)),
    }
  }

  fn holds(&self, notebook: NotebookId, device: Uuid) -> bool {
    let held = self.held.as_ref();
    held.is_some_and(|(n, d, _, _)| (*n, *d) == (notebook, device))
  }

  fn exclusive(&self) -> io::Result<File> {
    if let Some(dir) = self.device_file.parent() {
      std::fs::create_dir_all(dir)?;
    }
    let path = self.device_file.with_file_name("device-id.lock");
    let file = OpenOptions::new().create(true).truncate(false).write(true).open(path)?;
    for _ in 0..CHANGE_TRIES {
      match file.try_lock() {
        Ok(()) => return Ok(file),
        Err(TryLockError::WouldBlock) => std::thread::sleep(ACQUIRE_PAUSE),
        Err(TryLockError::Error(e)) => return Err(e),
      }
    }
    Err(io::Error::new(io::ErrorKind::TimedOut, "device-id.lock is taken"))
  }
}

fn replace_file(path: &Path, data: &[u8]) -> io::Result<()> {
  let tmp = path.with_extension("tmp");
  std::fs::write(&tmp, data)?;
  std::fs::rename(&tmp, path)
}

fn remove_dir(dir: &Path) -> io::Result<()> {
  match std::fs::remove_dir_all(dir) {
    Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
    _ => Ok(()),
  }
}

impl Installation for LocalInstallation {
  fn device(&self) -> Option<Uuid> {
    let text = std::fs::read_to_string(&self.device_file).ok()?;
    Uuid::parse_str(text.trim()).ok()
  }

  fn replace_device(&mut self, old: Option<Uuid>, new: Uuid) -> io::Result<Uuid> {
    let _guard = self.exclusive()?;
    let current = self.device();
    if current != old {
      return Ok(current.unwrap_or(new));
    }
    // in this order: an old id without its records is given up again, records without the id are not used
    if let Some(old) = old {
      remove_dir(&self.records(old))?;
    }
    replace_file(&self.device_file, format!("{new}\n").as_bytes())?;
    Ok(new)
  }

  fn forget(&mut self, device: Uuid) -> io::Result<()> {
    let _guard = self.exclusive()?;
    remove_dir(&self.records(device))
  }

  fn logs(&self, notebook: NotebookId) -> BTreeMap<Uuid, OwnLog> {
    let mut logs = BTreeMap::new();
    let dirs = std::fs::read_dir(self.device_file.with_file_name("own-logs"));
    for entry in dirs.into_iter().flatten().flatten() {
      let device = entry.file_name().to_str().and_then(|d| Uuid::parse_str(d).ok());
      let Some(device) = device else { continue };
      // one that does not read counts as none: a needless new id at worst
      let log = std::fs::read(self.record(notebook, device)).ok();
      if let Some(log) = log.and_then(|l| serde_json::from_slice(&l).ok()) {
        logs.insert(device, log);
      }
    }
    logs
  }

  fn write_log(&mut self, notebook: NotebookId, device: Uuid, log: &OwnLog) -> io::Result<()> {
    let _guard = self.exclusive()?;
    if !log.is_open() && !self.knows(notebook, device) {
      return Ok(());
    }
    std::fs::create_dir_all(self.records(device))?;
    replace_file(&self.record(notebook, device), &serde_json::to_vec(log)?)
  }

  fn knows(&self, notebook: NotebookId, device: Uuid) -> bool {
    match &self.held {
      Some((n, d, path, _)) if (*n, *d) == (notebook, device) => path.is_file(),
      _ => self.record(notebook, device).is_file(),
    }
  }

  fn lock(&mut self, notebook: NotebookId, device: Uuid) -> io::Result<Lock> {
    if self.holds(notebook, device) {
      return Ok(Lock::Held);
    }
    let dir = self.locks(notebook);
    let lock = WriterLock::acquire(&dir, device);
    match lock.map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", dir.display())))? {
      Some(lock) => {
        let path = self.record(notebook, device);
        self.held = Some((notebook, device, path, lock));
        Ok(Lock::Taken)
      }
      None => Ok(Lock::Busy),
    }
  }

  fn in_use(&self, notebook: NotebookId, device: Uuid) -> bool {
    !self.holds(notebook, device) && WriterLock::held_elsewhere(&self.locks(notebook), device)
  }
}

const ACQUIRE_TRIES: u32 = 10;
/// How often a change of the installation's files waits for another process's: up to 10 seconds. It holds the lock for a
/// few file operations, but on a busy disk a rename alone was measured at 2 seconds.
const CHANGE_TRIES: u32 = 1000;
const ACQUIRE_PAUSE: std::time::Duration = std::time::Duration::from_millis(10);

/// Where the writer lock goes when there is no cache location: the temp folder, one per notebook.
pub fn no_cache_lock_dir(notebook: NotebookId) -> PathBuf {
  std::env::temp_dir().join("oxnote-locks").join(notebook.0.to_string())
}

/// One writer per device and notebook: two processes appending to one device's log reuse sequence numbers and one
/// copy is dropped on replay. Held (an exclusive lock on `<device>.lock` in the notebook's snapshot cache folder) for
/// as long as a process may write; released on drop or when the process ends.
pub struct WriterLock {
  _file: File,
}

impl WriterLock {
  /// The lock of `device` in the cache folder `dir` (created if missing); `Ok(None)` while another process holds it.
  /// Tries again for about 100 ms first: a reader's [`Self::held_elsewhere`] probe holds it for a moment.
  pub fn acquire(dir: &Path, device: Uuid) -> io::Result<Option<Self>> {
    Self::acquire_pausing(dir, device, || std::thread::sleep(ACQUIRE_PAUSE))
  }

  fn acquire_pausing(dir: &Path, device: Uuid, mut pause: impl FnMut()) -> io::Result<Option<Self>> {
    for _ in 1..ACQUIRE_TRIES {
      if let Some(lock) = Self::try_acquire(dir, device)? {
        return Ok(Some(lock));
      }
      pause();
    }
    Self::try_acquire(dir, device)
  }

  /// A single attempt, for opportunistic cache writes by readers.
  pub fn try_acquire(dir: &Path, device: Uuid) -> io::Result<Option<Self>> {
    std::fs::create_dir_all(dir)?;
    let file = OpenOptions::new()
      .create(true)
      .truncate(false)
      .write(true)
      .open(dir.join(format!("{device}.lock")))?;
    match file.try_lock() {
      Ok(()) => Ok(Some(Self { _file: file })),
      Err(TryLockError::WouldBlock) => Ok(None),
      Err(TryLockError::Error(e)) => Err(e),
    }
  }

  /// Whether another process holds the lock of `device` in `dir` right now (without keeping it).
  pub fn held_elsewhere(dir: &Path, device: Uuid) -> bool {
    dir.join(format!("{device}.lock")).is_file() && matches!(Self::try_acquire(dir, device), Ok(None))
  }

  /// Whether another process holds the lock of any device in `dir`: a reader then leaves the cache alone.
  pub fn any_held_elsewhere(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
      return false;
    };
    entries.flatten().any(|e| {
      let name = e.file_name();
      let device = name
        .to_str()
        .and_then(|n| n.strip_suffix(".lock"))
        .and_then(|d| Uuid::parse_str(d).ok());
      device.is_some_and(|d| Self::held_elsewhere(dir, d))
    })
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::{FsStorage, Op, Store, notebook_id_in};

  #[test]
  fn one_writer_per_device() {
    let dir = std::env::temp_dir().join(format!("oxnote-lock-{}", Uuid::new_v4().simple()));
    let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
    assert!(!WriterLock::held_elsewhere(&dir, a));
    let held = WriterLock::acquire(&dir, a).unwrap().expect("free");
    assert!(WriterLock::acquire(&dir, a).unwrap().is_none(), "taken");
    assert!(WriterLock::held_elsewhere(&dir, a) && WriterLock::any_held_elsewhere(&dir));
    assert!(
      WriterLock::acquire(&dir, b).unwrap().is_some(),
      "another device writes on its own"
    );
    drop(held);
    assert!(!WriterLock::held_elsewhere(&dir, a) && !WriterLock::any_held_elsewhere(&dir));
    assert!(WriterLock::acquire(&dir, a).unwrap().is_some(), "free again");
    std::fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn a_writer_waits_out_a_readers_probe() {
    let dir = std::env::temp_dir().join(format!("oxnote-lock-{}", Uuid::new_v4().simple()));
    let device = Uuid::new_v4();
    // what `held_elsewhere` holds for a moment while a reader checks
    let mut probe = WriterLock::acquire(&dir, device).unwrap();
    assert!(probe.is_some(), "free");
    let mut pauses = 0;
    let lock = WriterLock::acquire_pausing(&dir, device, || {
      pauses += 1;
      if pauses == 3 {
        probe = None;
      }
    });
    assert!(lock.unwrap().is_some(), "a writer opening during a probe gets the lock");
    assert_eq!(pauses, 3);
    std::fs::remove_dir_all(&dir).unwrap();
  }

  const NOTEBOOK: NotebookId = NotebookId(Uuid::from_u128(0xb00c));

  struct Profile(PathBuf);

  impl Profile {
    fn new() -> Self {
      Self(std::env::temp_dir().join(format!("oxnote-profile-{}", Uuid::new_v4().simple())))
    }

    fn installation(&self) -> LocalInstallation {
      LocalInstallation::in_dirs(&self.0.join("config"), &self.0.join("locks"))
    }

    fn open(&self, folder: &str) -> Store<FsStorage> {
      let storage = FsStorage::new(self.0.join(folder));
      match notebook_id_in(&storage) {
        Ok(_) => Store::open_as(storage, None, self.installation()).unwrap(),
        Err(_) => Store::create_as(storage, NOTEBOOK, self.installation()).unwrap(),
      }
    }

    fn write(&self, folder: &str, name: &str) -> Uuid {
      let mut store = self.open(folder);
      add(&mut store, name);
      store.end_session();
      store.device()
    }
  }

  impl Drop for Profile {
    fn drop(&mut self) {
      let _ = std::fs::remove_dir_all(&self.0);
    }
  }

  fn add(store: &mut Store<FsStorage>, name: &str) {
    let op = Op::CreateSection {
      id: oxnote_core::SectionId::new(),
      parent: None,
      name: name.into(),
      color: None,
      pos: "a0".into(),
    };
    store.apply(vec![op], 0).unwrap();
  }

  fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
      let entry = entry.unwrap();
      let to = to.join(entry.file_name());
      match entry.path().is_dir() {
        true => copy_dir(&entry.path(), &to),
        false => drop(std::fs::copy(entry.path(), to).unwrap()),
      }
    }
  }

  #[test]
  fn a_copied_profile_takes_a_new_id() {
    let me = Profile::new();
    let first = me.write("nb", "one");
    assert_eq!(me.installation().device(), Some(first));
    assert_eq!(me.write("nb", "two"), first);
    let clone = Profile::new();
    copy_dir(&me.0, &clone.0);
    assert_eq!(clone.write("nb", "theirs"), first);
    // the sync client brings the longer log
    let log = format!("nb/log/{first}/00000000.jsonl");
    std::fs::copy(clone.0.join(&log), me.0.join(&log)).unwrap();
    let new = me.write("nb", "three");
    assert_ne!(new, first);
    assert_eq!(
      me.installation().device(),
      Some(new),
      "for every notebook opened from now on"
    );
    assert!(!me.installation().knows(NOTEBOOK, first));
    assert_eq!(me.write("nb", "four"), new);
    assert_eq!(me.open("nb").op_count(), 5);
  }

  /// An older copy of the notebook is opened while the app writes the notebook itself, and then the app crashes.
  #[test]
  fn an_older_copy_does_not_close_the_record_of_a_running_session() {
    let me = Profile::new();
    let first = me.write("nb", "one");
    copy_dir(&me.0.join("nb"), &me.0.join("copy"));
    me.write("nb", "two");
    let mut running = me.open("nb");
    assert_ne!(me.write("copy", "elsewhere"), first);
    add(&mut running, "three");
    drop(running);
    assert_eq!(me.open("nb").device(), first);
  }

  #[test]
  fn files_that_do_not_read_lead_to_a_new_id() {
    let me = Profile::new();
    let first = me.write("nb", "one");
    let config = me.0.join("config");
    // the id alone: the log is still recognized
    for damaged in ["", "no id"] {
      std::fs::write(config.join("device-id"), damaged).unwrap();
      assert_eq!(me.write("nb", "two"), first, "{damaged:?}");
    }
    std::fs::write(config.join(format!("own-logs/{first}/{}.json", NOTEBOOK.0)), "{").unwrap();
    let new = me.write("nb", "three");
    assert_ne!(new, first);
    assert_eq!(me.write("nb", "four"), new);
    // no place to store anything
    std::fs::remove_dir_all(&config).unwrap();
    std::fs::write(&config, "a file").unwrap();
    let other = me.write("nb", "five");
    assert!(other != new && !other.is_nil());
    assert_eq!(me.open("nb").op_count(), 6);
  }

  #[test]
  fn a_second_process_reads_only_and_a_copy_gets_its_own_id() {
    let me = Profile::new();
    let first = me.write("nb", "one");
    copy_dir(&me.0.join("nb"), &me.0.join("copy"));
    let mut a = me.open("nb");
    assert!(me.open("nb").is_read_only());
    add(&mut a, "two");
    // the copy lacks nothing yet that is remembered, but its id is being written
    assert!(me.open("copy").is_read_only());
    a.end_session();
    drop(a);
    let mut copy = me.open("copy");
    let own = copy.device();
    assert!(!copy.is_read_only() && own != first);
    // now both can be open
    let mut a = me.open("nb");
    assert_eq!((a.is_read_only(), a.device()), (false, first));
    add(&mut copy, "in the copy");
    add(&mut a, "three");
    a.end_session();
    copy.end_session();
    drop((a, copy));
    assert_eq!(me.write("copy", "again"), own);
    assert_eq!(me.write("nb", "again"), first);
  }

  #[test]
  fn a_busy_machine_that_holds_the_lock_for_a_second_is_waited_for() {
    let me = Profile::new();
    let other = me.installation();
    let held = other.exclusive().unwrap();
    let holder = std::thread::spawn(move || {
      std::thread::sleep(std::time::Duration::from_secs(1));
      drop(held);
    });
    let id = Uuid::new_v4();
    assert_eq!(me.installation().replace_device(None, id).unwrap(), id);
    holder.join().unwrap();
  }

  #[test]
  fn processes_agree_on_the_first_id_and_on_the_next_one() {
    let me = Profile::new();
    let mut old = None;
    for _ in 0..3 {
      let ids: Vec<Uuid> = std::thread::scope(|s| {
        let threads: Vec<_> = (0..4)
          .map(|_| s.spawn(|| me.installation().replace_device(old, Uuid::new_v4()).unwrap()))
          .collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect()
      });
      assert!(ids.iter().all(|i| Some(*i) == me.installation().device()), "{ids:?}");
      assert_ne!(Some(ids[0]), old);
      old = Some(ids[0]);
    }
  }

  #[test]
  fn seen_conflicts_round_trip_on_disk() {
    use crate::{ConflictId, ConflictKind, OrderKey};
    let dir = Profile::new();
    let path = dir.0.join("seen-conflicts").join("nb.json");
    assert!(load_seen_conflicts_at(&path).is_empty());
    let key = |d: u128, seq: u64| OrderKey {
      clock: seq,
      device: Uuid::from_u128(d),
      seq,
    };
    let mut seen = SeenConflicts::default();
    let id = ConflictId::of(
      ConflictKind::Overwritten,
      Uuid::from_u128(42),
      Some("title"),
      key(1, 2),
      key(2, 1),
    );
    seen.insert(id);
    save_seen_conflicts_at(&path, &seen, None).unwrap();
    let loaded = load_seen_conflicts_at(&path);
    assert_eq!(loaded, seen);
    assert!(loaded.contains(&id));
    let mut other = SeenConflicts::default();
    let another = ConflictId::of(
      ConflictKind::Overwritten,
      Uuid::from_u128(43),
      Some("title"),
      key(1, 2),
      key(2, 1),
    );
    other.insert(another);
    save_seen_conflicts_at(&path, &other, None).unwrap();
    let joined = load_seen_conflicts_at(&path);
    assert!(joined.contains(&id) && joined.contains(&another));
    // Complete notebook prunes IDs that are no longer reported.
    let pruned = save_seen_conflicts_at(&path, &other, Some(&[another])).unwrap();
    assert!(!pruned.contains(&id) && pruned.contains(&another));
    // Unreadable JSON counts as nothing seen and is replaced on the next mark.
    std::fs::write(&path, "broken").unwrap();
    assert!(load_seen_conflicts_at(&path).is_empty());
    let replaced = save_seen_conflicts_at(&path, &other, None).unwrap();
    assert_eq!(replaced, other);
    assert_eq!(load_seen_conflicts_at(&path), other);
    // Real I/O errors still surface instead of claiming success.
    let dir_path = dir.0.join("as-dir.json");
    std::fs::create_dir(&dir_path).unwrap();
    assert!(save_seen_conflicts_at(&dir_path, &other, None).is_err());
  }
}
