use std::io::ErrorKind;
use std::path::Path;
use std::process::Command;

pub const INSTALL: &str = "cargo install typos-cli --locked";

/// Whether a missing tool fails the check: on CI (env `CI` set and not `false`) it must be installed.
pub fn required(ci: Option<&str>) -> bool {
  ci.is_some_and(|v| !v.is_empty() && v != "false")
}

/// Runs `typos` (config `_typos.toml`) in `root`. `Ok(None)` when typos is not installed, else whether it passed.
pub fn run(root: &Path) -> Result<Option<bool>, String> {
  match Command::new("typos").current_dir(root).status() {
    Ok(status) => Ok(Some(status.success())),
    Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
    Err(e) => Err(format!("cannot run typos: {e}")),
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn missing_tool_fails_only_on_ci() {
    assert!(required(Some("true")));
    assert!(required(Some("1")));
    assert!(!required(Some("false")));
    assert!(!required(Some("")));
    assert!(!required(None));
  }
}
