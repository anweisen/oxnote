//! PDF documents are stored once, as a single asset, and placed on pages page by page through [`PdfPageRef`]s.
//!
//! A reference names a [`PdfPageId`], not an index: the document keeps the mapping from page id to the page's
//! current index in the asset. Replacing the PDF with an updated version or deleting page ranges only rewrites
//! that mapping, so every block and annotation that points at a page keeps pointing at the same logical page.

use serde::{Deserialize, Serialize};

use crate::geom::Size;
use crate::id::{AssetId, DocumentId, PdfPageId};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PdfPageRef {
  pub document: DocumentId,
  pub page: PdfPageId,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PdfDocument {
  pub id: DocumentId,
  /// The current version of the PDF file.
  pub asset: AssetId,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub title: Option<String>,
  /// Logical pages in reading order. Pages deleted by the user are removed from this list; pages of the asset
  /// that no entry points at are hidden.
  pub pages: Vec<PdfPage>,
  /// Logical pages taken out of `pages` (deleted by the user, or not in a newer version). Their blocks and
  /// annotations stay in the notebook but are hidden; `asset` is the version the page was last shown from.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub removed: Vec<RemovedPdfPage>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RemovedPdfPage {
  pub page: PdfPage,
  pub asset: AssetId,
  pub reason: RemovedReason,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemovedReason {
  /// Deleted by the user.
  Deleted,
  /// The page has no counterpart in the version that replaced it.
  NotInNewVersion,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PdfPage {
  pub id: PdfPageId,
  /// Zero-based page index inside the current asset.
  pub source_index: u32,
  /// Page size in points, if known.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub size: Option<Size>,
}

impl PdfDocument {
  /// A document showing pages `0..page_count` of `asset`, each with a fresh id.
  pub fn new(asset: AssetId, page_count: u32) -> Self {
    Self {
      id: DocumentId::new(),
      asset,
      title: None,
      removed: Vec::new(),
      pages: (0..page_count)
        .map(|i| PdfPage {
          id: PdfPageId::new(),
          source_index: i,
          size: None,
        })
        .collect(),
    }
  }

  pub fn page(&self, id: PdfPageId) -> Option<&PdfPage> {
    self.pages.iter().find(|p| p.id == id)
  }

  /// Whether `id` is a removed (hidden) page of this document.
  pub fn is_removed(&self, id: PdfPageId) -> bool {
    self.removed.iter().any(|r| r.page.id == id)
  }

  /// Move every logical page for which `keep` returns false to `removed`; returns their ids.
  pub fn hide_pages(&mut self, reason: RemovedReason, mut keep: impl FnMut(&PdfPage) -> bool) -> Vec<PdfPageId> {
    let asset = self.asset;
    let mut hidden = Vec::new();
    let mut kept = Vec::with_capacity(self.pages.len());
    for p in std::mem::take(&mut self.pages) {
      if keep(&p) {
        kept.push(p);
      } else {
        hidden.push(p.id);
        self.removed.push(RemovedPdfPage { page: p, asset, reason });
      }
    }
    self.pages = kept;
    hidden
  }

  /// Reference to the page currently at `source_index`.
  pub fn page_ref(&self, source_index: u32) -> Option<PdfPageRef> {
    let page = self.pages.iter().find(|p| p.source_index == source_index)?;
    Some(PdfPageRef {
      document: self.id,
      page: page.id,
    })
  }

  /// Ensure a logical page exists for `source_index` and return a reference to it.
  pub fn page_ref_or_insert(&mut self, source_index: u32) -> PdfPageRef {
    if let Some(r) = self.page_ref(source_index) {
      return r;
    }
    let id = PdfPageId::new();
    let pos = self.pages.partition_point(|p| p.source_index < source_index);
    self.pages.insert(
      pos,
      PdfPage {
        id,
        source_index,
        size: None,
      },
    );
    PdfPageRef {
      document: self.id,
      page: id,
    }
  }

  /// Drop every logical page for which `keep` returns false and return the ids of the removed pages, so the caller
  /// can decide what happens to blocks anchored to them.
  pub fn retain_pages(&mut self, mut keep: impl FnMut(&PdfPage) -> bool) -> Vec<PdfPageId> {
    let mut removed = Vec::new();
    self.pages.retain(|p| {
      let k = keep(p);
      if !k {
        removed.push(p.id);
      }
      k
    });
    removed
  }

  /// Switch to a new version of the PDF. `map` translates an old source index to its index in the new file, or
  /// `None` if that page no longer exists. Page ids, and with them all references and annotations, survive.
  /// Returns the ids of pages that were dropped.
  pub fn replace_asset(&mut self, asset: AssetId, mut map: impl FnMut(u32) -> Option<u32>) -> Vec<PdfPageId> {
    self.asset = asset;
    let mut removed = Vec::new();
    self.pages.retain_mut(|p| match map(p.source_index) {
      Some(i) => {
        p.source_index = i;
        true
      }
      None => {
        removed.push(p.id);
        false
      }
    });
    removed
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn delete_ranges_keeps_refs_stable() {
    let mut doc = PdfDocument::new(AssetId::new(), 1000);
    let r150 = doc.page_ref(150).unwrap();
    let r700 = doc.page_ref(700).unwrap();
    let removed = doc.retain_pages(|p| (120..600).contains(&p.source_index));
    assert_eq!(removed.len(), 1000 - 480);
    assert_eq!(doc.page(r150.page).unwrap().source_index, 150);
    assert!(doc.page(r700.page).is_none());
    assert_eq!(doc.pages.first().unwrap().source_index, 120);
  }

  #[test]
  fn replace_keeps_annotated_page() {
    let mut doc = PdfDocument::new(AssetId::new(), 10);
    let r5 = doc.page_ref(5).unwrap();
    // new version: page 2 was removed, so everything after it moves up by one
    let new_asset = AssetId::new();
    let removed = doc.replace_asset(new_asset, |i| match i {
      2 => None,
      i if i > 2 => Some(i - 1),
      i => Some(i),
    });
    assert_eq!(removed.len(), 1);
    assert_eq!(doc.asset, new_asset);
    assert_eq!(doc.page(r5.page).unwrap().source_index, 4);
  }

  #[test]
  fn insert_sparse_pages() {
    let mut doc = PdfDocument::new(AssetId::new(), 0);
    let b = doc.page_ref_or_insert(4);
    let a = doc.page_ref_or_insert(1);
    assert_eq!(doc.page_ref_or_insert(4), b);
    assert_eq!(doc.pages.iter().map(|p| p.source_index).collect::<Vec<_>>(), vec![1, 4]);
    assert_ne!(a, b);
  }

  #[test]
  fn hidden_pages_keep_id_and_asset() {
    let mut doc = PdfDocument::new(AssetId::new(), 5);
    let r3 = doc.page_ref(3).unwrap();
    let hidden = doc.hide_pages(RemovedReason::Deleted, |p| p.source_index != 3);
    assert_eq!(hidden, vec![r3.page]);
    assert!(doc.is_removed(r3.page));
    assert!(doc.page(r3.page).is_none());
    assert_eq!(doc.removed[0].asset, doc.asset);
    let json = serde_json::to_string(&doc).unwrap();
    assert!(json.contains("\"reason\":\"deleted\""));
    assert_eq!(serde_json::from_str::<PdfDocument>(&json).unwrap(), doc);
    let mut plain = PdfDocument::new(AssetId::new(), 1);
    plain.removed.clear();
    assert!(!serde_json::to_string(&plain).unwrap().contains("removed"));
  }
}
