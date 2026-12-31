//! The oxnote web viewer: the wasm side of `web/` (see `docs/superpowers/specs/2026-12-04-m8-web-design.md`).
//! [`notebook`] is plain Rust and tested natively; the `Viewer` that `web/main.js` drives exists on wasm32 only.

pub mod hint;
pub mod how;
pub mod keys;
pub mod layout;
pub mod lazy;
pub mod notebook;
pub mod pen;
pub mod said;
pub mod scroll;
pub mod settings;
pub mod shortcuts;
pub mod tiles;
#[cfg(target_arch = "wasm32")]
mod viewer;

#[cfg(target_arch = "wasm32")]
pub use viewer::{Gpu, PdfRenderer, RenderedTile, Viewer};

use oxnote_canvas::{CanvasOptions, HeaderDateFormat};

/// The web viewer's canvas: bundled fonts only, images decoded as they come into view and PDF pages drawn from
/// tiles, so a page shows without reading or decoding all of its assets first.
pub fn canvas_options(header_date: HeaderDateFormat) -> CanvasOptions {
  CanvasOptions {
    system_fonts: false,
    force_curves: false,
    header_date,
    prefer_pdf_tiles: true,
    async_images: true,
  }
}

/// Version, commit and profile for the page footer: `0.1.0 (abc123def, release)`.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn build_info() -> String {
  oxnote_buildinfo::describe()
}

#[cfg(test)]
mod tests {
  use super::*;

  /// Synchronous images decoded every image of a page at each prepare, and again on each prepare after an edit
  /// once they did not fit the preparer's 16 MiB cache.
  #[test]
  fn images_load_on_demand() {
    let options = canvas_options(oxnote_canvas::format_header_date);
    assert!(options.async_images && options.prefer_pdf_tiles && !options.system_fonts);
  }
}
