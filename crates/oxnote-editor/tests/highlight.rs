//! The highlighter on PDF text (M18-2): what becomes a mark on the line, and what stays as drawn.

use std::collections::HashMap;

use oxnote_core::{
  Block, BlockContent, InkTool, NotebookId, PageId, Point, Rect, SectionId, Size, Stroke, StrokeId, TextContent,
  TextItem,
};
use oxnote_editor::{Editor, InkStyle, Item, PdfInsert, PointerKind, Sample, Tool};
use oxnote_pdf::testpdf::{self, TestPage, text_lines};
use oxnote_pdf::{PageLines, TextLine};
use oxnote_store::{MemoryStorage, Op, Store};
use uuid::Uuid;

type Points = Vec<(f32, f32)>;

/// Where the PDF page is on the oxnote page.
const AT: Point = Point { x: 20.0, y: 30.0 };
const ALL: Rect = Rect {
  origin: Point { x: -1e6, y: -1e6 },
  size: oxnote_core::Size {
    width: 2e6,
    height: 2e6,
  },
};
/// Font size of the test text, the height of its lines and the distance between them.
const SIZE: f32 = 10.0;
const H: f32 = 9.7;
const STEP: f32 = 13.0;

struct Host {
  ed: Editor<MemoryStorage>,
  pdf: Vec<u8>,
}

fn host(pdf: Vec<u8>) -> Host {
  let mut store = Store::create(MemoryStorage::new(), NotebookId(Uuid::from_u128(1)), Uuid::from_u128(1)).unwrap();
  let (s, p) = (SectionId::new(), PageId::new());
  let ops = vec![
    Op::CreateSection {
      id: s,
      parent: None,
      pos: "a0".into(),
      name: "S".into(),
      color: None,
    },
    Op::CreatePage {
      id: p,
      section: s,
      pos: "a0".into(),
      title: "P".into(),
      level: 0,
      created_ms: None,
      modified_ms: None,
      author: None,
      background: None,
    },
  ];
  store.apply(ops, 0).unwrap();
  let mut ed = Editor::new(store);
  ed.open_page(p).unwrap();
  ed.insert_pdf(&pdf, AT, PdfInsert::default()).unwrap();
  let mut h = Host { ed, pdf };
  h.thickness(H);
  h.ed.set_tool(Tool::Highlighter).unwrap();
  h
}

impl Host {
  fn ready(mut self) -> Self {
    self.read_lines();
    self
  }

  /// What a host does after a frame.
  fn read_lines(&mut self) -> usize {
    let wanted = self.ed.pdf_lines_wanted(ALL).unwrap();
    let file = oxnote_pdf::open(self.pdf.clone()).unwrap();
    for (asset, index) in &wanted {
      self.ed.set_pdf_lines(*asset, *index, file.lines(*index).unwrap());
    }
    wanted.len()
  }

  fn thickness(&mut self, width: f32) {
    self.ed.set_style(InkStyle {
      width,
      ..InkStyle::highlighter()
    });
  }

  fn down_and_move(&mut self, path: &[(f32, f32)]) {
    let samples: Vec<Sample> = (path.iter().enumerate())
      .map(|(i, (x, y))| Sample::new(AT.x + x, AT.y + y, i as u32 * 8))
      .collect();
    self.ed.pointer_down(PointerKind::Pen, samples[0]).unwrap();
    self.ed.pointer_move(&samples[1..]).unwrap();
  }

  /// Draws `path` (points of the PDF page) and returns what the stroke became.
  fn draw(&mut self, path: &[(f32, f32)]) -> Vec<Stroke> {
    let before = self.strokes().len();
    self.down_and_move(path);
    self.ed.pointer_up().unwrap();
    self.strokes().split_off(before)
  }

  fn strokes(&self) -> Vec<Stroke> {
    let mut out = Vec::new();
    for b in self.ed.page().unwrap().blocks {
      if let BlockContent::Ink(ink) = b.content {
        assert!(b.anchor.is_some(), "ink on the PDF page is anchored to it");
        out.extend(ink.strokes);
      }
    }
    out
  }
}

/// What a stroke covers on the page.
fn drawn_rect(s: &Stroke) -> Rect {
  let r = s.bounds().unwrap();
  let m = oxnote_ink::max_radius(s);
  Rect::new(
    r.origin.x - m,
    r.origin.y - m,
    r.size.width + 2.0 * m,
    r.size.height + 2.0 * m,
  )
}

