//! Sets OXNOTE_COMMIT, OXNOTE_DIRTY and OXNOTE_PROFILE. OXNOTE_BUILD_COMMIT wins over git; without either the
//! commit is `unknown` (source tarballs, Docker COPY), never a build failure.

use std::path::{Path, PathBuf};
use std::process::Command;

#[path = "src/rerun.rs"]
mod rerun;

fn main() {
  let manifest = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
  println!("cargo:rerun-if-env-changed=OXNOTE_BUILD_COMMIT");
  println!("cargo:rerun-if-changed=build.rs");
  if let Some((root, git_dir)) = find_git_dir(&manifest) {
    watch_git(&git_dir);
    for path in rerun::source_paths(&root) {
      println!("cargo:rerun-if-changed={}", path.display());
    }
  }

  let (commit, dirty) = match std::env::var("OXNOTE_BUILD_COMMIT") {
    Ok(c) if !c.trim().is_empty() => (c.trim().to_string(), false),
    _ => match git(&manifest, &["rev-parse", "--short=9", "HEAD"]) {
      Some(c) if !c.is_empty() => {
        // --no-optional-locks: a plain status rewrites .git/index, which would rerun this script on every build
        let dirty = git(
          &manifest,
          &["--no-optional-locks", "status", "--porcelain", "--untracked-files=no"],
        )
        .is_some_and(|s| !s.is_empty());
        (c, dirty)
      }
      _ => ("unknown".to_string(), false),
    },
  };
  let profile = std::env::var("PROFILE").unwrap_or_else(|_| "unknown".into());
  println!("cargo:rustc-env=OXNOTE_COMMIT={commit}");
  println!("cargo:rustc-env=OXNOTE_DIRTY={dirty}");
  println!("cargo:rustc-env=OXNOTE_PROFILE={profile}");
}

fn git(dir: &Path, args: &[&str]) -> Option<String> {
  let out = Command::new("git").args(args).current_dir(dir).output().ok()?;
  if !out.status.success() {
    return None;
  }
  Some(String::from_utf8(out.stdout).ok()?.trim().to_string())
}

/// The root and git directory of the checkout holding `start`; follows a `.git` file (worktrees, submodules).
fn find_git_dir(start: &Path) -> Option<(PathBuf, PathBuf)> {
  for dir in start.ancestors() {
    let dot_git = dir.join(".git");
    if dot_git.is_dir() {
      return Some((dir.to_path_buf(), dot_git));
    }
    if dot_git.is_file() {
      let text = std::fs::read_to_string(&dot_git).ok()?;
      let rel = text.trim().strip_prefix("gitdir:")?.trim();
      return Some((dir.to_path_buf(), dir.join(rel)));
    }
  }
  None
}

fn watch_git(git_dir: &Path) {
  let head = git_dir.join("HEAD");
  println!("cargo:rerun-if-changed={}", head.display());
  println!("cargo:rerun-if-changed={}", git_dir.join("index").display());
  let Ok(text) = std::fs::read_to_string(&head) else {
    return;
  };
  let Some(reference) = text.trim().strip_prefix("ref:") else {
    return;
  };
  // a worktree keeps its refs in the common git directory
  let common = std::fs::read_to_string(git_dir.join("commondir"))
    .map(|c| git_dir.join(c.trim()))
    .unwrap_or_else(|_| git_dir.to_path_buf());
  let ref_file = common.join(reference.trim());
  if ref_file.exists() {
    println!("cargo:rerun-if-changed={}", ref_file.display());
  } else {
    println!("cargo:rerun-if-changed={}", common.join("packed-refs").display());
  }
}
