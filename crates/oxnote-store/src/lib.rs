//! oxnote's notebook folder: per-device append-only operation logs, content-addressed assets and a deterministic
//! merge, safe inside any synced folder. Format and merge rules:
//! `docs/superpowers/specs/2026-12-04-m2-store-design.md`.
//!
//! ```text
//! <name>.oxnote/
//!   oxnote.json                  {"format":9,"notebook":"<uuid>"}
//!   log/<device>/<n>.jsonl       operations of one device, 8-digit segment counter
//!   assets/<h0h1>/<sha256 hex>   asset bytes
//! ```
//!
//! Snapshots (a cache for faster opening, and where pages not in use wait) live outside the folder, in a second
//! [`Storage`] the caller provides.

mod before;
mod cache_codec;
mod compact;
mod conflict;
mod import;
mod installation;
pub mod key;
#[cfg(not(target_arch = "wasm32"))]
pub mod local;
pub mod op;
pub mod points;
mod prefix;
pub mod segment;
pub mod state;
mod status;
mod storage;
mod store;
mod stroke_index;
pub mod text;

pub use before::{BlockBefore, PageBefore, PageFrame};
#[cfg(feature = "fuzzing")]
pub use cache_codec::fuzz_cache_payload;
pub use import::{into_ops, into_page_op_batches, ops_for_notebook};
pub use installation::{Installation, Lock, MemoryInstallation, OwnLog};
pub use key::{KeyError, key_above, key_between, keys_between};
pub use op::{Envelope, MAX_MISSING, Missing, More, MovedStrokes, Op, OrderKey, Patch};
pub use segment::{ParsedSegment, parse_segment};
pub use state::{BlockState, MetaState, PageData, PageState};
pub use status::{
  AssetProblem, Conflict, ConflictId, ConflictKind, DeviceStatus, Level, MissingAsset, SeenConflicts, StatusLine,
  SyncHost, SyncState, SyncStatus, Unreadable, WriteState, WriteTracker,
};
#[cfg(not(target_arch = "wasm32"))]
pub use storage::FsStorage;
pub use storage::{FileStat, MemoryStorage, Storage};
pub use store::{
  CheckJob, Checked, DEFAULT_PAGE_CACHE_BYTES, DEFAULT_SEGMENT_LIMIT, FOLDER_FORMAT, FailedAppend, SNAPSHOT_FORMAT,
  SeqSet, Store, StoreError, Warning, asset_path, notebook_id_in,
};
#[cfg(feature = "fuzzing")]
pub use text::fuzz_marked_text;

#[cfg(not(target_arch = "wasm32"))]
pub use store::{SavedSnapshot, SnapshotJob};
