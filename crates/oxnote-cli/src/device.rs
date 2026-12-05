//! The device id and snapshot cache of this installation (`oxnote_store::local`), with CLI error messages.

use std::path::PathBuf;

use anyhow::{Context, Result};
use oxnote_core::NotebookId;
use uuid::Uuid;

/// `oxnote/snapshots/<notebook>` under the platform cache directory.
pub fn snapshot_dir(notebook: NotebookId) -> Option<PathBuf> {
  oxnote_store::local::snapshot_dir(notebook)
}

/// The stored device id, if this installation has one (never creates it).
pub fn existing_device_id() -> Option<Uuid> {
  let text = std::fs::read_to_string(oxnote_store::local::device_id_file()?).ok()?;
  Uuid::parse_str(text.trim()).ok()
}

/// `--device` if given, else the stored id, created on first use.
pub fn device_id(flag: Option<Uuid>) -> Result<Uuid> {
  if let Some(id) = flag {
    return Ok(id);
  }
  oxnote_store::local::device_id().with_context(|| match oxnote_store::local::device_id_file() {
    Some(p) => format!("reading or creating the device id in {}", p.display()),
    None => "no config directory (set HOME, or pass --device <uuid>)".to_string(),
  })
}
