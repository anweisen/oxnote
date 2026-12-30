//! The pages of the budget matrix: what a user has open, large and as a short piece of the same page. Where a view
//! opens both show the same, so what an action costs may differ by little.

use oxnote_core::synthetic::{LARGE_STROKES, ink_page};
use oxnote_core::{
  AssetStore, Block, BlockContent, BlockId, Color, ImageContent, InkContent, InkPoint, InkTool, MemoryAssetStore,
  Notebook, Page, PageBackground, PageId, Paragraph, PdfDocument, PdfPageContent, Point, Section, SectionEntry,
  SectionId, Size, Stroke, StrokeId, TextContent, TextItem, TextRun,
};
use oxnote_ink::synthetic::handwriting;
use oxnote_ink::{InkStyle, PointerKind, Sample, StrokeBuilder};
use oxnote_pdf::testpdf;

#[allow(dead_code, reason = "used by bench --matrix")]
pub const KINDS: [Kind; 5] = [Kind::Ink, Kind::Written, Kind::Pdf, Kind::Pictures, Kind::Mixed];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
  /// Handwriting from top to bottom.
  Ink,
  /// The same written here: what `StrokeBuilder` makes of the samples of a pen.
  Written,
  /// A lecture as one long PDF.
  Pdf,
  /// Scans and photos.
  Pictures,
  /// Ink over a PDF and pictures, and a long text box beside them.
  Mixed,
}

impl Kind {
  pub fn name(self) -> &'static str {
    match self {
      Kind::Ink => "ink",
      Kind::Written => "written",
      Kind::Pdf => "pdf",
      Kind::Pictures => "pictures",
      Kind::Mixed => "mixed",
    }
  }
}

/// How much of each kind of content a page has.
#[derive(Clone, Copy, Debug)]
pub struct Amount {
  /// Of the [`LARGE_STROKES`] of the synthetic page, those in its first bands of 100 pt.
  pub ink_bands: usize,
  /// Lines of [`LINE_STROKES`] strokes.
  pub written_lines: usize,
  pub pdf_pages: usize,
  pub pictures: usize,
  pub paragraphs: usize,
}

impl Amount {
  pub fn of(kind: Kind, large: bool) -> Self {
    let pick = |l, s| if large { l } else { s };
    let none = Self {
      ink_bands: 0,
      written_lines: 0,
      pdf_pages: 0,
      pictures: 0,
      paragraphs: 0,
    };
    match kind {
      Kind::Ink => Self {
        ink_bands: pick(200, 20),
        ..none
      },
      Kind::Written => Self {
        written_lines: pick(600, 80),
        ..none
      },
      Kind::Pdf => Self {
        pdf_pages: pick(600, 12),
        ..none
      },
      Kind::Pictures => Self {
        pictures: pick(200, 8),
        ..none
      },
      Kind::Mixed => Self {
        ink_bands: pick(100, 20),
        written_lines: 0,
        pdf_pages: pick(200, 12),
        pictures: pick(60, 8),
        paragraphs: pick(300, 30),
      },
    }
  }
}

pub const PDF_PAGE: Size = Size {
  width: 595.0,
  height: 842.0,
};
pub const PITCH: f32 = 850.0;
pub const PICTURE_PX: (u32, u32) = (1240, 1754);
/// Where the page's content starts, below the header.
const TOP: f32 = 80.0;
/// The ink of the user's own that actions work on, in points: every page has it where it opens.
pub const OWN_INK: (f32, f32) = (40.0, 110.0);
pub const OWN_STROKES: usize = 10;
/// A gap without anything of the user's own, to write in.
pub const FREE: (f32, f32) = (60.0, 260.0);
pub const TEXT_AT: (f32, f32) = (400.0, 110.0);
pub const PICTURE_AT: (f32, f32) = (240.0, 110.0);

/// A notebook with the page under test, and an empty one to switch from.
pub struct MatrixPage {
  /// How far down the content reaches, in points.
  pub height: f32,
  /// The pictures let what is below them through, the dearest to move highlighter ink over.
  pub glass: bool,
  pub notebook: Notebook,
  pub assets: MemoryAssetStore,
  pub page: PageId,
  pub empty: PageId,
  pub pen: (BlockId, Vec<StrokeId>),
  pub highlighter: (BlockId, Vec<StrokeId>),
  pub picture: BlockId,
}

