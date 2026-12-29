//! oxnote desktop viewer (M3): browse a notebook and see its pages on the wgpu canvas.
// without a GUI the app modules are only compiled and unit-tested
#![cfg_attr(not(gui), allow(dead_code))]

#[cfg(gui)]
mod app;
#[cfg_attr(not(gui), allow(dead_code))]
mod clock;
#[cfg_attr(not(gui), allow(dead_code))]
mod consent;
// the app runs the commands; without a GUI only the protocol and the listener are built and tested
#[cfg_attr(not(gui), allow(dead_code))]
mod automation;
#[cfg(gui)]
mod gpu;
#[cfg_attr(not(gui), allow(dead_code))]
mod header_date;
#[cfg(gui)]
mod host;
#[cfg_attr(not(gui), allow(dead_code))]
mod hover;
#[cfg_attr(not(gui), allow(dead_code))]
mod image_worker;
mod language;
mod load;
#[cfg_attr(not(gui), allow(dead_code))]
mod mem;
#[cfg(gui)]
mod pdf_tiles;
// the queue is fed by the Windows child window only; `PenEvent` also comes from the automation channel
#[cfg_attr(not(windows), allow(dead_code))]
mod pen;
#[cfg_attr(not(gui), allow(dead_code))]
mod refresh;
#[cfg_attr(not(gui), allow(dead_code))]
mod rest;
#[cfg_attr(not(gui), allow(dead_code))]
mod settings;
mod stats;
mod sync_panel;
#[cfg_attr(not(windows), allow(dead_code))]
mod tickets;
mod tip_cursor;
#[cfg_attr(not(gui), allow(dead_code))]
mod trace;
mod tree;
mod view;

const USAGE: &str = "usage: oxnote-desktop [--readback] [--largest] [--bench] [--pen] [--automation INFO_FILE] [PATH]

PATH is a notebook folder (.oxnote) or a OneNote .one/.onetoc2 file or folder, imported in memory.
  --readback  render offscreen and copy into the window (default on Windows: a child window surface)
  --largest   open the page with the most ink
  --bench     measure page switches and pan/zoom frames on the largest page, print them and quit
  --pen       start with the pen tool (pen input latency runs)
  --automation INFO_FILE
              let tests drive the app over loopback TCP; port and token go to the new file INFO_FILE
  --version   print version, commit and build profile

OXNOTE_TRACE=FILE writes the timing of every frame to FILE (JSON lines, no note content).";

/// `oxnote <describe()>`, the same line as `oxnote --version`.
fn version_line() -> String {
  format!("oxnote {}", oxnote_buildinfo::describe())
}

/// The window title always ends with the build, so a stale build is obvious; without a notebook it is the build
/// alone, which already starts with `oxnote`.
fn window_title(notebook: Option<&str>) -> String {
  let build = oxnote_buildinfo::title_suffix();
  match notebook {
    Some(name) => format!("{name} - oxnote · {build}"),
    None => build,
  }
}

/// Writes a synthetic ink notebook folder with `strokes` strokes at `dir`.
fn write_synthetic_notebook(dir: &std::path::Path, strokes: usize) -> anyhow::Result<()> {
  let mut nb = oxnote_core::Notebook::new("Synthetic large");
  nb.entries
    .push(oxnote_core::SectionEntry::Section(oxnote_core::Section {
      id: oxnote_core::SectionId::new(),
      name: "Synthetic".into(),
      color: None,
      pages: vec![oxnote_core::synthetic::ink_page(strokes)],
    }));
  let mut store = oxnote_store::Store::create(oxnote_store::FsStorage::new(dir), nb.id, uuid::Uuid::new_v4())?;
  store.apply(oxnote_store::into_ops(nb), 0)?;
  Ok(())
}

