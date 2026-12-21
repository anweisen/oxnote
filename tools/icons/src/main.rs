use std::{collections::BTreeMap, fs, path::Path};

use anyhow::{Context, Result, bail, ensure};
use image::{
  ExtendedColorType,
  codecs::ico::{IcoEncoder, IcoFrame},
};
use resvg::{tiny_skia, usvg};

const SIZES: [u32; 8] = [16, 20, 24, 32, 40, 48, 64, 256];
type Palette = BTreeMap<String, String>;

fn svg(palette: &Palette) -> Result<String> {
  let mut svg = include_str!("../mark.svg.in").to_owned();
  for (key, paint) in palette {
    let token = format!("${{{key}}}");
    ensure!(svg.contains(&token), "unused paint {key}");
    svg = svg.replace(&token, paint);
  }
  ensure!(!svg.contains('$'), "missing paint");
  Ok(svg)
}

fn png(tree: &usvg::Tree, size: u32) -> Result<Vec<u8>> {
  let mut pixmap = tiny_skia::Pixmap::new(size, size).context("allocate icon")?;
  let scale = size as f32 / 512.;
  resvg::render(
    tree,
    tiny_skia::Transform::from_scale(scale, scale),
    &mut pixmap.as_mut(),
  );
  Ok(pixmap.encode_png()?)
}

fn ico(tree: &usvg::Tree) -> Result<Vec<u8>> {
  let mut frames = Vec::new();
  for size in SIZES {
    frames.push(IcoFrame::with_encoded(
      png(tree, size)?,
      size,
      size,
      ExtendedColorType::Rgba8,
    )?);
  }
  let mut bytes = Vec::new();
  IcoEncoder::new(&mut bytes).encode_images(&frames)?;
  Ok(bytes)
}

fn main() -> Result<()> {
  let check = match std::env::args().skip(1).collect::<Vec<_>>().as_slice() {
    [] => false,
    [arg] if arg == "--check" => true,
    _ => bail!("usage: cargo icons [--check]"),
  };
  let output = Path::new(env!("CARGO_MANIFEST_DIR")).join("generated");
  let palettes: BTreeMap<String, Palette> = serde_json::from_str(include_str!("../palettes.json"))?;
  let light = svg(&palettes["light"])?;
  let dark = svg(&palettes["dark"])?;
  let tree = usvg::Tree::from_str(&light, &Default::default())?;
  usvg::Tree::from_str(&dark, &Default::default())?;
  if !check {
    fs::create_dir_all(&output)?;
  }
  for (name, data) in [
    ("logo-light.svg", light.into_bytes()),
    ("logo-dark.svg", dark.into_bytes()),
    ("oxnote.png", png(&tree, 512)?),
    ("oxnote.ico", ico(&tree)?),
  ] {
    let path = output.join(name);
    if fs::read(&path).ok().as_ref() != Some(&data) {
      ensure!(!check, "{name} missing or stale, run cargo icons");
      fs::write(path, data).context(name)?;
      println!("wrote {name}");
    }
  }
  Ok(())
}
