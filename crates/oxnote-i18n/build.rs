#[allow(dead_code)]
mod generator;

use std::{env, fs, path::PathBuf};

fn main() {
  println!("cargo:rerun-if-changed=locales");
  println!("cargo:rerun-if-env-changed=OXNOTE_I18N_ALLOW_PARTIAL");
  println!("cargo:rerun-if-env-changed=CI");
  let partial = env::var("OXNOTE_I18N_ALLOW_PARTIAL").as_deref() == Ok("1") && env::var_os("CI").is_none();
  let mut files = Vec::new();
  for entry in fs::read_dir("locales").unwrap() {
    let path = entry.unwrap().path();
    if path.is_dir() {
      let file = path.join("main.ftl");
      let text = fs::read_to_string(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
      files.push((path.file_name().unwrap().to_str().unwrap().to_owned(), text));
    }
  }
  let code = generator::generate(&files, partial).unwrap_or_else(|e| panic!("{e}"));
  fs::write(PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("messages.rs"), code).unwrap();
}
