//! This installation's device id: names its log folder in every notebook, so it lives outside the notebooks.

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use uuid::Uuid;

/// `oxnote/device-id` under the platform config directory.
pub fn config_file() -> Result<PathBuf> {
  let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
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
