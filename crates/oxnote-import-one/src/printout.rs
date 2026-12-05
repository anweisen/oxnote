//! OneNote "file printouts" store one rasterised image per PDF page (with `ImageFilename` like `doc_1.pdf`) plus,
//! optionally, the PDF itself as an attachment. MS-ONE has no printout flag, so this is a name-based heuristic:
//! an image named `<stem>_<n>.pdf` on the same page as an attached `<stem>.pdf` becomes page `n - 1` of that PDF.

use onenote_parser::contents::Image;
use oxnote_core::{
  AssetId, BlockContent, BlockId, DocumentId, Page, PdfDocument, PdfPage, PdfPageContent, PdfPageId, PdfPageRef,
};

use crate::content::PageCtx;

pub(crate) struct PrintoutCandidate {
  block: BlockId,
  file_name: String,
  displayed_page: Option<u32>,
  text: Option<String>,
}

/// `("doc", Some(1))` for `doc_1.pdf`, `("doc", None)` for `doc.pdf`, `None` for other names.
fn split_name(name: &str) -> Option<(String, Option<u32>)> {
  let lower = name.to_lowercase();
  let stem = lower.strip_suffix(".pdf")?;
  if let Some((base, n)) = stem.rsplit_once('_')
    && let Ok(n) = n.parse::<u32>()
  {
    return Some((base.to_string(), Some(n)));
  }
  Some((stem.to_string(), None))
}

impl PageCtx<'_> {
  pub fn note_printout(&mut self, block: BlockId, image: &Image) {
    if let Some(name) = image.image_filename().filter(|n| n.to_lowercase().ends_with(".pdf")) {
      self.printouts.push(PrintoutCandidate {
        block,
        file_name: name.to_string(),
        displayed_page: image.displayed_page_number(),
        text: image.text().map(str::to_string).filter(|t| !t.trim().is_empty()),
      });
    }
  }

  pub fn resolve_printouts(&mut self, page: &mut Page) {
    for cand in std::mem::take(&mut self.printouts) {
      let Some((base, n)) = split_name(&cand.file_name) else {
        continue;
      };
      let pdf = self
        .pdf_files
        .iter()
        .find(|(name, _)| split_name(name).is_some_and(|(b, _)| b == base));
      let Some(&(ref pdf_name, pdf_asset)) = pdf else {
        self.warn(format!(
          "printout image {:?} has no attached PDF; kept as an image",
          cand.file_name
        ));
        continue;
      };
      let index = n.map(|n| n.saturating_sub(1)).or(cand.displayed_page).unwrap_or(0);
      let page_ref = self.pdf_page(pdf_asset, pdf_name.clone(), index);
      let Some(block) = page.blocks.iter_mut().find(|b| b.id == cand.block) else {
        continue;
      };
      let BlockContent::Image(image) = &block.content else {
        continue;
      };
      block.content = BlockContent::PdfPage(PdfPageContent {
        page: page_ref,
        size: image.size,
        preview: image.asset,
        text: cand.text,
      });
    }
  }

  fn pdf_page(&mut self, asset: AssetId, title: String, index: u32) -> PdfPageRef {
    let docs = &mut self.imp.notebook.documents;
    let doc = match docs.iter().position(|d| d.asset == asset) {
      Some(i) => &mut docs[i],
      None => {
        docs.push(PdfDocument {
          id: DocumentId::derived(asset.0, b"document"),
          asset,
          title: Some(title),
          pages: Vec::new(),
          removed: Vec::new(),
        });
        docs.last_mut().expect("just pushed")
      }
    };
    if let Some(r) = doc.page_ref(index) {
      return r;
    }
    // the canvas fits the PDF page into the printout's box by the page's own size
    let size = self.imp.pdf_page_sizes(asset).get(index as usize).copied().flatten();
    let docs = &mut self.imp.notebook.documents;
    let doc = docs.iter_mut().find(|d| d.asset == asset).expect("found above");
    let id = PdfPageId::derived(doc.id.0, &index.to_le_bytes());
    let pos = doc.pages.partition_point(|p| p.source_index < index);
    doc.pages.insert(
      pos,
      PdfPage {
        id,
        source_index: index,
        size,
      },
    );
    PdfPageRef {
      document: doc.id,
      page: id,
    }
  }
}

#[cfg(test)]
mod tests {
  use super::split_name;

  #[test]
  fn printout_names() {
    assert_eq!(split_name("test4_1.pdf"), Some(("test4".into(), Some(1))));
    assert_eq!(
      split_name("Lecture_Notes_12.PDF"),
      Some(("lecture_notes".into(), Some(12)))
    );
    assert_eq!(split_name("test4.pdf"), Some(("test4".into(), None)));
    assert_eq!(split_name("v1_final.pdf"), Some(("v1_final".into(), None)));
    assert_eq!(split_name("image.png"), None);
  }
}
