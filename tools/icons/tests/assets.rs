use resvg::{tiny_skia, usvg};

fn check_png(bytes: &[u8], size: u32) {
  let image = tiny_skia::Pixmap::decode_png(bytes).unwrap();
  assert_eq!((image.width(), image.height()), (size, size));
  for x in [0, size - 1] {
    for y in [0, size - 1] {
      assert_eq!(image.pixel(x, y).unwrap().alpha(), 0);
    }
  }
  assert_eq!(image.pixel(size / 2, size / 2).unwrap().alpha(), 255);
}

#[test]
fn desktop_sizes_and_alpha() {
  check_png(include_bytes!("../../../crates/oxnote-desktop/oxnote.png"), 512);
  let ico = include_bytes!("../../../crates/oxnote-desktop/oxnote.ico");
  assert_eq!(ico[..6], [0, 0, 1, 0, 8, 0]);
  for (entry, size) in ico[6..]
    .as_chunks::<16>()
    .0
    .iter()
    .zip([16, 20, 24, 32, 40, 48, 64, 256])
  {
    assert_eq!(&entry[..2], &[size as u8; 2]);
    let len = u32::from_le_bytes(entry[8..12].try_into().unwrap()) as usize;
    let offset = u32::from_le_bytes(entry[12..16].try_into().unwrap()) as usize;
    check_png(&ico[offset..offset + len], size);
  }
}

#[test]
fn both_palettes_keep_the_same_paths_and_visible_accents() {
  let mut geometry = Vec::new();
  for svg in [
    include_str!("../../../web/logo-light.svg"),
    include_str!("../../../web/logo-dark.svg"),
  ] {
    assert!(!svg.contains('$'));
    let tree = usvg::Tree::from_str(svg, &Default::default()).unwrap();
    let paths: Vec<_> = tree
      .root()
      .children()
      .iter()
      .map(|node| {
        let usvg::Node::Path(path) = node else {
          panic!("unexpected layer")
        };
        path.data().clone()
      })
      .collect();
    assert_eq!(paths.len(), 7);
    geometry.push(paths);
    for size in [16, 24, 32, 48, 512] {
      let mut image = tiny_skia::Pixmap::new(size, size).unwrap();
      let scale = size as f32 / 512.;
      resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut image.as_mut(),
      );
      for (x, y) in [(416, 279), (140, 348)] {
        let pixel = image.pixel(x * size / 512, y * size / 512).unwrap();
        assert!(
          pixel.blue() > pixel.red().saturating_add(30),
          "accent at {x},{y} at {size}px"
        );
      }
    }
  }
  assert_eq!(geometry[0], geometry[1]);
}
