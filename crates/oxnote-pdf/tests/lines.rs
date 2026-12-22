//! Text lines of a page as boxes: where Helvetica's published widths put the glyphs.

use oxnote_pdf::testpdf::{self, TestPage, text_lines};
use oxnote_pdf::{PageLines, TextLine, open};

fn lines_of(page: TestPage) -> PageLines {
  open(testpdf::build(&[page])).unwrap().lines(0).unwrap()
}

/// Lines of an A4 page with `content` (PDF coordinates, y up; the page is 842 high).
fn lines(content: &str) -> Vec<TextLine> {
  lines_of(TestPage::a4(content.to_string())).lines
}

fn near(a: f32, b: f32) -> bool {
  (a - b).abs() < 0.01
}

fn span(l: &TextLine) -> (f32, f32) {
  l.span().unwrap()
}

#[test]
fn a_line_has_its_baseline_height_and_glyph_edges() {
  let l = lines("BT /F1 10 Tf 72 742 Td (Hey you) Tj ET");
  assert_eq!(l.len(), 1, "{l:?}");
  let l = &l[0];
  assert!(near(l.baseline, 100.0), "{l:?}");
  assert!(near(l.ascent, 7.5) && near(l.descent, 2.2), "{l:?}");
  // H 722, e 556, y 500, space 278, y 500, o 556, u 556
  let want = [
    [72.0, 79.22],
    [79.22, 84.78],
    [84.78, 89.78],
    [92.56, 97.56],
    [97.56, 103.12],
    [103.12, 108.68],
  ];
  assert_eq!(l.glyphs.len(), want.len(), "spaces are no glyphs: {l:?}");
  for (g, w) in l.glyphs.iter().zip(want) {
    assert!(near(g[0], w[0]) && near(g[1], w[1]), "{g:?}, not {w:?}");
  }
}

#[test]
fn every_text_line_of_a_page_is_one_line() {
  let f = open(testpdf::lecture_v1()).unwrap();
  for i in 0..f.page_count() {
    let text = f.text(i).unwrap();
    let boxes = f.lines(i).unwrap();
    assert_eq!(boxes.size, f.page_size(i).unwrap());
    let glyphs: Vec<usize> = boxes.lines.iter().map(|l| l.glyphs.len()).collect();
    let chars: Vec<usize> = text
      .lines()
      .map(|l| l.chars().filter(|c| !c.is_whitespace()).count())
      .filter(|n| *n > 0)
      .collect();
    assert_eq!(glyphs, chars, "page {i}");
  }
}

#[test]
fn two_columns_do_not_join() {
  let col = |x: f32| text_lines("F1", &["left column text".into(), "second line".into()], x, 700.0, 10.0);
  let l = lines(&(col(72.0) + &col(320.0)));
  assert_eq!(l.len(), 4, "{l:?}");
  assert!(l.iter().all(|l| span(l).1 < 300.0 || span(l).0 > 300.0));
  // a gap of justified text is no column: 1.9 heights stay together, 2.1 do not
  let gap = |heights: f32| {
    lines(&format!("BT /F1 10 Tf 72 700 Td [(a) {} (b)] TJ ET", -heights * 970.0))
      .iter()
      .map(|l| l.glyphs.len())
      .collect::<Vec<_>>()
  };
  assert_eq!((gap(1.9), gap(2.1)), (vec![2], vec![1, 1]));
}

#[test]
fn scripts_and_smaller_words_belong_to_their_line() {
  // x with a raised 2, a lowered i, then "is" in a smaller size on the baseline
  let l = lines(
    "BT /F1 12 Tf 72 700 Td (energy x) Tj /F1 8 Tf 4.5 Ts (2) Tj -2.5 Ts (i) Tj 0 Ts /F1 12 Tf ( and ) Tj /F1 7 Tf (is) \
     Tj ET",
  );
  assert_eq!(l.len(), 1, "{l:?}");
  assert_eq!(l[0].glyphs.len(), 7 + 2 + 3 + 2);
  assert!(near(l[0].ascent, 9.0) && near(l[0].baseline, 142.0), "{l:?}");
}

