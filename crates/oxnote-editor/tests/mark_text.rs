//! The highlighter marks typed text (M18-11): shared snapping rules with M18-2, real text layouts (wrapped, lists,
//! mixed sizes, moved boxes), colour matching, second pass, cross-block strokes, eraser, undo/redo, two-device
//! merges, read-only, open text box, stale layout safety, and character-preservation property test.

use oxnote_canvas::{CanvasOptions, PagePreparer, PreparedPage};
use oxnote_core::{
  Alignment, Block, BlockContent, BlockId, Color, InkTool, ListKind, ListMarker, MemoryAssetStore, Notebook,
  NotebookId, PageId, Paragraph, Point, Rect, SectionId, Size, Stroke, Table, TableCell, TableRow, TextContent,
  TextItem, TextRun, TextStyle,
};
use oxnote_editor::{
  Editor, EditorError, InkStyle, Item, PdfInsert, PointerKind, Sample, TextBoxLine, TextLinesRequest, Tool,
  highlighter_text_color,
};
use oxnote_pdf::testpdf::{self, TestPage, text_lines as pdf_text_lines};
use oxnote_store::{MemoryStorage, Op, Store};
use uuid::Uuid;

const AT: Point = Point { x: 40.0, y: 60.0 };
const ALL: Rect = Rect {
  origin: Point { x: -1e6, y: -1e6 },
  size: Size {
    width: 2e6,
    height: 2e6,
  },
};

struct Host {
  ed: Editor<MemoryStorage>,
  preparer: PagePreparer,
  page: PageId,
}

fn new_host() -> Host {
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
  // opened like by an app: only then edits wait in a pause
  let store = Store::open(store.into_storage(), Uuid::from_u128(1)).unwrap();
  let mut ed = Editor::new(store);
  ed.open_page(p).unwrap();
  ed.set_tool(Tool::Highlighter).unwrap();
  Host {
    ed,
    preparer: PagePreparer::without_gpu(CanvasOptions {
      system_fonts: false,
      ..Default::default()
    }),
    page: p,
  }
}

fn para(text: &str) -> TextItem {
  TextItem::Paragraph(Paragraph {
    runs: vec![TextRun::plain(text)],
    ..Default::default()
  })
}

fn path_pts(a: (f32, f32), b: (f32, f32), f: impl Fn(f32) -> (f32, f32)) -> Vec<(f32, f32)> {
  (0..=60)
    .map(|i| {
      let t = i as f32 / 60.0;
      let (dx, dy) = f(t);
      (a.0 + t * (b.0 - a.0) + dx, a.1 + t * (b.1 - a.1) + dy)
    })
    .collect()
}

impl Host {
  fn add_text(&mut self, pos: &str, at: Point, width: Option<f32>, items: Vec<TextItem>) -> BlockId {
    let mut block = Block::new(at, BlockContent::Text(TextContent { items }));
    block.size = width.map(|w| Size::new(w, 0.0));
    let id = block.id;
    let op = Op::CreateBlock {
      page: self.page,
      pos: pos.into(),
      block,
    };
    self.ed.store_mut().unwrap().apply(vec![op], 0).unwrap();
    self.ed.open_page(self.page).unwrap();
    self.sync_layout();
    id
  }

  fn build_scene(&mut self) -> PreparedPage {
    let page = self.ed.page().unwrap();
    let ctx = self.ed.page_context();
    let assets = MemoryAssetStore::default();
    self.preparer.prepare(&page, &ctx, &assets)
  }

  fn sync_layout(&mut self) -> PreparedPage {
    let scene = self.build_scene();
    self.ed.set_block_bounds(scene.block_rects().clone());
    scene
  }

  fn hand_in(&mut self, wanted: Vec<TextLinesRequest>) {
    if wanted.is_empty() {
      return;
    }
    let scene = self.build_scene();
    for (id, band) in wanted {
      if let Some(lines) = scene.text_lines(id, band) {
        self.ed.set_text_lines(id, lines);
      }
    }
  }

  fn sync_text_lines_for_lift(&mut self) {
    let wanted = self.ed.text_lines_for_lift().unwrap();
    self.hand_in(wanted);
  }

  fn sync_text_lines_for_eraser(&mut self, samples: &[Sample]) {
    let wanted = self.ed.text_lines_for_eraser(samples).unwrap();
    self.hand_in(wanted);
  }

  fn set_highlighter(&mut self, color: Color, width: f32) {
    self.ed.set_tool(Tool::Highlighter).unwrap();
    self.ed.set_style(InkStyle {
      color,
      width,
      ..InkStyle::highlighter()
    });
  }

  /// Draws `pts` in page coordinates with the current tool (syncing text lines as a real host does).
  fn draw_page(&mut self, pts: &[(f32, f32)]) {
    let samples: Vec<Sample> = pts
      .iter()
      .enumerate()
      .map(|(i, &(x, y))| Sample::new(x, y, i as u32 * 8))
      .collect();
    if self.ed.tool() == Tool::Eraser {
      self.sync_text_lines_for_eraser(&samples[..1]);
    }
    self.ed.pointer_down(PointerKind::Pen, samples[0]).unwrap();
    if samples.len() > 1 {
      self.sync_text_lines_for_eraser(&samples[1..]);
      self.ed.pointer_move(&samples[1..]).unwrap();
    }
    self.sync_text_lines_for_lift();
    self.ed.pointer_up().unwrap();
  }

  fn line_mid(&mut self, block: BlockId, item: usize, line_idx: usize) -> (f32, f32, f32, f32) {
    let scene = self.build_scene();
    let origin = scene.block_rects()[&block].origin;
    let lines = scene.text_lines(block, None).unwrap();
    let matching: Vec<_> = lines.lines.iter().filter(|l| l.item == item).collect();
    let l = matching[line_idx];
    let (x0, x1) = l.span().unwrap();
    let mid_y = 0.5 * (l.top() + l.bottom());
    (origin.x + x0, origin.x + x1, origin.y + mid_y, l.height())
  }

  fn lines_of(&mut self, block: BlockId) -> Vec<TextBoxLine> {
    self.build_scene().text_lines(block, None).unwrap().lines
  }

  /// Draws `pts` with the highlighter at `width`, its colour as it is.
  fn draw(&mut self, pts: &[(f32, f32)], width: f32) {
    let color = self.ed.style(InkTool::Highlighter).color;
    self.set_highlighter(color, width);
    self.draw_page(pts);
  }

  fn text_content(&self, block: BlockId) -> TextContent {
    match self.ed.block(block).unwrap().content {
      BlockContent::Text(t) => t,
      _ => panic!("not text"),
    }
  }

  fn strokes(&self) -> Vec<Stroke> {
    let mut out = Vec::new();
    for b in self.ed.page().unwrap().blocks {
      if let BlockContent::Ink(ink) = b.content {
        out.extend(ink.strokes);
      }
    }
    out
  }
}

fn nth(text: &TextContent, item: usize) -> &Paragraph {
  match &text.items[item] {
    TextItem::Paragraph(p) => p,
    _ => panic!("no paragraph"),
  }
}

/// Highlighted slices of `p` as `(text, highlight_color)` runs.
fn highlight_runs(p: &Paragraph) -> Vec<(String, Option<Color>)> {
  let mut out: Vec<(String, Option<Color>)> = Vec::new();
  for r in &p.runs {
    match out.last_mut() {
      Some((t, hl)) if *hl == r.style.highlight => t.push_str(&r.text),
      _ => out.push((r.text.clone(), r.style.highlight)),
    }
  }
  out
}

#[test]
fn highlighter_marks_typed_text_as_style_with_no_ink_and_matching_color() {
  let mut h = new_host();
  let id = h.add_text("a0", AT, None, vec![para("Hello world today")]);
  let scene = h.build_scene();
  let lines = scene.text_lines(id, None).unwrap();
  let line = &lines.lines[0];
  let origin = scene.block_rects()[&id].origin;
  // Cover "world" (chars 6..11 -> non-space glyphs 5..10).
  let g_start = line.chars.iter().position(|&(c0, _)| c0 == 6).unwrap();
  let g_end = line.chars.iter().position(|&(_, c1)| c1 == 11).unwrap();
  let x0 = origin.x + line.glyphs[g_start][0] + 0.5;
  let x1 = origin.x + line.glyphs[g_end][1] - 0.5;
  let y = origin.y + 0.5 * (line.top() + line.bottom());

  let marker = InkStyle::highlighter().color;
  h.set_highlighter(marker, line.height());
  let _ = h.ed.take_delta();
  h.draw_page(&path_pts((x0, y), (x1, y), |_| (0.0, 0.0)));

  assert!(h.strokes().is_empty(), "no ink stroke stored");
  let delta = h.ed.take_delta();
  assert!(delta.changed_blocks.contains(&id), "change reported at once at lift");
  assert!(delta.added_strokes.is_empty());

  let want_hl = highlighter_text_color(marker);
  let tc = h.text_content(id);
  let p = nth(&tc, 0);
  assert_eq!(p.plain_text(), "Hello world today");
  assert_eq!(
    highlight_runs(p),
    vec![
      ("Hello ".into(), None),
      ("world".into(), Some(want_hl)),
      (" today".into(), None),
    ]
  );
}

#[test]
fn wrapped_lists_mixed_sizes_and_moved_text_boxes() {
  let mut h = new_host();
  let wrapped = "alpha beta gamma delta epsilon zeta eta theta iota kappa";
  let list_p = Paragraph {
    level: 1,
    list: Some(ListMarker {
      kind: ListKind::Bullet,
      format: None,
      start: None,
    }),
    runs: vec![TextRun::plain("indented list item")],
    ..Default::default()
  };
  let mixed_p = Paragraph {
    runs: vec![
      TextRun {
        text: "tiny ".into(),
        style: TextStyle {
          size: Some(10.0),
          ..Default::default()
        },
        link: None,
      },
      TextRun {
        text: "LARGE".into(),
        style: TextStyle {
          size: Some(22.0),
          bold: true,
          ..Default::default()
        },
        link: None,
      },
    ],
    ..Default::default()
  };
  let id = h.add_text(
    "a0",
    AT,
    Some(180.0),
    vec![para(wrapped), TextItem::Paragraph(list_p), TextItem::Paragraph(mixed_p)],
  );
  let yellow = InkStyle::highlighter().color;
  let want = highlighter_text_color(yellow);

  // 1. Mark second visual line of wrapped paragraph.
  let (x0, x1, y, lh) = h.line_mid(id, 0, 1);
  h.set_highlighter(yellow, lh);
  h.draw_page(&path_pts((x0, y), (x1, y), |_| (0.0, 0.0)));
  assert!(h.strokes().is_empty());
  let p0 = nth(&h.text_content(id), 0).clone();
  assert_eq!(p0.plain_text(), wrapped);
  assert!(p0.runs.iter().any(|r| r.style.highlight == Some(want)));
  assert!(
    p0.runs.iter().any(|r| r.style.highlight.is_none()),
    "only line 2 marked"
  );

  // 2. Mark indented bullet list item.
  let (x0, x1, y, lh) = h.line_mid(id, 1, 0);
  h.set_highlighter(yellow, lh);
  h.draw_page(&path_pts((x0, y), (x1, y), |_| (0.0, 0.0)));
  assert!(h.strokes().is_empty());
  assert_eq!(
    highlight_runs(nth(&h.text_content(id), 1)),
    vec![("indented list item".into(), Some(want))]
  );

  // 3. Mark mixed-size paragraph (preserves bold and font sizes).
  let (x0, x1, y, lh) = h.line_mid(id, 2, 0);
  h.set_highlighter(yellow, lh * 0.8);
  h.draw_page(&path_pts((x0, y), (x1, y), |_| (0.0, 0.0)));
  assert!(h.strokes().is_empty());
  let p2 = nth(&h.text_content(id), 2).clone();
  assert_eq!(p2.plain_text(), "tiny LARGE");
  assert!(p2.runs.iter().all(|r| r.style.highlight == Some(want)));
  assert!(
    p2.runs
      .iter()
      .any(|r| r.text == "LARGE" && r.style.bold && r.style.size == Some(22.0))
  );

  // 4. Move the text box and mark the first line at its new place.
  h.ed.select(vec![Item::Block(id)]);
  h.ed.move_selection(120.0, 90.0).unwrap();
  h.sync_layout();
  let (x0, x1, y, lh) = h.line_mid(id, 0, 0);
  h.set_highlighter(yellow, lh);
  h.draw_page(&path_pts((x0, y), (x1, y), |_| (0.0, 0.0)));
  assert!(h.strokes().is_empty(), "snapped after move");
  let runs = highlight_runs(nth(&h.text_content(id), 0));
  assert_eq!(runs[0].1, Some(want));
}

