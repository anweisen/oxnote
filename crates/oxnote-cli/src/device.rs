//! The snapshot cache of this installation (`oxnote_store::local`).

use std::path::PathBuf;

use oxnote_core::NotebookId;

/// `oxnote/snapshots/<notebook>` under the platform cache directory.
pub fn snapshot_dir(notebook: NotebookId) -> Option<PathBuf> {
  oxnote_store::local::snapshot_dir(notebook)
}
