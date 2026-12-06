//! The oxnote web viewer: the wasm side of `web/` (see `docs/superpowers/specs/2026-12-04-m8-web-design.md`).
//! [`notebook`] is plain Rust and tested natively; the `Viewer` that `web/main.js` drives exists on wasm32 only.

pub mod keys;
pub mod notebook;
pub mod tiles;
#[cfg(target_arch = "wasm32")]
mod viewer;

#[cfg(target_arch = "wasm32")]
pub use viewer::{PdfRenderer, RenderedTile, Viewer};

/// Version, commit and profile for the page footer: `0.1.0 (abc123def, release)`.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn build_info() -> String {
  oxnote_buildinfo::describe()
}
