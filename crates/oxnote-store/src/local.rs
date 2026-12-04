//! Per-installation state kept outside the notebooks: the device id (it names this device's log folder in every
//! notebook) and the snapshot cache directory. Shared by the CLI and the apps, so they write as the same device.

use std::io;
use std::path::PathBuf;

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