/// Encodes a deterministic low-entropy RGBA PNG with 4 horizontal bands; fast in debug mode and unique per `seed`.
fn synthetic_png(w: u32, h: u32, seed: u8, transparent_band: bool) -> anyhow::Result<Vec<u8>> {
  use image::ImageEncoder;
  use image::codecs::png::{CompressionType, FilterType, PngEncoder};

  let mut rgba = vec![0u8; w as usize * h as usize * 4];
  let bands = [
    [seed.wrapping_mul(37).wrapping_add(40), 90, 160, 255],
    [220, seed.wrapping_mul(53).wrapping_add(30), 80, 255],
    [
      60,
      170,
      seed.wrapping_mul(71).wrapping_add(50),
      if transparent_band { 160 } else { 255 },
    ],
    [240, 240, 245, 255],
  ];
  let band_h = (h as usize / 4).max(1);
  let row_bytes = w as usize * 4;
  for (bi, px) in bands.iter().enumerate() {
    let y0 = bi * band_h;
    let y1 = if bi == 3 {
      h as usize
    } else {
      ((bi + 1) * band_h).min(h as usize)
    };
    if y0 >= y1 {
      continue;
    }
    let mut row = Vec::with_capacity(row_bytes);
    for _ in 0..w {
      row.extend_from_slice(px);
    }
    for y in y0..y1 {
      rgba[y * row_bytes..(y + 1) * row_bytes].copy_from_slice(&row);
    }
  }
  let mut out = Vec::new();
  PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::NoFilter).write_image(
    &rgba,
    w,
    h,
    image::ExtendedColorType::Rgba8,
  )?;
  Ok(out)
}

