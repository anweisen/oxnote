//! The oxnote data model, independent of any import format or renderer.
//!
//! A [`Notebook`] holds sections (optionally nested in section groups), sections hold [`Page`]s, and a page is an
//! unbounded canvas of positioned [`Block`]s. Everything that a user can create or edit carries a stable uuid so
//! that an operation-based sync can address it. Lengths are points (1/72 inch), see [`geom`].

/// The header as shown on the page, including a draft. The layout key only lives for the edit.
pub struct PageHeader {
  pub page: PageId,
  pub title: String,
  pub created_ms: Option<i64>,
  pub editing: Option<BlockId>,
}

pub mod asset;
pub mod background;
pub mod block;
pub mod curve;
pub mod geom;
pub mod hash;
pub mod id;
pub mod index;
pub mod ink;
pub mod notebook;
pub mod pdf;
#[doc(hidden)]
pub mod synthetic;
pub mod text;

pub use asset::{Asset, AssetSource, AssetStore, ContentHash, MemoryAssetStore};
pub use background::{LineSet, MarginLine, PageBackground, RuleLines};
pub use block::{Anchor, Block, BlockContent, FileContent, ImageContent, PdfPageContent};
pub use geom::{Color, Point, Rect, Size};
pub use id::*;
pub use index::{IndexEntry, IndexGroup, IndexSection, NotebookIndex, PageContext, PageResources, PageSummary};
pub use ink::{InkContent, InkPoint, InkTool, Stroke, StrokePoints};
pub use notebook::{BlockCounts, FORMAT_VERSION, Notebook, Page, Section, SectionEntry, SectionGroup};
pub use pdf::{PdfDocument, PdfPage, PdfPageRef, RemovedPdfPage, RemovedReason};
pub use text::{
  Alignment, ListKind, ListMarker, Paragraph, Table, TableCell, TableRow, Tag, TextBlockLines, TextBoxLine,
  TextContent, TextHit, TextItem, TextRun, TextStyle, text_layout,
};