#[test]
fn second_pass_same_color_other_color_and_partly_marked_text() {
  let mut h = new_host();
  let id = h.add_text("a0", AT, None, vec![para("one two three four")]);
  let (x0, x1, y, lh) = h.line_mid(id, 0, 0);
  let mid_x = 0.5 * (x0 + x1);
  let yellow = Color::rgb(255, 235, 0);
  let pink = Color::rgb(255, 110, 200);
  let hl_yellow = highlighter_text_color(yellow);
  let hl_pink = highlighter_text_color(pink);

  // First pass: mark first half yellow.
  h.set_highlighter(yellow, lh);
  h.draw_page(&path_pts((x0, y), (mid_x, y), |_| (0.0, 0.0)));
  let after_first = h.text_content(id);
  let undo_before = h.ed.undo_len();

  // Second pass with the exact same colour over the exact same text: no-op (no ink, no extra undo step).
  h.draw_page(&path_pts((x0, y), (mid_x, y), |_| (0.0, 0.0)));
  assert!(h.strokes().is_empty());
  assert_eq!(h.text_content(id), after_first);
  assert_eq!(
    h.ed.undo_len(),
    undo_before,
    "idempotent second pass pushes no undo step"
  );

  // Partly marked text: extend yellow across the full line -> whole line becomes yellow.
  h.draw_page(&path_pts((x0, y), (x1, y), |_| (0.0, 0.0)));
  assert!(h.strokes().is_empty());
  assert_eq!(
    highlight_runs(nth(&h.text_content(id), 0)),
    vec![("one two three four".into(), Some(hl_yellow))]
  );

  // Another colour over first half replaces yellow with pink, leaving second half yellow.
  h.set_highlighter(pink, lh);
  h.draw_page(&path_pts((x0, y), (mid_x, y), |_| (0.0, 0.0)));
  assert!(h.strokes().is_empty());
  let runs = highlight_runs(nth(&h.text_content(id), 0));
  assert_eq!(runs.len(), 2);
  assert_eq!(runs[0].1, Some(hl_pink));
  assert_eq!(runs[1].1, Some(hl_yellow));
}

#[test]
fn shared_negative_examples_of_m18_2_stay_as_ink() {
  let mut h = new_host();
  let lines: Vec<TextItem> = (0..10).map(|_| para(&"n".repeat(40))).collect();
  let id = h.add_text("a0", AT, None, lines);
  let (x0, x1, y0, lh) = h.line_mid(id, 0, 0);
  let (_, _, y4, _) = h.line_mid(id, 4, 0);
  let (_, _, y5, _) = h.line_mid(id, 5, 0);
  let (_, _, y9, _) = h.line_mid(id, 9, 0);
  let glyph = (x1 - x0) / 40.0;
  let tan = |deg: f32| deg.to_radians().tan();
  let still = |_: f32| (0.0, 0.0);

  type Points = Vec<(f32, f32)>;
  let mut corpus: Vec<(&str, f32, Points)> = Vec::new();
  for width in [lh, 30.0] {
    corpus.push(("diagonal over text", width, path_pts((x0, y0), (x1, y9), still)));
    corpus.push((
      "13 degrees within line",
      width,
      path_pts((x0 + 40.0, y4 - 3.0), (x0 + 40.0 + 6.0 / tan(13.0), y4 + 3.0), still),
    ));
    corpus.push((
      "vertical in margin",
      width,
      path_pts((x0 - 10.0, y0), (x0 - 10.0, y9), still),
    ));
    corpus.push((
      "vertical over text",
      width,
      path_pts((x0 + 80.0, y0), (x0 + 80.0, y9), still),
    ));
    corpus.push(("below text", width, path_pts((x0, y9 + 80.0), (x1, y9 + 80.0), still)));
    corpus.push((
      "an arch",
      width,
      path_pts((x0 + 30.0, y4), (x0 + 150.0, y4), |t| (0.0, -80.0 * t * (1.0 - t))),
    ));
    corpus.push((
      "a wave",
      width,
      path_pts((x0, y4), (x1, y4), |t| (0.0, 14.0 * (t * 25.0).sin())),
    ));
    corpus.push((
      "a circle",
      width,
      path_pts((x0 + 80.0, y4), (x0 + 80.0, y4), |t| {
        (15.0 * (t * 6.3).cos(), 15.0 * (t * 6.3).sin())
      }),
    ));
    corpus.push(("a dot", width, vec![(x0 + 80.0, y4)]));
    corpus.push((
      "shorter than a glyph",
      width,
      path_pts((x0 + 10.0 * glyph + 0.5, y4), (x0 + 11.0 * glyph - 0.5, y4), still),
    ));
    corpus.push((
      "there and back",
      width,
      [path_pts((x0, y4), (x1, y4), still), path_pts((x1, y4), (x0, y4), still)].concat(),
    ));
    corpus.push((
      "back by two glyphs",
      width,
      [
        path_pts((x0, y4), (x0 + 120.0, y4), still),
        path_pts((x0 + 120.0, y4), (x0 + 120.0 - 2.2 * glyph, y4), still),
        path_pts((x0 + 120.0 - 2.2 * glyph, y4), (x1, y4), still),
      ]
      .concat(),
    ));
    corpus.push((
      "along line, back, next line",
      width,
      [
        path_pts((x0, y4), (x1, y4), still),
        path_pts((x1, y4), (x0, y5), still),
        path_pts((x0, y5), (x1, y5), still),
      ]
      .concat(),
    ));
    corpus.push((
      "zigzag scribble",
      width,
      (0..40)
        .map(|i| (x0 + 40.0 + i as f32 * 0.8, y4 + if i % 2 == 0 { -5.0 } else { 5.0 }))
        .collect(),
    ));
  }
  // Thin highlighter (< 1/3 line height) also stays as drawn ink on typed text.
  corpus.push((
    "too thin for text highlight",
    0.25 * lh,
    path_pts((x0, y4), (x1, y4), still),
  ));

  let before_content = h.text_content(id);
  for (what, width, pts) in corpus {
    let before = h.strokes().len();
    h.set_highlighter(InkStyle::highlighter().color, width);
    h.draw_page(&pts);
    assert_eq!(h.strokes().len(), before + 1, "{what}, {width} pt must stay ink");
    assert_eq!(
      h.text_content(id),
      before_content,
      "{what}, {width} pt must not mark text"
    );
  }
}

#[test]
fn stroke_across_two_text_boxes_or_text_and_pdf_stays_as_ink() {
  // Two side-by-side text boxes on the same line.
  let mut h = new_host();
  let left = h.add_text("a0", Point::new(40.0, 60.0), None, vec![para("left box text")]);
  let right = h.add_text("a1", Point::new(160.0, 60.0), None, vec![para("right box text")]);
  let (lx0, _, ly, lh) = h.line_mid(left, 0, 0);
  let (_, rx1, _, _) = h.line_mid(right, 0, 0);
  h.set_highlighter(InkStyle::highlighter().color, lh);
  h.draw_page(&path_pts((lx0, ly), (rx1, ly), |_| (0.0, 0.0)));
  assert_eq!(h.strokes().len(), 1, "crossing two text boxes stays ink");
  assert!(nth(&h.text_content(left), 0).runs[0].style.highlight.is_none());
  assert!(nth(&h.text_content(right), 0).runs[0].style.highlight.is_none());

  // Text box beside a PDF page on the same baseline.
  let mut h = new_host();
  let pdf = testpdf::build(&[TestPage::a4(pdf_text_lines("F1", &["n".repeat(25)], 20.0, 770.0, 11.0))]);
  let pdf_at = Point::new(220.0, 0.0);
  h.ed.insert_pdf(&pdf, pdf_at, PdfInsert::default()).unwrap();
  let file = oxnote_pdf::open(pdf.clone()).unwrap();
  let pdf_lines = file.lines(0).unwrap();
  let pdf_line = &pdf_lines.lines[0];
  let pdf_y = pdf_at.y + 0.5 * (pdf_line.top() + pdf_line.bottom());
  let tb = h.add_text("a5", Point::new(40.0, pdf_y - 7.0), None, vec![para("typed text here")]);
  h.ed.set_tool(Tool::Highlighter).unwrap();
  for (asset, idx) in h.ed.pdf_lines_wanted(ALL).unwrap() {
    h.ed.set_pdf_lines(asset, idx, file.lines(idx).unwrap());
  }
  let (tx0, _, ty, tlh) = h.line_mid(tb, 0, 0);
  let px1 = pdf_at.x + pdf_line.span().unwrap().1;
  h.set_highlighter(InkStyle::highlighter().color, tlh);
  h.draw_page(&path_pts((tx0, ty), (px1, ty), |_| (0.0, 0.0)));
  assert_eq!(h.strokes().len(), 1, "crossing text box and PDF stays ink");
  assert!(nth(&h.text_content(tb), 0).runs[0].style.highlight.is_none());
}

#[test]
fn undo_gives_drawn_ink_back_then_removes_it_and_redoes() {
  let mut h = new_host();
  let id = h.add_text("a0", AT, None, vec![para("undo restore test")]);
  let (x0, x1, y, lh) = h.line_mid(id, 0, 0);
  let orig = h.text_content(id);
  let marker = InkStyle::highlighter().color;
  h.set_highlighter(marker, lh);
  h.draw_page(&path_pts((x0, y), (x1, y), |t| (0.0, 1.2 * (t * 8.0).sin())));

  let marked = h.text_content(id);
  assert_ne!(marked, orig);
  assert!(h.strokes().is_empty());

  let reopened = |h: &Host| {
    let store = h.ed.store().unwrap();
    Store::open(store.storage().clone(), Uuid::from_u128(1))
      .unwrap()
      .notebook()
  };

  for _ in 0..2 {
    // Undo #1: highlight gone, raw drawn stroke appears.
    assert!(h.ed.undo().unwrap());
    assert_eq!(h.text_content(id), orig);
    let raw = h.strokes();
    assert_eq!(raw.len(), 1);
    assert_eq!(raw[0].tool, InkTool::Highlighter);
    assert!(raw[0].points.len() > 2, "raw drawn ink restored");
    assert_eq!(reopened(&h), h.ed.notebook());

    // Undo #2: raw stroke gone too.
    assert!(h.ed.undo().unwrap());
    assert_eq!(h.text_content(id), orig);
    assert!(h.strokes().is_empty());
    assert_eq!(reopened(&h), h.ed.notebook());

    // Redo #1: raw stroke back.
    assert!(h.ed.redo().unwrap());
    assert_eq!(h.text_content(id), orig);
    assert_eq!(h.strokes().len(), 1);

    // Redo #2: raw stroke gone, highlight back.
    assert!(h.ed.redo().unwrap());
    assert_eq!(h.text_content(id), marked);
    assert!(h.strokes().is_empty());
    assert_eq!(reopened(&h), h.ed.notebook());
  }
}

