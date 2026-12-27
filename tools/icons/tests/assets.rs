use image::{ColorType, GenericImageView, ImageFormat};
use resvg::{tiny_skia, usvg};

const FAVICONS: [&str; 2] = [
  include_str!("../generated/favicon-light.svg"),
  include_str!("../generated/favicon-dark.svg"),
];
const ICO: &[u8] = include_bytes!("../generated/oxnote.ico");

fn frames() -> Vec<(u32, &'static [u8])> {
  let entries = ICO[6..].as_chunks::<16>().0.iter().take(ICO[4] as usize);
  entries
    .map(|entry| {
      let len = u32::from_le_bytes(entry[8..12].try_into().unwrap()) as usize;
      let offset = u32::from_le_bytes(entry[12..16].try_into().unwrap()) as usize;
      let size = if entry[0] == 0 { 256 } else { entry[0].into() };
      (size, &ICO[offset..offset + len])
    })
    .collect()
}

fn decode(bytes: &[u8], size: u32) -> tiny_skia::Pixmap {
  let image = tiny_skia::Pixmap::decode_png(bytes).unwrap();
  assert_eq!((image.width(), image.height()), (size, size));
  image
}

fn draw(svg: &str, size: u32) -> tiny_skia::Pixmap {
  let tree = usvg::Tree::from_str(svg, &Default::default(), &Default::default()).unwrap();
  let mut image = tiny_skia::Pixmap::new(size, size).unwrap();
  let scale = size as f32 / 1024.;
  resvg::render(
    &tree,
    tiny_skia::Transform::from_scale(scale, scale),
    &mut image.as_mut(),
  );
  image
}

/// The pixel at a point of the mark's own coordinates, for a mark placed at `(scale, x, y)`.
fn at(image: &tiny_skia::Pixmap, (scale, dx, dy): (f32, f32, f32), x: f32, y: f32) -> tiny_skia::PremultipliedColorU8 {
  let unit = image.width() as f32 / 1024.;
  image
    .pixel(((x * scale + dx) * unit) as u32, ((y * scale + dy) * unit) as u32)
    .unwrap()
}

const MASTER: (f32, f32, f32) = (1., 5.65, -19.05);
const COMPACT: (f32, f32, f32) = (1.18, -85.49, -114.64);
const FRAMELESS: (f32, f32, f32) = (1.34, -166.51, -199.61);

fn is_accent(p: tiny_skia::PremultipliedColorU8) -> bool {
  p.blue() > p.red().saturating_add(30)
}

#[test]
fn desktop_icons_have_every_size_and_transparent_corners() {
  let frames = frames();
  let sizes: Vec<_> = frames.iter().map(|(size, _)| *size).collect();
  assert_eq!(sizes, [16, 20, 24, 32, 40, 48, 64, 128, 256]);
  let png: &[u8] = include_bytes!("../generated/oxnote.png");
  let launcher: &[u8] = include_bytes!("../generated/oxnote-48.png");
  let favicon: &[u8] = include_bytes!("../generated/favicon-32.png");
  for (size, bytes) in frames
    .iter()
    .copied()
    .chain([(512, png), (48, launcher), (32, favicon)])
  {
    let image = decode(bytes, size);
    for (x, y) in [(0, 0), (size - 1, 0), (0, size - 1), (size - 1, size - 1)] {
      assert_eq!(image.pixel(x, y).unwrap().alpha(), 0, "corner at {size}px");
    }
    assert_eq!(image.pixel(size / 2, size / 2).unwrap().alpha(), 255);
  }
}

#[test]
fn touch_icon_is_an_opaque_square() {
  let bytes = include_bytes!("../generated/apple-touch-icon.png");
  let image = image::load_from_memory_with_format(bytes, ImageFormat::Png).unwrap();
  assert_eq!(image.dimensions(), (180, 180));
  assert_eq!(image.color(), ColorType::Rgb8);
  assert_eq!(image.get_pixel(0, 0).0, [255; 4]);
}

#[test]
fn small_icons_keep_the_accents_and_the_open_o() {
  for (size, bytes) in frames() {
    let mark = if size <= 48 { COMPACT } else { MASTER };
    let image = decode(bytes, size);
    let (dot, swash) = (at(&image, mark, 826., 580.), at(&image, mark, 280., 715.));
    assert!(is_accent(dot) && is_accent(swash), "accents at {size}px");
    let (counter, tile) = (at(&image, mark, 278., 466.), at(&image, mark, 278., 260.));
    assert!(counter.red().abs_diff(tile.red()) < 48, "filled o at {size}px");
  }
}

#[test]
fn favicons_share_geometry_and_stroke_every_part_in_its_own_paint() {
  let mut geometry = Vec::new();
  for svg in FAVICONS {
    assert!(!svg.contains('$'));
    let tree = usvg::Tree::from_str(svg, &Default::default(), &Default::default()).unwrap();
    let mut paths = Vec::new();
    collect(tree.root(), &mut paths);
    assert_eq!(paths.len(), 5, "no tile behind the mark");
    for path in &paths {
      let (fill, stroke) = (path.fill().unwrap(), path.stroke().unwrap());
      assert_eq!(format!("{:?}", fill.paint()), format!("{:?}", stroke.paint()));
    }
    assert_eq!(paths[0].fill().unwrap().rule(), usvg::FillRule::EvenOdd);
    geometry.push(paths.iter().map(|path| path.data().clone()).collect::<Vec<_>>());
    for size in [16, 32] {
      let image = draw(svg, size);
      assert_eq!(image.pixel(0, 0).unwrap().alpha(), 0);
      assert!(is_accent(at(&image, FRAMELESS, 826., 580.)), "dot at {size}px");
      assert!(is_accent(at(&image, FRAMELESS, 280., 715.)), "swash at {size}px");
      assert!(at(&image, FRAMELESS, 278., 466.).alpha() < 48, "filled o at {size}px");
    }
  }
  assert_eq!(geometry[0], geometry[1]);
}

/// The dark downstroke of the `x` covers the blue upstroke where they cross.
#[test]
fn downstroke_is_on_top() {
  let light = at(&draw(FAVICONS[0], 1024), FRAMELESS, 586., 448.);
  let dark = at(&draw(FAVICONS[1], 1024), FRAMELESS, 586., 448.);
  assert_eq!((light.red(), light.green(), light.blue()), (0x0B, 0x2A, 0x63));
  assert_eq!((dark.red(), dark.green(), dark.blue()), (0xF8, 0xFA, 0xFC));
}

fn collect(group: &usvg::Group, paths: &mut Vec<usvg::Path>) {
  for node in group.children() {
    match node {
      usvg::Node::Group(group) => collect(group, paths),
      usvg::Node::Path(path) => paths.push((**path).clone()),
      _ => panic!("unexpected layer"),
    }
  }
}
