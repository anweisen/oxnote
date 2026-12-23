//! Highlighter ink on the move over a plain page, a picture, a PDF page and much ink: to compare two builds.

use super::*;
use oxnote_core::{AssetStore, Block, BlockId, ImageContent, InkContent, PdfDocument, PdfPageContent, Size};

const FRAMES: usize = 120;
/// The fastest pass counts, as in `cases.rs`.
const PASSES: usize = 5;
/// `loaded` has a picture loaded on demand and pen ink only, `glass` a see-through picture on coloured paper.
const PAGES: [&str; 9] = [
  "plain",
  "picture",
  "pdf",
  "ink",
  "ink+picture",
  "loaded",
  "ink+loaded",
  "glass",
  "ink+glass",
];

struct Setup {
  name: &'static str,
  page: Page,
  nb: Notebook,
  store: MemoryAssetStore,
  file: Option<Box<dyn oxnote_pdf::PdfFile>>,
  ink: BlockId,
  strokes: Vec<Stroke>,
}

fn setup(name: &'static str) -> Setup {
  let mut nb = Notebook::new("bench");
  let mut store = MemoryAssetStore::new();
  let mut page = match name {
    name if name.starts_with("ink") => ink_page(LARGE_STROKES),
    _ => ink_page(300),
  };
  let mut file = None;
  let below = match name.trim_start_matches("ink+") {
    kind @ ("picture" | "loaded" | "glass") => {
      let img = image::GrayAlphaImage::from_fn(1240, 1754, |x, y| {
        let text = y % 37 < 15 && (150..1090).contains(&x) && (x / 7 + y / 5) % 3 > 0;
        let clear = kind == "glass" && !text;
        image::LumaA([if text { 20 } else { 255 }, if clear { 90 } else { 255 }])
      });
      let mut png = std::io::Cursor::new(Vec::new());
      img.write_to(&mut png, image::ImageFormat::Png).expect("png");
      let asset = nb.add_asset(store.put(png.into_inner()), 0, "image/png".into(), None);
      Some(BlockContent::Image(ImageContent {
        asset: Some(asset),
        size: Some(Size::new(595.0, 842.0)),
        ..Default::default()
      }))
    }
    "pdf" => {
      let bytes = oxnote_pdf::testpdf::lecture_v1();
      let pdf = oxnote_pdf::open(bytes.clone()).expect("pdf");
      let asset = nb.add_asset(store.put(bytes), 0, "application/pdf".into(), None);
      let doc = PdfDocument::new(asset, pdf.page_count());
      let content = PdfPageContent {
        page: doc.page_ref(0).expect("page"),
        size: Some(Size::new(595.0, 842.0)),
        preview: None,
        text: None,
      };
      nb.documents.push(doc);
      file = Some(pdf);
      Some(BlockContent::PdfPage(content))
    }
    _ => None,
  };
  if let Some(content) = below {
    page.blocks.insert(0, Block::new(Point::ZERO, content));
  }
  if name.ends_with("glass") {
    page.background = Some(oxnote_core::PageBackground {
      color: Some(Color::rgb(200, 220, 240)),
      lines: None,
    });
  }
  let mut strokes = highlighter_rows(0);
  if name.ends_with("loaded") {
    strokes.iter_mut().for_each(|s| s.tool = InkTool::Pen);
  }
  let ink = Block::new(
    Point::ZERO,
    BlockContent::Ink(InkContent {
      strokes: strokes.clone(),
    }),
  );
  let id = ink.id;
  page.blocks.push(ink);
  Setup {
    name,
    page,
    nb,
    store,
    file,
    ink: id,
    strokes,
  }
}

/// `--drags [page [action]]`: a page of [`PAGES`], action the start of a name below
pub(super) fn run(mut args: impl Iterator<Item = String>) {
  let only = args.next();
  let action = args.next().unwrap_or_default();
  for name in PAGES.into_iter().filter(|p| only.as_ref().is_none_or(|o| o == p)) {
    measure(&setup(name), &action);
  }
}