#[test]
fn eraser_removes_marked_words_and_undoes_in_one_step() {
  let mut h = new_host();
  let id = h.add_text("a0", AT, None, vec![para("quick brown fox jumps")]);
  let (x0, x1, y, lh) = h.line_mid(id, 0, 0);
  let yellow = InkStyle::highlighter().color;
  let want = highlighter_text_color(yellow);
  h.set_highlighter(yellow, lh);
  h.draw_page(&path_pts((x0, y), (x1, y), |_| (0.0, 0.0)));
  assert_eq!(
    highlight_runs(nth(&h.text_content(id), 0)),
    vec![("quick brown fox jumps".into(), Some(want))]
  );

  // Locate "brown" (chars 6..11) and drag the eraser across it.
  let scene = h.build_scene();
  let origin = scene.block_rects()[&id].origin;
  let lines = scene.text_lines(id, None).unwrap();
  let line = &lines.lines[0];
  let g_mid = line.chars.iter().position(|&(c0, _)| c0 == 8).unwrap();
  let bx = origin.x + 0.5 * (line.glyphs[g_mid][0] + line.glyphs[g_mid][1]);

  h.ed.set_tool(Tool::Eraser).unwrap();
  h.draw_page(&path_pts((bx - 2.0, y), (bx + 2.0, y), |_| (0.0, 0.0)));

  let p = nth(&h.text_content(id), 0).clone();
  assert_eq!(p.plain_text(), "quick brown fox jumps");
  assert_eq!(
    highlight_runs(&p),
    vec![
      ("quick".into(), Some(want)),
      (" brown ".into(), None),
      ("fox jumps".into(), Some(want)),
    ]
  );

  // One undo restores the erased highlight on "brown".
  assert!(h.ed.undo().unwrap());
  assert_eq!(
    highlight_runs(nth(&h.text_content(id), 0)),
    vec![("quick brown fox jumps".into(), Some(want))]
  );
}

#[test]
fn two_devices_mark_and_type_merge_without_losing_characters() {
  let mut h = new_host();
  let id = h.add_text("a0", AT, None, vec![para("hello world")]);

  // Device 2 opens the same notebook.
  let mut other = fork(&h);

  // Device 1 highlights "world" (without seeing Device 2 yet).
  let scene = h.build_scene();
  let origin = scene.block_rects()[&id].origin;
  let line = &scene.text_lines(id, None).unwrap().lines[0];
  let g0 = line.chars.iter().position(|&(c0, _)| c0 == 6).unwrap();
  let g1 = line.chars.iter().position(|&(_, c1)| c1 == 11).unwrap();
  let y = origin.y + 0.5 * (line.top() + line.bottom());
  h.set_highlighter(InkStyle::highlighter().color, line.height());
  h.draw_page(&path_pts(
    (origin.x + line.glyphs[g0][0], y),
    (origin.x + line.glyphs[g1][1], y),
    |_| (0.0, 0.0),
  ));

  // Concurrently Device 2 opens the text box and types "!" at the end.
  other.set_tool(Tool::Text).unwrap();
  other.text_click(Point::new(AT.x + 5.0, AT.y + 5.0)).unwrap();
  other.text_insert("!").unwrap();
  other.text_blur().unwrap();

  // Exchange logs in both directions.
  bring(&h.ed, &mut other);
  other.refresh().unwrap();
  bring(&other, &mut h.ed);
  h.ed.refresh().unwrap();

  let p1 = nth(&h.text_content(id), 0).clone();
  let p2 = match other.block(id).unwrap().content {
    BlockContent::Text(t) => nth(&t, 0).clone(),
    _ => panic!(),
  };
  assert_eq!(p1, p2, "both devices converge identically");
  assert_eq!(p1.plain_text(), "hello world!", "typed character preserved");
  let want = highlighter_text_color(InkStyle::highlighter().color);
  assert!(
    p1.runs
      .iter()
      .any(|r| r.text.contains("world") && r.style.highlight == Some(want)),
    "highlight preserved across merge: {:?}",
    p1.runs
  );

  // Undo #1 on Device 1 after Device 2 edited the same paragraph must NOT add drawn ink beside the highlight!
  let _ = h.ed.undo().unwrap();
  let has_hl = nth(&h.text_content(id), 0)
    .runs
    .iter()
    .any(|r| r.style.highlight.is_some());
  assert!(
    !(has_hl && !h.strokes().is_empty()),
    "highlight and drawn ink never coexist"
  );
}

#[test]
fn read_only_notebook_and_open_text_box() {
  // Read-only notebook refuses highlighter and eraser.
  let mut h = new_host();
  let id = h.add_text("a0", AT, None, vec![para("readonly text")]);
  let nb: Notebook = h.ed.notebook();
  let mut ro = Editor::read_only(&nb);
  ro.open_page(h.page).unwrap();
  ro.set_tool(Tool::Highlighter).unwrap();
  assert!(matches!(
    ro.pointer_down(PointerKind::Pen, Sample::new(AT.x, AT.y, 0)),
    Err(EditorError::ReadOnly)
  ));
  ro.set_tool(Tool::Eraser).unwrap();
  assert!(matches!(
    ro.pointer_down(PointerKind::Pen, Sample::new(AT.x, AT.y, 0)),
    Err(EditorError::ReadOnly)
  ));

  // Open text box: typing then switching to highlighter commits the text first and snaps to the new text!
  h.ed.set_tool(Tool::Text).unwrap();
  h.ed.text_click(Point::new(AT.x + 5.0, AT.y + 5.0)).unwrap();
  h.ed.text_insert(" extra").unwrap();
  assert!(h.ed.text_caret().is_some());
  h.ed.set_tool(Tool::Highlighter).unwrap();
  assert!(
    h.ed.text_caret().is_none(),
    "leaving text tool closes and writes the box"
  );
  h.sync_layout();
  let (x0, x1, y, lh) = h.line_mid(id, 0, 0);
  h.set_highlighter(InkStyle::highlighter().color, lh);
  h.draw_page(&path_pts((x0, y), (x1, y), |_| (0.0, 0.0)));
  assert!(h.strokes().is_empty());
  let want = highlighter_text_color(InkStyle::highlighter().color);
  assert_eq!(
    highlight_runs(nth(&h.text_content(id), 0)),
    vec![("readonly text extra".into(), Some(want))]
  );
}

#[test]
fn property_marking_and_erasing_never_changes_characters_or_other_styles() {
  let mut h = new_host();
  let samples = [
    Paragraph {
      runs: vec![
        TextRun {
          text: "Über ".into(),
          style: TextStyle {
            bold: true,
            ..Default::default()
          },
          link: None,
        },
        TextRun {
          text: "café ".into(),
          style: TextStyle {
            italic: true,
            color: Some(Color::rgb(20, 90, 180)),
            ..Default::default()
          },
          link: Some("https://example.com".into()),
        },
        TextRun::plain("naïve résumé 12345"),
      ],
      alignment: Alignment::Left,
      ..Default::default()
    },
    Paragraph {
      runs: vec![TextRun::plain(
        "wrapped second paragraph with multiple words to test bounds",
      )],
      ..Default::default()
    },
  ];
  let id = h.add_text(
    "a0",
    AT,
    Some(190.0),
    samples.into_iter().map(TextItem::Paragraph).collect(),
  );
  let original_plain = h.text_content(id).plain_text();
  let strip_hl = |tc: &TextContent| -> TextContent {
    let mut c = tc.clone();
    for item in &mut c.items {
      if let TextItem::Paragraph(p) = item {
        for r in &mut p.runs {
          r.style.highlight = None;
        }
        // normalize adjacent runs after stripping highlight
        let mut merged: Vec<TextRun> = Vec::new();
        for r in p.runs.drain(..) {
          match merged.last_mut() {
            Some(last) if last.style == r.style && last.link == r.link => last.text.push_str(&r.text),
            _ => merged.push(r),
          }
        }
        p.runs = merged;
      }
    }
    c
  };
  let baseline_without_hl = strip_hl(&h.text_content(id));

  let scene = h.build_scene();
  let origin = scene.block_rects()[&id].origin;
  let lines = scene.text_lines(id, None).unwrap();
  let colors = [
    Color::rgb(255, 235, 0),
    Color::rgb(90, 230, 90),
    Color::rgb(90, 200, 255),
    Color::rgb(255, 110, 200),
  ];
  let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
  let mut next = || {
    state ^= state << 13;
    state ^= state >> 7;
    state ^= state << 17;
    state
  };
  let color_at = |tc: &TextContent, line: &TextBoxLine, x: f32| {
    let g = line.glyphs.iter().position(|g| 0.5 * (g[0] + g[1]) >= x)?;
    let (at, _) = line.chars[g];
    let TextItem::Paragraph(p) = &tc.items[line.item] else {
      return None;
    };
    let mut styles = p.runs.iter().flat_map(|r| r.text.chars().map(|_| r.style.highlight));
    styles.nth(at as usize).flatten()
  };
  let (mut marked, mut erased) = (0, 0);
  for step in 0..80 {
    let line = &lines.lines[(next() as usize) % lines.lines.len()];
    let (lx0, lx1) = line.span().unwrap();
    let f0 = (next() % 100) as f32 / 100.0;
    let f1 = (next() % 100) as f32 / 100.0;
    let (a, b) = (lx0 + f0.min(f1) * (lx1 - lx0), lx0 + f0.max(f1) * (lx1 - lx0));
    let y = origin.y + 0.5 * (line.top() + line.bottom());
    let color = (step % 3 != 2).then(|| colors[(next() as usize) % colors.len()]);
    match color {
      None => h.ed.set_tool(Tool::Eraser).unwrap(),
      Some(c) => h.set_highlighter(c, line.height()),
    }
    let (before, ink) = (h.text_content(id), h.strokes().len());
    h.draw_page(&path_pts((origin.x + a, y), (origin.x + b, y), |_| (0.0, 0.0)));
    let now = h.text_content(id);
    // the glyph in the middle of the stroke
    let mid = 0.5 * (a + b) - 0.5 * (lx1 - lx0) / line.glyphs.len() as f32;
    match color {
      Some(c) if h.strokes().len() == ink => {
        marked += 1;
        assert_eq!(
          color_at(&now, line, mid),
          Some(highlighter_text_color(c)),
          "step {step}"
        );
      }
      Some(_) => assert!(
        now == before && b - a < 15.0,
        "step {step}: only a short stroke stays ink"
      ),
      None => {
        erased += usize::from(now != before);
        assert_eq!(color_at(&now, line, mid), None, "step {step}");
      }
    }
    assert_eq!(now.plain_text(), original_plain, "step {step} altered characters");
    assert_eq!(
      strip_hl(&now),
      baseline_without_hl,
      "step {step} altered non-highlight styles or links"
    );
  }
  assert!(marked >= 35 && erased >= 15, "{marked} marked, {erased} erased");
}

