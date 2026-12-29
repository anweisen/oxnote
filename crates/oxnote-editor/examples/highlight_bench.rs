//! Text lines and highlighter snapping (M18-2 PDF and M18-11 typed text): time to read lines, memory, and lift times.
//! `cargo run --release -p oxnote-editor --example highlight_bench [file.pdf]`

use std::time::Instant;

use oxnote_canvas::{CanvasOptions, PagePreparer};
use oxnote_core::{
  Block, BlockContent, Color, MemoryAssetStore, Notebook, Page, Paragraph, Point, Rect, Section, SectionEntry,
  SectionId, Size, TextContent, TextItem, TextRun,
};
use oxnote_editor::{Editor, InkStyle, PdfInsert, PointerKind, Sample, Tool};
use oxnote_pdf::testpdf::{TestPage, build, text_lines};
use oxnote_store::{MemoryStorage, Store, into_ops};

fn ms(t: Instant) -> f64 {
  t.elapsed().as_secs_f64() * 1e3
}

fn percentiles(name: &str, mut v: Vec<f64>) {
  v.sort_by(f64::total_cmp);
  let at = |p: f64| v[((v.len() - 1) as f64 * p) as usize];
  println!(
    "{name}: p50 {:.3} ms, p99 {:.3} ms, max {:.3} ms",
    at(0.5),
    at(0.99),
    at(1.0)
  );
}

fn read_all(name: &str, bytes: Vec<u8>) {
  let file = oxnote_pdf::open(bytes).expect("a PDF");
  let (mut times, mut held, mut largest) = (Vec::new(), 0, 0);
  for i in 0..file.page_count() {
    let t = Instant::now();
    let Ok(lines) = file.lines(i) else { continue };
    times.push(ms(t));
    held += lines.bytes();
    largest = largest.max(lines.lines.iter().map(|l| l.glyphs.len()).sum());
  }
  println!(
    "{name}: {} pages, at most {largest} glyphs, {} KiB for all",
    times.len(),
    held / 1024
  );
  percentiles("  lines of a page", times);
}

fn main() {
  // 100 lines of 100 glyphs
  let dense = build(&[TestPage::a4(text_lines(
    "F1",
    &vec!["n".repeat(100); 100],
    20.0,
    830.0,
    6.2,
  ))]);
  let lecture = vec![
    TestPage::a4(text_lines(
      "F1",
      &vec!["a line of a lecture with some words in it ".repeat(2); 45],
      60.0,
      790.0,
      11.0
    ));
    1000
  ];
  read_all("dense page", dense.clone());
  read_all("lecture", build(&lecture));
  if let Some(path) = std::env::args().nth(1) {
    read_all("file", std::fs::read(path).expect("read"));
  }

  let mut nb = Notebook::new("bench");
  let page = Page::new("P");
  let id = page.id;
  nb.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "S".into(),
    color: None,
    pages: vec![page],
  }));
  let mut store = Store::create(MemoryStorage::new(), nb.id, SectionId::new().0).expect("store");
  store.apply(into_ops(nb), 0).expect("apply");
  let mut ed = Editor::new(store);
  ed.open_page(id).expect("open");
  ed.insert_pdf(&dense, Point::ZERO, PdfInsert::default())
    .expect("insert");
  let file = oxnote_pdf::open(dense).expect("a PDF");
  ed.set_tool(Tool::Highlighter).expect("tool");
  let bench = |ed: &mut Editor<MemoryStorage>, name: &str, width: f32, samples: u32| {
    ed.set_style(InkStyle {
      width,
      ..InkStyle::highlighter()
    });
    let mut times = Vec::new();
    for i in 0..if samples > 1000 { 30 } else { 200 } {
      let y = 842.0 - 830.0 + (5 + i % 90) as f32 * 6.2 * 1.3 - 1.6;
      let at = |k: u32| {
        Sample::new(
          20.0 + 340.0 * k as f32 / samples as f32,
          y + (k as f32 * 0.3).sin() * 0.4,
          k * 4,
        )
      };
      ed.pointer_down(PointerKind::Pen, at(0)).expect("down");
      ed.pointer_move(&(1..=samples).map(at).collect::<Vec<_>>())
        .expect("move");
      let t = Instant::now();
      ed.pointer_up().expect("up");
      times.push(ms(t));
    }
    percentiles(name, times);
  };
  bench(&mut ed, "lift without lines", 6.0, 250);
  bench(&mut ed, "lift without lines, 20,000 samples", 6.0, 20_000);
  for (asset, index) in ed.pdf_lines_wanted(Rect::new(0.0, 0.0, 600.0, 900.0)).expect("wanted") {
    ed.set_pdf_lines(asset, index, file.lines(index).expect("lines"));
  }
  bench(&mut ed, "lift, one line", 6.0, 250);
  bench(&mut ed, "lift, 12 lines at once", 100.0, 250);
  bench(&mut ed, "lift, one line, 20,000 samples", 6.0, 20_000);
  // asked every frame: a page of oxnote with 1000 PDF pages, one in view
  let many = build(&vec![TestPage::a4(String::new()); 1000]);
  let at = Point::new(0.0, 1000.0);
  ed.insert_pdf(&many, at, PdfInsert::default()).expect("insert");
  let mut times = Vec::new();
  for i in 0..500 {
    let view = Rect::new(0.0, 1000.0 + i as f32 * 850.0, 600.0, 400.0);
    let t = Instant::now();
    ed.pdf_lines_wanted(view).expect("wanted");
    times.push(ms(t));
  }
  percentiles("pages wanted by a frame, 1000 PDF pages", times);
  bench_typed_text();
  bench_text_boxes();
}

