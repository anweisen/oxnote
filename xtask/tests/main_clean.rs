use std::path::{Path, PathBuf};
use std::process::Command;

fn repo_root() -> PathBuf {
  Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
}

#[test]
fn text_finds_nothing_in_repo() {
  let root = repo_root();
  let files = xtask::files::tracked_text_files(&root);
  assert!(
    files.iter().any(|p| p.ends_with("Cargo.toml")),
    "no tracked files found"
  );
  let findings: Vec<_> = files
    .iter()
    .flat_map(|p| xtask::text::check(p, &std::fs::read(root.join(p)).unwrap_or_default()))
    .collect();
  assert!(findings.is_empty(), "{findings:#?}");
}

#[test]
fn text_finds_planted_em_dash() {
  let dir = std::env::temp_dir().join(format!("xtask-text-{}", std::process::id()));
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(dir.join("testdata")).unwrap();
  std::fs::write(dir.join("note.md"), "fine\nbad \u{2014} dash\n").unwrap();
  std::fs::write(dir.join("testdata/skip.md"), "\u{2014}\n").unwrap();
  std::fs::write(dir.join("pic.png"), "\u{2014}\n").unwrap();
  let git = |args: &[&str]| {
    assert!(
      Command::new("git")
        .args(args)
        .current_dir(&dir)
        .status()
        .unwrap()
        .success()
    )
  };
  git(&["init", "-q"]);
  git(&["add", "."]);
  let files = xtask::files::tracked_text_files(&dir);
  assert_eq!(files, vec![PathBuf::from("note.md")]);
  let findings = xtask::text::check(&files[0], &std::fs::read(dir.join(&files[0])).unwrap());
  assert_eq!(findings.len(), 1);
  assert_eq!(findings[0].to_string(), "note.md:2: em dash (U+2014)");
  std::fs::remove_dir_all(&dir).unwrap();
}
