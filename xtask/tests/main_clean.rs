use std::path::{Path, PathBuf};
use std::process::Command;

fn repo_root() -> PathBuf {
  Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
}

fn scratch(name: &str) -> PathBuf {
  let dir = std::env::temp_dir().join(format!("xtask-{name}-{}", std::process::id()));
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  dir
}

fn git(dir: &Path, args: &[&str]) {
  assert!(
    Command::new("git")
      .args(args)
      .current_dir(dir)
      .status()
      .unwrap()
      .success()
  );
}

#[test]
fn text_finds_nothing_in_repo() {
  let scan = xtask::files::tracked_text_files(&repo_root()).unwrap();
  assert!(
    scan.files.iter().any(|(p, _)| p.ends_with("Cargo.toml")),
    "no tracked files found"
  );
  assert!(scan.unreadable.is_empty(), "{:#?}", scan.unreadable);
  let findings: Vec<_> = scan
    .files
    .iter()
    .flat_map(|(p, bytes)| xtask::text::check(p, bytes))
    .collect();
  assert!(findings.is_empty(), "{findings:#?}");
}

#[test]
fn text_finds_planted_em_dash() {
  let dir = scratch("text");
  std::fs::create_dir_all(dir.join("testdata")).unwrap();
  std::fs::write(dir.join("note.md"), "fine\nbad \u{2014} dash\n").unwrap();
  std::fs::write(dir.join("testdata/skip.md"), "\u{2014}\n").unwrap();
  std::fs::write(dir.join("pic.png"), "\u{2014}\n").unwrap();
  git(&dir, &["init", "-q"]);
  git(&dir, &["add", "."]);
  let scan = xtask::files::tracked_text_files(&dir).unwrap();
  let paths: Vec<_> = scan.files.iter().map(|(p, _)| p.clone()).collect();
  assert_eq!(paths, vec![PathBuf::from("note.md")]);
  let findings = xtask::text::check(&scan.files[0].0, &scan.files[0].1);
  assert_eq!(findings.len(), 1);
  assert_eq!(findings[0].to_string(), "note.md:2: em dash (U+2014)");
  std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn not_a_git_repo_is_an_error() {
  let dir = scratch("nogit");
  std::fs::write(dir.join("a.md"), "x\n").unwrap();
  assert!(xtask::files::tracked_files(&dir).is_err());
  assert!(xtask::files::tracked_text_files(&dir).is_err());
  std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn no_tracked_files_is_an_error() {
  let dir = scratch("empty");
  git(&dir, &["init", "-q"]);
  let err = xtask::files::tracked_files(&dir).unwrap_err();
  assert!(err.contains("no files"), "{err}");
  std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn unreadable_tracked_file_is_reported_and_deleted_one_is_noted() {
  let dir = scratch("unreadable");
  std::fs::write(dir.join("ok.md"), "fine\n").unwrap();
  std::fs::write(dir.join("gone.md"), "x\n").unwrap();
  std::fs::write(dir.join("dir.md"), "x\n").unwrap();
  git(&dir, &["init", "-q"]);
  git(&dir, &["add", "."]);
  std::fs::remove_file(dir.join("gone.md")).unwrap();
  // a directory where a tracked file should be: it exists but cannot be read as a file
  std::fs::remove_file(dir.join("dir.md")).unwrap();
  std::fs::create_dir(dir.join("dir.md")).unwrap();
  let scan = xtask::files::tracked_text_files(&dir).unwrap();
  assert_eq!(scan.files.len(), 1);
  assert_eq!(scan.missing, vec![PathBuf::from("gone.md")]);
  assert_eq!(scan.unreadable.len(), 1);
  assert_eq!(scan.unreadable[0].path, PathBuf::from("dir.md"));
  assert!(
    scan.unreadable[0].what.starts_with("cannot read tracked file"),
    "{}",
    scan.unreadable[0].what
  );
  std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn layers_pass_on_workspace() {
  let metadata = xtask::layers::metadata(&repo_root()).unwrap();
  assert_eq!(xtask::layers::check(&metadata), Vec::<String>::new());
}

#[test]
fn every_git_pin_has_a_reviewed_release() {
  let root = repo_root();
  let main = xtask::layers::metadata(&root).unwrap();
  let fuzz = xtask::layers::metadata(&root.join("fuzz")).unwrap();
  let mut direct = xtask::pins::direct(&main);
  direct.extend(xtask::pins::direct(&fuzz));
  let config = xtask::pins::config(&main);
  assert_eq!(xtask::pins::config_problems(&config, &direct), Vec::<String>::new());
}

fn commit(dir: &Path, subject: &str) {
  std::fs::write(dir.join("f.txt"), subject).unwrap();
  git(dir, &["add", "."]);
  git(
    dir,
    &[
      "-c",
      "user.name=t",
      "-c",
      "user.email=t@example.com",
      "-c",
      "commit.gpgsign=false",
      "commit",
      "-q",
      "--no-verify",
      "-m",
      subject,
      "-m",
      "body.",
    ],
  );
}

#[test]
fn commit_range_finds_planted_bad_subject() {
  let dir = scratch("commits");
  git(&dir, &["init", "-q"]);
  commit(&dir, "Initial commit");
  commit(&dir, "feat: a");
  commit(&dir, "Update stuff");
  let all = xtask::commit_msg::commits(&dir, &["HEAD~2..HEAD"]).unwrap();
  let bad: Vec<_> = all
    .iter()
    .map(|(_, m)| xtask::commit_msg::subject(m))
    .filter(|s| xtask::commit_msg::check(s).is_err())
    .collect();
  assert_eq!(all.len(), 2);
  assert_eq!(bad, vec!["Update stuff"]);
  let head = xtask::commit_msg::commits(&dir, &["-1", "HEAD~1"]).unwrap();
  assert_eq!(head.len(), 1);
  assert!(xtask::commit_msg::check(xtask::commit_msg::subject(&head[0].1)).is_ok());
  assert!(xtask::commit_msg::commits(&dir, &["nope..HEAD"]).is_err());
  std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn spell_finds_planted_typo() {
  let dir = scratch("spell");
  std::fs::write(dir.join("a.md"), concat!("This is t", "eh text.\n")).unwrap();
  let Some(ok) = xtask::spell::run(&dir).unwrap() else {
    eprintln!("typos not installed, skipped");
    std::fs::remove_dir_all(&dir).unwrap();
    return;
  };
  assert!(!ok, "typos passed a planted typo");
  std::fs::write(dir.join("a.md"), "This is the text.\n").unwrap();
  assert_eq!(xtask::spell::run(&dir).unwrap(), Some(true));
  std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn commit_range_finds_planted_private_name() {
  let dir = scratch("commits-private");
  git(&dir, &["init", "-q"]);
  commit(&dir, "feat: a");
  commit(&dir, "docs: notes about zebracorn");
  let all = xtask::commit_msg::commits(&dir, &["HEAD~1..HEAD"]).unwrap();
  let sha = all[0].0.clone();
  let got = xtask::commit_msg::problems(&all, &["zebracorn".to_string()]);
  assert_eq!(got, vec![format!("commit {sha}: private name (pattern #1)")]);
  std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn commit_msg_hook_fails_on_private_name_without_printing_it() {
  let dir = scratch("hook-private");
  let file = dir.join("COMMIT_EDITMSG");
  std::fs::write(&file, "feat: import the Zebracorn notebook\n# a comment\n").unwrap();
  let out = Command::new(env!("CARGO_BIN_EXE_xtask"))
    .args(["commit-msg", file.to_str().unwrap()])
    .env("OXNOTE_PRIVATE_NAMES", "# synthetic\nzebracorn\n")
    .output()
    .unwrap();
  let stdout = String::from_utf8_lossy(&out.stdout);
  assert!(!out.status.success(), "{stdout}");
  assert_eq!(stdout, "commit-msg: commit message: private name (pattern #1)\n");
  std::fs::write(&file, "feat: import a notebook\n# zebracorn in a comment line\n").unwrap();
  let out = Command::new(env!("CARGO_BIN_EXE_xtask"))
    .args(["commit-msg", file.to_str().unwrap()])
    .env("OXNOTE_PRIVATE_NAMES", "zebracorn")
    .output()
    .unwrap();
  let stdout = String::from_utf8_lossy(&out.stdout);
  assert!(!out.status.success(), "{stdout}");
  assert_eq!(stdout, "commit-msg: commit message: private name (pattern #1)\n");
  std::fs::write(&file, "feat: import a notebook\n# a comment\n").unwrap();
  let out = Command::new(env!("CARGO_BIN_EXE_xtask"))
    .args(["commit-msg", file.to_str().unwrap()])
    .env("OXNOTE_PRIVATE_NAMES", "zebracorn")
    .output()
    .unwrap();
  assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
  std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn commit_range_never_quotes_a_private_name_in_type_or_scope() {
  let dir = scratch("commits-private-subject");
  git(&dir, &["init", "-q"]);
  commit(&dir, "feat: a");
  commit(&dir, "zebracorn: notes");
  commit(&dir, "feat(zebracorn notes): x");
  let all = xtask::commit_msg::commits(&dir, &["HEAD~2..HEAD"]).unwrap();
  let got = xtask::commit_msg::problems(&all, &["zebracorn".to_string()]);
  assert_eq!(got.len(), 4, "{got:?}");
  assert!(got.iter().all(|l| !l.to_lowercase().contains("zebracorn")), "{got:?}");
  std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn commit_msg_hook_never_quotes_a_private_name_in_type_or_scope() {
  let dir = scratch("hook-private-subject");
  let file = dir.join("COMMIT_EDITMSG");
  for message in ["zebracorn: notes\n", "feat(zebracorn notes): x\n"] {
    std::fs::write(&file, message).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_xtask"))
      .args(["commit-msg", file.to_str().unwrap()])
      .env("OXNOTE_PRIVATE_NAMES", "zebracorn")
      .output()
      .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(!out.status.success(), "{stdout}");
    assert_eq!(
      stdout,
      "commit-msg: commit message: subject does not match `type(scope)?!?: subject`\n\
       commit-msg: commit message: private name (pattern #1)\n"
    );
  }
  std::fs::remove_dir_all(&dir).unwrap();
}

/// A target folder shared by two checkouts runs an xtask built in the other one.
#[test]
fn checks_the_checkout_it_is_run_in() {
  let dir = scratch("other-checkout");
  std::fs::write(dir.join("note.md"), "bad \u{2014} dash\n").unwrap();
  git(&dir, &["init", "-q"]);
  git(&dir, &["add", "."]);
  let run = Command::new(env!("CARGO_BIN_EXE_xtask"))
    .arg("text")
    .env("CARGO_MANIFEST_DIR", dir.join("xtask"))
    .status();
  assert!(!run.unwrap().success());
  std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn folders_left_by_tests_are_named() {
  let dir = scratch("left");
  assert!(xtask::left_behind(&dir).is_empty());
  std::fs::create_dir(dir.join("b")).unwrap();
  std::fs::write(dir.join("a"), "").unwrap();
  assert_eq!(xtask::left_behind(&dir), ["a", "b"]);
  std::fs::remove_dir_all(&dir).unwrap();
  assert_eq!(xtask::left_behind(&dir).len(), 1);
}
