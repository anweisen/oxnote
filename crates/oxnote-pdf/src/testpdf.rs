//! A minimal PDF writer for tests and the fixtures in `testdata/pdf/`: uncompressed content streams, the standard
//! Helvetica font, optional rotation and crop box. Output is deterministic.

use std::fmt::Write;

#[derive(Clone, Debug)]
pub struct TestPage {
  pub width: f32,
  pub height: f32,
  pub rotate: i32,
  pub crop: Option<[f32; 4]>,
  /// Resource name of the font (`F1`); renaming it changes the content stream like a LaTeX recompile does.
  pub font: String,
  pub content: String,
}

impl TestPage {
  pub fn a4(content: String) -> Self {
    Self {
      width: 595.0,
      height: 842.0,
      rotate: 0,
      crop: None,
      font: "F1".to_string(),
      content,
    }
  }
}

fn escape(s: &str) -> String {
  s.replace('\\', "\\\\").replace('(', "\\(").replace(')', "\\)")
}

/// Content that writes `lines` top down from (`x`, `top`) with font size `size`.
pub fn text_lines(font: &str, lines: &[String], x: f32, top: f32, size: f32) -> String {
  let mut s = format!("BT /{font} {size} Tf {} TL {x} {top} Td\n", size * 1.3);
  for l in lines {
    let _ = writeln!(s, "({}) Tj T*", escape(l));
  }
  s.push_str("ET\n");
  s
}

/// A filled grey rectangle (PDF coordinates, y up).
pub fn rect(x: f32, y: f32, w: f32, h: f32, grey: f32) -> String {
  format!("{grey} g {x} {y} {w} {h} re f 0 g\n")
}

/// The PDF file of `pages`.
pub fn build(pages: &[TestPage]) -> Vec<u8> {
  let mut out: Vec<u8> = b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n".to_vec();
  let mut offsets = Vec::new();
  let mut obj = |out: &mut Vec<u8>, body: &[u8]| {
    offsets.push(out.len());
    let n = offsets.len();
    out.extend_from_slice(format!("{n} 0 obj\n").as_bytes());
    out.extend_from_slice(body);
    out.extend_from_slice(b"\nendobj\n");
  };
  let page_obj = |i: usize| 4 + 2 * i;
  obj(&mut out, b"<< /Type /Catalog /Pages 2 0 R >>");
  let kids: Vec<String> = (0..pages.len()).map(|i| format!("{} 0 R", page_obj(i))).collect();
  obj(
    &mut out,
    format!("<< /Type /Pages /Kids [{}] /Count {} >>", kids.join(" "), pages.len()).as_bytes(),
  );
  obj(
    &mut out,
    b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
  );
  for (i, p) in pages.iter().enumerate() {
    let mut d = format!(
      "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {} {}] /Resources << /Font << /{} 3 0 R >> >> /Contents {} 0 R",
      p.width,
      p.height,
      p.font,
      page_obj(i) + 1
    );
    if p.rotate != 0 {
      let _ = write!(d, " /Rotate {}", p.rotate);
    }
    if let Some([a, b, c, e]) = p.crop {
      let _ = write!(d, " /CropBox [{a} {b} {c} {e}]");
    }
    d.push_str(" >>");
    obj(&mut out, d.as_bytes());
    let mut s = format!("<< /Length {} >>\nstream\n", p.content.len()).into_bytes();
    s.extend_from_slice(p.content.as_bytes());
    s.extend_from_slice(b"\nendstream");
    obj(&mut out, &s);
  }
  let xref = out.len();
  let mut x = format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1);
  for o in &offsets {
    let _ = writeln!(x, "{o:010} 00000 n ");
  }
  let _ = write!(
    x,
    "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
    offsets.len() + 1
  );
  out.extend_from_slice(x.as_bytes());
  out
}

const WORDS: &[&str] = &[
  "integral",
  "limit",
  "sequence",
  "function",
  "derivative",
  "theorem",
  "proof",
  "series",
  "converges",
  "bounded",
  "continuous",
  "interval",
  "metric",
  "space",
  "compact",
  "open",
  "closed",
  "set",
  "real",
  "number",
  "epsilon",
  "delta",
  "lemma",
  "definition",
  "example",
  "remark",
  "monotone",
  "sum",
  "product",
  "norm",
  "vector",
  "matrix",
  "linear",
  "map",
  "kernel",
  "image",
  "basis",
  "dimension",
  "field",
  "group",
  "order",
  "prime",
  "root",
  "power",
  "exponential",
  "logarithm",
  "sine",
  "cosine",
  "polynomial",
  "rational",
];

