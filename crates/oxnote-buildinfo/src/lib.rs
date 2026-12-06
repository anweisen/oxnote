//! Version, git commit and build profile of the running binary, so a stale build is obvious.

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const COMMIT: &str = env!("OXNOTE_COMMIT");
pub const DIRTY: bool = matches!(env!("OXNOTE_DIRTY").as_bytes(), b"true");
pub const PROFILE: &str = env!("OXNOTE_PROFILE");

/// `0.1.0 (abc123def-dirty, release)`
pub fn describe() -> String {
  format(VERSION, COMMIT, DIRTY, PROFILE)
}

/// `oxnote 0.1.0 abc123def-dirty debug`, the end of every window title.
pub fn title_suffix() -> String {
  format_title(VERSION, COMMIT, DIRTY, PROFILE)
}

fn format(version: &str, commit: &str, dirty: bool, profile: &str) -> String {
  format!("{version} ({commit}{}, {profile})", dirty_mark(dirty))
}

fn format_title(version: &str, commit: &str, dirty: bool, profile: &str) -> String {
  let debug = if profile == "release" { "" } else { " debug" };
  format!("oxnote {version} {commit}{}{debug}", dirty_mark(dirty))
}

fn dirty_mark(dirty: bool) -> &'static str {
  if dirty { "-dirty" } else { "" }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn describe_formats_clean() {
    assert_eq!(
      format("0.1.0", "abc123def", false, "release"),
      "0.1.0 (abc123def, release)"
    );
    assert_eq!(
      format_title("0.1.0", "abc123def", false, "release"),
      "oxnote 0.1.0 abc123def"
    );
  }

  #[test]
  fn describe_formats_dirty() {
    assert_eq!(
      format("0.1.0", "abc123def", true, "debug"),
      "0.1.0 (abc123def-dirty, debug)"
    );
    assert_eq!(
      format_title("0.1.0", "abc123def", true, "debug"),
      "oxnote 0.1.0 abc123def-dirty debug"
    );
  }

  #[test]
  fn commit_is_short_hash_or_unknown() {
    assert!(
      COMMIT == "unknown" || (COMMIT.len() == 9 && COMMIT.chars().all(|c| c.is_ascii_hexdigit())),
      "{COMMIT}"
    );
  }

  #[test]
  fn describe_uses_the_constants() {
    assert!(describe().starts_with(&format!("{VERSION} ({COMMIT}")));
    assert!(title_suffix().starts_with(&format!("oxnote {VERSION} {COMMIT}")));
  }
}
