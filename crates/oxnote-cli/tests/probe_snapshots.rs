//! Snapshots of `oxnote probe` on every vendored sample: any change in what the importer sees shows up as a diff.
//! Review with `cargo insta review` (or `INSTA_UPDATE=always cargo test` and read the diff).

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

fn testdata() -> PathBuf {
  Path::new(env!("CARGO_MANIFEST_DIR"))
    .join("../../testdata")
    .canonicalize()
    .unwrap()
}

/// Runs `oxnote probe` and makes the output machine independent: no source path, sample paths relative.
fn probe(rel: &str) -> Value {
  let root = testdata();
  let out = Command::new(env!("CARGO_BIN_EXE_oxnote"))
    .arg("probe")
    .arg(root.join(rel))
    .output()
    .unwrap();
  assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
  let mut v: Value = serde_json::from_slice(&out.stdout).unwrap();
  v.as_object_mut().unwrap().remove("source");
  // canonicalize() adds a verbatim prefix (\\?\) on Windows.
  let prefix = root.to_string_lossy().replace('\\', "/").replace("//?/", "");
  for list in ["notes", "errors"] {
    for item in v[list].as_array_mut().unwrap() {
      let s = item.as_str().unwrap().replace('\\', "/").replace("//?/", "");
      *item = Value::String(s.replace(&prefix, "<testdata>"));
    }
  }
  v
}

macro_rules! sample {
  ($name:ident, $rel:expr) => {
    #[test]
    fn $name() {
      // sorted: serde_json's `preserve_order` may be on through feature unification (GPUI in oxnote-desktop)
      insta::with_settings!({ sort_maps => true }, {
        insta::assert_json_snapshot!(probe($rel));
      });
    }
  };
}

sample!(new_section_1, "onenote-rs/New Section 1.one");
sample!(handwriting_recognition, "onenote-rs/handwriting_recognition.one");
sample!(new_section_group, "onenote-rs/New Section Group");
sample!(interop_file_data, "interop/OneWithFileData.one");
sample!(joplin_printout, "joplin-converter/Printout.one");
sample!(joplin_ink, "joplin-converter/ink.one");
sample!(page_backgrounds, "onenote-oracle/page-backgrounds.one");
