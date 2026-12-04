//! Edits on an oxnote notebook folder through `oxnote-editor`, for scripts and agents until the apps can do them.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use oxnote_core::Point;
use oxnote_editor::{Editor, PdfInsert};
use oxnote_store::{FsStorage, Store};
use uuid::Uuid;

use crate::{device, render, source};

fn now_ms() -> i64 {
  SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .map_or(0, |d| d.as_millis() as i64)
}

/// Places every page of `pdf` on page `page` of the notebook folder `notebook`, stacked downwards from `at`.
pub fn insert_pdf(notebook: &Path, pdf: &Path, page: &str, at: Point, device: Option<Uuid>) -> Result<()> {
  if !source::is_store(notebook) {
    bail!(
      "{} is not an oxnote notebook folder (import OneNote files with `oxnote import` first)",
      notebook.display()
    );
  }
  let bytes = std::fs::read(pdf).with_context(|| format!("reading {}", pdf.display()))?;
  let device = device::device_id(device)?;
  let store =
    Store::open(FsStorage::new(notebook), device).with_context(|| format!("opening {}", notebook.display()))?;
  let target = render::find_page(&store.notebook(), page)?.id;
  let mut editor = Editor::new(store);
  editor.tick(now_ms())?;
  editor.open_page(target)?;
  let inserted = editor.insert_pdf(
    &bytes,
    at,
    PdfInsert {
      file_name: pdf.file_name().map(|n| n.to_string_lossy().into_owned()),
      ..Default::default()
    },
  )?;
  editor.into_store()?;
  println!(
    "placed {} PDF pages of {} on {:?}",
    inserted.blocks.len(),
    pdf.display(),
    page
  );
  Ok(())
}
