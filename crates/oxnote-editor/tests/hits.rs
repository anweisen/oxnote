//! The eraser and the lasso while the strokes of the page are still being made ready for them (M19-10).

use oxnote_core::{
  Anchor, Block, BlockContent, BlockId, Color, ImageContent, InkContent, InkPoint, InkTool, NotebookId, PageId, Point,
  SectionId, Size, Stroke, StrokeId, TextContent,
};
use oxnote_editor::{Editor, Item, PdfInsert, PointerKind, Sample, Tool};
use oxnote_pdf::testpdf;
use oxnote_store::{MemoryStorage, Op, Store};
use uuid::Uuid;

const PAGE: PageId = PageId(Uuid::from_u128(5));
const OTHER_PAGE: PageId = PageId(Uuid::from_u128(6));
const SIDE: f32 = 500.0;

struct Rng(u64);

impl Rng {
  fn next(&mut self) -> u64 {
    self.0 ^= self.0 << 13;
    self.0 ^= self.0 >> 7;
    self.0 ^= self.0 << 17;
    self.0
  }

  fn below(&mut self, n: usize) -> usize {
    (self.next() >> 20) as usize % n
  }

  fn f(&mut self, lo: f32, hi: f32) -> f32 {
    lo + (self.next() >> 40) as f32 / (1u64 << 24) as f32 * (hi - lo)
  }

  fn point(&mut self) -> Point {
    Point::new(self.f(0.0, SIDE), self.f(0.0, SIDE))
  }

  fn stroke(&mut self) -> Stroke {
    let (mut p, pressure, factor) = (self.point(), self.below(2) == 0, self.below(8) == 0);
    let points = (0..1 + self.below(40)).map(|_| {
      p = Point::new(p.x + self.f(-6.0, 6.0), p.y + self.f(-6.0, 6.0));
      let point = InkPoint {
        pressure: pressure.then(|| self.f(0.0, 1.0)),
        width_factor: factor.then(|| self.f(0.1, 9.0)),
        ..InkPoint::new(p.x, p.y)
      };
      point.canonical()
    });
    let points = points.collect();
    Stroke {
      id: StrokeId::new(),
      tool: [InkTool::Pen, InkTool::Pen, InkTool::Highlighter][self.below(3)],
      color: Color::BLACK,
      width: if self.below(20) == 0 {
        self.f(20.0, 60.0)
      } else {
        self.f(0.5, 6.0)
      },
      fit_to_curve: false,
      flat_ends: false,
      points,
    }
  }

  fn ink(&mut self, strokes: usize) -> Block {
    let strokes = (0..strokes).map(|_| self.stroke()).collect();
    let at = Point::new(self.f(-20.0, 20.0), self.f(-20.0, 20.0));
    Block::new(at, BlockContent::Ink(InkContent { strokes }))
  }
}

/// The folder of a page with ink in layers of very different size, one of them on a text box.
fn folder(blocks: Vec<Block>) -> MemoryStorage {
  let mut store = Store::create(
    MemoryStorage::new(),
    NotebookId(Uuid::from_u128(0xb00c)),
    Uuid::from_u128(1),
  )
  .unwrap();
  let section = SectionId::new();
  let mut ops = vec![Op::CreateSection {
    id: section,
    parent: None,
    pos: "a0".into(),
    name: "S".into(),
    color: None,
  }];
  for (id, pos) in [(PAGE, "a0"), (OTHER_PAGE, "a1")] {
    ops.push(Op::CreatePage {
      id,
      section,
      pos: pos.into(),
      title: "P".into(),
      level: 0,
      created_ms: None,
      modified_ms: None,
      author: None,
      background: None,
    });
  }
  for (i, block) in blocks.into_iter().enumerate() {
    ops.push(Op::CreateBlock {
      page: PAGE,
      pos: format!("b{i:03}"),
      block,
    });
  }
  store.apply(ops, 0).unwrap();
  store.storage().clone()
}

fn open(files: &MemoryStorage) -> Editor<MemoryStorage> {
  let mut ed = Editor::new(Store::open(files.clone(), Uuid::from_u128(1)).unwrap());
  ed.open_page(PAGE).unwrap();
  ed
}

fn sync(from: &Store<MemoryStorage>, to: &mut Editor<MemoryStorage>) {
  let target = to.store_mut().unwrap().storage_mut();
  for (path, data) in from.storage().files() {
    if target.files().get(path).is_none_or(|d| d.len() < data.len()) {
      target.put(path, data.clone());
    }
  }
  to.refresh().unwrap();
}

