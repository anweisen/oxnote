#[path = "../../crates/oxnote-i18n/generator.rs"]
#[allow(dead_code)]
mod generator;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use xtask::{Finding, affected, clicks, commit_msg, files, i18n, layers, pins, private_names, spell, text, values};

const USAGE: &str = "usage: cargo xtask <check|ci|pre-commit|fmt|text|private-names|i18n|clicks|values|layers|spell|pins|coverage|hooks\
  |web-texts <file> [--pseudo] |commit-msg <file>|commit-msg --range <revs>...>";

fn main() -> ExitCode {
  let args: Vec<String> = std::env::args().skip(1).collect();
  let root = repo_root();
  let ok = match args.first().map(String::as_str) {
    Some("check") => check(&root),
    Some("ci") => ci(&root),
    Some("fmt") => fmt(&root),
    Some("text") => text_check(&root),
    Some("private-names") => private_names_check(&root),
    Some("i18n") => i18n_check(&root),
    Some("clicks") => clicks_check(&root),
    Some("values") => values_check(&root),
    Some("layers") => layers_check(&root),
    Some("pre-commit") => pre_commit(&root),
    Some("spell") => spell_check(&root),
    Some("web-texts") => web_texts(&root, &args[1..]),
    Some("pins") => pins_check(&root),
    Some("coverage") => coverage(&root),
    Some("hooks") => hooks(&root),
    Some("commit-msg") => commit_msg_check(&root, &args[1..]),
    _ => {
      eprintln!("{USAGE}");
      return ExitCode::from(2);
    }
  };
  if ok { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

fn repo_root() -> PathBuf {
  // from `cargo run`: the path built in is another checkout's if both share a target folder
  let run_in = std::env::var_os("CARGO_MANIFEST_DIR").map(PathBuf::from);
  let xtask_dir = run_in.unwrap_or_else(|| env!("CARGO_MANIFEST_DIR").into());
  xtask_dir.parent().unwrap_or(&xtask_dir).to_path_buf()
}

type Check = fn(&Path) -> bool;

/// Every check in order, stopping at the first failure.
fn ci(root: &Path) -> bool {
  let checks: &[(&str, Check)] = &[
    ("fmt", fmt),
    ("icons", |root| cargo(root, &["icons", "--check"])),
    ("clippy", clippy),
    ("test", test),
    ("text", text_check),
    ("i18n", i18n_check),
    ("clicks", clicks_check),
    ("values", values_check),
    ("private-names", private_names_check),
    ("layers", layers_check),
    ("spell", spell_check),
  ];
  run_all("ci", root, checks)
}

/// What a change needs before its commit: the checks of the whole text, and clippy and tests of the crates it touches.
/// CI runs everything.
fn check(root: &Path) -> bool {
  let checks: &[(&str, Check)] = &[
    ("fmt", fmt),
    ("icons", |root| cargo(root, &["icons", "--check"])),
    ("text", text_check),
    ("i18n", i18n_check),
    ("clicks", clicks_check),
    ("values", values_check),
    ("private-names", private_names_check),
    ("layers", layers_check),
    ("spell", spell_check),
    ("affected", affected_check),
  ];
  run_all("check", root, checks)
}

fn affected_check(root: &Path) -> bool {
  let found = affected::files(root).and_then(|files| Ok(affected::crates(root, &layers::metadata(root)?, &files)));
  let affected = match found {
    Ok(a) => a,
    Err(e) => {
      println!("affected: error: {e}");
      return false;
    }
  };
  if affected.compiled.is_empty() {
    println!("affected: no crate");
    return true;
  }
  println!("affected: tests of [{}]", affected.changed.join(", "));
  println!("affected: clippy of [{}]", affected.compiled.join(", "));
  let only = |names: &[String]| -> Vec<String> { names.iter().flat_map(|n| ["-p".to_string(), n.clone()]).collect() };
  let mut args = vec![
    "clippy".to_string(),
    "--all-targets".to_string(),
    "--locked".to_string(),
  ];
  args.extend(only(&affected.compiled));
  args.extend(["--", "-D", "warnings"].map(str::to_string));
  let args: Vec<&str> = args.iter().map(String::as_str).collect();
  cargo(root, &args) && (affected.changed.is_empty() || test_in_empty_temp(root, &only(&affected.changed)))
}

/// The fast checks for the pre-commit hook: nothing but xtask is compiled.
fn pre_commit(root: &Path) -> bool {
  let checks: &[(&str, Check)] = &[
    ("fmt", fmt),
    ("text", text_check),
    ("i18n", i18n_check),
    ("clicks", clicks_check),
    ("values", values_check),
    ("private-names", private_names_check),
  ];
  run_all("pre-commit", root, checks)
}

fn run_all(label: &str, root: &Path, checks: &[(&str, Check)]) -> bool {
  for (name, check) in checks {
    if !check(root) {
      println!("{label}: {name} FAILED");
      return false;
    }
    println!("{label}: {name} ok");
  }
  true
}

fn cargo(root: &Path, args: &[&str]) -> bool {
  cargo_with(root, args, &[])
}

fn cargo_with(root: &Path, args: &[&str], env: &[(&str, &Path)]) -> bool {
  let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
  let mut command = Command::new(&cargo);
  command.args(args).current_dir(root).envs(env.iter().copied());
  match command.status() {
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

/// All tests, with a temp folder of their own that must be empty afterwards: forgotten folders add up to gigabytes.
fn test(root: &Path) -> bool {
  test_in_empty_temp(root, &["--workspace".to_string()])
}

fn test_in_empty_temp(root: &Path, which: &[String]) -> bool {
  let temp = std::env::temp_dir().join(format!("oxnote-ci-{}", std::process::id()));
  if let Err(e) = std::fs::create_dir_all(&temp) {
    eprintln!("cannot create {}: {e}", temp.display());
    return false;
  }
  let env = ["TMPDIR", "TMP", "TEMP"].map(|name| (name, temp.as_path()));
  let mut args = vec!["test", "--locked"];
  args.extend(which.iter().map(String::as_str));
  let passed = cargo_with(root, &args, &env);
  let left = xtask::left_behind(&temp);
  let _ = std::fs::remove_dir_all(&temp);
  if passed && !left.is_empty() {
    println!("tests left these in the temp folder: {}", left.join(", "));
  }
  passed && left.is_empty()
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

/// The web viewer's texts from the message catalogs, written by scripts/build-web.sh: `out`, and beside it
/// `failed.js` for a page that cannot load it.
fn web_texts(root: &Path, args: &[String]) -> bool {
  let (out, pseudo) = match args {
    [out] if !out.starts_with('-') => (Path::new(out), false),
    [out, flag] if !out.starts_with('-') && flag == "--pseudo" => (Path::new(out), true),
    _ => {
      eprintln!("{USAGE}");
      return false;
    }
  };
  let read = || -> std::io::Result<_> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(root.join("crates/oxnote-i18n/locales"))? {
      let entry = entry?;
      if entry.file_type()?.is_dir() {
        let text = std::fs::read_to_string(entry.path().join("main.ftl"))?;
        files.push((entry.file_name().to_string_lossy().into_owned(), text));
      }
    }
    // the page's own files, which say what messages it needs
    let mut sources = Vec::new();
    for entry in std::fs::read_dir(root.join("web"))? {
      let path = entry?.path();
      if path.extension().is_some_and(|e| e == "js" || e == "html") {
        sources.push((path.display().to_string(), std::fs::read_to_string(&path)?));
      }
    }
    Ok((files, sources))
  };
  let written = read().map_err(|e| e.to_string()).and_then(|(files, sources)| {
    let (texts, failed) = generator::javascript(&files, &sources, pseudo)?;
    std::fs::write(out, texts).map_err(|e| e.to_string())?;
    std::fs::write(out.with_file_name("failed.js"), failed).map_err(|e| e.to_string())
  });
  written.inspect_err(|e| eprintln!("web-texts: {e}")).is_ok()
}

fn i18n_check(root: &Path) -> bool {
  let Some(scan) = text_files("i18n", root) else {
    return false;
  };
  let mut findings = scan.unreadable;
  findings.extend(i18n::check(&scan.files));
  report("i18n", &findings)
}

fn clicks_check(root: &Path) -> bool {
  let Some(scan) = text_files("clicks", root) else {
    return false;
  };
  report("clicks", &clicks::check(&scan.files))
}

fn values_check(root: &Path) -> bool {
  let Some(scan) = text_files("values", root) else {
    return false;
  };
  report("values", &values::check(&scan.files))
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

/// Needs the network, so it is not part of `ci`; the `Audit` workflow runs it daily.
fn pins_check(root: &Path) -> bool {
  let problems = layers::metadata(root)
    .and_then(|main| Ok([main, layers::metadata(&root.join("fuzz"))?]))
    .and_then(|metadata| pins::run(&metadata));
  match problems {
    Ok(problems) => {
      for p in &problems {
        println!("pins: {p}");
      }
      println!("pins: {} problem(s)", problems.len());
      problems.is_empty()
    }
    Err(e) => {
      println!("pins: error: {e}");
      false
    }
  }
}

fn spell_check(root: &Path) -> bool {
  let english = english_check(root);
  catalogs_check(root) && english
}

fn catalogs_check(root: &Path) -> bool {
  match spell::catalogs(root) {
    Ok(Some(findings)) => report("spell", &findings),
    Ok(None) => {
      let required = spell::required(std::env::var("CI").ok().as_deref());
      let what = if required { "error" } else { "German skipped" };
      println!(
        "spell: {what}: hunspell or its dictionary is not installed: {}",
        spell::INSTALL_HUNSPELL
      );
      !required
    }
    Err(e) => {
      println!("spell: error: {e}");
      false
    }
  }
}

fn english_check(root: &Path) -> bool {
  match spell::run(root) {
    Ok(Some(ok)) => ok,
    Ok(None) if spell::required(std::env::var("CI").ok().as_deref()) => {
      println!("spell: error: typos is not installed (CI): {}", spell::INSTALL);
      false
    }
    Ok(None) => {
      println!(
        "spell: skipped (typos not installed; install with `{}`)",
        spell::INSTALL
      );
      true
    }
    Err(e) => {
      println!("spell: error: {e}");
      false
    }
  }
}

fn coverage(root: &Path) -> bool {
  let cargo_bin = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
  let installed = Command::new(&cargo_bin)
    .args(["llvm-cov", "--version"])
    .output()
    .is_ok_and(|o| o.status.success());
  if !installed {
    println!("coverage: skipped (cargo-llvm-cov not installed; install with `cargo install cargo-llvm-cov --locked`)");
    return true;
  }
  cargo(root, &["llvm-cov", "--workspace", "--locked", "--summary-only"])
}

fn hooks(root: &Path) -> bool {
  match Command::new("git")
    .args(["config", "core.hooksPath", ".githooks"])
    .current_dir(root)
    .status()
  {
    Ok(s) if s.success() => {
      println!(
        "hooks: core.hooksPath = .githooks (pre-commit, commit-msg); undo with `git config --unset core.hooksPath`"
      );
      true
    }
    Ok(_) => false,
    Err(e) => {
      println!("hooks: error: cannot run git: {e}");
      false
    }
  }
}

/// `commit-msg <file>` checks a message file (the commit-msg hook); `commit-msg --range <revs>...` checks every
/// commit `git rev-list <revs>` lists (CI).
fn commit_msg_check(root: &Path, args: &[String]) -> bool {
  let messages = match args {
    [flag, revs @ ..] if flag == "--range" && !revs.is_empty() => {
      let revs: Vec<&str> = revs.iter().map(String::as_str).collect();
      match commit_msg::commits(root, &revs) {
        Ok(list) => list,
        Err(e) => {
          println!("commit-msg: error: {e}");
          return false;
        }
      }
    }
    [file] => match std::fs::read_to_string(file) {
      Ok(m) => vec![(String::new(), m)],
      Err(e) => {
        println!("commit-msg: error: cannot read {file}: {e}");
        return false;
      }
    },
    _ => {
      eprintln!("{USAGE}");
      return false;
    }
  };
  let problems = commit_msg::problems(&messages, &private_names::load(root));
  for p in &problems {
    println!("commit-msg: {p}");
  }
  if args.first().is_some_and(|a| a == "--range") {
    println!("commit-msg: {} commit(s) checked", messages.len());
  }
  problems.is_empty()
}