/// Whether the stroke covers x `x0..x1` and y `y0..y1`, up to the grid ink is stored on.
fn covers(s: &Stroke, (x0, x1): (f32, f32), (y0, y1): (f32, f32)) {
  let r = drawn_rect(s);
  let ok = |a: f32, b: f32| (a - b).abs() < 0.06;
  assert!(
    ok(r.origin.x, x0) && ok(r.right(), x1) && ok(r.origin.y, y0) && ok(r.bottom(), y1),
    "{r:?}, not x {x0}..{x1}, y {y0}..{y1}"
  );
}

/// A page with ten lines of 40 n, each 5.56 wide: x 100 to 322.4, first baseline at y 200.
fn text() -> Vec<u8> {
  let lines = vec!["n".repeat(40); 10];
  testpdf::build(&[TestPage::a4(text_lines("F1", &lines, 100.0, 642.0, SIZE))])
}

const N: f32 = 5.56;

fn x(glyph: usize) -> f32 {
  100.0 + N * glyph as f32
}

fn baseline(line: usize) -> f32 {
  200.0 + STEP * line as f32
}

/// The middle of the text of a line.
fn mid(line: usize) -> f32 {
  baseline(line) - 7.5 + 0.5 * H
}

/// The mark of a line with its padding.
fn mark(line: usize) -> (f32, f32) {
  (baseline(line) - 7.5 - 0.05 * H, baseline(line) + 2.2 + 0.05 * H)
}

/// `n` steps from `a` to `b`, moved off by `f` (0..1 along the way).
fn path(a: (f32, f32), b: (f32, f32), f: impl Fn(f32) -> (f32, f32)) -> Vec<(f32, f32)> {
  (0..=60)
    .map(|i| {
      let t = i as f32 / 60.0;
      let (dx, dy) = f(t);
      (a.0 + t * (b.0 - a.0) + dx, a.1 + t * (b.1 - a.1) + dy)
    })
    .collect()
}

fn along(line: usize, x0: f32, x1: f32) -> Vec<(f32, f32)> {
  path((x0, mid(line)), (x1, mid(line)), |_| (0.0, 0.0))
}

#[test]
fn a_stroke_along_a_line_marks_whole_glyphs_at_the_height_of_the_text() {
  let mut h = host(text()).ready();
  // from a third into glyph 3 (it counts) to a third into glyph 20 (it does not)
  let s = h.draw(&along(2, x(3) + 0.33 * N, x(20) + 0.33 * N));
  assert_eq!(s.len(), 1);
  assert_eq!(
    (s[0].tool, s[0].color),
    (InkTool::Highlighter, InkStyle::highlighter().color)
  );
  covers(&s[0], (x(3), x(20)), mark(2));
  // right to left, and past both ends of the line
  let s = h.draw(&along(4, 340.0, 85.0));
  covers(&s[0], (x(0), x(40)), mark(4));
}

#[test]
fn a_mark_narrower_than_high_ends_at_the_glyph_edges_too() {
  let mut h = host(text()).ready();
  let s = h.draw(&along(1, x(5), x(6) + 1.0));
  covers(&s[0], (x(5), x(6)), mark(1));
}

type Drift = Box<dyn Fn(f32) -> (f32, f32)>;

#[test]
fn drift_and_a_shaky_hand_still_count() {
  let mut h = host(text()).ready();
  let full = (x(0), x(40));
  let drifts: [(&str, Drift); 5] = [
    (
      "drifts away at the end",
      Box::new(|t: f32| (0.0, (t - 0.7).max(0.0) * 30.0)),
    ),
    ("rises by 1.5 degrees", Box::new(|t| (0.0, 3.0 - 6.0 * t))),
    ("shakes", Box::new(|t| (0.0, (t * 80.0).sin() * 1.5))),
    (
      "hooks at the start",
      Box::new(|t| (0.0, if t < 0.02 { -5.0 } else { 0.0 })),
    ),
    ("sags", Box::new(|t| (0.0, 8.0 * t * (1.0 - t)))),
  ];
  for (what, f) in drifts {
    let s = h.draw(&path((full.0, mid(3)), (full.1, mid(3)), f));
    assert_eq!(s.len(), 1, "{what}");
    covers(&s[0], full, mark(3));
  }
}