#[test]
fn held_highlighter_over_typed_text_snaps_to_text_and_undoes_to_raw() {
  let mut h = new_host();
  let id = h.add_text("a0", AT, None, vec![para("hold to straighten test")]);
  let (x0, x1, y, lh) = h.line_mid(id, 0, 0);
  h.set_highlighter(InkStyle::highlighter().color, lh);
  let pts = path_pts((x0, y), (x1, y), |t| (0.0, 1.4 * (t * 9.0).sin()));
  let samples: Vec<Sample> = pts
    .iter()
    .enumerate()
    .map(|(i, &(x, y))| Sample::new(x, y, i as u32 * 8))
    .collect();
  h.ed.pointer_down(PointerKind::Pen, samples[0]).unwrap();
  h.ed.pointer_move(&samples[1..]).unwrap();
  h.ed.pointer_rested(450).unwrap();
  assert!(h.ed.snapped(), "held stroke snapped to straight line");
  h.sync_text_lines_for_lift();
  h.ed.pointer_up().unwrap();
  assert!(h.strokes().is_empty(), "typed text mark wins over held line");
  let want = highlighter_text_color(InkStyle::highlighter().color);
  assert_eq!(
    highlight_runs(nth(&h.text_content(id), 0)),
    vec![("hold to straighten test".into(), Some(want))]
  );
  assert!(h.ed.undo().unwrap());
  assert!(
    h.strokes()[0].points.len() > 2,
    "undo gives back raw ink, not held line"
  );
}

#[test]
fn thick_highlighter_marks_multiple_wrapped_lines_and_bridges_wrap_space() {
  let mut h = new_host();
  let text = "alpha beta gamma delta epsilon zeta eta theta";
  let id = h.add_text("a0", AT, Some(130.0), vec![para(text)]);
  let (x0, x1, y0, lh) = h.line_mid(id, 0, 0);
  let (_, _, y1, _) = h.line_mid(id, 0, 1);
  let mid_y = 0.5 * (y0 + y1);
  h.set_highlighter(InkStyle::highlighter().color, 2.2 * lh);
  h.draw_page(&path_pts((x0, mid_y), (x1, mid_y), |_| (0.0, 0.0)));
  assert!(h.strokes().is_empty());
  let want = highlighter_text_color(InkStyle::highlighter().color);
  let runs = highlight_runs(nth(&h.text_content(id), 0));
  // Both wrapped lines are covered continuously across the wrap space between them.
  assert!(
    runs.iter().any(|(t, hl)| *hl == Some(want) && t.contains("delta")),
    "runs: {runs:?}"
  );
  // First two wrapped lines bridged into a single highlighted run (no unhighlighted space gap).
  let hl_runs: Vec<_> = runs.iter().filter(|(_, hl)| hl.is_some()).collect();
  assert_eq!(hl_runs.len(), 1, "wrap space bridged cleanly: {runs:?}");
}

#[test]
fn text_box_over_pdf_and_picture_hiding_text_box() {
  let mut h = new_host();
  let pdf = testpdf::build(&[TestPage::a4(pdf_text_lines(
    "F1",
    &vec!["n".repeat(35); 6],
    40.0,
    770.0,
    11.0,
  ))]);
  let pdf_at = Point::new(0.0, 0.0);
  h.ed.insert_pdf(&pdf, pdf_at, PdfInsert::default()).unwrap();
  let file = oxnote_pdf::open(pdf.clone()).unwrap();
  // Text box sitting ON TOP of the PDF page (pos "a5" > PDF block's pos).
  let pdf_lines = file.lines(0).unwrap();
  let y_pdf0 = 0.5 * (pdf_lines.lines[0].top() + pdf_lines.lines[0].bottom());
  let tb = h.add_text("a5", Point::new(50.0, y_pdf0 - 7.0), None, vec![para("note on pdf")]);
  h.ed.set_tool(Tool::Highlighter).unwrap();
  for (asset, idx) in h.ed.pdf_lines_wanted(ALL).unwrap() {
    h.ed.set_pdf_lines(asset, idx, file.lines(idx).unwrap());
  }
  // Highlighting the text box's own line marks the text box (no ink on PDF).
  let (tx0, tx1, ty, tlh) = h.line_mid(tb, 0, 0);
  h.set_highlighter(InkStyle::highlighter().color, tlh);
  h.draw_page(&path_pts((tx0, ty), (tx1, ty), |_| (0.0, 0.0)));
  assert!(h.strokes().is_empty());
  let want = highlighter_text_color(InkStyle::highlighter().color);
  assert_eq!(
    highlight_runs(nth(&h.text_content(tb), 0)),
    vec![("note on pdf".into(), Some(want))]
  );
  // Picture placed ABOVE the text box hides it: neither highlighter nor eraser touches the hidden text.
  let png = b"\x89PNG\r\n\x1a\n0123456789";
  h.ed
    .insert_image(png, (300, 100), Point::new(40.0, ty - 20.0), 0.0, None)
    .unwrap();
  h.sync_layout();
  h.ed.set_tool(Tool::Eraser).unwrap();
  h.draw_page(&path_pts((tx0, ty), (tx1, ty), |_| (0.0, 0.0)));
  assert_eq!(
    highlight_runs(nth(&h.text_content(tb), 0)),
    vec![("note on pdf".into(), Some(want))],
    "eraser does not erase text hidden below a picture"
  );
}

#[test]
fn stale_lines_after_remote_edit_stay_as_ink_and_undo_after_delete_is_noop() {
  let mut h = new_host();
  let id = h.add_text("a0", AT, None, vec![para("original line")]);
  let (x0, x1, y, lh) = h.line_mid(id, 0, 0);
  let scene = h.build_scene();
  let stale = scene.text_lines(id, None).unwrap();

  // Another device edits the text box while this device is mid-stroke.
  let mut other = fork(&h);
  other.set_tool(Tool::Text).unwrap();
  other.text_click(Point::new(AT.x + 5.0, AT.y + 5.0)).unwrap();
  other.text_insert(" changed").unwrap();
  other.text_blur().unwrap();

  h.set_highlighter(InkStyle::highlighter().color, lh);
  let pts = path_pts((x0, y), (x1, y), |_| (0.0, 0.0));
  let samples: Vec<Sample> = pts
    .iter()
    .enumerate()
    .map(|(i, &(x, y))| Sample::new(x, y, i as u32 * 8))
    .collect();
  h.ed.pointer_down(PointerKind::Pen, samples[0]).unwrap();
  h.ed.pointer_move(&samples[1..]).unwrap();
  // Remote logs arrive into storage right before lift, while stale lines are handed in.
  bring(&other, &mut h.ed);
  h.ed.refresh().unwrap();
  h.ed.set_text_lines(id, stale);
  h.ed.pointer_up().unwrap();
  // Must stay as ink rather than applying stale offsets onto the edited text!
  assert_eq!(h.strokes().len(), 1, "stale layout refuses to mark modified text");
  assert!(
    nth(&h.text_content(id), 0)
      .runs
      .iter()
      .all(|r| r.style.highlight.is_none())
  );

  // Now mark cleanly, then other device deletes the text box: undo #1 must do nothing (no stray ink).
  h.sync_layout();
  let (x0, x1, y, lh) = h.line_mid(id, 0, 0);
  h.set_highlighter(InkStyle::highlighter().color, lh);
  let strokes_before = h.strokes().len();
  h.draw_page(&path_pts((x0, y), (x1, y), |_| (0.0, 0.0)));
  assert_eq!(h.strokes().len(), strokes_before);

  bring(&h.ed, &mut other);
  other.refresh().unwrap();
  other.select(vec![Item::Block(id)]);
  other.delete_selection().unwrap();
  bring(&other, &mut h.ed);
  h.ed.refresh().unwrap();
  assert!(!h.ed.undo().unwrap(), "undo after remote block delete is a no-op");
  assert_eq!(h.strokes().len(), strokes_before, "no drawn stroke added after delete");
}

#[test]
fn eraser_combines_ink_and_text_in_one_undo_step_and_crosses_bold_runs() {
  let mut h = new_host();
  let p = Paragraph {
    runs: vec![
      TextRun::plain("one "),
      TextRun {
        text: "tw".into(),
        style: TextStyle {
          bold: true,
          ..Default::default()
        },
        link: None,
      },
      TextRun::plain("o three"),
    ],
    ..Default::default()
  };
  let id = h.add_text("a0", AT, None, vec![TextItem::Paragraph(p)]);
  let (x0, x1, y, lh) = h.line_mid(id, 0, 0);
  let want = highlighter_text_color(InkStyle::highlighter().color);
  h.set_highlighter(InkStyle::highlighter().color, lh);
  h.draw_page(&path_pts((x0, y), (x1, y), |_| (0.0, 0.0)));
  // Draw an ink pen stroke beside the word.
  h.ed.set_tool(Tool::Pen).unwrap();
  h.draw_page(&path_pts((x1 + 15.0, y - 4.0), (x1 + 15.0, y + 4.0), |_| (0.0, 0.0)));
  assert_eq!(h.strokes().len(), 1);

  // Locate "two" (chars 4..7, split across bold "tw" and plain "o") and swipe eraser through it and the pen stroke.
  let scene = h.build_scene();
  let origin = scene.block_rects()[&id].origin;
  let line = &scene.text_lines(id, None).unwrap().lines[0];
  let g_two = line.chars.iter().position(|&(c0, _)| c0 == 5).unwrap();
  let tx = origin.x + 0.5 * (line.glyphs[g_two][0] + line.glyphs[g_two][1]);
  h.ed.set_tool(Tool::Eraser).unwrap();
  h.draw_page(&path_pts((tx, y), (x1 + 20.0, y), |_| (0.0, 0.0)));

  assert!(h.strokes().is_empty(), "pen stroke erased");
  let runs = highlight_runs(nth(&h.text_content(id), 0));
  assert_eq!(runs, vec![("one".into(), Some(want)), (" two three".into(), None)]);

  // One single undo restores BOTH the pen stroke AND the text highlight!
  assert!(h.ed.undo().unwrap());
  assert_eq!(h.strokes().len(), 1);
  assert_eq!(
    highlight_runs(nth(&h.text_content(id), 0)),
    vec![("one two three".into(), Some(want))]
  );
}

#[test]
fn palm_retract_takes_back_touch_highlight_on_typed_text() {
  let mut h = new_host();
  let id = h.add_text("a0", AT, None, vec![para("touch palm test")]);
  let orig = h.text_content(id);
  let (x0, x1, y, lh) = h.line_mid(id, 0, 0);
  h.set_highlighter(InkStyle::highlighter().color, lh);
  let pts = path_pts((x0, y), (x1, y), |_| (0.0, 0.0));
  let samples: Vec<Sample> = pts
    .iter()
    .enumerate()
    .map(|(i, &(x, y))| Sample::new(x, y, 100 + i as u32 * 4))
    .collect();
  h.ed.pointer_down(PointerKind::Touch, samples[0]).unwrap();
  h.ed.pointer_move(&samples[1..]).unwrap();
  h.sync_text_lines_for_lift();
  h.ed.pointer_up_at(400).unwrap();
  assert_ne!(h.text_content(id), orig);
  assert!(h.strokes().is_empty());

  // Pen arrives: retract touch strokes from t >= 300 -> both steps undone, neither highlight nor ink remains!
  assert!(h.ed.retract_touch(300.0).unwrap());
  assert_eq!(h.text_content(id), orig);
  assert!(h.strokes().is_empty());
}