/// `n` pseudo-random words from `seed` (a fixed LCG, so fixtures are reproducible).
#[expect(clippy::indexing_slicing, reason = "the index is taken modulo WORDS.len()")]
pub fn words(seed: u64, n: usize) -> Vec<&'static str> {
  let mut x = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
  (0..n)
    .map(|_| {
      x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
      WORDS[((x >> 33) % WORDS.len() as u64) as usize]
    })
    .collect()
}

/// 24 lines of 8 words, line `i` from seed `seed * 100 + i`.
fn slide_lines(seed: u64) -> Vec<String> {
  (0..24).map(|i| words(seed * 100 + i, 8).join(" ")).collect()
}

fn text_page(font: &str, title: &str, lines: &[String]) -> TestPage {
  let mut all = vec![title.to_string(), String::new()];
  all.extend_from_slice(lines);
  let content = text_lines(font, &all, 72.0, 770.0, 11.0);
  let mut p = TestPage::a4(content);
  p.font = font.to_string();
  p
}

fn figure_page(font: &str, n: u32) -> TestPage {
  let mut c = String::new();
  for k in 0..6 {
    let k = k as f32;
    c.push_str(&rect(
      80.0 + k * 70.0,
      200.0,
      50.0,
      60.0 + k * 60.0 + n as f32 * 3.0,
      0.2 + k * 0.1,
    ));
  }
  c.push_str(&text_lines(font, &[format!("Figure {n}")], 250.0, 150.0, 14.0));
  let mut p = TestPage::a4(c);
  p.font = font.to_string();
  p
}

/// The old version of a lecture: 12 pages (title, text pages, a figure on page 6).
pub fn lecture_v1() -> Vec<u8> {
  build(&lecture_pages(1))
}

/// The new version: every content stream differs (font resource renamed), a page inserted after page 3, page 5
/// edited (a third of its lines), page 8 removed, a page appended. Expected alignment of old -> new:
/// 0-3 -> 0-3, 4 -> 5, 5 -> 6 (changed), 6 -> 7, 7 -> 8, 8 removed, 9-11 -> 9-11; new pages 4 and 12 inserted.
pub fn lecture_v2() -> Vec<u8> {
  build(&lecture_pages(2))
}

fn lecture_pages(version: u32) -> Vec<TestPage> {
  let f = if version == 1 { "F1" } else { "F2" };
  let page = |k: u64| -> TestPage {
    match k {
      0 => text_page(f, "Analysis I", &["Winter term lecture notes".to_string()]),
      6 => figure_page(f, 6),
      k => {
        let mut lines = slide_lines(k);
        if version == 2 && k == 5 {
          for (i, l) in lines.iter_mut().enumerate() {
            if i % 3 == 0 {
              *l = words(9000 + i as u64, 8).join(" ");
            }
          }
        }
        text_page(f, &format!("Section {k}"), &lines)
      }
    }
  };
  let mut pages: Vec<TestPage> = (0..12).map(page).collect();
  if version == 2 {
    pages.remove(8);
    pages.insert(4, text_page(f, "Section 3b", &slide_lines(103)));
    pages.push(text_page(f, "Appendix", &slide_lines(120)));
  }
  pages
}

/// Pages with special geometry and text: A4, letter rotated by 90 degrees, a crop box, `TJ` word spacing, an empty
/// page.
pub fn shapes() -> Vec<u8> {
  let mut rotated = TestPage::a4(rect(0.0, 0.0, 100.0, 50.0, 0.0));
  (rotated.width, rotated.height, rotated.rotate) = (612.0, 792.0, 90);
  let mut cropped = TestPage::a4(rect(100.0, 100.0, 100.0, 100.0, 0.0));
  cropped.crop = Some([50.0, 50.0, 350.0, 450.0]);
  let spaced =
    TestPage::a4("BT /F1 12 Tf 72 700 Td [(Hello) -600 (World)] TJ 0 -20 Td (Second) Tj ( line) Tj ET\n".to_string());
  let empty = TestPage::a4(String::new());
  build(&[
    TestPage::a4(text_lines("F1", &["Plain page".to_string()], 72.0, 770.0, 24.0)),
    rotated,
    cropped,
    spaced,
    empty,
  ])
}