#[test]
fn the_thickness_decides_between_underline_one_line_and_several() {
  let mut h = host(text()).ready();
  let span = (x(2), x(30));
  // under a third of the line height: an underline, wherever in the line it was drawn
  h.thickness(0.32 * H);
  let w = 0.5 * 0.32 * H;
  for y in [baseline(3) + 3.5, baseline(3), mid(3)] {
    let s = h.draw(&path((span.0, y), (span.1, y), |_| (0.0, 0.0)));
    assert_eq!(s.len(), 1, "{y}");
    covers(&s[0], span, (baseline(3) - w, baseline(3) + w));
  }
  for k in [0.35, 1.0, 1.49] {
    h.thickness(k * H);
    let s = h.draw(&along(3, span.0, span.1));
    assert_eq!(s.len(), 1, "{k}");
    covers(&s[0], span, mark(3));
  }
  // 30 pt around the middle of line 3 cover it, all of its neighbours but a bit, and nothing of the next ones
  h.thickness(30.0);
  let s = h.draw(&along(3, span.0, span.1));
  assert_eq!(s.len(), 3);
  for (s, line) in s.iter().zip(2..) {
    covers(s, span, mark(line));
  }
  // a band that covers the neighbours by less than half marks the one line
  h.thickness(1.6 * H);
  assert_eq!(h.draw(&along(3, span.0, span.1)).len(), 1);
}

/// Strokes that mark nothing: each has to stay exactly the ink as drawn.
#[test]
fn everything_else_stays_as_drawn() {
  let mut h = host(text()).ready();
  let still = |_: f32| (0.0, 0.0);
  let (a, b) = (x(0), x(40));
  let tan = |deg: f32| deg.to_radians().tan();
  let mut corpus: Vec<(&str, f32, Points)> = Vec::new();
  let mut add = |what, width, p| corpus.push((what, width, p));
  for width in [2.0, H, 30.0] {
    add("diagonal over the text", width, path((a, mid(0)), (b, mid(9)), still));
    add(
      "13 degrees within a line",
      width,
      path((150.0, mid(4) - 3.0), (150.0 + 6.0 / tan(13.0), mid(4) + 3.0), still),
    );
    add(
      "vertical in the margin",
      width,
      path((90.0, mid(0)), (90.0, mid(9)), still),
    );
    add(
      "vertical over the text",
      width,
      path((200.0, mid(0)), (200.0, mid(9)), still),
    );
    add("across the margin", width, path((20.0, mid(4)), (92.0, mid(4)), still));
    add("below the text", width, path((a, 500.0), (b, 500.0), still));
    add(
      "mostly right of the text",
      width,
      path((280.0, mid(4)), (500.0, mid(4)), still),
    );
    add(
      "an arch",
      width,
      path((150.0, mid(4)), (270.0, mid(4)), |t| (0.0, -80.0 * t * (1.0 - t))),
    );
    add(
      "a wave",
      width,
      path((a, mid(4)), (b, mid(4)), |t| (0.0, 14.0 * (t * 25.0).sin())),
    );
    add(
      "a circle",
      width,
      path((200.0, mid(4)), (200.0, mid(4)), |t| {
        (15.0 * (t * 6.3).cos(), 15.0 * (t * 6.3).sin())
      }),
    );
    add("a dot", width, vec![(200.0, mid(4))]);
    add(
      "shorter than a glyph",
      width,
      path((x(10) + 0.5, mid(4)), (x(11) - 0.5, mid(4)), still),
    );
    add(
      "there and back on one line",
      width,
      [
        path((a, mid(4)), (b, mid(4)), still),
        path((b, mid(4)), (a, mid(4)), still),
      ]
      .concat(),
    );
    add(
      "back by two glyphs",
      width,
      [
        path((a, mid(4)), (250.0, mid(4)), still),
        path((250.0, mid(4)), (250.0 - 2.0 * N, mid(4)), still),
        path((250.0 - 2.0 * N, mid(4)), (b, mid(4)), still),
      ]
      .concat(),
    );
    add(
      "along a line, back and along the next",
      width,
      [
        path((a, mid(4)), (b, mid(4)), still),
        path((b, mid(4)), (a, mid(5)), still),
        path((a, mid(5)), (b, mid(5)), still),
      ]
      .concat(),
    );
    add(
      "a zigzag that scribbles over a word",
      width,
      (0..40)
        .map(|i| (150.0 + i as f32 * 0.8, mid(4) + if i % 2 == 0 { -5.0 } else { 5.0 }))
        .collect(),
    );
  }
  add(
    "a step from one line to the next",
    H,
    [
      path((a, mid(4)), (210.0, mid(4)), still),
      path((212.0, mid(5)), (b, mid(5)), still),
    ]
    .concat(),
  );
  for (what, width, path) in corpus {
    h.thickness(width);
    // no text lines: ink as drawn
    let mut plain = host(text());
    plain.thickness(width);
    let want = plain.draw(&path);
    let got = h.draw(&path);
    assert_eq!(got.len(), 1, "{what}, {width} pt");
    assert_eq!(
      (&got[0].points, got[0].width),
      (&want[0].points, width),
      "{what}, {width} pt"
    );
  }
}

