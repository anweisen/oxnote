mod probe;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use oxnote_core::{BlockCounts, Notebook, SectionEntry};
use oxnote_export::{Format, Selection};
use oxnote_import_one::{Import, import_path};

#[derive(Parser)]
#[command(
  name = "oxnote",
  version,
  about = "Inspect and convert OneNote notebooks with oxnote"
)]
struct Cli {
  #[command(subcommand)]
  command: Command,
}

#[derive(Subcommand)]
enum Command {
  /// Print the notebook / section / page tree with block counts.
  Info {
    /// A .onetoc2 notebook, a .one section, or a directory containing them.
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

fn load(path: &Path) -> Result<Import> {
  import_path(path).with_context(|| format!("importing {}", path.display()))
}

fn run(cli: Cli) -> Result<()> {
  match cli.command {
    Command::Info { path, warnings } => {
      let import = load(&path)?;
      print_tree(&import.notebook);
      println!(
        "\n{} assets, {} PDF documents, {} warnings",
        import.notebook.assets.len(),
        import.notebook.documents.len(),
        import.warnings.len()
      );
      if warnings {
        for w in &import.warnings {
          println!("  warning: {w}");
        }
      } else if !import.warnings.is_empty() {
        println!("(run with --warnings to list them)");
      }
    }
    Command::Convert { path, to, out } => {
      let import = load(&path)?;
      for w in &import.warnings {
        eprintln!("warning: {w}");
      }
      let format = match to {
        To::Json => Format::Json,
        To::Md => Format::Markdown,
        To::Html => Format::Html,
      };
      let summary = oxnote_export::export(&import.notebook, &import.assets, Selection::Notebook, format, &out)
        .with_context(|| format!("exporting to {}", out.display()))?;
      for id in &summary.missing_assets {
        eprintln!("warning: asset {id} missing from store");
      }
      println!("wrote {} files to {}", summary.files.len(), out.display());
    }
    Command::Probe { path } => {
      println!("{}", serde_json::to_string_pretty(&probe::probe(&path))?);
    }
  }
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
