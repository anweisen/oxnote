use std::path::PathBuf;

use oxnote_core::{AssetId, PdfDocument, Rect, RemovedReason, Size};
use oxnote_pdf::signature::PageSignature;
use oxnote_pdf::{PdfError, PdfFile, PlanEntry, RenderRequest, align, open, signatures, testpdf};

fn fixture(name: &str, generated: Vec<u8>) -> Vec<u8> {
  let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
    .join("../../testdata/pdf")
    .join(name);
  if std::env::var_os("OXNOTE_UPDATE_PDF").is_some() {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let tmp = path.with_extension(format!("tmp{:?}", std::thread::current().id()).replace(['(', ')'], ""));
    std::fs::write(&tmp, &generated).unwrap();
    std::fs::rename(&tmp, &path).unwrap();
  }
  let stored =
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e} (OXNOTE_UPDATE_PDF=1 writes it)", path.display()));
  assert!(
    stored == generated,
    "{name} differs from the generator; OXNOTE_UPDATE_PDF=1 rewrites it"
  );
  stored
}

fn shapes() -> Box<dyn PdfFile> {
  open(fixture("shapes.pdf", testpdf::shapes())).unwrap()
}

fn lecture(v: u32) -> Box<dyn PdfFile> {
  match v {
    1 => open(fixture("lecture-v1.pdf", testpdf::lecture_v1())).unwrap(),
    _ => open(fixture("lecture-v2.pdf", testpdf::lecture_v2())).unwrap(),
  }
}

#[test]
fn page_count_and_sizes() {
  let f = shapes();
  assert_eq!(f.page_count(), 5);
  assert_eq!(f.page_size(0).unwrap(), Size::new(595.0, 842.0));
  assert_eq!(
    f.page_size(1).unwrap(),
    Size::new(792.0, 612.0),
    "rotated by 90 degrees"
  );
  assert_eq!(f.page_size(2).unwrap(), Size::new(300.0, 400.0), "crop box");
  assert_eq!(f.page_size(5), Err(PdfError::NoSuchPage { index: 5, count: 5 }));
  assert_eq!(lecture(1).page_count(), 12);
  assert_eq!(lecture(2).page_count(), 13);
}

fn dark_pixels(rgba: &[u8]) -> usize {
  rgba.as_chunks::<4>().0.iter().filter(|p| p[0] < 128).count()
}

#[test]
fn render_whole_page() {
  let f = shapes();
  let b = f.render(0, &RenderRequest::page(1.0)).unwrap();
  assert_eq!((b.width, b.height), (595, 842));
  assert_eq!(b.rgba.len(), 595 * 842 * 4);
  let dark = dark_pixels(&b.rgba);
  assert!(dark > 200 && dark < 595 * 842 / 10, "{dark} dark pixels");
  assert!(b.rgba.as_chunks::<4>().0.iter().all(|p| p[3] == 255), "opaque on white");

  let r = f.render(1, &RenderRequest::page(0.5)).unwrap();
  assert_eq!((r.width, r.height), (396, 306));
  assert!(dark_pixels(&r.rgba) > 1000);

  let empty = f.render(4, &RenderRequest::page(0.25)).unwrap();
  assert_eq!(dark_pixels(&empty.rgba), 0);
}

#[test]
fn render_region_equals_crop_of_full_page() {
  let f = lecture(1);
  let full = f.render(1, &RenderRequest::page(2.0)).unwrap();
  let region = Rect::new(60.0, 60.0, 128.0, 64.0);
  let tile = f
    .render(
      1,
      &RenderRequest {
        region: Some(region),
        ..RenderRequest::page(2.0)
      },
    )
    .unwrap();
  assert_eq!((tile.width, tile.height), (256, 128));
  assert!(dark_pixels(&tile.rgba) > 100);
  let mut diff = 0u64;
  for y in 0..128usize {
    for x in 0..256usize {
      let t = &tile.rgba[(y * 256 + x) * 4..][..4];
      let g = &full.rgba[((y + 120) * full.width as usize + x + 120) * 4..][..4];
      diff += t.iter().zip(g).map(|(a, b)| u64::from(a.abs_diff(*b))).sum::<u64>();
    }
  }
  let mean = diff as f64 / (256.0 * 128.0 * 4.0);
  assert!(mean < 1.0, "mean difference {mean}");
}

#[test]
fn render_rejects_bad_requests() {
  let f = shapes();
  assert!(matches!(
    f.render(0, &RenderRequest::page(100.0)),
    Err(PdfError::TooLarge { .. })
  ));
  assert!(matches!(
    f.render(0, &RenderRequest::page(0.0)),
    Err(PdfError::BadRequest(_))
  ));
  let nan = RenderRequest {
    region: Some(Rect::new(f32::NAN, 0.0, 1.0, 1.0)),
    ..RenderRequest::page(1.0)
  };
  assert!(matches!(f.render(0, &nan), Err(PdfError::BadRequest(_))));
}

