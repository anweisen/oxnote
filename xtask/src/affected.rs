//! Which crates a change touches, so that `cargo xtask check` tests those and leaves the rest to CI.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

use serde_json::Value;

/// Files that can change every crate at once.
const EVERYTHING: &[&str] = &["Cargo.toml", "Cargo.lock", "rust-toolchain.toml", ".cargo/config.toml"];

#[derive(Debug, PartialEq, Eq)]
pub struct Affected {
  /// Crates with a changed file: their tests run.
  pub changed: Vec<String>,
  /// The changed crates and all that use them: they must still compile without warnings.
  pub compiled: Vec<String>,
}

/// Files that differ from where this branch left `origin/main`, uncommitted and new ones included.
pub fn files(root: &Path) -> Result<Vec<String>, String> {
  let base = git(root, &["merge-base", "origin/main", "HEAD"])?;
  let mut files = git(root, &["diff", "--no-renames", "--name-only", base.trim()])?;
  files.push_str(&git(root, &["ls-files", "--others", "--exclude-standard"])?);
  Ok(files.lines().map(str::to_string).collect())
}

fn git(root: &Path, args: &[&str]) -> Result<String, String> {
  let out = Command::new("git")
    .args(["-c", "core.quotePath=false"])
    .args(args)
    .current_dir(root)
    .output()
    .map_err(|e| format!("cannot run git: {e}"))?;
  if !out.status.success() {
    return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
  }
  Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub fn crates(root: &Path, metadata: &Value, files: &[String]) -> Affected {
  let packages: Vec<Package> = members(root, metadata);
  let changed: BTreeSet<&str> = packages
    .iter()
    .filter(|p| files.iter().any(|f| Path::new(f).starts_with(&p.dir)))
    .map(|p| p.name)
    .collect();
  let mut compiled = if files.iter().any(|f| EVERYTHING.contains(&f.as_str())) {
    packages.iter().map(|p| p.name).collect()
  } else {
    changed.clone()
  };
  loop {
    let before = compiled.len();
    for p in &packages {
      if p.uses.iter().any(|u| compiled.contains(u)) {
        compiled.insert(p.name);
      }
    }
    if compiled.len() == before {
      break;
    }
  }
  let names = |set: BTreeSet<&str>| set.into_iter().map(str::to_string).collect();
  Affected {
    changed: names(changed),
    compiled: names(compiled),
  }
}

struct Package<'a> {
  name: &'a str,
  dir: std::path::PathBuf,
  uses: Vec<&'a str>,
}

fn members<'a>(root: &Path, metadata: &'a Value) -> Vec<Package<'a>> {
  let list = |v: &'a Value| v.as_array().into_iter().flatten();
  let ids: BTreeSet<&str> = list(&metadata["workspace_members"]).filter_map(Value::as_str).collect();
  list(&metadata["packages"])
    .filter(|p| p["id"].as_str().is_some_and(|id| ids.contains(id)))
    .filter_map(|p| {
      let dir = Path::new(p["manifest_path"].as_str()?).parent()?;
      Some(Package {
        name: p["name"].as_str()?,
        dir: dir.strip_prefix(root).unwrap_or(dir).to_path_buf(),
        uses: list(&p["dependencies"]).filter_map(|d| d["name"].as_str()).collect(),
      })
    })
    .collect()
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  fn affected(files: &[&str]) -> (String, String) {
    let package = |name: &str, uses: &[&str]| {
      let uses: Vec<Value> = uses.iter().map(|u| json!({ "name": u })).collect();
      json!({ "id": name, "name": name, "manifest_path": format!("/r/crates/{name}/Cargo.toml"), "dependencies": uses })
    };
    let metadata = json!({
      "workspace_members": ["core", "core-more", "editor", "app"],
      "packages": [
        package("core", &["serde"]),
        package("core-more", &[]),
        package("editor", &["core"]),
        package("app", &["editor"]),
        package("serde", &[]),
      ],
    });
    let files: Vec<String> = files.iter().map(|f| f.to_string()).collect();
    let a = crates(Path::new("/r"), &metadata, &files);
    (a.changed.join(" "), a.compiled.join(" "))
  }

  fn pair(changed: &str, compiled: &str) -> (String, String) {
    (changed.to_string(), compiled.to_string())
  }

  #[test]
  fn a_change_reaches_all_that_use_the_crate() {
    assert_eq!(affected(&["crates/core/src/a.rs"]), pair("core", "app core editor"));
    assert_eq!(
      affected(&["crates/editor/contracts/a.json"]),
      pair("editor", "app editor")
    );
  }

  #[test]
  fn a_name_that_only_begins_alike_is_another_crate() {
    assert_eq!(affected(&["crates/core-more/src/a.rs"]), pair("core-more", "core-more"));
  }

  #[test]
  fn files_outside_the_crates() {
    assert_eq!(affected(&["README.md", "web/main.js"]), pair("", ""));
    assert_eq!(affected(&["Cargo.lock"]), pair("", "app core core-more editor"));
  }
}
