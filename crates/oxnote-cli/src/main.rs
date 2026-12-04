mod device;
mod probe;
mod source;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use oxnote_core::{AssetStore, BlockCounts, Notebook, SectionEntry};
use oxnote_export::{Format, Selection};
use oxnote_import_one::import_path;
use oxnote_store::{FsStorage, Store, ops_for_notebook};
use uuid::Uuid;

#[derive(Parser)]
#[command(
  name = "oxnote",
  version,
  about = "Import, inspect and convert notebooks with oxnote"
)]
struct Cli {
  #[command(subcommand)]
  command: Command,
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
  match cli.command {
    Command::Info { path, warnings } => {
      let loaded = source::load(&path)?;
      print_tree(&loaded.notebook);
      println!(
        "\n{} assets, {} PDF documents, {} warnings",
        loaded.notebook.assets.len(),
        loaded.notebook.documents.len(),
        loaded.warnings.len()
      );
      if warnings {
        for w in &loaded.warnings {
          println!("  warning: {w}");
        }
      } else if !loaded.warnings.is_empty() {
        println!("(run with --warnings to list them)");
      }
    }
    Command::Convert { path, to, out } => {
      let loaded = source::load(&path)?;
      for w in &loaded.warnings {
        eprintln!("warning: {w}");
      }
      let format = match to {
        To::Json => Format::Json,
        To::Md => Format::Markdown,
        To::Html => Format::Html,
      };
      let summary = oxnote_export::export(&loaded.notebook, &*loaded.assets, Selection::Notebook, format, &out)
        .with_context(|| format!("exporting to {}", out.display()))?;
      for id in &summary.missing_assets {
        eprintln!("warning: asset {id} missing from store");
      }
      println!("wrote {} files to {}", summary.files.len(), out.display());
    }
    Command::Probe { path } => {
      println!("{}", serde_json::to_string_pretty(&probe::probe(&path))?);
    }
    Command::Import { source, out, device } => import(&source, &out, device)?,
  }
  Ok(())
}

fn import(source: &Path, out: &Path, device: Option<Uuid>) -> Result<()> {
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
  let nb = &import.notebook;
  let mut store =
    Store::create(FsStorage::new(out), nb.id, device).with_context(|| format!("creating {}", out.display()))?;
  let mut missing = 0;
  for asset in nb.assets.values() {
    match import.assets.get(&asset.hash) {
      Some(data) => {
        store.put_asset(data)?;
      }
      None => missing += 1,
    }
  }
  let ops = ops_for_notebook(nb);
  let op_count = ops.len();
  let now = SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .map_or(0, |d| d.as_millis() as i64);
  store.apply(ops, now)?;
  store.write_snapshot()?;
  println!(
    "imported {} pages and {} assets ({missing} missing) as {op_count} operations into {} (read {:.1?}, write {:.1?})",
    nb.pages().count(),
    nb.assets.len(),
    out.display(),
    parsed,
    started.elapsed() - parsed
  );
  Ok(())
}

fn print_tree(nb: &Notebook) {
  println!("notebook {:?}", nb.name);
  print_entries(&nb.entries, 1);
}

fn print_entries(entries: &[SectionEntry], depth: usize) {
  let indent = "  ".repeat(depth);
  for entry in entries {
    match entry {
      SectionEntry::Group(g) => {
        println!("{indent}group {:?}", g.name);
        print_entries(&g.entries, depth + 1);
      }
      SectionEntry::Section(s) => {
        let mut total = BlockCounts::default();
        for p in &s.pages {
          total += p.block_counts();
        }
        println!(
          "{indent}section {:?} ({} pages, {})",
          s.name,
          s.pages.len(),
          counts(&total)
        );
        for p in &s.pages {
          let sub = "  ".repeat(p.level as usize);
          println!("{indent}  {sub}page {:?}: {}", p.title, counts(&p.block_counts()));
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
