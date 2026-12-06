//! `oxnote --version` shows the build: version, commit and profile.

use std::process::Command;

#[test]
fn version_shows_commit() {
  for flag in ["--version", "-V"] {
    let out = Command::new(env!("CARGO_BIN_EXE_oxnote")).arg(flag).output().unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.starts_with("oxnote 0.1.0 ("), "{stdout}");
    assert!(stdout.contains(oxnote_buildinfo::COMMIT), "{stdout}");
    assert_eq!(stdout.trim_end(), format!("oxnote {}", oxnote_buildinfo::describe()));
  }
}
