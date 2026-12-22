//! The highlighter on PDF text (M18-2): what becomes a mark on the line, and what stays as drawn.

use oxnote_core::{BlockContent, InkTool, NotebookId, PageId, Point, Rect, SectionId, Stroke};
use oxnote_editor::{Editor, InkStyle, PdfInsert, PointerKind, Sample, Tool};
use oxnote_pdf::testpdf::{self, TestPage, text_lines};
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
  // over the end of the column and a bit into the next one
  covers(&h.draw(&along(3, 100.0, 310.0))[0], (100.0, end), mark(3));
  h.thickness(30.0);
  let s = h.draw(&along(3, 100.0, 310.0));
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