/// Writes a synthetic multi-page notebook (ink, images, PDF pages with previews) at `dir`.
fn write_synthetic_memory_notebook(dir: &std::path::Path, full: bool) -> anyhow::Result<()> {
  use oxnote_core::{
    Block, BlockContent, ImageContent, Notebook, Page, PdfDocument, PdfPageContent, Point, Section, SectionEntry,
    SectionId, Size,
  };

  let mut nb = Notebook::new(if full {
    "Synthetic memory full"
  } else {
    "Synthetic memory"
  });
  let mut store = oxnote_store::Store::create(oxnote_store::FsStorage::new(dir), nb.id, uuid::Uuid::new_v4())?;

  let mut seed: u8 = 1;
  let mut add_png = |nb: &mut Notebook,
                     store: &mut oxnote_store::Store<oxnote_store::FsStorage>,
                     w: u32,
                     h: u32,
                     alpha: bool|
   -> anyhow::Result<oxnote_core::AssetId> {
    let bytes = synthetic_png(w, h, seed, alpha)?;
    seed = seed.wrapping_add(1);
    let hash = store.put_asset(&bytes)?;
    Ok(nb.add_asset(hash, bytes.len() as u64, "image/png".into(), None))
  };

  // Section 1: ink pages + one large/huge ink page
  let (ink_pages_count, ink_strokes, huge_strokes, huge_images, img_w, img_h) = if full {
    (18usize, 300usize, 10_000usize, 4usize, 1600u32, 1200u32)
  } else {
    (8, 80, 1_500, 0, 800, 600)
  };
  let mut ink_section_pages = Vec::with_capacity(ink_pages_count + 1);
  for i in 0..ink_pages_count {
    let mut page = oxnote_core::synthetic::ink_page(ink_strokes);
    page.title = format!("Ink page {}", i + 1);
    ink_section_pages.push(page);
  }
  let mut huge = oxnote_core::synthetic::ink_page(huge_strokes);
  huge.title = "Large ink page".into();
  for k in 0..huge_images {
    let asset = add_png(&mut nb, &mut store, img_w, img_h, k % 2 == 1)?;
    huge.blocks.push(Block::new(
      Point::new(40.0, 100.0 + k as f32 * 520.0),
      BlockContent::Image(ImageContent {
        asset: Some(asset),
        size: Some(Size::new(600.0, 450.0)),
        ..Default::default()
      }),
    ));
  }
  ink_section_pages.push(huge);
  nb.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "Ink Notes".into(),
    color: None,
    pages: ink_section_pages,
  }));

  // Section 2: image pages + PDF pages with previews
  let (img_pages_count, imgs_per_page, pdf_pages_count, pdf_blocks_per_page, prev_w, prev_h) = if full {
    (3usize, 6usize, 2usize, 6usize, 1200u32, 1600u32)
  } else {
    (2, 4, 1, 4, 600, 800)
  };
  let mut media_pages = Vec::with_capacity(img_pages_count + pdf_pages_count);
  for p in 0..img_pages_count {
    let mut page = Page::new(format!("Images {}", p + 1));
    for k in 0..imgs_per_page {
      let asset = add_png(&mut nb, &mut store, img_w, img_h, (p + k) % 2 == 1)?;
      page.blocks.push(Block::new(
        Point::new(36.0, 96.0 + k as f32 * 480.0),
        BlockContent::Image(ImageContent {
          asset: Some(asset),
          size: Some(Size::new(600.0, 450.0)),
          ..Default::default()
        }),
      ));
    }
    media_pages.push(page);
  }

  let total_pdf_blocks = (pdf_pages_count * pdf_blocks_per_page) as u32;
  let pdf_bytes = if full {
    oxnote_pdf::testpdf::lecture_v1()
  } else {
    let test_pages: Vec<_> = (0..total_pdf_blocks)
      .map(|i| {
        let lines = vec![
          format!("Synthetic PDF page {}", i + 1),
          oxnote_pdf::testpdf::words(100 + u64::from(i), 12).join(" "),
        ];
        oxnote_pdf::testpdf::TestPage::a4(oxnote_pdf::testpdf::text_lines("F1", &lines, 72.0, 770.0, 14.0))
      })
      .collect();
    oxnote_pdf::testpdf::build(&test_pages)
  };
  let pdf_hash = store.put_asset(&pdf_bytes)?;
  let pdf_asset = nb.add_asset(
    pdf_hash,
    pdf_bytes.len() as u64,
    "application/pdf".into(),
    Some("lecture.pdf".into()),
  );
  let mut doc = PdfDocument::new(pdf_asset, total_pdf_blocks);
  doc.title = Some("Synthetic lecture".into());
  for p in &mut doc.pages {
    p.size = Some(Size::new(595.0, 842.0));
  }
  let page_refs: Vec<_> = (0..total_pdf_blocks)
    .map(|i| doc.page_ref(i).expect("pdf page ref"))
    .collect();
  nb.documents.push(doc);

  let mut pdf_idx = 0usize;
  for p in 0..pdf_pages_count {
    let mut page = Page::new(format!("PDF {}", p + 1));
    for k in 0..pdf_blocks_per_page {
      let preview = add_png(&mut nb, &mut store, prev_w, prev_h, false)?;
      page.blocks.push(Block::new(
        Point::new(36.0, 96.0 + k as f32 * 860.0),
        BlockContent::PdfPage(PdfPageContent {
          page: page_refs[pdf_idx],
          size: Some(Size::new(595.0, 842.0)),
          preview: Some(preview),
          text: None,
        }),
      ));
      pdf_idx += 1;
    }
    media_pages.push(page);
  }

  nb.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "Media and PDFs".into(),
    color: None,
    pages: media_pages,
  }));

  store.apply(oxnote_store::into_ops(nb), 0)?;
  Ok(())
}