#[test]
fn other_tools_other_places_and_pages_without_text_never_snap() {
  let line = along(3, x(0), x(40));
  let mut h = host(text()).ready();
  for tool in [Tool::Pen, Tool::Pencil] {
    h.ed.set_tool(tool).unwrap();
    assert!(h.draw(&line)[0].points.len() == 2 && h.strokes().last().unwrap().width < 3.0);
  }
  let mut blank = host(testpdf::build(&[TestPage::a4(testpdf::rect(
    100.0, 600.0, 200.0, 40.0, 0.5,
  ))]))
  .ready();
  let s = blank.draw(&line);
  assert_eq!((s.len(), s[0].width), (1, H));
  assert!((s[0].points.xy()[0][0] - x(0)).abs() < 0.1, "as drawn");
}

#[test]
fn a_page_without_its_lines_yet_keeps_the_ink_and_asks_once() {
  let mut h = host(text());
  let wanted = h.ed.pdf_lines_wanted(ALL).unwrap();
  assert_eq!(wanted.len(), 1);
  assert!(h.ed.pdf_lines_wanted(ALL).unwrap().is_empty(), "asked once");
  let line = along(3, x(1), x(9));
  assert!((h.draw(&line)[0].width - H).abs() < 0.01);
  h.ed.pdf_lines_later(wanted[0].0, wanted[0].1);
  assert_eq!(h.read_lines(), 1, "asked again");
  covers(&h.draw(&line)[0], (x(1), x(9)), mark(3));
  assert!(h.ed.pdf_lines_wanted(ALL).unwrap().is_empty(), "read once");
}

#[test]
fn only_pages_in_view_are_read_and_only_for_the_highlighter() {
  let mut h = host(testpdf::lecture_v1());
  let view = |page: f32| Rect::new(0.0, AT.y + page * 854.0 + 10.0, 600.0, 800.0);
  h.ed.set_tool(Tool::Pen).unwrap();
  assert!(h.ed.pdf_lines_wanted(view(2.0)).unwrap().is_empty());
  h.ed.set_tool(Tool::Highlighter).unwrap();
  let index = |w: Vec<(oxnote_core::AssetId, u32)>| w.into_iter().map(|(_, i)| i).collect::<Vec<_>>();
  assert_eq!(index(h.ed.pdf_lines_wanted(view(2.0)).unwrap()), [2]);
  assert_eq!(index(h.ed.pdf_lines_wanted(view(2.5)).unwrap()), [3]);
  let many = vec![TestPage::a4(String::new()); 40];
  let mut h = host(testpdf::build(&many));
  assert!(h.ed.pdf_lines_wanted(ALL).unwrap().is_empty(), "too small to mark");
}

#[test]
fn undo_gives_the_drawn_ink_back_and_then_removes_it() {
  for (width, marks) in [(H, 1), (30.0, 3)] {
    let mut plain = host(text());
    plain.thickness(width);
    let line = along(3, x(2) + 1.0, x(30));
    let drawn = plain.draw(&line).remove(0);
    let mut h = host(text()).ready();
    h.thickness(width);
    let clean = h.draw(&line);
    assert_eq!(clean.len(), marks);
    let reopened = |h: &Host| {
      let store = h.ed.store().unwrap();
      Store::open(store.storage().clone(), Uuid::from_u128(1))
        .unwrap()
        .notebook()
    };
    for _ in 0..2 {
      assert!(h.ed.undo().unwrap());
      let raw = h.strokes();
      assert_eq!(raw.len(), 1);
      assert_eq!(
        (&raw[0].points, raw[0].width, raw[0].id),
        (&drawn.points, width, clean[0].id)
      );
      assert_eq!(reopened(&h), h.ed.notebook());
      assert!(h.ed.undo().unwrap());
      assert!(h.strokes().is_empty());
      assert!(h.ed.redo().unwrap() && h.ed.redo().unwrap());
      assert_eq!(h.strokes(), clean);
      assert!(!h.ed.can_redo());
      assert_eq!(reopened(&h), h.ed.notebook());
    }
  }
}

#[test]
fn a_held_line_is_judged_by_its_ink_and_the_text_wins() {
  let mut h = host(text()).ready();
  let mut sloppy = path((x(1), mid(3)), (x(30), mid(3)), |t| (0.0, 1.5 * (t * 9.0).sin()));
  h.down_and_move(&sloppy);
  h.ed.pointer_rested(450).unwrap();
  assert!(h.ed.snapped());
  h.ed.pointer_up().unwrap();
  let s = h.strokes();
  assert_eq!(s.len(), 1);
  covers(&s[0], (x(1), x(30)), mark(3));
  assert!(h.ed.undo().unwrap());
  assert!(h.strokes()[0].points.len() > 2, "the ink, not the held line");
  // off the text the held line stays
  sloppy.iter_mut().for_each(|p| p.1 += 300.0);
  let before = h.strokes().len();
  h.down_and_move(&sloppy);
  h.ed.pointer_rested(450).unwrap();
  h.ed.pointer_up().unwrap();
  let s = h.strokes().split_off(before);
  assert_eq!((s.len(), s[0].width), (1, H));
}

