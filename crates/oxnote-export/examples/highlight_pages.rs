//! Pages with much highlighter ink as HTML: `cargo run --release -p oxnote-export --example highlight_pages -- [folder]`
//! prints how long the export takes and how large it is, and writes a page of overlaps into `folder` to look at in a
//! browser (M18-5).

use std::hint::black_box;
use std::path::Path;
use std::time::Instant;

use oxnote_core::{
  AssetId, Block, BlockContent, Color, ContentHash, ImageContent, InkContent, InkPoint, InkTool, Notebook, Page, Point,
  Size, Stroke, StrokeId,
};
use oxnote_export::page_html;

/// One white pixel.
const WHITE: &[u8] = &[
  0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0x0d, b'I', b'H', b'D', b'R', 0, 0, 0, 1, 0, 0, 0, 1, 8, 0,
  0, 0, 0, 0x3a, 0x7e, 0x9b, 0x55, 0, 0, 0, 0x0a, b'I', b'D', b'A', b'T', 0x78, 0x9c, 0x63, 0xf8, 0x0f, 0, 1, 1, 1, 0,
  0xb1, 0x38, 0xf6, 0x14, 0, 0, 0, 0, b'I', b'E', b'N', b'D', 0xae, 0x42, 0x60, 0x82,
];

fn line(tool: InkTool, (x0, y): (f32, f32), x1: f32) -> Stroke {
  let n = 20;
  let point = |i| InkPoint::new(x0 + (x1 - x0) * i as f32 / n as f32, y);
  Stroke {
    id: StrokeId::new(),
    tool,
    color: match tool {
      InkTool::Highlighter => Color::rgb(255, 230, 0),
      _ => Color::rgb(20, 40, 160),
    },
    width: if tool == InkTool::Highlighter { 14.0 } else { 1.5 },
    fit_to_curve: false,
    flat_ends: false,
    points: (0..=n).map(point).collect::<Vec<_>>().into(),
  }
}

fn ink(strokes: Vec<Stroke>) -> Block {
  Block::new(Point::ZERO, BlockContent::Ink(InkContent { strokes }))
}

fn picture(asset: AssetId, (x, y): (f32, f32), (w, h): (f32, f32)) -> Block {
  let content = ImageContent {
    asset: Some(asset),
    size: Some(Size::new(w, h)),
    ..Default::default()
  };
  Block::new(Point::new(x, y), BlockContent::Image(content))
}

/// Rows of ink: on the paper, across the edge of a picture, below it and on a second picture on the first one.
fn overlaps(asset: AssetId) -> Page {
  let mark = |x0: f32, y: f32, x1: f32| ink(vec![line(InkTool::Highlighter, (x0, y), x1)]);
  let mut page = Page::new("Overlaps");
  page.blocks = vec![
    mark(20.0, 30.0, 200.0),
    mark(100.0, 30.0, 300.0),
    mark(20.0, 130.0, 300.0),
    picture(asset, (150.0, 100.0), (300.0, 200.0)),
    mark(20.0, 170.0, 300.0),
    mark(100.0, 170.0, 400.0),
    mark(200.0, 220.0, 420.0),
    picture(asset, (300.0, 200.0), (200.0, 150.0)),
    mark(100.0, 260.0, 400.0),
    mark(250.0, 260.0, 560.0),
  ];
  page
}

/// `pictures` printouts one below the other with `strokes` highlighter strokes on them or beside, in blocks of `each`.
fn large(asset: AssetId, pictures: usize, strokes: usize, each: usize) -> Page {
  let mut page = Page::new("Large");
  let pages = pictures.max(20);
  page
    .blocks
    .extend((0..pictures).map(|i| picture(asset, (0.0, 850.0 * i as f32), (600.0, 840.0))));
  let mut all = (0..strokes).map(|i| {
    let tool = if i % 4 == 3 { InkTool::Pen } else { InkTool::Highlighter };
    let y = 850.0 * (i % pages) as f32 + 20.0 + (i / pages * 7 % 800) as f32;
    line(tool, (40.0 + (i % 7) as f32 * 80.0, y), 200.0 + (i % 7) as f32 * 80.0)
  });
  while page.blocks.len() < pictures + strokes.div_ceil(each) {
    page.blocks.push(ink(all.by_ref().take(each).collect()));
  }
  page
}

fn main() {
  let mut nb = Notebook::new("Highlighter");
  let hash = ContentHash::of(WHITE);
  let asset = nb.add_asset(hash, WHITE.len() as u64, "image/png".into(), None);
  println!("ms, medians of 9, and MB of HTML");
  for (pictures, strokes, each) in [
    (0, 8_000, 8_000),
    (0, 20_000, 20_000),
    (0, 20_000, 1),
    (100, 8_000, 8_000),
    (100, 20_000, 20_000),
    (100, 20_000, 1),
    (1_000, 20_000, 200),
  ] {
    let page = large(asset, pictures, strokes, each);
    let mut times: Vec<f64> = Vec::new();
    let mut len = 0;
    for _ in 0..9 {
      let start = Instant::now();
      len = black_box(page_html(&nb, &page, "assets/")).len();
      times.push(start.elapsed().as_secs_f64() * 1e3);
    }
    times.sort_by(f64::total_cmp);
    let mb = len as f64 / 1e6;
    println!(
      "{pictures:>5} pictures {strokes:>6} strokes, {each:>5} a block: {:8.2} {mb:7.2}",
      times[4]
    );
  }
  if let Some(folder) = std::env::args().nth(1) {
    let folder = Path::new(&folder);
    std::fs::create_dir_all(folder.join("assets")).expect("folder");
    let name = nb.asset(asset).expect("asset").stored_file_name();
    std::fs::write(folder.join("assets").join(name), WHITE).expect("asset");
    std::fs::write(
      folder.join("overlaps.html"),
      page_html(&nb, &overlaps(asset), "assets/"),
    )
    .expect("page");
  }
}