/// M18-11: a page with much typed text (2,000 paragraphs).
fn bench_typed_text() {
  let items: Vec<TextItem> = (0..2000)
    .map(|i| {
      TextItem::Paragraph(Paragraph {
        runs: vec![TextRun::plain(format!(
          "Paragraph {i:04} with several words of typed lecture notes on the page"
        ))],
        ..Default::default()
      })
    })
    .collect();
  let mut block = Block::new(Point::new(40.0, 80.0), BlockContent::Text(TextContent { items }));
  block.size = Some(Size::new(420.0, 0.0));
  let text_id = block.id;
  let mut page = Page::new("TextBench");
  let page_id = page.id;
  page.blocks.push(block);
  let mut nb = Notebook::new("bench");
  nb.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "S".into(),
    color: None,
    pages: vec![page],
  }));
  let mut store = Store::create(MemoryStorage::new(), nb.id, SectionId::new().0).expect("store");
  store.apply(into_ops(nb), 0).expect("apply");
  let mut ed = Editor::new(store);
  ed.open_page(page_id).expect("open");
  let mut preparer = PagePreparer::without_gpu(CanvasOptions {
    system_fonts: false,
    ..Default::default()
  });
  let mut prepare = |ed: &mut Editor<MemoryStorage>| {
    let page = ed.page().expect("page");
    let prepared = preparer.prepare(&page, &ed.page_context(), &MemoryAssetStore::default());
    ed.set_block_bounds(prepared.block_rects().clone());
    prepared
  };
  let prepared = prepare(&mut ed);
  let band = Some((14_000.0, 14_300.0));
  let mut extracts = Vec::new();
  for _ in 0..100 {
    let t = Instant::now();
    prepared.text_lines(text_id, band).expect("lines");
    extracts.push(ms(t));
  }
  percentiles("typed text band extract (2,000 paragraphs)", extracts);

  ed.set_tool(Tool::Pen).expect("pen");
  let mut pen = Vec::new();
  for i in 0..100 {
    let at = |k: u32| Sample::new(520.0 + k as f32 * 2.0, 14_200.0 + (i % 20) as f32 * 4.0, k * 4);
    ed.pointer_down(PointerKind::Pen, at(0)).expect("down");
    ed.pointer_move(&(1..=40).map(at).collect::<Vec<_>>()).expect("move");
    let t = Instant::now();
    ed.pointer_up().expect("up");
    pen.push(ms(t));
  }
  percentiles("pen lift beside 2,000 paragraphs", pen);

  // typing a character is what a mark and an erase may take at most, so all three take turns
  let marked = |ed: &mut Editor<MemoryStorage>| {
    let BlockContent::Text(text) = ed.block(text_id).expect("block").content else {
      unreachable!()
    };
    let runs = text.items.iter().flat_map(|i| match i {
      TextItem::Paragraph(p) => p.runs.as_slice(),
      _ => &[],
    });
    let marked = runs.filter(|r| r.style.highlight.is_some());
    marked.map(|r| r.text.chars().count()).sum::<usize>()
  };
  let (mut typed, mut marks, mut erases) = (Vec::new(), Vec::new(), Vec::new());
  let (mut first_typed, mut first_marks, mut first_erases) = (Vec::new(), Vec::new(), Vec::new());
  let mut now = 0;
  for round in 0..10 {
    ed.set_tool(Tool::Text).expect("text");
    ed.text_click(Point::new(60.0, 14_300.0)).expect("click");
    for i in 0..10 {
      now += 1000;
      let t = Instant::now();
      ed.text_insert("x").expect("insert");
      ed.tick(now).expect("tick");
      match i {
        0 => first_typed.push(ms(t)),
        _ => typed.push(ms(t)),
      }
    }
    ed.text_blur().expect("blur");
    let prepared = prepare(&mut ed);
    let lines = prepared.text_lines(text_id, band).expect("lines").lines;
    for (i, line) in lines.iter().take(10).enumerate() {
      let (x0, x1) = line.span().expect("span");
      let y = 80.0 + line.top() + 0.5 * line.height();
      let at = |k: u32| Sample::new(40.0 + x0 + (x1 - x0) * k as f32 / 40.0, y, k * 4);
      let before = marked(&mut ed);
      ed.set_tool(Tool::Highlighter).expect("highlighter");
      ed.set_style(InkStyle::highlighter());
      ed.pointer_down(PointerKind::Pen, at(0)).expect("down");
      ed.pointer_move(&(1..=40).map(at).collect::<Vec<_>>()).expect("move");
      let t = Instant::now();
      for (id, band) in ed.text_lines_for_lift().expect("wanted") {
        ed.set_text_lines(id, prepared.text_lines(id, band).expect("lines"));
      }
      ed.pointer_up().expect("up");
      let marking = ms(t);
      let after = marked(&mut ed);
      assert!(after > before + 20, "round {round}, line {i}: nothing was marked");

      ed.set_tool(Tool::Eraser).expect("eraser");
      let path: Vec<Sample> = (1..=40).map(at).collect();
      let t = Instant::now();
      for (id, band) in ed.text_lines_for_eraser(&path).expect("wanted") {
        ed.set_text_lines(id, prepared.text_lines(id, band).expect("lines"));
      }
      ed.pointer_down(PointerKind::Pen, at(0)).expect("down");
      let down = ms(t);
      let t = Instant::now();
      ed.pointer_move(&path).expect("move");
      let moved = ms(t);
      let t = Instant::now();
      ed.pointer_up().expect("up");
      let erasing = down.max(moved).max(ms(t));
      assert_eq!(marked(&mut ed), before, "round {round}, line {i}: not erased");
      let (m, e) = match i {
        0 => (&mut first_marks, &mut first_erases),
        _ => (&mut marks, &mut erases),
      };
      m.push(marking);
      e.push(erasing);
    }
  }
  percentiles("limit: a typed character in 2,000 paragraphs", typed);
  percentiles("  the first after another canvas layout", first_typed);
  percentiles("highlighter lift on 2,000 paragraphs (incl. sync)", marks);
  percentiles("  the first after a change of the text", first_marks);
  percentiles(
    "eraser over marks in 2,000 paragraphs, slowest event (incl. sync)",
    erases,
  );
  percentiles("  the first after a change of the text", first_erases);
}

