//! One line per thing a user does, on a small and a large page: to compare two builds case by case.

use super::*;
use oxnote_canvas::Preview;
use oxnote_ink::Tip;

const FRAMES: usize = 120;
const SMALL_STROKES: usize = 300;
/// The fastest pass counts: a GPU that clocks down in between doubles the times of a whole pass.
const PASSES: usize = 3;

/// `--cases <display scale> [<.one or dir> <page number> [starting y in pt]]`
pub(super) fn run(mut args: impl Iterator<Item = String>) {
  let scale: f32 = args.next().expect("display scale").parse().expect("scale");
  if let Some(path) = args.next() {
    let index: usize = args.next().expect("page number").parse().expect("page number");
    let import = oxnote_import_one::import_path(path.as_ref()).expect("import");
    let page = import.notebook.pages().nth(index - 1).expect("page").clone();
    let y = args.next().map_or(0.0, |s| s.parse().expect("starting y in points"));
    measure("imported", scale, y, &page, &import.notebook, &import.assets);
    return;
  }
  for (name, strokes) in [("small", SMALL_STROKES), ("large", LARGE_STROKES)] {
    let page = ink_page(strokes);
    measure(
      name,
      scale,
      0.0,
      &page,
      &Notebook::new("bench"),
      &MemoryAssetStore::default(),
    );
  }
}

fn measure(name: &str, scale: f32, y: f32, page: &Page, nb: &Notebook, assets: &MemoryAssetStore) {
  let (device, queue) = gpu();
  let target = target(&device);
  let wait = || drop(device.poll(wgpu::PollType::wait_indefinitely()));
  for zoom in [0.25, 1.0] {
    let mut start = View::new(SIZE, scale);
    start.zoom = zoom;
    start.origin = Point::new(0.0, y);

    // the first page: a new canvas to its first complete frame
    let mut first = Vec::new();
    let mut canvas = None;
    for _ in 0..5 {
      let t = Instant::now();
      let mut c = Canvas::new(&device, &queue, FORMAT);
      c.set_page(&device, &queue, page, nb, assets);
      c.render(&device, &queue, &target, &start);
      wait();
      let shown = t.elapsed();
      let mut frames = 1;
      while c.is_loading() && frames < 500 {
        c.render(&device, &queue, &target, &start);
        frames += 1;
      }
      wait();
      first.push((t.elapsed(), shown, frames));
      canvas = Some(c);
    }
    first.sort();
    let (complete, shown, frames) = first[2];
    println!(
      "{name} {zoom} first page: shown {:.2} ms, complete {:.2} ms, {frames} frames",
      ms(shown),
      ms(complete)
    );
    let mut canvas = canvas.expect("a canvas");

    // a page switch: the page is prepared on another thread, the rest is the UI thread's
    let mut preparer = canvas.preparer();
    let (mut ui, mut worst, mut all) = (Vec::new(), Vec::new(), Vec::new());
    for _ in 0..7 {
      let prepared = preparer.prepare(page, nb, assets);
      let t = Instant::now();
      canvas.set_prepared(&device, &queue, prepared);
      canvas.render(&device, &queue, &target, &start);
      ui.push(t.elapsed());
      let mut slowest = Duration::ZERO;
      let mut frames = 0;
      while canvas.is_loading() && frames < 500 {
        let f = Instant::now();
        canvas.render(&device, &queue, &target, &start);
        slowest = slowest.max(f.elapsed());
        frames += 1;
      }
      wait();
      worst.push(slowest);
      all.push(t.elapsed());
    }
    for v in [&mut ui, &mut worst, &mut all] {
      v.sort();
    }
    println!(
      "{name} {zoom} page switch: UI thread {:.2} ms, slowest later frame {:.2} ms, complete {:.2} ms",
      ms(pct(&ui, 50)),
      ms(pct(&worst, 50)),
      ms(pct(&all, 50))
    );

    let memory = |when: &str, canvas: &Canvas| {
      let mib = |b: u64| b as f64 / (1024.0 * 1024.0);
      let resident = std::fs::read_to_string("/proc/self/statm")
        .ok()
        .and_then(|s| s.split(' ').nth(1)?.parse::<u64>().ok())
        .map_or(0, |pages| pages * 4096);
      println!(
        "{name} {zoom} memory {when}: ink {:.1} MiB, ink tiles {:.1} MiB, tiles on the CPU {:.1} MiB, \
         images {:.1} MiB, process {:.0} MiB",
        mib(canvas.ink_gpu_bytes()),
        mib(canvas.ink_tile_gpu_bytes()),
        mib(canvas.ink_tile_cpu_bytes() as u64),
        mib(canvas.image_cache_bytes()),
        mib(resident),
      );
    };
    memory("opened", &canvas);

    for what in ["pan", "pan fast", "zoom", "hover", "write", "highlighter", "lasso"] {
      let renders = canvas.page_renders();
      let mut passes = Vec::new();
      for _ in 0..PASSES {
        let mut view = start;
        for _ in 0..30 {
          canvas.render(&device, &queue, &target, &view);
        }
        wait();
        let (mut cpu, mut all) = (Vec::new(), Vec::new());
        let mut points = Vec::new();
        for i in 0..FRAMES {
          let at = Point::new(300.0 + i as f32 * 4.0, 400.0 + (i as f32 * 0.2).sin() * 60.0);
          let t = Instant::now();
          match what {
            "pan" => view.origin.y = y + (i + 1) as f32 * 6.0,
            "pan fast" => view.origin.y = y + (i + 1) as f32 * 90.0,
            "zoom" => view.zoom = zoom * 1.01_f32.powi(i as i32 + 1),
            "hover" => canvas.set_preview(Some(Preview { tip: Tip::Lasso, at })),
            _ => {
              let p = view.to_page(at);
              points.push(InkPoint::new(p.x, p.y));
              let (tool, color, width) = match what {
                "highlighter" => (InkTool::Highlighter, Color::rgb(255, 235, 0), 12.0),
                "lasso" => (InkTool::Pen, Color::rgba(60, 110, 210, 220), 1.0),
                _ => (InkTool::Pen, Color::BLACK, 2.0),
              };
              let stroke = Stroke {
                id: StrokeId::new(),
                tool,
                color,
                width,
                fit_to_curve: false,
                points: points.clone().into(),
              };
              canvas.set_wet(&device, &queue, &[stroke]);
            }
          }
          canvas.render(&device, &queue, &target, &view);
          cpu.push(t.elapsed());
          wait();
          all.push(t.elapsed());
        }
        canvas.set_preview(None);
        canvas.set_wet(&device, &queue, &[]);
        cpu.sort();
        all.sort();
        passes.push((all, cpu));
      }
      passes.sort_by_key(|(all, _)| pct(all, 50));
      let (all, cpu) = &passes[0];
      println!(
        "{name} {zoom} {what}: frame p50 {:.2} ms, p95 {:.2} ms, CPU p50 {:.2} ms, p95 {:.2} ms, page drawn {}",
        ms(pct(all, 50)),
        ms(pct(all, 95)),
        ms(pct(cpu, 50)),
        ms(pct(cpu, 95)),
        (canvas.page_renders() - renders) / PASSES as u64,
      );
    }
    memory("after all", &canvas);
  }
}
