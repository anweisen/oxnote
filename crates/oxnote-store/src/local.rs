//! Per-installation state kept outside the notebooks: the device id (it names this device's log folder in every
//! notebook), the preferences and the snapshot cache directory. Shared by the CLI and the apps, so they write as the same device.

use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};

use oxnote_core::NotebookId;
use uuid::Uuid;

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

/// This installation's device id, created in [`device_id_file`] on first use.
pub fn device_id() -> io::Result<Uuid> {
  let path = device_id_file().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no config directory"))?;
  if let Ok(text) = std::fs::read_to_string(&path) {
    return Uuid::parse_str(text.trim())
      .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("{}: {e}", path.display())));
  }
  let id = Uuid::new_v4();
  if let Some(dir) = path.parent() {
    std::fs::create_dir_all(dir)?;
  }
  std::fs::write(&path, format!("{id}\n"))?;
  Ok(id)
}

const ACQUIRE_TRIES: u32 = 10;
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
    for _ in 1..ACQUIRE_TRIES {
      if let Some(lock) = Self::try_acquire(dir, device)? {
        return Ok(Some(lock));
      }
      std::thread::sleep(ACQUIRE_PAUSE);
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
    let probe = WriterLock::acquire(&dir, device).unwrap().expect("free");
    let release = std::thread::spawn(move || {
      std::thread::sleep(std::time::Duration::from_millis(30));
      drop(probe);
    });
    assert!(
      WriterLock::acquire(&dir, device).unwrap().is_some(),
      "a writer opening during a probe gets the lock"
    );
    release.join().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
  }
}
