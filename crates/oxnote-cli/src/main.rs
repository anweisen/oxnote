mod device;
mod edit;
mod probe;
mod render;
mod source;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use oxnote_core::{AssetStore, BlockCounts, IndexEntry, NotebookIndex};
use oxnote_export::{Format, Selection};
use oxnote_import_one::import_path;
use oxnote_store::{FsStorage, Store, into_ops, notebook_id_in};
use uuid::Uuid;

/// clap wants a `&'static str` without its `string` feature.
fn build_version() -> &'static str {
  static VERSION: std::sync::OnceLock<String> = std::sync::OnceLock::new();
  VERSION.get_or_init(oxnote_buildinfo::describe)
}

#[derive(Parser)]
#[command(
  name = "oxnote",
  version = build_version(),
  about = "Import, inspect, convert and render notebooks with oxnote"
)]
struct Cli {
  #[command(subcommand)]
  command: Command,
  /// Neither read nor write snapshots in the snapshot cache (opening then replays every log).
  #[arg(long, global = true)]
  no_cache: bool,
}

#[derive(Subcommand)]
enum Command {
  /// Print the notebook / section / page tree with block counts.
  Info {
    /// A .onetoc2 notebook, a .one section, a directory containing them, or an oxnote notebook folder.
    path: PathBuf,
    /// Also list every import warning.
    #[arg(long)]
    warnings: bool,
  },
  /// Convert to JSON (the oxnote model), Markdown or HTML.
  Convert {
    path: PathBuf,
    #[arg(long, value_enum)]
    to: To,
    /// Output directory (created if missing).
    #[arg(long)]
    out: PathBuf,
  },
  /// Print a reader-neutral JSON summary for the OneNote test harness (tools/onenote-harness).
  Probe { path: PathBuf },
  /// Import a OneNote notebook or section into a new oxnote notebook folder.
  Import {
    /// A .onetoc2 notebook, a .one section, or a directory containing them.
    source: PathBuf,
    /// The notebook folder to create, e.g. `Physics.oxnote`; must not exist or be empty.
    out: PathBuf,
    /// Device id to write as; default: the one in the config directory, created on first use.
    #[arg(long)]
    device: Option<Uuid>,
  },
  /// Place the pages of a PDF on a page of an oxnote notebook folder, stacked downwards (one undo step in the app).
  InsertPdf {
    /// The oxnote notebook folder.
    notebook: PathBuf,
    pdf: PathBuf,
    /// Page number (1-based, in `info` order) or title.
    #[arg(long)]
    page: String,
    /// Top-left corner of the first PDF page, in points: `x,y`.
    #[arg(long, default_value = "36,36", value_parser = parse_point)]
    at: oxnote_core::Point,
    /// Device id to write as; default: the one in the config directory.
    #[arg(long)]
    device: Option<Uuid>,
  },
  /// Show what a notebook folder is missing or still syncing: per-device progress, gaps, unreadable files, assets.
  Status {
    /// The oxnote notebook folder.
    path: PathBuf,
  },
  /// Render one page to a PNG with the GPU canvas (headless; needs a GPU or a software rasterizer).
  Render {
    /// Anything `info` reads: a OneNote file or folder, or an oxnote notebook folder.
    input: PathBuf,
    /// Page number (1-based, in `info` order) or title.
    #[arg(long)]
    page: String,
    #[arg(long)]
    out: PathBuf,
    /// 1 = 96 dpi.
    #[arg(long, default_value_t = 1.0)]
    zoom: f32,
    /// Margin around the content in points.
    #[arg(long, default_value_t = render::DEFAULT_MARGIN)]
    margin: f32,
    /// Only the bundled font, no installed fonts: the same output on every machine.
    #[arg(long)]
    bundled_font: bool,
  },
}

#[derive(Clone, Copy, ValueEnum)]
enum To {
  Json,
  Md,
  Html,
}

fn main() -> ExitCode {
  match run(Cli::parse()) {
    Ok(()) => ExitCode::SUCCESS,
    Err(e) => {
      eprintln!("error: {e:#}");
      ExitCode::FAILURE
    }
  }
}

fn run(cli: Cli) -> Result<()> {
  let cache = !cli.no_cache;
  match cli.command {
    Command::Info { path, warnings } => {
      let opened = source::load(&path, cache)?;
      let index = opened.index();
      let found = opened.warnings();
      print_tree(&index);
      println!(
        "\n{} assets, {} PDF documents, {} warnings",
        index.assets.len(),
        index.documents.len(),
        found.len()
      );
      if warnings {
        for w in &found {
          println!("  warning: {w}");
        }
      } else if !found.is_empty() {
        println!("(run with --warnings to list them)");
      }
    }
    Command::Convert { path, to, out } => {
      let mut opened = source::load(&path, cache)?;
      let format = match to {
        To::Json => Format::Json,
        To::Md => Format::Markdown,
        To::Html => Format::Html,
      };
      let (notebook, assets) = opened.notebook()?;
      let summary = oxnote_export::export(&notebook, assets, Selection::Notebook, format, &out)
        .with_context(|| format!("exporting to {}", out.display()))?;
      drop(notebook);
      for w in opened.warnings() {
        eprintln!("warning: {w}");
      }
      for id in &summary.missing_assets {
        eprintln!("warning: asset {id} missing from store");
      }
      println!("wrote {} files to {}", summary.files.len(), out.display());
    }
    Command::Probe { path } => {
      println!("{}", serde_json::to_string_pretty(&probe::probe(&path, cache))?);
    }
    Command::Status { path } => status(&path, cache)?,
    Command::Import { source, out, device } => import(&source, &out, device, cache)?,
    Command::InsertPdf {
      notebook,
      pdf,
      page,
      at,
      device,
    } => edit::insert_pdf(&notebook, &pdf, &page, at, device, cache)?,
    Command::Render {
      input,
      page,
      out,
      zoom,
      margin,
      bundled_font,
    } => render::render(
      &input,
      &render::Options {
        page: &page,
        out: &out,
        zoom,
        margin,
        bundled_font,
      },
      cache,
    )?,
  }
  Ok(())
}