/// Handles hidden test/bench commands shared by the GUI and stub builds; returns true if handled.
fn handle_common_args() -> bool {
  let mut args = std::env::args_os().skip(1);
  while let Some(arg) = args.next() {
    if arg == "--synthetic-large-notebook" {
      let Some(dir) = args.next() else {
        eprintln!("--synthetic-large-notebook needs a target directory");
        std::process::exit(2);
      };
      let dir = std::path::PathBuf::from(dir);
      if let Err(e) = write_synthetic_notebook(&dir, oxnote_core::synthetic::LARGE_STROKES) {
        eprintln!("--synthetic-large-notebook: {}: {e}", dir.display());
        std::process::exit(1);
      }
      return true;
    }
    if arg == "--synthetic-memory-notebook" || arg == "--synthetic-memory-notebook-small" {
      let full = arg == "--synthetic-memory-notebook";
      let flag = arg.to_string_lossy();
      let Some(dir) = args.next() else {
        eprintln!("{flag} needs a target directory");
        std::process::exit(2);
      };
      let dir = std::path::PathBuf::from(dir);
      if let Err(e) = write_synthetic_memory_notebook(&dir, full) {
        eprintln!("{flag}: {}: {e}", dir.display());
        std::process::exit(1);
      }
      return true;
    }
  }
  false
}

fn main() {
  if handle_common_args() {
    return;
  }
  run_main();
}

#[cfg(gui)]
fn run_main() {
  let mut opts = app::Options {
    path: None,
    readback: false,
    largest: false,
    bench: false,
    pen: false,
    started: std::time::Instant::now(),
    automation: None,
  };
  let mut info_file = None;
  let mut args = std::env::args_os().skip(1);
  while let Some(arg) = args.next() {
    match arg.to_str() {
      Some("--readback") => opts.readback = true,
      Some("--largest") => opts.largest = true,
      Some("--bench") => opts.bench = true,
      Some("--pen") => opts.pen = true,
      Some("--automation") => match args.next() {
        Some(path) => info_file = Some(std::path::PathBuf::from(path)),
        None => {
          eprintln!("--automation needs the path of the info file\n{USAGE}");
          std::process::exit(2);
        }
      },
      Some("-V" | "--version") => {
        println!("{}", version_line());
        return;
      }
      Some("-h" | "--help") => {
        println!("{USAGE}");
        return;
      }
      Some(a) if a.starts_with("--") => {
        eprintln!("unknown option {a}\n{USAGE}");
        std::process::exit(2);
      }
      _ => opts.path = Some(arg.into()),
    }
  }
  if let Some(path) = info_file {
    match automation::server::Server::start(&path) {
      Ok(channel) => {
        eprintln!("automation: listening on {}", channel.0.local_addr());
        opts.automation = Some(channel);
      }
      Err(e) => {
        eprintln!("automation: {}: {e}", path.display());
        std::process::exit(1);
      }
    }
  }
  if let Some(path) = std::env::var_os(trace::ENV)
    && let Err(e) = trace::start(path.as_ref())
  {
    eprintln!("{}: {}: {e}", trace::ENV, path.display());
    std::process::exit(1);
  }
  app::run(opts);
  #[cfg(target_os = "linux")]
  end_process();
}

/// Ends the process without exit handlers. GPUI frees its OpenGL context on a thread of its own, which can still run now;
/// Mesa's exit handler waits for the same driver threads as that one, and both can wait forever. Everything is saved and
/// joined by the time the app has quit.
#[cfg(target_os = "linux")]
#[cfg_attr(not(gui), allow(dead_code))]
#[allow(unsafe_code)]
fn end_process() -> ! {
  unsafe extern "C" {
    safe fn _exit(status: std::ffi::c_int) -> !;
  }
  use std::io::Write;
  let _ = std::io::stdout().flush();
  _exit(0)
}

#[cfg(not(gui))]
fn run_main() {
  if std::env::args().skip(1).any(|a| a == "--version" || a == "-V") {
    println!("{}", version_line());
    return;
  }
  eprintln!("oxnote-desktop was built without a GUI; on Linux build it with `--features linux-gui`.\n{USAGE}");
  std::process::exit(1);
}

#[cfg(test)]
mod tests {
  use super::*;