#[test]
fn long_text_box_compacts_swap_and_undo_survives_remote_edit_in_other_paragraph() {
  let mut h = new_host();
  let mut items: Vec<TextItem> = (0..80).map(|i| para(&format!("paragraph number {i} here"))).collect();
  items[5] = para("target line five");
  let id = h.add_text("a0", AT, None, items);

  let mut other = fork(&h);

  let (x0, x1, y, lh) = h.line_mid(id, 5, 0);
  let want = highlighter_text_color(InkStyle::highlighter().color);
  h.set_highlighter(InkStyle::highlighter().color, lh);
  h.draw_page(&path_pts((x0, y), (x1, y), |_| (0.0, 0.0)));
  assert!(h.strokes().is_empty());
  assert_eq!(
    highlight_runs(nth(&h.text_content(id), 5)),
    vec![("target line five".into(), Some(want))]
  );

  // Device 2 types in paragraph 70 (far from paragraph 5) via the text editor (emitting Op::TextUpdate).
  other.set_tool(Tool::Text).unwrap();
  other.text_click(Point::new(AT.x + 5.0, AT.y + 5.0)).unwrap();
  other
    .text_set_caret(oxnote_editor::TextPos::new(70, 24), false)
    .unwrap();
  other.text_insert(" edited").unwrap();
  other.text_blur().unwrap();
  bring(&other, &mut h.ed);
  h.ed.refresh().unwrap();

  // Undo #1 reverts paragraph 5's highlight and restores drawn ink, while keeping Device 2's edit on paragraph 70!
  assert!(h.ed.undo().unwrap());
  assert_eq!(h.strokes().len(), 1);
  assert_eq!(
    highlight_runs(nth(&h.text_content(id), 5)),
    vec![("target line five".into(), None)]
  );
  assert_eq!(
    nth(&h.text_content(id), 70).plain_text(),
    "paragraph number 70 here edited"
  );

  // Redo #2 after another device deleted the restored drawn ink must NOT re-apply the highlight.
  bring(&h.ed, &mut other);
  other.refresh().unwrap();
  let ink_block = other
    .page()
    .unwrap()
    .blocks
    .iter()
    .find(|b| matches!(b.content, BlockContent::Ink(_)))
    .unwrap()
    .clone();
  let BlockContent::Ink(ink) = &ink_block.content else {
    unreachable!()
  };
  other.select(vec![Item::Stroke(ink_block.id, ink.strokes[0].id)]);
  other.delete_selection().unwrap();
  bring(&other, &mut h.ed);
  h.ed.refresh().unwrap();
  assert!(!h.ed.redo().unwrap(), "deleted drawn ink prevents redo from re-marking");
  assert_eq!(
    highlight_runs(nth(&h.text_content(id), 5)),
    vec![("target line five".into(), None)]
  );
}

/// The logs are read only while the eraser is applied, right after a pause.
#[test]
fn resume_erase_after_pause_does_not_lose_remote_typing() {
  let mut h = new_host();
  let id = h.add_text("a0", AT, Some(300.0), vec![para("news here")]);
  mark_line(&mut h, id);
  let mut other = fork(&h);
  type_at(&mut other, 0, 9, "!");

  let (x0, _, y, _) = h.line_mid(id, 0, 0);
  h.ed.set_tool(Tool::Eraser).unwrap();
  h.ed
    .pointer_down(PointerKind::Pen, Sample::new(AT.x - 20.0, y, 0))
    .unwrap();
  let header = h.ed.store_mut().unwrap().storage_mut().delete("oxnote.json").unwrap();
  let _ = h.ed.refresh();
  h.ed.store_mut().unwrap().storage_mut().put("oxnote.json", header);
  bring(&other, &mut h.ed);
  let over = Sample::new(x0 + 10.0, y, 20);
  h.sync_text_lines_for_eraser(&[over]);
  let _ = h.ed.pointer_move(&[over]);
  let _ = h.ed.pointer_up();
  h.ed.refresh().unwrap();
  assert_eq!(plain(&h, id, 0), "news here!");
  assert_eq!(marked_text(&h, id, 0), "here!");
}

/// What does not merge per character is replaced as a whole: a mark would take back what another device typed in it.
#[test]
fn table_and_non_mergeable_text_boxes_stay_as_ink() {
  let mut h = new_host();
  let cell = |text| TableCell {
    items: vec![para(text)],
    ..Default::default()
  };
  let table = Table {
    column_widths: vec![120.0, 120.0],
    rows: vec![TableRow {
      cells: vec![cell("left cell"), cell("right cell")],
      ..Default::default()
    }],
    ..Default::default()
  };
  let id = h.add_text("a0", AT, Some(260.0), vec![TextItem::Table(table)]);
  let mut other = fork(&h);
  restyle(&mut other, id, |items| {
    let TextItem::Table(t) = &mut items[0] else {
      unreachable!()
    };
    t.rows[0].cells[1] = cell("right cell!");
  });
  let theirs = other.block(id).unwrap().content;

  let y = AT.y + 10.0;
  h.draw(&path_pts((AT.x + 6.0, y), (AT.x + 60.0, y), |_| (0.0, 0.0)), 12.0);
  assert_eq!(h.strokes().len(), 1);
  bring(&other, &mut h.ed);
  h.ed.refresh().unwrap();
  assert_eq!(h.ed.block(id).unwrap().content, theirs);

  let picture = TextItem::Image(oxnote_core::ImageContent {
    size: Some(Size::new(40.0, 40.0)),
    ..Default::default()
  });
  let items = vec![para("paragraph beside image"), picture];
  let id = h.add_text("a5", Point::new(40.0, 220.0), Some(300.0), items);
  h.draw(&path_pts((42.0, 227.0), (160.0, 227.0), |_| (0.0, 0.0)), 12.0);
  assert_eq!((h.strokes().len(), marked_text(&h, id, 0)), (2, String::new()));
}

#[test]
fn continuous_eraser_clears_all_wrapped_lines_in_one_move() {
  let mut h = new_host();
  let text = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron";
  let id = h.add_text("a0", AT, Some(90.0), vec![para(text)]);
  let lines = h.lines_of(id);
  assert!(lines.len() >= 6, "{}", lines.len());
  for line in &lines {
    let (x0, x1) = line.span().unwrap();
    let y = AT.y + 0.5 * (line.top() + line.bottom());
    h.draw(&path_pts((AT.x + x0, y), (AT.x + x1, y), |_| (0.0, 0.0)), 12.0);
    h.sync_layout();
  }
  assert!(h.strokes().is_empty());

  // down the left edge, over the first word of each of the first five lines
  let (y0, y1) = (AT.y + lines[0].top() + 2.0, AT.y + lines[4].bottom() - 4.0);
  h.ed.set_tool(Tool::Eraser).unwrap();
  h.ed.set_eraser_radius(2.0);
  h.draw_page(&path_pts((AT.x + 2.0, y0), (AT.x + 2.0, y1), |_| (0.0, 0.0)));
  let mut at = 0;
  let mut marked = vec![false; text.len()];
  for r in &nth(&h.text_content(id), 0).runs {
    marked[at..at + r.text.len()].fill(r.style.highlight.is_some());
    at += r.text.len();
  }
  for (i, line) in lines.iter().enumerate() {
    let first = line.chars[0].0 as usize;
    assert_eq!(marked[first], i >= 5, "line {i}");
  }
}

#[test]
fn mixed_direction_text_marks_only_glyphs_under_stroke() {
  let mut h = new_host();
  let id = h.add_text(
    "a0",
    AT,
    Some(400.0),
    vec![para("abc \u{05d0}\u{05d1}\u{05d2}\u{05d3}\u{05d4} xyz")],
  );
  let line = h.lines_of(id).remove(0);
  // the first five glyphs from the left: "abc" and the last two of the letters that run to the left
  let (x0, x1) = (AT.x + line.glyphs[0][0] + 0.5, AT.x + line.glyphs[4][1] - 0.5);
  let y = AT.y + 0.5 * (line.top() + line.bottom());
  h.draw(&path_pts((x0, y), (x1, y), |_| (0.0, 0.0)), 12.0);
  assert!(h.strokes().is_empty());
  let runs = highlight_runs(nth(&h.text_content(id), 0));
  let marked: Vec<(&str, bool)> = runs.iter().map(|(t, c)| (t.as_str(), c.is_some())).collect();
  let there = marked.iter().filter(|(_, on)| *on).map(|(t, _)| t.trim());
  assert_eq!(there.collect::<Vec<_>>(), ["abc", "\u{05d3}\u{05d4}"], "{marked:?}");
}

#[test]
fn partially_covering_picture_keeps_stroke_as_ink() {
  let mut h = new_host();
  let id = h.add_text("a0", AT, Some(400.0), vec![para("first second third fourth")]);
  let lines = h.lines_of(id);
  let line = &lines[0];
  let (x0, x1) = line.span().unwrap();
  let mid_y = AT.y + line.top() + 0.5 * line.height();

  // Place a 300x100 picture above the text, starting 65% across the line and 10 pt above its midpoint.
  let pic_x = AT.x + x0 + 0.65 * (x1 - x0);
  let pic_y = mid_y - 10.0;
  let mut pic = Block::new(
    Point::new(pic_x, pic_y),
    BlockContent::Image(oxnote_core::ImageContent {
      asset: Some(oxnote_core::AssetId(Uuid::from_u128(99))),
      size: Some(Size::new(300.0, 100.0)),
      ..Default::default()
    }),
  );
  pic.size = Some(Size::new(300.0, 100.0));
  h.ed
    .store_mut()
    .unwrap()
    .apply(
      vec![Op::CreateBlock {
        page: h.page,
        pos: "a5".into(),
        block: pic,
      }],
      0,
    )
    .unwrap();
  h.ed.open_page(h.page).unwrap();
  h.sync_layout();

  // Drawing across the whole line overlaps the picture on "fourth": must stay as ink and mark nothing!
  h.draw(&path_pts((AT.x + x0, mid_y), (AT.x + x1, mid_y), |_| (0.0, 0.0)), 12.0);
  assert_eq!(h.strokes().len(), 1, "partially covered line must stay as drawn ink");
  let TextItem::Paragraph(p) = &h.text_content(id).items[0] else {
    unreachable!()
  };
  assert!(
    p.runs.iter().all(|r| r.style.highlight.is_none()),
    "no hidden word may be marked, got {:?}",
    highlight_runs(p)
  );

  // Drawing only over the visible left portion ("first") marks cleanly.
  let vis_x1 = AT.x + x0 + 0.25 * (x1 - x0);
  h.draw(&path_pts((AT.x + x0, mid_y), (vis_x1, mid_y), |_| (0.0, 0.0)), 12.0);
  assert_eq!(h.strokes().len(), 1, "visible left word marks without adding ink");
  let TextItem::Paragraph(p) = &h.text_content(id).items[0] else {
    unreachable!()
  };
  assert!(p.runs.iter().any(|r| r.style.highlight.is_some()));
}

/// Another device with what `h` has now.
fn fork(h: &Host) -> Editor<MemoryStorage> {
  let storage = h.ed.store().unwrap().storage().clone();
  let mut other = Editor::new(Store::open(storage, Uuid::from_u128(2)).unwrap());
  other.open_page(h.page).unwrap();
  other
}

