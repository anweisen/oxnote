use serde::{Deserialize, Serialize};

use crate::geom::{Point, Size};
use crate::id::{AssetId, BlockId};
use crate::ink::InkContent;
use crate::pdf::PdfPageRef;
use crate::text::{TextContent, TextItem};

/// Something placed on a page canvas. Blocks later in a page's list are drawn on top.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Block {
  pub id: BlockId,
  /// Top-left corner in points: relative to the page origin, or to the anchor's origin when `anchor` is set.
  pub position: Point,
  /// Layout size. For text this is the wrap width (height grows with content); `None` means intrinsic size.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub size: Option<Size>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub anchor: Option<Anchor>,
  pub content: BlockContent,
}

impl Block {
  pub fn new(position: Point, content: BlockContent) -> Self {
    Self {
      id: BlockId::new(),
      position,
      size: None,
      anchor: None,
      content,
    }
  }
}

/// Attaches a block to something else so it moves (and is deleted) with it, e.g. ink annotations on a PDF page.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Anchor {
  /// Relative to another block on the same page.
  Block { block: BlockId },
  /// Relative to the top-left of a PDF page, wherever that page is placed. Survives PDF replacement.
  PdfPage { page: PdfPageRef },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BlockContent {
  Text(TextContent),
  Image(ImageContent),
  Ink(InkContent),
  File(FileContent),
  PdfPage(PdfPageContent),
}

impl BlockContent {
  pub fn kind_name(&self) -> &'static str {
    match self {
      BlockContent::Text(_) => "text",
      BlockContent::Image(_) => "image",
      BlockContent::Ink(_) => "ink",
      BlockContent::File(_) => "file",
      BlockContent::PdfPage(_) => "pdf_page",
    }
  }

  /// Snaps all ink (also inline ink in text) onto the stored grid, see [`crate::InkPoint::canonical`].
  pub fn canonicalize_ink(&mut self) {
    match self {
      BlockContent::Ink(ink) => ink.canonicalize(),
      BlockContent::Text(text) => text.canonicalize_ink(),
      BlockContent::Image(_) | BlockContent::File(_) | BlockContent::PdfPage(_) => {}
    }
  }

  /// Every asset this content refers to, including those nested in text.
  pub fn asset_refs(&self) -> Vec<AssetId> {
    let mut out = Vec::new();
    match self {
      BlockContent::Text(t) => t.walk(&mut |item| match item {
        TextItem::Image(i) => out.extend(i.asset),
        TextItem::File(f) => out.extend(f.asset),
        _ => {}
      }),
      BlockContent::Image(i) => out.extend(i.asset),
      BlockContent::File(f) => out.extend(f.asset),
      BlockContent::PdfPage(p) => out.extend(p.preview),
      BlockContent::Ink(_) => {}
    }
    out
  }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ImageContent {
  /// `None` when the source had no (valid) image data.
  pub asset: Option<AssetId>,
  /// Display size in points.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub size: Option<Size>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub alt_text: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub link: Option<String>,
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub background: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FileContent {
  pub asset: Option<AssetId>,
  pub file_name: String,
}

/// One page of a [`crate::PdfDocument`] placed on the canvas.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PdfPageContent {
  pub page: PdfPageRef,
  /// Display size in points; `None` means the PDF page's own size.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub size: Option<Size>,
  /// Raster rendering for consumers without a PDF renderer (OneNote printouts carry one).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub preview: Option<AssetId>,
  /// Text of the page (OCR or extracted), for search.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub text: Option<String>,
}