#[test]
fn a_page_shown_larger_is_marked_where_its_text_is() {
  let mut h = host(text()).ready();
  let block = (h.ed.page().unwrap().blocks.iter())
    .find(|b| matches!(b.content, BlockContent::PdfPage(_)))
    .unwrap()
    .id;
  let k = 2.0;
  let rect = Rect::new(AT.x, AT.y, 595.0 * k, 842.0 * k);
  h.ed.set_block_bounds([(block, rect)].into());
  h.thickness(H * k);
  let p: Vec<_> = along(3, x(2), x(9)).into_iter().map(|(x, y)| (x * k, y * k)).collect();
  let s = h.draw(&p);
  covers(&s[0], (x(2) * k, x(9) * k), (mark(3).0 * k, mark(3).1 * k));
}

#[test]
fn one_column_is_marked_not_its_neighbour() {
  let lines = vec!["n".repeat(30); 10];
  let col = |x: f32| text_lines("F1", &lines, x, 642.0, SIZE);
  let mut h = host(testpdf::build(&[TestPage::a4(col(100.0) + &col(300.0))])).ready();
  let end = 100.0 + 30.0 * N;
  // over the end of the column and one glyph into the next one
  covers(&h.draw(&along(3, 100.0, 306.0))[0], (100.0, end), mark(3));
  h.thickness(30.0);
  let s = h.draw(&along(3, 100.0, 306.0));
  assert_eq!(s.len(), 3);
  assert!(s.iter().all(|s| drawn_rect(s).right() < 300.0));
  // over both: neither has 60 % of it
  h.thickness(H);
  assert_eq!(h.draw(&along(5, 100.0, 300.0 + 30.0 * N))[0].width, H);
}

#[test]
fn a_replaced_pdf_is_read_anew_and_marks_move_with_their_page() {
  let mut h = host(testpdf::lecture_v1());
  let view = |page: f32| Rect::new(0.0, AT.y + page * 854.0 + 10.0, 600.0, 800.0);
  let old = h.ed.pdf_lines_wanted(view(4.0)).unwrap();
  let file = oxnote_pdf::open(testpdf::lecture_v1()).unwrap();
  h.ed.set_pdf_lines(old[0].0, 4, file.lines(4).unwrap());
  let l = file.lines(4).unwrap().lines[3].clone();
  let (a, b) = l.span().unwrap();
  let y = 4.0 * 854.0 + 0.5 * (l.top() + l.bottom());
  let s = h.draw(&path((a, y), (b, y), |_| (0.0, 0.0)));
  assert!((s[0].width - 1.1 * l.height()).abs() < 0.01);
  let doc = h.ed.notebook().documents[0].id;
  let plan = h.ed.replace_pdf_plan(doc, testpdf::lecture_v2()).unwrap();
  h.ed.apply_replace(&plan, true).unwrap();
  assert_eq!(h.strokes(), s, "on its page, which is the sixth now");
  let new = h.ed.pdf_lines_wanted(view(5.0)).unwrap();
  assert_eq!(new.len(), 1);
  assert!(new[0].0 != old[0].0 && new[0].1 == 5);
}

/// Lines of 40 n every `step` points, the first baseline at y 200.
fn spaced(step: f32) -> Vec<u8> {
  let line = ["n".repeat(40)];
  let content: String = (0..10)
    .map(|i| text_lines("F1", &line, 100.0, 642.0 - i as f32 * step, SIZE))
    .collect();
  testpdf::build(&[TestPage::a4(content)])
}