fn sample(p: Point) -> Sample {
  Sample::new(p.x, p.y, 0)
}

/// `path` in events of `each` samples.
fn gesture(ed: &mut Editor<MemoryStorage>, tool: Tool, path: &[Point], each: usize) {
  ed.set_tool(tool).unwrap();
  ed.pointer_down(PointerKind::Mouse, sample(path[0])).unwrap();
  for event in path[1..].chunks(each) {
    let samples: Vec<_> = event.iter().copied().map(sample).collect();
    ed.pointer_move(&samples).unwrap();
  }
  ed.pointer_up().unwrap();
}

type Shape = (InkTool, Vec<[u32; 2]>);
/// By place on the page: a block, and a stroke in it.
type Place = (usize, Option<usize>);

fn shape(s: &Stroke) -> Shape {
  let points = s.points.xy().iter().map(|p| p.map(f32::to_bits));
  (s.tool, points.collect())
}

/// The strokes of the page block by block, and which of them and of the blocks are selected. Without ids: new ink gets
/// random ones.
fn seen(ed: &Editor<MemoryStorage>) -> (Vec<Vec<Shape>>, Vec<Place>, usize) {
  let page = ed.page().unwrap();
  let ink = |b: &Block| match &b.content {
    BlockContent::Ink(ink) => ink.strokes.clone(),
    _ => Vec::new(),
  };
  // a deleted PDF page may stay selected
  let place = |b: &BlockId| page.blocks.iter().position(|p| p.id == *b).unwrap_or(usize::MAX);
  let mut selected: Vec<_> = ed
    .selection()
    .iter()
    .map(|item| match item {
      Item::Block(b) => (place(b), None),
      Item::Stroke(b, s) => {
        let strokes = page.blocks.get(place(b)).map(ink).unwrap_or_default();
        (place(b), strokes.iter().position(|x| x.id == *s))
      }
    })
    .collect();
  selected.sort();
  let shapes = page.blocks.iter().map(|b| ink(b).iter().map(shape).collect());
  (shapes.collect(), selected, ed.undo_len())
}

