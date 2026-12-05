//! The oxnote web viewer: the wasm side of `web/` (see `docs/superpowers/specs/m8-web.md`). [`notebook`] is plain
//! Rust and tested natively; the `Viewer` that `web/main.js` drives exists on wasm32 only.

pub mod keys;
pub mod notebook;
pub mod tiles;
#[cfg(target_arch = "wasm32")]
mod viewer;

#[cfg(target_arch = "wasm32")]
pub use viewer::{PdfRenderer, RenderedTile, Viewer};
