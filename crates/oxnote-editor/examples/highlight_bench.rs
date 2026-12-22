//! Text lines and highlighter snapping (M18-2): time to read a page's lines, their memory, and the time of a lift.
//! `cargo run --release -p oxnote-editor --example highlight_bench [file.pdf]`

use std::time::Instant;

use oxnote_core::{Notebook, Page, Point, Rect, Section, SectionEntry, SectionId};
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
}
