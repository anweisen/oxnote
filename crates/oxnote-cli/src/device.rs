//! Per-installation state kept outside the notebooks: the device id (it names this device's log folder in every
//! notebook) and the snapshot cache.

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use oxnote_core::NotebookId;
use uuid::Uuid;

fn var(name: &str) -> Option<PathBuf> {
  std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// `oxnote/device-id` under the platform config directory.
pub fn config_file() -> Result<PathBuf> {
  let base = if cfg!(windows) {
    var("APPDATA")
  } else if cfg!(target_os = "macos") {
    var("HOME").map(|h| h.join("Library/Application Support"))
  } else {
    var("XDG_CONFIG_HOME").or_else(|| var("HOME").map(|h| h.join(".config")))
  };
  match base {
    Some(base) => Ok(base.join("oxnote").join("device-id")),
    None => bail!("no config directory (set HOME, or pass --device <uuid>)"),
  }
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

/// `--device` if given, else the stored id, created on first use.
pub fn device_id(flag: Option<Uuid>) -> Result<Uuid> {
  if let Some(id) = flag {
    return Ok(id);
  }
  let path = config_file()?;
  if let Ok(text) = std::fs::read_to_string(&path) {
    return Uuid::parse_str(text.trim()).with_context(|| format!("{}: not a device id", path.display()));
  }
  let id = Uuid::new_v4();
  if let Some(dir) = path.parent() {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
  }
  std::fs::write(&path, format!("{id}\n")).with_context(|| format!("writing {}", path.display()))?;
  Ok(id)
}