#[test]
fn a_drop_cap_and_a_heading_keep_their_own_height() {
  let l = lines(
    "BT /F1 40 Tf 72 676 Td (D) Tj ET BT /F1 10 Tf 12 TL 104 700 Td (rop caps span) Tj T* (three lines of) Tj T* \
     (the text) Tj ET",
  );
  let mut heights: Vec<f32> = l.iter().map(|l| l.height()).collect();
  heights.sort_by(f32::total_cmp);
  assert_eq!(l.len(), 4, "{l:?}");
  assert!(near(heights[2], 9.7) && near(heights[3], 38.8), "{heights:?}");
}

#[test]
fn text_that_is_not_upright_has_no_lines() {
  for (what, tm) in [
    ("vertical", "0 1 -1 0 300 300"),
    ("slanted by 5 degrees", "0.9962 0.0872 -0.0872 0.9962 100 300"),
    ("upside down", "-1 0 0 -1 300 300"),
    ("mirrored", "-1 0 0 1 300 300"),
  ] {
    let l = lines(&format!("BT /F1 12 Tf {tm} Tm (some text) Tj ET"));
    assert!(l.is_empty(), "{what}: {l:?}");
  }
  assert_eq!(lines("BT /F1 12 Tf 1 0 0.3 1 100 300 Tm (italic) Tj ET").len(), 1);
}

#[test]
fn page_rotation_and_crop_box_count() {
  // text written upwards on a page turned by 90 degrees reads horizontally
  let mut page = TestPage::a4("BT /F1 10 Tf 0 1 -1 0 200 72 Tm (turned) Tj ET".into());
  page.rotate = 90;
  let l = lines_of(page.clone());
  assert_eq!((l.size.width, l.size.height), (842.0, 595.0));
  assert_eq!(l.lines.len(), 1, "{l:?}");
  assert!(
    near(l.lines[0].baseline, 200.0) && near(span(&l.lines[0]).0, 72.0),
    "{l:?}"
  );
  page.content = "BT /F1 10 Tf 200 72 Td (sideways now) Tj ET".into();
  assert!(lines_of(page).lines.is_empty());

  let mut page = TestPage::a4("BT /F1 10 Tf 80 200 Td (in) Tj 0 -180 Td (outside) Tj ET".into());
  page.crop = Some([50.0, 50.0, 350.0, 450.0]);
  let l = lines_of(page).lines;
  assert_eq!(l.len(), 1, "{l:?}");
  assert!(near(l[0].baseline, 250.0) && near(span(&l[0]).0, 30.0), "{l:?}");
}

#[test]
fn a_font_size_that_cannot_be_right_gives_no_line() {
  // glyphs ten times as wide as the size allows, as Type 3 fonts with a matrix of their own have them
  assert!(lines("BT /F1 10 Tf 1000 Tz 72 700 Td (abc) Tj ET").is_empty());
  assert!(lines("BT /F1 0 Tf 72 700 Td (abc) Tj ET").is_empty());
}

#[test]
fn text_drawn_twice_is_one_line() {
  let once = lines("BT /F1 10 Tf 72 700 Td (bold) Tj ET");
  let twice = lines("BT /F1 10 Tf 72 700 Td (bold) Tj ET BT /F1 10 Tf 72.3 700 Td (bold) Tj ET");
  assert_eq!((once.len(), twice.len()), (1, 1));
  assert_eq!(once[0].glyphs.len(), twice[0].glyphs.len());
  let outlined = lines("BT /F1 10 Tf 2 Tr 72 700 Td (bold) Tj ET");
  assert_eq!(once, outlined);
}

#[test]
fn no_text_no_lines() {
  assert!(lines("").is_empty());
  assert!(lines(&testpdf::rect(10.0, 10.0, 300.0, 12.0, 0.2)).is_empty());
  assert!(lines("BT /F1 10 Tf 72 700 Td (   ) Tj ET").is_empty());
  // the invisible text of a scanned page counts
  assert_eq!(lines("BT /F1 10 Tf 3 Tr 72 700 Td (scanned) Tj ET").len(), 1);
}
