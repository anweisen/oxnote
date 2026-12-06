use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use xtask::{Finding, files, layers, private_names, text};

const USAGE: &str = "usage: cargo xtask <ci|fmt|text|private-names|layers>";

fn main() -> ExitCode {
  let args: Vec<String> = std::env::args().skip(1).collect();
  let root = repo_root();
  let ok = match args.first().map(String::as_str) {
    Some("ci") => ci(&root),
    Some("fmt") => fmt(&root),
    Some("text") => text_check(&root),
    Some("private-names") => private_names_check(&root),
    Some("layers") => layers_check(&root),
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
    ("layers", layers_check),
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

/// The tracked text files, or `None` after printing why the check cannot run.
fn text_files(name: &str, root: &Path) -> Option<files::TextFiles> {
  match files::tracked_text_files(root) {
    Ok(scan) => {
      for path in &scan.missing {
        eprintln!(
          "{name}: note: {} is tracked but deleted from the work tree, skipped",
          path.display()
        );
      }
      Some(scan)
    }
    Err(e) => {
      println!("{name}: error: {e}");
      None
    }
  }
}

fn text_check(root: &Path) -> bool {
  let Some(scan) = text_files("text", root) else {
    return false;
  };
  let mut findings = scan.unreadable;
  findings.extend(scan.files.iter().flat_map(|(p, bytes)| text::check(p, bytes)));
  report("text", &findings)
}

fn private_names_check(root: &Path) -> bool {
  let patterns = private_names::load(root);
  if patterns.is_empty() {
    println!("private-names: skipped (no patterns)");
    return true;
  }
  let Some(scan) = text_files("private-names", root) else {
    return false;
  };
  let all = match files::tracked_files(root) {
    Ok(all) => all,
    Err(e) => {
      println!("private-names: error: {e}");
      return false;
    }
  };
  let mut findings = scan.unreadable;
  for (p, bytes) in &scan.files {
    findings.extend(private_names::check(p, bytes, &patterns));
  }
  // paths of tracked files whose content is not scanned (testdata, binaries, missing) are still checked
  let scanned: HashSet<&Path> = scan.files.iter().map(|(p, _)| p.as_path()).collect();
  for p in all.iter().filter(|p| !scanned.contains(p.as_path())) {
    findings.extend(private_names::check(p, b"", &patterns));
  }
  report("private-names", &findings)
}

fn layers_check(root: &Path) -> bool {
  let metadata = match layers::metadata(root) {
    Ok(m) => m,
    Err(e) => {
      println!("layers: error: {e}");
      return false;
    }
  };
  let violations = layers::check(&metadata);
  for v in &violations {
    println!("layers: {v}");
  }
  if !violations.is_empty() {
    println!("layers: {} violation(s)", violations.len());
  }
  violations.is_empty()
}
