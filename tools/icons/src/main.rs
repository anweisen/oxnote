use std::{collections::BTreeMap, fs, path::Path};

use anyhow::{Context, Result, bail, ensure};
use image::{
  ExtendedColorType, ImageEncoder,
  codecs::{
    ico::{IcoEncoder, IcoFrame},
    png::PngEncoder,
  },
};
use resvg::{tiny_skia, usvg};

// up to 48 px the compact tile, above it the master
const COMPACT_SIZES: [u32; 6] = [16, 20, 24, 32, 40, 48];
const MASTER_SIZES: [u32; 3] = [64, 128, 256];
type Palette = BTreeMap<String, String>;

struct Tile {
  inset: u32,
  radius: u32,
  border: u32,
}

/// How the shared mark is placed: scale and offset, stroke widths that thicken it for small sizes, and the tile.
struct Variant {
  transform: &'static str,
  /// `o`, `x` upstroke, `x` downstroke, dot, swash
  boost: [u32; 5],
  tile: Option<Tile>,
}

const MASTER: &str = "translate(5.65 -19.05)";
const PLAIN: [u32; 5] = [0; 5];
const BOOST: [u32; 5] = [14, 16, 10, 10, 24];

/// The platform applies its own mask.
const FULL_BLEED: Variant = Variant {
  transform: MASTER,
  boost: PLAIN,
  tile: Some(Tile {
    inset: 0,
    radius: 0,
    border: 0,
  }),
};
const ROUNDED: Variant = Variant {
  transform: MASTER,
  boost: PLAIN,
  tile: Some(Tile {
    inset: 0,
    radius: 228,
    border: 4,
  }),
};
const COMPACT: Variant = Variant {
  transform: "translate(-85.49 -114.64) scale(1.18)",
  boost: BOOST,
  tile: Some(Tile {
    inset: 16,
    radius: 200,
    border: 24,
  }),
};
const FRAMELESS: Variant = Variant {
  transform: "translate(-166.51 -199.61) scale(1.34)",
  boost: BOOST,
  tile: None,
};

impl Tile {
  fn svg(&self) -> String {
    let rect = |inset: u32, radius: u32| {
      let size = 1024 - 2 * inset;
      format!(r#"<rect x="{inset}" y="{inset}" width="{size}" height="{size}" rx="{radius}""#)
    };
    let mut svg = format!(
      r##"  <linearGradient id="ox-${{theme}}-tile" x1="0" y1="0" x2="0" y2="1024" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="${{tile_top}}"/>
    <stop offset="1" stop-color="${{tile_bottom}}"/>
  </linearGradient>
  {} fill="url(#ox-${{theme}}-tile)"/>
"##,
      rect(self.inset, self.radius)
    );
    if self.border > 0 {
      let half = self.border / 2;
      svg += &format!(
        r#"  {} fill="none" stroke="${{border}}" stroke-opacity="${{border_opacity}}" stroke-width="{}"/>
"#,
        rect(self.inset + half, self.radius - half),
        self.border
      );
    }
    svg
  }
}

fn svg(variant: &Variant, theme: &str, palette: &Palette) -> Result<String> {
  let mut svg = include_str!("../mark.svg.in").to_owned();
  let tile = variant.tile.as_ref().map(Tile::svg).unwrap_or_default();
  svg = svg.replace("${tile}", &tile).replace("${transform}", variant.transform);
  for (name, width) in ["o", "up", "down", "dot", "swash"].iter().zip(variant.boost) {
    svg = svg.replace(&format!("${{boost_{name}}}"), &width.to_string());
  }
  svg = svg.replace("${theme}", theme);
  for (key, paint) in palette {
    svg = svg.replace(&format!("${{{key}}}"), paint);
  }
  ensure!(!svg.contains('$'), "missing paint");
  Ok(svg)
}

fn render(svg: &str, size: u32) -> Result<tiny_skia::Pixmap> {
  let tree = usvg::Tree::from_str(svg, &Default::default(), &Default::default())?;
  let mut pixmap = tiny_skia::Pixmap::new(size, size).context("allocate icon")?;
  let scale = size as f32 / 1024.;
  resvg::render(
    &tree,
    tiny_skia::Transform::from_scale(scale, scale),
    &mut pixmap.as_mut(),
  );
  Ok(pixmap)
}

fn png(svg: &str, size: u32) -> Result<Vec<u8>> {
  Ok(render(svg, size)?.encode_png()?)
}

/// Without an alpha channel, which Apple rejects on app icons.
fn opaque_png(svg: &str, size: u32) -> Result<Vec<u8>> {
  let pixmap = render(svg, size)?;
  ensure!(pixmap.pixels().iter().all(|p| p.alpha() == 255), "icon is not opaque");
  let rgb: Vec<u8> = pixmap
    .data()
    .as_chunks::<4>()
    .0
    .iter()
    .flat_map(|p| [p[0], p[1], p[2]])
    .collect();
  let mut bytes = Vec::new();
  PngEncoder::new(&mut bytes).write_image(&rgb, size, size, ExtendedColorType::Rgb8)?;
  Ok(bytes)
}

fn ico(compact: &str, master: &str) -> Result<Vec<u8>> {
  let mut frames = Vec::new();
  let sizes = COMPACT_SIZES.map(|size| (compact, size)).into_iter();
  for (svg, size) in sizes.chain(MASTER_SIZES.map(|size| (master, size))) {
    frames.push(IcoFrame::with_encoded(
      png(svg, size)?,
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
  let (light, dark) = (&palettes["light"], &palettes["dark"]);
  let mut dark_compact = dark.clone();
  dark_compact.extend(palettes["dark_compact"].clone());
  let compact = svg(&COMPACT, "dark", &dark_compact)?;
  let rounded = svg(&ROUNDED, "dark", dark)?;
  if !check {
    fs::create_dir_all(&output)?;
  }
  for (name, data) in [
    ("favicon-light.svg", svg(&FRAMELESS, "light", light)?.into_bytes()),
    ("favicon-dark.svg", svg(&FRAMELESS, "dark", dark)?.into_bytes()),
    ("favicon-32.png", png(&compact, 32)?),
    (
      "apple-touch-icon.png",
      opaque_png(&svg(&FULL_BLEED, "light", light)?, 180)?,
    ),
    ("oxnote.png", png(&rounded, 512)?),
    ("oxnote-48.png", png(&compact, 48)?),
    ("oxnote.ico", ico(&compact, &rounded)?),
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