/// A stroke thick enough for several lines marks those its band covers by more than half, wherever its middle is.
#[test]
fn a_thick_stroke_marks_the_lines_it_covers_at_every_height() {
  for step in [12.0, 13.0, 15.0, 18.0, 20.0, 24.0] {
    let mut h = host(spaced(step)).ready();
    for width in [17.0, 1.01 * step, 1.5 * step, 2.0 * step, 3.0 * step] {
      if width <= 1.5 * H {
        continue;
      }
      h.thickness(width);
      for i in 0..40 {
        let at = |line: usize| mid(0) + line as f32 * step;
        let y = at(4) + step * i as f32 / 40.0;
        let overlap = |l: usize| (at(l) + 0.5 * H).min(y + 0.5 * width) - (at(l) - 0.5 * H).max(y - 0.5 * width);
        // ink is stored on a grid
        if (0..10).any(|l| (overlap(l) - 0.5 * H).abs() < 0.05) {
          continue;
        }
        let want: Vec<usize> = (0..10).filter(|l| overlap(*l) > 0.5 * H).collect();
        let what = format!("step {step}, {width} pt wide, height {i}/40");
        assert!(!want.is_empty() || width < step, "{what}");
        let s = h.draw(&path((x(2), y), (x(30), y), |_| (0.0, 0.0)));
        if want.is_empty() {
          assert_eq!((s.len(), s[0].width), (1, width), "{what}");
          continue;
        }
        assert_eq!(s.len(), want.len(), "{what}");
        for (s, l) in s.iter().zip(want) {
          covers(s, (x(2), x(30)), (at(l) - 0.55 * H, at(l) + 0.55 * H));
        }
      }
    }
  }
}

/// A mark covers one line only, so ink over other text beside it would be lost: such a stroke stays as drawn.
#[test]
fn a_stroke_over_other_text_beside_the_line_stays_as_drawn() {
  // one row of cells: x, glyphs, offset of its baseline
  type Cells = &'static [(f32, usize, f32)];
  let corpus: [(&str, Cells, (f32, f32)); 8] = [
    (
      "two cells of a table",
      &[(100.0, 30, 0.0), (300.0, 15, 0.0)],
      (100.0, 383.0),
    ),
    (
      "the same from the right",
      &[(100.0, 30, 0.0), (300.0, 15, 0.0)],
      (383.0, 100.0),
    ),
    (
      "a label and two numbers",
      &[(60.0, 7, 0.0), (100.0, 40, 0.0), (360.0, 5, 0.0), (420.0, 5, 0.0)],
      (100.0, 390.0),
    ),
    (
      "part of the next column",
      &[(60.0, 40, 0.0), (303.0, 40, 0.0)],
      (60.0, 410.0),
    ),
    (
      "two glyphs of the next cell",
      &[(100.0, 30, 0.0), (300.0, 15, 0.0)],
      (100.0, 311.0),
    ),
    (
      "a cell of one glyph",
      &[(100.0, 30, 0.0), (300.0, 1, 0.0)],
      (100.0, 312.0),
    ),
    (
      "a column on another grid",
      &[(100.0, 30, 0.0), (300.0, 15, 6.5)],
      (100.0, 383.0),
    ),
    (
      "the end of a cell before",
      &[(100.0, 15, 0.0), (210.0, 30, 0.0)],
      (150.0, 377.0),
    ),
  ];
  for (what, cells, (from, to)) in corpus {
    let content: String = (0..8)
      .flat_map(|row| cells.iter().map(move |c| (row, c)))
      .map(|(row, (x, n, dy))| text_lines("F1", &["n".repeat(*n)], *x, 642.0 - row as f32 * STEP - dy, SIZE))
      .collect();
    let mut h = host(testpdf::build(&[TestPage::a4(content)])).ready();
    for width in [2.0, H, 14.0, 22.7, 30.0] {
      h.thickness(width);
      let y = if width < H / 3.0 { baseline(3) + 1.0 } else { mid(3) };
      let s = h.draw(&path((from, y), (to, y), |_| (0.0, 0.0)));
      assert_eq!((s.len(), s[0].width), (1, width), "{what}, {width} pt");
      let r = s[0].bounds().unwrap();
      let ends = (r.origin.x - from.min(to)).abs() + (r.right() - from.max(to)).abs();
      assert!(ends < 0.1, "{what}, {width} pt: {r:?}");
    }
  }
}

/// This device with three marks from one stroke, the stroke as drawn, and another device that has them too.
fn two_devices() -> (Host, Stroke, Vec<Stroke>, Editor<MemoryStorage>) {
  let line = along(3, x(2) + 1.0, x(30));
  let mut h = host(text()).ready();
  h.thickness(30.0);
  let marks = h.draw(&line);
  assert_eq!(marks.len(), 3);
  assert!(h.ed.undo().unwrap());
  let drawn = h.strokes().remove(0);
  assert!(h.ed.redo().unwrap());
  let storage = h.ed.store().unwrap().storage().clone();
  let mut other = Editor::new(Store::open(storage, Uuid::from_u128(2)).unwrap());
  other.open_page(h.ed.page_id().unwrap()).unwrap();
  (h, drawn, marks, other)
}

