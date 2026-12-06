use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use xtask::{Finding, files, private_names, text};

const USAGE: &str = "usage: cargo xtask <ci|fmt|text|private-names>";

fn main() -> ExitCode {
  let args: Vec<String> = std::env::args().skip(1).collect();
  let root = repo_root();
  let ok = match args.first().map(String::as_str) {
    Some("ci") => ci(&root),
    Some("fmt") => fmt(&root),
    Some("text") => text_check(&root),
    Some("private-names") => private_names_check(&root),
    _ => {
      eprintln!("{USAGE}");
      return ExitCode::from(2);
    }
  };
  if ok { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

fn repo_root() -> PathBuf {
  let xtask_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
  xtask_dir.parent().unwrap_or(xtask_dir).to_path_buf()
}

type Check = fn(&Path) -> bool;

/// Every check in order, stopping at the first failure.
fn ci(root: &Path) -> bool {
  let checks: &[(&str, Check)] = &[
    ("fmt", fmt),
    ("clippy", clippy),
    ("test", test),
    ("text", text_check),
    ("private-names", private_names_check),
  ];
  for (name, check) in checks {
    if !check(root) {
      println!("ci: {name} FAILED");
      return false;
    }
    println!("ci: {name} ok");
  }
  true
}

fn cargo(root: &Path, args: &[&str]) -> bool {
  let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
  match Command::new(&cargo).args(args).current_dir(root).status() {
    Ok(status) => status.success(),
    Err(e) => {
      eprintln!("cannot run {cargo}: {e}");
      false
    }
  }
}

fn fmt(root: &Path) -> bool {
  cargo(root, &["fmt", "--all", "--", "--check"])
}

fn clippy(root: &Path) -> bool {
  cargo(
    root,
    &[
      "clippy",
      "--workspace",
      "--all-targets",
      "--locked",
      "--",
      "-D",
      "warnings",
    ],
  )
}

fn test(root: &Path) -> bool {
  cargo(root, &["test", "--workspace", "--locked"])
}

fn report(name: &str, findings: &[Finding]) -> bool {
  for f in findings {
    println!("{f}");
  }
  if !findings.is_empty() {
    println!("{name}: {} finding(s)", findings.len());
  }
  findings.is_empty()
}

fn text_check(root: &Path) -> bool {
  let findings: Vec<Finding> = files::tracked_text_files(root)
    .iter()
    .flat_map(|p| text::check(p, &std::fs::read(root.join(p)).unwrap_or_default()))
    .collect();
  report("text", &findings)
}

fn private_names_check(root: &Path) -> bool {
  let patterns = private_names::load(root);
  if patterns.is_empty() {
    println!("private-names: skipped (no patterns)");
    return true;
  }
  let text_files = files::tracked_text_files(root);
  let findings: Vec<Finding> = files::tracked_files(root)
    .iter()
    .flat_map(|p| {
      let bytes = if text_files.contains(p) {
        std::fs::read(root.join(p)).unwrap_or_default()
      } else {
        Vec::new()
      };
      private_names::check(p, &bytes, &patterns)
    })
    .collect();
  report("private-names", &findings)
}
