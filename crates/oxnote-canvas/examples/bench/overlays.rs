//! Frames that change only what lies above the page: the hovering tip, a lasso, a highlighter in progress. Then
//! scrolling, on a surface larger than what is shown of it.

use super::*;
use oxnote_canvas::{CanvasOptions, Preview};
use oxnote_core::{Block, ImageContent, Size};
use oxnote_ink::Tip;

const FRAMES: usize = 200;

/// `--overlays <display scale> [<.one or dir> <page number> [starting y in pt]]`
pub(super) fn run(mut args: impl Iterator<Item = String>) {
  let scale: f32 = args.next().expect("display scale").parse().expect("scale");
  if let Some(path) = args.next() {
    let index: usize = args.next().expect("page number").parse().expect("page number");
    let import = oxnote_import_one::import_path(path.as_ref()).expect("import");
    let page = import.notebook.pages().nth(index - 1).expect("page").clone();
    let y = args.next().map_or(0.0, |s| s.parse().expect("starting y in points"));
    measure(scale, y, page, import.notebook, import.assets);
  } else {
    let page = ink_page(LARGE_STROKES);
    measure(scale, 0.0, page, Notebook::new("bench"), MemoryAssetStore::default());
  }
}

fn measure(scale: f32, y: f32, mut page: Page, mut nb: Notebook, mut assets: MemoryAssetStore) {
  use oxnote_core::AssetStore;
  // a picture that never arrives
  let png = image::RgbaImage::from_pixel(8, 8, image::Rgba([200, 30, 30, 255]));
  let mut bytes = std::io::Cursor::new(Vec::new());
  png.write_to(&mut bytes, image::ImageFormat::Png).expect("png");
  let hash = assets.put(bytes.into_inner());
  let asset = nb.add_asset(hash, 0, "image/png".into(), None);
  let (device, queue) = gpu();
  let target = target(&device);
  for missing in [false, true] {
    if missing {
      page.blocks.push(Block::new(
        Point::new(20.0, y + 20.0),
        BlockContent::Image(ImageContent {
          asset: Some(asset),
          size: Some(Size::new(60.0, 60.0)),
          ..Default::default()
        }),
      ));
    }
    for zoom in [0.25, 0.5, 1.0] {
      let options = CanvasOptions {
        async_images: missing,
        ..Default::default()
      };
      let mut canvas = Canvas::with_options(&device, &queue, FORMAT, options);
      canvas.set_page(&device, &queue, &page, &nb, &assets);
      let mut view = View::new(SIZE, scale);
      view.zoom = zoom;
      view.origin = Point::new(0.0, y);
      for _ in 0..60 {
        canvas.render(&device, &queue, &target, &view);
      }
      let _ = device.poll(wgpu::PollType::wait_indefinitely());
      let label = if missing { "a picture missing" } else { "complete" };
      println!("zoom {zoom}, {label}");
      for what in ["hover", "lasso", "highlighter", "scroll", "scroll, half shown"] {
        canvas.set_shown((what == "scroll, half shown").then_some((SIZE.0 * 7 / 10, SIZE.1 * 7 / 10)));

        let renders = canvas.page_renders();
        let (mut cpu, mut all) = (Vec::new(), Vec::new());
        let mut points = Vec::new();
        for i in 0..FRAMES {
          let at = Point::new(300.0 + i as f32 * 4.0, 400.0 + (i as f32 * 0.2).sin() * 60.0);
          let t = Instant::now();
          if what.starts_with("scroll") {
            view.origin.y = y + (i + 1) as f32 * 6.0;
          } else if what == "hover" {
            canvas.set_preview(Some(Preview { tip: Tip::Lasso, at }));
          } else {
            let p = view.to_page(at);
            points.push(InkPoint::new(p.x, p.y));
            let highlighter = what == "highlighter";
            let stroke = Stroke {
              id: StrokeId::new(),
              tool: if highlighter {
                InkTool::Highlighter
              } else {
                InkTool::Pen
              },
              color: Color::rgb(255, 235, 0),
              width: if highlighter { 12.0 } else { 1.0 },
              fit_to_curve: false,
              flat_ends: false,
              points: points.clone().into(),
            };
            canvas.set_wet(&device, &queue, &[stroke]);
          }
          canvas.render(&device, &queue, &target, &view);
          cpu.push(t.elapsed());
          let _ = device.poll(wgpu::PollType::wait_indefinitely());
          all.push(t.elapsed());
        }
        canvas.set_preview(None);
        canvas.set_wet(&device, &queue, &[]);
        view.origin.y = y;
        cpu.sort();
        all.sort();
        println!(
          "  {what}: frame p50 {:.2} ms, p95 {:.2} ms, CPU p50 {:.2} ms, page drawn {} times in {FRAMES} frames",
          ms(pct(&all, 50)),
          ms(pct(&all, 95)),
          ms(pct(&cpu, 50)),
          canvas.page_renders() - renders,
        );
      }
    }
  }
}