/// The other device deletes or moves strokes, then this one sees it.
fn elsewhere(h: &mut Host, other: &mut Editor<MemoryStorage>, ids: &[StrokeId], delete: bool) {
  let copy = |from: &Store<MemoryStorage>, to: &mut Editor<MemoryStorage>| {
    let target = to.store_mut().unwrap().storage_mut();
    for (path, data) in from.storage().files() {
      if target.files().get(path).is_none_or(|d| d.len() < data.len()) {
        target.put(path, data.clone());
      }
    }
    to.refresh().unwrap();
  };
  copy(h.ed.store().unwrap(), other);
  let blocks = other.page().unwrap().blocks;
  let ink = blocks
    .iter()
    .find(|b| matches!(b.content, BlockContent::Ink(_)))
    .unwrap();
  other.select(ids.iter().map(|id| Item::Stroke(ink.id, *id)).collect());
  match delete {
    true => other.delete_selection().unwrap(),
    false => other.move_selection(0.0, 150.0).unwrap(),
  }
  copy(other.store().unwrap(), &mut h.ed);
}

fn ids(strokes: &[Stroke]) -> Vec<StrokeId> {
  strokes.iter().map(|s| s.id).collect()
}

#[test]
fn undo_after_another_device_deleted_marks_gives_the_drawn_ink_back_once() {
  for gone in [&[0][..], &[1], &[2], &[0, 1], &[1, 2], &[0, 2]] {
    let (mut h, drawn, marks, mut other) = two_devices();
    let left: Vec<Stroke> = (0..3).filter(|i| !gone.contains(i)).map(|i| marks[i].clone()).collect();
    let deleted: Vec<_> = gone.iter().map(|i| marks[*i].id).collect();
    elsewhere(&mut h, &mut other, &deleted, true);
    assert_eq!(h.strokes(), left, "{gone:?}");
    for _ in 0..2 {
      assert!(h.ed.undo().unwrap());
      assert_eq!(
        h.strokes(),
        std::slice::from_ref(&drawn),
        "{gone:?}: the drawn ink alone"
      );
      assert!(h.ed.redo().unwrap());
      assert_eq!(h.strokes(), left, "{gone:?}: what was there before the undo");
    }
    assert!(h.ed.undo().unwrap() && h.ed.undo().unwrap());
    assert!(h.strokes().is_empty(), "{gone:?}");
  }
  let (mut h, _, marks, mut other) = two_devices();
  elsewhere(&mut h, &mut other, &ids(&marks), true);
  assert!(!h.ed.undo().unwrap(), "deleted elsewhere: nothing comes back");
  assert!(h.strokes().is_empty());
}

#[test]
fn undo_after_another_device_moved_a_mark_keeps_it_alone() {
  for i in 0..3 {
    let (mut h, _, marks, mut other) = two_devices();
    elsewhere(&mut h, &mut other, &[marks[i].id], false);
    let before = h.strokes();
    assert_ne!(before, marks);
    let moved = before.iter().find(|s| s.id == marks[i].id).unwrap().clone();
    for _ in 0..2 {
      assert!(h.ed.undo().unwrap());
      assert_eq!(
        h.strokes(),
        std::slice::from_ref(&moved),
        "mark {i}: no drawn ink beside it"
      );
      assert!(h.ed.redo().unwrap());
      let mut back = h.strokes();
      back.sort_by_key(|s| before.iter().position(|b| b.id == s.id));
      assert_eq!(back, before, "mark {i}");
    }
    h.ed.undo().unwrap();
    h.ed.undo().unwrap();
    assert_eq!(
      h.strokes(),
      std::slice::from_ref(&moved),
      "mark {i}: the first step is gone too"
    );
  }
}

#[test]
fn redo_after_another_device_changed_the_drawn_ink_adds_no_marks() {
  for delete in [true, false] {
    let (mut h, drawn, _, mut other) = two_devices();
    assert!(h.ed.undo().unwrap());
    elsewhere(&mut h, &mut other, &[drawn.id], delete);
    let before = h.strokes();
    assert_eq!(before.len(), usize::from(!delete));
    assert!(!h.ed.redo().unwrap());
    assert_eq!(h.strokes(), before, "deleted: {delete}");
  }
}

