use super::*;

/// Match a dense page at 30 % (~2250 visible strokes, ~235k points). Group strokes spatially in
/// writing order instead of alternating between distant tiles on every stroke.
fn dense_page(large: bool) -> Page {
  let mut page = ink_page(16_000);
  // The untrimmed page exceeds the optional motion buffer budget at the same local density.
  // Otherwise keep the first 6000 pt, including a margin beyond every tested viewport. This matches the
  // reference page length as well as local density, with enough ink for cold tile uploads.
  if !large {
    page.blocks.truncate(60);
  }
  for block in &mut page.blocks {
    let BlockContent::Ink(ink) = &mut block.content else {
      unreachable!()
    };
    ink.strokes.sort_by_key(|s| s.points.xy()[0][0] as u32);
    for s in &mut ink.strokes {
      s.points.truncate(115);
    }
  }
  page
}

pub(super) fn run(mut args: impl Iterator<Item = String>) {
  let scale: f32 = args.next().expect("display scale").parse().expect("scale");
  assert!(scale.is_finite() && scale > 0.0);
  let input = args.next();
  if let Some(path) = input.as_deref().filter(|&s| s != "--large") {
    let index: usize = args.next().expect("page number").parse().expect("page number");
    let import = oxnote_import_one::import_path(path.as_ref()).expect("import");
    let page = import.notebook.pages().nth(index - 1).expect("page");
    let y = args.next().map(|s| s.parse().expect("starting y in points"));
    measure(scale, y, page, &import.notebook, &import.assets);
  } else {
    measure(
      scale,
      None,
      &dense_page(input.as_deref() == Some("--large")),
      &Notebook::new("bench"),
      &MemoryAssetStore::default(),
    );
  }
}

fn measure(scale: f32, y: Option<f32>, page: &Page, nb: &Notebook, assets: &MemoryAssetStore) {
  let origins = oxnote_canvas::resolve_origins(page);
  let mut strokes = Vec::new();
  for block in &page.blocks {
    if let BlockContent::Ink(ink) = &block.content {
      for s in &ink.strokes {
        if let Some(mut bounds) = s.bounds() {
          bounds.origin.x += origins[&block.id].x;
          bounds.origin.y += origins[&block.id].y;
          strokes.push((bounds, s.points.len()));
        }
      }
    }
  }
  let (device, queue) = gpu();
  let target = target(&device);
  let mut worst = 0.0_f64;
  for zoom in [0.25, 0.30, 0.35, 0.60, 0.70, 0.80, 0.90, 1.0, 1.25] {
    for pan in [false, true] {
      let mut canvas = Canvas::new(&device, &queue, FORMAT);
      let mut view = View::new(SIZE, scale);
      view.zoom = zoom;
      let start = Instant::now();
      canvas.set_page(&device, &queue, page, nb, assets);
      // Flush static uploads separately. No warmup draw, so frame 1 includes all on-demand work.
      queue.submit([]);
      device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
      let path = if pan { "pan" } else { "scroll" };
      println!(
        "scale={scale} zoom={zoom} {path} setup {:.2} ms, resident ink {} B",
        ms(start.elapsed()),
        canvas.ink_gpu_bytes()
      );
      for pass in ["first", "repeat"] {
        let mut frames = Vec::new();
        let mut samples = Vec::new();
        for i in 1..=150 {
          let prev = view.origin;
          // Centre narrower high-DPI views over the writing, below the header.
          let inset = (1.0 - 1.0 / scale).max(0.0);
          let x = 400.0 * inset
            + if pan {
              -300.0 + 300.0 * (i as f32 * 0.04).sin()
            } else {
              0.0
            };
          view.origin = Point::new(x, y.unwrap_or(1800.0 * inset) + 11.0 * i as f32);
          assert!(prev.y != view.origin.y && (!pan || prev.x != x));
          let before = canvas.image_cache_bytes();
          let t = Instant::now();
          canvas.render(&device, &queue, &target, &view);
          device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
          frames.push(t.elapsed());
          let right = x + SIZE.0 as f32 / view.px_per_pt();
          let bottom = view.origin.y + SIZE.1 as f32 / view.px_per_pt();
          let visible = strokes.iter().filter(|(b, _)| {
            b.right() >= x && b.origin.x <= right && b.bottom() >= view.origin.y && b.origin.y <= bottom
          });
          let (count, points) = visible.fold((0, 0), |(n, p), (_, len)| (n + 1, p + len));
          assert!(
            count >= 20 && points >= 1000,
            "too little visible ink: {count} strokes, {points} points"
          );
          samples.push((
            count,
            points,
            canvas.shape_stats(),
            canvas.image_cache_bytes().saturating_sub(before),
          ));
        }
        let mut counts = samples.iter().map(|(_, points, ..)| *points).collect::<Vec<_>>();
        counts.sort_unstable();
        if zoom == 0.30 && scale == 1.0 {
          assert!(counts[75] >= 200_000, "expected a dense region");
        }
        let peak = frames.iter().enumerate().max_by_key(|(_, t)| *t).unwrap().0;
        println!("{pass} worst frame {}, median visible points {}", peak + 1, counts[75]);
        for (i, (frame, (count, points, stats, images))) in frames.iter().zip(samples).enumerate() {
          println!(
            "frame {} {:.3}ms visible={count}/{points} image_cache_growth={images} {stats:?}",
            i + 1,
            ms(*frame)
          );
        }
        frames.sort();
        print_percentiles(&format!("{zoom} {path} {pass}"), &frames);
        worst = worst.max(ms(pct(&frames, 99)));
      }
    }
  }
  assert!(worst <= 16.7, "motion p99 {worst:.2} ms exceeds 16.7 ms");
}
