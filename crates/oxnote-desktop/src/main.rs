//! oxnote desktop viewer (M3): browse a notebook and see its pages on the wgpu canvas.
// without a GUI the app modules are only compiled and unit-tested
#![cfg_attr(not(gui), allow(dead_code))]

#[cfg(gui)]
mod app;
#[cfg_attr(not(gui), allow(dead_code))]
mod clock;
// the app runs the commands; without a GUI only the protocol and the listener are built and tested
#[cfg_attr(not(gui), allow(dead_code))]
mod automation;
#[cfg(gui)]
mod gpu;
#[cfg_attr(not(gui), allow(dead_code))]
mod header_date;
#[cfg(gui)]
mod host;
mod load;
#[cfg(gui)]
mod pdf_tiles;
// the queue is fed by the Windows child window only; `PenEvent` also comes from the automation channel
#[cfg_attr(not(windows), allow(dead_code))]
mod pen;
mod stats;
mod sync_panel;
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
  --version   print version, commit and build profile";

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
  app::run(opts);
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
    let count: usize = store.notebook().pages().map(|p| p.block_counts().strokes).sum();
    assert_eq!(count, 25);
  }
}
