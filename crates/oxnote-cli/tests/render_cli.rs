//! `oxnote render`: a fixture page to a PNG. Skips without a GPU adapter unless `OXNOTE_REQUIRE_GPU=1`.

use std::path::Path;
use std::process::Command;

#[test]
fn renders_a_fixture_page() {
  let input = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/joplin-converter/ink.one");
  let out = std::env::temp_dir().join(format!("oxnote-render-{}.png", std::process::id()));
  let output = Command::new(env!("CARGO_BIN_EXE_oxnote"))
    .args([
      "render".as_ref(),
      input.as_os_str(),
      "--page".as_ref(),
      "Testing".as_ref(),
    ])
    .args([
      "--out".as_ref(),
      out.as_os_str(),
      "--zoom".as_ref(),
      "0.5".as_ref(),
      "--bundled-font".as_ref(),
    ])
    .output()
    .unwrap();
  let stderr = String::from_utf8_lossy(&output.stderr);
  if !output.status.success() && stderr.contains("no GPU adapter") && std::env::var("OXNOTE_REQUIRE_GPU").is_err() {
    eprintln!("skipping: {stderr}");
    return;
  }
  assert!(output.status.success(), "{stderr}");
  let img = image::open(&out).unwrap().into_rgba8();
  let _ = std::fs::remove_file(&out);
  assert!(img.width() > 100 && img.height() > 100, "{:?}", img.dimensions());
  let inked = img
    .pixels()
    .filter(|p| p.0[0] < 128 || p.0[1] < 128 || p.0[2] < 128)
    .count();
  assert!(inked > 500, "only {inked} dark pixels");

  let missing = Command::new(env!("CARGO_BIN_EXE_oxnote"))
    .args([
      "render".as_ref(),
      input.as_os_str(),
      "--page".as_ref(),
      "9".as_ref(),
      "--out".as_ref(),
    ])
    .arg(out.as_os_str())
    .output()
    .unwrap();
  assert!(!missing.status.success());
  assert!(String::from_utf8_lossy(&missing.stderr).contains("out of range"));
}

fn oxnote(args: &[&std::ffi::OsStr]) -> std::process::Output {
  Command::new(env!("CARGO_BIN_EXE_oxnote"))
    .arg("--no-cache")
    .args(args)
    .output()
    .unwrap()
}

#[test]
fn inserted_pdf_pages_render_from_the_pdf() {
  let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata");
  let dir = std::env::temp_dir().join(format!("oxnote-insert-pdf-{}", std::process::id()));
  let _ = std::fs::remove_dir_all(&dir);
  let nb = dir.join("nb.oxnote");
  let section = root.join("onenote-rs/New Section 1.one");
  let import = oxnote(&["import".as_ref(), section.as_os_str(), nb.as_os_str()]);
  assert!(import.status.success(), "{}", String::from_utf8_lossy(&import.stderr));
  let pdf = root.join("pdf/shapes.pdf");
  let insert = oxnote(&[
    "insert-pdf".as_ref(),
    nb.as_os_str(),
    pdf.as_os_str(),
    "--page".as_ref(),
    "1".as_ref(),
    "--at".as_ref(),
    "800,0".as_ref(),
  ]);
  assert!(insert.status.success(), "{}", String::from_utf8_lossy(&insert.stderr));
  assert!(String::from_utf8_lossy(&insert.stdout).contains("placed"));

  let info = oxnote(&["info".as_ref(), nb.as_os_str()]);
  assert!(String::from_utf8_lossy(&info.stdout).contains("1 PDF documents"));

  let out = dir.join("p.png");
  let render = oxnote(&[
    "render".as_ref(),
    nb.as_os_str(),
    "--page".as_ref(),
    "1".as_ref(),
    "--out".as_ref(),
    out.as_os_str(),
    "--zoom".as_ref(),
    "0.25".as_ref(),
    "--bundled-font".as_ref(),
  ]);
  let stderr = String::from_utf8_lossy(&render.stderr);
  if !render.status.success() && stderr.contains("no GPU adapter") && std::env::var("OXNOTE_REQUIRE_GPU").is_err() {
    eprintln!("skipping render: {stderr}");
  } else {
    assert!(render.status.success(), "{stderr}");
    assert!(stderr.contains("PDF tiles"), "the PDF pages were rendered: {stderr}");
  }
  let not_a_store = oxnote(&[
    "insert-pdf".as_ref(),
    section.as_os_str(),
    pdf.as_os_str(),
    "--page".as_ref(),
    "1".as_ref(),
  ]);
  assert!(!not_a_store.status.success());
  assert!(String::from_utf8_lossy(&not_a_store.stderr).contains("not an oxnote notebook folder"));
  let _ = std::fs::remove_dir_all(&dir);
}

/// A printout whose PDF cannot be rendered shows its preview image, like one whose PDF has not arrived (M14-1).
#[test]
fn a_pdf_that_cannot_be_rendered_shows_its_preview() {
  let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata");
  let dir = std::env::temp_dir().join(format!("oxnote-broken-pdf-{}", std::process::id()));
  let _ = std::fs::remove_dir_all(&dir);
  let import_pdf = |nb: &Path| {
    let import = oxnote(&[
      "import".as_ref(),
      root.join("joplin-converter/Printout.one").as_os_str(),
      nb.as_os_str(),
    ]);
    assert!(import.status.success(), "{}", String::from_utf8_lossy(&import.stderr));
    walk(&nb.join("assets"))
      .into_iter()
      .find(|p| std::fs::read(p).unwrap().starts_with(b"%PDF-"))
      .expect("the printout's PDF")
  };
  let (broken, missing) = (dir.join("broken.oxnote"), dir.join("missing.oxnote"));
  let pdf = import_pdf(&broken);
  // same size, other bytes: the folder seems to have the PDF, but it does not open
  let len = std::fs::metadata(&pdf).unwrap().len() as usize;
  std::fs::write(&pdf, vec![b'x'; len]).unwrap();
  std::fs::remove_file(import_pdf(&missing)).unwrap();
  let mut images = Vec::new();
  for nb in [&broken, &missing] {
    let out = nb.with_extension("png");
    let r = oxnote(&[
      "render".as_ref(),
      nb.as_os_str(),
      "--page".as_ref(),
      "1".as_ref(),
      "--out".as_ref(),
      out.as_os_str(),
      "--zoom".as_ref(),
      "0.5".as_ref(),
      "--bundled-font".as_ref(),
    ]);
    let stderr = String::from_utf8_lossy(&r.stderr);
    if !r.status.success() && stderr.contains("no GPU adapter") && std::env::var("OXNOTE_REQUIRE_GPU").is_err() {
      eprintln!("skipping render: {stderr}");
      let _ = std::fs::remove_dir_all(&dir);
      return;
    }
    assert!(r.status.success(), "{stderr}");
    images.push(image::open(&out).unwrap().into_rgba8());
  }
  let _ = std::fs::remove_dir_all(&dir);
  assert!(
    images[0] == images[1],
    "the broken PDF's page shows the preview, as with no PDF"
  );
}

fn walk(dir: &Path) -> Vec<std::path::PathBuf> {
  let mut files = Vec::new();
  for e in std::fs::read_dir(dir).unwrap() {
    let p = e.unwrap().path();
    if p.is_dir() {
      files.extend(walk(&p));
    } else {
      files.push(p);
    }
  }
  files
}
