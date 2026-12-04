//! oxnote's notebook folder: per-device append-only operation logs, content-addressed assets and a deterministic
//! merge, safe inside any synced folder. Format and merge rules: `docs/superpowers/specs/m2-store.md`.
//!
//! ```text
//! <name>.oxnote/
//!   oxnote.json                  {"format":1,"notebook":"<uuid>"}
//!   log/<device>/<n>.jsonl       operations of one device, 8-digit segment counter
//!   assets/<h0h1>/<sha256 hex>   asset bytes
//!   snapshots/<device>.json      optional cache
//! ```

mod import;
pub mod key;
pub mod op;
pub mod segment;
pub mod state;
mod storage;
mod store;

pub use import::ops_for_notebook;
pub use key::{KeyError, key_between, keys_between};
pub use op::{Envelope, Op, OrderKey, Patch};
pub use segment::{ParsedSegment, parse_segment};
#[cfg(not(target_arch = "wasm32"))]
pub use storage::FsStorage;
pub use storage::{MemoryStorage, Storage};
pub use store::{DEFAULT_SEGMENT_LIMIT, FOLDER_FORMAT, SeqSet, Store, StoreError, Warning, asset_path};