fn measure(s: &Setup, action: &str) {
  let (device, queue) = gpu();
  let target = target(&device);
  let wait = || drop(device.poll(wgpu::PollType::wait_indefinitely()));
  // the same work between any two frames: else the GPU clocks down after light ones, and the faster build looks slower
  let [from, to] = [wgpu::BufferUsages::COPY_SRC, wgpu::BufferUsages::COPY_DST].map(|usage| {
    device.create_buffer(&wgpu::BufferDescriptor {
      label: None,
      size: 32 << 20,
      usage,
      mapped_at_creation: false,
    })
  });
  let keep_busy = || {
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_buffer_to_buffer(&from, 0, &to, 0, 32 << 20);
    queue.submit([encoder.finish()]);
    wait();
  };
  let options = oxnote_canvas::CanvasOptions {
    async_images: s.name.ends_with("loaded"),
    ..Default::default()
  };
  let mut canvas = Canvas::with_options(&device, &queue, FORMAT, options);
  canvas.set_page(&device, &queue, &s.page, &s.nb, &s.store);
  for zoom in [0.5, 1.0] {
    let mut start = View::new(SIZE, 1.25);
    (start.zoom, start.origin) = (zoom, Point::new(-20.0, 0.0));
    let settle = |canvas: &mut Canvas, view: &View| {
      for _ in 0..40 {
        canvas.render(&device, &queue, &target, view);
        for r in canvas.take_image_requests() {
          let bytes = oxnote_core::AssetSource::asset_bytes(&s.store, &r.key.hash).expect("picture");
          let decoded = oxnote_canvas::decode_image(&bytes, r.key.max_side, r.srgb).expect("decoded");
          canvas.set_image(r.key, decoded);
        }
        for r in canvas.take_pdf_requests() {
          let request = oxnote_pdf::RenderRequest {
            scale: r.scale,
            region: Some(r.region),
            background: [255; 4],
          };
          let b = s.file.as_ref().expect("pdf").render(r.index, &request).expect("tile");
          canvas.set_pdf_tile(&device, &queue, r.key, (b.width, b.height), &b.rgba);
        }
      }
      wait();
    };
    let lifted = |strokes: &[Stroke]| -> Vec<_> { strokes.iter().map(|x| (s.ink, Point::ZERO, x.clone())).collect() };
    let actions = [
      "pan",
      "hover",
      "write",
      "pick up one",
      "drag one",
      "pick up all",
      "drag all",
    ];
    for what in actions.into_iter().filter(|a| a.starts_with(action)) {
      let some = lifted(if what.ends_with("all") {
        &s.strokes
      } else {
        &s.strokes[8..9]
      });
      let (renders, patches) = (canvas.page_renders(), canvas.page_patches());
      let mut passes = Vec::new();
      for _ in 0..PASSES {
        let mut view = start;
        settle(&mut canvas, &view);
        if what.starts_with("drag") {
          canvas.lift(&device, &queue, &some);
          canvas.render(&device, &queue, &target, &view);
          wait();
        }
        let mut points = Vec::new();
        let mut frames = Vec::new();
        for i in 0..if what.starts_with("pick") { FRAMES / 4 } else { FRAMES } {
          let step = i as f32;
          let at = Point::new(100.0 + step * 4.0, 200.0 + (step * 0.2).sin() * 40.0);
          keep_busy();
          let t = Instant::now();
          match what {
            "pan" => view.origin.y = step,
            "hover" => canvas.set_preview(Some(oxnote_canvas::Preview {
              tip: oxnote_ink::Tip::Lasso,
              at,
            })),
            "write" => {
              points.push(InkPoint::new(at.x, at.y));
              let stroke = Stroke {
                points: points.clone().into(),
                ..s.strokes[0].clone()
              };
              canvas.set_wet(&device, &queue, &[stroke]);
            }
            "drag one" | "drag all" => canvas.set_lift_offset(&queue, Point::new(step * 0.7, step * 0.4)),
            _ => canvas.lift(&device, &queue, &some),
          }
          canvas.render(&device, &queue, &target, &view);
          wait();
          frames.push(t.elapsed());
          if what.starts_with("pick") {
            canvas.unlift(&device, &queue, true);
            canvas.render(&device, &queue, &target, &view);
            wait();
          }
        }
        canvas.set_preview(None);
        canvas.set_wet(&device, &queue, &[]);
        canvas.unlift(&device, &queue, true);
        frames.sort();
        passes.push(frames);
      }
      passes.sort_by_key(|f| pct(f, 50));
      let f = &passes[0];
      println!(
        "{} {zoom} {what}: min {:.3} p50 {:.3} p95 {:.3} page drawn {} patched {}",
        s.name,
        ms(f[0]),
        ms(pct(f, 50)),
        ms(pct(f, 95)),
        (canvas.page_renders() - renders) / PASSES as u64,
        (canvas.page_patches() - patches) / PASSES as u64,
      );
    }
  }
}