/// Copies what `from` wrote into the folder of `to`, which does not look at it yet.
fn bring(from: &Editor<MemoryStorage>, to: &mut Editor<MemoryStorage>) {
  let target = to.store_mut().unwrap().storage_mut();
  for (path, data) in from.store().unwrap().storage().files() {
    if target.files().get(path).is_none_or(|d| d.len() < data.len()) {
      target.put(path, data.clone());
    }
  }
}

fn type_at(ed: &mut Editor<MemoryStorage>, item: usize, offset: usize, text: &str) {
  ed.set_tool(Tool::Text).unwrap();
  ed.text_click(Point::new(AT.x + 2.0, AT.y + 5.0)).unwrap();
  ed.text_set_caret(oxnote_editor::TextPos::new(item, offset), false)
    .unwrap();
  ed.text_insert(text).unwrap();
  ed.text_blur().unwrap();
}

/// Deletes the characters `from` to before `to` of the first paragraph.
fn delete(ed: &mut Editor<MemoryStorage>, from: usize, to: usize) {
  ed.set_tool(Tool::Text).unwrap();
  ed.text_click(Point::new(AT.x + 2.0, AT.y + 5.0)).unwrap();
  let at = |offset| oxnote_editor::TextPos::new(0, offset);
  ed.text_set_caret(at(from), false).unwrap();
  ed.text_set_caret(at(to), true).unwrap();
  ed.text_insert("").unwrap();
  ed.text_blur().unwrap();
}

/// Replaces the text of `id` on another device as an edit there would.
fn restyle(ed: &mut Editor<MemoryStorage>, id: BlockId, f: impl FnOnce(&mut Vec<TextItem>)) {
  let BlockContent::Text(mut text) = ed.block(id).unwrap().content else {
    panic!("not text")
  };
  f(&mut text.items);
  let store = ed.store_mut().unwrap();
  let op = store.text_update(id, &text).unwrap().unwrap_or(Op::UpdateBlock {
    id,
    position: None,
    size: None,
    anchor: None,
    pos: None,
    content: Some(BlockContent::Text(text)),
  });
  store.apply(vec![op], 0).unwrap();
  ed.refresh().unwrap();
}

fn marked_text(h: &Host, id: BlockId, item: usize) -> String {
  let text = h.text_content(id);
  let marked = nth(&text, item).runs.iter().filter(|r| r.style.highlight.is_some());
  marked.map(|r| r.text.as_str()).collect()
}

fn plain(h: &Host, id: BlockId, item: usize) -> String {
  nth(&h.text_content(id), item).plain_text()
}

/// Draws along all of line 0 of `id`.
fn mark_line(h: &mut Host, id: BlockId) {
  let line = h.lines_of(id).remove(0);
  let (x0, x1) = line.span().unwrap();
  let y = AT.y + 0.5 * (line.top() + line.bottom());
  h.draw(&path_pts((AT.x + x0, y), (AT.x + x1, y), |_| (0.0, 0.0)), 12.0);
}

#[test]
fn erase_in_a_pause_finds_its_words_behind_what_others_typed_before_them() {
  let mut h = new_host();
  let id = h.add_text("a0", AT, Some(300.0), vec![para("late news here")]);
  mark_line(&mut h, id);
  assert_eq!(marked_text(&h, id, 0), "late news here");
  let mut other = fork(&h);
  type_at(&mut other, 0, 0, "The ");

  let line = h.lines_of(id).remove(0);
  let y = AT.y + 0.5 * (line.top() + line.bottom());
  let n = line.chars.iter().position(|c| c.0 == 5).unwrap();
  let over = Sample::new(AT.x + 0.5 * (line.glyphs[n][0] + line.glyphs[n][1]), y, 20);
  h.ed.set_tool(Tool::Eraser).unwrap();
  let start = Sample::new(over.x, y - 60.0, 0);
  h.ed.pointer_down(PointerKind::Pen, start).unwrap();
  h.sync_text_lines_for_eraser(&[over]);
  let header = h.ed.store_mut().unwrap().storage_mut().delete("oxnote.json").unwrap();
  let _ = h.ed.refresh();
  h.sync_text_lines_for_eraser(&[over]);
  // refused: the folder has no header
  let _ = h.ed.pointer_move(&[over]);
  h.ed.store_mut().unwrap().storage_mut().put("oxnote.json", header);
  bring(&other, &mut h.ed);
  let _ = h.ed.pointer_up();
  h.ed.refresh().unwrap();
  assert_eq!(plain(&h, id, 0), "The late news here");
  let marked = marked_text(&h, id, 0);
  assert!(
    marked.contains("late") && marked.contains("here") && !marked.contains("news"),
    "{marked:?}"
  );
}

#[test]
fn mark_that_waits_for_a_pause_keeps_what_others_typed_meanwhile() {
  let mut h = new_host();
  let id = h.add_text("a0", AT, Some(300.0), vec![para("news here")]);
  let mut other = fork(&h);
  type_at(&mut other, 0, 9, "!");
  let line = h.lines_of(id).remove(0);
  let (x0, x1) = line.span().unwrap();
  let y = AT.y + 0.5 * (line.top() + line.bottom());
  h.set_highlighter(InkStyle::highlighter().color, 12.0);
  let at = |i: u32| Sample::new(AT.x + x0 + (x1 - x0) * i as f32 / 40.0, y, i * 8);
  h.ed.pointer_down(PointerKind::Pen, at(0)).unwrap();
  h.ed.pointer_move(&(1..=40).map(at).collect::<Vec<_>>()).unwrap();
  h.sync_text_lines_for_lift();
  let header = h.ed.store_mut().unwrap().storage_mut().delete("oxnote.json").unwrap();
  let _ = h.ed.refresh();
  let _ = h.ed.pointer_up();
  assert!(h.ed.has_waiting());
  h.ed.store_mut().unwrap().storage_mut().put("oxnote.json", header);
  bring(&other, &mut h.ed);
  h.ed.refresh().unwrap();
  assert_eq!(plain(&h, id, 0), "news here!");
  assert!(!h.ed.has_waiting());
  // the text was laid out anew since: in doubt the ink stays
  assert_eq!((h.strokes().len(), marked_text(&h, id, 0)), (1, String::new()));
}

#[test]
fn undo_and_redo_of_a_mark_and_an_erase_keep_what_others_typed_into_the_line() {
  let mut h = new_host();
  let id = h.add_text("a0", AT, Some(300.0), vec![para("news here")]);
  mark_line(&mut h, id);
  let mut other = fork(&h);
  type_at(&mut other, 0, 0, "The ");
  bring(&other, &mut h.ed);
  h.ed.refresh().unwrap();
  assert_eq!(plain(&h, id, 0), "The news here");

  assert!(h.ed.undo().unwrap());
  assert_eq!(plain(&h, id, 0), "The news here");
  assert_eq!((h.strokes().len(), marked_text(&h, id, 0)), (1, String::new()));
  bring(&h.ed, &mut other);
  other.refresh().unwrap();
  type_at(&mut other, 0, 13, "!");
  bring(&other, &mut h.ed);
  h.ed.refresh().unwrap();
  assert!(h.ed.redo().unwrap());
  assert_eq!(plain(&h, id, 0), "The news here!");
  // what was typed at the start of the mark is marked like it
  assert_eq!((h.strokes().len(), marked_text(&h, id, 0)), (0, "The news here".into()));

  h.sync_layout();
  let line = h.lines_of(id).remove(0);
  let n = line.chars.iter().position(|c| c.0 == 5).unwrap();
  let x = AT.x + 0.5 * (line.glyphs[n][0] + line.glyphs[n][1]);
  h.ed.set_tool(Tool::Eraser).unwrap();
  h.draw_page(&[(x, AT.y + 0.5 * (line.top() + line.bottom()))]);
  assert_eq!(marked_text(&h, id, 0), "Thehere");
  bring(&h.ed, &mut other);
  other.refresh().unwrap();
  type_at(&mut other, 0, 0, "All ");
  bring(&other, &mut h.ed);
  h.ed.refresh().unwrap();
  assert!(h.ed.undo().unwrap());
  assert_eq!(plain(&h, id, 0), "All The news here!");
  assert_eq!(marked_text(&h, id, 0), "All The news here");
}

#[test]
fn undo_leaves_a_box_alone_that_got_a_table() {
  let mut h = new_host();
  let id = h.add_text("a0", AT, Some(300.0), vec![para("news here"), para("second")]);
  mark_line(&mut h, id);
  let mut other = fork(&h);
  restyle(&mut other, id, |items| items[1] = TextItem::Table(Table::default()));
  bring(&other, &mut h.ed);
  h.ed.refresh().unwrap();
  let with_table = h.text_content(id);
  assert!(matches!(with_table.items[1], TextItem::Table(_)));
  let _ = h.ed.undo().unwrap();
  assert_eq!(h.text_content(id), with_table);
  assert!(h.strokes().is_empty(), "the mark is still there, so its ink is not");
}

#[test]
fn eraser_leaves_highlights_of_a_box_alone_that_does_not_merge_per_character() {
  let mut h = new_host();
  let mut marked = Paragraph {
    runs: vec![TextRun::plain("imported mark")],
    ..Default::default()
  };
  marked.runs[0].style.highlight = Some(Color::rgb(255, 255, 0));
  let items = vec![
    TextItem::Paragraph(marked),
    TextItem::Image(oxnote_core::ImageContent {
      size: Some(Size::new(40.0, 40.0)),
      ..Default::default()
    }),
  ];
  let id = h.add_text("a0", AT, Some(300.0), items);
  let before = h.text_content(id);
  h.ed.set_tool(Tool::Eraser).unwrap();
  h.draw_page(&path_pts((AT.x, AT.y + 7.0), (AT.x + 90.0, AT.y + 7.0), |_| (0.0, 0.0)));
  assert_eq!(h.text_content(id), before);
}

/// Whatever moves the glyphs makes a layout from before useless, whatever does not leaves it good.
#[test]
fn only_a_layout_of_the_block_as_it_is_marks() {
  type Edit = fn(&mut Editor<MemoryStorage>, BlockId);
  let cases: [(&str, bool, Edit); 8] = [
    ("bold before it", false, |ed, id| {
      restyle(ed, id, |i| {
        if let TextItem::Paragraph(p) = &mut i[0] {
          p.runs[0].style.bold = true;
        }
      })
    }),
    ("indented", false, |ed, id| {
      restyle(ed, id, |i| {
        if let TextItem::Paragraph(p) = &mut i[1] {
          p.level = 2;
        }
      })
    }),
    ("on the right", false, |ed, id| {
      restyle(ed, id, |i| {
        if let TextItem::Paragraph(p) = &mut i[1] {
          p.alignment = Alignment::Right;
        }
      })
    }),
    ("a paragraph above", false, |ed, id| {
      restyle(ed, id, |i| i.insert(0, para("new")))
    }),
    ("narrower", false, |ed, id| {
      resize(ed, id, None, Some(Size::new(80.0, 0.0)))
    }),
    ("moved", false, |ed, id| {
      resize(ed, id, Some(Point::new(AT.x + 5.0, AT.y)), None)
    }),
    ("another colour", true, |ed, id| {
      restyle(ed, id, |i| {
        if let TextItem::Paragraph(p) = &mut i[1] {
          p.runs[0].style.color = Some(Color::rgb(200, 0, 0));
        }
      })
    }),
    ("another highlight", true, |ed, id| {
      restyle(ed, id, |i| {
        if let TextItem::Paragraph(p) = &mut i[0] {
          p.runs[0].style.highlight = Some(Color::rgb(200, 0, 0));
        }
      })
    }),
  ];
  for (what, good, edit) in cases {
    let mut h = new_host();
    let id = h.add_text("a0", AT, Some(300.0), vec![para("first line"), para("second line")]);
    let old = h.sync_layout().text_lines(id, None).unwrap();
    let line = old.lines[1].clone();
    let mut other = fork(&h);
    edit(&mut other, id);
    let (x0, x1) = line.span().unwrap();
    let y = AT.y + 0.5 * (line.top() + line.bottom());
    h.set_highlighter(InkStyle::highlighter().color, 12.0);
    let at = |i: u32| Sample::new(AT.x + x0 + (x1 - x0) * i as f32 / 40.0, y, i * 8);
    h.ed.pointer_down(PointerKind::Pen, at(0)).unwrap();
    h.ed.pointer_move(&(1..=40).map(at).collect::<Vec<_>>()).unwrap();
    bring(&other, &mut h.ed);
    h.ed.refresh().unwrap();
    // the host still shows the page as it was
    h.ed.set_text_lines(id, old);
    h.ed.pointer_up().unwrap();
    assert_eq!(h.strokes().is_empty(), good, "{what}");
  }
}