/// Pages in view with more text than the budget: each is read once and all of them mark. Out of view they make room.
#[test]
fn pages_in_view_keep_their_lines_whatever_they_take() {
  let mut h = host(testpdf::build(&vec![TestPage::a4(String::new()); 6]));
  // the most text a page gets lines for, no two glyphs on one line: 1.2 MB
  let page = PageLines {
    size: Size::new(595.0, 842.0),
    lines: (0..30_000)
      .map(|i| TextLine {
        baseline: 200.0 + i as f32,
        ascent: 7.5,
        descent: 2.2,
        glyphs: vec![[100.0, 105.0]].into(),
      })
      .collect(),
  };
  let first_five = Rect::new(0.0, AT.y, 600.0, 4.5 * 854.0);
  let wanted = h.ed.pdf_lines_wanted(first_five).unwrap();
  assert_eq!(wanted.len(), 5);
  for (asset, index) in wanted {
    h.ed.set_pdf_lines(asset, index, page.clone());
  }
  assert!(h.ed.pdf_lines_bytes() > 5_900_000);
  for frame in 0..3 {
    assert!(
      h.ed.pdf_lines_wanted(first_five).unwrap().is_empty(),
      "frame {frame}: read again"
    );
  }
  let (bytes, asset) = (h.ed.pdf_lines_bytes(), h.ed.notebook().documents[0].asset);
  h.ed.set_pdf_lines(asset, 0, page.clone());
  assert_eq!(h.ed.pdf_lines_bytes(), bytes, "the same page counts once");
  let last = Rect::new(0.0, AT.y + 5.2 * 854.0, 600.0, 100.0);
  assert_eq!(h.ed.pdf_lines_wanted(last).unwrap().len(), 1);
  assert!(
    h.ed.pdf_lines_bytes() <= 4 * 1024 * 1024,
    "out of view: within the budget"
  );
}

/// A picture hides the text below it: a stroke that starts on it stays as drawn and above it. Beside the picture
/// strokes still mark the text, in the topmost layer, each with its undo step back to the drawn ink.
#[test]
fn a_picture_over_the_text_is_not_marked_through() {
  let mut h = host(text()).ready();
  h.draw(&along(0, x(3), x(20)));
  let png = b"\x89PNG\r\n\x1a\n0123456789";
  let at = Point::new(AT.x + 90.0, AT.y + mid(3) - 4.0);
  h.ed.insert_image(png, (400, 100), at, 0.0, None).unwrap();
  h.ed.set_tool(Tool::Highlighter).unwrap();
  let layers = |h: &Host| -> Vec<usize> {
    let blocks = h.ed.page().unwrap().blocks;
    let ink = blocks.iter().filter_map(|b| match &b.content {
      BlockContent::Ink(ink) => Some(ink.strokes.len()),
      _ => None,
    });
    ink.collect()
  };
  let y = mid(5) + 2.0;
  let s = h.draw(&path((x(3), y), (x(20), y), |_| (0.0, 0.0)));
  assert_eq!(layers(&h), [1, 1]);
  assert!((s[0].bounds().unwrap().origin.y - y).abs() < 0.06, "as drawn");
  let s = h.draw(&along(1, x(3), x(20)));
  covers(&s[0], (x(3), x(20)), mark(1));
  assert_eq!(layers(&h), [1, 2]);
  assert!(h.ed.undo().unwrap());
  assert_eq!(layers(&h), [1, 2], "the drawn ink");
  assert!(h.ed.undo().unwrap());
  assert_eq!(layers(&h), [1, 1]);
}

/// The same for a picture inside a text box, where the whole box counts, as for the layer the ink goes to (M18-5).
#[test]
fn a_picture_in_a_text_box_is_not_marked_through() {
  for with_picture in [true, false] {
    let mut h = host(text()).ready();
    let page = h.ed.page_id().unwrap();
    let mut items = vec![TextItem::Paragraph(Default::default())];
    if with_picture {
      items.push(TextItem::Image(Default::default()));
    }
    let at = Point::new(AT.x, AT.y + mid(3) - 4.0);
    let block = Block::new(at, BlockContent::Text(TextContent { items }));
    let id = block.id;
    let pos = "a5".to_string();
    let op = Op::CreateBlock { page, pos, block };
    h.ed.store_mut().unwrap().apply(vec![op], 0).unwrap();
    h.ed.open_page(page).unwrap();
    h.ed
      .set_block_bounds(HashMap::from([(id, Rect::new(at.x, at.y, 400.0, 100.0))]));
    h.read_lines();
    let y = mid(5) + 2.0;
    let drawn = path((x(3), y), (x(20), y), |_| (0.0, 0.0));
    let s = h.draw(&drawn);
    match with_picture {
      true => assert!((s[0].bounds().unwrap().origin.y - y).abs() < 0.06, "as drawn"),
      false => covers(&s[0], (x(3), x(20)), mark(5)),
    }
    // beside the box
    let s = h.draw(&along(1, x(3), x(20)));
    covers(&s[0], (x(3), x(20)), mark(1));
  }
}
