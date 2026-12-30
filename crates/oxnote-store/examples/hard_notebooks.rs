use std::env;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::process::ExitCode;

use oxnote_core::synthetic::{Hard, hard_notebook};
use oxnote_store::{FsStorage, Store, into_ops};
use uuid::Uuid;

fn main() -> ExitCode {
  match run() {
    Ok(()) => ExitCode::SUCCESS,
    Err(error) => {
      eprintln!("{error}");
      ExitCode::FAILURE
    }
  }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
  const USAGE: &str = "usage: hard_notebooks <dir> [--large]";
  const DEVICE: Uuid = Uuid::from_u128(0x9de6_53af_fac4_4ed9_8c49_7f3b_4be5_82d2);
  let mut args = env::args_os().skip(1);
  let out = PathBuf::from(
    args
      .next()
      .filter(|arg| arg != "--large" && !arg.is_empty())
      .ok_or(USAGE)?,
  );
  let mut fixtures = vec![
    ("empty", Hard::Empty),
    ("one-page", Hard::OnePage),
    ("long-titles", Hard::LongTitles),
    ("scripts", Hard::Scripts),
    ("deep", Hard::Deep),
    ("many-3000", Hard::Many(3_000)),
  ];
  match args.next() {
    Some(flag) if flag == "--large" && args.next().is_none() => fixtures.push(("many-30000", Hard::Many(30_000))),
    None => {}
    _ => return Err(USAGE.into()),
  }

  let outputs: Vec<_> = fixtures
    .into_iter()
    .map(|(name, kind)| (out.join(format!("{name}.oxnote")), kind))
    .collect();
  for (path, _) in &outputs {
    match fs::symlink_metadata(path) {
      Ok(_) => return Err(format!("{} already exists. Refusing to replace it.", path.display()).into()),
      Err(error) if error.kind() == io::ErrorKind::NotFound => {}
      Err(error) => return Err(format!("{}: {error}", path.display()).into()),
    }
  }

  fs::create_dir_all(out)?;
  for (path, kind) in outputs {
    fs::create_dir(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    let notebook = hard_notebook(kind);
    let mut store = Store::create(FsStorage::new(&path), notebook.id, DEVICE)?;
    store.apply(into_ops(notebook), 0)?;
    println!("{}", path.display());
  }
  Ok(())
}