fn resize(ed: &mut Editor<MemoryStorage>, id: BlockId, position: Option<Point>, size: Option<Size>) {
  let op = Op::UpdateBlock {
    id,
    position,
    size: size.map(Some),
    anchor: None,
    pos: None,
    content: None,
  };
  ed.store_mut().unwrap().apply(vec![op], 0).unwrap();
}

/// A picture over the right part of line 0 of `id`, from 65 % on, and where it begins.
fn cover_line(h: &mut Host, id: BlockId) -> f32 {
  let line = h.lines_of(id).remove(0);
  let (x0, x1) = line.span().unwrap();
  let at = Point::new(
    AT.x + x0 + 0.65 * (x1 - x0),
    AT.y + 0.5 * (line.top() + line.bottom()) - 10.0,
  );
  cover(h, at, Size::new(300.0, 100.0));
  at.x
}

/// A picture on top of the page.
fn cover(h: &mut Host, at: Point, size: Size) {
  let mut picture = Block::new(
    at,
    BlockContent::Image(oxnote_core::ImageContent {
      asset: Some(oxnote_core::AssetId(Uuid::from_u128(99))),
      size: Some(size),
      ..Default::default()
    }),
  );
  picture.size = Some(size);
  let op = Op::CreateBlock {
    page: h.page,
    pos: "a5".into(),
    block: picture,
  };
  h.ed.store_mut().unwrap().apply(vec![op], 0).unwrap();
  h.ed.open_page(h.page).unwrap();
  h.sync_layout();
}

fn marker() -> Option<Color> {
  Some(highlighter_text_color(InkStyle::highlighter().color))
}

/// A paragraph of runs with these highlights.
fn runs(parts: &[(&str, Option<Color>)]) -> TextItem {
  let run = |(text, highlight): &(&str, Option<Color>)| {
    let mut run = TextRun::plain(*text);
    run.style.highlight = *highlight;
    run
  };
  TextItem::Paragraph(Paragraph {
    runs: parts.iter().map(run).collect(),
    ..Default::default()
  })
}

fn set_runs(items: &mut [TextItem], parts: &[(&str, Option<Color>)]) {
  let (TextItem::Paragraph(old), TextItem::Paragraph(new)) = (&mut items[0], runs(parts)) else {
    panic!("no paragraph")
  };
  old.runs = new.runs;
}

/// Where the middles of the characters `from` and `to` of line 0 of `id` are.
fn between(h: &mut Host, id: BlockId, from: u32, to: u32) -> [(f32, f32); 2] {
  let line = h.lines_of(id).remove(0);
  let y = AT.y + 0.5 * (line.top() + line.bottom());
  [from, to].map(|c| {
    let n = line.chars.iter().position(|r| r.0 == c).unwrap();
    (AT.x + 0.5 * (line.glyphs[n][0] + line.glyphs[n][1]), y)
  })
}

/// Marks the characters `from` to `to` of line 0 of `id`.
fn mark_chars(h: &mut Host, id: BlockId, from: u32, to: u32) {
  let [a, b] = between(h, id, from, to);
  h.draw(&path_pts(a, b, |_| (0.0, 0.0)), 12.0);
}

fn take(from: &Editor<MemoryStorage>, h: &mut Host) {
  bring(from, &mut h.ed);
  h.ed.refresh().unwrap();
}

#[test]
fn lines_of_another_text_never_reach_the_eraser() {
  let mut h = new_host();
  let id = h.add_text("a0", AT, Some(300.0), vec![para("ArialExample")]);
  let old = h.sync_layout().text_lines(id, None).unwrap();
  let [end, _] = between(&mut h, id, 11, 11);
  let mut other = fork(&h);
  restyle(&mut other, id, |items| {
    set_runs(items, &[("Example", marker())]);
    if let TextItem::Paragraph(p) = &mut items[0] {
      p.runs[0].style.font = Some("Arial".into());
    }
  });
  take(&other, &mut h);
  h.ed.set_text_lines(id, old.clone());
  h.ed.set_tool(Tool::Eraser).unwrap();
  let on = Sample::new(end.0, end.1, 0);
  h.ed.pointer_down(PointerKind::Pen, on).unwrap();
  h.ed.pointer_up().unwrap();
  assert_eq!(marked_text(&h, id, 0), "Example");

  // whatever a host says, a line that is not in the text does nothing
  let good = h.sync_layout().text_lines(id, None).unwrap();
  let mut far = good.clone();
  far.lines[0].chars.iter_mut().for_each(|c| *c = (c.0 + 40, c.1 + 40));
  let mut few = good.clone();
  few.lines[0].chars = few.lines[0].chars[..2].into();
  let mut other_item = good;
  other_item.lines[0].item = 7;
  for lines in [far, few, other_item] {
    let mid = 0.5 * (lines.lines[0].glyphs[2][0] + lines.lines[0].glyphs[2][1]);
    h.ed.set_text_lines(id, lines);
    let on = Sample::new(AT.x + mid, end.1, 0);
    h.ed.pointer_down(PointerKind::Pen, on).unwrap();
    h.ed.pointer_up().unwrap();
    assert_eq!(marked_text(&h, id, 0), "Example");
  }
}

#[test]
fn undo_leaves_a_highlight_from_before_when_the_marked_word_is_gone() {
  let mut h = new_host();
  let line = runs(&[("news ", None), ("news", marker())]);
  let id = h.add_text("a0", AT, Some(300.0), vec![line]);
  mark_chars(&mut h, id, 0, 3);
  let mut other = fork(&h);
  delete(&mut other, 0, 5);
  take(&other, &mut h);
  assert_eq!(
    (plain(&h, id, 0), marked_text(&h, id, 0)),
    ("news".into(), "news".into())
  );
  h.ed.undo().unwrap();
  assert_eq!(marked_text(&h, id, 0), "news");
}

/// Each word of a mark on its own: only the one that may be another one stays marked.
#[test]
fn undo_leaves_only_the_words_in_doubt() {
  let yellow = marker();
  let left = |parts: &[(&str, Option<Color>)], mark: (u32, u32), gone: (usize, usize)| {
    let mut h = new_host();
    let id = h.add_text("a0", AT, Some(300.0), vec![runs(parts)]);
    mark_chars(&mut h, id, mark.0, mark.1);
    let mut other = fork(&h);
    delete(&mut other, gone.0, gone.1);
    take(&other, &mut h);
    h.ed.undo().unwrap();
    marked_text(&h, id, 0)
  };
  let found = [
    left(&[("late news ", None), ("news", yellow)], (0, 8), (5, 10)),
    // the log names the last one
    left(&[("late news ", None), ("news news", yellow)], (0, 8), (5, 10)),
    // another word, though it begins alike
    left(&[("news and ", None), ("newspaper", yellow)], (0, 3), (9, 18)),
  ];
  assert_eq!(found, ["news", "news news", ""]);
}

#[test]
fn undo_leaves_what_another_device_marked_beside_it() {
  let mut h = new_host();
  let id = h.add_text("a0", AT, Some(300.0), vec![para("news here today")]);
  mark_chars(&mut h, id, 0, 3);
  let mut other = fork(&h);
  // the same colour on characters that were there, up to the mark, and on others typed behind them
  restyle(&mut other, id, |i| {
    set_runs(i, &[("news here", marker()), (" today", None)])
  });
  restyle(&mut other, id, |i| {
    set_runs(i, &[("news here now", marker()), (" today", None)])
  });
  take(&other, &mut h);
  assert!(h.ed.undo().unwrap());
  assert_eq!(marked_text(&h, id, 0), " here now");
}

#[test]
fn erase_in_a_pause_leaves_what_others_typed_before_its_word() {
  let mut h = new_host();
  let id = h.add_text("a0", AT, Some(300.0), vec![para("late news here")]);
  mark_line(&mut h, id);
  let mut other = fork(&h);
  type_at(&mut other, 0, 5, "newsflash ");
  let [over, _] = between(&mut h, id, 6, 6);
  let over = Sample::new(over.0, over.1, 20);
  h.ed.set_tool(Tool::Eraser).unwrap();
  h.ed
    .pointer_down(PointerKind::Pen, Sample::new(over.x, over.y - 60.0, 0))
    .unwrap();
  h.sync_text_lines_for_eraser(&[over]);
  let header = h.ed.store_mut().unwrap().storage_mut().delete("oxnote.json").unwrap();
  let _ = h.ed.refresh();
  h.sync_text_lines_for_eraser(&[over]);
  let _ = h.ed.pointer_move(&[over]);
  h.ed.store_mut().unwrap().storage_mut().put("oxnote.json", header);
  bring(&other, &mut h.ed);
  let _ = h.ed.pointer_up();
  h.ed.refresh().unwrap();
  assert_eq!(plain(&h, id, 0), "late newsflash news here");
  // the spaces around "news" went with it
  assert_eq!(marked_text(&h, id, 0), "latenewsflash here");
}

#[test]
fn redo_finds_its_word_between_edits_at_both_ends() {
  let mut h = new_host();
  let id = h.add_text("a0", AT, Some(300.0), vec![para("late news here")]);
  mark_chars(&mut h, id, 5, 8);
  assert_eq!(marked_text(&h, id, 0), "news");
  assert!(h.ed.undo().unwrap());
  let mut other = fork(&h);
  type_at(&mut other, 0, 14, "!");
  type_at(&mut other, 0, 0, "The ");
  take(&other, &mut h);
  assert_eq!(plain(&h, id, 0), "The late news here!");
  assert!(h.ed.redo().unwrap());
  assert_eq!((h.strokes().len(), marked_text(&h, id, 0)), (0, "news".into()));
}

