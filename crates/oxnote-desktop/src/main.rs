//! oxnote desktop viewer (M3): browse a notebook and see its pages on the wgpu canvas.
// without a GUI the app modules are only compiled and unit-tested
#![cfg_attr(not(gui), allow(dead_code))]

#[cfg(gui)]
mod app;
#[cfg_attr(not(gui), allow(dead_code))]
mod clock;
#[cfg(gui)]
mod gpu;
#[cfg(gui)]
mod host;
mod load;
#[cfg_attr(not(gui), allow(dead_code))]
mod local_time;
#[cfg(gui)]
mod pdf_tiles;
// fed by the Windows child window only
#[cfg_attr(not(windows), allow(dead_code))]
mod pen;
mod stats;
mod sync_panel;
mod tree;
mod view;

const USAGE: &str = "usage: oxnote-desktop [--readback] [--largest] [--bench] [--pen] [PATH]

PATH is a notebook folder (.oxnote) or a OneNote .one/.onetoc2 file or folder, imported in memory.
  --readback  render offscreen and copy into the window (default on Windows: a child window surface)
  --largest   open the page with the most ink
  --bench     measure page switches and pan/zoom frames on the largest page, print them and quit
  --pen       start with the pen tool (pen input latency runs)
  --version   print version, commit and build profile";

/// `oxnote <describe()>`, the same line as `oxnote --version`.
fn version_line() -> String {
  format!("oxnote {}", oxnote_buildinfo::describe())
}

/// The window title always ends with the build, so a stale build is obvious.
fn window_title(notebook: Option<&str>) -> String {
  let base = notebook.map_or_else(|| "oxnote".to_string(), |name| format!("{name} - oxnote"));
  format!("{base} · {}", oxnote_buildinfo::title_suffix())
}

#[cfg(gui)]
fn main() {
  let mut opts = app::Options {
    path: None,
    readback: false,
    largest: false,
    bench: false,
    pen: false,
    started: std::time::Instant::now(),
  };
  for arg in std::env::args_os().skip(1) {
    match arg.to_str() {
      Some("--readback") => opts.readback = true,
      Some("--largest") => opts.largest = true,
      Some("--bench") => opts.bench = true,
      Some("--pen") => opts.pen = true,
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
  app::run(opts);
}

#[cfg(not(gui))]
fn main() {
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
    assert_eq!(window_title(None), format!("oxnote \u{b7} {suffix}"));
    assert_eq!(window_title(Some("Notes")), format!("Notes - oxnote \u{b7} {suffix}"));
  }

  #[test]
  fn version_line_matches_cli() {
    assert_eq!(version_line(), format!("oxnote {}", oxnote_buildinfo::describe()));
  }
}