/// An eraser on a page with 2,000 text boxes in 4 columns, half of them marked: over empty space, and over marks.
fn bench_text_boxes() {
  let (mut nb, mut page) = (Notebook::new("bench"), Page::new("Boxes"));
  let id = page.id;
  for i in 0..2000 {
    let mut run = TextRun::plain(format!("Box {i:04} with several words"));
    run.style.highlight = (i % 2 == 0).then_some(Color::rgb(255, 235, 0));
    let paragraph = Paragraph {
      runs: vec![run],
      ..Default::default()
    };
    let at = Point::new(40.0 + (i % 4) as f32 * 300.0, 80.0 + (i / 4) as f32 * 40.0);
    let items = vec![TextItem::Paragraph(paragraph)];
    page
      .blocks
      .push(Block::new(at, BlockContent::Text(TextContent { items })));
  }
  nb.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "S".into(),
    color: None,
    pages: vec![page],
  }));
  let mut store = Store::create(MemoryStorage::new(), nb.id, SectionId::new().0).expect("store");
  store.apply(into_ops(nb), 0).expect("apply");
  let mut ed = Editor::new(store);
  ed.open_page(id).expect("open");
  let mut preparer = PagePreparer::without_gpu(CanvasOptions {
    system_fonts: false,
    ..Default::default()
  });
  let page = ed.page().expect("page");
  let prepared = preparer.prepare(&page, &ed.page_context(), &MemoryAssetStore::default());
  ed.set_block_bounds(prepared.block_rects().clone());
  ed.set_tool(Tool::Eraser).expect("eraser");
  ed.prepare_hits().expect("hits");
  // between two rows of boxes, and through every row
  for (name, off) in [("empty space", 30.0), ("marked text", 10.0)] {
    let (mut downs, mut moves) = (Vec::new(), Vec::new());
    for row in 0..200 {
      let y = 80.0 + (row * 2) as f32 * 40.0 + off;
      let at = |k: u32| Sample::new(30.0 + k as f32 * 8.0, y, k * 4);
      let t = Instant::now();
      ed.text_lines_for_eraser(&[at(0)]).expect("wanted");
      ed.pointer_down(PointerKind::Pen, at(0)).expect("down");
      downs.push(ms(t));
      for k in (1..=36).step_by(4) {
        let samples: Vec<Sample> = (k..k + 4).map(at).collect();
        let t = Instant::now();
        for (id, band) in ed.text_lines_for_eraser(&samples).expect("wanted") {
          ed.set_text_lines(id, prepared.text_lines(id, band).expect("lines"));
        }
        ed.pointer_move(&samples).expect("move");
        moves.push(ms(t));
      }
      ed.pointer_up().expect("up");
    }
    percentiles(&format!("eraser move over {name}, 2,000 text boxes"), moves);
    percentiles("  coming down", downs);
  }
  let shown = ed.page().expect("page").blocks;
  let marked = shown.iter().filter(|b| match &b.content {
    BlockContent::Text(t) => t.items.iter().any(|i| match i {
      TextItem::Paragraph(p) => p.runs.iter().any(|r| r.style.highlight.is_some()),
      _ => false,
    }),
    _ => false,
  });
  // the first column of every second row
  assert_eq!(marked.count(), 1000 - 200, "marks erased");
}