  /// Runs itself again as the app that quits, with an exit handler that never comes back.
  #[test]
  #[cfg(target_os = "linux")]
  #[allow(unsafe_code)]
  fn a_quit_does_not_wait_for_exit_handlers() {
    use std::time::{Duration, Instant};
    const CHILD: &str = "OXNOTE_TEST_END_PROCESS";
    unsafe extern "C" {
      safe fn atexit(handler: extern "C" fn()) -> std::ffi::c_int;
    }
    extern "C" fn stuck() {
      std::thread::sleep(Duration::from_secs(600));
    }
    if std::env::var_os(CHILD).is_some() {
      assert_eq!(atexit(stuck), 0);
      end_process();
    }
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
      .args(["--exact", "tests::a_quit_does_not_wait_for_exit_handlers"])
      .env(CHILD, "1")
      .spawn()
      .unwrap();
    let start = Instant::now();
    let status = loop {
      if let Some(status) = child.try_wait().unwrap() {
        break status;
      }
      if start.elapsed() > Duration::from_secs(20) {
        child.kill().unwrap();
        child.wait().unwrap();
        panic!("the process did not end");
      }
      std::thread::sleep(Duration::from_millis(20));
    };
    assert!(status.success(), "{status}");
  }

  #[test]
  fn title_ends_with_build() {
    let suffix = oxnote_buildinfo::title_suffix();
    assert_eq!(window_title(None), suffix);
    assert_eq!(window_title(None).matches("oxnote").count(), 1);
    assert_eq!(window_title(Some("Notes")), format!("Notes - oxnote \u{b7} {suffix}"));
  }

  #[test]
  fn version_line_matches_cli() {
    assert_eq!(version_line(), format!("oxnote {}", oxnote_buildinfo::describe()));
  }

  #[test]
  fn synthetic_notebook_writes_folder() {
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
      fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
      }
    }
    let dir = Cleanup(std::env::temp_dir().join(format!("oxnote-synth-test-{}", uuid::Uuid::new_v4().simple())));
    write_synthetic_notebook(&dir.0, 25).unwrap();
    let store = oxnote_store::Store::open(oxnote_store::FsStorage::new(&dir.0), uuid::Uuid::new_v4()).unwrap();
    let count: usize = store.index().pages().map(|p| p.counts.strokes).sum();
    assert_eq!(count, 25);
  }

  #[test]
  fn synthetic_memory_notebook_has_expected_counts() {
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
      fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
      }
    }
    let dir = Cleanup(std::env::temp_dir().join(format!("oxnote-mem-test-{}", uuid::Uuid::new_v4().simple())));
    write_synthetic_memory_notebook(&dir.0, false).unwrap();
    let mut store = oxnote_store::Store::open(oxnote_store::FsStorage::new(&dir.0), uuid::Uuid::new_v4()).unwrap();
    let index = store.index();
    assert_eq!(index.entries.len(), 2, "two sections");
    let ids: Vec<_> = index.pages().map(|p| p.id).collect();
    let pages: Vec<_> = ids.iter().map(|id| store.page(*id).unwrap().unwrap()).collect();
    assert_eq!(pages.len(), 12, "12 pages in compact mode");
    let max_strokes = pages.iter().map(|p| p.block_counts().strokes).max().unwrap_or(0);
    assert_eq!(max_strokes, 1_500, "one 1,500-stroke page");
    let images: usize = pages.iter().map(|p| p.block_counts().image).sum();
    assert_eq!(images, 8, "8 image blocks across 2 image pages");
    let pdf_pages: usize = pages.iter().map(|p| p.block_counts().pdf_page).sum();
    assert_eq!(pdf_pages, 4, "4 PDF page blocks");
    let previews: usize = pages
      .iter()
      .flat_map(|p| p.blocks.iter())
      .filter(|b| matches!(&b.content, oxnote_core::BlockContent::PdfPage(p) if p.preview.is_some()))
      .count();
    assert_eq!(previews, 4, "every PDF page block carries a preview image");
  }
}