impl MatrixPage {
  pub fn build(kind: Kind, amount: Amount) -> Self {
    let mut notebook = Notebook::new("matrix");
    let mut assets = MemoryAssetStore::new();
    let mut page = Page::new("");
    if kind == Kind::Pictures {
      page.background = Some(PageBackground {
        color: Some(Color::rgb(200, 220, 240)),
        lines: None,
      });
    }

    if amount.pdf_pages > 0 {
      let bytes = lecture(amount.pdf_pages);
      let asset = notebook.add_asset(assets.put(bytes), 0, "application/pdf".into(), None);
      let doc = PdfDocument::new(asset, amount.pdf_pages as u32);
      for i in 0..amount.pdf_pages {
        page.blocks.push(Block::new(
          Point::new(0.0, TOP + i as f32 * PITCH),
          BlockContent::PdfPage(PdfPageContent {
            page: doc.page_ref(i as u32).expect("page"),
            size: Some(PDF_PAGE),
            preview: None,
            text: None,
          }),
        ));
      }
      notebook.documents.push(doc);
    }

    let scan = picture_png();
    // beside the PDF where there is one
    let left = if amount.pdf_pages > 0 { 610.0 } else { 0.0 };
    for i in 0..amount.pictures {
      let at = Point::new(left, TOP + i as f32 * PITCH);
      let content = picture(&mut notebook, &mut assets, &scan, i + 1, PDF_PAGE);
      page.blocks.push(Block::new(at, content));
    }

    if amount.ink_bands > 0 {
      page
        .blocks
        .extend(ink_page(LARGE_STROKES).blocks.into_iter().take(amount.ink_bands));
    }

    page.blocks.extend((0..amount.written_lines).map(written_line));

    let stacked = amount.pdf_pages.max(amount.pictures) as f32 * PITCH;
    let height = stacked
      .max(amount.ink_bands as f32 * 100.0)
      .max(amount.written_lines as f32 * LINE_PT)
      + TOP;
    let text = paragraphs(amount.paragraphs.max(3));
    Self {
      height,
      glass: kind == Kind::Pictures,
      ..Self::with_own(notebook, assets, page, text, kind == Kind::Written)
    }
  }

  /// `page` with what the actions work on: ink of the user's own, imported or `written` here, a picture and a text box.
  pub fn with_own(
    mut notebook: Notebook,
    mut assets: MemoryAssetStore,
    mut page: Page,
    text: TextContent,
    written: bool,
  ) -> Self {
    let own = picture(&mut notebook, &mut assets, &picture_png(), 0, Size::new(100.0, 60.0));
    let own = Block::new(Point::new(PICTURE_AT.0, PICTURE_AT.1), own);
    let picture = own.id;
    page.blocks.push(own);

    let mut text = Block::new(Point::new(TEXT_AT.0, TEXT_AT.1), BlockContent::Text(text));
    text.size = Some(Size::new(190.0, 0.0));
    page.blocks.push(text);

    let mut own_ink = |tool, y: f32, n| {
      let own = if written { written_wave } else { line };
      let strokes: Vec<_> = (0..n).map(|i| own(tool, OWN_INK.0, y + i as f32 * 8.0)).collect();
      let ids = strokes.iter().map(|s| s.id).collect();
      let block = Block::new(Point::ZERO, BlockContent::Ink(InkContent { strokes }));
      let id = block.id;
      page.blocks.push(block);
      (id, ids)
    };
    let pen = own_ink(InkTool::Pen, OWN_INK.1, OWN_STROKES);
    let highlighter = own_ink(InkTool::Highlighter, OWN_INK.1 + 100.0, 3);

    let empty = Page::new("empty");
    let (page_id, empty_id) = (page.id, empty.id);
    notebook.entries.push(SectionEntry::Section(Section {
      id: SectionId::new(),
      name: "S".into(),
      color: None,
      pages: vec![page, empty],
    }));
    Self {
      height: 0.0,
      glass: false,
      notebook,
      assets,
      page: page_id,
      empty: empty_id,
      pen,
      highlighter,
      picture,
    }
  }
}