/// A worker's run shares caches between pages, tiles and scales without changing a pixel, and a page that fails does
/// not end it.
#[test]
fn render_each_gives_the_same_pixels_as_single_renders() {
  let f = lecture(1);
  let tile = |scale, x| RenderRequest {
    region: Some(Rect::new(x, 60.0, 128.0, 64.0)),
    ..RenderRequest::page(scale)
  };
  let jobs = [
    (1, tile(2.0, 60.0)),
    (1, tile(2.0, 188.0)),
    (99, RenderRequest::page(1.0)),
    (2, RenderRequest::page(0.5)),
    (1, tile(4.0, 60.0)),
  ];
  let (mut next, mut results) = (jobs.iter(), Vec::new());
  f.render_each(&mut || next.next().copied(), &mut |r| results.push(r));
  assert_eq!(results.len(), jobs.len());
  for ((index, request), result) in jobs.iter().zip(results) {
    match (f.render(*index, request), result) {
      (Ok(a), Ok(b)) => assert!(a.rgba == b.rgba && a.width == b.width, "page {index}"),
      (Err(_), Err(_)) => assert_eq!(*index, 99),
      _ => panic!("page {index} differs"),
    }
  }
}

#[test]
fn render_from_threads() {
  let f: std::sync::Arc<dyn PdfFile> = std::sync::Arc::from(lecture(1));
  let handles: Vec<_> = (0..4)
    .map(|i| {
      let f = f.clone();
      std::thread::spawn(move || f.render(i, &RenderRequest::page(0.5)).unwrap().width)
    })
    .collect();
  for h in handles {
    assert_eq!(h.join().unwrap(), 298);
  }
}

#[test]
fn text_extraction() {
  let f = shapes();
  assert_eq!(f.text(0).unwrap(), "Plain page");
  assert_eq!(f.text(3).unwrap(), "Hello World\nSecond line");
  assert_eq!(f.text(4).unwrap(), "");
  let l = lecture(1);
  let t = l.text(2).unwrap();
  assert!(t.starts_with("Section 2\n"), "{t}");
  assert_eq!(t.lines().count(), 25);
  assert_eq!(t.lines().nth(1).unwrap(), testpdf::words(200, 8).join(" "));
  assert_eq!(l.text(6).unwrap(), "Figure 6");
}

#[test]
fn content_hash_changes_with_resource_names() {
  let (a, b) = (lecture(1), lecture(2));
  assert_ne!(a.content_hash(1).unwrap(), 0);
  assert_ne!(a.content_hash(1).unwrap(), b.content_hash(1).unwrap());
  assert_eq!(a.text(1).unwrap(), b.text(1).unwrap());
}

#[test]
fn align_lecture_versions() {
  let (old, new) = (signatures(&*lecture(1)), signatures(&*lecture(2)));
  assert!(old[6].dhash != 0, "figure page has a thumbnail hash");
  let plan = align(&old, &new);
  let summary: Vec<String> = plan
    .entries
    .iter()
    .map(|e| match e {
      PlanEntry::Unchanged { old, new } => format!("{old}={new}"),
      PlanEntry::Changed { old, new, .. } => format!("{old}~{new}"),
      PlanEntry::Inserted { new } => format!("+{new}"),
      PlanEntry::Removed { old } => format!("-{old}"),
    })
    .collect();
  assert_eq!(
    summary.join(" "),
    "0=0 1=1 2=2 3=3 +4 4=5 5~6 6=7 7=8 -8 9=9 10=10 11=11 +12"
  );
  assert_eq!(plan.counts(), (10, 1, 2, 1));

  let asset = AssetId::new();
  let mut doc = PdfDocument::new(asset, 12);
  let deleted = doc.page_ref(10).unwrap().page;
  doc.hide_pages(RemovedReason::Deleted, |p| p.source_index != 10);
  let p5 = doc.page_ref(5).unwrap().page;
  let p8 = doc.page_ref(8).unwrap().page;
  let new_asset = AssetId::new();
  let sizes: Vec<Size> = new.iter().map(|s| s.size).collect();
  let applied = plan.apply(&doc, new_asset, &sizes, true);
  let d = &applied.document;
  assert_eq!(d.asset, new_asset);
  assert_eq!(d.page(p5).unwrap().source_index, 6);
  assert_eq!(applied.removed, vec![p8]);
  assert_eq!(applied.inserted.len(), 2);
  assert!(d.is_removed(p8) && d.is_removed(deleted));
  let r8 = d.removed.iter().find(|r| r.page.id == p8).unwrap();
  assert_eq!((r8.asset, r8.reason), (asset, RemovedReason::NotInNewVersion));
  // deleted page 10 stays deleted, so new page 10 has no logical page
  let sources: Vec<u32> = d.pages.iter().map(|p| p.source_index).collect();
  assert_eq!(sources, vec![0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 11, 12]);
  assert!(d.pages.iter().all(|p| p.size == Some(Size::new(595.0, 842.0))));
  let without = plan.apply(&doc, new_asset, &sizes, false);
  assert!(without.inserted.is_empty());
  assert_eq!(without.document.pages.len(), 10);
}

