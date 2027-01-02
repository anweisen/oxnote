//! Golden-image tests: scenes built in code and pages from `testdata/`, rendered through `render_to_rgba` on Mesa's
//! software rasterizer (llvmpipe/lavapipe) and compared with PNGs in `tests/golden/` with a per-pixel tolerance.
//!
//! Without llvmpipe the tests skip, unless `OXNOTE_REQUIRE_GPU=1` (CI), which turns a missing adapter into a
//! failure. `OXNOTE_UPDATE_GOLDEN=1` rewrites the PNGs. On a mismatch, the actual image and a diff are written next
//! to the test binary's temp dir and the path is printed.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};

use oxnote_canvas::{BlockChange, Canvas, CanvasOptions, PlacedBlock, StrokeChange, View, render_to_rgba};
use oxnote_core::{
  Alignment, Anchor, AssetStore, Block, BlockContent, BlockId, Color, FileContent, ImageContent, InkContent, InkPoint,
  InkTool, LineSet, ListKind, ListMarker, MarginLine, MemoryAssetStore, Notebook, Page, PageBackground, PageResources,
  Paragraph, PdfDocument, PdfPageContent, Point, RuleLines, Section, SectionEntry, Size, Stroke, StrokeId, Table,
  TableCell, TableRow, Tag, TextContent, TextItem, TextRun, TextStyle,
};

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
/// A channel may differ by this much without counting as a mismatch.
const CHANNEL_TOLERANCE: u8 = 24;
/// Share of pixels allowed to exceed the channel tolerance.
const MAX_MISMATCH: f64 = 0.002;

struct Gpu {
  adapter: wgpu::Adapter,
  device: wgpu::Device,
  queue: wgpu::Queue,
}

/// One device for all tests, used by one test at a time: parallel llvmpipe devices crashed once in CI (SIGSEGV), and a
/// static is never torn down while other tests still run. A test with a device of its own takes the adapter from here:
/// creating or dropping an instance while others draw is the same race.
fn gpu() -> Option<MutexGuard<'static, Gpu>> {
  static GPU: OnceLock<Option<Mutex<Gpu>>> = OnceLock::new();
  let gpu = GPU.get_or_init(|| init_gpu().map(Mutex::new)).as_ref();
  let required = std::env::var("OXNOTE_REQUIRE_GPU").is_ok_and(|v| v == "1");
  assert!(
    gpu.is_some() || !required,
    "OXNOTE_REQUIRE_GPU=1 but no llvmpipe device"
  );
  Some(gpu?.lock().unwrap_or_else(|e| e.into_inner()))
}

fn init_gpu() -> Option<Gpu> {
  let required = std::env::var("OXNOTE_REQUIRE_GPU").is_ok_and(|v| v == "1");
  let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
    backends: wgpu::Backends::VULKAN,
    ..wgpu::InstanceDescriptor::new_without_display_handle()
  });
  let adapters = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN));
  let names: Vec<String> = adapters.iter().map(|a| a.get_info().name).collect();
  let Some(adapter) = adapters.into_iter().find(|a| a.get_info().driver == "llvmpipe") else {
    assert!(
      !required,
      "OXNOTE_REQUIRE_GPU=1 but no llvmpipe adapter (found {names:?})"
    );
    eprintln!("skipping golden test: no llvmpipe adapter (found {names:?})");
    return None;
  };
  let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()?;
  Some(Gpu { adapter, device, queue })
}

fn golden_dir() -> PathBuf {
  Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden")
}

fn render(gpu: &Gpu, page: &Page, nb: &Notebook, assets: &MemoryAssetStore, view: View) -> Vec<u8> {
  render_mode(gpu, page, nb, assets, view, false)
}

fn render_mode(
  gpu: &Gpu,
  page: &Page,
  nb: &Notebook,
  assets: &MemoryAssetStore,
  view: View,
  force_curves: bool,
) -> Vec<u8> {
  let mut canvas = Canvas::with_options(
    &gpu.device,
    &gpu.queue,
    FORMAT,
    CanvasOptions {
      force_curves,
      system_fonts: false,
      ..Default::default()
    },
  );
  canvas.set_page(&gpu.device, &gpu.queue, page, nb, assets);
  render_to_rgba(&gpu.device, &gpu.queue, &mut canvas, &view)
}

/// How far a render may be from its golden: a channel may differ by `channel` without counting, and `max_mismatch` is
/// the share of pixels allowed to exceed that.
#[derive(Clone, Copy, Debug)]
struct Tolerance {
  channel: u8,
  max_mismatch: f64,
}

const DEFAULT: Tolerance = Tolerance {
  channel: CHANNEL_TOLERANCE,
  max_mismatch: MAX_MISMATCH,
};

const WHITE: [u8; 4] = [255; 4];
/// The page header rule: its colour and top in page points (`header::RULE_COLOR`, `header::RULE_Y` in the canvas).
const RULE_COLOR: [u8; 3] = [138, 136, 134];
const RULE_Y: f32 = 43.5;

fn golden(name: &str) -> (PathBuf, image::RgbaImage) {
  let path = golden_dir().join(format!("{name}.png"));
  let img = image::open(&path).expect("read golden").into_rgba8();
  (path, img)
}

fn check_with(name: &str, size: (u32, u32), rgba: &[u8], tol: Tolerance) {
  let path = golden_dir().join(format!("{name}.png"));
  let actual = image::RgbaImage::from_raw(size.0, size.1, rgba.to_vec()).expect("image size");
  if std::env::var("OXNOTE_UPDATE_GOLDEN").is_ok_and(|v| v == "1") || !path.exists() {
    actual.save(&path).expect("write golden");
    eprintln!("wrote {}", path.display());
    return;
  }
  let (path, expected) = golden(name);
  assert_eq!(expected.dimensions(), actual.dimensions(), "{name}: size changed");
  let mut bad = 0usize;
  let mut diff = image::RgbaImage::new(size.0, size.1);
  for ((e, a), d) in expected.pixels().zip(actual.pixels()).zip(diff.pixels_mut()) {
    let m = e.0.iter().zip(a.0).map(|(x, y)| x.abs_diff(y)).max().unwrap_or(0);
    if m > tol.channel {
      bad += 1;
      *d = image::Rgba([255, 0, 0, 255]);
    } else {
      *d = image::Rgba([m.saturating_mul(4), m.saturating_mul(4), m.saturating_mul(4), 255]);
    }
  }
  let share = bad as f64 / (size.0 * size.1) as f64;
  eprintln!("{name}: real render mismatch {:.4} %", share * 100.0);
  if share > tol.max_mismatch {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    actual.save(dir.join(format!("{name}.actual.png"))).ok();
    diff.save(dir.join(format!("{name}.diff.png"))).ok();
    panic!(
      "{name}: {bad} pixels ({:.3} %) differ from {}; actual and diff in {}",
      share * 100.0,
      path.display(),
      dir.display()
    );
  }
}

/// Asserts that the comparison `check_with` applies would fail for a deliberately wrong render.
fn assert_rejected(name: &str, control: &str, size: (u32, u32), wrong: &[u8], tol: Tolerance) {
  let (_, expected) = golden(name);
  assert_eq!(expected.dimensions(), size, "{name}: size changed");
  let share = mismatch_with(expected.as_raw(), wrong, tol.channel);
  eprintln!("{name}: {control} control mismatch {:.4} %", share * 100.0);
  assert!(
    share > tol.max_mismatch,
    "{name}: the {control} control passes the golden comparison ({:.4} % <= {:.4} %)",
    share * 100.0,
    tol.max_mismatch * 100.0
  );
}

/// The golden comparison plus its negative controls: the render shifted, aliased and, for families with strokes or
/// rules, re-rendered with 1.5x stroke widths (`wider`) must all be rejected.
fn check_controls(name: &str, size: (u32, u32), rgba: &[u8], tol: Tolerance, wider: Option<&[u8]>) {
  check_with(name, size, rgba, tol);
  assert_rejected(name, "shifted", size, &shifted(rgba, size.0, size.1), tol);
  assert_rejected(name, "aliased", size, &aliased(rgba, size.0, size.1, WHITE), tol);
  if let Some(wider) = wider {
    assert_rejected(name, "1.5x width", size, wider, tol);
  }
}

/// The image moved 1 px right and 1 px down, repeating the top row and left column.
fn shifted(rgba: &[u8], w: u32, h: u32) -> Vec<u8> {
  let (w, h) = (w as usize, h as usize);
  let mut out = vec![0; w * h * 4];
  for y in 0..h {
    for x in 0..w {
      let s = (y.saturating_sub(1) * w + x.saturating_sub(1)) * 4;
      out[(y * w + x) * 4..][..4].copy_from_slice(&rgba[s..s + 4]);
    }
  }
  out
}

/// Every channel snapped to the background or fully away from it (threshold 128): edges without antialiasing.
fn aliased(rgba: &[u8], w: u32, h: u32, bg: [u8; 4]) -> Vec<u8> {
  assert_eq!(rgba.len(), (w * h * 4) as usize);
  rgba
    .chunks(4)
    .flat_map(|p| {
      std::array::from_fn::<u8, 4, _>(|c| match p[c].abs_diff(bg[c]) {
        d if d < 128 => bg[c],
        _ if bg[c] < 128 => 255,
        _ => 0,
      })
    })
    .collect()
}

/// The page header rule (the longest run of non-white pixels in the rows at `RULE_Y`) drawn `k` times as thick: the
/// canvas has no width input for it, so the wider variant is built from the coverage profile across the real rule.
fn widen_rule(rgba: &[u8], w: u32, h: u32, view: &View, k: f32) -> Vec<u8> {
  let color = RULE_COLOR;
  let near = view.to_px(Point::new(0.0, RULE_Y)).y as usize;
  let (w, h) = (w as usize, h as usize);
  let px = |x: usize, y: usize| &rgba[(y * w + x) * 4..][..4];
  let inked = |x: usize, y: usize| px(x, y)[..3].iter().any(|&c| c < 250);
  let (mut best, mut row, mut x0) = (0, 0, 0);
  for y in near.saturating_sub(2)..(near + 3).min(h) {
    let mut start = 0;
    for x in 0..=w {
      if x == w || !inked(x, y) {
        if x - start > best {
          (best, row, x0) = (x - start, y, start);
        }
        start = x + 1;
      }
    }
  }
  assert!(best > 100, "no header rule found");
  let (x1, mid) = (x0 + best, x0 + best / 2);
  let coverage = |y: usize| (255.0 - f32::from(px(mid, y)[1])) / (255.0 - f32::from(color[1]));
  let mut first = row;
  while first > 0 && coverage(first - 1) > 0.02 {
    first -= 1;
  }
  let mut last = row;
  while last + 1 < h && coverage(last + 1) > 0.02 {
    last += 1;
  }
  let total: f32 = (first..=last).map(|y| coverage(y).min(1.0)).sum();
  let top = first as f32 + 1.0 - coverage(first).min(1.0);
  let bottom = top + total * k;
  let mut out = rgba.to_vec();
  for y in first..(bottom.ceil() as usize).min(h) {
    let cov = ((y + 1) as f32).min(bottom) - (y as f32).max(top);
    for x in x0..x1 {
      for c in 0..3 {
        out[(y * w + x) * 4 + c] = (255.0 + (f32::from(color[c]) - 255.0) * cov.clamp(0.0, 1.0)).round() as u8;
      }
    }
  }
  out
}

/// A copy of `page` with every ink stroke `k` times as wide.
fn scale_strokes(page: &Page, k: f32) -> Page {
  let mut page = page.clone();
  for block in &mut page.blocks {
    if let BlockContent::Ink(ink) = &mut block.content {
      for s in &mut ink.strokes {
        s.width *= k;
      }
    }
  }
  page
}

fn view(size: (u32, u32), zoom: f32, origin: Point) -> View {
  View {
    zoom,
    origin,
    ..View::new(size, 1.0)
  }
}

fn stroke(tool: InkTool, color: Color, width: f32, points: Vec<InkPoint>) -> Stroke {
  Stroke {
    id: StrokeId::new(),
    tool,
    color,
    width,
    fit_to_curve: false,
    flat_ends: false,
    points: points.into(),
  }
}

fn wave(x0: f32, y0: f32, n: usize, pressure: bool) -> Vec<InkPoint> {
  (0..n)
    .map(|i| {
      let t = i as f32 / (n - 1) as f32;
      let (x, y) = (x0 + t * 160.0, y0 + (t * 12.0).sin() * 12.0);
      if pressure {
        InkPoint::with_pressure(x, y, (t * std::f32::consts::PI).sin())
      } else {
        InkPoint::new(x, y)
      }
    })
    .collect()
}

fn page(blocks: Vec<Block>) -> Page {
  Page {
    id: oxnote_core::PageId::new(),
    title: String::new(),
    level: 0,
    created_ms: None,
    modified_ms: None,
    author: None,
    background: None,
    blocks,
  }
}

fn run(text: &str, f: impl FnOnce(&mut TextStyle)) -> TextRun {
  let mut r = TextRun::plain(text);
  f(&mut r.style);
  r
}

fn para(runs: Vec<TextRun>) -> Paragraph {
  Paragraph {
    runs,
    ..Default::default()
  }
}

fn text_block(x: f32, y: f32, width: f32, items: Vec<TextItem>) -> Block {
  let mut b = Block::new(Point::new(x, y), BlockContent::Text(TextContent { items }));
  b.size = Some(Size::new(width, 0.0));
  b
}

/// A 64x48 gradient with a transparent corner.
fn test_png() -> Vec<u8> {
  gradient_png(1)
}

/// The same `times` as large, in finer steps.
fn gradient_png(times: u32) -> Vec<u8> {
  let img = image::RgbaImage::from_fn(64 * times, 48 * times, |x, y| {
    let a = if x > 48 * times && y < 12 * times { 0 } else { 255 };
    image::Rgba([(x * 4 / times) as u8, (y * 5 / times) as u8, 160, a])
  });
  let mut out = Vec::new();
  img
    .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
    .unwrap();
  out
}

fn add_png(nb: &mut Notebook, store: &mut MemoryAssetStore) -> oxnote_core::AssetId {
  add_picture(nb, store, test_png())
}

fn add_picture(nb: &mut Notebook, store: &mut MemoryAssetStore, data: Vec<u8>) -> oxnote_core::AssetId {
  let size = data.len() as u64;
  let hash = store.put(data);
  nb.add_asset(hash, size, "image/png".into(), Some("test.png".into()))
}

#[test]
fn ink() {
  let Some(gpu) = gpu() else { return };
  let ink = InkContent {
    strokes: vec![
      stroke(
        InkTool::Highlighter,
        Color::rgb(255, 230, 0),
        14.0,
        wave(10.0, 30.0, 40, false),
      ),
      stroke(
        InkTool::Highlighter,
        Color::rgb(255, 230, 0),
        14.0,
        wave(40.0, 40.0, 40, false),
      ),
      stroke(InkTool::Pen, Color::rgb(20, 40, 160), 5.0, wave(10.0, 30.0, 60, true)),
      stroke(InkTool::Pen, Color::rgb(200, 30, 30), 1.0, wave(10.0, 70.0, 30, false)),
      stroke(
        InkTool::Pencil,
        Color::rgb(60, 60, 60),
        0.3,
        wave(10.0, 95.0, 30, false),
      ),
      stroke(
        InkTool::Pen,
        Color::rgb(0, 120, 0),
        8.0,
        vec![InkPoint::new(190.0, 20.0)],
      ),
      stroke(
        InkTool::Pen,
        Color::rgba(0, 0, 0, 128),
        3.0,
        vec![InkPoint::new(180.0, 40.0), InkPoint::new(180.0, 110.0)],
      ),
    ],
  };
  let p = page(vec![Block::new(Point::new(10.0, 10.0), BlockContent::Ink(ink))]);
  let size = (320, 200);
  let rgba = render(
    &gpu,
    &p,
    &Notebook::new("t"),
    &MemoryAssetStore::new(),
    view(size, 1.0, Point::ZERO),
  );
  let wider = render(
    &gpu,
    &scale_strokes(&p, 1.5),
    &Notebook::new("t"),
    &MemoryAssetStore::new(),
    view(size, 1.0, Point::ZERO),
  );
  check_controls("ink", size, &rgba, DEFAULT, Some(&wider));
}

/// Largest allowed spread of the alpha sampled along a stroke's centre line (spec M9-3).
const EVEN_ALPHA: f32 = 0.03;

/// Ink alpha of a pixel of black ink on white.
fn ink_alpha(rgba: &[u8], w: u32, x: u32, y: u32) -> f32 {
  let p = &rgba[((y * w + x) * 4) as usize..][..3];
  1.0 - p.iter().map(|&c| f32::from(c)).sum::<f32>() / (3.0 * 255.0)
}

fn assert_even(name: &str, samples: &[f32]) {
  let min = samples.iter().copied().fold(f32::INFINITY, f32::min);
  let max = samples.iter().copied().fold(f32::NEG_INFINITY, f32::max);
  eprintln!(
    "{name}: centre-line alpha {min:.3}..{max:.3} over {} samples",
    samples.len()
  );
  assert!(
    max - min <= EVEN_ALPHA,
    "{name}: centre-line alpha varies by {:.3} ({min:.3}..{max:.3}), more than {EVEN_ALPHA}",
    max - min
  );
}

/// Points along `y(x)` from `x0` to `x1` with a spacing that changes along the stroke, like a pen speeding up.
fn uneven_points(x0: f32, x1: f32, spacing: (f32, f32), y: impl Fn(f32) -> f32) -> Vec<InkPoint> {
  let (mut x, mut i, mut out) = (x0, 0.0f32, Vec::new());
  while x <= x1 {
    out.push(InkPoint::new(x, y(x)));
    x += spacing.0 + (spacing.1 - spacing.0) * (0.5 + 0.5 * (i * 0.7).sin());
    i += 1.0;
  }
  out
}

fn thin_stroke_page() -> (Page, (u32, u32), View) {
  let curve = |x: f32| 100.0 + 12.0 * (x / 100.0).sin();
  let ink = InkContent {
    strokes: vec![stroke(
      InkTool::Pen,
      Color::BLACK,
      1.0,
      uneven_points(20.0, 1620.0, (1.0, 5.0), curve),
    )],
  };
  let p = page(vec![Block::new(Point::ZERO, BlockContent::Ink(ink))]);
  let size = (560, 48);
  (p, size, view(size, 0.25, Point::new(0.0, 40.0)))
}

fn translucent_curve(x: f32) -> f32 {
  40.0 + 15.0 * (x / 40.0).sin()
}

fn translucent_stroke_page() -> (Page, (u32, u32), View) {
  let ink = InkContent {
    strokes: vec![stroke(
      InkTool::Pen,
      Color::rgba(0, 0, 0, 128),
      6.0,
      uneven_points(20.0, 420.0, (1.5, 4.5), translucent_curve),
    )],
  };
  let p = page(vec![Block::new(Point::ZERO, BlockContent::Ink(ink))]);
  let size = (580, 110);
  (p, size, view(size, 1.0, Point::ZERO))
}

/// A long thin pen stroke at 25 % zoom (thinner than a pixel, so drawn as a faded hairline): every column across it
/// must carry the same ink. The sample per column is the alpha summed across the line, scaled by the cosine of the
/// curve's slope, which for an even line equals its peak alpha wherever the centre falls between pixels.
#[test]
fn thin_stroke_even_at_low_zoom() {
  let Some(gpu) = gpu() else { return };
  let slope = |x: f32| 0.12 * (x / 100.0).cos();
  let (p, size, v) = thin_stroke_page();
  let rgba = render(&gpu, &p, &Notebook::new("t"), &MemoryAssetStore::new(), v);
  let samples: Vec<f32> = (0..size.0)
    .filter_map(|px| {
      let x = v.to_page(Point::new(px as f32 + 0.5, 0.0)).x;
      (60.0..1580.0).contains(&x).then(|| {
        let sum: f32 = (0..size.1).map(|py| ink_alpha(&rgba, size.0, px, py)).sum();
        sum / (1.0 + slope(x) * slope(x)).sqrt()
      })
    })
    .collect();
  assert_even("thin_stroke", &samples);
  check_with("thin_stroke", size, &rgba, DEFAULT);
}

/// A wide 50 %-alpha pen stroke at 100 %: the pixel on the centre line is fully covered, so its alpha must be the
/// pen's alpha everywhere, also where segments of the stroke meet.
#[test]
fn translucent_stroke_even() {
  let Some(gpu) = gpu() else { return };
  let curve = translucent_curve;
  let (p, size, v) = translucent_stroke_page();
  let rgba = render(&gpu, &p, &Notebook::new("t"), &MemoryAssetStore::new(), v);
  let samples: Vec<f32> = (0..size.0)
    .filter_map(|px| {
      let x = v.to_page(Point::new(px as f32 + 0.5, 0.0)).x;
      (30.0..410.0).contains(&x).then(|| {
        let py = v.to_px(Point::new(x, curve(x))).y.floor() as u32;
        ink_alpha(&rgba, size.0, px, py)
      })
    })
    .collect();
  assert_even("translucent_stroke", &samples);
  check_controls("translucent_stroke", size, &rgba, DEFAULT, None);
}

/// Strokes with nothing to join (one point, repeated points, zero width) at a zoom where they take the per-stroke
/// coverage path: they draw like a single dot, or a faint hairline, and never a NaN-coloured or missing pixel.
#[test]
fn degenerate_strokes() {
  let Some(gpu) = gpu() else { return };
  // positions on whole pixels (3 pt = 4 px), so equal dots give equal pixels
  let at = |x: f32, n: usize| vec![InkPoint::new(x, 21.0); n];
  let ink = InkContent {
    strokes: vec![
      stroke(InkTool::Pen, Color::BLACK, 1.2, at(12.0, 1)),
      stroke(InkTool::Pen, Color::BLACK, 1.2, at(30.0, 2)),
      stroke(InkTool::Pen, Color::BLACK, 1.2, at(48.0, 4)),
      stroke(InkTool::Pen, Color::rgba(0, 0, 0, 128), 6.0, at(72.0, 1)),
      stroke(InkTool::Pen, Color::rgba(0, 0, 0, 128), 6.0, at(90.0, 4)),
      stroke(
        InkTool::Pen,
        Color::BLACK,
        0.0,
        vec![
          InkPoint::new(110.0, 10.0),
          InkPoint::new(115.0, 30.0),
          InkPoint::new(120.0, 10.0),
        ],
      ),
    ],
  };
  let p = page(vec![Block::new(Point::ZERO, BlockContent::Ink(ink))]);
  let size = (180, 40);
  let v = view(size, 1.0, Point::ZERO);
  let rgba = render(&gpu, &p, &Notebook::new("t"), &MemoryAssetStore::new(), v);
  let region = |x: f32| -> Vec<u8> {
    let c = v.to_px(Point::new(x, 21.0));
    let (x0, y0) = (c.x as u32 - 8, c.y as u32 - 8);
    (y0..y0 + 16)
      .flat_map(|y| rgba[((y * size.0 + x0) * 4) as usize..][..64].to_vec())
      .collect()
  };
  let dot = region(12.0);
  assert!(dot.iter().any(|&c| c < 128), "the one-point stroke draws a dot");
  assert_eq!(region(30.0), dot, "two identical points draw the same dot");
  assert_eq!(region(48.0), dot, "four identical points draw the same dot");
  let translucent = region(72.0);
  let centre = v.to_px(Point::new(72.0, 21.0));
  assert!((ink_alpha(&rgba, size.0, centre.x as u32, centre.y as u32) - 0.502).abs() < 0.01);
  assert_eq!(region(90.0), translucent, "repeated translucent points blend once");
  let zero: Vec<u8> = (0..size.1)
    .flat_map(|y| {
      let x0 = v.to_px(Point::new(105.0, 0.0)).x as u32;
      rgba[((y * size.0 + x0) * 4) as usize..][..(25.0 * v.px_per_pt()) as usize * 4].to_vec()
    })
    .collect();
  // radius() keeps 0.01 pt, so this is a hairline faded to under 3 % alpha
  assert!(
    zero.iter().all(|&c| c >= 245),
    "a zero-width stroke draws at most a faint hairline"
  );
}

/// Highlighters keep their own layer with max blending, so their look does not change with per-stroke coverage:
/// the golden was rendered before it existed.
#[test]
fn highlighter_unchanged() {
  let Some(gpu) = gpu() else { return };
  let hl = |w: f32, pts| stroke(InkTool::Highlighter, Color::rgb(255, 230, 0), w, pts);
  let ink = InkContent {
    strokes: vec![
      hl(
        14.0,
        uneven_points(20.0, 220.0, (1.0, 5.0), |x| 30.0 + 12.0 * (x / 30.0).sin()),
      ),
      hl(
        1.0,
        uneven_points(20.0, 220.0, (1.0, 5.0), |x| 60.0 + 12.0 * (x / 30.0).sin()),
      ),
      hl(10.0, vec![InkPoint::new(100.0, 20.0), InkPoint::new(100.0, 70.0)]),
    ],
  };
  let p = page(vec![Block::new(Point::ZERO, BlockContent::Ink(ink))]);
  let size = (320, 110);
  let rgba = render(
    &gpu,
    &p,
    &Notebook::new("t"),
    &MemoryAssetStore::new(),
    view(size, 1.0, Point::ZERO),
  );
  check_with(
    "highlighter",
    size,
    &rgba,
    Tolerance {
      channel: 1,
      max_mismatch: 0.0,
    },
  );
}

#[test]
fn rich_text() {
  let Some(gpu) = gpu() else { return };
  let bullet = |level: u8, text: &str| {
    TextItem::Paragraph(Paragraph {
      level,
      list: Some(ListMarker {
        kind: ListKind::Bullet,
        format: None,
        start: None,
      }),
      ..para(vec![TextRun::plain(text)])
    })
  };
  let numbered = |text: &str| {
    TextItem::Paragraph(Paragraph {
      list: Some(ListMarker {
        kind: ListKind::Ordered,
        format: None,
        start: None,
      }),
      ..para(vec![TextRun::plain(text)])
    })
  };
  let items = vec![
    TextItem::Paragraph(para(vec![run("Heading", |s| {
      s.size = Some(18.0);
      s.bold = true;
    })])),
    TextItem::Paragraph(para(vec![
      TextRun::plain("Plain, "),
      run("bold", |s| s.bold = true),
      TextRun::plain(", "),
      run("italic", |s| s.italic = true),
      TextRun::plain(", "),
      run("underlined", |s| s.underline = true),
      TextRun::plain(", "),
      run("struck", |s| s.strikethrough = true),
      TextRun::plain(", "),
      run("red", |s| s.color = Some(Color::rgb(220, 0, 0))),
      TextRun::plain(" and "),
      run("highlighted", |s| s.highlight = Some(Color::rgb(255, 240, 0))),
      TextRun::plain(" text that wraps at the block width, with a "),
      TextRun {
        link: Some("https://example.com".into()),
        ..TextRun::plain("link")
      },
      TextRun::plain("."),
    ])),
    bullet(0, "First bullet"),
    bullet(1, "Nested bullet"),
    numbered("One"),
    numbered("Two"),
    TextItem::Paragraph(Paragraph {
      tags: vec![Tag {
        label: "To Do".into(),
        checked: Some(true),
      }],
      ..para(vec![TextRun::plain("Done task")])
    }),
    TextItem::Paragraph(Paragraph {
      tags: vec![
        Tag {
          label: "To Do".into(),
          checked: Some(false),
        },
        Tag {
          label: "Important".into(),
          checked: None,
        },
      ],
      ..para(vec![TextRun::plain("Open, important task")])
    }),
    TextItem::Paragraph(Paragraph {
      alignment: Alignment::Center,
      ..para(vec![TextRun::plain("centred")])
    }),
  ];
  let p = page(vec![text_block(10.0, 10.0, 260.0, items)]);
  let size = (400, 420);
  let rgba = render(
    &gpu,
    &p,
    &Notebook::new("t"),
    &MemoryAssetStore::new(),
    view(size, 1.0, Point::ZERO),
  );
  check_controls("rich_text", size, &rgba, DEFAULT, None);
}

#[test]
fn table() {
  let Some(gpu) = gpu() else { return };
  let cell = |text: &str, bg: Option<Color>| TableCell {
    items: vec![TextItem::Paragraph(para(vec![TextRun::plain(text)]))],
    background: bg,
    ..Default::default()
  };
  let table = Table {
    borders: true,
    column_widths: vec![70.0, 140.0],
    rows: vec![
      TableRow {
        cells: vec![
          cell("Name", Some(Color::rgb(220, 230, 245))),
          cell("Value", Some(Color::rgb(220, 230, 245))),
        ],
        ..Default::default()
      },
      TableRow {
        cells: vec![
          cell("alpha", None),
          cell("a longer cell that wraps onto two lines", None),
        ],
        ..Default::default()
      },
      TableRow {
        cells: vec![cell("beta", None), cell("2", Some(Color::rgb(255, 235, 235)))],
        ..Default::default()
      },
    ],
    ..Default::default()
  };
  let items = vec![
    TextItem::Paragraph(para(vec![TextRun::plain("Above the table")])),
    TextItem::Table(table),
    TextItem::Paragraph(para(vec![TextRun::plain("Below the table")])),
  ];
  let p = page(vec![text_block(10.0, 10.0, 240.0, items)]);
  let size = (360, 220);
  let rgba = render(
    &gpu,
    &p,
    &Notebook::new("t"),
    &MemoryAssetStore::new(),
    view(size, 1.0, Point::ZERO),
  );
  check_controls("table", size, &rgba, DEFAULT, None);
}

#[test]
fn images_files_pdf() {
  let Some(gpu) = gpu() else { return };
  let mut nb = Notebook::new("t");
  let mut store = MemoryAssetStore::new();
  let png = add_png(&mut nb, &mut store);
  let missing = nb.add_asset(oxnote_core::ContentHash::of(b"gone"), 4, "image/png".into(), None);
  let pdf_asset = nb.add_asset(oxnote_core::ContentHash::of(b"%PDF"), 4, "application/pdf".into(), None);
  let doc = PdfDocument::new(pdf_asset, 2);
  let (page0, page1) = (doc.page_ref(0).unwrap(), doc.page_ref(1).unwrap());
  nb.documents.push(doc);
  let image = |asset, size| {
    BlockContent::Image(ImageContent {
      asset: Some(asset),
      size,
      ..Default::default()
    })
  };
  let pdf = |page, preview| {
    BlockContent::PdfPage(PdfPageContent {
      page,
      size: Some(Size::new(85.0, 110.0)),
      preview,
      text: None,
    })
  };
  let p = page(vec![
    Block::new(Point::new(10.0, 10.0), image(png, None)),
    Block::new(Point::new(70.0, 10.0), image(png, Some(Size::new(96.0, 36.0)))),
    Block::new(Point::new(180.0, 10.0), image(missing, Some(Size::new(48.0, 36.0)))),
    Block::new(
      Point::new(10.0, 60.0),
      BlockContent::File(FileContent {
        asset: None,
        file_name: "lecture notes.pdf".into(),
      }),
    ),
    Block::new(Point::new(10.0, 100.0), pdf(page0, Some(png))),
    Block::new(Point::new(110.0, 100.0), pdf(page1, None)),
  ]);
  let size = (340, 320);
  let rgba = render(&gpu, &p, &nb, &store, view(size, 1.0, Point::ZERO));
  check_controls("images_files_pdf", size, &rgba, DEFAULT, None);
}

#[test]
fn anchored_and_zoomed() {
  let Some(gpu) = gpu() else { return };
  let mut nb = Notebook::new("t");
  let pdf_asset = nb.add_asset(oxnote_core::ContentHash::of(b"%PDF"), 4, "application/pdf".into(), None);
  let doc = PdfDocument::new(pdf_asset, 1);
  let page_ref = doc.page_ref(0).unwrap();
  nb.documents.push(doc);
  let pdf = Block::new(
    Point::new(40.0, 30.0),
    BlockContent::PdfPage(PdfPageContent {
      page: page_ref,
      size: Some(Size::new(120.0, 90.0)),
      preview: None,
      text: None,
    }),
  );
  let mut ink = Block::new(
    Point::new(10.0, 40.0),
    BlockContent::Ink(InkContent {
      strokes: vec![stroke(
        InkTool::Pen,
        Color::rgb(200, 0, 0),
        2.0,
        wave(0.0, 0.0, 30, true),
      )],
    }),
  );
  ink.anchor = Some(Anchor::PdfPage { page: page_ref });
  let mut note = text_block(
    0.0,
    95.0,
    120.0,
    vec![TextItem::Paragraph(para(vec![TextRun::plain("anchored below")]))],
  );
  note.anchor = Some(Anchor::Block { block: pdf.id });
  let p = page(vec![pdf, ink, note]);
  let size = (300, 260);
  let rgba = render(
    &gpu,
    &p,
    &nb,
    &MemoryAssetStore::new(),
    view(size, 2.0, Point::new(25.0, 20.0)),
  );
  let wider = render(
    &gpu,
    &scale_strokes(&p, 1.5),
    &nb,
    &MemoryAssetStore::new(),
    view(size, 2.0, Point::new(25.0, 20.0)),
  );
  check_controls("anchored_zoomed", size, &rgba, DEFAULT, Some(&wider));
}

fn fixture(path: &str) -> (Notebook, MemoryAssetStore) {
  let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(path);
  let import = oxnote_import_one::import_path(&path).expect("import fixture");
  (import.notebook, import.assets)
}

fn first_page(nb: &Notebook) -> &Page {
  nb.entries
    .iter()
    .find_map(|e| match e {
      SectionEntry::Section(Section { pages, .. }) => pages.first(),
      SectionEntry::Group(_) => None,
    })
    .expect("a page")
}

#[test]
fn fixture_page() {
  let Some(gpu) = gpu() else { return };
  let (nb, assets) = fixture("testdata/onenote-rs/New Section 1.one");
  let page = first_page(&nb);
  let mut canvas = Canvas::with_options(
    &gpu.device,
    &gpu.queue,
    FORMAT,
    CanvasOptions {
      system_fonts: false,
      ..Default::default()
    },
  );
  canvas.set_page(&gpu.device, &gpu.queue, page, &nb, &assets);
  let size = (480, 960);
  let mut v = View::new(size, 1.0);
  v.fit_width(canvas.page_bounds().expect("bounds"), 12.0);
  let rgba = render_to_rgba(&gpu.device, &gpu.queue, &mut canvas, &v);
  canvas.set_page(&gpu.device, &gpu.queue, &scale_strokes(page, 1.5), &nb, &assets);
  let wider = render_to_rgba(&gpu.device, &gpu.queue, &mut canvas, &v);
  let wider = widen_rule(&wider, size.0, size.1, &v, 1.5);
  // the header rule is about 150 of 460800 px here: under the default share, a 1.5x rule would pass
  let tol = Tolerance {
    max_mismatch: 0.00015,
    ..DEFAULT
  };
  check_controls("fixture_new_section_1", size, &rgba, tol, Some(&wider));
}

#[test]
fn srgb_and_bgra_targets_match() {
  let Some(gpu) = gpu() else { return };
  let p = page(vec![text_block(
    5.0,
    5.0,
    150.0,
    vec![TextItem::Paragraph(para(vec![run("sRGB            .", |s| {
      s.highlight = Some(Color::rgb(120, 200, 255))
    })]))],
  )]);
  let size = (160, 40);
  let nb = Notebook::new("t");
  let assets = MemoryAssetStore::new();
  let mut out = Vec::new();
  for format in [wgpu::TextureFormat::Rgba8Unorm, wgpu::TextureFormat::Bgra8UnormSrgb] {
    let mut canvas = Canvas::with_options(
      &gpu.device,
      &gpu.queue,
      format,
      CanvasOptions {
        system_fonts: false,
        ..Default::default()
      },
    );
    canvas.set_page(&gpu.device, &gpu.queue, &p, &nb, &assets);
    out.push(render_to_rgba(
      &gpu.device,
      &gpu.queue,
      &mut canvas,
      &view(size, 1.0, Point::ZERO),
    ));
  }
  // the highlight colour survives the sRGB round trip; text edges blend differently (linear vs sRGB space)
  let px = |buf: &[u8]| buf[(15 * size.0 as usize + 55) * 4..][..4].to_vec();
  let (a, b) = (px(&out[0]), px(&out[1]));
  assert!(a.iter().zip(&b).all(|(x, y)| x.abs_diff(*y) <= 2), "{a:?} vs {b:?}");
}

/// A picture that is read back is the cached page itself while nothing lies above it: the same pixels as drawn onto a
/// target, in both orders, also with highlighter ink, from the cache and after the view grew.
#[test]
fn a_bare_page_is_read_back_without_drawing_it_again() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut nb, mut store) = (Notebook::new("t"), MemoryAssetStore::new());
  let png = add_png(&mut nb, &mut store);
  let line = |tool, color, y| {
    let points = vec![InkPoint::new(5.0, y), InkPoint::new(150.0, y + 20.0)];
    stroke(tool, color, 6.0, points)
  };
  let p = page(vec![
    Block::new(
      Point::new(10.0, 10.0),
      BlockContent::Image(ImageContent {
        asset: Some(png),
        ..Default::default()
      }),
    ),
    Block::new(
      Point::ZERO,
      BlockContent::Ink(InkContent {
        strokes: vec![
          line(InkTool::Pen, Color::rgb(200, 30, 10), 20.0),
          line(InkTool::Highlighter, Color::rgb(20, 120, 250), 30.0),
        ],
      }),
    ),
  ]);
  let options = CanvasOptions {
    system_fonts: false,
    ..Default::default()
  };
  let mut canvas = Canvas::with_options(d, q, FORMAT, options);
  canvas.set_page(d, q, &p, &nb, &store);
  // off the page, and yet above it
  let far = oxnote_canvas::Preview {
    tip: ink_tip(InkTool::Pen, Color::BLACK, 2.0),
    at: Point::new(-500.0, -500.0),
  };
  for (size, warmed) in [((120, 80), 1), ((170, 90), 2), ((100, 90), 3), ((120, 80), 3)] {
    let v = view(size, 1.0, Point::ZERO);
    let before = canvas.composites();
    let bare = oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
    let mut bgra = oxnote_canvas::render_step_to_bgra(d, q, &mut canvas, &v);
    assert_eq!(canvas.composites(), before, "nothing above it at {size:?}");
    assert_eq!(canvas.warmed(), warmed, "once for each size, {size:?}");
    bgra.as_chunks_mut::<4>().0.iter_mut().for_each(|px| px.swap(0, 2));
    assert!(bare == bgra, "the order at {size:?}");
    assert!(
      bare.as_chunks::<4>().0.iter().any(|px| px[0] != px[2]),
      "the order shows"
    );
    canvas.set_preview(Some(far));
    let drawn = oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
    assert_eq!(canvas.composites(), before + 1, "the preview is drawn");
    assert!(drawn == bare, "the same picture at {size:?}");
    canvas.set_preview(None);
  }
  // drawn at once at a new size: nothing is left to make ready
  canvas.set_preview(Some(far));
  let v = view((130, 90), 1.0, Point::ZERO);
  oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
  canvas.set_preview(None);
  oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
  assert_eq!(canvas.warmed(), 3);
}

#[test]
fn prepared_on_a_worker_thread_matches_set_page() {
  fn send<T: Send>(_: &T) {}
  let Some(gpu) = gpu() else { return };
  let mut nb = Notebook::new("t");
  let mut store = MemoryAssetStore::new();
  let png = add_png(&mut nb, &mut store);
  let p = page(vec![
    Block::new(
      Point::new(10.0, 10.0),
      BlockContent::Image(ImageContent {
        asset: Some(png),
        ..Default::default()
      }),
    ),
    text_block(
      10.0,
      70.0,
      150.0,
      vec![TextItem::Paragraph(para(vec![TextRun::plain("shaped elsewhere")]))],
    ),
  ]);
  let size = (180, 100);
  let v = view(size, 1.0, Point::ZERO);
  let direct = render(&gpu, &p, &nb, &store, v);

  let mut canvas = Canvas::with_options(
    &gpu.device,
    &gpu.queue,
    FORMAT,
    CanvasOptions {
      system_fonts: false,
      ..Default::default()
    },
  );
  let mut preparer = canvas.preparer();
  send(&preparer);
  let prepared = std::thread::scope(|s| s.spawn(|| preparer.prepare(&p, &nb, &store)).join().unwrap());
  send(&prepared);
  let bounds = prepared.bounds();
  canvas.set_prepared(&gpu.device, &gpu.queue, prepared);
  assert_eq!(canvas.page_bounds(), bounds);
  assert!(direct == render_to_rgba(&gpu.device, &gpu.queue, &mut canvas, &v));
}

#[test]
fn sub_superscript() {
  let Some(gpu) = gpu() else { return };
  let sup = |t: &str| run(t, |s| s.superscript = true);
  let sub = |t: &str| run(t, |s| s.subscript = true);
  let items = vec![
    TextItem::Paragraph(para(vec![
      TextRun::plain("E = mc"),
      sup("2"),
      TextRun::plain(", H"),
      sub("2"),
      TextRun::plain("O, x"),
      sub("i"),
      sup("n+1"),
      TextRun::plain(" and 1"),
      sup("st"),
      TextRun::plain(" place"),
    ])),
    TextItem::Paragraph(para(vec![
      run("Large ", |s| s.size = Some(20.0)),
      run("a", |s| {
        s.size = Some(20.0);
        s.color = Some(Color::rgb(200, 0, 0));
        s.superscript = true;
      }),
      run(" b", |s| s.size = Some(20.0)),
      run("k", |s| {
        s.size = Some(20.0);
        s.subscript = true;
        s.underline = true;
      }),
    ])),
  ];
  let p = page(vec![text_block(10.0, 10.0, 260.0, items)]);
  let size = (560, 140);
  let rgba = render(
    &gpu,
    &p,
    &Notebook::new("t"),
    &MemoryAssetStore::new(),
    view(size, 2.0, Point::ZERO),
  );
  check_controls("sub_superscript", size, &rgba, DEFAULT, None);
}

/// A red disc on transparent black with a half-transparent band, as a 32x32 PNG.
fn disc_png() -> Vec<u8> {
  let img = image::RgbaImage::from_fn(32, 32, |x, y| {
    let d = ((x as f32 - 15.5).powi(2) + (y as f32 - 15.5).powi(2)).sqrt();
    match d {
      d if d < 9.0 => image::Rgba([255, 20, 20, 255]),
      d if d < 13.0 => image::Rgba([255, 20, 20, 128]),
      _ => image::Rgba([0, 0, 0, 0]),
    }
  });
  let mut out = Vec::new();
  img
    .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
    .unwrap();
  out
}

#[test]
fn transparent_image_edges() {
  let Some(gpu) = gpu() else { return };
  let mut nb = Notebook::new("t");
  let mut store = MemoryAssetStore::new();
  let data = disc_png();
  let len = data.len() as u64;
  let disc = nb.add_asset(store.put(data), len, "image/png".into(), None);
  let image = |x: f32, side: f32| {
    Block::new(
      Point::new(x, 10.0),
      BlockContent::Image(ImageContent {
        asset: Some(disc),
        size: Some(Size::new(side, side)),
        ..Default::default()
      }),
    )
  };
  // magnified (bilinear between opaque and transparent texels) and minified (mips)
  let p = page(vec![image(10.0, 120.0), image(140.0, 12.0)]);
  let size = (220, 140);
  for format in [FORMAT, wgpu::TextureFormat::Rgba8UnormSrgb] {
    let mut canvas = Canvas::with_options(
      &gpu.device,
      &gpu.queue,
      format,
      CanvasOptions {
        system_fonts: false,
        ..Default::default()
      },
    );
    canvas.set_page(&gpu.device, &gpu.queue, &p, &nb, &store);
    let rgba = render_to_rgba(&gpu.device, &gpu.queue, &mut canvas, &view(size, 1.0, Point::ZERO));
    // red over white: red stays near full, no dark fringe where the edge filters towards transparent texels
    let darkest = rgba.as_chunks::<4>().0.iter().map(|p| p[0]).min().unwrap();
    assert!(darkest >= 250, "{format:?}: dark fringe, red down to {darkest}");
    if format == FORMAT {
      check_controls("transparent_image", size, &rgba, DEFAULT, None);
    }
  }
}

#[test]
fn math_text() {
  let Some(gpu) = gpu() else { return };
  let math = |t: &str| {
    run(t, |s| {
      s.italic = true;
      s.font = Some("Cambria Math".into());
    })
  };
  let items = vec![
    // the inline equation of testdata/onenote-rs/handwriting_recognition.one
    TextItem::Paragraph(para(vec![math("\u{1d44e}=\u{1d44f}")])),
    TextItem::Paragraph(para(vec![
      TextRun::plain("Sum "),
      math("\u{2211}_(\u{1d456}=1)^\u{1d45b} \u{1d465}_\u{1d456} \u{2264} \u{221e}"),
      TextRun::plain(", root "),
      math("\u{221a}(\u{1d44e}^2+\u{1d44f}^2)"),
      TextRun::plain(", integral "),
      math("\u{222b}_0^1 \u{1d453}(\u{1d461}) \u{1d451}\u{1d461}"),
    ])),
  ];
  let p = page(vec![text_block(10.0, 10.0, 300.0, items)]);
  let size = (640, 120);
  let rgba = render(
    &gpu,
    &p,
    &Notebook::new("t"),
    &MemoryAssetStore::new(),
    view(size, 1.5, Point::ZERO),
  );
  check_controls("math_text", size, &rgba, DEFAULT, None);
}

fn mismatch(a: &[u8], b: &[u8]) -> f64 {
  mismatch_with(a, b, CHANNEL_TOLERANCE)
}

fn mismatch_with(a: &[u8], b: &[u8], channel: u8) -> f64 {
  let bad = a
    .chunks(4)
    .zip(b.chunks(4))
    .filter(|(x, y)| x.iter().zip(y.iter()).any(|(p, q)| p.abs_diff(*q) > channel))
    .count();
  bad as f64 / (a.len() / 4) as f64
}

fn incremental_scene() -> (Block, Stroke, Stroke, Stroke, Stroke) {
  let pen = stroke(InkTool::Pen, Color::rgb(20, 40, 160), 3.0, wave(10.0, 20.0, 40, true));
  let hl = stroke(
    InkTool::Highlighter,
    Color::rgb(255, 230, 0),
    12.0,
    wave(10.0, 60.0, 20, false),
  );
  let added = stroke(InkTool::Pen, Color::rgb(200, 30, 30), 2.0, wave(20.0, 40.0, 30, true));
  let added_hl = stroke(
    InkTool::Highlighter,
    Color::rgb(0, 220, 120),
    10.0,
    wave(30.0, 70.0, 20, false),
  );
  let ink = Block::new(
    Point::new(5.0, 5.0),
    BlockContent::Ink(InkContent {
      strokes: vec![pen.clone(), hl.clone()],
    }),
  );
  (ink, pen, hl, added, added_hl)
}

#[test]
fn incremental_strokes_match_a_fresh_page() {
  let Some(gpu) = gpu() else { return };
  let nb = Notebook::new("t");
  let store = MemoryAssetStore::new();
  let (ink, _, _, added, added_hl) = incremental_scene();
  let text = text_block(
    10.0,
    90.0,
    150.0,
    vec![TextItem::Paragraph(para(vec![TextRun::plain("below the ink")]))],
  );
  let doomed = stroke(InkTool::Pen, Color::BLACK, 6.0, wave(10.0, 30.0, 25, false));
  let doomed_hl = stroke(
    InkTool::Highlighter,
    Color::rgb(255, 0, 255),
    14.0,
    wave(10.0, 50.0, 15, false),
  );

  let mut final_ink = ink.clone();
  let BlockContent::Ink(c) = &mut final_ink.content else {
    unreachable!()
  };
  c.strokes.extend([added.clone(), added_hl.clone()]);
  let size = (190, 120);
  let v = view(size, 1.0, Point::ZERO);
  let fresh = render(&gpu, &page(vec![text.clone(), final_ink]), &nb, &store, v);

  let mut start_ink = ink.clone();
  let BlockContent::Ink(c) = &mut start_ink.content else {
    unreachable!()
  };
  c.strokes.extend([doomed.clone(), doomed_hl.clone()]);
  let mut canvas = Canvas::with_options(
    &gpu.device,
    &gpu.queue,
    FORMAT,
    CanvasOptions {
      system_fonts: false,
      ..Default::default()
    },
  );
  canvas.set_page(&gpu.device, &gpu.queue, &page(vec![text, start_ink]), &nb, &store);
  let (d, q) = (&gpu.device, &gpu.queue);
  canvas.add_strokes(d, q, ink.id, ink.position, std::slice::from_ref(&doomed));
  canvas.remove_strokes(d, q, &[(ink.id, doomed.id), (ink.id, doomed_hl.id)]);
  canvas.add_strokes(d, q, ink.id, ink.position, &[added.clone(), added_hl.clone()]);
  // replacing an already added stroke keeps one copy
  canvas.add_strokes(d, q, ink.id, ink.position, std::slice::from_ref(&added));
  assert_eq!(canvas.added_strokes(), 2);
  let incremental = render_to_rgba(d, q, &mut canvas, &v);
  let share = mismatch(&fresh, &incremental);
  assert!(
    share <= MAX_MISMATCH,
    "incremental differs from fresh in {:.3} % of pixels",
    share * 100.0
  );

  canvas.set_page(d, q, &page(vec![]), &nb, &store);
  assert_eq!(canvas.added_strokes(), 0, "a new page drops added strokes");
}

#[test]
fn wet_strokes_draw_like_dry_ones() {
  let Some(gpu) = gpu() else { return };
  let nb = Notebook::new("t");
  let store = MemoryAssetStore::new();
  let (_, pen, hl, _, _) = incremental_scene();
  let size = (190, 100);
  let v = view(size, 1.0, Point::ZERO);
  let dry = render(
    &gpu,
    &page(vec![Block::new(
      Point::ZERO,
      BlockContent::Ink(InkContent {
        strokes: vec![pen.clone(), hl.clone()],
      }),
    )]),
    &nb,
    &store,
    v,
  );
  let (d, q) = (&gpu.device, &gpu.queue);
  let mut canvas = Canvas::with_options(
    d,
    q,
    FORMAT,
    CanvasOptions {
      system_fonts: false,
      ..Default::default()
    },
  );
  canvas.set_page(d, q, &page(vec![]), &nb, &store);
  // a growing stroke: the buffer is rewritten on every call
  for n in [2, 10, pen.points.len()] {
    let mut partial = pen.clone();
    partial.points.truncate(n);
    canvas.set_wet(d, q, &[partial, hl.clone()]);
  }
  let wet = render_to_rgba(d, q, &mut canvas, &v);
  let share = mismatch(&dry, &wet);
  assert!(
    share <= MAX_MISMATCH,
    "wet differs from dry in {:.3} % of pixels",
    share * 100.0
  );
  canvas.set_wet(d, q, &[]);
  let cleared = render_to_rgba(d, q, &mut canvas, &v);
  assert!(
    cleared.chunks(4).all(|p| p == [255, 255, 255, 255]),
    "cleared wet layer leaves a blank page"
  );
}

/// Renders every requested PDF tile with `oxnote-pdf`, like a host would on its workers; returns how many.
fn fulfill_pdf(canvas: &mut Canvas, file: &dyn oxnote_pdf::PdfFile) -> usize {
  let requests = canvas.take_pdf_requests();
  for r in &requests {
    let request = oxnote_pdf::RenderRequest {
      scale: r.scale,
      region: Some(r.region),
      background: [255, 255, 255, 255],
    };
    match file.render(r.index, &request) {
      Ok(b) => canvas.set_pdf_tile(r.key, (b.width, b.height), b.rgba),
      Err(_) => canvas.pdf_tile_failed(r.key),
    }
  }
  requests.len()
}

/// Frames until all ink is on the GPU.
fn upload_ink(gpu: &Gpu, canvas: &mut Canvas, v: &View) {
  let mut frames = 0;
  while canvas.cpu_shape_bytes() > 0 {
    oxnote_canvas::render_step_to_rgba(&gpu.device, &gpu.queue, canvas, v);
    frames += 1;
    assert!(frames < 1000, "ink still waits");
  }
}

/// Frames until every delivered tile is uploaded; the most bytes one of them uploaded.
fn upload_waiting(gpu: &Gpu, canvas: &mut Canvas, v: &View) -> u64 {
  let mut most = 0;
  while canvas.pdf_upload_bytes_waiting() > 0 {
    oxnote_canvas::render_step_to_rgba(&gpu.device, &gpu.queue, canvas, v);
    most = most.max(canvas.frame_stats().pdf_upload_bytes);
  }
  most
}

fn pdf_notebook() -> (Notebook, MemoryAssetStore, Page, Vec<u8>) {
  use oxnote_pdf::testpdf::{TestPage, build, rect, text_lines};
  let lines = |s: &str| vec![s.to_string(), "second line of text".to_string()];
  let bytes = build(&[
    TestPage::a4(format!(
      "{}{}",
      rect(60.0, 500.0, 300.0, 200.0, 0.3),
      text_lines("F1", &lines("Page one"), 60.0, 780.0, 28.0)
    )),
    TestPage::a4(text_lines("F1", &lines("Hidden page"), 60.0, 780.0, 28.0)),
  ]);
  let mut nb = Notebook::new("t");
  let mut store = MemoryAssetStore::new();
  let hash = store.put(bytes.clone());
  let asset = nb.add_asset(hash, bytes.len() as u64, "application/pdf".into(), Some("t.pdf".into()));
  let mut doc = PdfDocument::new(asset, 2);
  for p in &mut doc.pages {
    p.size = Some(Size::new(595.0, 842.0));
  }
  let (first, second) = (doc.page_ref(0).unwrap(), doc.page_ref(1).unwrap());
  doc.hide_pages(oxnote_core::RemovedReason::Deleted, |p| p.source_index != 1);
  nb.documents.push(doc);
  let shown = Size::new(150.0, 212.25);
  let block = |x: f32, page| {
    Block::new(
      Point::new(x, 10.0),
      BlockContent::PdfPage(PdfPageContent {
        page,
        size: Some(shown),
        preview: None,
        text: None,
      }),
    )
  };
  let annotation = |page| {
    let mut b = Block::new(
      Point::ZERO,
      BlockContent::Ink(InkContent {
        strokes: vec![stroke(
          InkTool::Pen,
          Color::rgb(220, 20, 20),
          3.0,
          wave(10.0, 100.0, 30, true),
        )],
      }),
    );
    b.anchor = Some(Anchor::PdfPage { page });
    b
  };
  let p = page(vec![
    block(10.0, first),
    annotation(first),
    block(190.0, second),
    annotation(second),
  ]);
  (nb, store, p, bytes)
}

#[test]
fn pdf_pages_render_from_tiles() {
  let Some(gpu) = gpu() else { return };
  let (nb, store, p, bytes) = pdf_notebook();
  let file = oxnote_pdf::open(bytes).expect("test pdf");
  let (d, q) = (&gpu.device, &gpu.queue);
  let mut canvas = Canvas::with_options(
    d,
    q,
    FORMAT,
    CanvasOptions {
      system_fonts: false,
      ..Default::default()
    },
  );
  canvas.set_page(d, q, &p, &nb, &store);
  let size = (360, 240);
  let v = view(size, 1.0, Point::ZERO);
  let before = render_to_rgba(d, q, &mut canvas, &v);
  // the visible page wants its sharp tile (1x) and its thumbnail; the hidden page wants nothing
  assert_eq!(fulfill_pdf(&mut canvas, file.as_ref()), 2);
  let after = render_to_rgba(d, q, &mut canvas, &v);
  assert_eq!(
    fulfill_pdf(&mut canvas, file.as_ref()),
    0,
    "everything visible is uploaded"
  );
  assert!(mismatch(&before, &after) > 0.01, "tiles replace the placeholder");
  check_controls("pdf_tiles", size, &after, DEFAULT, None);
  // the hidden page block covers x 190..340, y 10..222 in points
  let k = v.px_per_pt();
  let (x0, x1, y1) = (
    (190.0 * k) as u32,
    ((340.0 * k) as u32).min(size.0),
    ((222.0 * k) as u32).min(size.1),
  );
  let hidden_area = (0..y1).flat_map(|y| (x0..x1).map(move |x| (y * size.0 + x) as usize * 4));
  assert!(
    hidden_area.into_iter().all(|i| after[i..i + 4] == [255, 255, 255, 255]),
    "a hidden page and its annotation draw nothing"
  );
  assert!(canvas.pdf_cache_bytes() > 0);

  // zoomed in, the new tiles are missing: the thumbnail fills in until they arrive
  let zoomed = view(size, 4.0, Point::new(20.0, 20.0));
  let blurry = render_to_rgba(d, q, &mut canvas, &zoomed);
  assert!(fulfill_pdf(&mut canvas, file.as_ref()) >= 1);
  let sharp = render_to_rgba(d, q, &mut canvas, &zoomed);
  assert!(mismatch(&blurry, &sharp) > 0.0, "sharp tiles replace the thumbnail");
  assert!(
    blurry.chunks(4).any(|px| px[0] < 200),
    "the thumbnail shows page content before tiles arrive"
  );

  canvas.set_pdf_budget(0);
  render_to_rgba(d, q, &mut canvas, &v);
  render_to_rgba(d, q, &mut canvas, &v);
  assert!(
    canvas.pdf_cache_bytes() < 4 * 1024 * 1024,
    "tiles not drawn in the last frame are evicted beyond the budget"
  );
}

#[test]
fn image_uploads_spread_over_frames() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let mut nb = Notebook::new("t");
  let mut store = MemoryAssetStore::new();
  let png = add_png(&mut nb, &mut store);
  let disc = {
    let bytes = disc_png();
    let hash = store.put(bytes.clone());
    nb.add_asset(hash, bytes.len() as u64, "image/png".into(), None)
  };
  let image = |x: f32, asset| {
    Block::new(
      Point::new(x, 10.0),
      BlockContent::Image(ImageContent {
        asset: Some(asset),
        ..Default::default()
      }),
    )
  };
  let p = page(vec![image(10.0, png), image(90.0, disc)]);
  let size = (200, 100);
  let v = view(size, 1.0, Point::ZERO);
  let complete = render(&gpu, &p, &nb, &store, v);

  let mut canvas = Canvas::with_options(
    d,
    q,
    FORMAT,
    CanvasOptions {
      system_fonts: false,
      ..Default::default()
    },
  );
  canvas.set_upload_budget(1);
  canvas.set_page(d, q, &p, &nb, &store);
  assert!(canvas.is_loading(), "one image per frame: the second waits");
  let target = d.create_texture(&wgpu::TextureDescriptor {
    label: None,
    size: wgpu::Extent3d {
      width: size.0,
      height: size.1,
      depth_or_array_layers: 1,
    },
    mip_level_count: 1,
    sample_count: 1,
    dimension: wgpu::TextureDimension::D2,
    format: FORMAT,
    usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
    texture_binding_view_dimension: None,
    view_formats: &[],
  });
  let target = target.create_view(&Default::default());
  canvas.render(d, q, &target, &v);
  assert!(!canvas.is_loading(), "the next frame uploads the rest");
  assert!(render_to_rgba(d, q, &mut canvas, &v) == complete);

  // headless rendering never shows a half-loaded page
  let mut headless = Canvas::with_options(
    d,
    q,
    FORMAT,
    CanvasOptions {
      system_fonts: false,
      ..Default::default()
    },
  );
  headless.set_upload_budget(1);
  headless.set_page(d, q, &p, &nb, &store);
  assert!(render_to_rgba(d, q, &mut headless, &v) == complete);
  assert!(!headless.is_loading());
}

#[test]
fn page_header() {
  let Some(gpu) = gpu() else { return };
  let mut p = page(vec![text_block(
    36.0,
    80.0,
    300.0,
    vec![TextItem::Paragraph(para(vec![TextRun::plain(
      "Content below the header",
    )]))],
  )]);
  p.title = "1.1 Electrons as quantum objects".into();
  p.created_ms = Some(1_758_012_645_000);
  let size = (560, 140);
  let rgba = render(
    &gpu,
    &p,
    &Notebook::new("t"),
    &MemoryAssetStore::new(),
    view(size, 1.0, Point::ZERO),
  );
  let wider = widen_rule(&rgba, size.0, size.1, &view(size, 1.0, Point::ZERO), 1.5);
  check_controls("page_header", size, &rgba, DEFAULT, Some(&wider));
}

/// Every background of the OneNote fixture `testdata/onenote-oracle/page-backgrounds.xml`, built in code: (fixture page
/// number, page colour, lines). Page 15 (A4 paper size, grid 1 cm) is left out: oxnote has no paper size, so it draws
/// like page 7.
fn fixture_backgrounds() -> Vec<(u32, Option<Color>, Option<RuleLines>)> {
  let line = Color::rgb(0xca, 0xeb, 0xfd);
  let margin = Some(MarginLine {
    color: Color::rgb(0xff, 0x50, 0x50),
  });
  let set = |spacing: f32, color: Color| Some(LineSet { spacing, color });
  let ruled = |spacing: f32| RuleLines {
    horizontal: set(spacing, line),
    vertical: None,
    margin,
  };
  let grid = |spacing: f32, color: Color| RuleLines {
    horizontal: set(spacing, color),
    vertical: set(spacing, color),
    margin: None,
  };
  vec![
    (1, None, None),
    (2, None, Some(ruled(13.427_715))),
    (3, None, Some(ruled(23.76))),
    (4, None, Some(ruled(33.12))),
    (5, None, Some(ruled(46.8))),
    (6, None, Some(grid(12.0, line))),
    (7, None, Some(grid(28.3464, line))),
    (8, None, Some(grid(42.5196, line))),
    (9, None, Some(grid(56.6928, line))),
    (
      10,
      None,
      Some(RuleLines {
        margin: None,
        ..ruled(23.76)
      }),
    ),
    (
      11,
      None,
      Some(RuleLines {
        horizontal: set(23.76, Color::rgb(0x00, 0xb0, 0x50)),
        vertical: None,
        margin: Some(MarginLine {
          color: Color::rgb(0x00, 0x70, 0xc0),
        }),
      }),
    ),
    (12, None, Some(grid(28.3464, Color::rgb(0xff, 0, 0)))),
    (13, Some(Color::rgb(0xff, 0xf2, 0xcc)), None),
    (14, Some(Color::rgb(0xde, 0xeb, 0xf7)), Some(ruled(23.76))),
    (16, None, Some(ruled(23.76))),
  ]
}

/// Handwriting sitting on the fifth rule line of a 23.76 pt ruled page (fixture page 16 has ink on its lines).
fn ink_on_a_line() -> Block {
  let base = 17.25 + 4.0 * 23.76;
  let points = (0..=60)
    .map(|i| {
      let x = 60.0 + i as f32 * 2.0;
      InkPoint::new(x, base - (x * 0.3).sin().abs() * 9.0)
    })
    .collect();
  let ink = InkContent {
    strokes: vec![stroke(InkTool::Pen, Color::rgb(0, 0, 0), 1.5, points)],
  };
  Block::new(Point::ZERO, BlockContent::Ink(ink))
}

fn background_page(n: u32, color: Option<Color>, lines: Option<RuleLines>) -> Page {
  let blocks = if n == 16 { vec![ink_on_a_line()] } else { vec![] };
  let mut p = page(blocks);
  p.title = format!("{n:02}");
  p.background = Some(PageBackground { color, lines });
  p
}

/// All fixture backgrounds as tiles of `tile` pixels at `zoom`, five per row, in one image.
fn background_mosaic(gpu: &Gpu, tile: (u32, u32), zoom: f32) -> ((u32, u32), Vec<u8>) {
  let patterns = fixture_backgrounds();
  let cols = 5;
  let rows = (patterns.len() as u32).div_ceil(cols);
  let size = (tile.0 * cols, tile.1 * rows);
  let mut out = vec![255u8; (size.0 * size.1 * 4) as usize];
  for (i, (n, color, lines)) in patterns.into_iter().enumerate() {
    let rgba = render(
      gpu,
      &background_page(n, color, lines),
      &Notebook::new("t"),
      &MemoryAssetStore::new(),
      view(tile, zoom, Point::ZERO),
    );
    let (x0, y0) = ((i as u32 % cols) * tile.0, (i as u32 / cols) * tile.1);
    for y in 0..tile.1 {
      let src = &rgba[(y * tile.0 * 4) as usize..][..(tile.0 * 4) as usize];
      out[(((y0 + y) * size.0 + x0) * 4) as usize..][..src.len()].copy_from_slice(src);
    }
  }
  (size, out)
}

#[test]
fn page_backgrounds_100() {
  let Some(gpu) = gpu() else { return };
  let (size, rgba) = background_mosaic(&gpu, (240, 160), 1.0);
  check_controls("page_backgrounds_100", size, &rgba, DEFAULT, None);
}

#[test]
fn page_backgrounds_25() {
  let Some(gpu) = gpu() else { return };
  let (size, rgba) = background_mosaic(&gpu, (240, 160), 0.25);
  check_controls("page_backgrounds_25", size, &rgba, DEFAULT, None);
}

/// Runs of red pixels along `n` pixels starting at `at`, `step` apart: (start, length).
fn red_runs(rgba: &[u8], at: usize, step: usize, n: usize) -> Vec<(usize, usize)> {
  let red = |i: usize| {
    let p = &rgba[(at + i * step) * 4..][..3];
    p[0] > 200 && p[1] < 60 && p[2] < 60
  };
  let mut runs: Vec<(usize, usize)> = Vec::new();
  for i in 0..n {
    if red(i) {
      match runs.last_mut() {
        Some((s, l)) if *s + *l == i => *l += 1,
        _ => runs.push((i, 1)),
      }
    }
  }
  runs
}

#[test]
fn background_lines_are_one_device_pixel() {
  let Some(gpu) = gpu() else { return };
  let red = Color::rgb(0xff, 0, 0);
  let grid = RuleLines {
    horizontal: Some(LineSet {
      spacing: 28.3464,
      color: red,
    }),
    vertical: Some(LineSet {
      spacing: 28.3464,
      color: red,
    }),
    margin: None,
  };
  let (w, h) = (640usize, 640usize);
  for zoom in [0.25, 1.0, 3.0, 8.0] {
    let mut p = page(vec![]);
    p.background = Some(PageBackground {
      color: None,
      lines: Some(grid.clone()),
    });
    let rgba = render(
      &gpu,
      &p,
      &Notebook::new("t"),
      &MemoryAssetStore::new(),
      view((w as u32, h as u32), zoom, Point::ZERO),
    );
    // a column and a row between grid lines
    let red_px = |runs: Vec<(usize, usize)>| runs.iter().map(|r| r.1).sum::<usize>();
    let x = (0..w)
      .find(|&x| red_px(red_runs(&rgba, x, w, h)) < h / 2)
      .expect("a free column");
    let y = (0..h)
      .find(|&y| red_px(red_runs(&rgba, y * w, 1, w)) < w / 2)
      .expect("a free row");
    for (what, runs) in [
      ("rows", red_runs(&rgba, x, w, h)),
      ("columns", red_runs(&rgba, y * w, 1, w)),
    ] {
      assert!(runs.len() >= 2, "zoom {zoom}: {what} {runs:?}");
      assert!(runs.iter().all(|r| r.1 == 1), "zoom {zoom}: {what} {runs:?}");
    }
    if zoom == 1.0 {
      // through (36, 17.25) pt: 48 px, 23 px at 96/72
      assert!(red_runs(&rgba, x, w, h).iter().any(|r| r.0 == 23));
      assert!(red_runs(&rgba, y * w, 1, w).iter().any(|r| r.0 == 48));
    }
  }
}

/// A one-pixel ink line written along a rule line stays on that line when the view is panned and zoomed: background
/// lines and ink share one page-to-pixel transform.
#[test]
fn background_lines_stay_under_ink_when_panned() {
  let Some(gpu) = gpu() else { return };
  let rule = 17.25 + 6.0 * 23.76;
  let lines = RuleLines {
    horizontal: Some(LineSet {
      spacing: 23.76,
      color: Color::rgb(0xff, 0, 0),
    }),
    vertical: None,
    margin: None,
  };
  let (w, h) = (480usize, 200usize);
  // origins put the rule line on a pixel centre, so the ink's darkest row is unambiguous
  for (zoom, origin) in [
    (1.0, Point::new(-7.3, rule - 30.375)),
    (3.0, Point::new(12.6, rule - 25.125)),
  ] {
    let k = zoom * 4.0 / 3.0;
    let ink = InkContent {
      strokes: vec![stroke(
        InkTool::Pen,
        Color::BLACK,
        1.0 / k,
        (0..=40)
          .map(|i| InkPoint::new(origin.x + i as f32 * 2.0 / k, rule))
          .collect(),
      )],
    };
    let mut p = page(vec![Block::new(Point::ZERO, BlockContent::Ink(ink))]);
    p.background = Some(PageBackground {
      color: None,
      lines: Some(lines.clone()),
    });
    let rgba = render(
      &gpu,
      &p,
      &Notebook::new("t"),
      &MemoryAssetStore::new(),
      view((w as u32, h as u32), zoom, origin),
    );
    let line_rows: Vec<usize> = red_runs(&rgba, w - 10, w, h).iter().map(|r| r.0).collect();
    let darkest = |x: usize| {
      (0..h)
        .min_by_key(|&y| rgba[(y * w + x) * 4..][..3].iter().max().copied())
        .unwrap()
    };
    let ink_row = darkest(40);
    assert!(rgba[(ink_row * w + 40) * 4] < 60, "zoom {zoom}: no ink at column 40");
    assert!(
      line_rows.contains(&ink_row),
      "zoom {zoom}: ink on row {ink_row}, lines on {line_rows:?}"
    );
  }
}

fn ink_strokes(p: &Page) -> Vec<Stroke> {
  p.blocks
    .iter()
    .filter_map(|b| match &b.content {
      BlockContent::Ink(ink) => Some(ink.strokes.clone()),
      _ => None,
    })
    .flatten()
    .collect()
}

/// Storage windows of 64 shapes, so every stroke here spans several windows and window edges fall inside strokes:
/// the page and the wet layer must draw exactly as with one window.
#[test]
fn ink_in_many_storage_windows_matches_one_window() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let nb = Notebook::new("t");
  let store = MemoryAssetStore::new();
  let draw = |p: &Page, v: &View, cap: Option<u64>, wet: bool| {
    let mut canvas = Canvas::with_options(
      d,
      q,
      FORMAT,
      CanvasOptions {
        system_fonts: false,
        ..Default::default()
      },
    );
    if let Some(bytes) = cap {
      canvas.set_owner_window_bytes(bytes);
    }
    if wet {
      canvas.set_page(d, q, &page(vec![]), &nb, &store);
      canvas.set_wet(d, q, &ink_strokes(p));
    } else {
      canvas.set_page(d, q, p, &nb, &store);
    }
    let rgba = render_to_rgba(d, q, &mut canvas, v);
    (rgba, canvas.owner_bind_groups_built())
  };
  let (_, pen, _, added, _) = incremental_scene();
  let two = page(vec![Block::new(
    Point::new(5.0, 5.0),
    BlockContent::Ink(InkContent {
      strokes: vec![
        stroke(InkTool::Pen, Color::rgba(20, 40, 160, 160), 1.0, pen.points.to_vec()),
        stroke(InkTool::Pen, Color::rgba(200, 30, 30, 200), 1.0, added.points.to_vec()),
      ],
    }),
  )]);
  let (thin, thin_size, thin_view) = thin_stroke_page();
  let (translucent, translucent_size, translucent_view) = translucent_stroke_page();
  let cases = [
    ("thin_stroke", thin, thin_view, thin_size),
    ("translucent_stroke", translucent, translucent_view, translucent_size),
    ("two_strokes", two, view((190, 100), 1.0, Point::ZERO), (190, 100)),
  ];
  let cap = 64 * 48; // shapes are 48 bytes
  for (name, p, v, size) in &cases {
    for wet in [false, true] {
      let (one, one_groups) = draw(p, v, None, wet);
      let (many, many_groups) = draw(p, v, Some(cap), wet);
      assert_eq!(one_groups, 1, "{name} (wet {wet}): one window without a cap");
      assert!(many_groups >= 3, "{name} (wet {wet}): {many_groups} windows");
      let differ = one.chunks(4).zip(many.chunks(4)).filter(|(a, b)| a != b).count();
      assert_eq!(
        differ,
        0,
        "{name} (wet {wet}): {differ} of {} pixels differ",
        size.0 * size.1
      );
    }
  }
}

/// WebGL2 path (no fragment storage buffers): thin and translucent ink use data-texture per-stroke coverage, matching
/// the storage-buffer path pixel for pixel across dry, wet, multi-window, several texture rows and layers, and edits.
#[test]
fn webgl_data_texture_coverage_matches_storage_path() {
  let Some(gpu) = gpu() else { return };
  let mut limits = gpu.adapter.limits();
  limits.max_storage_buffers_per_shader_stage = 0;
  limits.max_storage_buffer_binding_size = 0;
  let (d_gl, q_gl) = pollster::block_on(gpu.adapter.request_device(&wgpu::DeviceDescriptor {
    required_limits: limits,
    ..Default::default()
  }))
  .expect("webgl-limits llvmpipe device");
  let (d_gpu, q_gpu) = (&gpu.device, &gpu.queue);
  let nb = Notebook::new("t");
  let store = MemoryAssetStore::new();

  let draw_on = |d: &wgpu::Device, q: &wgpu::Queue, p: &Page, v: &View, cap: Option<u64>, wet: bool| {
    let mut canvas = Canvas::with_options(
      d,
      q,
      FORMAT,
      CanvasOptions {
        system_fonts: false,
        ..Default::default()
      },
    );
    if let Some(bytes) = cap {
      canvas.set_owner_window_bytes(bytes);
    }
    if wet {
      canvas.set_page(d, q, &page(vec![]), &nb, &store);
      canvas.set_wet(d, q, &ink_strokes(p));
    } else {
      canvas.set_page(d, q, p, &nb, &store);
    }
    let rgba = render_to_rgba(d, q, &mut canvas, v);
    (rgba, canvas.owner_bind_groups_built())
  };

  // 1. Thin stroke & translucent stroke match WebGPU goldens pixel-for-pixel (dry, wet, and multi-window)
  let (thin, thin_size, thin_view) = thin_stroke_page();
  let (translucent, trans_size, trans_view) = translucent_stroke_page();
  let cap = 64 * 48;
  for (name, p, v, size) in [
    ("thin_stroke", &thin, &thin_view, thin_size),
    ("translucent_stroke", &translucent, &trans_view, trans_size),
  ] {
    let (gpu_dry, _) = draw_on(d_gpu, q_gpu, p, v, None, false);
    let (gl_dry, gl_one) = draw_on(&d_gl, &q_gl, p, v, None, false);
    let (gl_wet, gl_wet_one) = draw_on(&d_gl, &q_gl, p, v, None, true);
    let (gl_many, gl_multi) = draw_on(&d_gl, &q_gl, p, v, Some(cap), false);
    assert_eq!(gl_wet_one, 1, "{name}: one wet texture window without a cap");
    assert!(
      (1..=3).contains(&gl_one),
      "{name}: {gl_one} texture windows without a cap"
    );
    assert!(gl_multi >= gl_one + 2, "{name}: {gl_multi} texture windows vs {gl_one}");
    for (label, actual) in [("dry", &gl_dry), ("wet", &gl_wet), ("multi-window", &gl_many)] {
      let differ = gpu_dry.chunks(4).zip(actual.chunks(4)).filter(|(a, b)| a != b).count();
      assert_eq!(
        differ,
        0,
        "{name} ({label}): {differ} of {} pixels differ from storage path",
        size.0 * size.1
      );
    }
    if name == "thin_stroke" {
      check_with("thin_stroke", size, &gl_dry, DEFAULT);
    } else {
      check_controls("translucent_stroke", size, &gl_dry, DEFAULT, None);
    }
  }

  // 2. Strokes of several texture rows (512 instances each) and of more than one layer (8 rows), erased and restored in
  // place
  for points in [1300, 18_000] {
    let long = stroke(
      InkTool::Pen,
      Color::rgba(20, 40, 180, 128),
      5.0,
      (0..points)
        .map(|i| InkPoint::new(20.0 + (i % 1300) as f32 * 0.4, 50.0 + 15.0 * (i as f32 / 18.0).sin()))
        .collect(),
    );
    let block = Block::new(
      Point::ZERO,
      BlockContent::Ink(InkContent {
        strokes: vec![long.clone()],
      }),
    );
    let page = page(vec![block.clone()]);
    let view = view((580, 110), 1.0, Point::ZERO);
    let new = |d: &wgpu::Device, q: &wgpu::Queue| {
      let options = CanvasOptions {
        system_fonts: false,
        ..Default::default()
      };
      let mut canvas = Canvas::with_options(d, q, FORMAT, options);
      canvas.set_page(d, q, &page, &nb, &store);
      let rgba = render_to_rgba(d, q, &mut canvas, &view);
      (canvas, rgba)
    };
    let (gpu_canvas, expected) = new(d_gpu, q_gpu);
    let (mut gl_canvas, rgba) = new(&d_gl, &q_gl);
    let differ = |rgba: &[u8]| expected.chunks(4).zip(rgba.chunks(4)).filter(|(a, b)| a != b).count();
    assert_eq!(differ(&rgba), 0, "{points} points: pixels differ");
    // one copy of the instances, in whole rows: what the budgets count
    let (gl, gpu) = (gl_canvas.ink_gpu_bytes(), gpu_canvas.ink_gpu_bytes());
    assert!(gl <= gpu + gpu / 4, "{points} points: {gl} bytes, {gpu} in a buffer");

    gl_canvas.remove_strokes(&d_gl, &q_gl, &[(block.id, long.id)]);
    let erased = render_to_rgba(&d_gl, &q_gl, &mut gl_canvas, &view);
    assert!(erased.chunks(4).all(|p| p == WHITE), "{points} points: erased");
    gl_canvas.add_strokes(&d_gl, &q_gl, block.id, Point::ZERO, &[long]);
    let restored = render_to_rgba(&d_gl, &q_gl, &mut gl_canvas, &view);
    assert_eq!(differ(&restored), 0, "{points} points: pixels differ once it is back");
  }
}

/// A growing wet stroke reuses its storage bind group until the instance buffer is reallocated.
#[test]
fn wet_ink_rebinds_storage_only_when_the_buffer_grows() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let mut canvas = Canvas::with_options(
    d,
    q,
    FORMAT,
    CanvasOptions {
      system_fonts: false,
      ..Default::default()
    },
  );
  canvas.set_page(d, q, &page(vec![]), &Notebook::new("t"), &MemoryAssetStore::new());
  let full = stroke(InkTool::Pen, Color::BLACK, 0.5, wave(10.0, 40.0, 400, true));
  for n in 1..=full.points.len() {
    let mut s = full.clone();
    s.points.truncate(n);
    canvas.set_wet(d, q, &[s]);
  }
  let built = canvas.owner_bind_groups_built();
  // 400 samples, about 2 shapes each at 48 bytes: 4 KiB doubling to 64 KiB is at most 5 buffers
  assert!((1..=5).contains(&built), "{built} bind groups for 400 pen samples");
}

/// A page colour with alpha below 255 (only from a hand-written log) still draws an opaque page.
#[test]
fn translucent_page_colour_draws_opaque() {
  let Some(gpu) = gpu() else { return };
  let draw = |a: u8| {
    let mut p = page(vec![]);
    p.background = Some(PageBackground {
      color: Some(Color::rgba(200, 220, 240, a)),
      lines: None,
    });
    render(
      &gpu,
      &p,
      &Notebook::new("t"),
      &MemoryAssetStore::new(),
      view((64, 48), 1.0, Point::ZERO),
    )
  };
  let half = draw(128);
  assert!(half.chunks(4).all(|px| px[3] == 255), "page drawn translucent");
  assert_eq!(half, draw(255));
}

fn curved(mut s: Stroke) -> Stroke {
  s.fit_to_curve = true;
  s
}

/// A sparse zigzag drawn as a fit-to-curve stroke (left) and as the plain polyline (right), at 400 %. The same page
/// with the flag off everywhere must not pass as the golden.
#[test]
fn fit_to_curve() {
  let Some(gpu) = gpu() else { return };
  let zigzag = |x0: f32| -> Vec<InkPoint> {
    [
      (0.0, 20.0),
      (8.0, 4.0),
      (16.0, 24.0),
      (24.0, 6.0),
      (32.0, 22.0),
      (40.0, 8.0),
    ]
    .iter()
    .map(|&(x, y)| InkPoint::new(x0 + x, y))
    .collect()
  };
  let pen = |pts| stroke(InkTool::Pen, Color::rgb(20, 40, 160), 2.0, pts);
  let draw = |flag: bool| {
    let ink = InkContent {
      strokes: vec![
        Stroke {
          fit_to_curve: flag,
          flat_ends: false,
          ..pen(zigzag(6.0))
        },
        pen(zigzag(54.0)),
      ],
    };
    page(vec![Block::new(Point::ZERO, BlockContent::Ink(ink))])
  };
  let size = (540, 160);
  let v = view(size, 4.0, Point::ZERO);
  let nb = Notebook::new("t");
  let assets = MemoryAssetStore::new();
  let rgba = render_mode(&gpu, &draw(true), &nb, &assets, v, true);
  let software = render(&gpu, &draw(true), &nb, &assets, v);
  assert!(software != rgba, "a software renderer gets straight lines");
  let lines_beside = Tolerance {
    max_mismatch: 0.004,
    ..DEFAULT
  };
  check_controls("fit_to_curve", size, &software, lines_beside, None);
  let wider = render_mode(&gpu, &scale_strokes(&draw(true), 1.5), &nb, &assets, v, true);
  check_controls("fit_to_curve", size, &rgba, DEFAULT, Some(&wider));
  assert_rejected(
    "fit_to_curve",
    "without the flag",
    size,
    &render_mode(&gpu, &draw(false), &nb, &assets, v, true),
    DEFAULT,
  );
}

/// Letters as the pen leaves them when it lifts, at 600 %: round where the pen went round, with corners where it turned.
/// The same points joined by straight lines must not pass, and the ink is where the hit tests find it.
#[test]
fn written_ink() {
  let Some(gpu) = gpu() else { return };
  let letters = [(0, 6.0), (2, 20.0), (8, 36.0), (7, 56.0)].map(|(n, x)| {
    let mut pen = oxnote_ink::StrokeBuilder::new(oxnote_ink::InkStyle::pen(), oxnote_ink::PointerKind::Pen);
    pen.push(&oxnote_ink::synthetic::handwriting(n, (x, 14.0), 12.0, 1.5));
    pen.finish(StrokeId::new()).unwrap()
  });
  assert!(letters.iter().all(|s| s.fit_to_curve));
  let draw = |strokes: &[Stroke]| {
    let ink = InkContent {
      strokes: strokes.to_vec(),
    };
    page(vec![Block::new(Point::ZERO, BlockContent::Ink(ink))])
  };
  let size = (660, 200);
  let v = view(size, 6.0, Point::ZERO);
  let px_per_pt = 8.0;
  let (nb, assets) = (Notebook::new("t"), MemoryAssetStore::new());
  let rgba = render_mode(&gpu, &draw(&letters), &nb, &assets, v, true);
  let wider = render_mode(&gpu, &scale_strokes(&draw(&letters), 1.5), &nb, &assets, v, true);
  check_controls("written_ink", size, &rgba, DEFAULT, Some(&wider));
  let straight: Vec<_> = letters
    .iter()
    .map(|s| Stroke {
      fit_to_curve: false,
      ..s.clone()
    })
    .collect();
  let straight = render_mode(&gpu, &draw(&straight), &nb, &assets, v, true);
  assert_rejected("written_ink", "with straight lines", size, &straight, DEFAULT);
  let hit = |p, r| {
    letters
      .iter()
      .any(|s| oxnote_ink::stroke_hits_point(s, Point::ZERO, p, r / px_per_pt))
  };
  for (i, px) in rgba.chunks(4).enumerate() {
    let (x, y) = (i as u32 % size.0, i as u32 / size.0);
    let p = Point::new((x as f32 + 0.5) / px_per_pt, (y as f32 + 0.5) / px_per_pt);
    let ink = 255 - px[0];
    assert!(ink < 160 || hit(p, 0.25), "ink at {x}, {y} that no eraser finds");
    assert!(ink > 96 || !hit(p, -0.25), "no ink at {x}, {y}, but a hit");
  }
}

fn spiral(theta: f32) -> Point {
  let r = 10.0 + 2.55 * theta;
  Point::new(80.0 + r * theta.cos(), 75.0 + r * theta.sin())
}

/// A thin (0.5 pt) 50 %-alpha fit-to-curve spiral at 100 %, from points 0.5 rad apart, so it is drawn from many short
/// curve segments: every cut across it must carry the same ink. A sample is the alpha summed over a pixel column
/// (or row, where the curve is steep) near the curve, scaled by the cosine of the curve's angle to that axis. Near
/// diagonals that sum varies with the line's pixel phase even for a dense plain polyline, so they are not sampled.
#[test]
fn fit_to_curve_translucent() {
  let Some(gpu) = gpu() else { return };
  let points = (0..38)
    .map(|i| spiral(i as f32 * 0.5))
    .map(|p| InkPoint::new(p.x, p.y))
    .collect();
  let ink = InkContent {
    strokes: vec![curved(stroke(InkTool::Pen, Color::rgba(0, 0, 0, 128), 0.5, points))],
  };
  let p = page(vec![Block::new(Point::ZERO, BlockContent::Ink(ink))]);
  let size = (220, 200);
  let v = view(size, 1.0, Point::ZERO);
  let rgba = render_mode(&gpu, &p, &Notebook::new("t"), &MemoryAssetStore::new(), v, true);
  let samples: Vec<f32> = (0..1000)
    .map(|i| std::f32::consts::PI + i as f32 * 0.015)
    .filter_map(|theta| {
      let (c, a, b) = (v.to_px(spiral(theta)), spiral(theta - 0.001), spiral(theta + 0.001));
      let (dx, dy) = ((b.x - a.x).abs(), (b.y - a.y).abs());
      let len = dx.hypot(dy);
      if dx.min(dy) > 0.35 * len {
        return None;
      }
      let (x, y) = (c.x.floor() as i32, c.y.floor() as i32);
      let window = -5..=5;
      Some(if dx >= dy {
        window
          .map(|k| ink_alpha(&rgba, size.0, x as u32, (y + k) as u32))
          .sum::<f32>()
          * dx
          / len
      } else {
        window
          .map(|k| ink_alpha(&rgba, size.0, (x + k) as u32, y as u32))
          .sum::<f32>()
          * dy
          / len
      })
    })
    .collect();
  assert_even("fit_to_curve_translucent", &samples);
  check_controls("fit_to_curve_translucent", size, &rgba, DEFAULT, None);
}

#[test]
fn wide_dot_at_400_percent() {
  let Some(gpu) = gpu() else { return };
  let dot = |x: f32, fit| {
    let points = [(0., 0.125), (0.125, 0.25), (0., 0.3125), (0., 0.34375), (0.0625, 0.125)]
      .map(|(dx, p)| InkPoint::with_pressure(x + dx, 6., p));
    let mut s = stroke(InkTool::Pen, Color::BLACK, 9.921, points.into());
    s.fit_to_curve = fit;
    s
  };
  let ink = InkContent {
    strokes: vec![dot(6., false), dot(18., true)],
  };
  let p = page(vec![Block::new(Point::ZERO, BlockContent::Ink(ink))]);
  let v = view((128, 64), 4.0, Point::ZERO);
  let rgba = render_mode(&gpu, &p, &Notebook::new("t"), &MemoryAssetStore::new(), v, true);
  let black = |x: usize, y: usize| rgba[4 * (128 * y + x)] < 128;
  let expected = 9.921 * (0.25 + 1.5 * 0.34375) * 16. / 3.;
  for x in [32, 96] {
    let width = (x - 32..x + 32).filter(|&i| black(i, 32)).count();
    let height = (0..64).filter(|&i| black(x, i)).count();
    for size in [width, height] {
      assert!((size as f32 - expected).abs() <= 1., "center {x}, {width} x {height}");
    }
  }
}

/// A fit-to-curve stroke whose pressure ramps from 0 to 1 at 400 %: the width grows smoothly along the curve.
#[test]
fn pressure_ramp() {
  let Some(gpu) = gpu() else { return };
  let points = (0..6)
    .map(|i| {
      let t = i as f32 / 5.0;
      InkPoint::with_pressure(8.0 + t * 70.0, 16.0 + 8.0 * (t * 5.0).sin(), t)
    })
    .collect();
  let p = page(vec![Block::new(
    Point::ZERO,
    BlockContent::Ink(InkContent {
      strokes: vec![curved(stroke(InkTool::Pen, Color::BLACK, 6.0, points))],
    }),
  )]);
  let size = (470, 160);
  let v = view(size, 4.0, Point::ZERO);
  let nb = Notebook::new("t");
  let assets = MemoryAssetStore::new();
  let rgba = render_mode(&gpu, &p, &nb, &assets, v, true);
  let wider = render_mode(&gpu, &scale_strokes(&p, 1.5), &nb, &assets, v, true);
  check_controls("pressure_ramp", size, &rgba, DEFAULT, Some(&wider));
}

/// Wide translucent curved ink at 500 %: every covered pixel matches `stroke_hits_point` with no white edge notches at
/// segment joints (M18-8).
#[test]
fn wide_translucent_curved_ink_matches_hits() {
  let Some(gpu) = gpu() else { return };
  let points = [(10.0, 22.0), (16.0, 10.0), (24.0, 10.0), (30.0, 22.0)]
    .map(|(x, y)| InkPoint::new(x, y))
    .to_vec();
  let s = curved(stroke(InkTool::Pen, Color::rgba(0, 0, 0, 128), 10.0, points));
  let p = page(vec![Block::new(
    Point::ZERO,
    BlockContent::Ink(InkContent {
      strokes: vec![s.clone()],
    }),
  )]);
  let size = (280, 220);
  let v = view(size, 5.0, Point::ZERO);
  let px_per_pt = v.px_per_pt();
  let rgba = render_mode(&gpu, &p, &Notebook::new("t"), &MemoryAssetStore::new(), v, true);
  let mut holes = 0;
  let mut ghosts = 0;
  for (i, px) in rgba.chunks(4).enumerate() {
    let (x, y) = (i as u32 % size.0, i as u32 / size.0);
    let pt = Point::new((x as f32 + 0.5) / px_per_pt, (y as f32 + 0.5) / px_per_pt);
    let ink = 255 - px[0];
    // 50 % alpha black over white is ~128 ink; interior pixels must never drop to white
    if oxnote_ink::stroke_hits_point(&s, Point::ZERO, pt, -0.5 / px_per_pt) && ink < 96 {
      holes += 1;
    }
    if !oxnote_ink::stroke_hits_point(&s, Point::ZERO, pt, 0.5 / px_per_pt) && ink > 32 {
      ghosts += 1;
    }
  }
  assert_eq!((holes, ghosts), (0, 0), "holes={holes}, ghosts={ghosts}");
}

/// Rapidly tapered curved ink at 400 %: no phantom endpoint artifacts outside `stroke_hits_point` (M18-8).
#[test]
fn tapered_curved_ink_matches_hits() {
  let Some(gpu) = gpu() else { return };
  let points = [
    InkPoint::with_pressure(10.0, 26.0, 0.0),
    InkPoint::with_pressure(14.0, 10.0, 1.0),
    InkPoint::with_pressure(22.0, 10.0, 0.0),
    InkPoint::with_pressure(26.0, 26.0, 1.0),
  ];
  let s = curved(stroke(InkTool::Pen, Color::BLACK, 6.0, points.to_vec()));
  let p = page(vec![Block::new(
    Point::ZERO,
    BlockContent::Ink(InkContent {
      strokes: vec![s.clone()],
    }),
  )]);
  let size = (200, 200);
  let v = view(size, 4.0, Point::ZERO);
  let px_per_pt = v.px_per_pt();
  let rgba = render_mode(&gpu, &p, &Notebook::new("t"), &MemoryAssetStore::new(), v, true);
  let mut misses = 0;
  let mut ghosts = 0;
  for (i, px) in rgba.chunks(4).enumerate() {
    let (x, y) = (i as u32 % size.0, i as u32 / size.0);
    let pt = Point::new((x as f32 + 0.5) / px_per_pt, (y as f32 + 0.5) / px_per_pt);
    let ink = 255 - px[0];
    if oxnote_ink::stroke_hits_point(&s, Point::ZERO, pt, -0.5 / px_per_pt) && ink < 160 {
      misses += 1;
    }
    if !oxnote_ink::stroke_hits_point(&s, Point::ZERO, pt, 0.5 / px_per_pt) && ink > 96 {
      ghosts += 1;
    }
  }
  assert_eq!((misses, ghosts), (0, 0), "misses={misses}, ghosts={ghosts}");
}

/// Huge curved span at deep zoom (bend > 65504 px): ink must never overflow f16 and vanish (M18-8).
#[test]
fn deep_zoom_curved_ink_does_not_overflow() {
  let Some(gpu) = gpu() else { return };
  let points = vec![
    InkPoint::new(0.0, 0.0),
    InkPoint::new(20_000.0, 20_000.0),
    InkPoint::new(40_000.0, 0.0),
  ];
  let s = curved(stroke(InkTool::Pen, Color::BLACK, 4.0, points));
  let mut mid = [0.0; 2];
  let mut max_bend = 0.0f32;
  s.pieces(|piece| {
    let b = piece.bend[0].hypot(piece.bend[1]);
    if b > max_bend {
      max_bend = b;
      mid = piece.at(0.5);
    }
  });
  assert!(max_bend > 250.0, "expected huge bend, got {max_bend}");
  let p = page(vec![Block::new(
    Point::ZERO,
    BlockContent::Ink(InkContent { strokes: vec![s] }),
  )]);
  let size = (200, 200);
  let zoom = 256.0;
  let k = view((1, 1), zoom, Point::ZERO).px_per_pt();
  let v = view(
    size,
    zoom,
    Point::new(mid[0] - size.0 as f32 * 0.5 / k, mid[1] - size.1 as f32 * 0.5 / k),
  );
  let rgba = render_mode(&gpu, &p, &Notebook::new("t"), &MemoryAssetStore::new(), v, true);
  let dark = rgba.chunks(4).filter(|px| px[0] < 128).count();
  assert!(dark > 10_000, "deep-zoom curve vanished: only {dark} dark pixels");
}

fn plain_canvas(gpu: &Gpu) -> Canvas {
  Canvas::with_options(
    &gpu.device,
    &gpu.queue,
    FORMAT,
    CanvasOptions {
      system_fonts: false,
      ..Default::default()
    },
  )
}

fn srgb_canvas(gpu: &Gpu) -> Canvas {
  Canvas::with_options(
    &gpu.device,
    &gpu.queue,
    wgpu::TextureFormat::Rgba8UnormSrgb,
    CanvasOptions {
      system_fonts: false,
      ..Default::default()
    },
  )
}

fn target(gpu: &Gpu, size: (u32, u32)) -> wgpu::TextureView {
  gpu
    .device
    .create_texture(&wgpu::TextureDescriptor {
      label: None,
      size: wgpu::Extent3d {
        width: size.0,
        height: size.1,
        depth_or_array_layers: 1,
      },
      mip_level_count: 1,
      sample_count: 1,
      dimension: wgpu::TextureDimension::D2,
      format: FORMAT,
      usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
      texture_binding_view_dimension: None,
      view_formats: &[],
    })
    .create_view(&Default::default())
}

/// Ink, highlighter, text and an image: everything the page cache holds.
fn cache_page(nb: &mut Notebook, store: &mut MemoryAssetStore) -> (Page, Block) {
  let (ink, ..) = incremental_scene();
  let png = add_png(nb, store);
  let p = page(vec![
    text_block(
      10.0,
      90.0,
      150.0,
      vec![TextItem::Paragraph(para(vec![TextRun::plain("cached text")]))],
    ),
    Block::new(
      Point::new(120.0, 10.0),
      BlockContent::Image(ImageContent {
        asset: Some(png),
        ..Default::default()
      }),
    ),
    ink.clone(),
  ]);
  (p, ink)
}

/// A target of another size keeps what is drawn: a smaller one draws nothing of the page, a larger one only what comes
/// into sight, and both look like the page drawn at that size. What is drawn into it later does too.
#[test]
fn another_size_draws_only_what_comes_into_sight() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut nb, mut store) = (Notebook::new("t"), MemoryAssetStore::new());
  let (mut with_highlighter, _) = cache_page(&mut nb, &mut store);
  with_highlighter.background = Some(oxnote_core::PageBackground {
    color: Some(Color::rgb(250, 244, 220)),
    lines: None,
  });
  let mut plain = with_highlighter.clone();
  for block in &mut plain.blocks {
    if let BlockContent::Ink(ink) = &mut block.content {
      ink.strokes.truncate(1);
    }
  }
  let (_, _, _, _, wet) = incremental_scene();
  for (what, p) in [("highlighter", &with_highlighter), ("no highlighter", &plain)] {
    for origin in [Point::ZERO, Point::new(7.3, 4.1)] {
      let fresh = |size, wet: &[Stroke]| {
        let mut canvas = plain_canvas(&gpu);
        canvas.set_page(d, q, p, &nb, &store);
        canvas.set_wet(d, q, wet);
        render_to_rgba(d, q, &mut canvas, &view(size, 1.0, origin))
      };
      let mut canvas = plain_canvas(&gpu);
      canvas.set_page(d, q, p, &nb, &store);
      let mut old = (160, 120);
      render_to_rgba(d, q, &mut canvas, &view(old, 1.0, origin));
      let renders = canvas.page_renders();
      // narrower, wider, higher, both, narrower and higher, wider and lower, both smaller
      for size in [
        (90, 120),
        (150, 120),
        (150, 170),
        (230, 190),
        (120, 210),
        (240, 140),
        (100, 100),
      ] {
        let what = format!("{what} from {origin:?}, {old:?} to {size:?}");
        let before = canvas.patched_px();
        let got = render_to_rgba(d, q, &mut canvas, &view(size, 1.0, origin));
        assert_close(&got, &fresh(size, &[]), 1, &what);
        let kept = old.0.min(size.0) * old.1.min(size.1);
        assert_eq!(
          canvas.patched_px() - before,
          u64::from(size.0 * size.1 - kept),
          "{what}"
        );
        old = size;
      }
      assert_eq!(canvas.page_renders(), renders, "{what}: never all of the page");
      // grown once more, so that text and layer are of two parts
      let size = (240, 200);
      render_to_rgba(d, q, &mut canvas, &view(size, 1.0, origin));
      canvas.set_wet(d, q, std::slice::from_ref(&wet));
      let got = render_to_rgba(d, q, &mut canvas, &view(size, 1.0, origin));
      assert_close(&got, &fresh(size, std::slice::from_ref(&wet)), 1, "a highlighter on it");
      canvas.set_wet(d, q, &[]);
      let got = render_to_rgba(d, q, &mut canvas, &view(size, 1.0, origin));
      assert_close(&got, &fresh(size, &[]), 1, "without it again");
      assert_eq!(canvas.page_renders(), renders, "{what}: nor for the highlighter");
      // another place of the page is another picture
      let moved = View {
        origin: Point::new(origin.x + 20.0, origin.y),
        ..view((200, 200), 1.0, origin)
      };
      render_to_rgba(d, q, &mut canvas, &moved);
      assert_eq!(canvas.page_renders(), renders + 1, "{what}: moved and resized at once");
    }
  }
}

/// A light page is drawn whole when the target grows, which is faster than a copy, and kept when it shrinks.
#[test]
fn a_light_page_is_drawn_again_only_when_the_target_grows() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (nb, store) = (Notebook::new("t"), MemoryAssetStore::new());
  let drawn = |strokes: usize, lines: usize| {
    let (_, pen, ..) = incremental_scene();
    let strokes = vec![pen; strokes];
    let ink = Block::new(Point::ZERO, BlockContent::Ink(InkContent { strokes }));
    let line = || TextItem::Paragraph(para(vec![TextRun::plain("a line of text")]));
    let text = text_block(10.0, 0.0, 150.0, (0..lines).map(|_| line()).collect());
    let p = page(vec![text, ink]);
    let mut canvas = plain_canvas(&gpu);
    canvas.set_page(d, q, &p, &nb, &store);
    [(240, 400), (200, 400), (240, 400)].map(|size| {
      let before = canvas.page_renders();
      let got = render_to_rgba(d, q, &mut canvas, &view(size, 1.0, Point::ZERO));
      let mut fresh = plain_canvas(&gpu);
      fresh.set_page(d, q, &p, &nb, &store);
      let want = render_to_rgba(d, q, &mut fresh, &view(size, 1.0, Point::ZERO));
      assert_close(&got, &want, 1, &format!("{size:?}"));
      canvas.page_renders() - before
    })
  };
  assert_eq!(drawn(1, 1), [1, 0, 1]);
  assert_eq!(drawn(100, 1), [1, 0, 0]);
  assert_eq!(drawn(1, 40), [1, 0, 0]);
}

/// A PDF page that comes into sight at the edge, or leaves it, has nothing else drawn again.
#[test]
fn another_size_keeps_the_page_beside_a_pdf_page_that_comes_or_goes() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (nb, store, mut p, bytes) = pdf_notebook();
  p.blocks
    .push(Block::new(Point::new(900.0, 10.0), p.blocks[0].content.clone()));
  let file = oxnote_pdf::open(bytes).unwrap();
  let settled = |canvas: &mut Canvas, size| {
    let v = view(size, 1.0, Point::ZERO);
    loop {
      let got = render_to_rgba(d, q, canvas, &v);
      if fulfill_pdf(canvas, file.as_ref()) == 0 {
        return got;
      }
    }
  };
  let fresh = |size| {
    let mut canvas = plain_canvas(&gpu);
    canvas.set_page(d, q, &p, &nb, &store);
    settled(&mut canvas, size)
  };
  let mut canvas = plain_canvas(&gpu);
  canvas.set_page(d, q, &p, &nb, &store);
  // both pages, so that their tiles are there
  let (both, one) = ((1400, 200), (150, 200));
  settled(&mut canvas, both);
  let renders = canvas.page_renders();
  for size in [one, both, (220, 260), (140, 200), both] {
    let got = settled(&mut canvas, size);
    let second = canvas.frame_stats().pdf_uploads;
    assert_eq!(second, 0, "its tile is there already");
    assert_close(&got, &fresh(size), 1, &format!("{size:?}"));
    assert_eq!(canvas.page_renders(), renders, "{size:?}: only the strip");
  }
}

/// A frame drawn from the cached page with new wet ink is exactly the frame a fresh canvas renders.
#[test]
fn cached_frame_equals_full_render() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut nb, mut store) = (Notebook::new("t"), MemoryAssetStore::new());
  let (p, _) = cache_page(&mut nb, &mut store);
  let (_, pen, hl, added, _) = incremental_scene();
  let size = (200, 120);
  let v = view(size, 1.0, Point::ZERO);
  let mut canvas = plain_canvas(&gpu);
  canvas.set_page(d, q, &p, &nb, &store);
  canvas.set_wet(d, q, std::slice::from_ref(&pen));
  render_to_rgba(d, q, &mut canvas, &v);
  let renders = canvas.page_renders();
  canvas.set_wet(d, q, std::slice::from_ref(&added));
  let cached = render_to_rgba(d, q, &mut canvas, &v);
  assert_eq!(canvas.page_renders(), renders, "the second frame comes from the cache");

  let mut fresh = plain_canvas(&gpu);
  fresh.set_page(d, q, &p, &nb, &store);
  fresh.set_wet(d, q, std::slice::from_ref(&added));
  assert!(cached == render_to_rgba(d, q, &mut fresh, &v), "cached frame differs");
  // a wet highlighter is drawn below the page's ink: the page is rendered again, and still matches
  canvas.set_wet(d, q, &[added.clone(), hl.clone()]);
  fresh.set_wet(d, q, &[added, hl]);
  assert!(render_to_rgba(d, q, &mut canvas, &v) == render_to_rgba(d, q, &mut fresh, &v));
}

/// One translucent stroke of 2 999 segments (three culling runs) left to right over 900 pt.
fn three_run_page() -> Page {
  let points = (0..3000)
    .map(|i| {
      let x = 10.0 + i as f32 * 0.3;
      InkPoint::new(x, 40.0 + 20.0 * (x / 15.0).sin())
    })
    .collect();
  page(vec![Block::new(
    Point::ZERO,
    BlockContent::Ink(InkContent {
      strokes: vec![stroke(InkTool::Pen, Color::rgba(30, 60, 200, 160), 1.5, points)],
    }),
  )])
}

/// A view showing only the middle run draws what a wider view shows there.
#[test]
fn culled_view_matches() {
  let Some(gpu) = gpu() else { return };
  let (nb, store) = (Notebook::new("t"), MemoryAssetStore::new());
  let p = three_run_page();
  // the middle run covers x 317..624 pt; 150 pt = 200 px at zoom 1
  let size = (200, 90);
  let middle = render(&gpu, &p, &nb, &store, view(size, 1.0, Point::new(390.0, 0.0)));
  check_with("culled_middle", size, &middle, DEFAULT);
  let wide_size = (1240, 90);
  let wide = render(&gpu, &p, &nb, &store, view(wide_size, 1.0, Point::new(0.0, 0.0)));
  let x0 = (390.0 * View::new(size, 1.0).px_per_pt()) as usize;
  let crop: Vec<u8> = (0..size.1 as usize)
    .flat_map(|y| {
      let start = (y * wide_size.0 as usize + x0) * 4;
      wide[start..start + size.0 as usize * 4].to_vec()
    })
    .collect();
  assert!(middle.chunks(4).any(|px| px != WHITE), "the middle run draws");
  let share = mismatch_with(&middle, &crop, 2);
  assert!(
    share == 0.0,
    "culled view differs from the wide view in {:.3} %",
    share * 100.0
  );
}

/// Every content change renders the page again; wet ink alone does not.
#[test]
fn cache_invalidated_by_content_changes() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut nb, mut store, pdf_page, bytes) = pdf_notebook();
  let file = oxnote_pdf::open(bytes).expect("test pdf");
  let (cached, ink) = cache_page(&mut nb, &mut store);
  let mut p = pdf_page;
  p.blocks.extend(cached.blocks);
  let disc = {
    let bytes = disc_png();
    let hash = store.put(bytes.clone());
    nb.add_asset(hash, bytes.len() as u64, "image/png".into(), None)
  };
  let third = {
    let img = image::RgbaImage::from_pixel(16, 16, image::Rgba([10, 200, 90, 255]));
    let mut out = Vec::new();
    img
      .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
      .unwrap();
    let size = out.len() as u64;
    nb.add_asset(store.put(out), size, "image/png".into(), None)
  };
  for (x, asset) in [(250.0, disc), (300.0, third)] {
    p.blocks.push(Block::new(
      Point::new(x, 10.0),
      BlockContent::Image(ImageContent {
        asset: Some(asset),
        ..Default::default()
      }),
    ));
  }
  let (_, pen, hl, added, _) = incremental_scene();
  let size = (360, 240);
  let v = view(size, 1.0, Point::ZERO);
  let t = target(&gpu, size);
  let mut canvas = plain_canvas(&gpu);
  canvas.set_upload_budget(1);
  canvas.set_page(d, q, &p, &nb, &store);
  assert!(canvas.is_loading(), "one image per frame");
  let frame = |canvas: &mut Canvas, v: &View| {
    let before = canvas.page_renders();
    canvas.render(d, q, &t, v);
    fulfill_pdf(canvas, file.as_ref());
    canvas.page_renders() - before
  };
  // images arrive one per frame, PDF tiles after the first frames; then the page stays cached
  while canvas.is_loading() && canvas.pdf_upload_bytes_waiting() == 0 {
    assert_eq!(frame(&mut canvas, &v), 1, "an image upload renders the page");
  }
  canvas.set_upload_budget(oxnote_canvas::DEFAULT_UPLOAD_BUDGET);
  while canvas.is_loading() || canvas.pdf_upload_bytes_waiting() > 0 {
    frame(&mut canvas, &v);
  }
  frame(&mut canvas, &v);
  frame(&mut canvas, &v);
  assert_eq!(frame(&mut canvas, &v), 0, "nothing changed");
  canvas.set_wet(d, q, std::slice::from_ref(&pen));
  assert_eq!(frame(&mut canvas, &v), 0, "set_wet");
  // the desktop hands over every pen sample's changes, usually none
  canvas.update_strokes(d, q, None, []);
  canvas.remove_strokes(d, q, &[(ink.id, StrokeId::new())]);
  assert_eq!(frame(&mut canvas, &v), 0, "no stroke changed");

  canvas.add_strokes(d, q, ink.id, ink.position, std::slice::from_ref(&added));
  assert_eq!(frame(&mut canvas, &v), 1, "add_strokes");
  assert_eq!(frame(&mut canvas, &v), 0);
  canvas.remove_strokes(d, q, &[(ink.id, added.id)]);
  assert_eq!(frame(&mut canvas, &v), 1, "remove_strokes");
  let moved = view(size, 1.0, Point::new(1.0, 0.0));
  assert_eq!(frame(&mut canvas, &moved), 1, "view change");
  assert_eq!(frame(&mut canvas, &moved), 0);

  // zoomed in, sharp tiles are missing: a miss until they arrive, then cached again
  let zoomed = view(size, 2.0, Point::new(20.0, 20.0));
  assert_eq!(frame(&mut canvas, &zoomed), 1);
  let mut renders = 0;
  while canvas.pdf_upload_bytes_waiting() > 0 {
    renders += frame(&mut canvas, &zoomed);
  }
  assert_eq!(renders, 1, "set_pdf_tile, with its last strip");
  assert_eq!(frame(&mut canvas, &zoomed), 0);

  let patches = canvas.page_patches();
  canvas.set_wet(d, q, &[pen.clone(), hl.clone()]);
  for _ in 0..3 {
    assert_eq!(frame(&mut canvas, &zoomed), 0, "a wet highlighter");
  }
  assert_eq!(canvas.page_patches(), patches + 1, "its surroundings, once");
  canvas.set_wet(d, q, std::slice::from_ref(&pen));
  assert_eq!(frame(&mut canvas, &zoomed), 0);
  assert_eq!(canvas.page_patches(), patches + 2, "without it again");

  canvas.clear_page();
  assert_eq!(frame(&mut canvas, &zoomed), 1, "clear_page");
  assert_eq!(frame(&mut canvas, &zoomed), 0);
}

/// Cached frames keep the visible PDF tiles alive: no tile is evicted or requested again while only wet ink changes.
#[test]
fn pdf_tiles_survive_cached_frames() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (nb, store, p, bytes) = pdf_notebook();
  let file = oxnote_pdf::open(bytes).expect("test pdf");
  let mut canvas = plain_canvas(&gpu);
  canvas.set_page(d, q, &p, &nb, &store);
  let size = (360, 240);
  let v = view(size, 1.0, Point::ZERO);
  render_to_rgba(d, q, &mut canvas, &v);
  assert!(fulfill_pdf(&mut canvas, file.as_ref()) > 0);
  // only tiles drawn in the last frame survive eviction
  canvas.set_pdf_budget(0);
  let first = render_to_rgba(d, q, &mut canvas, &v);
  let bytes = canvas.pdf_cache_bytes();
  assert!(bytes > 0);
  let renders = canvas.page_renders();
  // the visible PDF page block covers x 10..160, y 10..222 pt; wet ink goes to its right
  let k = v.px_per_pt();
  let pdf_px = |rgba: &[u8]| -> Vec<u8> {
    (0..((222.0 * k) as usize).min(size.1 as usize))
      .flat_map(|y| {
        let start = (y * size.0 as usize + (10.0 * k) as usize) * 4;
        rgba[start..start + (150.0 * k) as usize * 4].to_vec()
      })
      .collect()
  };
  for i in 0..50 {
    let points = (0..2 + i)
      .map(|j| InkPoint::new(180.0 + j as f32, 20.0 + j as f32))
      .collect();
    canvas.set_wet(d, q, &[stroke(InkTool::Pen, Color::BLACK, 2.0, points)]);
    let rgba = render_to_rgba(d, q, &mut canvas, &v);
    assert!(canvas.take_pdf_requests().is_empty(), "frame {i} requested tiles again");
    assert!(pdf_px(&rgba) == pdf_px(&first), "frame {i} changed the PDF");
  }
  assert_eq!(canvas.page_renders(), renders, "every frame came from the cache");
  assert_eq!(canvas.pdf_cache_bytes(), bytes, "no visible tile was evicted");
  // a content change renders the page again from the tiles still cached
  canvas.set_wet(d, q, &[]);
  canvas.clear_page();
  canvas.set_page(d, q, &p, &nb, &store);
  let again = render_to_rgba(d, q, &mut canvas, &v);
  assert!(canvas.take_pdf_requests().is_empty(), "tiles stayed cached");
  assert!(pdf_px(&again) == pdf_px(&first));
}

/// View of `bounds` scaled to fit `size`, top-left aligned.
fn fit_view(size: (u32, u32), bounds: oxnote_core::Rect) -> View {
  let mut v = View::new(size, 1.0);
  v.zoom = (size.0 as f32 / bounds.size.width).min(size.1 as f32 / bounds.size.height) / v.scale;
  v.origin = bounds.origin;
  v
}

/// Mean absolute channel difference and the largest one.
fn channel_diff(a: &[u8], b: &[u8]) -> (f64, u8) {
  let sum: u64 = a.iter().zip(b).map(|(x, y)| u64::from(x.abs_diff(*y))).sum();
  let max = a.iter().zip(b).map(|(x, y)| x.abs_diff(*y)).max().unwrap_or(0);
  (sum as f64 / a.len() as f64, max)
}

/// Whole-page views draw simplified ink: close to full detail, at a fraction of the segments.
#[test]
fn coarse_full_page_close_to_full_detail() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (nb, store) = (Notebook::new("t"), MemoryAssetStore::new());
  let p = oxnote_core::synthetic::ink_page(2_000);
  let mut canvas = plain_canvas(&gpu);
  canvas.set_page(d, q, &p, &nb, &store);
  let bounds = canvas.page_bounds().expect("bounds");
  // the whole page (level 2), and its top 2000 pt (level 1)
  let full = fit_view((240, 720), bounds);
  let top = fit_view(
    (300, 400),
    oxnote_core::Rect::new(bounds.origin.x, bounds.origin.y, bounds.size.width, 2000.0),
  );
  assert_eq!(oxnote_canvas::detail::level_for(full.px_per_pt()), 2);
  assert_eq!(oxnote_canvas::detail::level_for(top.px_per_pt()), 1);
  for (name, v, level) in [("coarse_full_page", full, 2), ("coarse_top", top, 1)] {
    canvas.set_detail_level(None);
    let coarse = render_to_rgba(d, q, &mut canvas, &v);
    canvas.set_detail_level(Some(level));
    assert!(
      render_to_rgba(d, q, &mut canvas, &v) == coarse,
      "{name}: zoom picks level {level}"
    );
    canvas.set_detail_level(Some(0));
    let detailed = render_to_rgba(d, q, &mut canvas, &v);
    assert!(coarse != detailed, "{name}: the coarse level draws other segments");
    let (mean, max) = channel_diff(&coarse, &detailed);
    // the 0.5 px geometric error moves the edges of opaque ink, up to 128 per channel; with the OneNote pressure curve
    // (M15-3) less of the ink is a faded hairline, so level 1's measured max rose from 57 to 86 (level 2: 53)
    let max_bound = if level == 1 { 96 } else { 64 };
    assert!(mean <= 1.0 && max <= max_bound, "{name}: mean {mean:.3}, max {max}");
    check_with(name, v.size_px, &coarse, DEFAULT);
  }
}

/// A removed stroke disappears at every level of detail, highlighters included.
#[test]
fn hidden_stroke_hidden_at_every_level() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (nb, store) = (Notebook::new("t"), MemoryAssetStore::new());
  let line = |y: f32, tool, color, width| {
    let points = (0..400)
      .map(|i| InkPoint::new(i as f32 * 5.0, y + (i as f32 * 0.05).sin() * 60.0))
      .collect();
    stroke(tool, color, width, points)
  };
  let keep = line(100.0, InkTool::Pen, Color::rgb(20, 40, 160), 12.0);
  let doomed = line(300.0, InkTool::Pen, Color::rgb(200, 30, 30), 16.0);
  let doomed_hl = line(500.0, InkTool::Highlighter, Color::rgb(255, 0, 255), 40.0);
  let block = |strokes: Vec<Stroke>| Block::new(Point::new(10.0, 10.0), BlockContent::Ink(InkContent { strokes }));
  let start = block(vec![keep.clone(), doomed.clone(), doomed_hl.clone()]);
  let id = start.id;
  let mut kept = block(vec![keep]);
  kept.id = id;
  let size = (100, 40);
  let v = fit_view(size, oxnote_core::Rect::new(0.0, 0.0, 2020.0, 700.0));
  assert_eq!(oxnote_canvas::detail::level_for(v.px_per_pt()), 2);
  let mut canvas = plain_canvas(&gpu);
  canvas.set_page(d, q, &page(vec![start]), &nb, &store);
  let before = render_to_rgba(d, q, &mut canvas, &v);
  canvas.remove_strokes(d, q, &[(id, doomed.id), (id, doomed_hl.id)]);
  let after = render_to_rgba(d, q, &mut canvas, &v);
  assert!(before != after);
  check_with("hidden_stroke_full_page", size, &after, DEFAULT);
  let mut fresh = plain_canvas(&gpu);
  fresh.set_page(d, q, &page(vec![kept]), &nb, &store);
  for level in 0..3 {
    canvas.set_detail_level(Some(level));
    fresh.set_detail_level(Some(level));
    let hidden = render_to_rgba(d, q, &mut canvas, &v);
    let expected = render_to_rgba(d, q, &mut fresh, &v);
    let share = mismatch_with(&hidden, &expected, 2);
    assert!(
      share == 0.0,
      "level {level}: differs in {:.3} % of pixels",
      share * 100.0
    );
  }
}

/// Storage windows of a coarse level are built the first time it is drawn, not at upload.
#[test]
fn unused_levels_build_no_windows() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (nb, store) = (Notebook::new("t"), MemoryAssetStore::new());
  let p = three_run_page();
  let mut canvas = plain_canvas(&gpu);
  canvas.set_page(d, q, &p, &nb, &store);
  let v = view((200, 90), 1.0, Point::ZERO);
  render_to_rgba(d, q, &mut canvas, &v);
  assert_eq!(
    canvas.owner_bind_groups_built(),
    1,
    "one window for full detail, as before levels"
  );
  let whole = fit_view((200, 90), oxnote_core::Rect::new(0.0, 0.0, 4000.0, 1800.0));
  assert_eq!(oxnote_canvas::detail::level_for(whole.px_per_pt()), 2);
  render_to_rgba(d, q, &mut canvas, &whole);
  render_to_rgba(d, q, &mut canvas, &v);
  render_to_rgba(d, q, &mut canvas, &whole);
  assert_eq!(canvas.owner_bind_groups_built(), 2, "level 2 built once, level 1 never");
}

/// A pen stroke, a thin 50 %-alpha stroke and a highlighter in one ink block at the page origin, apart enough that
/// moving one by (40, 10) overlaps nothing; plus a stroke to add after the upload.
fn lift_scene() -> (Block, Stroke, Stroke, Stroke, Stroke) {
  let pen = stroke(InkTool::Pen, Color::rgb(20, 40, 160), 3.0, wave(10.0, 20.0, 40, true));
  let thin = stroke(
    InkTool::Pen,
    Color::rgba(0, 0, 0, 128),
    0.75,
    uneven_points(10.0, 170.0, (1.5, 4.5), |x| 70.0 + 8.0 * (x / 20.0).sin()),
  );
  let hl = stroke(
    InkTool::Highlighter,
    Color::rgb(255, 230, 0),
    12.0,
    wave(10.0, 110.0, 20, false),
  );
  let added = stroke(InkTool::Pen, Color::rgb(200, 30, 30), 2.0, wave(10.0, 150.0, 30, true));
  let ink = Block::new(
    Point::ZERO,
    BlockContent::Ink(InkContent {
      strokes: vec![pen.clone(), thin.clone(), hl.clone()],
    }),
  );
  (ink, pen, thin, hl, added)
}

fn moved(s: &Stroke, by: Point) -> Stroke {
  let mut s = s.clone();
  s.points.translate(by.x, by.y);
  s
}

/// The lifted canvas: `lift_scene` uploaded, its added stroke drawn on top.
fn lift_canvas(gpu: &Gpu, ink: &Block, added: &Stroke) -> Canvas {
  let (d, q) = (&gpu.device, &gpu.queue);
  let mut canvas = plain_canvas(gpu);
  canvas.set_page(
    d,
    q,
    &page(vec![ink.clone()]),
    &Notebook::new("t"),
    &MemoryAssetStore::new(),
  );
  canvas.add_strokes(d, q, ink.id, ink.position, std::slice::from_ref(added));
  canvas
}

/// Dropping a selection replaces its strokes in one upload, however many: one per stroke ran out of GPU memory on a
/// page of 20,000. The page looks as if they were replaced one by one.
#[test]
fn a_dropped_selection_uploads_once() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (ink, pen, thin, hl, added) = lift_scene();
  let v = view((320, 260), 1.0, Point::ZERO);
  let by = Point::new(40.0, 10.0);
  let selected = [&pen, &thin, &hl, &added];
  let moved: Vec<Stroke> = selected.iter().map(|s| moved(s, by)).collect();
  let mut canvas = lift_canvas(&gpu, &ink, &added);
  let before = canvas.added_uploads();
  let removed = selected.iter().map(|s| StrokeChange::Remove((ink.id, s.id)));
  let dropped = moved.iter().map(|s| StrokeChange::Add(ink.id, ink.position, s));
  // the second round is a later drag of the same strokes before the page was prepared again
  canvas.update_strokes(
    d,
    q,
    None,
    removed.clone().chain(dropped.clone()).chain(removed).chain(dropped),
  );
  assert_eq!(canvas.added_uploads(), before + 1);
  let mut expected = lift_canvas(&gpu, &ink, &added);
  for (old, new) in selected.iter().zip(&moved) {
    expected.remove_strokes(d, q, &[(ink.id, old.id)]);
    expected.add_strokes(d, q, ink.id, ink.position, std::slice::from_ref(new));
  }
  assert!(render_to_rgba(d, q, &mut canvas, &v) == render_to_rgba(d, q, &mut expected, &v));
}

/// 199 Ctrl+Z repeats queued through `CommandQueue` + `Editor::undo_many_budget` produce one store append, one GPU
/// upload, one page render, and the exact same pixels as a freshly prepared page.
#[test]
fn a_coalesced_undo_burst_uploads_and_renders_once() {
  use oxnote_core::{Section, SectionEntry, SectionId};
  use oxnote_editor::{CommandHost, CommandQueue, Editor, EditorError, Motion, UndoBatch};
  use oxnote_store::{MemoryStorage, Store, into_ops};
  use uuid::Uuid;

  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);

  let mut nb = Notebook::new("t");
  let initial_page = page(vec![]);
  let page_id = initial_page.id;
  nb.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "S".into(),
    color: None,
    pages: vec![initial_page],
  }));
  let mut store = Store::create(MemoryStorage::new(), nb.id, Uuid::from_u128(1)).unwrap();
  store.apply(into_ops(nb.clone()), 0).unwrap();
  let mut ed = Editor::new(store);
  ed.open_page(page_id).unwrap();
  ed.take_delta();

  let mut canvas = Canvas::new(d, q, wgpu::TextureFormat::Rgba8Unorm);
  canvas.set_page(d, q, &ed.page().unwrap(), &nb, &MemoryAssetStore::new());
  for i in 0..200 {
    let y = 10.0 + i as f32 * 1.2;
    ed.add_stroke(Stroke {
      id: StrokeId::new(),
      tool: InkTool::Pen,
      color: Color::BLACK,
      width: 1.5,
      fit_to_curve: false,
      flat_ends: false,
      points: vec![InkPoint::new(10.0, y), InkPoint::new(60.0, y)].into(),
    })
    .unwrap();
  }
  let add_delta = ed.take_delta();
  canvas.update_strokes(
    d,
    q,
    None,
    add_delta
      .added_strokes
      .iter()
      .map(|(b, o, s)| StrokeChange::Add(*b, *o, s)),
  );
  assert_eq!(canvas.added_strokes(), 200);
  let v = view((320, 260), 1.0, Point::ZERO);
  let t = target(&gpu, (320, 260));
  canvas.render(d, q, &t, &v);

  struct TestHost<'a>(&'a mut Editor<MemoryStorage>);
  impl CommandHost for TestHost<'_> {
    fn refuse_paused(&mut self) -> bool {
      false
    }
    fn undo_many(&mut self, count: usize, rem: &mut dyn FnMut() -> u64) -> Option<Result<UndoBatch, EditorError>> {
      Some(self.0.undo_many_budget(count, rem))
    }
    fn redo_many(&mut self, count: usize, rem: &mut dyn FnMut() -> u64) -> Option<Result<UndoBatch, EditorError>> {
      Some(self.0.redo_many_budget(count, rem))
    }
    fn delete_selection(&mut self) -> bool {
      false
    }
    fn text_insert(&mut self, _: &str) -> bool {
      false
    }
    fn text_enter(&mut self, _: usize) -> bool {
      false
    }
    fn text_backspace(&mut self, _: usize) -> bool {
      false
    }
    fn text_delete(&mut self, _: usize) -> bool {
      false
    }
    fn text_move(&mut self, _: Motion, _: bool, _: usize) -> bool {
      false
    }
    fn refresh_text_layout(&mut self) {}
    fn text_vertical(&mut self, _: bool, _: bool) {}
    fn text_toggle_bold(&mut self) -> bool {
      false
    }
    fn text_toggle_italic(&mut self) -> bool {
      false
    }
    fn text_blur(&mut self) -> bool {
      false
    }
    fn fit_width(&mut self) {}
    fn record_result(&mut self, res: Result<(), EditorError>) {
      res.unwrap();
    }
  }

  let mut cmd_queue = CommandQueue::new();
  cmd_queue.push_undo_for(false, &ed);
  for _ in 1..199 {
    cmd_queue.push_undo_for(true, &ed);
  }
  assert_eq!(cmd_queue.len(), 1);

  let ops_before = ed.store().unwrap().op_count();
  let uploads_before = canvas.added_uploads();
  let renders_before = canvas.page_renders();
  let res = cmd_queue.flush(&mut TestHost(&mut ed), || u64::MAX);
  assert!(res.touched_editor);
  assert!(cmd_queue.is_empty());
  assert_eq!(ed.store().unwrap().op_count() - ops_before, 1, "1 coalesced store op");

  let delta = ed.take_delta();
  assert!(delta.changed_blocks.is_empty());
  assert_eq!(delta.removed_strokes.len(), 199);
  canvas.update_strokes(
    d,
    q,
    None,
    delta
      .removed_strokes
      .iter()
      .map(|k| StrokeChange::Remove(*k))
      .chain(delta.added_strokes.iter().map(|(b, o, s)| StrokeChange::Add(*b, *o, s))),
  );
  let actual_rgba = render_to_rgba(d, q, &mut canvas, &v);
  assert_eq!(canvas.added_uploads(), uploads_before + 1);
  assert_eq!(canvas.page_renders(), renders_before + 1);
  assert_eq!(canvas.added_strokes(), 1);

  // Compare against a freshly prepared canvas of the final page
  let mut fresh = Canvas::new(d, q, wgpu::TextureFormat::Rgba8Unorm);
  fresh.set_page(d, q, &ed.page().unwrap(), &nb, &MemoryAssetStore::new());
  let expected_rgba = render_to_rgba(d, q, &mut fresh, &v);
  assert_eq!(actual_rgba, expected_rgba, "coalesced undo pixels match fresh prepare");
}

/// Dragged strokes draw from the lifted overlay at the drag offset: the same pixels as the page with those strokes
/// moved, at every level of detail, and each move of the drag draws from the page cache.
#[test]
fn lifted_selection_draws_at_offset() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (ink, pen, thin, hl, added) = lift_scene();
  let size = (320, 260);
  let v = view(size, 1.0, Point::ZERO);
  let t = target(&gpu, size);
  let by = Point::new(40.0, 10.0);
  // the host after the drop: the moved strokes replace the originals
  let expected = |lifted: &[&Stroke], level: usize| {
    let mut canvas = lift_canvas(&gpu, &ink, &added);
    let keys: Vec<_> = lifted.iter().map(|s| (ink.id, s.id)).collect();
    canvas.remove_strokes(d, q, &keys);
    let moved: Vec<Stroke> = lifted.iter().map(|s| moved(s, by)).collect();
    canvas.add_strokes(d, q, ink.id, ink.position, &moved);
    canvas.set_detail_level(Some(level));
    render_to_rgba(d, q, &mut canvas, &v)
  };
  let mut canvas = lift_canvas(&gpu, &ink, &added);
  let original = render_to_rgba(d, q, &mut canvas, &v);
  let lift = |canvas: &mut Canvas, strokes: &[&Stroke]| {
    let lifted: Vec<_> = strokes.iter().map(|s| (ink.id, ink.position, (*s).clone())).collect();
    canvas.lift(d, q, &lifted);
  };
  lift(&mut canvas, &[&pen, &added]);
  assert!(canvas.is_lifted());
  assert!(
    render_to_rgba(d, q, &mut canvas, &v) == original,
    "lifted at offset 0 looks the same"
  );
  // a drag: moves draw the cached page and the lifted overlay
  canvas.render(d, q, &t, &v);
  let renders = canvas.page_renders();
  for i in 1..=4 {
    canvas.set_lift_offset(q, Point::new(by.x * i as f32 / 4.0, by.y * i as f32 / 4.0));
    canvas.render(d, q, &t, &v);
  }
  assert_eq!(canvas.page_renders(), renders, "a move renders no page");
  for level in 0..3 {
    canvas.set_detail_level(Some(level));
    let got = render_to_rgba(d, q, &mut canvas, &v);
    assert!(
      got == expected(&[&pen, &added], level),
      "level {level}: lifted differs from moved"
    );
  }
  canvas.set_detail_level(None);
  check_with(
    "lifted_selection",
    size,
    &render_to_rgba(d, q, &mut canvas, &v),
    DEFAULT,
  );

  // a lifted highlighter still uses the page cache per move; thin translucent ink keeps its coverage links
  lift(&mut canvas, &[&pen, &thin, &hl, &added]);
  canvas.render(d, q, &t, &v);
  let hl_renders = canvas.page_renders();
  canvas.set_lift_offset(q, by);
  canvas.render(d, q, &t, &v);
  assert_eq!(
    canvas.page_renders(),
    hl_renders,
    "moving a lifted highlighter renders no page"
  );
  assert!(
    render_to_rgba(d, q, &mut canvas, &v) == expected(&[&pen, &thin, &hl, &added], 0),
    "with thin translucent ink and a highlighter"
  );

  // the drop moved them: they stay hidden until the editor's delta replaces them
  canvas.unlift(d, q, false);
  assert!(!canvas.is_lifted());
  let keys = [(ink.id, pen.id), (ink.id, thin.id), (ink.id, hl.id), (ink.id, added.id)];
  canvas.remove_strokes(d, q, &keys);
  canvas.add_strokes(
    d,
    q,
    ink.id,
    ink.position,
    &[moved(&pen, by), moved(&thin, by), moved(&hl, by), moved(&added, by)],
  );
  assert!(
    render_to_rgba(d, q, &mut canvas, &v) == expected(&[&pen, &thin, &hl, &added], 0),
    "after the drop"
  );
}

/// A drag that moves nothing shows the strokes where they were: the same pixels as before the lift, the thin
/// translucent stroke included (its coverage links survive), at every level of detail.
#[test]
fn unlift_restore_shows_the_original() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (ink, pen, thin, hl, added) = lift_scene();
  let size = (320, 260);
  let mut canvas = lift_canvas(&gpu, &ink, &added);
  for zoom in [1.0, 0.03] {
    let v = view(size, zoom, Point::ZERO);
    let before = render_to_rgba(d, q, &mut canvas, &v);
    let lifted: Vec<_> = [&pen, &thin, &hl, &added]
      .iter()
      .map(|s| (ink.id, ink.position, (*s).clone()))
      .collect();
    canvas.lift(d, q, &lifted);
    canvas.set_lift_offset(q, Point::new(40.0, 10.0));
    assert!(render_to_rgba(d, q, &mut canvas, &v) != before, "zoom {zoom}: moved");
    canvas.unlift(d, q, true);
    assert!(render_to_rgba(d, q, &mut canvas, &v) == before, "zoom {zoom}: restored");
  }
  let thin_only = view(size, 4.0, Point::new(10.0, 60.0));
  let before = render_to_rgba(d, q, &mut canvas, &thin_only);
  canvas.lift(d, q, &[(ink.id, ink.position, thin.clone())]);
  canvas.unlift(d, q, true);
  assert!(
    render_to_rgba(d, q, &mut canvas, &thin_only) == before,
    "thin stroke zoomed in"
  );
}

/// A page prepared again in the middle of a drag (a background prepare) keeps the lifted strokes hidden, also strokes
/// the host replays on top of it, and shows them again on a restoring drop.
#[test]
fn lift_survives_set_prepared() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (ink, pen, _, _, added) = lift_scene();
  let size = (320, 260);
  let v = view(size, 1.0, Point::ZERO);
  let mut canvas = lift_canvas(&gpu, &ink, &added);
  let original = render_to_rgba(d, q, &mut canvas, &v);
  canvas.lift(
    d,
    q,
    &[
      (ink.id, ink.position, pen.clone()),
      (ink.id, ink.position, added.clone()),
    ],
  );
  canvas.set_lift_offset(q, Point::new(40.0, 10.0));
  let dragging = render_to_rgba(d, q, &mut canvas, &v);
  let (nb, store) = (Notebook::new("t"), MemoryAssetStore::new());
  let prepared = canvas.preparer().prepare(&page(vec![ink.clone()]), &nb, &store);
  canvas.set_prepared(d, q, prepared);
  // the host replays what it drew since the prepare started
  canvas.add_strokes(d, q, ink.id, ink.position, std::slice::from_ref(&added));
  assert!(canvas.is_lifted());
  assert!(render_to_rgba(d, q, &mut canvas, &v) == dragging, "not drawn twice");
  canvas.unlift(d, q, true);
  assert!(render_to_rgba(d, q, &mut canvas, &v) == original, "restored");

  // clear_page while lifted drops the overlay too, so a subsequent page never draws stale lifted ink
  canvas.lift(d, q, &[(ink.id, ink.position, pen.clone())]);
  canvas.set_lift_offset(q, Point::new(40.0, 10.0));
  canvas.clear_page();
  assert!(!canvas.is_lifted());
  canvas.set_page(d, q, &page(vec![]), &nb, &store);
  let mut blank = plain_canvas(&gpu);
  blank.set_page(d, q, &page(vec![]), &nb, &store);
  assert!(
    render_to_rgba(d, q, &mut canvas, &v) == render_to_rgba(d, q, &mut blank, &v),
    "clear_page clears the lifted overlay"
  );
}

/// A partial delta on drop (e.g. mid-drag undo reverting only one of two lifted strokes) restores the remaining
/// lifted stroke instead of leaving it hidden; a stale offset from an empty-lift drag does not carry into the next
/// lift.
#[test]
fn partial_delta_restores_remaining_lifted_strokes() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (ink, pen, _, _, added) = lift_scene();
  let size = (320, 260);
  let v = view(size, 1.0, Point::ZERO);
  let mut canvas = lift_canvas(&gpu, &ink, &added);
  let original = render_to_rgba(d, q, &mut canvas, &v);

  // Minor 1: set_lift_offset while nothing is lifted (e.g. block-only drag) must not shift the next lift
  canvas.set_lift_offset(q, Point::new(40.0, 10.0));
  canvas.lift(
    d,
    q,
    &[
      (ink.id, ink.position, pen.clone()),
      (ink.id, ink.position, added.clone()),
    ],
  );
  assert!(
    render_to_rgba(d, q, &mut canvas, &v) == original,
    "new lift starts at offset 0 even after an earlier unlifted offset"
  );

  // Important 1: partial delta covering only `pen` does NOT cover all lifted strokes (`added` must be restored)
  canvas.set_lift_offset(q, Point::new(40.0, 10.0));
  assert!(!canvas.lift_covered_by(&[]), "empty delta never covers a lift");
  assert!(
    canvas.lift_covered_by(&[(ink.id, pen.id), (ink.id, added.id)]),
    "full delta covers every lifted stroke"
  );
  let partial = [(ink.id, pen.id)];
  let restore = !canvas.lift_covered_by(&partial);
  assert!(restore, "partial delta must restore uncovered lifted strokes");
  canvas.unlift(d, q, restore);
  let undone_pen = moved(&pen, Point::new(0.0, 6.0));
  canvas.remove_strokes(d, q, &partial);
  canvas.add_strokes(d, q, ink.id, ink.position, std::slice::from_ref(&undone_pen));

  let mut expected = lift_canvas(&gpu, &ink, &added);
  expected.remove_strokes(d, q, &partial);
  expected.add_strokes(d, q, ink.id, ink.position, std::slice::from_ref(&undone_pen));
  assert!(
    render_to_rgba(d, q, &mut canvas, &v) == render_to_rgba(d, q, &mut expected, &v),
    "uncovered lifted stroke stays visible after partial undo"
  );
}

#[test]
fn clear_page_releases_gpu_buffers_and_resets_counters() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let mut nb = Notebook::new("clear-page");
  let mut store = MemoryAssetStore::new();
  let mut page = oxnote_core::synthetic::ink_page(50);
  for i in 0..2u8 {
    let mut png = Vec::new();
    image::RgbaImage::from_pixel(32, 32, image::Rgba([i * 100 + 20, 80, 140, 255]))
      .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
      .unwrap();
    let size = png.len() as u64;
    let asset = nb.add_asset(store.put(png), size, "image/png".into(), None);
    page.blocks.push(Block::new(
      Point::new(20.0 + f32::from(i) * 40.0, 20.0),
      BlockContent::Image(ImageContent {
        asset: Some(asset),
        size: Some(Size::new(32.0, 32.0)),
        ..Default::default()
      }),
    ));
  }

  let mut canvas = plain_canvas(&gpu);
  // tiny upload budget leaves the second image pending after set_page so is_loading() is true
  canvas.set_upload_budget(1);
  canvas.set_page(d, q, &page, &nb, &store);
  assert!(canvas.ink_gpu_bytes() > 0, "uploaded page has ink GPU bytes");
  assert!(canvas.image_cache_bytes() > 0, "first image uploaded");
  assert!(canvas.is_loading(), "second image still pending");

  canvas.clear_page();
  assert_eq!(canvas.image_cache_bytes(), 0, "clear_page drops image textures");
  assert_eq!(canvas.ink_gpu_bytes(), 0, "clear_page drops page GPU buffers");
  assert!(!canvas.is_loading(), "clear_page drops pending image uploads");
}

/// A canvas that tiles pages with more than `threshold` full-detail ink segments.
fn tiled_canvas(gpu: &Gpu, threshold: usize) -> Canvas {
  let mut canvas = plain_canvas(gpu);
  canvas.set_ink_tile_threshold(threshold);
  canvas
}

/// A line of `n` points from `a` to `b`, waving by `amp` across it.
fn line(a: Point, b: Point, n: usize, amp: f32) -> Vec<InkPoint> {
  let (dx, dy) = (b.x - a.x, b.y - a.y);
  let len = (dx * dx + dy * dy).sqrt();
  (0..n)
    .map(|i| {
      let t = i as f32 / (n - 1) as f32;
      let w = (t * 40.0).sin() * amp;
      InkPoint::with_pressure(a.x + dx * t - dy / len * w, a.y + dy * t + dx / len * w, 0.4 + 0.6 * t)
    })
    .collect()
}

/// Ink over 3 x 3 tiles of 1024 pt, in two blocks with an image and a table between them: strokes inside tiles and
/// across tile edges, thin translucent strokes of different colours crossing each other across tiles, fit-to-curve
/// and highlighter strokes. Returns the page and its ink blocks.
fn tiled_page(nb: &mut Notebook, store: &mut MemoryAssetStore) -> (Page, Block, Block) {
  let p = |x: f32, y: f32| Point::new(x, y);
  let thin = |c: Color, a, b| stroke(InkTool::Pen, c, 0.75, line(a, b, 300, 3.0));
  let mut first = vec![
    stroke(
      InkTool::Pen,
      Color::rgb(20, 40, 160),
      3.0,
      line(p(100.0, 100.0), p(900.0, 300.0), 200, 8.0),
    ),
    stroke(
      InkTool::Pen,
      Color::BLACK,
      2.0,
      line(p(800.0, 900.0), p(1300.0, 1150.0), 200, 6.0),
    ),
    thin(Color::rgba(200, 0, 0, 140), p(950.0, 980.0), p(1100.0, 1080.0)),
    thin(Color::rgba(0, 120, 0, 140), p(1100.0, 980.0), p(950.0, 1080.0)),
    curved(stroke(
      InkTool::Pen,
      Color::rgb(120, 0, 160),
      1.5,
      line(p(1500.0, 200.0), p(2900.0, 2900.0), 60, 30.0),
    )),
    stroke(
      InkTool::Highlighter,
      Color::rgb(255, 230, 0),
      14.0,
      line(p(980.0, 1000.0), p(1400.0, 1010.0), 40, 2.0),
    ),
  ];
  for i in 0..12 {
    let y = 200.0 + i as f32 * 230.0;
    let c = Color::rgba(
      (i * 20) as u8,
      60,
      200 - (i * 15) as u8,
      if i % 2 == 0 { 255 } else { 120 },
    );
    first.push(stroke(
      InkTool::Pen,
      c,
      1.0 + (i % 3) as f32,
      line(p(20.0, y), p(3050.0, y + 40.0), 400, 5.0),
    ));
  }
  let first = Block::new(Point::ZERO, BlockContent::Ink(InkContent { strokes: first }));
  let png = add_png(nb, store);
  let image = Block::new(
    p(900.0, 900.0),
    BlockContent::Image(ImageContent {
      asset: Some(png),
      size: Some(Size::new(300.0, 220.0)),
      ..Default::default()
    }),
  );
  let cell = |text: &str| TableCell {
    items: vec![TextItem::Paragraph(para(vec![TextRun::plain(text)]))],
    ..Default::default()
  };
  let table = Table {
    borders: true,
    column_widths: vec![80.0, 80.0],
    rows: vec![TableRow {
      cells: vec![cell("left"), cell("right")],
      ..Default::default()
    }],
    ..Default::default()
  };
  let text = text_block(980.0, 1130.0, 200.0, vec![TextItem::Table(table)]);
  let second = Block::new(
    p(0.0, 0.0),
    BlockContent::Ink(InkContent {
      strokes: vec![
        thin(Color::rgba(0, 0, 220, 160), p(990.0, 1000.0), p(1060.0, 1180.0)),
        stroke(
          InkTool::Pen,
          Color::rgb(200, 30, 30),
          4.0,
          line(p(700.0, 1100.0), p(2200.0, 1000.0), 300, 10.0),
        ),
      ],
    }),
  );
  (page(vec![first.clone(), image, text, second.clone()]), first, second)
}

/// Upload drops the page's CPU shapes; a tiled page never builds its full-detail ink as one shape list.
#[test]
fn cpu_shapes_dropped_after_upload() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut nb, mut store) = (Notebook::new("t"), MemoryAssetStore::new());
  let (p, ..) = tiled_page(&mut nb, &mut store);
  let segments: usize = ink_strokes(&p).iter().map(|s| s.points.len() - 1).sum();
  for threshold in [usize::MAX, 1] {
    let mut canvas = tiled_canvas(&gpu, threshold);
    let prepared = canvas.preparer().prepare(&p, &nb, &store);
    if threshold == 1 {
      assert!(
        prepared.cpu_shape_bytes() < segments * 48,
        "full detail is in tiles: {} bytes for {segments} segments",
        prepared.cpu_shape_bytes()
      );
    }
    canvas.set_prepared(d, q, prepared);
    let v = view((480, 360), 1.0, Point::ZERO);
    oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
    assert_eq!(canvas.cpu_shape_bytes(), 0, "threshold {threshold}");
    canvas.set_page(d, q, &p, &nb, &store);
    assert_eq!(canvas.cpu_shape_bytes(), 0, "threshold {threshold}: the same ink");
  }
}

/// Full detail from tiles draws exactly what one buffer draws: z-order with images, text and table borders, strokes
/// crossing tile edges, and overlapping translucent strokes of different tiles.
#[test]
fn paged_ink_matches_contiguous_exact() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut nb, mut store) = (Notebook::new("t"), MemoryAssetStore::new());
  let (p, ..) = tiled_page(&mut nb, &mut store);
  let mut one = tiled_canvas(&gpu, usize::MAX);
  let mut tiled = tiled_canvas(&gpu, 1);
  one.set_page(d, q, &p, &nb, &store);
  tiled.set_page(d, q, &p, &nb, &store);
  assert_eq!(one.page_bounds(), tiled.page_bounds());
  let bounds = tiled.page_bounds().expect("bounds");
  let views = [
    ("whole page at full detail", fit_view((500, 500), bounds), Some(0)),
    ("whole page", fit_view((500, 500), bounds), None),
    (
      "tile corner at 100 %",
      view((480, 360), 1.0, Point::new(900.0, 920.0)),
      Some(0),
    ),
    (
      "tile edge at 300 %",
      view((300, 300), 3.0, Point::new(990.0, 990.0)),
      None,
    ),
  ];
  for (name, v, level) in views {
    one.set_detail_level(level);
    tiled.set_detail_level(level);
    let expected = render_to_rgba(d, q, &mut one, &v);
    let got = render_to_rgba(d, q, &mut tiled, &v);
    assert!(expected.chunks(4).any(|px| px != WHITE), "{name}: draws");
    let share = mismatch_with(&got, &expected, 0);
    assert!(share == 0.0, "{name}: differs in {:.4} % of pixels", share * 100.0);
  }
  assert!(tiled.ink_tiles_resident() > 1);
}

/// A tile not uploaded yet draws level 1 in its place (no hole), and the page is kept like that until the tile is there:
/// the next frame with a budget draws full detail.
#[test]
fn missing_l0_tile_falls_back_to_level_1() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut nb, mut store) = (Notebook::new("t"), MemoryAssetStore::new());
  let (p, ..) = tiled_page(&mut nb, &mut store);
  let v = view((480, 360), 1.0, Point::new(900.0, 920.0));
  let mut one = tiled_canvas(&gpu, usize::MAX);
  one.set_page(d, q, &p, &nb, &store);
  let exact = render_to_rgba(d, q, &mut one, &v);
  one.set_detail_level(Some(1));
  let coarse = render_to_rgba(d, q, &mut one, &v);

  let mut canvas = tiled_canvas(&gpu, 1);
  canvas.set_detail_level(Some(0));
  canvas.set_page(d, q, &p, &nb, &store);
  canvas.set_ink_upload_budget(0);
  let first = oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
  assert!(canvas.is_loading(), "tiles still to upload");
  assert_eq!(canvas.ink_tiles_resident(), 0);
  assert!(first != exact);
  let (mean, max) = channel_diff(&first, &coarse);
  assert!(
    mean <= 0.5 && max <= 128,
    "level 1 where tiles are missing: mean {mean:.3}, max {max}"
  );
  let (mean, _) = channel_diff(&first, &exact);
  assert!(mean <= 4.0, "close to full detail: mean {mean:.3}");
  let renders = canvas.page_renders();
  oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
  assert_eq!(canvas.page_renders(), renders, "nothing new to draw");

  canvas.set_ink_upload_budget(oxnote_canvas::ink_tiles::DEFAULT_INK_UPLOAD_BUDGET);
  let second = oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
  assert!(!canvas.is_loading());
  assert!(second == exact, "full detail once uploaded");
}

/// With one tile in view uploaded and its neighbour not yet, each stroke is drawn once, at full detail or at level 1,
/// in page order: straight strokes look the same at both levels, so the frame equals full detail; a stroke drawn
/// twice darkens its translucent ink, and a reordered one changes the colour where strokes cross.
#[test]
fn mixed_resident_and_missing_tiles_draw_each_stroke_once_in_order() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (nb, store) = (Notebook::new("t"), MemoryAssetStore::new());
  let p = |x: f32, y: f32| Point::new(x, y);
  let thick = |c: Color, a, b| stroke(InkTool::Pen, c, 6.0, line(a, b, 2, 0.0));
  // left tile, right tile, left, right: each crosses the edge at x = 1024 into the other tile
  let strokes = vec![
    thick(Color::rgba(220, 0, 0, 120), p(900.0, 100.0), p(1100.0, 160.0)),
    thick(Color::rgba(0, 160, 0, 120), p(1200.0, 100.0), p(980.0, 170.0)),
    thick(Color::rgba(0, 0, 220, 120), p(930.0, 180.0), p(1090.0, 90.0)),
    thick(Color::rgba(0, 0, 0, 255), p(1150.0, 120.0), p(1000.0, 140.0)),
    thick(Color::rgba(200, 120, 0, 120), p(960.0, 110.0), p(1180.0, 130.0)),
  ];
  let p0 = page(vec![Block::new(Point::ZERO, BlockContent::Ink(InkContent { strokes }))]);
  let v = view((320, 160), 1.0, p(880.0, 60.0));
  let mut one = tiled_canvas(&gpu, usize::MAX);
  one.set_page(d, q, &p0, &nb, &store);
  let exact = render_to_rgba(d, q, &mut one, &v);
  one.set_detail_level(Some(1));
  assert!(
    render_to_rgba(d, q, &mut one, &v) == exact,
    "straight strokes are the same at level 1"
  );

  let mut canvas = tiled_canvas(&gpu, 1);
  canvas.set_detail_level(Some(0));
  canvas.set_page(d, q, &p0, &nb, &store);
  // a stroke per frame
  canvas.set_ink_upload_budget(48);
  let mut mixed = oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
  while canvas.ink_tiles_resident() == 0 {
    mixed = oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
  }
  assert!(canvas.is_loading());
  let share = mismatch_with(&mixed, &exact, 0);
  assert!(share == 0.0, "mixed frame differs in {:.4} % of pixels", share * 100.0);
  assert!(render_to_rgba(d, q, &mut canvas, &v) == exact);
}

/// Tiles a full-detail frame kept over the budget are evicted once the view zooms out to a coarse level.
#[test]
fn zooming_out_to_a_coarse_level_evicts_tiles_over_budget() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut nb, mut store) = (Notebook::new("t"), MemoryAssetStore::new());
  let (p, ..) = tiled_page(&mut nb, &mut store);
  let mut canvas = tiled_canvas(&gpu, 1);
  canvas.set_detail_level(Some(0));
  canvas.set_ink_budget(1);
  canvas.set_page(d, q, &p, &nb, &store);
  render_to_rgba(d, q, &mut canvas, &view((480, 360), 1.0, Point::new(900.0, 920.0)));
  assert!(canvas.ink_tiles_resident() > 1, "the frame's tiles stay while drawn");
  canvas.set_detail_level(None);
  let bounds = canvas.page_bounds().expect("bounds");
  render_to_rgba(d, q, &mut canvas, &fit_view((500, 500), bounds));
  assert_eq!(canvas.ink_tiles_resident(), 0, "evicted at a coarse level");
}

/// A page prepared again while strokes are lifted (a sync brought a change to one of them): a cancelled drag shows
/// the strokes as on the new page, not the copies taken when they were lifted.
#[test]
fn unlift_after_reprepare_restores_the_current_strokes() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (nb, store) = (Notebook::new("t"), MemoryAssetStore::new());
  let (p, ink, a, _) = two_tile_page();
  let BlockContent::Ink(content) = &ink.content else {
    unreachable!()
  };
  let mut changed = ink.clone();
  if let BlockContent::Ink(c) = &mut changed.content {
    // recoloured, and fewer points
    c.strokes[0].color = Color::rgb(0, 160, 60);
    let s = &mut c.strokes[1];
    s.color = Color::rgba(200, 0, 0, 128);
    s.points = s.points.iter().step_by(3).collect();
  }
  let new_page = page(vec![changed]);
  for threshold in [usize::MAX, 1] {
    let mut fresh = tiled_canvas(&gpu, threshold);
    fresh.set_page(d, q, &new_page, &nb, &store);
    let expected = render_to_rgba(d, q, &mut fresh, &a);
    let mut canvas = tiled_canvas(&gpu, threshold);
    canvas.set_page(d, q, &p, &nb, &store);
    render_to_rgba(d, q, &mut canvas, &a);
    let lifted: Vec<_> = content.strokes[..2]
      .iter()
      .map(|s| (ink.id, Point::new(10.0, 10.0), s.clone()))
      .collect();
    canvas.lift(d, q, &lifted);
    canvas.set_lift_offset(q, Point::new(30.0, 20.0));
    render_to_rgba(d, q, &mut canvas, &a);
    canvas.set_page(d, q, &new_page, &nb, &store);
    render_to_rgba(d, q, &mut canvas, &a);
    canvas.unlift(d, q, true);
    let got = render_to_rgba(d, q, &mut canvas, &a);
    let share = mismatch_with(&got, &expected, 0);
    assert!(
      share == 0.0,
      "threshold {threshold}: differs in {:.4} % of pixels",
      share * 100.0
    );
  }
}

/// Two tiles 3000 pt apart, each with a few strokes, and views on each at 100 %.
fn two_tile_page() -> (Page, Block, View, View) {
  let p = |x: f32, y: f32| Point::new(x, y);
  let strokes = vec![
    stroke(
      InkTool::Pen,
      Color::rgb(20, 40, 160),
      3.0,
      line(p(20.0, 40.0), p(280.0, 60.0), 80, 6.0),
    ),
    stroke(
      InkTool::Pen,
      Color::rgba(0, 0, 0, 128),
      0.75,
      line(p(30.0, 120.0), p(290.0, 70.0), 200, 4.0),
    ),
    curved(stroke(
      InkTool::Pen,
      Color::rgb(200, 30, 30),
      2.0,
      line(p(40.0, 150.0), p(260.0, 170.0), 12, 15.0),
    )),
    stroke(
      InkTool::Highlighter,
      Color::rgb(255, 230, 0),
      12.0,
      line(p(20.0, 200.0), p(280.0, 205.0), 20, 2.0),
    ),
    stroke(
      InkTool::Pen,
      Color::BLACK,
      2.0,
      line(p(20.0, 3040.0), p(280.0, 3100.0), 80, 6.0),
    ),
  ];
  let ink = Block::new(Point::new(10.0, 10.0), BlockContent::Ink(InkContent { strokes }));
  let size = (320, 260);
  (
    page(vec![ink.clone()]),
    ink,
    view(size, 1.0, Point::ZERO),
    view(size, 1.0, Point::new(0.0, 3000.0)),
  )
}

/// Lifting thin translucent, fit-to-curve and highlighter strokes, dragging them and dropping them where they were
/// shows the page as before, with the CPU shapes gone; on one buffer and on tiles.
#[test]
fn unlift_restore_matches_after_cpu_shapes_dropped() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (p, ink, a, _) = two_tile_page();
  let BlockContent::Ink(content) = &ink.content else {
    unreachable!()
  };
  for threshold in [usize::MAX, 1] {
    let mut canvas = tiled_canvas(&gpu, threshold);
    canvas.set_page(d, q, &p, &Notebook::new("t"), &MemoryAssetStore::new());
    upload_ink(&gpu, &mut canvas, &a);
    for (zoom, origin) in [
      (1.0, Point::ZERO),
      (4.0, Point::new(40.0, 75.0)),
      (0.3, Point::ZERO),
      (0.03, Point::ZERO),
    ] {
      let v = View { zoom, origin, ..a };
      let before = render_to_rgba(d, q, &mut canvas, &v);
      let lifted: Vec<_> = content.strokes[1..4]
        .iter()
        .map(|s| (ink.id, Point::new(10.0, 10.0), s.clone()))
        .collect();
      canvas.lift(d, q, &lifted);
      canvas.set_lift_offset(q, Point::new(40.0, 10.0));
      assert!(
        render_to_rgba(d, q, &mut canvas, &v) != before,
        "threshold {threshold}, zoom {zoom}: moved"
      );
      canvas.unlift(d, q, true);
      assert!(
        render_to_rgba(d, q, &mut canvas, &v) == before,
        "threshold {threshold}, zoom {zoom}: restored"
      );
    }
  }
}

/// An erased stroke stays erased when its tile is evicted and uploaded again.
#[test]
fn erased_stroke_stays_hidden_after_tile_eviction() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (nb, store) = (Notebook::new("t"), MemoryAssetStore::new());
  let (p, ink, a, b) = two_tile_page();
  let BlockContent::Ink(content) = &ink.content else {
    unreachable!()
  };
  let erased = content.strokes[1].id;
  let mut canvas = tiled_canvas(&gpu, 1);
  canvas.set_detail_level(Some(0));
  canvas.set_ink_budget(1);
  canvas.set_page(d, q, &p, &nb, &store);
  render_to_rgba(d, q, &mut canvas, &a);
  canvas.remove_strokes(d, q, &[(ink.id, erased)]);
  let hidden = render_to_rgba(d, q, &mut canvas, &a);
  render_to_rgba(d, q, &mut canvas, &b);
  render_to_rgba(d, q, &mut canvas, &b);
  assert_eq!(canvas.ink_tiles_resident(), 1, "the first tile was evicted");
  let again = render_to_rgba(d, q, &mut canvas, &a);
  assert!(again == hidden, "erased after the tile came back");
  let mut kept = ink.clone();
  if let BlockContent::Ink(c) = &mut kept.content {
    c.strokes.retain(|s| s.id != erased);
  }
  let mut fresh = tiled_canvas(&gpu, 1);
  fresh.set_detail_level(Some(0));
  fresh.set_page(d, q, &page(vec![kept]), &nb, &store);
  assert!(again == render_to_rgba(d, q, &mut fresh, &a));
}

/// A lifted stroke stays hidden while its tile is evicted and uploaded again, and a restoring drop shows it exactly
/// as before.
#[test]
fn lifted_stroke_restored_after_tiled_eviction() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (nb, store) = (Notebook::new("t"), MemoryAssetStore::new());
  let (p, ink, a, b) = two_tile_page();
  let BlockContent::Ink(content) = &ink.content else {
    unreachable!()
  };
  let mut canvas = tiled_canvas(&gpu, 1);
  canvas.set_detail_level(Some(0));
  canvas.set_ink_budget(1);
  canvas.set_page(d, q, &p, &nb, &store);
  let original = render_to_rgba(d, q, &mut canvas, &a);
  let lifted: Vec<_> = content.strokes[..2]
    .iter()
    .map(|s| (ink.id, Point::new(10.0, 10.0), s.clone()))
    .collect();
  canvas.lift(d, q, &lifted);
  canvas.set_lift_offset(q, Point::new(30.0, 20.0));
  let dragging = render_to_rgba(d, q, &mut canvas, &a);
  render_to_rgba(d, q, &mut canvas, &b);
  render_to_rgba(d, q, &mut canvas, &b);
  assert_eq!(canvas.ink_tiles_resident(), 1, "the first tile was evicted");
  assert!(
    render_to_rgba(d, q, &mut canvas, &a) == dragging,
    "still lifted after the tile came back"
  );
  canvas.unlift(d, q, true);
  assert!(render_to_rgba(d, q, &mut canvas, &a) == original, "restored");
  // evicted while lifted, restored while away: the tile comes back with the strokes
  canvas.lift(d, q, &lifted);
  render_to_rgba(d, q, &mut canvas, &b);
  render_to_rgba(d, q, &mut canvas, &b);
  canvas.unlift(d, q, true);
  assert!(
    render_to_rgba(d, q, &mut canvas, &a) == original,
    "restored while evicted"
  );
}

fn async_canvas(gpu: &Gpu) -> Canvas {
  Canvas::with_options(
    &gpu.device,
    &gpu.queue,
    FORMAT,
    CanvasOptions {
      system_fonts: false,
      async_images: true,
      ..Default::default()
    },
  )
}

/// Decodes what the canvas asked for, as a host's image worker does; returns the requests.
fn fulfill_images(canvas: &mut Canvas, store: &MemoryAssetStore) -> Vec<oxnote_canvas::ImageRequest> {
  let requests = canvas.take_image_requests();
  for r in &requests {
    let decoded = oxnote_core::AssetSource::asset_bytes(store, &r.key.hash)
      .and_then(|b| oxnote_canvas::decode_image(&b, r.key.max_side, r.srgb));
    match decoded {
      Some(d) => canvas.set_image(r.key, d),
      None => canvas.image_failed(r.key),
    }
  }
  requests
}

fn image_block(x: f32, y: f32, asset: oxnote_core::AssetId, size: Size) -> Block {
  Block::new(
    Point::new(x, y),
    BlockContent::Image(ImageContent {
      asset: Some(asset),
      size: Some(size),
      ..Default::default()
    }),
  )
}

fn put_png(nb: &mut Notebook, store: &mut MemoryAssetStore, img: &image::RgbaImage) -> oxnote_core::AssetId {
  let mut data = Vec::new();
  img
    .write_to(&mut std::io::Cursor::new(&mut data), image::ImageFormat::Png)
    .unwrap();
  let size = data.len() as u64;
  nb.add_asset(store.put(data), size, "image/png".into(), None)
}

#[test]
fn pdf_preview_skipped_when_pdf_asset_present() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut nb, mut store, mut p, _) = pdf_notebook();
  let png = add_png(&mut nb, &mut store);
  for b in &mut p.blocks {
    if let BlockContent::PdfPage(c) = &mut b.content {
      c.preview = Some(png);
    }
  }
  let v = view((360, 240), 1.0, Point::ZERO);
  let decoded_bytes = |prefer_pdf_tiles: bool, store: &MemoryAssetStore| {
    let mut canvas = Canvas::with_options(
      d,
      q,
      FORMAT,
      CanvasOptions {
        system_fonts: false,
        prefer_pdf_tiles,
        ..Default::default()
      },
    );
    canvas.set_page(d, q, &p, &nb, store);
    render_to_rgba(d, q, &mut canvas, &v);
    canvas.image_cache_bytes()
  };
  assert_eq!(decoded_bytes(true, &store), 0, "the PDF tiles draw the page");
  assert!(decoded_bytes(false, &store) > 0);
  // without the PDF (still syncing) the preview is all there is
  let mut without = MemoryAssetStore::new();
  without.put(test_png());
  assert!(decoded_bytes(true, &without) > 0);
}

/// A 600 px image with detail a 256 px thumbnail loses.
fn detailed_image() -> image::RgbaImage {
  image::RgbaImage::from_fn(600, 600, |x, y| {
    let v = if (x / 3 + y / 3) % 2 == 0 { 30 } else { 220 };
    image::Rgba([v, (x / 3) as u8, (y / 3) as u8, 255])
  })
}

/// Decoding costs the same at every size, so an image is asked for once at the size shown; meanwhile a decode made for
/// another zoom stands in.
#[test]
fn async_image_draws_what_is_at_hand_until_sharp_arrives() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut nb, mut store) = (Notebook::new("t"), MemoryAssetStore::new());
  let asset = put_png(&mut nb, &mut store, &detailed_image());
  let p = page(vec![image_block(10.0, 10.0, asset, Size::new(450.0, 450.0))]);
  let v = view((320, 320), 1.0, Point::ZERO);
  let sync = render(&gpu, &p, &nb, &store, v);

  let mut canvas = async_canvas(&gpu);
  canvas.set_page(d, q, &p, &nb, &store);
  // zoomed out first: a small decode is enough
  let out = view((320, 320), 0.3, Point::ZERO);
  oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &out);
  assert_eq!(fulfill_images(&mut canvas, &store)[0].key.max_side, 256);
  oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &out);

  let blurry = oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
  let renders = canvas.page_renders();
  assert!(
    !canvas.is_loading(),
    "decoding is the host's: no frame loop while it works"
  );
  let requests = canvas.take_image_requests();
  let sides: Vec<_> = requests.iter().map(|r| (r.priority, r.key.max_side)).collect();
  assert_eq!(sides, vec![(1, 1024)], "in view and not sharp");
  assert!(requests.iter().all(|r| r.asset == asset && !r.srgb));
  assert!(blurry != sync, "the small decode is not sharp");
  assert!(mismatch(&blurry, &sync) < 0.9, "but shows the image");
  oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
  assert_eq!(canvas.page_renders(), renders, "a page missing an image is drawn once");
  assert_eq!(canvas.take_image_requests(), requests, "listed until it is here");

  let bytes = store.get(&requests[0].key.hash).unwrap().to_vec();
  let sharp = oxnote_canvas::decode_image(&bytes, 1024, false).unwrap();
  canvas.set_image(requests[0].key, sharp);
  let done = oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
  assert!(done == sync, "the sharp tier draws like a synchronous decode");
  assert!(canvas.take_image_requests().is_empty());
  let renders = canvas.page_renders();
  oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
  assert_eq!(canvas.page_renders(), renders, "a complete frame is cached");
  // zoomed out again, the sharp decode stays on screen
  oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &out);
  assert!(canvas.take_image_requests().is_empty(), "nothing smaller is needed");
}

#[test]
fn failed_image_draws_placeholder() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut nb, mut store) = (Notebook::new("t"), MemoryAssetStore::new());
  let broken = nb.add_asset(store.put(b"not an image".to_vec()), 12, "image/png".into(), None);
  let p = page(vec![image_block(10.0, 10.0, broken, Size::new(96.0, 72.0))]);
  let v = view((200, 140), 1.0, Point::ZERO);
  let sync = render(&gpu, &p, &nb, &store, v);

  let mut canvas = async_canvas(&gpu);
  canvas.set_page(d, q, &p, &nb, &store);
  let loading = oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
  assert!(loading != sync, "loading draws the box without the cross");
  assert_eq!(fulfill_images(&mut canvas, &store).len(), 1);
  let failed = render_to_rgba(d, q, &mut canvas, &v);
  assert!(failed == sync, "the missing-image placeholder");
  render_to_rgba(d, q, &mut canvas, &v);
  assert!(canvas.take_image_requests().is_empty(), "never asked again");
}

#[test]
fn image_gpu_cache_evicts_offscreen_to_budget() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut nb, mut store) = (Notebook::new("t"), MemoryAssetStore::new());
  let blocks = (0..10)
    .map(|i| {
      let img = image::RgbaImage::from_fn(64, 64, |x, y| {
        image::Rgba([(i * 25) as u8, (x * 4) as u8, (y * 4) as u8, 255])
      });
      image_block(
        10.0,
        10.0 + 100.0 * i as f32,
        put_png(&mut nb, &mut store, &img),
        Size::new(48.0, 48.0),
      )
    })
    .collect();
  let p = page(blocks);
  // 64 x 64 with mips
  let one = 21_844;
  let mut canvas = async_canvas(&gpu);
  canvas.set_image_budget(3 * one);
  canvas.set_page(d, q, &p, &nb, &store);
  for i in 0..10 {
    let v = view((100, 100), 1.0, Point::new(0.0, 100.0 * i as f32));
    oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
    fulfill_images(&mut canvas, &store);
    let shown = oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
    assert!(
      canvas.image_cache_bytes() <= 3 * one,
      "{} at image {i}",
      canvas.image_cache_bytes()
    );
    assert!(shown == render(&gpu, &p, &nb, &store, v), "image {i} is sharp");
  }
}

#[test]
fn decoded_cpu_pixels_dropped_after_upload() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut nb, mut store) = (Notebook::new("t"), MemoryAssetStore::new());
  let asset = put_png(&mut nb, &mut store, &detailed_image());
  let p = page(vec![image_block(10.0, 10.0, asset, Size::new(60.0, 60.0))]);
  let v = view((100, 100), 1.0, Point::ZERO);
  let mut canvas = async_canvas(&gpu);
  canvas.set_page(d, q, &p, &nb, &store);
  oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
  let requests = canvas.take_image_requests();
  assert_eq!(requests.len(), 1);
  let bytes = store.get(&requests[0].key.hash).unwrap().to_vec();
  let decoded = oxnote_canvas::decode_image(&bytes, requests[0].key.max_side, false).unwrap();
  let levels = decoded.levels.clone();
  canvas.set_image(requests[0].key, decoded);
  assert_eq!(std::sync::Arc::strong_count(&levels), 2, "staged for upload");
  oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
  assert_eq!(std::sync::Arc::strong_count(&levels), 1, "gone once on the GPU");
  assert!(canvas.image_cache_bytes() > 0);
}

/// Three 64 px images 70 pt apart; in a 100 x 100 px view at the origin the second is only near the view.
fn prefetch_page(nb: &mut Notebook, store: &mut MemoryAssetStore) -> Page {
  let blocks = (0..3)
    .map(|i| {
      let img = image::RgbaImage::from_fn(64, 64, |x, y| {
        image::Rgba([(i * 25) as u8, (x * 4) as u8, (y * 4) as u8, 255])
      });
      image_block(
        10.0,
        10.0 + 70.0 * i as f32,
        put_png(nb, store, &img),
        Size::new(48.0, 48.0),
      )
    })
    .collect();
  page(blocks)
}

#[test]
fn prefetch_never_thrashes_a_full_budget() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut nb, mut store) = (Notebook::new("t"), MemoryAssetStore::new());
  let p = prefetch_page(&mut nb, &mut store);
  let v = view((100, 100), 1.0, Point::ZERO);
  // with room, the image near the view is asked for after the visible one
  let mut canvas = async_canvas(&gpu);
  canvas.set_page(d, q, &p, &nb, &store);
  oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
  let priorities: Vec<_> = canvas.take_image_requests().iter().map(|r| r.priority).collect();
  assert_eq!(priorities, vec![0, 3], "in view, then near");

  // the visible image fills the budget: nothing near it is asked for, and a still view goes idle
  let one = 21_844;
  let mut canvas = async_canvas(&gpu);
  canvas.set_image_budget(one + 100);
  canvas.set_page(d, q, &p, &nb, &store);
  let mut counts = Vec::new();
  let mut last = Vec::new();
  for _ in 0..8 {
    last = oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
    counts.push(fulfill_images(&mut canvas, &store).len());
  }
  assert!(counts[2..].iter().all(|c| *c == 0), "requests per frame: {counts:?}");
  assert!(!canvas.is_loading());
  assert!(last == render(&gpu, &p, &nb, &store, v), "the visible image is sharp");
  // a budget smaller than what is visible keeps the visible images
  canvas.set_image_budget(1);
  for _ in 0..3 {
    last = oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
    assert!(fulfill_images(&mut canvas, &store).is_empty());
  }
  assert!(last == render(&gpu, &p, &nb, &store, v), "never evicted for prefetch");
}

#[test]
fn pdf_preview_returns_when_the_pdf_cannot_be_rendered() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut nb, mut store) = (Notebook::new("t"), MemoryAssetStore::new());
  let png = add_png(&mut nb, &mut store);
  let broken = b"%PDF-1.7 not really a PDF".to_vec();
  let pdf = nb.add_asset(
    store.put(broken.clone()),
    broken.len() as u64,
    "application/pdf".into(),
    None,
  );
  let doc = PdfDocument::new(pdf, 1);
  let first = doc.page_ref(0).unwrap();
  nb.documents.push(doc);
  let p = page(vec![Block::new(
    Point::new(10.0, 10.0),
    BlockContent::PdfPage(PdfPageContent {
      page: first,
      size: Some(Size::new(85.0, 110.0)),
      preview: Some(png),
      text: None,
    }),
  )]);
  let v = view((160, 180), 1.0, Point::ZERO);
  let fail_all = |canvas: &mut Canvas| {
    let requests = canvas.take_pdf_requests();
    requests.iter().for_each(|r| canvas.pdf_tile_failed(r.key));
    requests.len()
  };
  let mut with_preview = Canvas::with_options(
    d,
    q,
    FORMAT,
    CanvasOptions {
      system_fonts: false,
      prefer_pdf_tiles: false,
      ..Default::default()
    },
  );
  with_preview.set_page(d, q, &p, &nb, &store);
  render_to_rgba(d, q, &mut with_preview, &v);
  fail_all(&mut with_preview);
  assert!(!with_preview.take_prepare_request(), "the preview is already there");
  let expected = render_to_rgba(d, q, &mut with_preview, &v);

  for async_images in [false, true] {
    let mut canvas = Canvas::with_options(
      d,
      q,
      FORMAT,
      CanvasOptions {
        system_fonts: false,
        async_images,
        ..Default::default()
      },
    );
    canvas.set_page(d, q, &p, &nb, &store);
    render_to_rgba(d, q, &mut canvas, &v);
    assert_eq!(canvas.image_cache_bytes(), 0, "skipped while the PDF may render");
    assert!(fail_all(&mut canvas) > 0);
    assert!(canvas.take_prepare_request(), "the host prepares the page again");
    assert!(!canvas.take_prepare_request());
    let mut preparer = canvas.preparer();
    let prepared = preparer.prepare(&p, &nb, &store);
    canvas.set_prepared(d, q, prepared);
    render_to_rgba(d, q, &mut canvas, &v);
    fulfill_images(&mut canvas, &store);
    assert!(
      render_to_rgba(d, q, &mut canvas, &v) == expected,
      "async {async_images}: the preview is back"
    );
  }
}

/// Task 6 re-review: the estimate a near image is fetched by holds for any block aspect, so an image shown out of its
/// source aspect is not fetched, uploaded and dropped again on every frame of a still view.
#[test]
fn prefetch_estimate_holds_for_any_aspect() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut nb, mut store) = (Notebook::new("t"), MemoryAssetStore::new());
  let small = image::RgbaImage::from_fn(64, 64, |x, y| image::Rgba([10, (x * 4) as u8, (y * 4) as u8, 255]));
  let big = image::RgbaImage::from_fn(600, 600, |x, y| image::Rgba([200, x as u8, y as u8, 255]));
  let a = put_png(&mut nb, &mut store, &small);
  let b = put_png(&mut nb, &mut store, &big);
  // the near image is shown 48 x 12 pt, its source is square
  let p = page(vec![
    image_block(10.0, 10.0, a, Size::new(48.0, 48.0)),
    image_block(10.0, 80.0, b, Size::new(48.0, 12.0)),
  ]);
  let mut canvas = async_canvas(&gpu);
  canvas.set_image_budget(21_844 + 60_000);
  canvas.set_page(d, q, &p, &nb, &store);
  let v = view((100, 100), 1.0, Point::ZERO);
  let mut counts = Vec::new();
  for _ in 0..10 {
    oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
    let r = fulfill_images(&mut canvas, &store);
    counts.push(r.iter().map(|r| (r.priority, r.key.max_side)).collect::<Vec<_>>());
  }
  assert!(
    counts[2..].iter().all(|c| c.is_empty()),
    "requests per frame: {counts:?}"
  );
}

/// Task 6 re-review: an image asked for near the view and still on its way is asked for again at the visible
/// priority once it scrolls into view.
#[test]
fn a_near_request_is_raised_when_it_comes_into_view() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut nb, mut store) = (Notebook::new("t"), MemoryAssetStore::new());
  let p = prefetch_page(&mut nb, &mut store);
  let mut canvas = async_canvas(&gpu);
  canvas.set_page(d, q, &p, &nb, &store);
  oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &view((100, 100), 1.0, Point::ZERO));
  let first = canvas.take_image_requests();
  assert_eq!(first.iter().map(|r| r.priority).collect::<Vec<_>>(), vec![0, 3]);
  let near = first[1].key;
  // the host has not delivered it yet when the second image comes into view
  oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &view((100, 100), 1.0, Point::new(0.0, 60.0)));
  let second = canvas.take_image_requests();
  assert!(
    second.iter().any(|r| r.key == near && r.priority == 0),
    "raised to visible: {:?}",
    second
      .iter()
      .map(|r| (r.key.hash == near.hash, r.priority))
      .collect::<Vec<_>>()
  );
  // listed until it is here
  oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &view((100, 100), 1.0, Point::new(0.0, 60.0)));
  assert!(canvas.take_image_requests().iter().any(|r| r.key == near));
}

/// Images 48 pt square at y 10 (in view), 140, 260 and 700: a 100 px view at 100 % shows 75 pt.
fn velocity_page(nb: &mut Notebook, store: &mut MemoryAssetStore) -> Page {
  let blocks = [10.0, 140.0, 260.0, 700.0]
    .iter()
    .enumerate()
    .map(|(i, y)| {
      let img = image::RgbaImage::from_fn(64, 64, |x, _| image::Rgba([(i * 60) as u8, (x * 4) as u8, 90, 255]));
      image_block(10.0, *y, put_png(nb, store, &img), Size::new(48.0, 48.0))
    })
    .collect();
  page(blocks)
}

#[test]
fn velocity_prefetch_reaches_ahead_in_the_scroll_direction() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut nb, mut store) = (Notebook::new("t"), MemoryAssetStore::new());
  let p = velocity_page(&mut nb, &mut store);
  let v = view((100, 100), 1.0, Point::ZERO);
  let asked = |velocity: Point| {
    let mut canvas = async_canvas(&gpu);
    canvas.set_page(d, q, &p, &nb, &store);
    canvas.begin_frame(velocity);
    oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
    canvas
      .take_image_requests()
      .iter()
      .map(|r| r.priority)
      .collect::<Vec<_>>()
  };
  assert_eq!(asked(Point::ZERO), vec![0], "still: the next image is not near enough");
  assert_eq!(
    asked(Point::new(0.0, 600.0)),
    vec![0, 3, 3],
    "scrolling down: what comes next is loaded ahead"
  );
  assert_eq!(asked(Point::new(0.0, -600.0)), vec![0], "scrolling up: nothing ahead");
  assert_eq!(
    asked(Point::new(0.0, 1e6)),
    vec![0, 3, 3],
    "at most 6 views ahead: not the last image"
  );

  // without a velocity from the host, two frames tell the direction
  let mut canvas = async_canvas(&gpu);
  canvas.set_page(d, q, &p, &nb, &store);
  oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
  assert_eq!(canvas.take_image_requests().len(), 1);
  let moved = view((100, 100), 1.0, Point::new(0.0, 10.0));
  oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &moved);
  assert!(canvas.take_image_requests().iter().any(|r| r.priority == 3));
  // a view at rest again looks ahead no further than the image just below it
  let settled = (0..100).any(|_| {
    oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &moved);
    canvas.take_image_requests().len() == 2
  });
  assert!(settled);
}

#[test]
fn velocity_prefetch_uploads_ink_tiles_ahead_within_the_budget() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut nb, mut store) = (Notebook::new("t"), MemoryAssetStore::new());
  let (p, ..) = tiled_page(&mut nb, &mut store);
  // 450 pt tall: the lines from y 2040 down are in a tile of their own, not near enough below
  let v = view((400, 600), 1.0, Point::new(100.0, 1300.0));
  let run = |velocity: Point, budget: Option<u64>| {
    let mut canvas = tiled_canvas(&gpu, 1);
    canvas.set_detail_level(Some(0));
    if let Some(b) = budget {
      canvas.set_ink_budget(b);
    }
    canvas.set_page(d, q, &p, &nb, &store);
    canvas.begin_frame(velocity);
    let rgba = oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
    assert!(!canvas.is_loading());
    (canvas.ink_tiles_resident(), rgba)
  };
  let (still, still_px) = run(Point::ZERO, None);
  let (ahead, ahead_px) = run(Point::new(0.0, 2000.0), None);
  assert!(
    still > 0 && ahead > still,
    "tiles below the view uploaded ahead: {still} -> {ahead}"
  );
  assert!(ahead_px == still_px, "tiles ahead are not drawn");
  let (full, full_px) = run(Point::new(0.0, 2000.0), Some(1));
  assert_eq!(full, still, "no room left by the tiles in view: nothing ahead");
  assert!(full_px == still_px);
}

/// Without storage buffers ink is in textures of whole rows and layers: what fills them up counts too.
#[test]
fn ink_tiles_ahead_fit_the_budget_with_the_padding_of_textures() {
  let Some(gpu) = gpu() else { return };
  let mut limits = gpu.adapter.limits();
  limits.max_storage_buffers_per_shader_stage = 0;
  limits.max_storage_buffer_binding_size = 0;
  let (d, q) = pollster::block_on(gpu.adapter.request_device(&wgpu::DeviceDescriptor {
    required_limits: limits,
    ..Default::default()
  }))
  .expect("webgl-limits llvmpipe device");
  let nb = Notebook::new("t");
  // two tiles, one above the other, each a few segments into its second layer
  let tall = |y: f32| line(Point::new(100.0, y), Point::new(400.0, y + 300.0), 4200, 5.0);
  let strokes = [100.0, 1200.0].map(|y| stroke(InkTool::Pen, Color::BLACK, 2.0, tall(y)));
  let ink = InkContent {
    strokes: strokes.into(),
  };
  let p = page(vec![Block::new(Point::ZERO, BlockContent::Ink(ink))]);
  let v = view((400, 600), 1.0, Point::new(50.0, 300.0));
  let run = |budget: Option<u64>| {
    let options = CanvasOptions {
      system_fonts: false,
      ..Default::default()
    };
    let mut canvas = Canvas::with_options(&d, &q, FORMAT, options);
    canvas.set_ink_tile_threshold(1);
    canvas.set_detail_level(Some(0));
    if let Some(b) = budget {
      canvas.set_ink_budget(b);
    }
    canvas.set_page(&d, &q, &p, &nb, &MemoryAssetStore::new());
    canvas.begin_frame(Point::new(0.0, 2000.0));
    oxnote_canvas::render_step_to_rgba(&d, &q, &mut canvas, &v);
    (canvas.ink_tiles_resident(), canvas.ink_tile_gpu_bytes())
  };
  let (all, bytes) = run(None);
  assert_eq!((all, bytes), (2, 2 * 8192 * 48));
  assert_eq!(run(Some(bytes)), (2, bytes));
  assert_eq!(run(Some(bytes - 1)), (1, bytes / 2), "one more would be over it");
}

#[test]
fn velocity_prefetch_asks_for_pdf_pages_ahead() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (nb, store, p, _) = pdf_notebook();
  // the first PDF page block is at y 10..222, this view 150 pt tall
  let asked = |top: f32, velocity: Point, budget: Option<u64>| {
    let mut canvas = plain_canvas(&gpu);
    if let Some(b) = budget {
      canvas.set_pdf_budget(b);
    }
    canvas.set_page(d, q, &p, &nb, &store);
    canvas.begin_frame(velocity);
    oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &view((200, 200), 1.0, Point::new(0.0, top)));
    canvas.take_pdf_requests()
  };
  let near = asked(-300.0, Point::ZERO, None);
  assert!(
    !near.is_empty() && near.iter().all(|r| r.key.is_page()),
    "at rest: {near:?}"
  );
  assert!(
    asked(-1500.0, Point::ZERO, None).is_empty(),
    "too far for a view at rest"
  );
  let ahead = asked(-1500.0, Point::new(0.0, 1000.0), None);
  assert!(!ahead.is_empty() && ahead.iter().all(|r| r.key.is_page()), "{ahead:?}");
  assert!(
    asked(-300.0, Point::new(0.0, 1000.0), Some(0)).is_empty(),
    "only within the budget"
  );
}

/// A large PDF page block on a page of its own.
fn big_pdf_page(p: &Page) -> Page {
  let first = p
    .blocks
    .iter()
    .find_map(|b| match &b.content {
      BlockContent::PdfPage(c) => Some(c.page),
      _ => None,
    })
    .unwrap();
  page(vec![Block::new(
    Point::new(10.0, 10.0),
    BlockContent::PdfPage(PdfPageContent {
      page: first,
      size: Some(Size::new(300.0, 424.5)),
      preview: None,
      text: None,
    }),
  )])
}

#[test]
fn page_switch_trims_pdf_tiles_to_thumbnails() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (nb, store, small, bytes) = pdf_notebook();
  let file = oxnote_pdf::open(bytes).unwrap();
  let big = big_pdf_page(&small);
  let mut canvas = plain_canvas(&gpu);
  canvas.set_page(d, q, &big, &nb, &store);
  // 8 px per point: sharp tiles of 1024 px, 4 MiB each
  let at = |x: f32, y: f32| view((1024, 1024), 6.0, Point::new(10.0 + x, 10.0 + y));
  for y in [0.0, 128.0, 256.0, 384.0] {
    for x in [0.0, 128.0] {
      oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &at(x, y));
      fulfill_pdf(&mut canvas, file.as_ref());
      upload_waiting(&gpu, &mut canvas, &at(x, y));
    }
  }
  let bytes = canvas.pdf_cache_bytes();
  assert!(bytes > oxnote_canvas::pdf::PAGE_SWITCH_BUDGET, "{bytes}");
  // the same page prepared again (an edit) keeps its tiles
  canvas.set_page(d, q, &big, &nb, &store);
  assert_eq!(canvas.pdf_cache_bytes(), bytes);
  // another page: down to the thumbnails' share, thumbnails kept
  canvas.set_page(d, q, &small, &nb, &store);
  let kept = canvas.pdf_cache_bytes();
  assert!(kept > 0 && kept <= oxnote_canvas::pdf::PAGE_SWITCH_BUDGET, "{kept}");
  canvas.set_page(d, q, &big, &nb, &store);
  oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &at(0.0, 0.0));
  let again = canvas.take_pdf_requests();
  assert!(!again.is_empty(), "the oldest sharp tiles went");
  assert!(again.iter().all(|r| !r.key.is_page()), "the thumbnail stayed");
  canvas.clear_page();
  assert!(canvas.pdf_cache_bytes() <= kept);
}

#[test]
fn text_renderers_trimmed_on_page_switch() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (nb, store) = (Notebook::new("t"), MemoryAssetStore::new());
  // text and ink alternate: one text batch per text block
  let mut blocks = Vec::new();
  for i in 0..6 {
    let y = 10.0 + 40.0 * i as f32;
    blocks.push(text_block(
      10.0,
      y,
      200.0,
      vec![TextItem::Paragraph(para(vec![TextRun::plain("text")]))],
    ));
    blocks.push(Block::new(
      Point::new(0.0, y),
      BlockContent::Ink(InkContent {
        strokes: vec![stroke(InkTool::Pen, Color::BLACK, 1.0, wave(220.0, 10.0, 5, false))],
      }),
    ));
  }
  let many = page(blocks);
  let one = page(vec![text_block(
    10.0,
    10.0,
    200.0,
    vec![TextItem::Paragraph(para(vec![TextRun::plain("one")]))],
  )]);
  let v = view((300, 300), 1.0, Point::ZERO);
  let mut canvas = plain_canvas(&gpu);
  canvas.set_page(d, q, &many, &nb, &store);
  render_to_rgba(d, q, &mut canvas, &v);
  assert_eq!(canvas.text_renderers(), 6);
  canvas.set_page(d, q, &one, &nb, &store);
  render_to_rgba(d, q, &mut canvas, &v);
  assert_eq!(canvas.text_renderers(), 4);
  assert!(render_to_rgba(d, q, &mut canvas, &v) == render(&gpu, &one, &nb, &store, v));
}

/// Images whose decodes add up to more than the 16 MiB CPU cache of a preparer: preparing the page again (as a
/// host does after an edit) decodes none of them again when images load on demand.
#[test]
fn async_reprepare_decodes_nothing_again() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut nb, mut store) = (Notebook::new("t"), MemoryAssetStore::new());
  let blocks = (0..5)
    .map(|i| {
      let img = image::RgbaImage::from_fn(1600, 1600, |x, y| {
        image::Rgba([(i * 50) as u8, (x / 7) as u8, (y / 7) as u8, 255])
      });
      let (x, y) = (10.0 + 410.0 * (i % 3) as f32, 10.0 + 410.0 * (i / 3) as f32);
      image_block(x, y, put_png(&mut nb, &mut store, &img), Size::new(400.0, 400.0))
    })
    .collect();
  let p = page(blocks);
  let v = view((1660, 1110), 1.0, Point::ZERO);
  let mut canvas = async_canvas(&gpu);
  canvas.set_page(d, q, &p, &nb, &store);
  let mut decoded = 0u64;
  for _ in 0..12 {
    oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
    for r in fulfill_images(&mut canvas, &store) {
      decoded += u64::from(r.key.max_side).pow(2) * 4;
    }
  }
  assert!(decoded > oxnote_canvas::DEFAULT_IMAGE_CPU_BUDGET, "{decoded}");
  let settled = oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
  assert!(!canvas.is_loading());
  for _ in 0..3 {
    canvas.set_page(d, q, &p, &nb, &store);
    for _ in 0..3 {
      oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
      assert!(
        canvas.take_image_requests().is_empty(),
        "decoded again after a re-prepare"
      );
    }
  }
  assert!(oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v) == settled);
}

/// An image block with no stored size whose bytes are not here yet (a web asset not read yet): the host learns
/// which, to prepare the page again once they arrive.
#[test]
fn unsized_image_waits_for_its_bytes() {
  struct Listed<'a>(&'a MemoryAssetStore);
  impl oxnote_core::AssetSource for Listed<'_> {
    fn asset_bytes(&self, _: &oxnote_core::ContentHash) -> Option<std::borrow::Cow<'_, [u8]>> {
      None
    }
    fn has_asset(&self, hash: &oxnote_core::ContentHash) -> bool {
      self.0.has_asset(hash)
    }
  }
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut nb, mut store) = (Notebook::new("t"), MemoryAssetStore::new());
  let png = add_png(&mut nb, &mut store);
  let mut block = image_block(10.0, 10.0, png, Size::new(48.0, 48.0));
  if let BlockContent::Image(c) = &mut block.content {
    c.size = None;
  }
  let p = page(vec![block]);
  let mut canvas = async_canvas(&gpu);
  canvas.set_page(d, q, &p, &nb, &Listed(&store));
  assert_eq!(canvas.images_waiting_for_size(), vec![nb.assets[&png].hash]);
  canvas.set_page(d, q, &p, &nb, &store);
  assert!(canvas.images_waiting_for_size().is_empty());
}

#[test]
fn thin_ink_at_motion_threshold_keeps_coverage_and_contrast() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (p, _, _) = thin_stroke_page();
  let mut canvas = tiled_canvas(&gpu, 1);
  canvas.set_page(d, q, &p, &Notebook::new("t"), &MemoryAssetStore::new());
  for (scale, zoom) in [
    (1.0, 0.3),
    (2.0, 0.35),
    (1.0, 0.75),
    (2.0, 0.375),
    (1.25, 0.70),
    (1.25, 0.75),
    (1.25, 0.80),
    (1.25, 0.90),
    (1.25, 1.0),
    (1.25, 1.19),
    (1.0, 1.5),
    (1.25, 1.25),
    (1.25, 1.5),
  ] {
    let v = View {
      zoom,
      origin: Point::new(0.0, 60.0),
      ..View::new((4000, 200), scale)
    };
    canvas.set_detail_level(None);
    let auto = render_to_rgba(d, q, &mut canvas, &v);
    let stats = canvas.shape_stats();
    if v.px_per_pt() >= 2.0 {
      assert_eq!(stats.level, 0);
      canvas.set_detail_level(Some(0));
      assert!(auto == render_to_rgba(d, q, &mut canvas, &v));
      continue;
    }
    assert_eq!(stats.level, oxnote_canvas::detail::MOTION_LEVEL);
    assert_eq!(stats.tile_upload_bytes, 0);
    canvas.set_detail_level(Some(0));
    let full = render_to_rgba(d, q, &mut canvas, &v);
    assert!(canvas.shape_stats().instances > stats.instances * 4);
    let coverage = |pixels: &[u8]| {
      let mut edges = 0;
      let mut darkness = 0.0;
      for x in (60.0 * v.px_per_pt()) as u32..(1580.0 * v.px_per_pt()) as u32 {
        let mut column = 0.0;
        for y in 0..v.size_px.1 {
          let alpha = ink_alpha(pixels, v.size_px.0, x, y);
          column += alpha;
          edges += u32::from(alpha > 0.03);
        }
        assert!(column > 0.0, "missing ink at {x}");
        darkness += column;
      }
      (edges as f32, darkness)
    };
    let (a, b) = coverage(&auto);
    let (c, e) = coverage(&full);
    eprintln!("scale {scale} zoom {zoom}: covered pixels {a}/{c}, darkness {b}/{e}");
    assert!((a / c - 1.0).abs() < 0.05 && (b / e - 1.0).abs() < 0.02);
  }
}

#[test]
fn thin_pressure_ramp_keeps_local_darkness() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let points = (0..=100)
    .map(|i| InkPoint::with_pressure(25.0 + i as f32 * 10.0, 51.25, i as f32 / 100.0))
    .collect();
  let ink = InkContent {
    strokes: vec![stroke(InkTool::Pen, Color::BLACK, 1.0, points)],
  };
  let p = page(vec![Block::new(Point::ZERO, BlockContent::Ink(ink))]);
  let mut canvas = tiled_canvas(&gpu, 1);
  canvas.set_page(d, q, &p, &Notebook::new("t"), &MemoryAssetStore::new());
  let v = View {
    zoom: 0.3,
    ..View::new((420, 40), 1.0)
  };
  let auto = render_to_rgba(d, q, &mut canvas, &v);
  assert_eq!(canvas.shape_stats().level, oxnote_canvas::detail::MOTION_LEVEL);
  canvas.set_detail_level(Some(0));
  let full = render_to_rgba(d, q, &mut canvas, &v);
  for x in 15..405 {
    let darkness = |buf: &[u8]| (0..40).map(|y| ink_alpha(buf, 420, x, y)).sum::<f32>();
    let (a, b) = (darkness(&auto), darkness(&full));
    assert!(b > 0.0 && (a / b - 1.0).abs() < 0.1, "column {x}: {a}/{b}");
  }
}

#[test]
fn over_budget_motion_uses_visible_full_detail_tiles() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let strokes = (0..400)
    .map(|i| {
      stroke(
        InkTool::Pen,
        Color::BLACK,
        1.0,
        (0..1000)
          .map(|j| InkPoint::with_pressure(j as f32, 20.0 + i as f32 * 1024.0, (j % 2) as f32))
          .collect(),
      )
    })
    .collect();
  let p = page(vec![Block::new(Point::ZERO, BlockContent::Ink(InkContent { strokes }))]);
  let mut canvas = tiled_canvas(&gpu, 1);
  canvas.set_page(d, q, &p, &Notebook::new("t"), &MemoryAssetStore::new());
  let v = View {
    zoom: 0.3,
    ..View::new((400, 20), 1.0)
  };
  let rgba = render_to_rgba(d, q, &mut canvas, &v);
  assert_eq!(canvas.shape_stats().level, 0);
  assert!(canvas.ink_tiles_resident() > 0);
  for x in 5..395 {
    assert!((0..20).any(|y| ink_alpha(&rgba, 400, x, y) > 0.0));
  }
}

#[test]
fn tighter_motion_level_over_budget_preserves_the_previous_zoom_range() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  for (rise, cheap_prefix) in [(0.3, 0), (0.3, 256), (0.45, 0), (0.45, 256)] {
    // Every pressure extremum starts another two-segment arch. Below the rise, the tighter
    // tolerance doubles the instance count, exceeding 16 MiB. A straight prefix
    // hides the overflow from the initial estimate.
    let strokes = (0..400 + cheap_prefix)
      .map(|i| {
        stroke(
          InkTool::Pen,
          Color::BLACK,
          1.0,
          (0..=1000)
            .map(|j| {
              let y = 20.0 + i as f32 * 25.0;
              if i < cheap_prefix {
                return InkPoint::new(j as f32, y);
              }
              InkPoint::with_pressure(j as f32, y + rise * (j % 2) as f32, [0.5, 0.51, 0.52, 0.51][j % 4])
            })
            .collect(),
        )
      })
      .collect();
    let p = page(vec![Block::new(Point::ZERO, BlockContent::Ink(InkContent { strokes }))]);
    let mut canvas = tiled_canvas(&gpu, 1);
    canvas.set_page(d, q, &p, &Notebook::new("t"), &MemoryAssetStore::new());
    for (zoom, level) in [
      (0.3, oxnote_canvas::detail::MOTION_LEVEL),
      (0.59, oxnote_canvas::detail::MOTION_LEVEL),
      (
        0.7,
        if rise < 0.4 {
          oxnote_canvas::detail::MOTION_LEVEL
        } else {
          0
        },
      ),
      (0.8, 0),
    ] {
      let v = View {
        zoom,
        ..View::new((400, 40), 1.25)
      };
      let rgba = render_to_rgba(d, q, &mut canvas, &v);
      assert_eq!(
        canvas.shape_stats().level,
        level,
        "{zoom} {} {cheap_prefix}",
        v.px_per_pt()
      );
      for x in 5..395 {
        assert!((0..40).any(|y| ink_alpha(&rgba, 400, x, y) > 0.0));
      }
    }
  }
}

/// Pen lines of every offered width with the pressure rising from 0 to 1, drawn with `style`: committed as a golden,
/// and the same while still wet.
fn check_presets(name: &str, style: oxnote_ink::InkStyle, widths_mm: &[f32]) {
  let Some(gpu) = gpu() else { return };
  let (mut wet, mut committed) = (Vec::new(), Vec::new());
  for (i, mm) in widths_mm.iter().enumerate() {
    let style = oxnote_ink::InkStyle {
      width: oxnote_ink::mm_to_pt(*mm),
      ..style
    };
    let y = 14.0 + i as f32 * 26.0;
    let mut builder = oxnote_ink::StrokeBuilder::new(style, oxnote_ink::PointerKind::Pen);
    let at = |j: u32| {
      let t = j as f32 / 60.0;
      oxnote_ink::Sample::with_pressure(12.0 + t * 130.0, y + t * 9.0, t, j * 4)
    };
    builder.push(&(0..=60).map(at).collect::<Vec<_>>());
    wet.push(stroke(
      style.tool,
      style.color,
      style.width,
      builder.wet().points.clone(),
    ));
    committed.push(builder.finish(StrokeId::new()).unwrap());
  }
  let ink = |strokes| page(vec![Block::new(Point::ZERO, BlockContent::Ink(InkContent { strokes }))]);
  let size = (310, 20 + 52 * widths_mm.len() as u32);
  let (nb, assets, v) = (
    Notebook::new("t"),
    MemoryAssetStore::new(),
    view(size, 1.5, Point::ZERO),
  );
  let p = ink(committed);
  let rgba = render(&gpu, &p, &nb, &assets, v);
  let wider = render(&gpu, &scale_strokes(&p, 1.5), &nb, &assets, v);
  check_controls(name, size, &rgba, DEFAULT, Some(&wider));

  let options = CanvasOptions {
    system_fonts: false,
    ..Default::default()
  };
  let mut canvas = Canvas::with_options(&gpu.device, &gpu.queue, FORMAT, options);
  canvas.set_page(&gpu.device, &gpu.queue, &ink(Vec::new()), &nb, &assets);
  let mut drawing = |strokes: &[Stroke]| {
    canvas.set_wet(&gpu.device, &gpu.queue, strokes);
    render_to_rgba(&gpu.device, &gpu.queue, &mut canvas, &v)
  };
  // wet ink still has the points thinning drops, and opaque ink from 2 px on blends the edge of every segment (M9-3)
  let edges = Tolerance {
    max_mismatch: 0.01,
    ..DEFAULT
  };
  check_with(name, size, &drawing(&wet), edges);
  for s in &mut wet {
    s.width *= 1.2;
  }
  assert_rejected(name, "1.2x wet width", size, &drawing(&wet), edges);
}

#[test]
fn pen_widths_per_pressure_response() {
  use oxnote_ink::{InkStyle, Response};
  for (name, response) in [
    ("pen_response_off", Response::Off),
    ("pen_response_normal", Response::Normal),
    ("pen_response_strong", Response::Strong),
  ] {
    let style = InkStyle {
      response,
      ..InkStyle::pen()
    };
    check_presets(name, style, &[0.25, 0.35, 0.5, 0.7, 1.0]);
  }
}

#[test]
fn highlighter_widths_ignore_pressure() {
  check_presets(
    "highlighter_widths",
    oxnote_ink::InkStyle::highlighter(),
    &[3.0, 4.0, 6.0, 8.0],
  );
}

/// A stroke through `points`, 40 samples a leg with a wobble of 0.7 pt, as the pen leaves it before it is held.
fn hand_drawn(legs: &[&dyn Fn(f32) -> Point]) -> Vec<InkPoint> {
  let n = 40;
  let mut out = Vec::new();
  for leg in legs {
    for i in 0..=n {
      let (p, k) = (leg(i as f32 / n as f32), out.len() as f32);
      out.push(InkPoint {
        pressure: Some(0.5 + 0.2 * (k * 0.11).sin()),
        t_ms: Some(out.len() as u32 * 8),
        ..InkPoint::new(p.x + 0.7 * (k * 0.41).sin(), p.y + 0.7 * (k * 0.33).cos())
      });
    }
  }
  out
}

/// Strokes that were held still (M18-1): on the left as drawn, on the right as the shape they snap to.
#[test]
fn snapped_shapes() {
  let Some(gpu) = gpu() else { return };
  let line = |a: (f32, f32), b: (f32, f32)| move |t: f32| Point::new(a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
  let rectangle = hand_drawn(&[
    &line((20., 20.), (131., 23.)),
    &line((131., 23.), (129., 92.)),
    &line((129., 92.), (18., 89.)),
    &line((18., 89.), (20., 21.)),
  ]);
  // a box with a flat arch as its lid: 100 wide, 15 high
  let arch = |t: f32| {
    let (r, half) = (90.8f32, 0.5834f32);
    let a = half * (1. - 2. * t);
    Point::new(75. + r * a.sin(), 150. + r - r * a.cos())
  };
  let mixed = hand_drawn(&[
    &line((25., 165.), (27., 230.)),
    &line((27., 230.), (124., 228.)),
    &line((124., 228.), (125., 165.)),
    &arch,
  ]);
  let mut strokes = Vec::new();
  for (drawn, segments) in [(rectangle, 4), (mixed, 4)] {
    let raw = stroke(InkTool::Pen, Color::BLACK, 2.0, drawn);
    let points: Vec<InkPoint> = raw.points.iter().collect();
    let shape = oxnote_ink::shape::fit(&points, raw.width, 0.75).expect("fits");
    assert_eq!((shape.segments.len(), shape.closed), (segments, true));
    let mut clean = Stroke {
      width: shape.width,
      points: shape.points(),
      ..stroke(InkTool::Pen, Color::rgb(200, 30, 30), 2.0, vec![])
    };
    clean.points.translate(150., 0.);
    strokes.extend([raw, clean]);
  }
  let p = page(vec![Block::new(Point::ZERO, BlockContent::Ink(InkContent { strokes }))]);
  let size = (620, 500);
  let nb = Notebook::new("t");
  let img = render(
    &gpu,
    &p,
    &nb,
    &MemoryAssetStore::default(),
    view(size, 1.5, Point::ZERO),
  );
  check_with("snapped_shapes", size, &img, DEFAULT);
}

fn ink_tip(tool: InkTool, color: Color, width: f32) -> oxnote_ink::Tip {
  oxnote_ink::Tip::Ink { tool, color, width }
}

/// Every tip on a light and a dark page, at 100 % and at 200 % on a 2x display.
#[test]
fn hover_previews() {
  let Some(gpu) = gpu() else { return };
  let size = (360, 100);
  let mut sheet = image::RgbaImage::new(size.0, size.1 * 4);
  let tips = [
    ink_tip(InkTool::Pen, Color::rgb(231, 18, 36), 6.0),
    ink_tip(InkTool::Pen, Color::BLACK, 0.7),
    ink_tip(InkTool::Highlighter, Color::rgb(255, 235, 0), 11.3),
    oxnote_ink::Tip::Eraser { radius: 4.0 },
    oxnote_ink::Tip::Lasso,
  ];
  let mut row = 0;
  for (zoom, display) in [(1.0, 1.0), (2.0, 2.0)] {
    for background in [Color::rgb(255, 255, 255), Color::rgb(20, 20, 20)] {
      let mut canvas = plain_canvas(&gpu);
      let mut view = View::new(size, display);
      view.zoom = zoom;
      view.background = background;
      let blank = render_to_rgba(&gpu.device, &gpu.queue, &mut canvas, &view);
      for (i, tip) in tips.into_iter().enumerate() {
        let at = Point::new(36.0 + 72.0 * i as f32, 50.0);
        canvas.set_preview(Some(oxnote_canvas::Preview { tip, at }));
        let shown = render_to_rgba(&gpu.device, &gpu.queue, &mut canvas, &view);
        assert_ne!(shown, blank, "{tip:?}");
        // visible on this page: some pixel is far from the background
        let far = shown
          .as_chunks::<4>()
          .0
          .iter()
          .filter(|p| p[1].abs_diff(background.g) > 120)
          .count();
        assert!(far > 4, "{tip:?} on {background:?}: {far} pixels stand out");
        for y in 0..size.1 {
          for x in 72 * i as u32..72 * (i as u32 + 1) {
            let o = ((y * size.0 + x) * 4) as usize;
            sheet.put_pixel(x, row * size.1 + y, image::Rgba(shown[o..o + 4].try_into().unwrap()));
          }
        }
      }
      row += 1;
    }
  }
  check_with("hover_previews", sheet.dimensions(), sheet.as_raw(), DEFAULT);
}

/// The picture a host gives to the system as the cursor is the tip as the canvas draws it.
#[test]
fn the_cursor_picture_of_a_tip_is_the_drawn_tip() {
  let Some(gpu) = gpu() else { return };
  let at = Point::new(80.0, 70.0);
  for (tip, zoom, display) in [
    (ink_tip(InkTool::Pen, Color::rgb(231, 18, 36), 6.0), 1.0, 1.0),
    (ink_tip(InkTool::Pen, Color::BLACK, 0.7), 1.0, 1.5),
    (ink_tip(InkTool::Highlighter, Color::rgb(255, 235, 0), 11.25), 1.0, 2.0),
    (oxnote_ink::Tip::Eraser { radius: 4.5 }, 1.0, 1.0),
    (oxnote_ink::Tip::Eraser { radius: 4.5 }, 2.0, 2.0),
    (oxnote_ink::Tip::Lasso, 1.0, 1.0),
    (oxnote_ink::Tip::Lasso, 3.0, 2.0),
  ] {
    let mut canvas = plain_canvas(&gpu);
    let mut view = View::new((160, 140), display);
    view.zoom = zoom;
    view.background = Color::rgb(120, 180, 90);
    canvas.set_preview(Some(oxnote_canvas::Preview { tip, at }));
    let drawn = render_to_rgba(&gpu.device, &gpu.queue, &mut canvas, &view);
    let look = oxnote_canvas::TipLook::new(tip, &view).unwrap();
    let (side, hot, picture) = (look.side() as i32, look.hotspot() as i32, look.bgra());
    assert_eq!(picture.len(), (side * side * 4) as usize);
    for (i, px) in drawn.as_chunks::<4>().0.iter().enumerate() {
      let (x, y) = (i as i32 % 160 - at.x as i32 + hot, i as i32 / 160 - at.y as i32 + hot);
      let inside = (0..side).contains(&x) && (0..side).contains(&y);
      let [b, g, r, a] = match inside {
        true => std::array::from_fn(|c| f32::from(picture[((y * side + x) * 4) as usize + c])),
        false => [0.0; 4],
      };
      let alpha = a / 255.0;
      let shown = [
        r * alpha + 120.0 * (1.0 - alpha),
        g * alpha + 180.0 * (1.0 - alpha),
        b * alpha + 90.0 * (1.0 - alpha),
      ];
      for (c, want) in shown.into_iter().enumerate() {
        assert!(
          (f32::from(px[c]) - want).abs() <= 3.0,
          "{tip:?} at {x} {y}: {px:?}, not {shown:?}"
        );
      }
    }
  }
}

/// The dot covers what a stroke starting there covers.
#[test]
fn hover_preview_matches_the_stroke() {
  let Some(gpu) = gpu() else { return };
  let (nb, store) = (Notebook::new("n"), MemoryAssetStore::new());
  let mut canvas = plain_canvas(&gpu);
  canvas.set_page(&gpu.device, &gpu.queue, &Page::new(""), &nb, &store);
  let mut view = View::new((200, 200), 1.5);
  view.zoom = 1.7;
  view.origin = Point::new(200.0, 300.0);
  let red = Color::rgb(255, 0, 0);
  let at = Point::new(100.0, 100.0);
  let is_red = |rgba: Vec<u8>| -> Vec<bool> {
    rgba
      .as_chunks::<4>()
      .0
      .iter()
      .map(|p| p[0] > 200 && p[1] < 60)
      .collect()
  };

  let mut dot = Stroke {
    id: StrokeId::new(),
    tool: InkTool::Pen,
    color: red,
    width: 9.0,
    fit_to_curve: false,
    flat_ends: false,
    points: Default::default(),
  };
  let p = view.to_page(at);
  dot.points = vec![InkPoint::new(p.x, p.y)].into();
  canvas.set_wet(&gpu.device, &gpu.queue, &[dot]);
  let ink = is_red(render_to_rgba(&gpu.device, &gpu.queue, &mut canvas, &view));
  canvas.set_wet(&gpu.device, &gpu.queue, &[]);
  let tip = ink_tip(InkTool::Pen, red, 9.0);
  canvas.set_preview(Some(oxnote_canvas::Preview { tip, at }));
  let preview = is_red(render_to_rgba(&gpu.device, &gpu.queue, &mut canvas, &view));
  assert!(ink.iter().filter(|r| **r).count() > 300);
  let differ = ink.iter().zip(&preview).filter(|(a, b)| a != b).count();
  assert!(differ <= 8, "{differ} pixels differ");
}

#[test]
fn hover_preview_reuses_the_rendered_page() {
  let Some(gpu) = gpu() else { return };
  let mut nb = Notebook::new("n");
  let mut store = MemoryAssetStore::new();
  let (page, _) = cache_page(&mut nb, &mut store);
  let mut canvas = plain_canvas(&gpu);
  canvas.set_page(&gpu.device, &gpu.queue, &page, &nb, &store);
  let view = View::new((300, 300), 1.0);
  let shot = |canvas: &mut Canvas| render_to_rgba(&gpu.device, &gpu.queue, canvas, &view);
  let plain = shot(&mut canvas);
  let renders = canvas.page_renders();
  let tip = ink_tip(InkTool::Highlighter, Color::rgb(255, 235, 0), 11.3);
  let mut frames = Vec::new();
  for i in 0..20 {
    let at = Point::new(40.0 + 10.0 * i as f32, 60.0);
    canvas.set_preview(Some(oxnote_canvas::Preview { tip, at }));
    frames.push(shot(&mut canvas));
  }
  assert!(frames.windows(2).all(|f| f[0] != f[1]), "the preview follows");
  canvas.set_preview(None);
  assert!(shot(&mut canvas) == plain, "nothing of it stays on the page");
  assert_eq!(canvas.page_renders(), renders, "a hover move renders no page");
}

/// Hover, wet pen ink and a drag draw above the page: the page picture stays as it is while content is missing, and is
/// drawn again once when some of it arrives in view (M19-1).
#[test]
fn overlays_reuse_a_page_with_missing_content() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let v = view((480, 360), 1.0, Point::ZERO);
  let overlays = |canvas: &mut Canvas, ink: &Block, what: &str| {
    let step = |canvas: &mut Canvas| oxnote_canvas::render_step_to_rgba(d, q, canvas, &v);
    let BlockContent::Ink(content) = &ink.content else {
      panic!("ink")
    };
    let pen = content.strokes[0].clone();
    canvas.lift(d, q, &[(ink.id, ink.position, pen.clone())]);
    step(canvas);
    let renders = canvas.page_renders();
    let mut frames = vec![step(canvas)];
    for i in 0..3 {
      let by = 10.0 * (i + 1) as f32;
      let tip = ink_tip(InkTool::Pen, Color::BLACK, 6.0);
      let at = Point::new(40.0 + by, 60.0);
      canvas.set_preview(Some(oxnote_canvas::Preview { tip, at }));
      frames.push(step(canvas));
      canvas.set_wet(d, q, &[moved(&pen, Point::new(by, by))]);
      frames.push(step(canvas));
      canvas.set_lift_offset(q, Point::new(0.0, by));
      frames.push(step(canvas));
    }
    assert!(frames.windows(2).all(|f| f[0] != f[1]), "{what}: every frame shows");
    assert_eq!(canvas.page_renders(), renders, "{what}: the page is not drawn again");
    canvas.set_preview(None);
    canvas.set_wet(d, q, &[]);
    canvas.unlift(d, q, false);
  };

  let (mut nb, mut store) = (Notebook::new("t"), MemoryAssetStore::new());
  let (mut p, ink) = cache_page(&mut nb, &mut store);
  let asset = put_png(&mut nb, &mut store, &detailed_image());
  p.blocks
    .insert(0, image_block(200.0, 100.0, asset, Size::new(100.0, 100.0)));
  // in the area loaded ahead, below the view
  let small = image::RgbaImage::from_pixel(8, 8, image::Rgba([9, 9, 9, 255]));
  let ahead = put_png(&mut nb, &mut store, &small);
  p.blocks.push(image_block(20.0, 330.0, ahead, Size::new(100.0, 100.0)));
  let mut canvas = async_canvas(&gpu);
  canvas.set_page(d, q, &p, &nb, &store);
  overlays(&mut canvas, &ink, "a missing image");
  let step = |canvas: &mut Canvas| oxnote_canvas::render_step_to_rgba(d, q, canvas, &v);
  step(&mut canvas);
  let requests = canvas.take_image_requests();
  let mut deliver = |asset, frames: u64, what: &str| {
    let r = requests.iter().find(|r| r.asset == asset).expect(what);
    let bytes = store.get(&r.key.hash).unwrap();
    let renders = canvas.page_renders();
    canvas.set_image(
      r.key,
      oxnote_canvas::decode_image(bytes, r.key.max_side, r.srgb).unwrap(),
    );
    for _ in 0..3 {
      step(&mut canvas);
    }
    assert_eq!(canvas.page_renders(), renders + frames, "{what}");
  };
  deliver(ahead, 0, "an image outside of the view");
  deliver(asset, 1, "an image in view");

  let (nb, store, mut p, bytes) = pdf_notebook();
  let (ink, ..) = incremental_scene();
  p.blocks.push(ink.clone());
  let mut canvas = plain_canvas(&gpu);
  canvas.set_page(d, q, &p, &nb, &store);
  overlays(&mut canvas, &ink, "a missing pdf tile");
  let v = view((480, 360), 1.0, Point::ZERO);
  let step = |canvas: &mut Canvas| oxnote_canvas::render_step_to_rgba(d, q, canvas, &v);
  step(&mut canvas);
  let renders = canvas.page_renders();
  let waiting = step(&mut canvas);
  assert_eq!(canvas.page_renders(), renders, "tiles still to come");
  let file = oxnote_pdf::open(bytes).unwrap();
  assert!(fulfill_pdf(&mut canvas, file.as_ref()) > 0);
  assert!(step(&mut canvas) != waiting, "shown once there");
  assert_eq!(canvas.page_renders(), renders + 1, "all tiles at once");

  let (mut nb, mut store) = (Notebook::new("t"), MemoryAssetStore::new());
  let (p, ink, _) = tiled_page(&mut nb, &mut store);
  let mut canvas = tiled_canvas(&gpu, 1);
  canvas.set_detail_level(Some(0));
  canvas.set_ink_upload_budget(0);
  canvas.set_page(d, q, &p, &nb, &store);
  overlays(&mut canvas, &ink, "a missing ink tile");
}

/// The GPU time of a frame arrives a few frames later, without waiting for it.
#[test]
fn gpu_time_is_measured_when_asked_for() {
  let Some(shared) = gpu() else { return };
  let adapter = shared.adapter.clone();
  let required_features = oxnote_canvas::GpuTimer::features(&adapter);
  let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
    required_features,
    ..Default::default()
  }))
  .unwrap();
  let gpu = Gpu { adapter, device, queue };
  let mut canvas = plain_canvas(&gpu);
  let v = view((64, 64), 1.0, Point::ZERO);
  let measured = |canvas: &mut Canvas| {
    (0..5)
      .filter_map(|_| {
        oxnote_canvas::render_step_to_rgba(&gpu.device, &gpu.queue, canvas, &v);
        canvas.frame_stats().gpu_ms
      })
      .collect::<Vec<_>>()
  };
  assert!(measured(&mut canvas).is_empty());
  canvas.time_gpu(&gpu.device, &gpu.queue, true);
  let times = measured(&mut canvas);
  assert_eq!(times.is_empty(), required_features.is_empty());
  assert!(times.iter().all(|t| (0.0..10_000.0).contains(t)), "{times:?}");
}

/// Highlighter ink goes below the page's ink, so the page is drawn again where that ink changed, and nowhere else
/// (M19-1). The picture is the one a new canvas draws.
#[test]
fn moving_highlighter_ink_draws_only_its_surroundings() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (nb, store, p, bytes) = pdf_notebook();
  let file = oxnote_pdf::open(bytes).unwrap();
  let (mut ink, _, _, hl, _) = lift_scene();
  if let BlockContent::Ink(c) = &mut ink.content {
    c.strokes[2].points.translate(20.0, -80.0);
  }
  let hl = moved(&hl, Point::new(20.0, -80.0));
  let mut p = page(vec![p.blocks[0].clone(), ink.clone()]);
  p.blocks.push(text_block(
    40.0,
    60.0,
    150.0,
    vec![TextItem::Paragraph(para(vec![TextRun::plain("text over the page")]))],
  ));
  p.background = Some(PageBackground {
    color: Some(Color::rgb(240, 246, 252)),
    lines: Some(RuleLines {
      horizontal: Some(LineSet {
        spacing: 9.0,
        color: Color::rgb(120, 160, 220),
      }),
      ..Default::default()
    }),
  });
  let v = view((360, 300), 1.3, Point::new(3.3, 5.7));
  let canvas = || {
    let mut canvas = plain_canvas(&gpu);
    canvas.set_page(d, q, &p, &nb, &store);
    render_to_rgba(d, q, &mut canvas, &v);
    fulfill_pdf(&mut canvas, file.as_ref());
    canvas
  };
  let mut live = canvas();
  let before = render_to_rgba(d, q, &mut live, &v);
  let renders = live.page_renders();
  let wet = |n: usize| {
    stroke(InkTool::Highlighter, Color::rgb(120, 240, 90), 12.0, {
      let mut points = wave(70.0, 70.0, 40, false);
      points.truncate(n);
      points
    })
  };
  for n in [2, 9, 20, 40, 12] {
    live.set_wet(d, q, &[wet(n)]);
    let got = render_to_rgba(d, q, &mut live, &v);
    let mut fresh = canvas();
    fresh.set_wet(d, q, &[wet(n)]);
    assert!(got == render_to_rgba(d, q, &mut fresh, &v), "{n} points");
    assert!(got != before);
  }
  live.set_wet(d, q, &[]);
  assert!(render_to_rgba(d, q, &mut live, &v) == before, "nothing of it stays");
  assert_eq!(live.page_renders(), renders, "wet ink draws no page");
  assert_eq!(live.page_patches(), 6);

  let lifted = [(ink.id, ink.position, hl)];
  live.lift(d, q, &lifted);
  assert_looks_like(&render_to_rgba(d, q, &mut live, &v), &before, "picked up");
  let renders = live.page_renders();
  for by in [Point::new(4.0, 3.0), Point::new(-15.0, 25.0), Point::new(60.0, 90.0)] {
    live.set_lift_offset(q, by);
    let mut fresh = canvas();
    fresh.lift(d, q, &lifted);
    fresh.set_lift_offset(q, by);
    let got = render_to_rgba(d, q, &mut live, &v);
    assert!(got == render_to_rgba(d, q, &mut fresh, &v), "dragged by {by:?}");
  }
  assert_eq!(live.page_renders(), renders, "a drag draws no page");
  assert_eq!(live.page_patches(), 7, "one to pick it up");
}

/// On Windows the target is as large as the monitor (M10-19): a moving view draws and loads only what is on screen, and
/// the first frame at rest does the remainder (M19-1).
#[test]
fn a_moving_view_draws_and_loads_the_shown_part_first() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut nb, mut store) = (Notebook::new("t"), MemoryAssetStore::new());
  let (mut p, _) = cache_page(&mut nb, &mut store);
  let image = |n: u8| image::RgbaImage::from_pixel(8, 8, image::Rgba([n, 90, 20, 255]));
  let shown = put_png(&mut nb, &mut store, &image(200));
  let hidden = put_png(&mut nb, &mut store, &image(10));
  p.blocks.push(image_block(20.0, 120.0, shown, Size::new(40.0, 40.0)));
  p.blocks.push(image_block(260.0, 180.0, hidden, Size::new(60.0, 60.0)));
  let size = (480, 360);
  let part = (240, 240);
  let v = view(size, 1.0, Point::ZERO);
  let step = |canvas: &mut Canvas, v: &View| oxnote_canvas::render_step_to_rgba(d, q, canvas, v);
  let mut canvas = async_canvas(&gpu);
  canvas.set_shown(Some(part));
  canvas.set_page(d, q, &p, &nb, &store);
  step(&mut canvas, &v);
  let first: Vec<_> = canvas
    .take_image_requests()
    .into_iter()
    .filter(|r| r.priority < 2)
    .map(|r| r.asset)
    .collect();
  assert!(
    first.contains(&shown) && !first.contains(&hidden),
    "loads what shows first"
  );
  assert!(canvas.is_loading(), "the remainder is still to draw");

  let whole = render(&gpu, &p, &nb, &store, v);
  let mut canvas = plain_canvas(&gpu);
  canvas.set_shown(Some(part));
  canvas.set_page(d, q, &p, &nb, &store);
  let covered = |a: &[u8], b: &[u8]| {
    let same = |x: u32, y: u32| {
      let i = ((y * size.0 + x) * 4) as usize;
      a[i..i + 4] == b[i..i + 4]
    };
    (0..part.1).all(|y| (0..part.0).all(|x| same(x, y)))
  };
  let got = step(&mut canvas, &v);
  assert!(covered(&got, &whole), "all of the shown part");
  assert!(got != whole, "and no more");
  assert!(canvas.is_loading());
  let renders = canvas.page_renders();
  assert!(
    step(&mut canvas, &v) == got && canvas.page_renders() == renders,
    "still scrolling, maybe"
  );
  let mut frames = 0;
  while canvas.is_loading() {
    step(&mut canvas, &v);
    frames += 1;
    assert!(frames < 10);
  }
  assert!(step(&mut canvas, &v) == whole, "the remainder at rest");
  assert_eq!(canvas.page_renders(), renders + 1, "then the page is kept");
  // a larger window shows what was not drawn yet
  let moved = view(size, 1.0, Point::new(0.0, 7.0));
  step(&mut canvas, &moved);
  canvas.set_shown(Some(size));
  let whole = render(&gpu, &p, &nb, &store, moved);
  assert!(step(&mut canvas, &moved) == whole, "window made larger");
}

/// A tile of dense handwriting takes several frames to upload, each within the budget to a stroke (M19-1): one frame
/// took them all before. Until then the coarser level shows and the page is drawn once.
#[test]
fn a_large_ink_tile_uploads_over_several_frames() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (nb, store) = (Notebook::new("t"), MemoryAssetStore::new());
  let strokes: Vec<Stroke> = (0..60)
    .map(|i| {
      let y = 10.0 + 5.0 * i as f32;
      let points = line(Point::new(10.0, y), Point::new(400.0, y + 20.0), 200, 3.0);
      stroke(InkTool::Pen, Color::rgb(20, 40, 4 * i), 1.5, points)
    })
    .collect();
  let ink = Block::new(
    Point::ZERO,
    BlockContent::Ink(InkContent {
      strokes: strokes.clone(),
    }),
  );
  let p = page(vec![ink.clone()]);
  let v = view((480, 360), 1.0, Point::ZERO);
  let step = |canvas: &mut Canvas| oxnote_canvas::render_step_to_rgba(d, q, canvas, &v);
  let budget = 100_000;
  let one_stroke = 200 * 48;
  let mut canvas = tiled_canvas(&gpu, 1);
  canvas.set_detail_level(Some(0));
  canvas.set_ink_upload_budget(budget);
  canvas.set_page(d, q, &p, &nb, &store);
  let coarse = step(&mut canvas);
  let mut frames = 1;
  while canvas.ink_tiles_resident() == 0 {
    assert!(canvas.is_loading() && frames < 20, "{frames} frames");
    assert!(canvas.shape_stats().tile_upload_bytes <= budget + one_stroke);
    if frames == 3 {
      // erased while its tile is half uploaded
      canvas.remove_strokes(d, q, &[(ink.id, strokes[0].id), (ink.id, strokes[50].id)]);
    } else if frames < 3 {
      assert_eq!(canvas.page_renders(), 1);
    }
    step(&mut canvas);
    frames += 1;
  }
  assert!(frames > 5, "{frames} frames");
  upload_ink(&gpu, &mut canvas, &v);
  assert!(!canvas.is_loading());
  let mut whole = tiled_canvas(&gpu, usize::MAX);
  whole.set_detail_level(Some(0));
  whole.set_page(d, q, &p, &nb, &store);
  whole.remove_strokes(d, q, &[(ink.id, strokes[0].id), (ink.id, strokes[50].id)]);
  let exact = render_to_rgba(d, q, &mut whole, &v);
  assert!(step(&mut canvas) == exact && exact != coarse);
}

/// A tile too large for one frame costs memory: next to a page at rest it stays out, a scroll towards it loads it.
#[test]
fn a_large_ink_tile_loads_ahead_only_while_scrolling() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (nb, store) = (Notebook::new("t"), MemoryAssetStore::new());
  // one tile in view, the next right below it
  let ink = |top: f32, n: usize| {
    let strokes = (0..n)
      .map(|i| {
        let y = top + 2.0 * i as f32;
        let points = line(Point::new(10.0, y), Point::new(300.0, y), 200, 3.0);
        stroke(InkTool::Pen, Color::BLACK, 1.5, points)
      })
      .collect();
    Block::new(Point::ZERO, BlockContent::Ink(InkContent { strokes }))
  };
  let v = view((480, 360), 1.0, Point::new(0.0, 700.0));
  let below = v.visible().origin.y + v.visible().size.height;
  let p = page(vec![ink(800.0, 5), ink(below + 30.0, 40)]);
  let mut canvas = tiled_canvas(&gpu, 1);
  canvas.set_detail_level(Some(0));
  canvas.set_ink_upload_budget(100_000);
  canvas.set_page(d, q, &p, &nb, &store);
  let step = |canvas: &mut Canvas, v: &View| drop(oxnote_canvas::render_step_to_rgba(d, q, canvas, v));
  for _ in 0..12 {
    step(&mut canvas, &v);
  }
  assert_eq!(canvas.ink_tiles_resident(), 1, "at rest");
  let mut moved = v;
  for _ in 0..12 {
    moved.origin.y += 1.0;
    step(&mut canvas, &moved);
  }
  assert!(moved.visible().origin.y + moved.visible().size.height < below + 30.0);
  assert_eq!(canvas.ink_tiles_resident(), 2, "loaded before it is in view");
}

/// Zero upload budget allocates no staging buffer, a 1-byte budget still makes progress to completion, and zooming out
/// or jumping away drops an in-progress staging buffer (M19-1 review I2).
#[test]
fn ink_tile_upload_edge_cases() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (nb, store) = (Notebook::new("t"), MemoryAssetStore::new());
  let make_strokes = |top: f32, n: usize, pts: usize| {
    let strokes = (0..n)
      .map(|i| {
        let y = top + 3.0 * i as f32;
        let points = line(Point::new(10.0, y), Point::new(300.0, y + 5.0), pts, 3.0);
        stroke(InkTool::Pen, Color::BLACK, 1.5, points)
      })
      .collect();
    Block::new(Point::ZERO, BlockContent::Ink(InkContent { strokes }))
  };
  let v = view((480, 360), 1.0, Point::ZERO);
  let step = |canvas: &mut Canvas, v: &View| drop(oxnote_canvas::render_step_to_rgba(d, q, canvas, v));

  // budget 0: no upload and no staging buffer allocated in VRAM
  let small = page(vec![make_strokes(20.0, 6, 40)]);
  let mut canvas = tiled_canvas(&gpu, 1);
  canvas.set_detail_level(Some(0));
  canvas.set_ink_upload_budget(0);
  canvas.set_page(d, q, &small, &nb, &store);
  step(&mut canvas, &v);
  assert_eq!(canvas.ink_tiles_resident(), 0);
  assert_eq!(canvas.ink_tile_gpu_bytes(), 0, "budget 0 allocates no tile buffer");
  assert_eq!(canvas.shape_stats().tile_upload_bytes, 0);

  // budget 1 (< SHAPE_BYTES): still advances at least one stroke per frame and finishes
  canvas.set_ink_upload_budget(1);
  let mut frames = 0;
  while canvas.ink_tiles_resident() == 0 {
    step(&mut canvas, &v);
    frames += 1;
    assert!(frames <= 12, "budget 1 must finish, stuck after {frames} frames");
    if canvas.ink_tiles_resident() == 0 {
      assert!(
        canvas.ink_tile_gpu_bytes() > 0,
        "in-progress staging buffer counted in ink_tile_gpu_bytes"
      );
      assert!(canvas.shape_stats().tile_upload_bytes > 0);
    }
  }
  upload_ink(&gpu, &mut canvas, &v);
  assert!(!canvas.is_loading());

  // zooming out mid-fill drops the staging buffer
  let large = page(vec![make_strokes(20.0, 60, 200), make_strokes(5000.0, 2, 20)]);
  let mut canvas = tiled_canvas(&gpu, 1);
  canvas.set_detail_level(Some(0));
  canvas.set_ink_upload_budget(100_000);
  canvas.set_page(d, q, &large, &nb, &store);
  step(&mut canvas, &v);
  assert_eq!(canvas.ink_tiles_resident(), 0);
  assert!(
    canvas.ink_tile_gpu_bytes() > 0,
    "staging buffer accounted while filling"
  );
  let during = canvas.ink_gpu_bytes();
  canvas.set_detail_level(Some(1));
  step(&mut canvas, &v);
  assert_eq!(canvas.ink_tile_gpu_bytes(), 0, "zooming out drops staging buffer");
  assert!(
    canvas.ink_gpu_bytes() < during,
    "ink_gpu_bytes drops staging buffer too"
  );

  // jumping away to a distant area drops an abandoned staging buffer
  let mut canvas = tiled_canvas(&gpu, 1);
  canvas.set_detail_level(Some(0));
  canvas.set_ink_upload_budget(100_000);
  canvas.set_page(d, q, &large, &nb, &store);
  step(&mut canvas, &v);
  assert!(canvas.ink_tile_gpu_bytes() > 0);
  let far = view((480, 360), 1.0, Point::new(0.0, 8000.0));
  step(&mut canvas, &far);
  assert_eq!(canvas.ink_tile_gpu_bytes(), 0, "jumping away drops staging buffer");
}

/// On a partly drawn monitor-sized surface, a wet highlighter patch stays within the shown part and never paints
/// outside it without prepared text or tiles (M19-1 review I3).
#[test]
fn highlighter_patch_clips_to_shown_part() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (nb, store) = (Notebook::new("t"), MemoryAssetStore::new());
  let mut p = page(vec![text_block(
    220.0,
    40.0,
    120.0,
    vec![TextItem::Paragraph(para(vec![TextRun::plain("outside shown part")]))],
  )]);
  p.background = Some(PageBackground {
    color: Some(Color::rgb(240, 246, 252)),
    lines: None,
  });
  let size = (480, 360);
  let part = (240, 240);
  let v = view(size, 1.0, Point::ZERO);
  let step = |canvas: &mut Canvas| oxnote_canvas::render_step_to_rgba(d, q, canvas, &v);

  let mut canvas = plain_canvas(&gpu);
  canvas.set_shown(Some(part));
  canvas.set_page(d, q, &p, &nb, &store);
  let initial = step(&mut canvas);
  let renders = canvas.page_renders();

  // highlighter strictly outside the shown part: clipped away, no patch work
  let outside = stroke(
    InkTool::Highlighter,
    Color::rgb(120, 240, 90),
    12.0,
    line(Point::new(220.0, 50.0), Point::new(310.0, 50.0), 10, 3.0),
  );
  canvas.set_wet(d, q, &[outside]);
  let after_outside = step(&mut canvas);
  assert_eq!(canvas.page_patches(), 0, "outside shown part produces no patch");
  assert!(after_outside == initial, "unshown pixels stay untouched");

  // highlighter straddling the boundary: patches only inside `part`
  let spanning = stroke(
    InkTool::Highlighter,
    Color::rgb(120, 240, 90),
    12.0,
    line(Point::new(40.0, 50.0), Point::new(310.0, 50.0), 20, 3.0),
  );
  canvas.set_wet(d, q, std::slice::from_ref(&spanning));
  let after_span = step(&mut canvas);
  assert_eq!(canvas.page_renders(), renders);
  assert_eq!(canvas.page_patches(), 1);
  let outside_unchanged = (0..size.1).all(|y| {
    (0..size.0).all(|x| {
      if x < part.0 && y < part.1 {
        return true;
      }
      let i = ((y * size.0 + x) * 4) as usize;
      after_span[i..i + 4] == initial[i..i + 4]
    })
  });
  assert!(outside_unchanged, "patch must not draw outside shown part");

  // once at rest, the remainder draws cleanly with both the highlighter and the text block
  let mut frames = 0;
  while canvas.is_loading() {
    step(&mut canvas);
    frames += 1;
    assert!(frames < 10);
  }
  let full = step(&mut canvas);
  let mut fresh = plain_canvas(&gpu);
  fresh.set_page(d, q, &p, &nb, &store);
  fresh.set_wet(d, q, &[spanning]);
  assert!(
    full == render_to_rgba(d, q, &mut fresh, &v),
    "full frame matches fresh render"
  );
}

/// Frames that only move the hovering tip or the wet ink (Windows draws them from the pointer message) upload nothing,
/// plan nothing and reuse the rendered page, also while tiles are still coming; the host's next frame goes on loading.
#[test]
fn frames_of_wet_ink_and_hover_load_nothing() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (nb, store, p, bytes) = pdf_notebook();
  let file = oxnote_pdf::open(bytes).expect("test pdf");
  let mut canvas = plain_canvas(&gpu);
  canvas.set_page(d, q, &p, &nb, &store);
  let v = view((360, 240), 1.0, Point::ZERO);
  let frame = |canvas: &mut Canvas| oxnote_canvas::render_step_to_rgba(d, q, canvas, &v);
  frame(&mut canvas);
  let empty = frame(&mut canvas);
  assert!(fulfill_pdf(&mut canvas, file.as_ref()) > 0);
  canvas.take_missing();
  let (waiting, renders) = (canvas.pdf_uploads_waiting(), canvas.page_renders());
  assert!(waiting > 0);
  let tip = ink_tip(InkTool::Pen, Color::rgb(0, 0, 200), 6.0);
  // a host paint that drew nothing still clears `begin_frame` in `after_paint`, and an unchanged preview still loads
  // nothing
  canvas.begin_frame(Point::ZERO);
  assert!(canvas.take_missing().is_none());
  let mut last_preview = None;
  for i in 0..10 {
    if i % 2 == 0 {
      let at = Point::new(20.0 + i as f32, 60.0);
      last_preview = Some(oxnote_canvas::Preview { tip, at });
      canvas.set_preview(last_preview);
    } else {
      let line = line(Point::new(200.0, 20.0), Point::new(210.0 + i as f32, 40.0), 4, 0.5);
      canvas.set_wet(d, q, &[stroke(InkTool::Pen, Color::rgb(0, 0, 0), 2.0, line)]);
    }
    assert!(frame(&mut canvas) != empty, "the tip or the ink shows");
  }
  canvas.set_preview(last_preview);
  frame(&mut canvas);
  assert_eq!(canvas.pdf_uploads_waiting(), waiting, "no tile is uploaded");
  assert_eq!(canvas.page_renders(), renders, "the page is not rendered");
  assert!(canvas.take_missing().is_none(), "nothing is planned");
  assert!(canvas.is_loading(), "the host keeps drawing frames of its own");
  frame(&mut canvas);
  assert_eq!(canvas.pdf_uploads_waiting(), 0);
}

/// The window grew since the last frame that loads: a frame for the tip draws what shows now.
#[test]
fn a_larger_shown_part_is_drawn_also_for_the_tip() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (nb, store, p, _) = pdf_notebook();
  let v = view((360, 240), 1.0, Point::ZERO);
  let tip = ink_tip(InkTool::Pen, Color::rgb(0, 0, 200), 6.0);
  let preview = Some(oxnote_canvas::Preview {
    tip,
    at: Point::new(20.0, 20.0),
  });
  let frame = |grows: bool| {
    let mut canvas = plain_canvas(&gpu);
    canvas.set_page(d, q, &p, &nb, &store);
    if grows {
      canvas.set_shown(Some((100, 80)));
      oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
    }
    canvas.set_shown(Some((360, 240)));
    canvas.set_preview(preview);
    oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v)
  };
  assert!(frame(true) == frame(false));
}

/// Tiles and images share a frame's upload budget; a frame that uploads nothing else uploads one of them, and they take
/// turns. The image in view goes before one that is only near, and one that was passed is dropped.
#[test]
fn a_frame_uploads_tiles_and_images_within_one_budget() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut nb, mut store, pdf, bytes) = pdf_notebook();
  let file = oxnote_pdf::open(bytes).expect("test pdf");
  let mut blocks = big_pdf_page(&pdf).blocks;
  blocks.extend(prefetch_page(&mut nb, &mut store).blocks);
  let p = page(blocks);
  let v = view((100, 100), 1.0, Point::ZERO);
  let mut canvas = async_canvas(&gpu);
  canvas.set_page(d, q, &p, &nb, &store);
  oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
  canvas.set_upload_budget(1);
  let images = canvas.take_image_requests();
  assert!(images.len() >= 2 && images[0].priority == 0, "{images:?}");
  let decode = |r: &oxnote_canvas::ImageRequest| {
    oxnote_canvas::decode_image(store.get(&r.key.hash).unwrap(), r.key.max_side, false).unwrap()
  };
  // the one near the view arrives first
  for r in images.iter().rev() {
    canvas.set_image(r.key, decode(r));
  }
  let tiles = fulfill_pdf(&mut canvas, file.as_ref());
  assert!(tiles > 0);
  let frame = |canvas: &mut Canvas, v: &View| {
    oxnote_canvas::render_step_to_rgba(d, q, canvas, v);
    canvas.take_missing().unwrap().1
  };
  let one = 21_844;
  let mut turns = Vec::new();
  while canvas.pdf_upload_bytes_waiting() > 0 {
    frame(&mut canvas, &v);
    let stats = canvas.frame_stats();
    turns.push((stats.pdf_upload_bytes > 0, stats.image_upload_bytes));
  }
  assert_eq!(turns[..3], [(true, 0), (false, one), (true, 0)]);
  assert_eq!(canvas.image_cache_bytes(), one);
  let left = canvas.take_missing();
  assert!(left.is_none() && canvas.is_loading(), "the one near waits");
  // both images are out of reach now
  let away = view((100, 100), 1.0, Point::new(0.0, 5000.0));
  frame(&mut canvas, &away);
  assert_eq!(canvas.image_cache_bytes(), one, "dropped, not uploaded");
  assert!(!canvas.is_loading());
}

/// Renders what the last frame asked for on another thread, up to the GPU's memory.
fn deliver_staged(gpu: &Gpu, canvas: &mut Canvas) {
  let (_, _, _, bytes) = pdf_notebook();
  let stager = canvas.tile_stager(&gpu.device, &gpu.queue);
  let requests = canvas.take_pdf_requests();
  let tiles = std::thread::spawn(move || {
    let file = oxnote_pdf::open(bytes).expect("test pdf");
    let stage = |r: &oxnote_canvas::PdfTileRequest| {
      let request = oxnote_pdf::RenderRequest {
        scale: r.scale,
        region: Some(r.region),
        background: [255, 255, 255, 255],
      };
      let b = file.render(r.index, &request).unwrap();
      (r.key, stager.stage((b.width, b.height), &b.rgba).unwrap())
    };
    requests.iter().map(stage).collect::<Vec<_>>()
  });
  for (key, tile) in tiles.join().unwrap() {
    canvas.set_staged_pdf_tile(key, tile);
  }
}

/// A PDF page at 4 px per point whose whole page, at 1 px per point, is uploaded; its sharp tiles are delivered.
fn sharp_tiles_waiting(gpu: &Gpu, staged: bool) -> (Canvas, View) {
  let (d, q) = (&gpu.device, &gpu.queue);
  let (nb, store, pdf, bytes) = pdf_notebook();
  let file = oxnote_pdf::open(bytes).expect("test pdf");
  let mut canvas = async_canvas(gpu);
  canvas.set_page(d, q, &big_pdf_page(&pdf), &nb, &store);
  let far = view((200, 200), 1.0, Point::ZERO);
  oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &far);
  fulfill_pdf(&mut canvas, file.as_ref());
  upload_waiting(gpu, &mut canvas, &far);
  let v = view((1024, 1024), 4.0, Point::ZERO);
  oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
  if staged {
    deliver_staged(gpu, &mut canvas);
  }
  for r in canvas.take_pdf_requests() {
    let request = oxnote_pdf::RenderRequest {
      scale: r.scale,
      region: Some(r.region),
      background: [255, 255, 255, 255],
    };
    let b = file.render(r.index, &request).unwrap();
    canvas.set_pdf_tile(r.key, (b.width, b.height), b.rgba);
  }
  assert!(canvas.pdf_upload_bytes_waiting() > 4 << 20);
  (canvas, v)
}

/// Copying pixels must not make the frames of a moving view or of a stroke, lasso or drag longer. At rest, and for a
/// page that shows nothing, it goes faster.
#[test]
fn a_busy_frame_copies_one_mebibyte_of_tiles() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let bytes = |canvas: &mut Canvas, v: &View| {
    canvas.begin_frame(Point::ZERO);
    oxnote_canvas::render_step_to_rgba(d, q, canvas, v);
    canvas.frame_stats().pdf_upload_bytes
  };
  let busy = 1 << 20;
  let (mut canvas, v) = sharp_tiles_waiting(&gpu, false);
  let still = bytes(&mut canvas, &v);
  assert!(
    still > 4 * busy && still <= oxnote_canvas::DEFAULT_UPLOAD_BUDGET,
    "{still}"
  );

  let (mut canvas, mut v) = sharp_tiles_waiting(&gpu, false);
  let mut frames = 0;
  while canvas.pdf_upload_bytes_waiting() > 0 {
    v.origin.y += 0.25;
    let sent = bytes(&mut canvas, &v);
    assert!(sent > 0 && sent <= busy, "moving: {sent}");
    frames += 1;
  }
  assert!(frames >= 5, "{frames}");

  let (mut canvas, v) = sharp_tiles_waiting(&gpu, false);
  let (_, pen, ..) = incremental_scene();
  canvas.set_wet(d, q, std::slice::from_ref(&pen));
  let sent = bytes(&mut canvas, &v);
  assert!(sent > 0 && sent <= busy, "a stroke in progress: {sent}");
  canvas.set_wet(d, q, &[]);
  assert!(bytes(&mut canvas, &v) > busy, "the stroke is finished");

  let (nb, store, pdf, file) = pdf_notebook();
  let file = oxnote_pdf::open(file).expect("test pdf");
  let mut canvas = async_canvas(&gpu);
  canvas.set_page(d, q, &big_pdf_page(&pdf), &nb, &store);
  let mut v = view((400, 500), 1.5, Point::ZERO);
  oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
  assert!(fulfill_pdf(&mut canvas, file.as_ref()) > 0);
  v.origin.y += 1.0;
  bytes(&mut canvas, &v);
  assert!(
    canvas.frame_stats().pdf_uploads > 0,
    "a page that shows nothing does not wait"
  );
}

/// A worker submits the copy into a new texture itself, so all its tiles show in the next frame. A reused texture is
/// filled by the frame: one tile per frame of a moving view, all of them at rest.
#[test]
fn staged_tiles_cost_the_frame_little() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut canvas, mut v) = sharp_tiles_waiting(&gpu, true);
  let tiles = canvas.pdf_uploads_waiting();
  v.origin.y += 0.25;
  let sharp = oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
  let stats = canvas.frame_stats();
  assert_eq!((stats.pdf_uploads, stats.pdf_upload_bytes), (tiles, 0));

  // the view leaves the page, its textures serve the same tiles again
  for moving in [true, false] {
    let away = view((1024, 1024), 4.0, Point::new(0.0, 1e5));
    canvas.set_pdf_budget(0);
    oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &away);
    canvas.set_pdf_budget(1 << 30);
    oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
    let _ = d.poll(wgpu::PollType::wait_indefinitely());
    let (_, bytes) = canvas.spare_bytes();
    assert!(bytes > 0, "the staging buffers are kept too");
    deliver_staged(&gpu, &mut canvas);
    let waiting = canvas.pdf_uploads_waiting();
    assert!(waiting >= 2);
    let mut frames = 0;
    while canvas.pdf_uploads_waiting() > 0 {
      let behind = canvas.pdf_upload_bytes_waiting() >= oxnote_canvas::pdf::MAX_WAITING_BYTES;
      v.origin.y += if moving { 0.25 } else { 0.0 };
      oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
      frames += 1;
      let copied = canvas.frame_stats().pdf_upload_bytes;
      assert!(copied > 0, "no new texture");
      assert!(!moving || behind || copied <= 4_300_000, "{copied}");
    }
    assert!(if moving { frames > 1 } else { frames == 1 }, "{frames} for {waiting}");
  }
  v.origin.y = 0.25;
  assert!(oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v) == sharp);
  canvas.rest();
  assert_eq!(canvas.spare_bytes(), (0, 0), "nothing is kept for later at rest");
}

/// A tile uploaded in strips shows once it is complete, and as if it had been uploaded at once or by a worker.
#[test]
fn tiles_show_when_their_last_strip_is_there() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut whole, v) = sharp_tiles_waiting(&gpu, false);
  upload_waiting(&gpu, &mut whole, &v);
  let sharp = oxnote_canvas::render_step_to_rgba(d, q, &mut whole, &v);
  let (mut staged, _) = sharp_tiles_waiting(&gpu, true);
  upload_waiting(&gpu, &mut staged, &v);
  assert!(oxnote_canvas::render_step_to_rgba(d, q, &mut staged, &v) == sharp);

  let (mut strips, _) = sharp_tiles_waiting(&gpu, false);
  strips.set_upload_budget(300_000);
  let first = oxnote_canvas::render_step_to_rgba(d, q, &mut strips, &v);
  assert!(first != sharp);
  assert_eq!(strips.frame_stats().pdf_uploads, 0);
  while strips.pdf_upload_bytes_waiting() > 0 {
    let picture = oxnote_canvas::render_step_to_rgba(d, q, &mut strips, &v);
    assert!(strips.frame_stats().pdf_uploads > 0 || picture == first || picture == sharp);
  }
  assert!(oxnote_canvas::render_step_to_rgba(d, q, &mut strips, &v) == sharp);
}

/// A highlighter drawn over the text of a PDF page (M18-2): one line, an underline, three lines at once, and a diagonal
/// that stays as drawn. The marks end where the text ends.
#[test]
fn highlighter_on_pdf_text() {
  use oxnote_editor::{Editor, InkStyle, PdfInsert, PointerKind, Sample, Tool};
  use oxnote_pdf::testpdf::{TestPage, build, text_lines};
  let Some(gpu) = gpu() else { return };
  let lines = [
    "Holy type",
    "Marked words only",
    "under this line",
    "three lines of",
    "text at once,",
    "short",
  ];
  let content = text_lines("F1", &lines.map(String::from), 20.0, 260.0, 16.0);
  let bytes = build(&[TestPage {
    width: 180.0,
    height: 290.0,
    ..TestPage::a4(content)
  }]);
  let mut nb = Notebook::new("t");
  let p = Page::new("");
  let id = p.id;
  nb.entries.push(SectionEntry::Section(Section {
    id: oxnote_core::SectionId::new(),
    name: "S".into(),
    color: None,
    pages: vec![p],
  }));
  let mut store =
    oxnote_store::Store::create(oxnote_store::MemoryStorage::new(), nb.id, uuid::Uuid::from_u128(1)).unwrap();
  store.apply(oxnote_store::into_ops(nb), 0).unwrap();
  let mut ed = Editor::new(store);
  ed.open_page(id).unwrap();
  let top = 60.0;
  ed.insert_pdf(&bytes, Point::new(0.0, top), PdfInsert::default())
    .unwrap();
  ed.set_tool(Tool::Highlighter).unwrap();
  let file = oxnote_pdf::open(bytes.clone()).unwrap();
  let boxes = file.lines(0).unwrap();
  for (asset, index) in ed
    .pdf_lines_wanted(oxnote_core::Rect::new(0.0, 0.0, 500.0, 500.0))
    .unwrap()
  {
    ed.set_pdf_lines(asset, index, file.lines(index).unwrap());
  }
  let mid = |i: usize| top + 0.5 * (boxes.lines[i].top() + boxes.lines[i].bottom());
  let mut draw = |width: f32, a: (f32, f32), b: (f32, f32)| {
    ed.set_style(InkStyle {
      width,
      ..InkStyle::highlighter()
    });
    ed.pointer_down(PointerKind::Pen, Sample::new(a.0, a.1, 0)).unwrap();
    ed.pointer_move(&[Sample::new(b.0, b.1, 100)]).unwrap();
    ed.pointer_up().unwrap();
  };
  let end = |i: usize| boxes.lines[i].span().unwrap().1;
  draw(10.0, (18.0, mid(1) + 2.0), (end(1) + 1.0, mid(1) - 2.0));
  draw(3.0, (18.0, mid(2) + 4.0), (end(2), mid(2) + 3.0));
  draw(50.0, (18.0, mid(4)), (end(3), mid(4)));
  draw(6.0, (150.0, top + 20.0), (175.0, top + 80.0));

  let nb = ed.notebook();
  let page = ed.page().unwrap();
  let mut assets = MemoryAssetStore::new();
  assets.put(bytes);
  let (d, q) = (&gpu.device, &gpu.queue);
  let options = CanvasOptions {
    system_fonts: false,
    ..Default::default()
  };
  let mut canvas = Canvas::with_options(d, q, FORMAT, options);
  canvas.set_page(d, q, &page, &nb, &assets);
  let size = (480, 960);
  let v = view(size, 2.0, Point::ZERO);
  render_to_rgba(d, q, &mut canvas, &v);
  fulfill_pdf(&mut canvas, file.as_ref());
  let img = render_to_rgba(d, q, &mut canvas, &v);
  check_with("highlighter_on_pdf_text", size, &img, DEFAULT);
  // along the marked line (middle AND top/bottom corners): yellow up to the first and last glyph's edge, white outside
  let k = v.px_per_pt();
  let yellow_at = |x: f32, y: f32| {
    let (px, py) = ((x * k) as u32, (y * k) as u32);
    let i = ((py * size.0 + px) * 4) as usize;
    img[i + 2] < 200 && img[i] > 230
  };
  let line_top = top + boxes.lines[1].top();
  let line_bot = top + boxes.lines[1].bottom();
  for y in [mid(1), line_top + 0.5, line_bot - 0.5] {
    assert_eq!((yellow_at(end(1) - 0.5, y), yellow_at(end(1) + 0.5, y)), (true, false));
    assert_eq!((yellow_at(20.0 + 0.5, y), yellow_at(20.0 - 0.5, y)), (true, false));
  }
}

/// A PDF page hides highlighter ink of the blocks below it, as it hides everything else there, and shows what is above
/// it, also where two PDF pages overlap.
#[test]
fn a_pdf_page_hides_the_highlighter_ink_below_it() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (nb, store, p, bytes) = pdf_notebook();
  let file = oxnote_pdf::open(bytes).unwrap();
  let highlight = |y: f32| {
    let s = stroke(
      InkTool::Highlighter,
      Color::rgb(255, 230, 0),
      12.0,
      wave(80.0, y, 20, false),
    );
    Block::new(Point::ZERO, BlockContent::Ink(InkContent { strokes: vec![s] }))
  };
  let (below, between, above) = (highlight(40.0), highlight(100.0), highlight(160.0));
  // x 10 to 160 and x 100 to 250, both y 10 to 222
  let (first, mut second) = (p.blocks[0].clone(), p.blocks[0].clone());
  second.id = oxnote_core::BlockId::new();
  second.position.x = 100.0;
  let size = (400, 300);
  let v = view(size, 1.0, Point::ZERO);
  let render = |blocks: &[&Block]| {
    let mut canvas = plain_canvas(&gpu);
    let blocks = blocks.iter().map(|b| (*b).clone()).collect();
    canvas.set_page(d, q, &page(blocks), &nb, &store);
    render_to_rgba(d, q, &mut canvas, &v);
    fulfill_pdf(&mut canvas, file.as_ref());
    render_to_rgba(d, q, &mut canvas, &v)
  };
  let got = render(&[&below, &first, &between, &second, &above]);
  // a page edge itself has a frame around it
  let same = |want: &[u8], (x0, x1): (f32, f32)| {
    let px = |pt: f32| (pt * v.px_per_pt()) as u32;
    (px(12.0)..px(220.0)).all(|y| {
      (px(x0)..px(x1)).all(|x| {
        let i = ((y * size.0 + x) * 4) as usize;
        got[i..i + 4] == want[i..i + 4]
      })
    })
  };
  assert!(
    same(&render(&[&first, &between, &above]), (12.0, 98.0)),
    "the first page hides what is below it"
  );
  assert!(
    same(&render(&[&second, &above]), (102.0, 248.0)),
    "the second page hides the ink on the first too"
  );
  assert!(
    same(&render(&[&below, &between, &above]), (252.0, 290.0)),
    "beside the pages all ink shows"
  );
}

/// Highlighter ink on a PDF page looks the same while it is dragged as before and after: black text stays black.
#[test]
fn highlighter_over_a_pdf_page_looks_the_same_while_it_is_dragged() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (nb, store, p, bytes) = pdf_notebook();
  let file = oxnote_pdf::open(bytes).unwrap();
  let (mut ink, pen, _, hl, added) = lift_scene();
  if let BlockContent::Ink(c) = &mut ink.content {
    // over the text at the top of the PDF page and past its right edge
    c.strokes[2].points.translate(20.0, -80.0);
  }
  let hl = moved(&hl, Point::new(20.0, -80.0));
  let size = (360, 300);
  let v = view(size, 1.0, Point::ZERO);
  let canvas = |by: Point| {
    let mut canvas = plain_canvas(&gpu);
    canvas.set_page(d, q, &page(vec![p.blocks[0].clone(), ink.clone()]), &nb, &store);
    canvas.add_strokes(d, q, ink.id, ink.position, std::slice::from_ref(&added));
    if by != Point::ZERO {
      canvas.remove_strokes(d, q, &[(ink.id, hl.id)]);
      canvas.add_strokes(d, q, ink.id, ink.position, &[moved(&hl, by)]);
    }
    render_to_rgba(d, q, &mut canvas, &v);
    fulfill_pdf(&mut canvas, file.as_ref());
    canvas
  };
  let mut dragged = canvas(Point::ZERO);
  let before = render_to_rgba(d, q, &mut dragged, &v);
  dragged.lift(d, q, &[(ink.id, ink.position, hl.clone())]);
  assert_looks_like(&render_to_rgba(d, q, &mut dragged, &v), &before, "picked up");
  let by = Point::new(-15.0, 25.0);
  dragged.set_lift_offset(q, by);
  let after = render_to_rgba(d, q, &mut canvas(by), &v);
  assert!(after != before);
  assert_looks_like(&render_to_rgba(d, q, &mut dragged, &v), &after, "on its way");
  dragged.set_lift_offset(q, Point::ZERO);
  let beside = view(size, 1.0, Point::new(165.0, 0.0));
  let t = target(&gpu, size);
  dragged.render(d, q, &t, &beside);
  let renders = dragged.page_renders();
  dragged.set_lift_offset(q, by);
  dragged.render(d, q, &t, &beside);
  assert_eq!(dragged.page_renders(), renders, "no PDF page in view");
  dragged.lift(d, q, &[(ink.id, ink.position, pen)]);
  dragged.render(d, q, &t, &v);
  let renders = dragged.page_renders();
  dragged.set_lift_offset(q, by);
  dragged.render(d, q, &t, &v);
  assert_eq!(dragged.page_renders(), renders, "pen ink only");
  dragged.unlift(d, q, true);
  assert!(render_to_rgba(d, q, &mut dragged, &v) == before, "put back");
}

/// Ink dragged from below a picture onto it looks the same while it is dragged, after the drop, when the page is prepared
/// again and after a restart; undo and redo as well. The drop draws nothing twice and needs no prepare (M18-5).
#[test]
fn ink_dropped_on_a_picture_looks_as_it_did_while_dragged() {
  use oxnote_editor::{Editor, Item};
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let mut nb = Notebook::new("t");
  let mut assets = MemoryAssetStore::new();
  let [scan, card, _] = pictures(&mut nb, &mut assets);
  let rows: Vec<_> = [
    (InkTool::Pen, 3.0, 20.0),
    (InkTool::Highlighter, 14.0, 26.0),
    (InkTool::Pen, 3.0, 44.0),
  ]
  .into_iter()
  .map(|(tool, width, y)| {
    let color = if tool == InkTool::Pen {
      Color::rgb(20, 60, 160)
    } else {
      YELLOW
    };
    stroke(tool, color, width, wave(10.0, y, 12, false))
  })
  .collect();
  let ink = Block::new(Point::ZERO, BlockContent::Ink(InkContent { strokes: rows.clone() }));
  let mut p = page(vec![
    ink.clone(),
    image_block(120.0, 80.0, scan, Size::new(120.0, 90.0)),
    image_block(180.0, 110.0, card, Size::new(90.0, 90.0)),
  ]);
  p.background = Default::default();
  let id = p.id;
  nb.entries.push(SectionEntry::Section(Section {
    id: oxnote_core::SectionId::new(),
    name: "S".into(),
    color: None,
    pages: vec![p],
  }));
  let mut store =
    oxnote_store::Store::create(oxnote_store::MemoryStorage::new(), nb.id, uuid::Uuid::from_u128(1)).unwrap();
  store.apply(oxnote_store::into_ops(nb), 0).unwrap();
  let mut ed = Editor::new(store);
  ed.open_page(id).unwrap();
  let size = (380, 300);
  let v = view(size, 1.0, Point::ZERO);
  let fresh = |ed: &Editor<oxnote_store::MemoryStorage>| {
    let mut canvas = plain_canvas(&gpu);
    canvas.set_page(d, q, &ed.page().unwrap(), &ed.notebook(), &assets);
    render_to_rgba(d, q, &mut canvas, &v)
  };
  let mut canvas = plain_canvas(&gpu);
  canvas.set_page(d, q, &ed.page().unwrap(), &ed.notebook(), &assets);
  let start = render_to_rgba(d, q, &mut canvas, &v);
  ed.take_delta();
  // as the hosts do it; whether the drop showed the originals again
  let show = |ed: &mut Editor<oxnote_store::MemoryStorage>, canvas: &mut Canvas, dropped: bool| {
    let delta = ed.take_delta();
    assert!(!delta.reload);
    if dropped {
      let added: Vec<_> = delta.added_strokes.iter().map(|(b, _, s)| (*b, s.id)).collect();
      assert!(canvas.lift_covered_by(&added), "every lifted stroke is replaced");
      canvas.unlift(d, q, false);
    }
    let removed = delta.removed_strokes.iter().map(|k| StrokeChange::Remove(*k));
    let added = delta
      .added_strokes
      .iter()
      .map(|(b, at, s)| StrokeChange::Add(*b, *at, s));
    {
      let below = ed.stroke_below(delta.added_strokes.iter().map(|(b, ..)| *b));
      canvas.update_strokes(d, q, Some(&below), removed.chain(added));
    }
    let changed = [delta.changed_blocks, canvas.added_blocks()].concat();
    let blocks = ed.shown_blocks(&changed);
    let changes: Vec<_> = blocks
      .iter()
      .map(|(id, now)| BlockChange {
        id: *id,
        now: now.as_ref().map(|b| PlacedBlock {
          block: b,
          origin: b.origin,
          below: b.below,
        }),
      })
      .collect();
    let page = ed.page_id().unwrap();
    let prepare = canvas.update_blocks(d, q, page, &ed.page_context(), &changes);
    assert!(!prepare, "the page is prepared again");
  };
  // from the paper onto both pictures, further on them, and one stroke back off them
  let mut looks = vec![start];
  for (n, by) in [(3, (130.0, 80.0)), (3, (20.0, 15.0)), (1, (-140.0, 90.0))] {
    let at = ed.page().unwrap();
    let strokes = at.blocks.iter().filter_map(|b| match &b.content {
      BlockContent::Ink(ink) => Some(ink.strokes.iter().map(|s| Item::Stroke(b.id, s.id))),
      _ => None,
    });
    let items: Vec<_> = strokes.flatten().take(n).collect();
    assert_eq!(items.len(), n);
    ed.select(items);
    canvas.lift(d, q, &ed.selected_strokes().unwrap());
    let by = Point::new(by.0, by.1);
    canvas.set_lift_offset(q, by);
    let dragged = render_to_rgba(d, q, &mut canvas, &v);
    ed.move_selection(by.x, by.y).unwrap();
    show(&mut ed, &mut canvas, true);
    let dropped = render_to_rgba(d, q, &mut canvas, &v);
    assert_looks_like(&dropped, &dragged, "dropped");
    assert_looks_like(&fresh(&ed), &dropped, "prepared again");
    let storage = ed.store().unwrap().storage().clone();
    let mut again = Editor::new(oxnote_store::Store::open(storage, uuid::Uuid::from_u128(1)).unwrap());
    again.open_page(id).unwrap();
    assert!(fresh(&again) == fresh(&ed), "opened again");
    looks.push(dropped);
  }
  for back in [true, false] {
    let steps: Vec<usize> = if back { vec![2, 1, 0] } else { vec![1, 2, 3] };
    for i in steps {
      if back { ed.undo() } else { ed.redo() }.unwrap();
      show(&mut ed, &mut canvas, false);
      let what = format!("back: {back}, {i} steps");
      assert_looks_like(&render_to_rgba(d, q, &mut canvas, &v), &looks[i], &what);
      assert_looks_like(&fresh(&ed), &looks[i], &format!("{what}, prepared again"));
    }
  }
}

/// A white 80x60 scan with black bars, a grey card half see-through at the right and [`disc_png`], as assets.
fn pictures(nb: &mut Notebook, store: &mut MemoryAssetStore) -> [oxnote_core::AssetId; 3] {
  let png = |img: image::RgbaImage| {
    let mut out = Vec::new();
    img
      .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
      .unwrap();
    out
  };
  let scan = image::RgbaImage::from_fn(80, 60, |x, y| {
    let text = y % 12 < 4 && x % 9 < 6 && (4..76).contains(&x);
    image::Rgba(if text { [0, 0, 0, 255] } else { [255; 4] })
  });
  let card = image::RgbaImage::from_fn(40, 40, |x, _| {
    image::Rgba([128, 128, 128, if x < 20 { 255 } else { 128 }])
  });
  [png(scan), png(card), disc_png()].map(|data| {
    let len = data.len() as u64;
    nb.add_asset(store.put(data), len, "image/png".into(), None)
  })
}

fn highlight(x: f32, y: f32, color: Color) -> Block {
  let s = stroke(InkTool::Highlighter, color, 14.0, wave(x, y, 20, false));
  Block::new(Point::ZERO, BlockContent::Ink(InkContent { strokes: vec![s] }))
}

const YELLOW: Color = Color::rgb(255, 230, 0);
const PINK: Color = Color::rgb(255, 90, 200);

/// Highlighter ink above a picture colours it and leaves its black black, ink below one is hidden or shows through
/// where the picture does (M18-4), against the colours worked out from renders without the one or the other.
#[test]
fn highlighter_on_pictures() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut nb, mut store, pdf, bytes) = pdf_notebook();
  let file = oxnote_pdf::open(bytes).unwrap();
  let [scan, card, disc] = pictures(&mut nb, &mut store);
  let size = (460, 330);
  let v = view(size, 1.0, Point::ZERO);
  let render = |format: wgpu::TextureFormat, back: Option<Color>, blocks: &[&Block]| {
    let options = CanvasOptions {
      system_fonts: false,
      ..Default::default()
    };
    let mut canvas = Canvas::with_options(d, q, format, options);
    let mut p = page(blocks.iter().map(|b| (*b).clone()).collect());
    p.background = back.map(|color| PageBackground {
      color: Some(color),
      ..Default::default()
    });
    canvas.set_page(d, q, &p, &nb, &store);
    render_to_rgba(d, q, &mut canvas, &v);
    fulfill_pdf(&mut canvas, file.as_ref());
    render_to_rgba(d, q, &mut canvas, &v)
  };

  let scan_block = image_block(20.0, 20.0, scan, Size::new(160.0, 90.0));
  let card_block = image_block(30.0, 125.0, card, Size::new(80.0, 80.0));
  let disc_block = image_block(120.0, 125.0, disc, Size::new(80.0, 80.0));
  let (above, below) = (highlight(10.0, 60.0, YELLOW), highlight(10.0, 165.0, YELLOW));
  for (picture, ink) in [
    (&scan_block, &above),
    (&card_block, &below),
    (&disc_block, &below),
    (&scan_block, &highlight(10.0, 60.0, PINK)),
    (&card_block, &highlight(10.0, 165.0, PINK)),
  ] {
    let white = render(FORMAT, None, &[picture]);
    let black = render(FORMAT, Some(Color::BLACK), &[picture]);
    let ink_only = render(FORMAT, None, &[ink]);
    let share = |i: usize| f32::from(ink_only[i]) / 255.0;
    // what the picture adds itself is its colour over black; the rest is the page through it
    let hides = |i: usize| f32::from(black[i]) + share(i) * (f32::from(white[i]) - f32::from(black[i]));
    let colours = |i: usize| share(i) * f32::from(white[i]);
    let over = render(FORMAT, None, &[picture, ink]);
    let under = render(FORMAT, None, &[ink, picture]);
    let worst = |got: &[u8], want: &dyn Fn(usize) -> f32| {
      (0..got.len())
        .map(|i| (f32::from(got[i]) - want(i)).abs())
        .fold(0.0, f32::max)
    };
    assert!(over != white, "the ink shows");
    let w = worst(&over, &colours);
    assert!(w <= 3.0, "ink above is off by {w}");
    // the half see-through red ring is the one picture that is neither grey nor solid there
    let near = if std::ptr::eq(picture, &disc_block) { 24.0 } else { 3.0 };
    let w = worst(&under, &hides);
    assert!(w <= near, "ink below is off by {w}");
  }

  // all at once: overlapping pictures with ink between them, a picture over the edge of a PDF page
  let mut on_scan = disc_block.clone();
  (on_scan.id, on_scan.position) = (oxnote_core::BlockId::new(), Point::new(90.0, 25.0));
  let mut pdf_page = pdf.blocks[0].clone();
  pdf_page.position = Point::new(190.0, 10.0);
  let beside = image_block(300.0, 120.0, scan, Size::new(40.0, 60.0));
  let (pink, last) = (highlight(150.0, 40.0, PINK), highlight(180.0, 150.0, YELLOW));
  let blocks = [
    &below,
    &scan_block,
    &above,
    &on_scan,
    &card_block,
    &disc_block,
    &pdf_page,
    &pink,
    &beside,
    &last,
  ];
  let img = render(FORMAT, None, &blocks);
  check_with("highlighter_on_pictures", size, &img, DEFAULT);
  let at = |img: &[u8], x: f32, y: f32| -> [u8; 3] {
    let (px, py) = ((x * v.px_per_pt()) as usize, (y * v.px_per_pt()) as usize);
    let i = (py * size.0 as usize + px) * 4;
    [img[i], img[i + 1], img[i + 2]]
  };
  // the ink on the scan shows through the empty corner of the disc above it
  assert!(at(&img, 97.0, 57.0)[2] < 170, "{:?}", at(&img, 97.0, 57.0));

  // the same picture in linear light
  let srgb = render(wgpu::TextureFormat::Rgba8UnormSrgb, None, &blocks);
  let black_stays = (0..size.0 as usize * size.1 as usize)
    .filter(|p| img[p * 4..p * 4 + 3] == [0; 3])
    .all(|p| srgb[p * 4..p * 4 + 3].iter().all(|c| *c < 8));
  assert!(black_stays && at(&srgb, 97.0, 57.0)[2] < 220);
}

/// Panics unless a drag drawn over the cached page looks like the page drawn with the ink there. Rounding is off by one;
/// the edge pixels of light ink over dark parts of a picture are off by more, as the cached page has the sum of both.
fn assert_looks_like(got: &[u8], want: &[u8], what: &str) {
  assert_close(got, want, 1, what);
}

/// As [`assert_looks_like`], where all may be off by `rounding`.
fn assert_close(got: &[u8], want: &[u8], rounding: u8, what: &str) {
  assert_eq!(got.len(), want.len());
  let pixels = got.as_chunks::<4>().0.iter().zip(want.as_chunks::<4>().0);
  let off = pixels.map(|(a, b)| (0..4).map(|i| a[i].abs_diff(b[i])).max().unwrap());
  let edges: Vec<u8> = off.filter(|d| *d > rounding).collect();
  let worst = edges.iter().max().copied().unwrap_or(0);
  assert!(
    edges.len() <= got.len() / 4 / 500 && worst <= 40,
    "{what}: {} pixels are off by up to {worst}",
    edges.len()
  );
}

/// Dragging highlighter ink draws neither the page nor a part of it, whatever is below the ink and however much of it
/// moves, and looks like the page with the ink dropped there. Writing draws the surroundings of the new ink (M19-7).
#[test]
fn dragged_highlighter_ink_draws_nothing_of_the_page() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut nb, mut store, pdf, bytes) = pdf_notebook();
  let file = oxnote_pdf::open(bytes).unwrap();
  let [scan, card, _] = pictures(&mut nb, &mut store);
  let picture = image_block(20.0, 20.0, scan, Size::new(160.0, 90.0));
  let see_through = image_block(20.0, 20.0, card, Size::new(160.0, 90.0));
  let mut missing = picture.clone();
  if let BlockContent::Image(i) = &mut missing.content {
    i.asset = None;
  }
  let pen = Block::new(
    Point::ZERO,
    BlockContent::Ink(InkContent {
      strokes: vec![stroke(
        InkTool::Pen,
        Color::rgb(0, 200, 0),
        4.0,
        wave(10.0, 80.0, 20, false),
      )],
    }),
  );
  let lined = PageBackground {
    color: Some(Color::rgb(200, 220, 240)),
    lines: Some(RuleLines {
      horizontal: Some(LineSet {
        spacing: 9.0,
        color: Color::rgb(120, 160, 220),
      }),
      ..Default::default()
    }),
  };
  let size = (360, 300);
  let v = view(size, 1.0, Point::ZERO);
  let rows = |by: Point| -> Vec<Stroke> {
    (0..5)
      .map(|i| {
        let y = 40.0 + 25.0 * i as f32 + by.y;
        stroke(InkTool::Highlighter, YELLOW, 12.0, wave(10.0 + by.x, y, 20, false))
      })
      .collect()
  };
  for (what, below, background) in [
    ("plain", None, None),
    ("lined", None, Some(&lined)),
    ("picture", Some(&picture), None),
    ("picture on a lined page", Some(&picture), Some(&lined)),
    ("see-through picture", Some(&see_through), None),
    ("see-through picture on a lined page", Some(&see_through), Some(&lined)),
    ("missing picture", Some(&missing), None),
    ("PDF page", Some(&pdf.blocks[0]), None),
  ] {
    // the ink that stays, under the pen ink: with some the page has a highlighter layer of its own
    for stays in [false, true] {
      let ink = highlight(0.0, 0.0, YELLOW);
      let empty = Block {
        content: BlockContent::Ink(InkContent { strokes: vec![] }),
        ..ink
      };
      let mut blocks: Vec<Block> = below.into_iter().cloned().collect();
      if stays {
        blocks.push(highlight(30.0, 60.0, PINK));
      }
      blocks.extend([empty.clone(), pen.clone()]);
      let mut p = page(blocks);
      p.background = background.cloned();
      let canvas = |strokes: &[Stroke]| {
        let mut canvas = plain_canvas(&gpu);
        canvas.set_page(d, q, &p, &nb, &store);
        canvas.add_strokes(d, q, empty.id, Point::ZERO, strokes);
        render_to_rgba(d, q, &mut canvas, &v);
        fulfill_pdf(&mut canvas, file.as_ref());
        canvas
      };
      let what = format!("{what}, stays: {stays}");
      let strokes = rows(Point::ZERO);
      let mut live = canvas(&strokes);
      render_to_rgba(d, q, &mut live, &v);
      let renders = live.page_renders();
      let lifted: Vec<_> = strokes.iter().map(|s| (empty.id, Point::ZERO, s.clone())).collect();
      live.lift(d, q, &lifted);
      let still = render_to_rgba(d, q, &mut canvas(&strokes), &v);
      assert_looks_like(
        &render_to_rgba(d, q, &mut live, &v),
        &still,
        &format!("{what}, picked up"),
      );
      assert_eq!(
        live.page_renders(),
        renders,
        "{what}: picking up draws the surroundings only"
      );
      let before = (live.page_renders(), live.page_patches(), live.patched_px());
      for by in [Point::new(3.0, 2.0), Point::new(-12.0, 18.0), Point::new(60.0, 50.0)] {
        live.set_lift_offset(q, by);
        let got = render_to_rgba(d, q, &mut live, &v);
        let want = render_to_rgba(d, q, &mut canvas(&rows(by)), &v);
        assert!(want != still);
        assert_looks_like(&got, &want, &format!("{what}, by {by:?}"));
      }
      assert_eq!(
        (live.page_renders(), live.page_patches(), live.patched_px()),
        before,
        "{what}: a drag draws no page"
      );
      live.unlift(d, q, true);
      assert!(render_to_rgba(d, q, &mut live, &v) == still, "{what}: put back");

      let mut points = wave(20.0, 50.0, 20, false);
      let all = points.split_off(points.len() - 1);
      live.set_wet(d, q, &[stroke(InkTool::Highlighter, YELLOW, 12.0, points.clone())]);
      render_to_rgba(d, q, &mut live, &v);
      let before = (live.page_renders(), live.patched_px());
      points.extend(all);
      live.set_wet(d, q, &[stroke(InkTool::Highlighter, YELLOW, 12.0, points)]);
      render_to_rgba(d, q, &mut live, &v);
      assert_eq!(live.page_renders(), before.0, "{what}: writing draws no page");
      let patched = live.patched_px() - before.1;
      let all = u64::from(size.0 * size.1);
      assert!(patched > 0 && patched < all / 20, "{what}: {patched} pixels of {all}");
    }
  }
}

/// Highlighter ink out of view is skipped, and what is in view looks the same without it: ink above and below pictures,
/// at the start, in the middle and at the end of a long page (M19-7).
#[test]
fn highlighter_ink_out_of_view_makes_no_difference() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let mut nb = Notebook::new("t");
  let mut store = MemoryAssetStore::new();
  let [scan, card, _] = pictures(&mut nb, &mut store);
  let size = (300, 240);
  let render = |rows: std::ops::Range<usize>, v: &View| {
    let mut blocks = Vec::new();
    for i in rows {
      let y = i as f32 * 60.0;
      let color = if i % 2 == 0 { YELLOW } else { PINK };
      let ink = |y| {
        let s = stroke(InkTool::Highlighter, color, 10.0, wave(10.0, y, 400, false));
        Block::new(Point::ZERO, BlockContent::Ink(InkContent { strokes: vec![s] }))
      };
      let picture = if i % 3 == 0 { card } else { scan };
      blocks.extend([
        ink(y + 20.0),
        image_block(30.0, y, picture, Size::new(90.0, 50.0)),
        ink(y + 40.0),
      ]);
    }
    let mut canvas = plain_canvas(&gpu);
    canvas.set_page(d, q, &page(blocks), &nb, &store);
    render_to_rgba(d, q, &mut canvas, v)
  };
  for first in [0, 9, 20] {
    let v = view(size, 1.0, Point::new(0.0, first as f32 * 60.0 + 10.0));
    let near = first.max(1) - 1..(first + 6).min(24);
    assert!(render(0..24, &v) == render(near, &v), "from row {first}");
  }
}

/// The placeholder of a picture that is missing or still on its way takes highlighter ink like the picture that
/// arrives later, which looks as if it had been there from the start.
#[test]
fn highlighter_on_a_picture_that_arrives_later() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let mut nb = Notebook::new("t");
  let mut store = MemoryAssetStore::new();
  let [scan, ..] = pictures(&mut nb, &mut store);
  let picture = image_block(20.0, 20.0, scan, Size::new(160.0, 90.0));
  let mut missing = image_block(20.0, 120.0, scan, Size::new(160.0, 40.0));
  if let BlockContent::Image(i) = &mut missing.content {
    i.asset = None;
  }
  let (above, below) = (highlight(10.0, 50.0, YELLOW), highlight(10.0, 90.0, PINK));
  let last = highlight(10.0, 140.0, YELLOW);
  let pen = Block::new(
    Point::ZERO,
    BlockContent::Ink(InkContent {
      strokes: vec![stroke(
        InkTool::Pen,
        Color::rgb(0, 200, 0),
        4.0,
        wave(10.0, 80.0, 20, false),
      )],
    }),
  );
  let p = page(vec![
    below.clone(),
    picture.clone(),
    missing.clone(),
    pen.clone(),
    above.clone(),
    last.clone(),
  ]);
  let size = (300, 230);
  let v = view(size, 1.0, Point::ZERO);
  let shot = |canvas: &mut Canvas| render_to_rgba(d, q, canvas, &v);
  let px = |img: &[u8], x: f32, y: f32| -> [u8; 3] {
    let (px, py) = ((x * v.px_per_pt()) as usize, (y * v.px_per_pt()) as usize);
    let i = (py * size.0 as usize + px) * 4;
    [img[i], img[i + 1], img[i + 2]]
  };
  let mut sync = plain_canvas(&gpu);
  sync.set_page(d, q, &p, &nb, &store);
  let want = shot(&mut sync);

  let mut canvas = async_canvas(&gpu);
  canvas.set_page(d, q, &p, &nb, &store);
  let waiting = shot(&mut canvas);
  // (100, 58) and (100, 148) are in the strokes above, (100, 98) in the one below; the box is 236 grey
  let (ink, low) = (px(&waiting, 100.0, 58.0), px(&waiting, 100.0, 98.0));
  assert!(ink[2] < 160 && ink[0] > 225, "ink on the box: {ink:?}");
  assert_eq!(low, [236; 3], "the box hides the ink below it");
  let on_missing = px(&want, 100.0, 148.0);
  assert!(on_missing[2] < 160, "ink on a missing picture: {on_missing:?}");
  // the pen ink is above both and keeps its colour
  let green = |img: &[u8]| img.as_chunks::<4>().0.iter().filter(|p| p[..3] == [0, 200, 0]).count();
  assert!(green(&waiting) > 500 && green(&waiting) == green(&want));

  for _ in 0..4 {
    fulfill_images(&mut canvas, &store);
    shot(&mut canvas);
  }
  assert!(shot(&mut canvas) == want, "arrived");
}

/// Highlighter ink on a picture looks the same while it is written, once stored, while it is dragged and zoomed out.
#[test]
fn highlighter_over_a_picture_does_not_jump() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let mut nb = Notebook::new("t");
  let mut store = MemoryAssetStore::new();
  let [scan, ..] = pictures(&mut nb, &mut store);
  let picture = image_block(20.0, 20.0, scan, Size::new(160.0, 90.0));
  let s = stroke(InkTool::Highlighter, YELLOW, 14.0, wave(10.0, 60.0, 20, false));
  let ink = |strokes: Vec<Stroke>| {
    let mut b = highlight(0.0, 0.0, YELLOW);
    b.content = BlockContent::Ink(InkContent { strokes });
    b
  };
  let empty = ink(vec![]);
  let with = |strokes: Vec<Stroke>| {
    let mut b = ink(strokes);
    b.id = empty.id;
    page(vec![picture.clone(), b])
  };
  let size = (280, 180);
  for zoom in [1.0, 0.3] {
    let v = view(size, zoom, Point::ZERO);
    let canvas = |p: &Page| {
      let mut canvas = plain_canvas(&gpu);
      canvas.set_page(d, q, p, &nb, &store);
      canvas
    };
    let plain = render_to_rgba(d, q, &mut canvas(&with(vec![])), &v);
    let stored = render_to_rgba(d, q, &mut canvas(&with(vec![s.clone()])), &v);
    assert!(stored != plain);
    let mut live = canvas(&with(vec![]));
    live.set_wet(d, q, std::slice::from_ref(&s));
    assert!(render_to_rgba(d, q, &mut live, &v) == stored, "{zoom}: wet");
    live.set_wet(d, q, &[]);
    live.add_strokes(d, q, empty.id, Point::ZERO, std::slice::from_ref(&s));
    assert!(render_to_rgba(d, q, &mut live, &v) == stored, "{zoom}: added");

    let mut dragged = canvas(&with(vec![s.clone()]));
    dragged.lift(d, q, &[(empty.id, Point::ZERO, s.clone())]);
    assert!(render_to_rgba(d, q, &mut dragged, &v) == stored, "{zoom}: picked up");
    let by = Point::new(12.0, 20.0);
    dragged.set_lift_offset(q, by);
    let after = render_to_rgba(d, q, &mut canvas(&with(vec![moved(&s, by)])), &v);
    assert!(render_to_rgba(d, q, &mut dragged, &v) == after, "{zoom}: on its way");
    dragged.unlift(d, q, true);
    dragged.set_lift_offset(q, Point::ZERO);
    assert!(render_to_rgba(d, q, &mut dragged, &v) == stored, "{zoom}: put back");
  }
}

/// Dropped highlighter ink blends over the paper that shows through a picture and tints the picture's own light. A drag
/// has to look the same, whatever is stacked there.
#[test]
fn dragged_highlighter_ink_blends_with_the_paper_behind_a_see_through_picture() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut nb, mut store, pdf, bytes) = pdf_notebook();
  let file = oxnote_pdf::open(bytes).unwrap();
  let [scan, card, disc] = pictures(&mut nb, &mut store);
  let glass = image::RgbaImage::from_fn(40, 40, |x, y| image::Rgba([255, 255, 255, (x * 4 + y * 2) as u8]));
  let glass = put_png(&mut nb, &mut store, &glass);
  let at = |asset, x: f32, y: f32| image_block(x, y, asset, Size::new(150.0, 100.0));
  let pen = stroke(InkTool::Pen, Color::rgb(0, 90, 0), 4.0, wave(10.0, 80.0, 20, false));
  let lines = RuleLines {
    horizontal: Some(LineSet {
      spacing: 9.0,
      color: Color::rgb(120, 160, 220),
    }),
    ..Default::default()
  };
  let paper = |r, g, b, lines: Option<&RuleLines>| PageBackground {
    color: Some(Color::rgb(r, g, b)),
    lines: lines.cloned(),
  };
  let light = paper(200, 220, 240, None);
  let lined = paper(255, 255, 255, Some(&lines));
  let dark = paper(40, 60, 80, Some(&lines));
  let size = (360, 300);
  let v = view(size, 1.0, Point::ZERO);
  let rows = |by: Point| -> Vec<Stroke> {
    (0..5)
      .map(|i| {
        let y = 30.0 + 22.0 * i as f32 + by.y;
        stroke(InkTool::Highlighter, YELLOW, 14.0, wave(10.0 + by.x, y, 20, false))
      })
      .collect()
  };
  let mut canvases = [
    [plain_canvas(&gpu), plain_canvas(&gpu)],
    [srgb_canvas(&gpu), srgb_canvas(&gpu)],
  ];
  for (what, below) in [
    ("a card", vec![at(card, 20.0, 20.0)]),
    ("a disc", vec![at(disc, 20.0, 20.0)]),
    ("glass", vec![at(glass, 20.0, 20.0)]),
    ("glass on a scan", vec![at(scan, 20.0, 20.0), at(glass, 60.0, 40.0)]),
    ("a scan on glass", vec![at(glass, 20.0, 20.0), at(scan, 60.0, 40.0)]),
    (
      "three side by side",
      vec![at(card, 10.0, 10.0), at(glass, 100.0, 40.0), at(disc, 30.0, 90.0)],
    ),
    (
      "a card over all of it",
      vec![image_block(-20.0, -20.0, card, Size::new(420.0, 380.0))],
    ),
    ("glass on a card", vec![at(card, 20.0, 20.0), at(glass, 60.0, 40.0)]),
    (
      "a card on a PDF page",
      vec![pdf.blocks[0].clone(), at(card, 60.0, 40.0)],
    ),
  ] {
    for (on, background) in [("light", &light), ("lined", &lined), ("dark", &dark)] {
      for srgb in [false, true] {
        let ink = Block::new(
          Point::ZERO,
          BlockContent::Ink(InkContent {
            strokes: vec![pen.clone()],
          }),
        );
        let mut p = page(below.iter().cloned().chain([ink.clone()]).collect());
        p.background = Some(background.clone());
        let show = |canvas: &mut Canvas, strokes: &[Stroke]| {
          canvas.clear_page();
          canvas.set_page(d, q, &p, &nb, &store);
          canvas.add_strokes(d, q, ink.id, Point::ZERO, strokes);
          render_to_rgba(d, q, canvas, &v);
          fulfill_pdf(canvas, file.as_ref());
          render_to_rgba(d, q, canvas, &v)
        };
        let [live, dropped] = &mut canvases[usize::from(srgb)];
        let strokes = rows(Point::ZERO);
        show(live, &strokes);
        let lifted: Vec<_> = strokes.into_iter().map(|s| (ink.id, Point::ZERO, s)).collect();
        live.lift(d, q, &lifted);
        for by in [Point::ZERO, Point::new(30.0, 11.0)] {
          live.set_lift_offset(q, by);
          let got = render_to_rgba(d, q, live, &v);
          let want = show(dropped, &rows(by));
          // dark channels blended twice in 8 bits of sRGB
          let rounding = if srgb { 4 } else { 1 };
          let what = format!("{what} on {on} paper, srgb: {srgb}, by {by:?}");
          assert_close(&got, &want, rounding, &what);
        }
      }
    }
  }
}

/// Lines closer than 2 px are drawn faded, which a target that blends in linear light does there as well.
#[test]
fn dragged_highlighter_ink_takes_the_faded_lines_below_it() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (nb, store) = (Notebook::new("t"), MemoryAssetStore::new());
  let empty = Block::new(Point::ZERO, BlockContent::Ink(InkContent { strokes: vec![] }));
  let mut p = page(vec![empty.clone()]);
  p.background = Some(PageBackground {
    color: Some(Color::rgb(250, 240, 200)),
    lines: Some(RuleLines {
      horizontal: Some(LineSet {
        spacing: 9.0,
        color: Color::rgb(20, 40, 120),
      }),
      ..Default::default()
    }),
  });
  let size = (300, 300);
  let v = view(size, 0.13, Point::ZERO);
  let ink = |y: f32| {
    let points = line(Point::new(200.0, y), Point::new(1500.0, y), 20, 0.0);
    stroke(InkTool::Highlighter, YELLOW, 200.0, points)
  };
  let mut quads = 0;
  for srgb in [false, true] {
    let canvas = |s: &Stroke| {
      let mut canvas = if srgb { srgb_canvas(&gpu) } else { plain_canvas(&gpu) };
      canvas.set_page(d, q, &p, &nb, &store);
      canvas.add_strokes(d, q, empty.id, Point::ZERO, std::slice::from_ref(s));
      canvas
    };
    let s = ink(400.0);
    let mut live = canvas(&s);
    render_to_rgba(d, q, &mut live, &v);
    live.lift(d, q, &[(empty.id, Point::ZERO, s)]);
    live.set_lift_offset(q, Point::new(0.0, 500.0));
    let got = render_to_rgba(d, q, &mut live, &v);
    let want = render_to_rgba(d, q, &mut canvas(&ink(900.0)), &v);
    assert_looks_like(&got, &want, &format!("srgb: {srgb}"));
    quads = live.lift_quads();
  }
  // 61 px of 300 are inked, with a line every 1.6 px
  assert!((10..50).contains(&quads), "{quads} quads");
}

/// The canvas may still show an older version of what the host picks up, e.g. while a page changed by a sync is
/// prepared.
#[test]
fn picking_up_a_stroke_clears_the_older_version_on_the_page() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (nb, store) = (Notebook::new("t"), MemoryAssetStore::new());
  let v = view((300, 240), 1.0, Point::ZERO);
  for tool in [InkTool::Pen, InkTool::Highlighter] {
    let old = stroke(tool, Color::rgb(200, 60, 40), 8.0, wave(10.0, 40.0, 40, false));
    let mut new = stroke(tool, Color::rgb(200, 60, 40), 8.0, wave(150.0, 130.0, 6, false));
    new.id = old.id;
    for added in [false, true] {
      let strokes = if added { vec![] } else { vec![old.clone()] };
      let block = Block::new(Point::ZERO, BlockContent::Ink(InkContent { strokes }));
      let p = page(vec![block.clone()]);
      let canvas = || {
        let mut canvas = plain_canvas(&gpu);
        canvas.set_page(d, q, &p, &nb, &store);
        if added {
          canvas.add_strokes(d, q, block.id, Point::ZERO, std::slice::from_ref(&old));
        }
        canvas
      };
      let lifted = [(block.id, Point::ZERO, new.clone())];
      let mut live = canvas();
      render_to_rgba(d, q, &mut live, &v);
      let renders = live.page_renders();
      live.lift(d, q, &lifted);
      let mut fresh = canvas();
      fresh.lift(d, q, &lifted);
      assert!(
        render_to_rgba(d, q, &mut live, &v) == render_to_rgba(d, q, &mut fresh, &v),
        "{tool:?}, added: {added}: a ghost stays"
      );
      assert_eq!(live.page_renders(), renders, "{tool:?}, added: {added}");
    }
  }
}

#[test]
fn a_picture_hides_the_fringe_of_highlighter_ink_beside_it() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut nb, mut store) = (Notebook::new("t"), MemoryAssetStore::new());
  let white = put_png(
    &mut nb,
    &mut store,
    &image::RgbaImage::from_pixel(8, 8, image::Rgba([255; 4])),
  );
  let size = (120, 120);
  let v = view(size, 1.0, Point::ZERO);
  // from 39.45 px: the picture covers pixel 39, whose centre is within the soft edge of ink that ends just before
  let left = 39.45 * 0.75;
  let picture = image_block(left, 0.0, white, Size::new(60.0, 90.0));
  for gap in [0.05, 0.1, 0.2] {
    let x = left - 6.0 - gap;
    let points = vec![InkPoint::new(x, 20.0), InkPoint::new(x, 70.0)];
    let s = stroke(InkTool::Highlighter, YELLOW, 12.0, points);
    let ink = Block::new(Point::ZERO, BlockContent::Ink(InkContent { strokes: vec![s] }));
    let mut canvas = plain_canvas(&gpu);
    canvas.set_page(d, q, &page(vec![ink, picture.clone()]), &nb, &store);
    let got = render_to_rgba(d, q, &mut canvas, &v);
    let row = &got[60 * size.0 as usize * 4..][..size.0 as usize * 4];
    let px = row.as_chunks::<4>().0;
    assert!(px[30] != [255; 4], "ink beside the picture");
    assert!(px[39..].iter().all(|p| *p == [255; 4]), "gap {gap}: {:?}", &px[38..42]);
  }
}

/// With images loaded on demand every image has a placeholder box, which only matters while it shows.
#[test]
fn picking_up_ink_beside_a_loaded_picture_draws_no_page() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut nb, mut store) = (Notebook::new("t"), MemoryAssetStore::new());
  let [scan, ..] = pictures(&mut nb, &mut store);
  let picture = image_block(20.0, 20.0, scan, Size::new(120.0, 90.0));
  let v = view((300, 240), 1.0, Point::ZERO);
  let pen = stroke(InkTool::Pen, Color::rgb(20, 40, 160), 3.0, wave(10.0, 30.0, 30, true));
  let marker = stroke(InkTool::Highlighter, YELLOW, 12.0, wave(10.0, 60.0, 20, false));
  // a box takes highlighter ink only once there is some: then the page draws again
  for (what, s, loaded, redraws) in [
    ("pen on a picture", &pen, true, 0),
    ("highlighter on a picture", &marker, true, 0),
    ("pen on a placeholder", &pen, false, 0),
  ] {
    let ink = Block::new(Point::ZERO, BlockContent::Ink(InkContent { strokes: vec![] }));
    let mut canvas = async_canvas(&gpu);
    canvas.set_page(d, q, &page(vec![picture.clone(), ink.clone()]), &nb, &store);
    canvas.add_strokes(d, q, ink.id, Point::ZERO, std::slice::from_ref(s));
    render_to_rgba(d, q, &mut canvas, &v);
    if loaded {
      while !fulfill_images(&mut canvas, &store).is_empty() {
        render_to_rgba(d, q, &mut canvas, &v);
      }
    }
    let before = render_to_rgba(d, q, &mut canvas, &v);
    let renders = canvas.page_renders();
    canvas.lift(d, q, &[(ink.id, Point::ZERO, s.clone())]);
    let up = render_to_rgba(d, q, &mut canvas, &v);
    assert_looks_like(&up, &before, what);
    canvas.set_lift_offset(q, Point::new(20.0, 10.0));
    render_to_rgba(d, q, &mut canvas, &v);
    canvas.unlift(d, q, false);
    render_to_rgba(d, q, &mut canvas, &v);
    assert_eq!(canvas.page_renders() - renders, redraws, "{what}");
  }
}

/// The page may be drawn for a larger window than is shown: what changes outside of it has to follow.
#[test]
fn a_change_outside_of_a_smaller_window_is_drawn_when_it_grows() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (nb, store) = (Notebook::new("t"), MemoryAssetStore::new());
  let size = (480, 360);
  let v = view(size, 1.0, Point::ZERO);
  let s = stroke(InkTool::Pen, Color::rgb(20, 40, 160), 6.0, wave(200.0, 30.0, 20, true));
  let ink = Block::new(
    Point::ZERO,
    BlockContent::Ink(InkContent {
      strokes: vec![s.clone()],
    }),
  );
  let p = page(vec![ink.clone()]);
  let step = |canvas: &mut Canvas| oxnote_canvas::render_step_to_rgba(d, q, canvas, &v);
  let lifted = [(ink.id, Point::ZERO, s)];
  let mut live = plain_canvas(&gpu);
  live.set_page(d, q, &p, &nb, &store);
  step(&mut live);
  live.set_shown(Some((240, 240)));
  live.lift(d, q, &lifted);
  step(&mut live);
  live.set_shown(Some(size));
  let mut fresh = plain_canvas(&gpu);
  fresh.set_page(d, q, &p, &nb, &store);
  fresh.lift(d, q, &lifted);
  assert!(step(&mut live) == step(&mut fresh), "the stroke's old place");
}

#[test]
fn the_second_highlighter_layer_goes_when_the_page_needs_none() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (nb, store) = (Notebook::new("t"), MemoryAssetStore::new());
  let ink = Block::new(Point::ZERO, BlockContent::Ink(InkContent { strokes: vec![] }));
  let v = view((300, 240), 1.0, Point::ZERO);
  let s = stroke(InkTool::Highlighter, YELLOW, 12.0, wave(10.0, 60.0, 20, false));
  let mut canvas = plain_canvas(&gpu);
  canvas.set_page(d, q, &page(vec![ink.clone()]), &nb, &store);
  canvas.add_strokes(d, q, ink.id, Point::ZERO, std::slice::from_ref(&s));
  canvas.set_wet(
    d,
    q,
    &[stroke(InkTool::Highlighter, PINK, 12.0, wave(10.0, 120.0, 20, false))],
  );
  render_to_rgba(d, q, &mut canvas, &v);
  canvas.lift(d, q, &[(ink.id, Point::ZERO, s)]);
  render_to_rgba(d, q, &mut canvas, &v);
  assert_eq!(canvas.highlighter_layers(), 2);
  canvas.set_wet(d, q, &[]);
  render_to_rgba(d, q, &mut canvas, &v);
  assert_eq!(canvas.highlighter_layers(), 1);
}

/// Closing the notebook and resting free the staging pool, and nothing used before comes back to it later: neither from
/// the GPU nor from a worker that still finishes a tile.
#[test]
fn a_freed_staging_pool_stays_empty() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let rgba = vec![255u8; 512 * 512 * 4];
  let mut canvas = async_canvas(&gpu);

  // 1. Staged new texture submits copy + schedules map_async; clear_notebook before poll must keep spare empty.
  let stale = canvas.tile_stager(d, q);
  let _tile = stale.stage((512, 512), &rgba).unwrap();
  canvas.clear_notebook();
  let _ = d.poll(wgpu::PollType::wait_indefinitely());
  assert_eq!(
    canvas.spare_bytes(),
    (0, 0),
    "pending map_async from before clear_notebook must not repopulate spare"
  );

  // 2. An in-flight worker from the closed notebook finishing after clear_notebook must not repopulate spare.
  let _after = stale.stage((512, 512), &rgba);
  let _ = d.poll(wgpu::PollType::wait_indefinitely());
  assert_eq!(
    canvas.spare_bytes(),
    (0, 0),
    "stale stager from closed notebook must not repopulate spare"
  );

  // 3. Canvas::rest() must drop spare even when scene and plan are None (e.g. after clear_page).
  let fresh = canvas.tile_stager(d, q);
  let _t = fresh.stage((512, 512), &rgba).unwrap();
  let _ = d.poll(wgpu::PollType::wait_indefinitely());
  assert!(canvas.spare_bytes().1 > 0, "fresh stager populates staging buffer pool");
  canvas.clear_page();
  canvas.rest();
  let _ = d.poll(wgpu::PollType::wait_indefinitely());
  assert_eq!(
    canvas.spare_bytes(),
    (0, 0),
    "rest must drop spare even with no active page or plan"
  );

  // 4. A buffer the GPU still used while the view came to rest is not kept either.
  let _t = fresh.stage((512, 512), &rgba).unwrap();
  canvas.rest();
  let _ = d.poll(wgpu::PollType::wait_indefinitely());
  assert_eq!(canvas.spare_bytes(), (0, 0), "in use while resting");

  // 5. The same notebook's stager keeps working normally after rest().
  let _t2 = fresh.stage((512, 512), &rgba).unwrap();
  let _ = d.poll(wgpu::PollType::wait_indefinitely());
  assert!(canvas.spare_bytes().1 > 0, "stager still reuses buffers after rest");
}

/// An image that does not fit into a frame's upload budget beside its PDF tiles goes up in the next frame, alone.
#[test]
fn a_frame_uploads_pdf_tiles_or_a_large_image() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut nb, mut store, pdf, bytes) = pdf_notebook();
  let file = oxnote_pdf::open(bytes).expect("test pdf");
  let mut blocks = big_pdf_page(&pdf).blocks;
  blocks.extend(prefetch_page(&mut nb, &mut store).blocks);
  let p = page(blocks);
  let mut canvas = async_canvas(&gpu);
  canvas.set_page(d, q, &p, &nb, &store);
  let v0 = view((200, 200), 1.0, Point::ZERO);
  oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v0);
  // Upload the 1x page first so the view is covered (non-bare), then zoom in so sharp tiles upload in strips.
  assert!(fulfill_pdf(&mut canvas, file.as_ref()) > 0);
  upload_waiting(&gpu, &mut canvas, &v0);
  let v1 = view((200, 200), 4.0, Point::ZERO);
  oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v1);
  // 40 KiB upload budget -> moving frame budget is 20 KiB, PDF strip is 5 KiB, leaving ~15 KiB < 21_844 B image.
  canvas.set_upload_budget(40 * 1024);
  let images = canvas.take_image_requests();
  assert!(!images.is_empty());
  let img_req = images[0];
  let decoded =
    oxnote_canvas::decode_image(store.get(&img_req.key.hash).unwrap(), img_req.key.max_side, false).unwrap();
  assert!(decoded.bytes() > 20 * 1024, "decoded image {} B", decoded.bytes());
  canvas.set_image(img_req.key, decoded);
  assert!(fulfill_pdf(&mut canvas, file.as_ref()) > 0);
  // Moving frame: uploads a ~5 KiB PDF strip; the 21_844 B image must NOT upload in the same frame.
  let v2 = view((200, 200), 4.0, Point::new(0.0, 10.0));
  oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v2);
  let stats = canvas.frame_stats();
  assert!(
    stats.pdf_upload_bytes > 0 && stats.pdf_upload_bytes < 20 * 1024,
    "{stats:?}"
  );
  assert_eq!(
    stats.image_upload_bytes, 0,
    "image overshot remaining budget after {} B PDF upload: {stats:?}",
    stats.pdf_upload_bytes
  );
  let tiles_left = canvas.pdf_uploads_waiting();
  oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v2);
  let stats = canvas.frame_stats();
  assert!(stats.image_upload_bytes > 0 && stats.pdf_upload_bytes == 0, "{stats:?}");
  oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v2);
  assert!(
    tiles_left > 0 && canvas.frame_stats().pdf_upload_bytes > 0,
    "the tiles go on"
  );
}

/// While zooming, an image near the view is loaded if there is nothing of it to show, and not at every size passed.
#[test]
fn zooming_loads_a_near_image_once() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut nb, mut store) = (Notebook::new("t"), MemoryAssetStore::new());
  let picture = image::RgbaImage::from_fn(640, 640, |x, y| image::Rgba([(x / 3) as u8, (y / 3) as u8, 0, 255]));
  let asset = put_png(&mut nb, &mut store, &picture);
  let p = page(vec![image_block(10.0, 380.0, asset, Size::new(360.0, 360.0))]);
  let mut canvas = async_canvas(&gpu);
  canvas.set_page(d, q, &p, &nb, &store);
  let mut v = view((500, 500), 1.0, Point::ZERO);
  oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
  let near = |canvas: &mut Canvas| -> Vec<_> {
    let requests = canvas.take_image_requests();
    requests.into_iter().filter(|r| r.priority == 3).collect()
  };
  assert!(!near(&mut canvas).is_empty());
  v.zoom_at(1.05, Point::ZERO);
  oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
  let asked = near(&mut canvas);
  assert!(!asked.is_empty(), "nothing of it could be shown");
  for r in &asked {
    let image = oxnote_canvas::decode_image(store.get(&r.key.hash).unwrap(), r.key.max_side, false).unwrap();
    canvas.set_image(r.key, image);
  }
  render_to_rgba(d, q, &mut canvas, &v);
  v.zoom_at(1.35, Point::ZERO);
  oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
  assert_eq!(near(&mut canvas), [], "another size of it can wait");
  assert_eq!(frames_until_still(&gpu, &mut canvas, &v), 1, "the zoom ended");
  let asked = near(&mut canvas);
  assert_eq!(asked.len(), 1, "its size now");
  for r in &asked {
    let image = oxnote_canvas::decode_image(store.get(&r.key.hash).unwrap(), r.key.max_side, false).unwrap();
    canvas.set_image(r.key, image);
  }
  assert_eq!(frames_until_still(&gpu, &mut canvas, &v), 1, "uploaded");
  assert_eq!(near(&mut canvas), []);
  v.zoom_at(0.9, Point::ZERO);
  oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
  assert!(!canvas.is_loading(), "nothing was held back");
}

/// Draws frames as a host does without input, while the canvas asks for them; how many.
fn frames_until_still(gpu: &Gpu, canvas: &mut Canvas, v: &View) -> usize {
  let mut frames = 0;
  while canvas.is_loading() {
    oxnote_canvas::render_step_to_rgba(&gpu.device, &gpu.queue, canvas, v);
    frames += 1;
    assert!(frames < 50, "keeps drawing");
  }
  frames
}

/// Sharp PDF tiles near the view wait while zooming; they are asked for once the zoom has ended, without further input.
#[test]
fn near_pdf_tiles_follow_when_a_zoom_ends() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (nb, store, pdf, bytes) = pdf_notebook();
  let file = oxnote_pdf::open(bytes).expect("test pdf");
  let mut canvas = async_canvas(&gpu);
  canvas.set_page(d, q, &big_pdf_page(&pdf), &nb, &store);
  let mut v = view((400, 200), 5.5, Point::new(0.0, 98.0));
  oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
  while fulfill_pdf(&mut canvas, file.as_ref()) > 0 {
    frames_until_still(&gpu, &mut canvas, &v);
  }
  // the same tiles fill the view, others come near
  v.zoom_at(0.8, Point::ZERO);
  oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
  assert_eq!(canvas.pdf_tiles_pending(), 0, "none ahead of a zoom");
  assert_eq!(frames_until_still(&gpu, &mut canvas, &v), 1);
  assert!(fulfill_pdf(&mut canvas, file.as_ref()) > 0, "the zoom ended");
  frames_until_still(&gpu, &mut canvas, &v);
  assert_eq!(canvas.pdf_tiles_pending(), 0);
  v.zoom_at(1.05, Point::ZERO);
  oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
  assert!(!canvas.is_loading(), "nothing was held back");
  // what a closed page held back is of no interest
  v.zoom_at(1.02, Point::ZERO);
  v.origin.y = 225.0;
  oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
  assert!(canvas.is_loading());
  canvas.clear_page();
  assert!(!canvas.is_loading());
}

/// The smaller decode of a near image is kept until the one for the new zoom is there.
#[test]
fn a_near_image_stays_until_its_new_size_is_there() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut nb, mut store) = (Notebook::new("t"), MemoryAssetStore::new());
  let mut picture = |side: u32, y: f32, size: f32| {
    let img = image::RgbaImage::from_pixel(side, side, image::Rgba([90, 0, 0, 255]));
    image_block(10.0, y, put_png(&mut nb, &mut store, &img), Size::new(size, size))
  };
  let p = page(vec![picture(640, 380.0, 360.0), picture(1024, 6000.0, 760.0)]);
  let near = view((500, 300), 1.0, Point::ZERO);
  let v = view((500, 300), 1.5, Point::new(0.0, 200.0));
  // with the zoom of the frame before it, and with another
  for (zoom, more) in [(1.5, 0), (1.0, 1)] {
    let far = view((500, 300), zoom, Point::new(0.0, 6000.0));
    let mut canvas = async_canvas(&gpu);
    canvas.set_page(d, q, &p, &nb, &store);
    let mut bytes = Vec::new();
    for at in [&near, &far] {
      oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, at);
      assert_eq!(fulfill_images(&mut canvas, &store).len(), 1);
      frames_until_still(&gpu, &mut canvas, at);
      bytes.push(canvas.image_cache_bytes());
    }
    // no room for both, but for a larger decode of the near one
    canvas.set_image_budget(bytes[1] - 1);
    oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &v);
    assert_eq!(frames_until_still(&gpu, &mut canvas, &v), more);
    assert_eq!(canvas.image_cache_bytes(), bytes[0], "the far one is dropped");
    assert_eq!(canvas.images_requested(), 1);
    let shown = View {
      origin: Point::new(0.0, 380.0),
      ..v
    };
    oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &shown);
    let asked = canvas.take_image_requests();
    let urgency = (asked.len(), asked[0].priority);
    assert_eq!(urgency, (1, 1), "something of it shows: {asked:?}");
  }
}

/// The images of a frame stay within its upload budget: a large one waits for the next frame if a small one went before
/// it. Only one in view keeps the PDF tiles of that frame back, and none of a closed page.
#[test]
fn a_large_image_waits_behind_a_small_one() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut nb, mut store, pdf, bytes) = pdf_notebook();
  let file = oxnote_pdf::open(bytes).expect("test pdf");
  let mut blocks = big_pdf_page(&pdf).blocks;
  let mut put = |px: u32, y: f32| {
    let img = image::RgbaImage::from_pixel(px, px, image::Rgba([px as u8, 0, 0, 255]));
    let block = image_block(10.0, y, put_png(&mut nb, &mut store, &img), Size::new(48.0, 48.0));
    blocks.push(block);
  };
  put(16, 10.0);
  put(64, 30.0);
  let p = page(blocks);
  let v = view((200, 100), 4.0, Point::ZERO);
  let (small, large) = (1364, 21_844);
  let deliver_tiles = |canvas: &mut Canvas, tiles: &[oxnote_canvas::PdfTileRequest]| {
    for r in tiles {
      let (w, h) = r.size_px;
      canvas.set_pdf_tile(r.key, r.size_px, vec![200; (w * h * 4) as usize]);
    }
  };
  let deliver_images = |canvas: &mut Canvas, budget: u64| {
    canvas.set_upload_budget(u64::MAX);
    canvas.set_page(d, q, &p, &nb, &store);
    oxnote_canvas::render_step_to_rgba(d, q, canvas, &v);
    canvas.set_upload_budget(budget);
  };
  let mut canvas = async_canvas(&gpu);
  deliver_images(&mut canvas, 20_000);
  assert_eq!(fulfill_images(&mut canvas, &store).len(), 2);
  let frame_of = |canvas: &mut Canvas, v: &View| {
    canvas.begin_frame(Point::ZERO);
    oxnote_canvas::render_step_to_rgba(d, q, canvas, v);
    let stats = canvas.frame_stats();
    (stats.pdf_upload_bytes > 0, stats.image_upload_bytes)
  };
  let frame = |canvas: &mut Canvas| frame_of(canvas, &v);
  assert_eq!(frame(&mut canvas), (false, small), "not both");
  assert!(canvas.is_loading());
  assert_eq!(frame(&mut canvas), (false, large), "alone it may exceed the budget");

  // both in view: tiles that arrive after a frame of images take the next turn
  let both = view((200, 200), 4.0, Point::ZERO);
  let mut canvas = async_canvas(&gpu);
  canvas.set_page(d, q, &p, &nb, &store);
  oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &both);
  canvas.set_upload_budget(20_000);
  assert_eq!(fulfill_images(&mut canvas, &store).len(), 2);
  let tiles = canvas.take_pdf_requests();
  assert_eq!(frame_of(&mut canvas, &both), (false, small));
  deliver_tiles(&mut canvas, &tiles);
  assert_eq!(frame_of(&mut canvas, &both), (true, 0));
  assert_eq!(frame_of(&mut canvas, &both), (false, large));

  // beside PDF tiles the small image in view fits (or not: `budget`); the large one is only near and keeps no tile back
  for (budget, close, next) in [(20_000, false, true), (1_500, false, false), (1_500, true, true)] {
    let mut canvas = async_canvas(&gpu);
    canvas.set_page(d, q, &p, &nb, &store);
    let whole = view((200, 200), 1.0, Point::ZERO);
    oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &whole);
    assert!(fulfill_pdf(&mut canvas, file.as_ref()) > 0);
    upload_waiting(&gpu, &mut canvas, &whole);
    deliver_images(&mut canvas, budget);
    let tiles = canvas.take_pdf_requests();
    assert!(!tiles.is_empty());
    deliver_tiles(&mut canvas, &tiles);
    assert_eq!(fulfill_images(&mut canvas, &store).len(), 2);
    let fits = if budget == 20_000 { small } else { 0 };
    assert_eq!(frame(&mut canvas), (true, fits));
    if close {
      canvas.clear_page();
      canvas.set_page(d, q, &p, &nb, &store);
      deliver_tiles(&mut canvas, &tiles);
    }
    assert_eq!(
      frame(&mut canvas).0,
      next,
      "tiles go on, budget {budget}, closed {close}"
    );
  }
}

/// Every keystroke prepares the page again: ink that is on the GPU already stays there, and draws as if it was sent anew
/// after whatever happened to the page in between.
#[test]
fn a_page_prepared_again_sends_no_ink_it_has() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut nb, mut store) = (Notebook::new("t"), MemoryAssetStore::new());
  let (mut p, first, _) = tiled_page(&mut nb, &mut store);
  let erased = ink_strokes(&p)[1].id;
  let mut view = View::new((900, 700), 1.0);
  view.origin = Point::new(700.0, 700.0);
  for threshold in [usize::MAX, 1] {
    let mut canvas = tiled_canvas(&gpu, threshold);
    canvas.set_detail_level(Some(0));
    let typed = |canvas: &mut Canvas, p: &mut Page, text: &str| {
      let at = p.blocks.len();
      let paragraph = TextItem::Paragraph(para(vec![TextRun::plain(text)]));
      p.blocks.push(text_block(1000.0, 800.0, 300.0, vec![paragraph]));
      let before = canvas.geometry_bytes();
      canvas.set_page(d, q, p, &nb, &store);
      let shown = render_to_rgba(d, q, canvas, &view);
      let tiles = canvas.shape_stats().tile_upload_bytes;
      upload_ink(&gpu, canvas, &view);
      let sent = canvas.geometry_bytes() - before;
      let mut fresh = tiled_canvas(&gpu, threshold);
      fresh.set_detail_level(Some(0));
      fresh.set_page(d, q, p, &nb, &store);
      assert!(shown == render_to_rgba(d, q, &mut fresh, &view), "{threshold}: {text}");
      p.blocks.truncate(at);
      sent + tiles
    };
    let all = typed(&mut canvas, &mut p, "o");
    assert!(all > 100_000, "{threshold}: {all} bytes at first");
    assert_eq!(typed(&mut canvas, &mut p, "ox"), 0, "{threshold}: only text changed");

    // an erased stroke is gone from the buffers, and back after an undo
    canvas.remove_strokes(d, q, &[(first.id, erased)]);
    typed(&mut canvas, &mut p, "erased and undone");
    assert_eq!(
      typed(&mut canvas, &mut p, "oxn"),
      0,
      "{threshold}: the ink is whole again"
    );

    // ink that changed is sent, and so is what comes after it in the same buffer
    let mut other = p.clone();
    let BlockContent::Ink(ink) = &mut other.blocks[0].content else {
      panic!("ink first")
    };
    ink.strokes[1].color = Color::rgb(0, 200, 0);
    assert!(typed(&mut canvas, &mut other, "recoloured") > 0);

    // picked up and put back while the page is prepared
    let lifted = (first.id, Point::ZERO, ink_strokes(&other)[1].clone());
    canvas.lift(d, q, &[lifted]);
    canvas.set_page(d, q, &other, &nb, &store);
    canvas.unlift(d, q, true);
    typed(&mut canvas, &mut other, "put back");
  }
}

/// Of the full-detail ink in view only the tile with a new stroke is sent again.
#[test]
fn a_new_stroke_leaves_the_other_ink_tiles_on_the_gpu() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut nb, mut store) = (Notebook::new("t"), MemoryAssetStore::new());
  let (mut p, ..) = tiled_page(&mut nb, &mut store);
  let mut view = View::new((1600, 1200), 1.0);
  view.origin = Point::new(400.0, 400.0);
  let mut canvas = tiled_canvas(&gpu, 1);
  canvas.set_detail_level(Some(0));
  canvas.set_page(d, q, &p, &nb, &store);
  render_to_rgba(d, q, &mut canvas, &view);
  let all = canvas.ink_tile_gpu_bytes();
  let last = p.blocks.last_mut().expect("ink");
  let BlockContent::Ink(ink) = &mut last.content else {
    panic!("ink last")
  };
  let (a, b) = (Point::new(500.0, 500.0), Point::new(600.0, 520.0));
  ink
    .strokes
    .push(stroke(InkTool::Pen, Color::BLACK, 2.0, line(a, b, 40, 3.0)));
  canvas.set_page(d, q, &p, &nb, &store);
  let shown = render_to_rgba(d, q, &mut canvas, &view);
  let sent = canvas.shape_stats().tile_upload_bytes;
  assert!(sent > 0 && sent < all / 4, "{sent} of {all} bytes sent again");
  let mut fresh = tiled_canvas(&gpu, 1);
  fresh.set_detail_level(Some(0));
  fresh.set_page(d, q, &p, &nb, &store);
  assert!(shown == render_to_rgba(d, q, &mut fresh, &view));
}

/// Hiding a stroke in one tile (erase or lift) only drops that tile on the next prepare; untouched tiles stay on the GPU.
#[test]
fn a_hidden_stroke_leaves_untouched_ink_tiles_on_the_gpu() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut nb, mut store) = (Notebook::new("t"), MemoryAssetStore::new());
  let (mut p, first, _) = tiled_page(&mut nb, &mut store);
  let mut view = View::new((1600, 1200), 1.0);
  view.origin = Point::new(400.0, 400.0);
  let mut canvas = tiled_canvas(&gpu, 1);
  canvas.set_detail_level(Some(0));
  canvas.set_page(d, q, &p, &nb, &store);
  render_to_rgba(d, q, &mut canvas, &view);
  let all = canvas.ink_tile_gpu_bytes();
  let erased = ink_strokes(&p)[0].id;
  canvas.remove_strokes(d, q, &[(first.id, erased)]);
  // preparing again with the stroke still present (e.g. after undo) re-uploads only the tile that had it hidden
  let paragraph = TextItem::Paragraph(para(vec![TextRun::plain("hi")]));
  p.blocks.push(text_block(1000.0, 800.0, 300.0, vec![paragraph]));
  canvas.set_page(d, q, &p, &nb, &store);
  let shown = render_to_rgba(d, q, &mut canvas, &view);
  let sent = canvas.shape_stats().tile_upload_bytes;
  assert!(sent > 0 && sent < all / 2, "{sent} of {all} bytes sent again");
  let mut fresh = tiled_canvas(&gpu, 1);
  fresh.set_detail_level(Some(0));
  fresh.set_page(d, q, &p, &nb, &store);
  assert!(shown == render_to_rgba(d, q, &mut fresh, &view));
}

/// A tile uploaded while a stroke is erased has a hole: it does not serve the page with the stroke back (M19-6).
#[test]
fn a_tile_uploaded_without_an_erased_stroke_is_not_kept_after_undo() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut nb, mut store) = (Notebook::new("t"), MemoryAssetStore::new());
  let (mut p, first, _) = tiled_page(&mut nb, &mut store);
  let mut view = View::new((900, 700), 1.0);
  view.origin = Point::new(700.0, 700.0);
  let erased = ink_strokes(&p)[1].clone();
  let mut canvas = tiled_canvas(&gpu, 1);
  canvas.set_detail_level(Some(1));
  canvas.set_page(d, q, &p, &nb, &store);
  render_to_rgba(d, q, &mut canvas, &view);
  assert_eq!(canvas.ink_tiles_resident(), 0);
  canvas.remove_strokes(d, q, &[(first.id, erased.id)]);
  canvas.set_detail_level(Some(0));
  render_to_rgba(d, q, &mut canvas, &view);
  canvas.add_strokes(d, q, first.id, first.position, std::slice::from_ref(&erased));
  let paragraph = TextItem::Paragraph(para(vec![TextRun::plain("x")]));
  p.blocks.push(text_block(1000.0, 800.0, 300.0, vec![paragraph]));
  canvas.set_page(d, q, &p, &nb, &store);
  let shown = render_to_rgba(d, q, &mut canvas, &view);
  let mut fresh = tiled_canvas(&gpu, 1);
  fresh.set_detail_level(Some(0));
  fresh.set_page(d, q, &p, &nb, &store);
  assert!(shown == render_to_rgba(d, q, &mut fresh, &view));
}

/// The same for a tile that was half uploaded when the stroke was erased.
#[test]
fn a_half_filled_tile_with_a_hidden_stroke_is_not_kept_after_undo() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut nb, mut store) = (Notebook::new("t"), MemoryAssetStore::new());
  let (mut p, first, _) = tiled_page(&mut nb, &mut store);
  let mut view = View::new((900, 700), 1.0);
  view.origin = Point::new(700.0, 700.0);
  let erased = ink_strokes(&p)[1].clone();
  let mut canvas = tiled_canvas(&gpu, 1);
  canvas.set_ink_upload_budget(1024);
  canvas.set_detail_level(Some(0));
  canvas.set_page(d, q, &p, &nb, &store);
  oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &view);
  assert!(canvas.is_loading(), "half uploaded");
  canvas.remove_strokes(d, q, &[(first.id, erased.id)]);
  canvas.set_ink_upload_budget(4 * 1024 * 1024);
  oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &view);
  assert!(!canvas.is_loading(), "whole but for the stroke");
  canvas.add_strokes(d, q, first.id, first.position, std::slice::from_ref(&erased));
  let paragraph = TextItem::Paragraph(para(vec![TextRun::plain("x")]));
  p.blocks.push(text_block(1000.0, 800.0, 300.0, vec![paragraph]));
  canvas.set_page(d, q, &p, &nb, &store);
  let shown = render_to_rgba(d, q, &mut canvas, &view);
  let mut fresh = tiled_canvas(&gpu, 1);
  fresh.set_detail_level(Some(0));
  fresh.set_page(d, q, &p, &nb, &store);
  assert!(shown == render_to_rgba(d, q, &mut fresh, &view));
}

/// Where `block` is on `page`, with what it is anchored to.
fn origin_of(page: &Page, block: &Block) -> Point {
  let on = match block.anchor {
    Some(Anchor::Block { block }) => page.blocks.iter().find(|b| b.id == block),
    _ => None,
  };
  let on = on.map_or(Point::ZERO, |b| origin_of(page, b));
  Point::new(on.x + block.position.x, on.y + block.position.y)
}

/// Tells `canvas` of blocks as `page` has them now; whether the page has to be prepared again.
fn lay_out(gpu: &Gpu, canvas: &mut Canvas, page: &Page, nb: &Notebook, ids: &[BlockId]) -> bool {
  let added = canvas.added_blocks();
  let changes: Vec<_> = ids
    .iter()
    .chain(&added)
    .map(|id| {
      let at = page.blocks.iter().position(|b| b.id == *id);
      BlockChange {
        id: *id,
        now: at.map(|i| PlacedBlock {
          block: &page.blocks[i],
          origin: origin_of(page, &page.blocks[i]),
          below: i.checked_sub(1).map(|i| page.blocks[i].id),
        }),
      }
    })
    .collect();
  canvas.update_blocks(&gpu.device, &gpu.queue, page.id, nb, &changes) | canvas.take_calm_request()
}

/// Buffers and tiles go from one prepared page to the next, and single blocks change in between: whatever happened
/// (erased, undone, lifted, dropped, restyled, typed, placed, moved, half uploaded, evicted, another page), the page
/// looks as on a new canvas.
#[test]
fn a_page_prepared_after_random_edits_looks_new() {
  let Some(gpu) = gpu() else { return };
  let (alone, at_once) = std::thread::scope(|s| {
    let runs: Vec<_> = (0..16u64)
      .map(|seed| {
        let gpu = &gpu;
        s.spawn(move || random_edits(gpu, seed))
      })
      .collect();
    let done = runs.into_iter().map(|r| r.join().expect("run"));
    done.fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1))
  });
  assert!(at_once > 120, "only {at_once} pictures right after strokes changed");
  assert!(alone > 300, "only {alone} pictures of pages with blocks changed alone");
}

/// Blocks changed so often that what they left behind is thrown away: the placeholders of pictures move with it.
#[test]
fn placeholders_of_pictures_stay_theirs_after_many_changes() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut nb, mut store) = (Notebook::new("t"), MemoryAssetStore::new());
  let picture = add_png(&mut nb, &mut store);
  let struck = |n: usize| {
    let run = TextRun {
      text: "x".into(),
      style: TextStyle {
        strikethrough: true,
        ..Default::default()
      },
      ..Default::default()
    };
    BlockContent::Text(TextContent {
      items: vec![TextItem::Paragraph(para(vec![run])); n],
    })
  };
  let mut p = page(vec![
    text_block(20.0, 20.0, 100.0, Vec::new()),
    image_block(160.0, 20.0, picture, Size::new(120.0, 90.0)),
  ]);
  p.blocks[0].content = struck(12);
  let (mut canvas, mut fresh) = (async_canvas(&gpu), async_canvas(&gpu));
  canvas.set_page(d, q, &p, &nb, &store);
  let changed = p.blocks[0].id;
  for i in 0..300 {
    p.blocks[0].content = struck(3 + i % 6);
    assert!(!lay_out(&gpu, &mut canvas, &p, &nb, &[changed]));
  }
  fresh.set_page(d, q, &p, &nb, &store);
  let view = view((400, 260), 1.0, Point::ZERO);
  // waiting for the pictures, without them, and with them
  for round in 0..3 {
    let (a, b) = (
      render_to_rgba(d, q, &mut canvas, &view),
      render_to_rgba(d, q, &mut fresh, &view),
    );
    assert!(a == b, "round {round}");
    for canvas in [&mut canvas, &mut fresh] {
      match round {
        0 => canvas
          .take_image_requests()
          .iter()
          .for_each(|r| canvas.image_failed(r.key)),
        _ => canvas.take_image_requests().iter().for_each(|r| {
          let bytes = oxnote_core::AssetSource::asset_bytes(&store, &r.key.hash).expect("picture");
          canvas.set_image(
            r.key,
            oxnote_canvas::decode_image(&bytes, r.key.max_side, r.srgb).expect("decoded"),
          );
        }),
      }
    }
  }
}

/// What `canvas` shows of `page` is what a new one does.
fn assert_looks_new(gpu: &Gpu, canvas: &mut Canvas, page: &Page, nb: &Notebook, store: &MemoryAssetStore) {
  let (d, q) = (&gpu.device, &gpu.queue);
  let view = view((400, 300), 1.0, Point::ZERO);
  let mut fresh = async_canvas(gpu);
  fresh.set_page(d, q, page, nb, store);
  let shown = |canvas: &mut Canvas| loop {
    let out = render_to_rgba(d, q, canvas, &view);
    if fulfill_images(canvas, store).is_empty() {
      break out;
    }
  };
  let (a, b) = (shown(canvas), shown(&mut fresh));
  let off: Vec<_> = (0..a.len() / 4)
    .filter(|i| a[i * 4..][..4] != b[i * 4..][..4])
    .collect();
  let px = off
    .first()
    .map(|i| (i % 400, i / 400, &a[i * 4..][..4], &b[i * 4..][..4]));
  assert!(off.is_empty(), "{} px differ from {px:?} on", off.len());
}

/// The stroke below another one in its block on `page`, as the editor tells it.
fn below_on(page: &Page, block: BlockId, stroke: StrokeId) -> Option<Option<StrokeId>> {
  let BlockContent::Ink(ink) = &page.blocks.iter().find(|b| b.id == block)?.content else {
    return None;
  };
  let i = ink.strokes.iter().position(|s| s.id == stroke)?;
  Some(i.checked_sub(1).map(|i| ink.strokes[i].id))
}

/// Tells `canvas` that `strokes` of layer `id` are new or changed, as a host does: with their places on `page`.
fn tell_added(gpu: &Gpu, canvas: &mut Canvas, page: &Page, id: BlockId, strokes: &[Stroke]) {
  let block = page.blocks.iter().find(|b| b.id == id).expect("layer");
  let origin = origin_of(page, block);
  let adds = strokes.iter().map(|s| StrokeChange::Add(id, origin, s));
  let below = |b: BlockId, s: StrokeId| below_on(page, b, s);
  canvas.update_strokes(&gpu.device, &gpu.queue, Some(&below), adds);
}

/// Whatever happens to a stroke below others, right after it the page looks as if it was prepared anew: the stroke is
/// at its place, not above the others until the page is prepared again.
#[test]
fn a_stroke_brought_back_lies_where_it_was() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut nb, mut store) = (Notebook::new("t"), MemoryAssetStore::new());
  let picture = add_png(&mut nb, &mut store);
  let (red, blue, green) = (
    Color::rgb(200, 0, 0),
    Color::rgba(0, 0, 200, 160),
    Color::rgb(0, 160, 0),
  );
  let draw = |tool, color, y: f32| {
    let points = line(Point::new(20.0, y), Point::new(330.0, 220.0 - y), 20, 6.0);
    stroke(tool, color, 14.0, points)
  };
  let ink = |strokes: Vec<Stroke>| BlockContent::Ink(InkContent { strokes });
  let layer = |strokes| Block::new(Point::new(5.0, 5.0), ink(strokes));
  let words = TextItem::Paragraph(para(vec![run("over the ink", |s| s.size = Some(40.0))]));
  let mut failed = Vec::new();
  for (tool, threshold) in [InkTool::Pen, InkTool::Highlighter]
    .into_iter()
    .flat_map(|t| [(t, 1), (t, usize::MAX)])
  {
    let layers = [
      vec![
        draw(tool, red, 40.0),
        draw(InkTool::Pen, blue, 70.0),
        draw(tool, green, 100.0),
      ],
      vec![draw(InkTool::Pen, Color::BLACK, 130.0)],
      vec![draw(tool, blue, 150.0)],
    ];
    let start = page(vec![
      layer(layers[0].clone()),
      image_block(100.0, 60.0, picture, Size::new(80.0, 60.0)),
      text_block(40.0, 90.0, 300.0, vec![words.clone()]),
      layer(layers[1].clone()),
      layer(layers[2].clone()),
    ]);
    for (of, strokes) in [0, 3, 4].into_iter().zip(&layers) {
      let new = || {
        let mut canvas = async_canvas(&gpu);
        canvas.set_ink_tile_threshold(threshold);
        canvas.set_detail_level(Some(0));
        canvas
      };
      let id = start.blocks[of].id;
      let with = |strokes: &[Stroke]| {
        let mut p = start.clone();
        p.blocks[of].content = ink(strokes.to_vec());
        p
      };
      let mut check = |what: &str, canvas: &mut Canvas, p: &Page| {
        let mut fresh = new();
        fresh.set_page(d, q, p, &nb, &store);
        let view = view((400, 260), 1.0, Point::ZERO);
        let shown = |canvas: &mut Canvas| loop {
          let out = render_to_rgba(d, q, canvas, &view);
          if fulfill_images(canvas, &store).is_empty() {
            break out;
          }
        };
        let (a, b) = (shown(canvas), shown(&mut fresh));
        let off = a.chunks(4).zip(b.chunks(4)).filter(|(a, b)| a != b).count();
        if off > 0 {
          failed.push(format!(
            "{tool:?}, tiles from {threshold}, layer {of}, {what}: {off} px"
          ));
        }
      };
      let mut canvas = new();
      canvas.set_page(d, q, &start, &nb, &store);
      let lowest = &strokes[..1];

      canvas.remove_strokes(d, q, &[(id, lowest[0].id)]);
      check("erased", &mut canvas, &with(&strokes[1..]));
      tell_added(&gpu, &mut canvas, &start, id, lowest);
      check("undone on the same page", &mut canvas, &start);

      canvas.set_page(d, q, &with(&strokes[1..]), &nb, &store);
      tell_added(&gpu, &mut canvas, &start, id, lowest);
      check("undone on a page prepared without it", &mut canvas, &start);

      canvas.set_page(d, q, &start, &nb, &store);
      let mut changed = strokes.clone();
      changed[0].points = line(Point::new(20.0, 200.0), Point::new(330.0, 60.0), 20, 6.0).into();
      let p = with(&changed);
      tell_added(&gpu, &mut canvas, &p, id, &changed[..1]);
      check("moved", &mut canvas, &p);
      changed[0].color = Color::rgb(230, 120, 0);
      let p = with(&changed);
      tell_added(&gpu, &mut canvas, &p, id, &changed[..1]);
      check("recoloured", &mut canvas, &p);
      tell_added(&gpu, &mut canvas, &start, id, lowest);
      check("moved back", &mut canvas, &start);

      let mut all = strokes.clone();
      for y in [180.0, 20.0] {
        // what was wet ink
        all.push(draw(tool, if y > 100.0 { red } else { green }, y));
        let p = with(&all);
        tell_added(&gpu, &mut canvas, &p, id, &all[all.len() - 1..]);
        check("written", &mut canvas, &p);
      }
      let p = with(&all);
      let first = all.len() - 2;
      canvas.remove_strokes(d, q, &[(id, all[first].id)]);
      tell_added(&gpu, &mut canvas, &p, id, &all[first..=first]);
      check("written, erased and undone", &mut canvas, &p);
      let keys: Vec<_> = all.iter().map(|s| (id, s.id)).collect();
      canvas.remove_strokes(d, q, &keys);
      let backwards: Vec<_> = all.iter().rev().cloned().collect();
      tell_added(&gpu, &mut canvas, &p, id, &backwards);
      check("all erased and undone", &mut canvas, &p);
    }
  }
  assert!(failed.is_empty(), "{}", failed.join("\n"));
}

/// A stroke that was erased comes back unchanged, but above one that the page draws above it (its place was changed
/// meanwhile, here or elsewhere): the page draws it where it was, so a new one is asked for.
#[test]
fn a_stroke_brought_back_above_another_asks_for_a_new_page() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (nb, store) = (Notebook::new("t"), MemoryAssetStore::new());
  let draw = |tool, color, a: Point, b: Point| stroke(tool, color, 16.0, line(a, b, 12, 0.0));
  let (left, right) = (Point::new(20.0, 100.0), Point::new(300.0, 100.0));
  let red = draw(InkTool::Pen, Color::rgb(220, 0, 0), left, right);
  let yellow = draw(InkTool::Highlighter, Color::rgb(250, 240, 0), left, right);
  let (top, bottom) = (Point::new(160.0, 20.0), Point::new(160.0, 180.0));
  let blue = draw(InkTool::Pen, Color::rgb(0, 0, 220), top, bottom);
  let aside = draw(
    InkTool::Pen,
    Color::BLACK,
    Point::new(340.0, 20.0),
    Point::new(340.0, 180.0),
  );
  let block = |strokes: &[&Stroke]| {
    let strokes = strokes.iter().map(|s| (*s).clone()).collect();
    Block::new(Point::new(5.0, 5.0), BlockContent::Ink(InkContent { strokes }))
  };
  let start = page(vec![block(&[&red, &yellow, &blue])]);
  let id = start.blocks[0].id;
  let with = |strokes: &[&Stroke]| {
    let mut p = start.clone();
    p.blocks[0].content = block(strokes).content;
    p
  };
  for threshold in [1, usize::MAX] {
    for added in [false, true] {
      let mut canvas = async_canvas(&gpu);
      canvas.set_ink_tile_threshold(threshold);
      canvas.set_page(d, q, &start, &nb, &store);
      let mut order = vec![&red, &yellow, &blue];
      if added {
        order.push(&aside);
        tell_added(&gpu, &mut canvas, &with(&order), id, std::slice::from_ref(&aside));
      }
      canvas.remove_strokes(d, q, &[(id, red.id)]);
      tell_added(&gpu, &mut canvas, &with(&order), id, std::slice::from_ref(&red));
      assert!(!canvas.calm_request(), "{threshold}, {added}: it is where it was");

      canvas.remove_strokes(d, q, &[(id, red.id)]);
      // right above the highlighter, that above the blue one
      order.retain(|s| s.id != red.id && s.id != yellow.id);
      order.splice(1..1, [&yellow, &red]);
      let now = with(&order);
      tell_added(&gpu, &mut canvas, &now, id, std::slice::from_ref(&red));
      assert!(
        canvas.take_calm_request(),
        "{threshold}, {added}: red belongs above blue"
      );
      canvas.set_page(d, q, &now, &nb, &store);
      assert_looks_new(&gpu, &mut canvas, &now, &nb, &store);
    }
  }
}

/// Many strokes that come back all over a layer would take many draws in each frame: they are on top until the page
/// asked for once is there.
#[test]
fn strokes_brought_back_at_many_places_ask_for_a_new_page() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (nb, store) = (Notebook::new("t"), MemoryAssetStore::new());
  let strokes: Vec<_> = (0..80)
    .map(|i| {
      let x = 20.0 + i as f32 * 4.0;
      let points = line(Point::new(x, 20.0), Point::new(x + 30.0, 200.0), 10, 3.0);
      stroke(InkTool::Pen, Color::rgb(i * 3, 200 - i * 2, 90), 6.0, points)
    })
    .collect();
  let ink = |strokes: Vec<Stroke>| BlockContent::Ink(InkContent { strokes });
  let whole = page(vec![Block::new(Point::new(5.0, 5.0), ink(strokes.clone()))]);
  let id = whole.blocks[0].id;
  for (gone, asks) in [(8, false), (9, true)] {
    let gone: Vec<_> = strokes.iter().skip(1).step_by(4).take(gone).cloned().collect();
    let mut without = whole.clone();
    let left = strokes.iter().filter(|s| gone.iter().all(|g| g.id != s.id));
    without.blocks[0].content = ink(left.cloned().collect());
    let mut canvas = async_canvas(&gpu);
    canvas.set_page(d, q, &without, &nb, &store);
    for one in gone.iter().rev() {
      tell_added(&gpu, &mut canvas, &whole, id, std::slice::from_ref(one));
    }
    assert_eq!(canvas.take_calm_request(), asks);
    if asks {
      canvas.remove_strokes(d, q, &[(id, gone[0].id)]);
      let mut fewer = whole.clone();
      let left = strokes.iter().filter(|s| s.id != gone[0].id);
      fewer.blocks[0].content = ink(left.cloned().collect());
      assert_looks_new(&gpu, &mut canvas, &fewer, &nb, &store);
      tell_added(&gpu, &mut canvas, &whole, id, &gone[..1]);
      assert!(!canvas.take_calm_request(), "asks once for a page");
      canvas.set_page(d, q, &whole, &nb, &store);
    }
    assert_looks_new(&gpu, &mut canvas, &whole, &nb, &store);
  }
}

/// A stroke drawn between the ink of a tiled page splits the draw it lies in, not those of the other tiles, and none if
/// it is not in view.
#[test]
fn a_stroke_between_tiles_costs_two_draws() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (nb, store) = (Notebook::new("t"), MemoryAssetStore::new());
  // written in turns at two spots: the runs of the layer change tiles with each stroke
  let strokes: Vec<_> = (0..200)
    .map(|i| {
      let at = Point::new(20.0 + (i % 2) as f32 * 1500.0, 20.0 + i as f32);
      stroke(
        InkTool::Pen,
        Color::BLACK,
        2.0,
        line(at, Point::new(at.x + 60.0, at.y), 10, 2.0),
      )
    })
    .collect();
  let whole = |strokes: &[Stroke]| {
    let ink = InkContent {
      strokes: strokes.to_vec(),
    };
    let mut layer = Block::new(Point::ZERO, BlockContent::Ink(ink));
    layer.id = BlockId(uuid::Uuid::from_u128(1));
    page(vec![layer])
  };
  let start = whole(&strokes);
  let mut canvas = async_canvas(&gpu);
  canvas.set_ink_tile_threshold(1);
  canvas.set_detail_level(Some(0));
  canvas.set_page(d, q, &start, &nb, &store);
  let draws = |canvas: &mut Canvas, x: f32| {
    let view = view((400, 300), 0.5, Point::new(x, 0.0));
    render_to_rgba(d, q, canvas, &view);
    // a pan by a pixel draws the page again
    let moved = oxnote_canvas::View {
      origin: Point::new(x + 2.0, 0.0),
      ..view
    };
    render_to_rgba(d, q, canvas, &moved);
    canvas.shape_stats().draws
  };
  let before = [0.0, 1500.0].map(|x| draws(&mut canvas, x));
  let mut moved = strokes.clone();
  moved[100].points = line(Point::new(30.0, 90.0), Point::new(90.0, 100.0), 10, 2.0).into();
  tell_added(&gpu, &mut canvas, &whole(&moved), start.blocks[0].id, &moved[100..101]);
  let after = [0.0, 1500.0].map(|x| draws(&mut canvas, x));
  assert!(after[0] <= before[0] + 2, "{before:?} draws before, {after:?} after");
  assert_eq!(after[1], before[1], "not in view");
}

/// Strokes that an undo brings back in another order lie on each other as in their block.
#[test]
fn strokes_above_the_page_are_in_the_order_of_their_block() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (nb, store) = (Notebook::new("t"), MemoryAssetStore::new());
  let (a, b) = (Point::new(50.0, 50.0), Point::new(300.0, 200.0));
  let strokes = [Color::rgb(200, 0, 0), Color::rgb(0, 0, 200), Color::rgb(0, 160, 0)]
    .map(|c| stroke(InkTool::Pen, c, 12.0, line(a, b, 20, 6.0)));
  let mut p = page(vec![text_block(20.0, 20.0, 100.0, Vec::new())]);
  let mut canvas = async_canvas(&gpu);
  canvas.set_page(d, q, &p, &nb, &store);
  let ink = |strokes: &[Stroke]| {
    BlockContent::Ink(InkContent {
      strokes: strokes.to_vec(),
    })
  };
  p.blocks.push(Block::new(Point::new(5.0, 5.0), ink(&strokes)));
  let (id, at) = (p.blocks[1].id, p.blocks[1].position);
  for i in [2, 0, 1] {
    canvas.add_strokes(d, q, id, at, std::slice::from_ref(&strokes[i]));
  }
  assert!(!lay_out(&gpu, &mut canvas, &p, &nb, &[id]));
  assert_looks_new(&gpu, &mut canvas, &p, &nb, &store);
  // also in a layer the page was prepared with, below its strokes
  canvas.set_page(d, q, &p, &nb, &store);
  let below = stroke(InkTool::Pen, Color::BLACK, 14.0, line(a, b, 20, 6.0));
  p.blocks[1].content = ink(&[std::slice::from_ref(&below), &strokes[..]].concat());
  canvas.add_strokes(d, q, id, at, &[below]);
  assert!(!lay_out(&gpu, &mut canvas, &p, &nb, &[p.blocks[0].id]));
  assert_looks_new(&gpu, &mut canvas, &p, &nb, &store);
}

/// A layer goes on with the ink of one below it past layers that draw nothing in between: nothing goes in there alone.
#[test]
fn a_block_between_ink_drawn_at_once_is_not_above_it() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (nb, store) = (Notebook::new("t"), MemoryAssetStore::new());
  let ink = |tool, y: f32| {
    let points = line(Point::new(20.0, y), Point::new(350.0, y + 60.0), 20, 6.0);
    let strokes = vec![stroke(tool, Color::rgb(0, 60, 200), 16.0, points)];
    Block::new(Point::ZERO, BlockContent::Ink(InkContent { strokes }))
  };
  let nothing = || Block::new(Point::ZERO, BlockContent::Ink(InkContent::default()));
  let marker = || ink(InkTool::Highlighter, 90.0);
  let big = TextRun {
    text: "below the ink".into(),
    style: TextStyle {
      size: Some(60.0),
      ..Default::default()
    },
    ..Default::default()
  };
  for between in [
    vec![],
    vec![nothing()],
    vec![marker()],
    vec![nothing(), marker(), nothing()],
  ] {
    for at in 1..=between.len() + 1 {
      let mut blocks = vec![ink(InkTool::Pen, 40.0)];
      blocks.extend(between.clone());
      blocks.push(ink(InkTool::Pen, 80.0));
      let mut p = page(blocks);
      let mut canvas = async_canvas(&gpu);
      canvas.set_page(d, q, &p, &nb, &store);
      let text = text_block(20.0, 60.0, 380.0, vec![TextItem::Paragraph(para(vec![big.clone()]))]);
      let id = text.id;
      p.blocks.insert(at, text);
      if lay_out(&gpu, &mut canvas, &p, &nb, &[id]) {
        canvas.set_page(d, q, &p, &nb, &store);
      }
      assert_looks_new(&gpu, &mut canvas, &p, &nb, &store);
      // the box was there, and drew nothing either
      let full = std::mem::replace(&mut p.blocks[at].content, BlockContent::Text(TextContent::default()));
      canvas.set_page(d, q, &p, &nb, &store);
      p.blocks[at].content = full;
      if lay_out(&gpu, &mut canvas, &p, &nb, &[id]) {
        canvas.set_page(d, q, &p, &nb, &store);
      }
      assert_looks_new(&gpu, &mut canvas, &p, &nb, &store);
    }
  }
}

/// Highlighter ink lies below pictures that are above it, also while it is drawn above the page.
#[test]
fn a_picture_placed_on_new_highlighter_ink_hides_it() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut nb, mut store) = (Notebook::new("t"), MemoryAssetStore::new());
  let picture = add_png(&mut nb, &mut store);
  let marker = line(Point::new(20.0, 100.0), Point::new(350.0, 110.0), 20, 4.0);
  let marker = stroke(InkTool::Highlighter, Color::rgb(255, 230, 0), 20.0, marker);
  let ink = |strokes: &[Stroke]| {
    BlockContent::Ink(InkContent {
      strokes: strokes.to_vec(),
    })
  };
  let beside = image_block(100.0, 180.0, picture, Size::new(120.0, 90.0));
  let mut p = page(vec![Block::new(Point::ZERO, ink(&[])), beside]);
  let mut canvas = async_canvas(&gpu);
  canvas.set_page(d, q, &p, &nb, &store);
  p.blocks[0].content = ink(std::slice::from_ref(&marker));
  canvas.add_strokes(d, q, p.blocks[0].id, Point::ZERO, &[marker]);
  let id = p.blocks[1].id;
  for y in [180.0, 60.0] {
    p.blocks[1].position.y = y;
    if lay_out(&gpu, &mut canvas, &p, &nb, &[id]) {
      canvas.set_page(d, q, &p, &nb, &store);
    }
    assert_looks_new(&gpu, &mut canvas, &p, &nb, &store);
  }
}

/// A picture is decoded for the size it was prepared at: made larger, it needs more of it.
#[test]
fn a_picture_made_larger_is_as_sharp_as_a_new_one() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut nb, mut store) = (Notebook::new("t"), MemoryAssetStore::new());
  let picture = add_picture(&mut nb, &mut store, gradient_png(8));
  let mut p = page(vec![image_block(10.0, 10.0, picture, Size::new(40.0, 30.0))]);
  let mut canvas = async_canvas(&gpu);
  canvas.set_page(d, q, &p, &nb, &store);
  if let BlockContent::Image(i) = &mut p.blocks[0].content {
    i.size = Some(Size::new(360.0, 270.0));
  }
  if lay_out(&gpu, &mut canvas, &p, &nb, &[p.blocks[0].id]) {
    canvas.set_page(d, q, &p, &nb, &store);
  }
  assert_looks_new(&gpu, &mut canvas, &p, &nb, &store);
}

/// What a step of [`random_edits`] leaves to look at.
enum Begun {
  /// By a thread.
  Done(Box<oxnote_canvas::PreparedPage>),
  /// Bit by bit, between the edits.
  Work(Box<oxnote_canvas::PageWork>),
}

enum Look {
  /// Strokes came or went and nothing else.
  Strokes,
  Prepare,
  Prepared(Box<(Page, oxnote_canvas::PreparedPage)>),
  /// These blocks changed.
  Blocks(Vec<BlockId>),
}

/// Where blocks and strokes are placed, near enough to lie on each other.
const SPOTS: [(f32, f32); 3] = [(200.0, 1400.0), (900.0, 800.0), (1600.0, 300.0)];

/// Text, a table or a picture with a place of its own among the tiles' ink.
fn random_block(random: &mut impl FnMut(usize) -> usize, picture: oxnote_core::AssetId) -> Block {
  let spot = SPOTS[random(SPOTS.len())];
  let (x, y) = (spot.0 + random(300) as f32, spot.1 + random(300) as f32);
  let line = |s: &str| TextItem::Paragraph(para(vec![TextRun::plain(s)]));
  let marked = TextRun {
    text: "marked".into(),
    style: TextStyle {
      highlight: Some(Color::rgb(255, 240, 0)),
      strikethrough: true,
      size: Some(60.0),
      ..Default::default()
    },
    ..Default::default()
  };
  match random(5) {
    0 => image_block(x, y, picture, Size::new([40.0, 150.0, 500.0][random(3)], 300.0)),
    1 => {
      let row = |cells: [&str; 2]| TableRow {
        cells: cells
          .iter()
          .map(|c| TableCell {
            items: vec![line(c)],
            ..Default::default()
          })
          .collect(),
        ..Default::default()
      };
      let table = Table {
        borders: true,
        column_widths: vec![180.0, 180.0],
        rows: vec![row(["one", "two"]), row(["", "four"])],
        ..Default::default()
      };
      text_block(x, y, 400.0, vec![TextItem::Table(table), line("below")])
    }
    2 => text_block(
      x,
      y,
      500.0,
      vec![TextItem::Paragraph(para(vec![marked])), line("same"), line("same")],
    ),
    3 => text_block(x, y, 300.0, Vec::new()),
    _ => text_block(x, y, 300.0, vec![line("first"), line("second line"), line("first")]),
  }
}

fn random_edits(gpu: &Gpu, seed: u64) -> (usize, usize) {
  const STEPS: usize = 120;
  let (d, q) = (&gpu.device, &gpu.queue);
  let (mut nb, mut store) = (Notebook::new("t"), MemoryAssetStore::new());
  let (mut now, first, second) = tiled_page(&mut nb, &mut store);
  let (other, ..) = tiled_page(&mut nb, &mut store);
  // a close look keeps a larger picture than a new canvas asks for afterwards, unless it has only one size
  let close = !seed.is_multiple_of(3);
  let picture = add_picture(&mut nb, &mut store, gradient_png(if close { 4 } else { 6 }));
  let layers = [first.id, second.id];
  // layers that draw nothing, or no pen ink, between the two whose ink is drawn at once
  let between = now.blocks.iter().position(|b| b.id == second.id).expect("layer");
  let (a, b) = (Point::new(900.0, 850.0), Point::new(1500.0, 900.0));
  let marker = stroke(
    InkTool::Highlighter,
    Color::rgb(120, 255, 90),
    20.0,
    line(a, b, 40, 6.0),
  );
  let quiet = [vec![], vec![marker], vec![]];
  for strokes in quiet.into_iter().take(seed as usize % 4) {
    let layer = Block::new(Point::ZERO, BlockContent::Ink(InkContent { strokes }));
    now.blocks.insert(between, layer);
  }
  let note = text_block(1000.0, 800.0, 300.0, Vec::new());
  let note_id = note.id;
  now.blocks.push(note);
  // half of the runs with ink tiles, the others with one buffer
  let threshold = if seed.is_multiple_of(2) { 1 } else { usize::MAX };
  let new_canvas = || {
    let mut canvas = async_canvas(gpu);
    canvas.set_ink_tile_threshold(threshold);
    canvas
  };
  let mut state = seed;
  let mut random = move |n: usize| {
    state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let z = (state ^ (state >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    let z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    ((z ^ (z >> 31)) % n as u64) as usize
  };
  // the ink blocks, those of `layers` if there are any
  fn ink_of(p: &mut Page, layers: impl AsRef<[BlockId]>) -> Vec<(BlockId, Point, &mut Vec<Stroke>)> {
    let layers = layers.as_ref();
    let blocks = p.blocks.iter_mut();
    let blocks = blocks.filter(|b| layers.is_empty() || layers.contains(&b.id));
    let ink = blocks.filter_map(|b| match &mut b.content {
      BlockContent::Ink(ink) => Some((b.id, b.position, &mut ink.strokes)),
      _ => None,
    });
    ink.collect()
  }
  // every stroke that was ever in a layer, in order: one that comes back goes where it was
  let mut places: HashMap<BlockId, Vec<StrokeId>> = ink_of(&mut now, [])
    .iter()
    .map(|(id, _, strokes)| (*id, strokes.iter().map(|s| s.id).collect()))
    .collect();
  let mut canvas = new_canvas();
  canvas.set_page(d, q, &now, &nb, &store);
  if seed.is_multiple_of(4) {
    // tiles leave the GPU as soon as they are not drawn
    canvas.set_ink_budget(1);
  }
  let mut erased: Vec<(BlockId, Stroke)> = Vec::new();
  let mut lifted: Vec<(BlockId, Point, Stroke)> = Vec::new();
  let mut offset = Point::ZERO;
  let mut wet: Vec<Stroke> = Vec::new();
  let mut preparer = canvas.preparer();
  let mut preparing = None;
  let mut log = Vec::new();
  let mut taken: Vec<(usize, Block)> = Vec::new();
  // the whole page, so every tile
  let whole = view((330, 330), 0.07, Point::ZERO);
  // where blocks and strokes lie on each other, large enough to read
  let near = SPOTS.map(|(x, y)| view((330, 330), 0.5, Point::new(x - 50.0, y - 50.0)));
  // told since `preparing` began, and whether the canvas shows an older page than `now`
  let mut since: Option<Vec<BlockId>> = Some(Vec::new());
  let mut behind = false;
  let (mut alone, mut at_once) = (0, 0);
  for step in 0..STEPS {
    let (block, at) = (random(2), random(64));
    if let Some((begun, _)) = &mut preparing
      && let Begun::Work(w) = begun
      && let Some(p) = canvas.go_on(w, &mut || true)
    {
      *begun = Begun::Done(Box::new(p));
    }
    let is_lifted = |s: &Stroke, lifted: &[(BlockId, Point, Stroke)]| lifted.iter().any(|(_, _, l)| l.id == s.id);
    let mut check = None;
    let kind = random(34);
    if matches!(kind, 0..=7 | 20..=23) {
      since = None;
    }
    match kind {
      0..=1 | 20 => {
        let mut ink = ink_of(&mut now, []);
        let of = random(ink.len());
        let (id, _, strokes) = &mut ink[of];
        if !strokes.is_empty() && !is_lifted(&strokes[at % strokes.len()], &lifted) {
          let i = at % strokes.len();
          let s = strokes.remove(i);
          canvas.remove_strokes(d, q, &[(*id, s.id)]);
          erased.push((*id, s));
          check = Some(Look::Strokes);
          log.push("erase");
        }
      }
      2..=3 | 21 => {
        // all of it, so that tiles are again what they were; not always the last one first
        let any = random(2) == 0;
        let some = if random(2) == 0 { 0 } else { erased.len() / 2 };
        let together = random(2) == 0;
        let mut back: Vec<(BlockId, Vec<Stroke>)> = Vec::new();
        while erased.len() > some {
          let next = if any { random(erased.len()) } else { erased.len() - 1 };
          let (block, s) = erased.remove(next);
          let mut ink = ink_of(&mut now, []);
          let Some((.., strokes)) = ink.iter_mut().find(|b| b.0 == block) else {
            continue;
          };
          let earlier = places[&block].iter().take_while(|p| **p != s.id);
          let at = |p: &StrokeId| strokes.iter().position(|s| s.id == *p);
          let i = earlier.filter_map(at).last().map_or(0, |i| i + 1);
          strokes.insert(i, s.clone());
          match back.iter_mut().find(|b| b.0 == block && together) {
            Some(b) => b.1.push(s),
            None => back.push((block, vec![s])),
          }
          if !together {
            let (block, s) = back.pop().expect("stroke");
            tell_added(gpu, &mut canvas, &now, block, &s);
          }
          log.push("undo");
          check = Some(Look::Strokes);
        }
        for (block, strokes) in back {
          tell_added(gpu, &mut canvas, &now, block, &strokes);
        }
      }
      4 => {
        let mut ink = ink_of(&mut now, layers);
        let (id, _, strokes) = &mut ink[block];
        if !strokes.is_empty() && !is_lifted(&strokes[at % strokes.len()], &lifted) {
          let i = at % strokes.len();
          strokes[i].color = Color::rgb((at * 4) as u8, 90, 10);
          strokes[i].width += random(2) as f32;
          let (id, new) = (*id, strokes[i].clone());
          tell_added(gpu, &mut canvas, &now, id, &[new]);
          log.push("restyle");
          check = Some(Look::Strokes);
        }
      }
      5 => {
        let mut ink = ink_of(&mut now, layers);
        let (id, origin, strokes) = &mut ink[block];
        lifted = strokes
          .iter()
          .skip(at % (strokes.len() + 1))
          .step_by(3)
          .take(3)
          .map(|s| (*id, *origin, s.clone()))
          .collect();
        offset = Point::ZERO;
        canvas.lift(d, q, &lifted);
        log.push("lift");
      }
      6 => {
        offset = Point::new(at as f32, 20.0);
        if !lifted.is_empty() {
          canvas.set_lift_offset(q, offset);
          log.push("drag");
        }
      }
      7 if random(2) == 0 => {
        canvas.unlift(d, q, true);
        lifted.clear();
        log.push("put back");
      }
      7 => {
        // dropped, as the editor's delta replaces the strokes
        canvas.unlift(d, q, false);
        let mut dropped = Vec::new();
        for (id, _, strokes) in ink_of(&mut now, layers) {
          for s in strokes.iter_mut().filter(|s| is_lifted(s, &lifted)) {
            let points = (0..s.points.len()).map(|i| {
              let p = s.points.xy()[i];
              InkPoint::with_pressure(p[0] + offset.x, p[1] + offset.y, 0.5)
            });
            s.points = points.collect();
            dropped.push((id, s.clone()));
          }
        }
        for (id, s) in dropped {
          tell_added(gpu, &mut canvas, &now, id, &[s]);
        }
        check = Some(Look::Strokes);
        lifted.clear();
        log.push("drop");
      }
      8 => {
        let tool = [InkTool::Pen, InkTool::Highlighter][random(2)];
        let (a, b) = (Point::new(300.0, 500.0), Point::new(900.0, 520.0 + at as f32));
        wet = vec![stroke(tool, Color::BLACK, 6.0, line(a, b, 30, 3.0)); random(2)];
        canvas.set_wet(d, q, &wet);
        log.push("wet");
      }
      9..=12 => {
        canvas.set_detail_level([Some(0), Some(0), Some(1), Some(2), None][random(5)]);
        canvas.set_ink_upload_budget([1024, 60_000, 4 << 20][random(3)]);
        let corner = Point::new(random(2000) as f32, random(2000) as f32);
        let part = [whole, view((120, 90), 0.3, corner), view((120, 90), 1.0, corner)][random(3)];
        for _ in 0..=random(3) {
          oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &part);
        }
        if random(2) == 0 {
          fulfill_images(&mut canvas, &store);
        }
        log.push("frames");
      }
      13..=14 if !seed.is_multiple_of(4) => {
        canvas.set_ink_budget([1, 300_000, 24 << 20][random(3)]);
        log.push("budget");
      }
      15..=16 => {
        let text = para(vec![TextRun::plain(["a", "bc", "def"][random(3)])]);
        let note = now.blocks.iter_mut().find(|b| b.id == note_id).expect("text");
        note.content = BlockContent::Text(TextContent {
          items: vec![TextItem::Paragraph(text)],
        });
        check = Some(Look::Blocks(vec![note_id]));
        log.push("type");
      }
      17 => {
        if random(4) == 0 {
          match random(2) {
            0 => canvas.clear_page(),
            _ => canvas.clear_notebook(),
          }
          lifted.clear();
        } else {
          canvas.set_page(d, q, &other, &nb, &store);
          canvas.set_ink_upload_budget([1024, 60_000, 4 << 20][random(3)]);
          for _ in 0..random(4) {
            oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &whole);
          }
        }
        canvas.set_page(d, q, &now, &nb, &store);
        behind = false;
        log.push("switch");
      }
      22..=23 => {
        // a sync changes ink, and the canvas hears of it with the next prepared page
        if random(4) == 0 {
          let b = now
            .blocks
            .iter_mut()
            .filter(|b| matches!(b.content, BlockContent::Ink(_)));
          b.skip(block).take(1).for_each(|b| b.position.x += 7.0);
        }
        let mut ink = ink_of(&mut now, layers);
        let (.., strokes) = &mut ink[block];
        if !strokes.is_empty() && !is_lifted(&strokes[at % strokes.len()], &lifted) {
          let i = at % strokes.len();
          match random(3) {
            0 => strokes[i].color = Color::rgb((at * 4) as u8, 10, 90),
            1 => strokes[i].width += 3.0,
            _ => drop(strokes.remove(i)),
          }
        }
        check = Some(Look::Prepare);
        log.push("sync");
      }
      18 => {
        // finished later, over what happens until then
        let begun = match seed.is_multiple_of(2) {
          true => Begun::Done(Box::new(preparer.prepare(&now, &nb, &store))),
          false => {
            let resources = PageResources {
              assets: nb.assets.clone(),
              documents: nb.documents.clone(),
            };
            Begun::Work(Box::new(canvas.start_page(now.clone(), resources, &store)))
          }
        };
        preparing = Some((begun, now.clone()));
        since = Some(Vec::new());
        log.push("begin prepare");
      }
      19 => {
        if let Some((begun, page)) = preparing.take() {
          let prepared = match begun {
            Begun::Done(p) => *p,
            Begun::Work(mut w) => canvas.go_on(&mut w, &mut || false).expect("done"),
          };
          check = Some(Look::Prepared(Box::new((page, prepared))));
          log.push("prepared");
        }
      }
      24..=25 => {
        let mut new = random_block(&mut random, picture);
        let id = new.id;
        if random(3) == 0 {
          let on = &now.blocks[random(now.blocks.len())];
          new.anchor = Some(Anchor::Block { block: on.id });
          let (at, on) = (new.position, origin_of(&now, on));
          new.position = Point::new(at.x - on.x, at.y - on.y);
        }
        now.blocks.insert(random(now.blocks.len() + 1), new);
        check = Some(Look::Blocks(vec![id]));
        log.push("place");
      }
      26..=27 => {
        // another text, picture or size where a block was
        let i = random(now.blocks.len());
        let b = &mut now.blocks[i];
        if b.id != note_id && !matches!(b.content, BlockContent::Ink(_)) {
          let new = random_block(&mut random, picture);
          (b.content, b.size) = (new.content, new.size);
          check = Some(Look::Blocks(vec![b.id]));
          log.push("change");
        }
      }
      28 => {
        let i = random(now.blocks.len());
        let b = &mut now.blocks[i];
        if !matches!(b.content, BlockContent::Ink(_)) {
          b.position.x += 60.0;
          b.position.y -= 35.0;
          check = Some(Look::Blocks(vec![b.id]));
          log.push("move");
        }
      }
      29 => {
        let i = random(now.blocks.len());
        if !matches!(now.blocks[i].content, BlockContent::Ink(_)) {
          let b = now.blocks.remove(i);
          let id = b.id;
          now.blocks.insert(random(now.blocks.len() + 1), b);
          check = Some(Look::Blocks(vec![id]));
          log.push("restack");
        }
      }
      30 => {
        let i = random(now.blocks.len());
        let b = &now.blocks[i];
        if b.id != note_id && !layers.contains(&b.id) {
          let b = now.blocks.remove(i);
          if let BlockContent::Ink(ink) = &b.content {
            // the canvas is told of the strokes too, or only that the block is gone
            if random(2) == 0 {
              let keys: Vec<_> = ink.strokes.iter().map(|s| (b.id, s.id)).collect();
              canvas.remove_strokes(d, q, &keys);
            }
            since = None;
          }
          taken.push((i, b.clone()));
          check = Some(Look::Blocks(vec![b.id]));
          log.push("delete");
        }
      }
      31 => {
        // the last one back where it was
        if let Some((i, b)) = taken.pop() {
          let id = b.id;
          now.blocks.insert(i.min(now.blocks.len()), b.clone());
          if let BlockContent::Ink(ink) = &b.content {
            tell_added(gpu, &mut canvas, &now, id, &ink.strokes);
            since = None;
          }
          check = Some(Look::Blocks(vec![id]));
          log.push("undelete");
        }
      }
      _ => {
        // written: on the top layer, or on one of its own above everything else
        let tool = [InkTool::Pen, InkTool::Pen, InkTool::Highlighter][random(3)];
        let color = Color::rgba(200, 0, (at * 4) as u8, [255, 120][random(2)]);
        let spot = SPOTS[random(SPOTS.len())];
        let (a, b) = (spot.0 + random(100) as f32, spot.1 + random(100) as f32);
        let new = stroke(
          tool,
          color,
          12.0,
          line(Point::new(a, b), Point::new(a + 400.0, b + 90.0), 30, 9.0),
        );
        let top = now.blocks.last_mut().expect("block");
        let mut changed = Vec::new();
        if !matches!(top.content, BlockContent::Ink(_)) || random(3) == 0 {
          let at = Point::new(30.0, 10.0);
          now
            .blocks
            .push(Block::new(at, BlockContent::Ink(InkContent::default())));
          changed.push(now.blocks.last().expect("block").id);
        }
        let mut ink = ink_of(&mut now, []);
        // sometimes on a layer below others
        let of = if random(3) == 0 {
          random(ink.len())
        } else {
          ink.len() - 1
        };
        let (id, _, strokes) = &mut ink[of];
        strokes.push(new.clone());
        let id = *id;
        places.entry(id).or_default().push(new.id);
        tell_added(gpu, &mut canvas, &now, id, &[new]);
        since = None;
        check = Some(if changed.is_empty() {
          Look::Strokes
        } else {
          Look::Blocks(changed)
        });
        log.push("write");
      }
    }
    if step + 1 == STEPS {
      check = Some(Look::Prepare);
    }
    let Some(look) = check.filter(|c| !matches!(c, Look::Strokes) || !behind && random(2) == 0) else {
      continue;
    };
    let mut page = now.clone();
    let strokes_only = matches!(look, Look::Strokes);
    // the strokes above the page are always drawn in full detail
    let mut levels = 4;
    match look {
      Look::Prepared(prepared) => {
        let (old, p) = *prepared;
        canvas.set_prepared(d, q, p);
        behind = old != now;
        match since.as_deref() {
          Some(ids) if behind && random(2) == 0 => {
            behind = lay_out(gpu, &mut canvas, &now, &nb, ids);
            if behind {
              canvas.set_page(d, q, &now, &nb, &store);
              behind = false;
            } else {
              alone += 1;
            }
          }
          _ => page = old,
        }
      }
      Look::Blocks(ids) if !behind => {
        if lay_out(gpu, &mut canvas, &now, &nb, &ids) {
          log.push("prepare");
          canvas.set_page(d, q, &now, &nb, &store);
        } else {
          alone += 1;
          if canvas.added_strokes() > 0 {
            levels = 1;
          }
        }
        since.iter_mut().for_each(|s| s.extend(&ids));
      }
      Look::Strokes => {
        at_once += 1;
        if canvas.added_strokes() > 0 {
          levels = 1;
        }
      }
      Look::Prepare | Look::Blocks(_) => {
        canvas.set_page(d, q, &now, &nb, &store);
        behind = false;
        if let Look::Blocks(ids) = &look {
          since.iter_mut().for_each(|s| s.extend(ids));
        }
      }
    }
    let level = [0, 0, 1, 2][random(levels)];
    let mut fresh = new_canvas();
    fresh.set_page(d, q, &page, &nb, &store);
    fresh.lift(d, q, &lifted);
    fresh.set_lift_offset(q, offset);
    canvas.set_lift_offset(q, offset);
    fresh.set_wet(d, q, &wet);
    let part = match random(3) == 0 && close {
      true => &near[random(near.len())],
      false => &whole,
    };
    let shown = |canvas: &mut Canvas, level: usize| {
      canvas.set_detail_level(Some(level));
      loop {
        let out = render_to_rgba(d, q, canvas, part);
        if fulfill_images(canvas, &store).is_empty() {
          break out;
        }
      }
    };
    // one level only: the others stay as the edits left them
    let (a, b) = (shown(&mut canvas, level), shown(&mut fresh, level));
    let off = a.chunks(4).zip(b.chunks(4)).filter(|(a, b)| a != b).count();
    let at = a.chunks(4).zip(b.chunks(4)).position(|(a, b)| a != b);
    let at = at.map(|i| (i % whole.size_px.0 as usize, i / whole.size_px.0 as usize));
    // the edges of new ink are not blended with highlighter ink that is lifted, which nobody can see
    let marker = lifted.iter().any(|l| l.2.tool == InkTool::Highlighter) && canvas.added_strokes() > 0;
    let faint = marker && a.iter().zip(&b).all(|(a, b)| a.abs_diff(*b) <= 1);
    assert!(
      off == 0 || faint,
      "seed {seed}, level {level}: {off} px differ from {at:?} on after {log:?}"
    );
    let (a, b) = (canvas.page_bounds(), fresh.page_bounds());
    // they shrink with the next block that changes or page that is prepared
    let kept = strokes_only && a.zip(b).is_some_and(|(a, b)| a.union(&b) == a);
    assert!(a == b || kept, "seed {seed}: {a:?}, not {b:?} after {log:?}");
    // nothing asks for those of ink, which follow with the next prepared page
    let rects = |canvas: &Canvas| {
      let mut rects = canvas.block_rects().expect("page").clone();
      let ink = |b: &&Block| matches!(b.content, BlockContent::Ink(_));
      page.blocks.iter().filter(ink).for_each(|b| {
        rects.remove(&b.id);
      });
      rects
    };
    assert!(rects(&canvas) == rects(&fresh), "seed {seed}, places after {log:?}");
  }
  (alone, at_once)
}

/// The ink of a page that is opened goes to the GPU in portions, what a frame draws first (M19-9): the first frame
/// shows what the last one does, wherever the view goes and whatever is erased or undone in between, and no frame sends
/// more than its budget besides what it draws.
#[test]
fn ink_sent_in_portions_never_shows() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (nb, store) = (Notebook::new("t"), MemoryAssetStore::new());
  let strokes: Vec<Stroke> = (0..1200)
    .map(|i| {
      let from = Point::new(10.0 + 330.0 * (i % 3) as f32, 10.0 + 8.0 * (i / 3) as f32);
      let (tool, alpha) = match i % 5 {
        0 => (InkTool::Highlighter, 255),
        1 => (InkTool::Pen, 120),
        _ => (InkTool::Pen, 255),
      };
      let color = Color::rgba((i % 200) as u8, 80, 160, alpha);
      stroke(
        tool,
        color,
        1.5,
        line(from, Point::new(from.x + 300.0, from.y + 30.0), 60, 4.0),
      )
    })
    .collect();
  let ink = Block::new(
    Point::ZERO,
    BlockContent::Ink(InkContent {
      strokes: strokes.clone(),
    }),
  );
  let p = page(vec![ink.clone()]);
  let views = [
    view((400, 300), 1.0, Point::new(0.0, 1500.0)),
    view((400, 300), 1.0, Point::new(300.0, 2900.0)),
    view((400, 300), 0.5, Point::new(100.0, 700.0)),
    view((400, 300), 0.12, Point::ZERO),
    view((400, 300), 2.0, Point::new(200.0, 20.0)),
  ];
  let gone: Vec<_> = [3, 187 * 3, 187 * 3 + 1, 1199]
    .map(|i| (ink.id, strokes[i].id))
    .to_vec();
  let budget = 100_000;
  for threshold in [usize::MAX, 1] {
    let mut whole = tiled_canvas(&gpu, threshold);
    whole.set_page(d, q, &p, &nb, &store);
    for v in &views {
      upload_ink(&gpu, &mut whole, v);
      render_to_rgba(d, q, &mut whole, v);
    }
    for (i, first) in views.iter().enumerate() {
      let mut canvas = tiled_canvas(&gpu, threshold);
      canvas.set_ink_upload_budget(budget);
      canvas.set_page(d, q, &p, &nb, &store);
      let all = canvas.cpu_shape_bytes();
      assert!(all > 20 * budget as usize, "{all} bytes");
      let mut erased = false;
      for (n, v) in std::iter::once(first).chain(&views).chain(&views).enumerate() {
        if n % 3 == 1 {
          erased = !erased;
          for c in [&mut canvas, &mut whole] {
            match erased {
              true => c.remove_strokes(d, q, &gone),
              false => c.set_page(d, q, &p, &nb, &store),
            }
          }
        }
        let context = format!("{threshold}, first view {i}, frame {n}, erased {erased}");
        if threshold == usize::MAX {
          let shown = oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, v);
          assert!(shown == render_to_rgba(d, q, &mut whole, v), "{context}");
        } else {
          // tiles come later, over the coarse ink
          assert!(
            render_to_rgba(d, q, &mut canvas, v) == render_to_rgba(d, q, &mut whole, v),
            "{context}"
          );
        }
        let before = canvas.geometry_bytes();
        oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, v);
        let sent = canvas.geometry_bytes() - before;
        assert!(sent <= budget, "{context}: {sent} bytes");
      }
      if erased {
        whole.set_page(d, q, &p, &nb, &store);
      }
      upload_ink(&gpu, &mut canvas, first);
      assert!(render_to_rgba(d, q, &mut canvas, first) == render_to_rgba(d, q, &mut whole, first));
    }
  }

  // the same without frames
  let mut whole = tiled_canvas(&gpu, usize::MAX);
  whole.set_page(d, q, &p, &nb, &store);
  let mut canvas = tiled_canvas(&gpu, usize::MAX);
  canvas.set_ink_upload_budget(budget);
  canvas.set_page(d, q, &p, &nb, &store);
  while canvas.wants_frame() || canvas.page_renders() == 0 {
    oxnote_canvas::render_step_to_rgba(d, q, &mut canvas, &views[0]);
  }
  let renders = canvas.page_renders();
  while canvas.ink_waiting() {
    let before = canvas.geometry_bytes();
    canvas.send_ink(q);
    let sent = canvas.geometry_bytes() - before;
    assert!(sent > 0 && sent <= budget, "{sent} bytes");
  }
  assert!(!canvas.is_loading());
  assert_eq!((canvas.page_renders(), canvas.cpu_shape_bytes()), (renders, 0));
  let sent = canvas.geometry_bytes();
  for v in &views {
    assert!(render_to_rgba(d, q, &mut canvas, v) == render_to_rgba(d, q, &mut whole, v));
  }
  assert_eq!(canvas.geometry_bytes(), sent, "the frames had all they draw");
}

/// Flat-ended highlights (M18-10): first and last letter corners are covered on both WebGPU (storage buffer) and
/// WebGL2 (data texture) paths, zoomed in and out, across all highlighter widths, and marks beside each other neither
/// overlap nor leave a gap.
#[test]
fn flat_end_highlights_cover_first_and_last_letter_both_paths() {
  let Some(gpu) = gpu() else { return };
  let mut limits = gpu.adapter.limits();
  limits.max_storage_buffers_per_shader_stage = 0;
  limits.max_storage_buffer_binding_size = 0;
  let (d_gl, q_gl) = pollster::block_on(gpu.adapter.request_device(&wgpu::DeviceDescriptor {
    required_limits: limits,
    ..Default::default()
  }))
  .expect("webgl-limits llvmpipe device");
  let (d_gpu, q_gpu) = (&gpu.device, &gpu.queue);
  let nb = Notebook::new("t");
  let store = MemoryAssetStore::new();

  let make_flat = |tool: InkTool, color: Color, width: f32, x0: f32, x1: f32, y: f32| Stroke {
    id: StrokeId::new(),
    tool,
    color,
    width,
    fit_to_curve: false,
    flat_ends: true,
    points: vec![InkPoint::new(x0, y), InkPoint::new(x1, y)].into(),
  };

  let yellow = Color::rgb(255, 235, 0);
  let cyan = Color::rgb(0, 220, 255);
  let pink = Color::rgba(255, 0, 128, 128);

  // All highlighter width presets (in pt: 3.5 mm = 9.92, 5.5 mm = 15.59, 8.0 mm = 22.68, plus thin underline 3.0)
  // plus a narrow full-stop mark (width 2.0, height 14.0), two same-colour adjacent marks meeting at a half-pixel
  // boundary (100.375 pt * 4/3 = 133.83 -> at 2x zoom 267.67; 75.375 * 4/3 = 100.5 px exact half-pixel!),
  // two different-colour adjacent marks meeting at 75.375 pt, and a translucent flat-ended pen stroke (exercises
  // the storage-buffer / WebGL2 data-texture `owners` shader path too).
  let mut p = Page::new("");
  let strokes = vec![
    // same-colour adjacent marks meeting at x = 75.375 (100.5 px at 100 % zoom)
    make_flat(InkTool::Highlighter, yellow, 16.0, 20.0, 75.375, 40.0),
    make_flat(InkTool::Highlighter, yellow, 16.0, 75.375, 130.0, 40.0),
    // different-colour adjacent marks meeting at x = 75.375
    make_flat(InkTool::Highlighter, yellow, 16.0, 20.0, 75.375, 70.0),
    make_flat(InkTool::Highlighter, cyan, 16.0, 75.375, 130.0, 70.0),
    // narrow single-glyph / full-stop mark (2.0 wide, 16.0 high)
    make_flat(InkTool::Highlighter, yellow, 16.0, 20.0, 22.0, 100.0),
    // all highlighter width presets
    make_flat(InkTool::Highlighter, yellow, 3.0, 40.0, 130.0, 96.0),
    make_flat(InkTool::Highlighter, yellow, 9.92, 40.0, 130.0, 114.0),
    make_flat(InkTool::Highlighter, yellow, 15.59, 40.0, 130.0, 134.0),
    make_flat(InkTool::Highlighter, yellow, 22.68, 40.0, 130.0, 160.0),
    // translucent flat-ended pen stroke (goes through `shapes` pipeline: WebGPU storage vs WebGL2 data texture)
    make_flat(InkTool::Pen, pink, 12.0, 20.0, 120.0, 190.0),
  ];
  p.blocks
    .push(Block::new(Point::ZERO, BlockContent::Ink(InkContent { strokes })));

  let render = |d: &wgpu::Device, q: &wgpu::Queue, size: (u32, u32), zoom: f32| {
    let mut canvas = Canvas::with_options(
      d,
      q,
      FORMAT,
      CanvasOptions {
        system_fonts: false,
        ..Default::default()
      },
    );
    canvas.set_page(d, q, &p, &nb, &store);
    let v = view(size, zoom, Point::ZERO);
    (render_to_rgba(d, q, &mut canvas, &v), v.px_per_pt())
  };

  for (label, size, zoom) in [
    ("zoomed_in", (480, 640), 2.0f32),
    ("100", (240, 320), 1.0f32),
    ("zoomed_out", (120, 160), 0.5f32),
  ] {
    let (img_gpu, k) = render(d_gpu, q_gpu, size, zoom);
    let (img_gl, _) = render(&d_gl, &q_gl, size, zoom);
    assert_eq!(
      img_gpu, img_gl,
      "{label}: WebGL2 path must match WebGPU path pixel-for-pixel"
    );
    if label == "zoomed_in" {
      check_with("flat_end_highlights", size, &img_gpu, DEFAULT);
    }
    let px = |x: f32, y: f32| -> [u8; 4] {
      let (ix, iy) = ((x * k).floor() as u32, (y * k).floor() as u32);
      let i = ((iy * size.0 + ix) * 4) as usize;
      [img_gpu[i], img_gpu[i + 1], img_gpu[i + 2], img_gpu[i + 3]]
    };
    let is_yellow = |c: [u8; 4]| c[0] > 240 && c[1] > 230 && c[2] < 160;
    let is_cyan = |c: [u8; 4]| c[0] < 160 && c[1] > 230 && c[2] > 240;
    let is_white = |c: [u8; 4]| c[0] > 250 && c[1] > 250 && c[2] > 250;

    // 1. First and last letter corners of the yellow mark [20, 75.375] x [32, 48] are covered; outside is white
    if zoom >= 1.0 {
      let eps = 1.0 / k;
      assert!(is_yellow(px(20.0 + eps, 32.0 + eps)), "{label}: top-left corner");
      assert!(is_yellow(px(20.0 + eps, 48.0 - eps)), "{label}: bottom-left corner");
      assert!(is_white(px(20.0 - 2.0 * eps, 40.0)), "{label}: left of flat edge");
      assert!(is_yellow(px(130.0 - eps, 32.0 + eps)), "{label}: top-right corner");
      assert!(is_yellow(px(130.0 - eps, 48.0 - eps)), "{label}: bottom-right corner");
      assert!(is_white(px(130.0 + 2.0 * eps, 40.0)), "{label}: right of flat edge");
    }

    // 2. Same-colour adjacent marks at y = 40: NO gap along the entire span x in (22..128)
    let row = (40.0 * k).floor() as u32;
    let x_start = (22.0 * k).ceil() as u32;
    let x_end = (128.0 * k).floor() as u32;
    for ix in x_start..x_end {
      let i = ((row * size.0 + ix) * 4) as usize;
      let c = [img_gpu[i], img_gpu[i + 1], img_gpu[i + 2], img_gpu[i + 3]];
      assert!(
        is_yellow(c),
        "{label}: gap at pixel x={ix} between same-colour marks: {c:?}"
      );
    }

    // 3. Different-colour adjacent marks at y = 70: every pixel is either pure yellow or pure cyan (no white/mixed seam)
    let row2 = (70.0 * k).floor() as u32;
    let mut saw_yellow = false;
    let mut saw_cyan = false;
    for ix in x_start..x_end {
      let i = ((row2 * size.0 + ix) * 4) as usize;
      let c = [img_gpu[i], img_gpu[i + 1], img_gpu[i + 2], img_gpu[i + 3]];
      if is_yellow(c) {
        assert!(!saw_cyan, "{label}: yellow after cyan at x={ix}");
        saw_yellow = true;
      } else if is_cyan(c) {
        saw_cyan = true;
      } else {
        panic!("{label}: overlap or gap between yellow and cyan at x={ix}: {c:?}");
      }
    }
    assert!(saw_yellow && saw_cyan, "{label}: both adjacent colours visible");

    // 4. Translucent flat-ended pen stroke at y = 190: corners covered, outside white
    if zoom >= 1.0 {
      let eps = 1.0 / k;
      let c_in = px(20.0 + eps, 184.0 + eps);
      let c_out = px(20.0 - 2.0 * eps, 190.0);
      assert!(c_in[1] < 200, "{label}: pen top-left corner covered: {c_in:?}");
      assert!(is_white(c_out), "{label}: left of pen flat end white: {c_out:?}");
    }
  }
}

/// Highlights that touch leave no seam at any zoom and place, also around one that is narrower than a pixel.
#[test]
fn touching_flat_highlights_leave_no_seam() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let mark = |w: &[f32]| Stroke {
    flat_ends: true,
    ..stroke(
      InkTool::Highlighter,
      Color::rgb(255, 220, 0),
      16.0,
      vec![InkPoint::new(w[0], 40.0), InkPoint::new(w[1], 40.0)],
    )
  };
  let strokes = [10.0f32, 33.3, 41.17, 41.9, 60.05, 77.77, 120.0].windows(2).map(mark);
  let ink = InkContent {
    strokes: strokes.collect(),
  };
  let mut page = Page::new("");
  page.blocks.push(Block::new(Point::ZERO, BlockContent::Ink(ink)));
  let options = CanvasOptions {
    system_fonts: false,
    ..Default::default()
  };
  let mut canvas = Canvas::with_options(d, q, FORMAT, options);
  canvas.set_page(d, q, &page, &Notebook::new("t"), &MemoryAssetStore::new());
  let size = (700, 300);
  for zoom in [0.1f32, 0.33, 0.5, 0.7, 1.0, 1.37, 2.0, 3.3] {
    for step in 0..12 {
      let v = view(size, zoom, Point::new(step as f32 * 0.37, step as f32 * 0.21));
      let img = render_to_rgba(d, q, &mut canvas, &v);
      let px = |x: f32| v.to_px(Point::new(x, 40.0));
      let blue = |x: u32| img[((px(0.0).y as u32 * size.0 + x) * 4 + 2) as usize];
      let (from, to) = (px(10.0).x.ceil() as u32 + 1, px(120.0).x.min(size.0 as f32) as u32 - 1);
      let inside = blue(px(100.0).x as u32);
      for x in from..to {
        assert!(
          blue(x).abs_diff(inside) <= 2,
          "zoom {zoom}, step {step}: seam at pixel {x}"
        );
      }
    }
  }
}

#[test]
fn thin_curve_owners_keep_covered_pixels() {
  let Some(gpu) = gpu() else { return };
  let size = (128, 128);
  for (r, alpha, origin, pixel, knots) in [
    (
      1.4,
      128,
      Point::new(48., 16.),
      (53, 105),
      [
        [48.255875, 16.533318],
        [50.472427, 16.927773],
        [49.687523, 19.24601],
        [51.648956, 19.413544],
      ],
    ),
    (
      0.95,
      255,
      Point::new(0., 8.),
      (50, 78),
      [
        [0.8962631, 9.767738],
        [1.5983353, 10.423347],
        [2.2033691, 9.173279],
        [3.574562, 8.654655],
      ],
    ),
  ] {
    let v = view(size, 24.0, origin);
    let points = knots.map(|[x, y]| InkPoint::new(x, y)).to_vec();
    let s = curved(stroke(
      InkTool::Pen,
      Color::rgba(0, 0, 0, alpha),
      2. * r / v.px_per_pt(),
      points,
    ));
    let p = page(vec![Block::new(
      Point::ZERO,
      BlockContent::Ink(InkContent { strokes: vec![s] }),
    )]);
    let rgba = render_mode(&gpu, &p, &Notebook::new("t"), &MemoryAssetStore::new(), v, true);
    let ink = 255 - rgba[(pixel.0 + 128 * pixel.1) * 4];
    assert!(ink >= alpha / 2, "ink={ink} r={r}");
  }
}

#[test]
fn pause_dot_does_not_hide_the_following_segment() {
  let Some(gpu) = gpu() else { return };
  let v = view((240, 64), 1.5, Point::ZERO);
  let points = [10., 10., 100.].map(|x| InkPoint::new(x, 10.)).to_vec();
  let s = stroke(InkTool::Pen, Color::rgba(0, 0, 0, 128), 2., points);
  let p = page(vec![Block::new(
    Point::ZERO,
    BlockContent::Ink(InkContent { strokes: vec![s] }),
  )]);
  let rgba = render_mode(&gpu, &p, &Notebook::new("t"), &MemoryAssetStore::new(), v, true);
  assert!(rgba[(20 * 240 + 110) * 4] < 160);
}

#[test]
fn flat_marks_beside_curves_match_on_texture_and_buffer() {
  let Some(gpu) = gpu() else { return };
  let mut limits = gpu.adapter.limits();
  limits.max_storage_buffers_per_shader_stage = 0;
  limits.max_storage_buffer_binding_size = 0;
  let (device, queue) = pollster::block_on(gpu.adapter.request_device(&wgpu::DeviceDescriptor {
    required_limits: limits,
    ..Default::default()
  }))
  .unwrap();
  let draw = |d: &wgpu::Device, q: &wgpu::Queue, flat_flag, curve_flag| {
    let line = |x, flat_ends, fit_to_curve| Stroke {
      flat_ends,
      fit_to_curve,
      ..stroke(
        InkTool::Pen,
        Color::rgba(30, 50, 100, 145),
        3.,
        vec![
          InkPoint::new(x, 15.),
          InkPoint::new(x + 10., 4.),
          InkPoint::new(x + 20., 15.),
        ],
      )
    };
    let strokes = vec![line(4., true, flat_flag), line(32., false, curve_flag)];
    let p = page(vec![Block::new(Point::ZERO, BlockContent::Ink(InkContent { strokes }))]);
    let mut canvas = Canvas::with_options(
      d,
      q,
      FORMAT,
      CanvasOptions {
        system_fonts: false,
        force_curves: true,
        ..Default::default()
      },
    );
    canvas.set_page(d, q, &p, &Notebook::new("t"), &MemoryAssetStore::new());
    render_to_rgba(d, q, &mut canvas, &view((460, 160), 6., Point::ZERO))
  };
  let reference = draw(&gpu.device, &gpu.queue, false, true);
  assert!(reference == draw(&device, &queue, true, true));
  assert!(reference != draw(&device, &queue, true, false));
}

/// Ink of a fast finger while it writes: curves, the same as if drawn at once whatever changed since the last sample
/// (also predicted ones taken back, another stroke, a snapped shape), with storage buffers and textures, and the same as
/// the stored stroke after the lift.
#[test]
fn wet_curves_grow_and_stay_at_the_lift() {
  let Some(gpu) = gpu() else { return };
  let mut limits = gpu.adapter.limits();
  limits.max_storage_buffers_per_shader_stage = 0;
  limits.max_storage_buffer_binding_size = 0;
  let textures = pollster::block_on(gpu.adapter.request_device(&wgpu::DeviceDescriptor {
    required_limits: limits,
    ..Default::default()
  }))
  .unwrap();
  let mut finger = oxnote_ink::StrokeBuilder::new(oxnote_ink::InkStyle::pen(), oxnote_ink::PointerKind::Pen);
  let samples = (0..60).map(|i| {
    let t = i as f32 * 0.45;
    oxnote_ink::Sample::new(14.0 + t * 3.2 + 9.0 * t.cos(), 30.0 + 20.0 * t.sin(), i * 16)
  });
  finger.push(&samples.collect::<Vec<_>>());
  let (points, stored) = (finger.wet().points.clone(), finger.finish(StrokeId::new()).unwrap());
  let nb = Notebook::new("t");
  let store = MemoryAssetStore::new();
  let v = view((480, 260), 3.0, Point::ZERO);
  let empty = page(vec![]);
  for color in [Color::BLACK, Color::rgba(0, 0, 0, 128)] {
    let wet = |n: usize, curved: bool| Stroke {
      fit_to_curve: curved,
      ..stroke(InkTool::Pen, color, 1.0, points[..n].to_vec())
    };
    for (d, q) in [(&gpu.device, &gpu.queue), (&textures.0, &textures.1)] {
      let canvas = |p: &Page| {
        let options = CanvasOptions {
          system_fonts: false,
          force_curves: true,
          ..Default::default()
        };
        let mut c = Canvas::with_options(d, q, FORMAT, options);
        c.set_page(d, q, p, &nb, &store);
        c
      };
      let mut live = canvas(&empty);
      let mut last = Vec::new();
      for (n, curved) in [
        (1, true),
        (2, true),
        (3, true),
        (20, true),
        (21, true),
        (18, true),
        (30, false),
        (60, true),
      ] {
        live.set_wet(d, q, &[wet(n, curved)]);
        last = render_to_rgba(d, q, &mut live, &v);
        let mut fresh = canvas(&empty);
        fresh.set_wet(d, q, &[wet(n, curved)]);
        assert!(last == render_to_rgba(d, q, &mut fresh, &v), "{n} points");
      }
      let dry = Stroke {
        color,
        width: 1.0,
        ..stored.clone()
      };
      let ink = InkContent { strokes: vec![dry] };
      let p = page(vec![Block::new(Point::ZERO, BlockContent::Ink(ink))]);
      let dry = render_to_rgba(d, q, &mut canvas(&p), &v);
      // 0.1 pt are 0.4 pixels here
      let off = last.iter().zip(&dry).filter(|(a, b)| a.abs_diff(**b) > 110).count();
      assert!(off == 0, "{off} channels jump at the lift");
      live.set_wet(d, q, &[wet(60, false)]);
      let lines = render_to_rgba(d, q, &mut live, &v);
      let off = lines.iter().zip(&dry).filter(|(a, b)| a.abs_diff(**b) > 110).count();
      assert!(off > 500, "as lines only {off} channels differ");
    }
  }
}

/// A device whose fragment shaders cannot read storage buffers, as WebGL2 has none.
fn without_storage(gpu: &Gpu) -> (wgpu::Device, wgpu::Queue) {
  let mut limits = gpu.adapter.limits();
  limits.max_storage_buffers_per_shader_stage = 0;
  limits.max_storage_buffer_binding_size = 0;
  let request = gpu.adapter.request_device(&wgpu::DeviceDescriptor {
    required_limits: limits,
    ..Default::default()
  });
  pollster::block_on(request).expect("device")
}

/// Bends so far from its chord that no view draws it straight.
fn wide_curve(top: f32) -> Stroke {
  let points = [(5.0, top), (25.0, top + 18.0), (45.0, top)];
  Stroke {
    fit_to_curve: true,
    ..stroke(
      InkTool::Pen,
      Color::BLACK,
      1.0,
      points.map(|(x, y)| InkPoint::new(x, y)).into(),
    )
  }
}

/// Canvases that show `s` as the page, as strokes added to it, lifted, and in progress; then one that draws it with the
/// code for bends at every zoom, for the wide curve below `top`.
fn five_ways(d: &wgpu::Device, q: &wgpu::Queue, s: &Stroke, top: f32) -> [Canvas; 5] {
  let (nb, store) = (Notebook::new("t"), MemoryAssetStore::new());
  let canvas = |strokes: Vec<Stroke>| {
    let options = CanvasOptions {
      system_fonts: false,
      force_curves: true,
      ..Default::default()
    };
    let mut c = Canvas::with_options(d, q, FORMAT, options);
    c.finish_late(d);
    let ink = Block::new(Point::ZERO, BlockContent::Ink(InkContent { strokes }));
    let id = ink.id;
    c.set_page(d, q, &page(vec![ink]), &nb, &store);
    (c, id)
  };
  let one = || vec![s.clone()];
  let (page, _) = canvas(one());
  let (mut added, id) = canvas(vec![]);
  added.add_strokes(d, q, id, Point::ZERO, &one());
  let (mut lifted, id) = canvas(one());
  lifted.lift(d, q, &[(id, Point::ZERO, s.clone())]);
  let (mut wet, _) = canvas(vec![]);
  wet.set_wet(d, q, &one());
  [page, added, lifted, wet, canvas(vec![s.clone(), wide_curve(top)]).0]
}

/// Ink is drawn without the code for bends where none shows, and nothing jumps where that begins, at any zoom: on the
/// page, added to it, lifted and in progress.
#[test]
fn curves_without_visible_bends_look_the_same() {
  let Some(gpu) = gpu() else { return };
  let textures = without_storage(&gpu);
  let points = |pressure: bool| {
    let at = |i: u32| {
      let t = i as f32 * 0.35;
      InkPoint {
        pressure: pressure.then_some(0.5 + 0.5 * (t * 2.0).sin()),
        ..InkPoint::new(20.0 + t * 3.0 + 8.0 * t.cos(), 20.0 + 8.0 * t.sin())
      }
    };
    (0..24).map(at).collect::<Vec<_>>()
  };
  let see_through = Color::rgba(0, 0, 0, 128);
  let strokes = [
    (Color::BLACK, 1.0, false),
    (see_through, 1.0, false),
    (see_through, 0.3, true),
    (see_through, 5.0, true),
  ];
  for (d, q) in [(&gpu.device, &gpu.queue), (&textures.0, &textures.1)] {
    for (color, width, pressure) in strokes {
      let mut s = Stroke {
        fit_to_curve: true,
        ..stroke(InkTool::Pen, color, width, points(pressure))
      };
      // Compare all five paths at the positions the wet curve actually displays.
      s.canonicalize();
      let mut off = 0.0f32;
      s.pieces(|p| off = off.max(0.5 * p.bend[0].hypot(p.bend[1])));
      let [ways @ .., full] = &mut five_ways(d, q, &s, 42.0);
      let near = (15..=45).map(|i| i as f32 * 0.01 / off);
      for k in near.chain([8.0 * 96.0 / 72.0]) {
        let v = view((320, 200), k * 72.0 / 96.0, Point::ZERO);
        // above the wide curve
        let to = ((38.0 * k) as usize * 320 * 4).min(320 * 200 * 4);
        let full = render_to_rgba(d, q, full, &v);
        assert!(full[..to].iter().any(|c| *c < 200));
        for (way, name) in ways.iter_mut().zip(["page", "added", "lifted", "wet"]) {
          let drawn = render_to_rgba(d, q, way, &v);
          let pairs = drawn[..to].iter().zip(&full[..to]);
          let most = pairs.map(|(a, b)| a.abs_diff(*b)).max().unwrap();
          let far = off * k;
          assert!(
            most <= 2,
            "{name}, width {width}, bends {far:.2} px: a channel differs by {most}"
          );
        }
      }
    }
  }
}

/// The pen rests at the end of a line and is pressed harder: its widest place is drawn with and without the code for
/// bends, and by software.
#[test]
fn a_pause_is_drawn_as_wide_as_the_pen_got() {
  let Some(gpu) = gpu() else { return };
  let textures = without_storage(&gpu);
  let points = [(10.0, 0.0), (40.0, 0.0), (40.0, 1.0)].map(|(x, p)| InkPoint {
    pressure: Some(p),
    ..InkPoint::new(x, 30.0)
  });
  let s = Stroke {
    fit_to_curve: true,
    ..stroke(InkTool::Pen, Color::rgba(0, 0, 0, 128), 8.0, points.into())
  };
  let v = view((160, 100), 1.0, Point::ZERO);
  let k = v.px_per_pt();
  // 5 pt right of the pause, which is 14 pt wide
  let at = ((30.0 * k) as usize * 160 + (45.0 * k) as usize) * 4;
  for (d, q) in [(&gpu.device, &gpu.queue), (&textures.0, &textures.1)] {
    let shades = five_ways(d, q, &s, 50.0).map(|mut c| render_to_rgba(d, q, &mut c, &v)[at]);
    assert!(shades.iter().all(|c| c.abs_diff(127) <= 2), "{shades:?}");
  }
  let (nb, store) = (Notebook::new("t"), MemoryAssetStore::new());
  let p = page(vec![Block::new(
    Point::ZERO,
    BlockContent::Ink(InkContent { strokes: vec![s] }),
  )]);
  assert!(render(&gpu, &p, &nb, &store, v)[at].abs_diff(127) <= 2);
}

/// An old selection asks for no more marks: neither once its text box is closed nor on another page.
#[test]
fn marks_of_a_selection_end_with_it() {
  let Some(gpu) = gpu() else { return };
  let (d, q) = (&gpu.device, &gpu.queue);
  let (nb, store) = (Notebook::new("t"), MemoryAssetStore::new());
  let pages = [0, 1].map(|_| {
    page(vec![text_block(
      10.0,
      10.0,
      200.0,
      vec![TextItem::Paragraph(para(vec![TextRun::plain("one two")]))],
    )])
  });
  let near = view((160, 100), 1.0, Point::ZERO);
  let far = view((160, 100), 1.0, Point::new(0.0, 5000.0));
  let mut canvas = Canvas::new(d, q, wgpu::TextureFormat::Rgba8Unorm);
  let marked = |canvas: &mut Canvas| {
    canvas.set_page(d, q, &pages[0], &nb, &store);
    let text = (pages[0].blocks[0].id, (0, 3), Some((0, 0)));
    assert_eq!(canvas.text_marks(Some(text), &near).len(), 1);
    assert!(!canvas.text_marks_end(&near));
    assert!(canvas.text_marks_end(&far));
  };
  marked(&mut canvas);
  canvas.set_page(d, q, &pages[0], &nb, &store);
  assert!(canvas.text_marks_end(&far), "the same page, laid out again");
  canvas.set_page(d, q, &pages[1], &nb, &store);
  assert!(!canvas.text_marks_end(&far), "another page");
  marked(&mut canvas);
  canvas.clear_page();
  assert!(!canvas.text_marks_end(&far), "no page");
  marked(&mut canvas);
  assert!(canvas.text_marks(None, &near).is_empty());
  assert!(!canvas.text_marks_end(&far), "the box is closed");
}