/// A wavy line of 120 pt to the right of `x`.
fn line(tool: InkTool, x: f32, y: f32) -> Stroke {
  let (color, width) = match tool {
    InkTool::Highlighter => (Color::rgb(255, 235, 0), 12.0),
    _ => (Color::BLACK, 1.5),
  };
  Stroke {
    id: StrokeId::new(),
    tool,
    color,
    width,
    fit_to_curve: false,
    flat_ends: false,
    points: (0..=60)
      .map(|i| InkPoint::new(x + i as f32 * 2.0, y + (i as f32 * 0.4).sin() * 2.0))
      .collect::<Vec<_>>()
      .into(),
  }
}

/// [`line`] as a pen writes it, every half point a sample.
fn written_wave(tool: InkTool, x: f32, y: f32) -> Stroke {
  let style = match tool {
    InkTool::Highlighter => InkStyle::highlighter(),
    _ => InkStyle::pen(),
  };
  let samples: Vec<_> = (0..=240)
    .map(|i| {
      let t = i as f32 * 0.25;
      Sample::with_pressure(x + t * 2.0, y + (t * 0.4).sin() * 2.0, 0.5, i * 5)
    })
    .collect();
  let mut pen = StrokeBuilder::new(style, PointerKind::Pen);
  pen.push(&samples);
  pen.finish(StrokeId::new()).expect("a stroke")
}

/// Between two written lines.
const LINE_PT: f32 = 25.0;
const LINE_STROKES: usize = 40;

/// Line `n` of handwriting, 8 pt high, to the right of the user's own ink.
fn written_line(n: usize) -> Block {
  let strokes = (0..LINE_STROKES).filter_map(|i| {
    let at = (170.0 + i as f32 * 20.0, TOP + n as f32 * LINE_PT);
    let mut pen = StrokeBuilder::new(InkStyle::pen(), PointerKind::Pen);
    pen.push(&handwriting((n * LINE_STROKES + i) as u64, at, 8.0, 1.0));
    pen.finish(StrokeId::new())
  });
  let strokes = strokes.collect();
  Block::new(Point::ZERO, BlockContent::Ink(InkContent { strokes }))
}

/// Picture `i`: one of its own without encoding each, since data after the end of a PNG is ignored.
fn picture(nb: &mut Notebook, assets: &mut MemoryAssetStore, png: &[u8], i: usize, size: Size) -> BlockContent {
  let mut bytes = png.to_vec();
  bytes.extend_from_slice(&(i as u64).to_le_bytes());
  let asset = nb.add_asset(assets.put(bytes), 0, "image/png".into(), None);
  BlockContent::Image(ImageContent {
    asset: Some(asset),
    size: Some(size),
    ..Default::default()
  })
}

pub fn paragraphs(n: usize) -> TextContent {
  let items = (0..n)
    .map(|i| {
      let text = testpdf::words(i as u64, 9).join(" ");
      TextItem::Paragraph(Paragraph {
        runs: vec![TextRun::plain(text)],
        ..Default::default()
      })
    })
    .collect();
  TextContent { items }
}

fn lecture(pages: usize) -> Vec<u8> {
  let pages: Vec<_> = (0..pages)
    .map(|p| {
      let lines: Vec<String> = (0..30)
        .map(|l| testpdf::words((p * 100 + l) as u64, 10).join(" "))
        .collect();
      testpdf::TestPage::a4(testpdf::text_lines("F1", &lines, 60.0, 780.0, 11.0))
    })
    .collect();
  testpdf::build(&pages)
}

fn picture_png() -> Vec<u8> {
  let (w, h) = PICTURE_PX;
  let img = image::GrayImage::from_fn(w, h, |x, y| {
    let text = y % 37 < 15 && (150..1090).contains(&x) && (x / 7 + y / 5) % 3 > 0;
    image::Luma([if text { 20 } else { 255 }])
  });
  let mut png = std::io::Cursor::new(Vec::new());
  img.write_to(&mut png, image::ImageFormat::Png).expect("png");
  png.into_inner()
}