#[test]
fn erasing_beside_a_picture_leaves_what_is_below_it() {
  let mut h = new_host();
  let id = h.add_text("a0", AT, Some(400.0), vec![para("first second third fourth")]);
  mark_line(&mut h, id);
  assert_eq!(marked_text(&h, id, 0), "first second third fourth");
  let x = cover_line(&mut h, id);
  let line = h.lines_of(id).remove(0);
  let hidden = line.glyphs.iter().position(|g| AT.x + g[1] > x).unwrap();
  let hidden = line.chars[hidden].0 as usize;
  let y = AT.y + 0.5 * (line.top() + line.bottom());
  h.ed.set_tool(Tool::Eraser).unwrap();
  h.ed.set_eraser_radius(1.0);
  h.draw_page(&[(x - 5.0, y)]);
  let below = &"first second third fourth"[hidden..];
  assert!(below.ends_with("fourth") && below.len() > 7, "{below}");
  assert_eq!(marked_text(&h, id, 0), format!("first second{below}"));
}

/// Of a long text only the lines near the eraser are known, and what hides the others is not.
#[test]
fn erasing_a_word_of_many_lines_leaves_what_is_hidden_further_down() {
  let mut h = new_host();
  let word = "abcdef".repeat(90);
  let mut items = vec![runs(&[(&word, marker())])];
  items.extend((0..40).map(|_| para("more")));
  let id = h.add_text("a0", AT, Some(90.0), items);
  let lines = h.lines_of(id);
  let far = &lines[13];
  let top = AT.y + far.top();
  cover(&mut h, Point::new(AT.x - 10.0, top), Size::new(300.0, 50.0));
  let hidden = far.chars[0].0 as usize;
  let y = AT.y + 0.5 * (lines[0].top() + lines[0].bottom());
  h.ed.set_tool(Tool::Eraser).unwrap();
  h.ed.set_eraser_radius(1.0);
  h.draw_page(&[(AT.x + 10.0, y)]);
  let left = marked_text(&h, id, 0);
  assert!(left.len() < word.len(), "nothing erased");
  assert!(left.len() >= word.len() - hidden, "{} of {}", left.len(), word.len());
}

#[test]
fn a_move_over_ink_and_marks_is_one_edit() {
  let mut h = new_host();
  let id = h.add_text("a0", AT, None, vec![para("one two three")]);
  mark_line(&mut h, id);
  let [two, end] = between(&mut h, id, 5, 12);
  h.ed.set_tool(Tool::Pen).unwrap();
  let x = end.0 + 20.0;
  h.draw_page(&path_pts((x, two.1 - 4.0), (x, two.1 + 4.0), |_| (0.0, 0.0)));
  h.draw_page(&path_pts((x + 20.0, two.1 - 4.0), (x + 20.0, two.1 + 4.0), |_| {
    (0.0, 0.0)
  }));
  assert_eq!(h.strokes().len(), 2);
  h.ed.set_tool(Tool::Eraser).unwrap();
  let start = Sample::new(two.0, two.1 - 40.0, 0);
  let on = [Sample::new(two.0, two.1, 8), Sample::new(x + 40.0, two.1, 16)];
  h.ed.pointer_down(PointerKind::Pen, start).unwrap();
  h.sync_text_lines_for_eraser(&on);
  let lines = |h: &Host| {
    let files = h.ed.store().unwrap().storage().files();
    let logs = files.iter().filter(|(path, _)| path.ends_with(".jsonl"));
    logs
      .map(|(_, d)| d.iter().filter(|b| **b == b'\n').count())
      .sum::<usize>()
  };
  let before = lines(&h);
  h.ed.pointer_move(&on).unwrap();
  assert_eq!((h.strokes().len(), marked_text(&h, id, 0)), (0, "one".into()));
  assert_eq!(lines(&h), before + 1);
  h.ed.pointer_up().unwrap();
  assert_eq!(lines(&h), before + 1);
  assert!(h.ed.undo().unwrap());
  assert_eq!((h.strokes().len(), marked_text(&h, id, 0)), (2, "one two three".into()));
}

#[test]
fn steps_undone_at_once_find_their_characters() {
  let mut h = new_host();
  let id = h.add_text("a0", AT, Some(300.0), vec![para("late news here")]);
  mark_chars(&mut h, id, 5, 8);
  type_at(&mut h.ed, 0, 0, "The ");
  h.sync_layout();
  mark_chars(&mut h, id, 14, 17);
  type_at(&mut h.ed, 0, 4, "very ");
  let now = h.text_content(id);
  assert_eq!(
    (plain(&h, id, 0), marked_text(&h, id, 0)),
    ("The very late news here".into(), "newshere".into())
  );
  h.ed.undo_many(100).unwrap();
  assert_eq!(
    (plain(&h, id, 0), marked_text(&h, id, 0)),
    ("late news here".into(), String::new())
  );
  assert!(h.strokes().is_empty() && !h.ed.can_undo());
  h.ed.redo_many(100).unwrap();
  assert_eq!((h.text_content(id), h.strokes().len()), (now, 0));
}

/// Characters that undo writes again are others for the log.
#[test]
fn undo_finds_words_that_were_deleted_and_came_back() {
  for text in ["late news here", "news and news"] {
    let mut h = new_host();
    let id = h.add_text("a0", AT, Some(300.0), vec![para(text), para("below")]);
    let from = text.find("news").unwrap() as u32;
    mark_chars(&mut h, id, from, from + 3);
    let end = text.chars().count();
    for (a, b) in [(from as usize, from as usize + 5), (0, end)] {
      delete(&mut h.ed, a, b);
      assert!(h.ed.undo().unwrap());
      assert_eq!((plain(&h, id, 0), marked_text(&h, id, 0)), (text.into(), "news".into()));
    }
    // another device in another paragraph
    let mut other = fork(&h);
    restyle(&mut other, id, |i| i.insert(0, para("above")));
    take(&other, &mut h);
    assert!(h.ed.undo().unwrap());
    assert_eq!((h.strokes().len(), marked_text(&h, id, 1)), (1, String::new()));
    assert!(h.ed.redo().unwrap());
    assert_eq!((h.strokes().len(), marked_text(&h, id, 1)), (0, "news".into()));
  }
}

/// Speed rule on typed text (M18-2 / M18-10): slow keeps letters, fast snaps to whole words (letters and digits;
/// edge punctuation only when covered), overlap prefers whole words near a word edge, no time keeps letters.
#[test]
fn speed_rule_whole_words_and_overlap_on_typed_text() {
  let draw_speed = |h: &mut Host, x0: f32, x1: f32, y: f32, width: f32, speed: Option<f32>| {
    let color = h.ed.style(InkTool::Highlighter).color;
    h.set_highlighter(color, width);
    let steps = 40usize;
    let total = (x1 - x0).abs();
    let samples: Vec<Sample> = (0..=steps)
      .map(|i| {
        let t = i as f32 / steps as f32;
        let x = x0 + t * (x1 - x0);
        let ms = speed.map_or(0, |v| ((total * t) / v * 1000.0).round() as u32);
        Sample::new(x, y, ms)
      })
      .collect();
    h.ed.pointer_down(PointerKind::Pen, samples[0]).unwrap();
    h.ed.pointer_move(&samples[1..]).unwrap();
    h.sync_text_lines_for_lift();
    h.ed.pointer_up().unwrap();
  };

  let text = "Hello, understanding world! 123.";
  let glyph_for = |h: &mut Host, id: BlockId, byte_char: usize| -> [f32; 2] {
    let lines = h.lines_of(id);
    let l = &lines[0];
    let i = l
      .chars
      .iter()
      .position(|&(a, b)| (a as usize) <= byte_char && byte_char < (b as usize))
      .expect("char glyph");
    [AT.x + l.glyphs[i][0], AT.x + l.glyphs[i][1]]
  };

  let run_case = |a: usize, b: usize, speed: Option<f32>| -> String {
    let mut h = new_host();
    let id = h.add_text("a0", AT, Some(500.0), vec![para(text)]);
    let (_, _, y, height) = h.line_mid(id, 0, 0);
    let ga = glyph_for(&mut h, id, a);
    let gb = glyph_for(&mut h, id, b);
    draw_speed(&mut h, ga[0], gb[1], y, height, speed);
    marked_text(&h, id, 0)
  };

  // "understanding" is chars 7..20 ("stand" = 12..17, "under" = 7..12, "nderstandin" = 8..19)
  assert_eq!(run_case(12, 16, Some(100.0)), "stand", "100 pt/s slow");
  assert_eq!(run_case(12, 16, None), "stand", "no time = letters");
  assert_eq!(run_case(12, 16, Some(500.0)), "understanding", "500 pt/s fast");
  assert_eq!(run_case(12, 16, Some(2000.0)), "understanding", "2000 pt/s fast");

  for speed in [215.0, 230.0] {
    assert_eq!(run_case(12, 16, Some(speed)), "stand", "{speed} overlap mid-word");
    assert_eq!(run_case(7, 11, Some(speed)), "under", "{speed} overlap prefix");
    assert_eq!(
      run_case(8, 18, Some(speed)),
      "understanding",
      "{speed} overlap near edges"
    );
  }

  // punctuation only when covered; digits form a word
  assert_eq!(run_case(1, 3, Some(500.0)), "Hello", "comma not covered");
  assert_eq!(run_case(1, 5, Some(500.0)), "Hello,", "comma covered");
  assert_eq!(run_case(28, 29, Some(500.0)), "123", "digits without period");
  assert_eq!(run_case(28, 31, Some(500.0)), "123.", "digits with period");
}

/// Punctuation inside a word belongs to it, letters with accents and right-to-left letters are letters.
#[test]
fn a_quick_mark_takes_words_with_their_inner_punctuation_in_typed_text() {
  let run = |text: &str, from: usize, to: usize| {
    let mut h = new_host();
    let id = h.add_text("a0", AT, Some(500.0), vec![para(text)]);
    let (_, _, y, height) = h.line_mid(id, 0, 0);
    let l = h.lines_of(id)[0].clone();
    let glyph = |c: usize| {
      let at = l.chars.iter().position(|&(a, b)| (a as usize..b as usize).contains(&c));
      l.glyphs[at.expect("a glyph")]
    };
    let (a, b) = (glyph(from), glyph(to));
    let (x0, x1) = (AT.x + a[0].min(b[0]), AT.x + a[1].max(b[1]));
    let color = h.ed.style(InkTool::Highlighter).color;
    h.set_highlighter(color, height);
    let at = |i: u32| {
      Sample::new(
        x0 + (x1 - x0) * i as f32 / 40.0,
        y,
        ((x1 - x0) * i as f32 / 40.0 * 2.0) as u32,
      )
    };
    h.ed.pointer_down(PointerKind::Pen, at(0)).unwrap();
    h.ed.pointer_move(&(1..=40).map(at).collect::<Vec<_>>()).unwrap();
    h.sync_text_lines_for_lift();
    h.ed.pointer_up().unwrap();
    marked_text(&h, id, 0)
  };
  let text = "Don\u{2019}t f\u{fc}r u\u{308}ben 3.14 E-Mail one, two--three";
  for (from, to, want) in [
    (0, 1, "Don\u{2019}t"),
    (4, 7, "Don\u{2019}t f\u{fc}r"),
    (12, 13, "u\u{308}ben"),
    (16, 16, "3.14"),
    (21, 22, "E-Mail"),
    (28, 29, "one"),
    (33, 34, "two"),
  ] {
    assert_eq!(run(text, from, to), want, "{from}..={to}");
  }
  let hebrew = "\u{5e9}\u{5dc}\u{5d5}\u{5dd} \u{5e2}\u{5d5}\u{5dc}\u{5dd}";
  assert_eq!(run(hebrew, 1, 2), "\u{5e9}\u{5dc}\u{5d5}\u{5dd}");
}
