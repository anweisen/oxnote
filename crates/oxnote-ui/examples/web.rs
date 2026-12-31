//! Writes the shared values for the web page: `cargo run -p oxnote-ui --example web -- <folder>`.

use std::path::Path;

fn main() -> std::io::Result<()> {
  let folder = std::env::args_os().nth(1).expect("usage: web <folder>");
  let folder = Path::new(&folder);
  std::fs::write(folder.join("values.css"), oxnote_ui::web::css())?;
  std::fs::write(folder.join("values.js"), oxnote_ui::web::js())
}