/// Every touch, edit, undo and change from another device gives the same page and selection whether all strokes are
/// ready, none or some.
#[test]
fn touches_find_the_same_strokes_while_they_are_made_ready() {
  let (mut erased, mut selected, mut unfinished) = (0, 0, 0);
  let seeds = std::env::var("OXNOTE_HITS_SEEDS").map_or(8, |s| s.parse().unwrap());
  for seed in 1..=seeds {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15 ^ (seed * 0x1234_5677));
    let text = Block::new(Point::new(100.0, 100.0), BlockContent::Text(TextContent::default()));
    let mut anchored = rng.ink(60);
    anchored.anchor = Some(Anchor::Block { block: text.id });
    let blocks = vec![rng.ink(300), text.clone(), anchored, rng.ink(1), rng.ink(400)];
    let (big, small) = (blocks[4].id, blocks[3].id);
    let mut files = folder(blocks);
    // ink on a PDF page is in a layer that goes with the page
    let pdf = seed % 2 == 0;
    if pdf {
      let mut ed = open(&files);
      ed.insert_pdf(&testpdf::lecture_v1(), Point::ZERO, PdfInsert::default())
        .unwrap();
      for _ in 0..40 {
        let from = rng.point();
        let to = Point::new(from.x + rng.f(-30.0, 30.0), from.y + rng.f(-30.0, 30.0));
        gesture(&mut ed, Tool::Pen, &[from, to], 1);
      }
      files = ed.store().unwrap().storage().clone();
      let page = ed.page().unwrap();
      let on_pdf = |b: &&Block| matches!(b.anchor, Some(Anchor::PdfPage { .. }));
      assert!(page.blocks.iter().any(|b| on_pdf(&b)));
    }
    let mut other = Store::open(files.clone(), Uuid::from_u128(2)).unwrap();
    let (mut whole, mut parts) = (open(&files), open(&files));
    for step in 0..50 {
      whole.prepare_hits().unwrap();
      if rng.below(3) == 0 {
        parts.start_hits().unwrap();
        let mut left = rng.below(3) as i32;
        let stop = &mut || {
          left -= 1;
          left < 0
        };
        parts.go_on_hits(stop).unwrap();
      }
      unfinished += usize::from(parts.hits_waiting());
      let from = rng.point();
      let mut path = vec![from];
      for _ in 0..rng.below(12) {
        let last = path[path.len() - 1];
        path.push(Point::new(last.x + rng.f(-60.0, 60.0), last.y + rng.f(-60.0, 60.0)));
      }
      let each = 1 + rng.below(12);
      let (dx, dy, by) = (rng.f(-80.0, 80.0), rng.f(-80.0, 80.0), rng.point());
      let action = rng.below(16);
      let radius = rng.f(0.0, 30.0);
      let undos = 1 + rng.below(6);
      let remote = match action {
        9 => Some(Op::UpdateBlock {
          id: text.id,
          position: Some(by),
          size: Default::default(),
          anchor: Default::default(),
          pos: None,
          content: None,
        }),
        10 => Some(Op::AddStrokes {
          block: big,
          strokes: (0..3).map(|_| rng.stroke()).collect(),
          after: None,
          revive: false,
        }),
        11 if step > 25 => Some(Op::DeleteBlock { id: small }),
        _ => None,
      };
      if let Some(op) = remote {
        other.apply(vec![op], step).unwrap();
      }
      let before = seen(&parts);
      for ed in [&mut whole, &mut parts] {
        ed.set_eraser_radius(radius);
        match action {
          0..=2 => gesture(ed, Tool::Eraser, &path, each),
          3 => gesture(ed, Tool::Pen, &path, each),
          4 => {
            ed.clear_selection();
            let (w, h) = (dx.abs() + 20.0, dy.abs() + 20.0);
            let corners = [(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)];
            let around = corners.map(|(x, y)| Point::new(from.x + x, from.y + y));
            gesture(ed, Tool::Lasso, &around, each);
          }
          5 => ed.tap_select(from).unwrap(),
          6 if rng.0.is_multiple_of(2) => ed.move_selection(dx, dy).unwrap(),
          6 => ed.delete_selection().unwrap(),
          7 => drop(ed.undo().unwrap()),
          8 => drop(ed.redo().unwrap()),
          9..=11 => sync(&other, ed),
          // much at once, and back
          12 => {
            ed.clear_selection();
            let corners = [(-90.0, -90.0), (250.0, -90.0), (250.0, 900.0), (-90.0, 900.0)];
            gesture(ed, Tool::Lasso, &corners.map(|(x, y)| Point::new(x, y)), 4);
            ed.delete_selection().unwrap();
          }
          13 => (0..undos).for_each(|_| {
            ed.undo().unwrap();
          }),
          14 if pdf => {
            let of = |b: &&Block| matches!(b.content, BlockContent::PdfPage(_));
            let Some((id, content)) = ed
              .page()
              .unwrap()
              .blocks
              .iter()
              .find(of)
              .map(|b| (b.id, b.content.clone()))
            else {
              continue;
            };
            let BlockContent::PdfPage(p) = content else {
              unreachable!()
            };
            if undos > 2 {
              ed.select(vec![Item::Block(id)]);
              ed.move_selection(dx, dy).unwrap();
            } else {
              ed.delete_pdf_pages(p.page.document, 0..1).unwrap();
            }
          }
          _ => {
            ed.open_page(OTHER_PAGE).unwrap();
            ed.open_page(PAGE).unwrap();
          }
        }
      }
      let now = seen(&parts);
      assert!(seen(&whole) == now, "seed {seed}, step {step}, action {action}");
      erased += usize::from(action < 3 && before.0 != now.0);
      selected += usize::from(matches!(action, 4 | 5) && !now.1.is_empty());
    }
    while whole.undo().unwrap() {
      assert!(parts.undo().unwrap());
      assert!(seen(&whole).0 == seen(&parts).0, "seed {seed}, undone");
    }
  }
  assert!(
    erased > 20 && selected > 10 && unfinished > 50,
    "{erased} {selected} {unfinished}"
  );
}

