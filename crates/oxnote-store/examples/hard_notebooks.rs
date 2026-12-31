use std::env;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::process::ExitCode;

use oxnote_core::synthetic::{Hard, hard_notebook, ink_page};
use oxnote_core::{BlockContent, BlockId, Notebook, PageId, SectionEntry, StrokeId};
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

/// A page with `strokes` strokes and an empty one, the same in each run.
fn ink_notebook(strokes: usize) -> Notebook {
  let mut notebook = hard_notebook(Hard::OnePage);
  let Some(SectionEntry::Section(section)) = notebook.entries.first_mut() else {
    unreachable!("one page lies in a section")
  };
  let mut written = ink_page(strokes);
  written.title = "Written".into();
  written.id = PageId::derived(section.id.0, b"written");
  for (b, block) in written.blocks.iter_mut().enumerate() {
    block.id = BlockId::derived(written.id.0, format!("{b}").as_bytes());
    let BlockContent::Ink(ink) = &mut block.content else {
      continue;
    };
    for (s, stroke) in ink.strokes.iter_mut().enumerate() {
      stroke.id = StrokeId::derived(block.id.0, format!("{s}").as_bytes());
    }
  }
  section.pages.push(written);
  notebook
}

#[test]
fn the_same_notebook_in_each_run() {
  let [a, b] = [(); 2].map(|()| into_ops(ink_notebook(200)));
  assert_eq!(format!("{a:?}"), format!("{b:?}"));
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
    ("empty", hard_notebook(Hard::Empty)),
    ("one-page", hard_notebook(Hard::OnePage)),
    ("long-titles", hard_notebook(Hard::LongTitles)),
    ("scripts", hard_notebook(Hard::Scripts)),
    ("deep", hard_notebook(Hard::Deep)),
    ("many-3000", hard_notebook(Hard::Many(3_000))),
  ];
  match args.next() {
    Some(flag) if flag == "--large" && args.next().is_none() => {
      fixtures.push(("many-30000", hard_notebook(Hard::Many(30_000))));
      fixtures.push(("ink-20000", ink_notebook(20_000)));
    }
    None => {}
    _ => return Err(USAGE.into()),
  }

  let outputs: Vec<_> = fixtures
    .into_iter()
    .map(|(name, notebook)| (out.join(format!("{name}.oxnote")), notebook))
    .collect();
  for (path, _) in &outputs {
    match fs::symlink_metadata(path) {
      Ok(_) => return Err(format!("{} already exists. Refusing to replace it.", path.display()).into()),
      Err(error) if error.kind() == io::ErrorKind::NotFound => {}
      Err(error) => return Err(format!("{}: {error}", path.display()).into()),
    }
  }

  fs::create_dir_all(out)?;
  for (path, notebook) in outputs {
    fs::create_dir(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut store = Store::create(FsStorage::new(&path), notebook.id, DEVICE)?;
    store.apply(into_ops(notebook), 0)?;
    println!("{}", path.display());
  }
  Ok(())
}