fn parse_point(s: &str) -> Result<oxnote_core::Point, String> {
  let (x, y) = s.split_once(',').ok_or("expected x,y")?;
  let n = |v: &str| v.trim().parse::<f32>().ok().filter(|f| f.is_finite());
  match (n(x), n(y)) {
    (Some(x), Some(y)) => Ok(oxnote_core::Point::new(x, y)),
    _ => Err(format!("not a point: {s}")),
  }
}

fn import(source: &Path, out: &Path, device: Option<Uuid>, cache: bool) -> Result<()> {
  if out.exists() && (!out.is_dir() || std::fs::read_dir(out)?.next().is_some()) {
    bail!("{} exists and is not an empty folder", out.display());
  }
  let device = device::device_id(device)?;
  let started = Instant::now();
  let import = import_path(source).with_context(|| format!("importing {}", source.display()))?;
  for w in &import.warnings {
    eprintln!("warning: {w}");
  }
  let parsed = started.elapsed();
  let oxnote_import_one::Import {
    notebook: nb, assets, ..
  } = import;
  let mut store =
    Store::create(FsStorage::new(out), nb.id, device).with_context(|| format!("creating {}", out.display()))?;
  let mut missing = 0;
  for asset in nb.assets.values() {
    match assets.get(&asset.hash) {
      Some(data) => {
        store.put_asset(data)?;
      }
      None => missing += 1,
    }
  }
  drop(assets);
  let (pages, asset_count) = (nb.pages().count(), nb.assets.len());
  let snapshot_dir = device::snapshot_dir(nb.id).filter(|_| cache);
  let ops = into_ops(nb);
  let op_count = ops.len();
  let now = SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .map_or(0, |d| d.as_millis() as i64);
  store.apply(ops, now)?;
  if let Some(dir) = snapshot_dir {
    let mut store = store.with_cache(FsStorage::new(&dir));
    store
      .write_snapshot()
      .with_context(|| format!("writing a snapshot to {}", dir.display()))?;
  }
  println!(
    "imported {pages} pages and {asset_count} assets ({missing} missing) as {op_count} operations into {} (read {:.1?}, write {:.1?})",
    out.display(),
    parsed,
    started.elapsed() - parsed
  );
  Ok(())
}

fn status(path: &Path, cache: bool) -> Result<()> {
  if !source::is_store(path) {
    bail!("{} is not an oxnote notebook folder", path.display());
  }
  let opening = || format!("opening {}", path.display());
  let storage = FsStorage::new(path);
  let notebook = notebook_id_in(&storage).with_context(opening)?;
  // never creates a device id: without one, every log is another device's
  let device = device::existing_device_id().unwrap_or(Uuid::nil());
  let status = match device::snapshot_dir(notebook).filter(|_| cache) {
    Some(dir) => Store::open_with_cache(storage, FsStorage::new(dir), device)
      .with_context(opening)?
      .sync_status(),
    None => Store::open(storage, device).with_context(opening)?.sync_status(),
  };
  println!("{}", status.summary());
  for line in status.lines() {
    println!("{}", line.text);
  }
  Ok(())
}

fn print_tree(index: &NotebookIndex) {
  println!("notebook {:?}", index.name);
  print_entries(&index.entries, 1);
}

fn print_entries(entries: &[IndexEntry], depth: usize) {
  let indent = "  ".repeat(depth);
  for entry in entries {
    match entry {
      IndexEntry::Group(g) => {
        println!("{indent}group {:?}", g.name);
        print_entries(&g.entries, depth + 1);
      }
      IndexEntry::Section(s) => {
        let mut total = BlockCounts::default();
        for p in &s.pages {
          total += p.counts;
        }
        println!(
          "{indent}section {:?} ({} pages, {})",
          s.name,
          s.pages.len(),
          counts(&total)
        );
        for p in &s.pages {
          let sub = "  ".repeat(p.level as usize);
          println!("{indent}  {sub}page {:?}: {}", p.display_title(), counts(&p.counts));
        }
      }
    }
  }
}

fn counts(c: &BlockCounts) -> String {
  let mut parts = Vec::new();
  for (n, label) in [
    (c.text, "text"),
    (c.paragraphs, "paragraphs"),
    (c.tables, "tables"),
    (c.image, "images"),
    (c.ink, "ink"),
    (c.strokes, "strokes"),
    (c.file, "files"),
    (c.pdf_page, "pdf pages"),
  ] {
    if n > 0 {
      parts.push(format!("{n} {label}"));
    }
  }
  if parts.is_empty() {
    "empty".into()
  } else {
    parts.join(", ")
  }
}