/// Which of two strokes was filed first must not matter.
#[test]
fn a_tap_selects_the_stroke_drawn_last() {
  let line = |y: f32| Stroke {
    id: StrokeId::new(),
    tool: InkTool::Pen,
    color: Color::BLACK,
    width: 2.0,
    fit_to_curve: false,
    flat_ends: false,
    points: [InkPoint::new(0.0, y), InkPoint::new(50.0, y)].into_iter().collect(),
  };
  let ink = Block::new(
    Point::ZERO,
    BlockContent::Ink(InkContent {
      strokes: vec![line(10.0), line(11.0), line(200.0)],
    }),
  );
  let (block, strokes) = match &ink.content {
    BlockContent::Ink(i) => (ink.id, i.strokes.clone()),
    _ => unreachable!(),
  };
  let mut ed = open(&folder(vec![ink]));
  ed.prepare_hits().unwrap();
  // filed last, still drawn first
  ed.select(vec![Item::Stroke(block, strokes[0].id)]);
  ed.move_selection(0.0, 300.0).unwrap();
  ed.move_selection(0.0, -300.0).unwrap();
  ed.tap_select(Point::new(20.0, 10.5)).unwrap();
  assert_eq!(ed.selection(), [Item::Stroke(block, strokes[1].id)]);
}

/// Highlighters are drawn below all other ink of the page, also when they came later or are in a layer above.
#[test]
fn a_tap_selects_a_highlighter_only_without_other_ink() {
  let line = |tool, y: f32, to: f32| Stroke {
    id: StrokeId::new(),
    tool,
    color: Color::BLACK,
    width: 6.0,
    fit_to_curve: false,
    flat_ends: false,
    points: [InkPoint::new(0.0, y), InkPoint::new(to, y)].into_iter().collect(),
  };
  let layer = |strokes: &[Stroke]| {
    let strokes = strokes.to_vec();
    Block::new(Point::ZERO, BlockContent::Ink(InkContent { strokes }))
  };
  let pen = line(InkTool::Pen, 10.0, 50.0);
  let [same, above, top] = [90.0, 90.0, 130.0].map(|to| line(InkTool::Highlighter, 11.0, to));
  let blocks = [layer(&[pen.clone(), same]), layer(&[above.clone(), top.clone()])];
  let ids = [blocks[0].id, blocks[1].id];
  let mut ed = open(&folder(blocks.to_vec()));
  let mut tap = |x: f32| {
    ed.tap_select(Point::new(x, 10.5)).unwrap();
    ed.selection().to_vec()
  };
  assert_eq!(tap(20.0), [Item::Stroke(ids[0], pen.id)]);
  assert_eq!(tap(70.0), [Item::Stroke(ids[1], top.id)]);

  // a picture hides the pen below it, the highlighter above it is seen
  let picture = BlockContent::Image(ImageContent {
    size: Some(Size::new(30.0, 30.0)),
    ..Default::default()
  });
  let blocks = [
    layer(std::slice::from_ref(&pen)),
    Block::new(Point::ZERO, picture),
    layer(std::slice::from_ref(&top)),
  ];
  let ids = [blocks[0].id, blocks[2].id];
  let mut ed = open(&folder(blocks.to_vec()));
  let mut tap = |x: f32| {
    ed.tap_select(Point::new(x, 10.5)).unwrap();
    ed.selection().to_vec()
  };
  assert_eq!(tap(20.0), [Item::Stroke(ids[1], top.id)]);
  assert_eq!(tap(40.0), [Item::Stroke(ids[0], pen.id)]);
}

/// An edit in a block that is half made ready has its strokes looked at from the first one on again: also those that
/// are ready ask for the time.
#[test]
fn strokes_that_are_ready_are_passed_in_steps() {
  let mut r = Rng(11);
  let files = folder(vec![r.ink(30_000)]);
  let (mut whole, mut all) = (open(&files), 0);
  whole.start_hits().unwrap();
  whole
    .go_on_hits(&mut || {
      all += 1;
      false
    })
    .unwrap();
  let mut ed = open(&files);
  ed.start_hits().unwrap();
  let mut asked = 0;
  // all but the last few
  ed.go_on_hits(&mut || {
    asked += 1;
    asked == all
  })
  .unwrap();
  assert!(ed.hits_waiting(), "some are left");
  let block = ed.page().unwrap().blocks[0].id;
  let BlockContent::Ink(ink) = &ed.page().unwrap().blocks[0].content else {
    panic!()
  };
  ed.select(vec![Item::Stroke(block, ink.strokes[5].id)]);
  ed.delete_selection().unwrap();
  let (mut steps, mut longest) = (0, 0.0f64);
  while ed.hits_waiting() {
    let started = std::time::Instant::now();
    ed.go_on_hits(&mut || true).unwrap();
    longest = longest.max(started.elapsed().as_secs_f64() * 1000.0);
    steps += 1;
  }
  println!("{steps} steps, the longest {longest:.2} ms");
  assert!(steps >= 14, "{steps} steps for 30000 strokes");
}