/// Seeded random edit scripts on synthetic page signatures: the alignment must find exactly the script.
#[test]
fn align_random_edits() {
  let mut seed = 0x9e37_79b9_7f4a_7c15u64;
  let mut rnd = |n: u64| {
    seed ^= seed << 13;
    seed ^= seed >> 7;
    seed ^= seed << 17;
    seed % n
  };
  let page = |id: u64, edit: u64| {
    let mut ws: Vec<String> = (0..60).map(|w| format!("p{id}w{w}")).collect();
    for w in ws.iter_mut().step_by(5).take(edit as usize) {
      w.push('x');
    }
    PageSignature::from_text(Size::new(595.0, 842.0), &ws.join(" "), id + 1 + edit * 1_000_000)
  };
  for round in 0..200 {
    let n = 1 + rnd(if round % 20 == 0 { 400 } else { 40 }) as usize;
    let old: Vec<PageSignature> = (0..n as u64).map(|i| page(i, 0)).collect();
    let mut new = Vec::new();
    let mut expected = Vec::new();
    let mut next_id = 10_000u64;
    for i in 0..n as u64 {
      match rnd(10) {
        0 => expected.push(format!("-{i}")),
        1 => {
          expected.push(format!("+{}", new.len()));
          new.push(page(next_id, 0));
          next_id += 1;
          expected.push(format!("{i}={}", new.len()));
          new.push(page(i, 0));
        }
        2 => {
          expected.push(format!("{i}~{}", new.len()));
          new.push(page(i, 3));
        }
        _ => {
          expected.push(format!("{i}={}", new.len()));
          new.push(page(i, 0));
        }
      }
    }
    let plan = align(&old, &new);
    let got: Vec<String> = plan
      .entries
      .iter()
      .map(|e| match e {
        PlanEntry::Unchanged { old, new } => format!("{old}={new}"),
        PlanEntry::Changed { old, new, .. } => format!("{old}~{new}"),
        PlanEntry::Inserted { new } => format!("+{new}"),
        PlanEntry::Removed { old } => format!("-{old}"),
      })
      .collect();
    assert_eq!(got, expected, "round {round}");
  }
}

#[test]
fn align_moved_page() {
  let page = |id: u64| {
    let ws: Vec<String> = (0..40).map(|w| format!("p{id}w{w}")).collect();
    PageSignature::from_text(Size::new(595.0, 842.0), &ws.join(" "), 0)
  };
  let old: Vec<_> = (0..6).map(page).collect();
  let new: Vec<_> = [0, 1, 3, 4, 5, 2].into_iter().map(page).collect();
  let plan = align(&old, &new);
  assert_eq!(plan.mapping().get(&2), Some(&5));
  assert_eq!(plan.counts(), (6, 0, 0, 0));
}

#[test]
fn malformed_input_is_an_error() {
  for bytes in [
    Vec::new(),
    b"%PDF-1.4\n".to_vec(),
    b"not a pdf at all".to_vec(),
    vec![0u8; 4096],
  ] {
    assert!(open(bytes).is_err());
  }
  let good = testpdf::lecture_v1();
  for cut in [10, 100, good.len() / 2, good.len() - 30] {
    if let Ok(f) = open(good[..cut].to_vec()) {
      for i in 0..f.page_count() {
        let _ = f.page_size(i);
        let _ = f.text(i);
        let _ = f.lines(i);
        let _ = f.render(i, &RenderRequest::page(0.1));
      }
    }
  }
  let mut state = 12345u64;
  for round in 0..50 {
    let mut b = good.clone();
    for _ in 0..1 + round % 20 {
      state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
      let i = (state >> 33) as usize % b.len();
      b[i] = (state >> 20) as u8;
    }
    if let Ok(f) = open(b) {
      for i in 0..f.page_count().min(3) {
        let _ = f.text(i);
        let _ = f.lines(i);
        let _ = f.render(i, &RenderRequest::page(0.1));
      }
    }
  }
}

#[test]
fn truncated_pdfs_give_signatures_and_plans_not_panics() {
  let good = testpdf::lecture_v1();
  let full = signatures(open(good.clone()).unwrap().as_ref());
  for cut in (0..good.len()).step_by(good.len() / 23 + 1) {
    let Ok(file) = open(good[..cut].to_vec()) else {
      continue;
    };
    let sigs = signatures(file.as_ref());
    assert_eq!(sigs.len(), file.page_count() as usize);
    let plan = align(&full, &sigs);
    assert_eq!(plan.mapping().len(), plan.counts().0 + plan.counts().1);
  }
}

#[test]
fn crash_seeds_give_usable_page_sizes_or_errors() {
  // fuzz crash inputs (fuzz/README.md)
  let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/regressions/pdf_open");
  let mut seeds: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).collect();
  seeds.sort();
  assert!(!seeds.is_empty());
  for seed in seeds {
    let Ok(file) = open(std::fs::read(&seed).unwrap()) else {
      continue;
    };
    for i in 0..file.page_count() {
      if let Ok(size) = file.page_size(i) {
        let ok = size.width.is_finite() && size.height.is_finite() && size.width > 0.0 && size.height > 0.0;
        assert!(ok, "{} page {i}: {size:?}", seed.display());
      }
      let _ = file.render(i, &RenderRequest::page(0.05));
    }
  }
}
