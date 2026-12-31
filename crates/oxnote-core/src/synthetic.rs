//! Deterministic synthetic pages and notebooks for layout and latency tests.

use uuid::Uuid;

use crate::{
  Block, BlockContent, Color, FORMAT_VERSION, InkContent, InkPoint, InkTool, Notebook, NotebookId, Page, PageId, Point,
  Section, SectionEntry, SectionGroup, SectionGroupId, SectionId, Stroke, StrokeId, StrokePoints,
};

pub const SEED: u64 = 0x0A11_CE5E_ED00_0009;
pub const LARGE_STROKES: usize = 20_000;

const PAGE_SIZE: (f32, f32) = (1500.0, 20000.0);
/// Strokes are grouped into horizontal bands of this height, one ink block each, as a long handwritten page is.
const BAND_HEIGHT: f32 = 100.0;

/// SplitMix64: a fixed, dependency-free generator, so the synthetic page is identical on every machine.
pub struct Rng(u64);

impl Rng {
  pub fn new(seed: u64) -> Self {
    Self(seed)
  }

  fn next_u64(&mut self) -> u64 {
    self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = self.0;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
  }

  /// Uniform in `[0, 1)`.
  fn unit(&mut self) -> f32 {
    (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
  }

  pub fn range(&mut self, lo: f32, hi: f32) -> f32 {
    lo + (hi - lo) * self.unit()
  }
}

/// `strokes` strokes of 50-200 points over a 1500 x 20000 pt page: pens of 0.5-3 pt (half with pressure), a few
/// highlighters, smooth curvy paths like handwriting.
pub fn ink_page(strokes: usize) -> Page {
  let mut rng = Rng::new(SEED);
  let colors = [
    Color::BLACK,
    Color::rgb(20, 40, 160),
    Color::rgb(200, 30, 30),
    Color::rgb(30, 120, 40),
  ];
  let bands = (PAGE_SIZE.1 / BAND_HEIGHT) as usize;
  let mut blocks: Vec<Vec<Stroke>> = vec![Vec::new(); bands];
  for _ in 0..strokes {
    let n = 50 + (rng.next_u64() % 151) as usize;
    let highlighter = rng.unit() < 0.05;
    let pressure = rng.unit() < 0.5;
    let (tool, color, width) = if highlighter {
      (InkTool::Highlighter, Color::rgb(255, 235, 0), rng.range(8.0, 14.0))
    } else {
      let c = colors[(rng.next_u64() % colors.len() as u64) as usize];
      (InkTool::Pen, c, rng.range(0.5, 3.0))
    };
    let (mut x, mut y) = (rng.range(20.0, PAGE_SIZE.0 - 20.0), rng.range(20.0, PAGE_SIZE.1 - 20.0));
    let mut heading = rng.range(0.0, std::f32::consts::TAU);
    let mut points = StrokePoints::with_capacity(n);
    for i in 0..n {
      heading += rng.range(-0.35, 0.35);
      x = (x + heading.cos() * rng.range(0.4, 1.6)).clamp(0.0, PAGE_SIZE.0);
      y = (y + heading.sin() * rng.range(0.4, 1.6)).clamp(0.0, PAGE_SIZE.1);
      points.push(if pressure {
        let t = i as f32 / (n - 1) as f32;
        InkPoint::with_pressure(x, y, 0.3 + 0.7 * (t * std::f32::consts::PI).sin())
      } else {
        InkPoint::new(x, y)
      });
    }
    let band = ((points.xy()[0][1] / BAND_HEIGHT) as usize).min(bands - 1);
    blocks[band].push(Stroke {
      id: StrokeId::new(),
      tool,
      color,
      width,
      fit_to_curve: false,
      flat_ends: false,
      points,
    });
  }
  let mut page = Page::new("");
  page.blocks = blocks
    .into_iter()
    .filter(|s| !s.is_empty())
    .map(|strokes| Block::new(Point::new(0.0, 0.0), BlockContent::Ink(InkContent { strokes })))
    .collect();
  page
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hard {
  Empty,
  OnePage,
  LongTitles,
  Scripts,
  Deep,
  Many(usize),
}

/// A notebook with stable ids for exercising the page list and section tree.
pub fn hard_notebook(kind: Hard) -> Notebook {
  let name = match kind {
    Hard::Empty => "Empty".into(),
    Hard::OnePage => "One page".into(),
    Hard::LongTitles => "Long titles".into(),
    Hard::Scripts => "Scripts".into(),
    Hard::Deep => "Deep".into(),
    Hard::Many(count) => format!("Many {count}"),
  };
  let id = NotebookId::derived(Uuid::NAMESPACE_OID, format!("oxnote synthetic {name}").as_bytes());
  let entries = match kind {
    Hard::Empty => Vec::new(),
    Hard::OnePage => vec![SectionEntry::Section(fixture_section(id.0, 1, ["A page".into()]))],
    Hard::LongTitles => vec![SectionEntry::Section(fixture_section(
      id.0,
      1,
      ["a".repeat(300), "word ".repeat(59) + "words", String::new()],
    ))],
    Hard::Scripts => {
      let samples = ["العربية", "עברית", "中文", "👩\u{200d}💻", "e\u{301}"];
      let titles = samples.into_iter().map(str::to_owned).chain([samples.join(" ")]);
      vec![SectionEntry::Section(fixture_section(id.0, 1, titles))]
    }
    Hard::Deep => {
      let mut section = fixture_section(
        SectionGroupId::derived(id.0, &[12]).0,
        1,
        (0..=5).map(|level| format!("Page at level {level}")),
      );
      for (level, page) in (0..=5).zip(&mut section.pages) {
        page.level = level;
      }
      let mut entries = vec![SectionEntry::Section(section)];
      for number in (1..=12).rev() {
        entries = vec![SectionEntry::Group(SectionGroup {
          id: SectionGroupId::derived(id.0, &[number]),
          name: format!("Group {number}"),
          entries,
        })];
      }
      entries
    }
    Hard::Many(count) => {
      const GROUPS: usize = 20;
      const SECTIONS: usize = 10;
      let total_sections = GROUPS * SECTIONS;
      let mut rng = Rng::new(SEED);
      (0..GROUPS)
        .map(|group| {
          let name = format!("Group {}", group + 1);
          let id = SectionGroupId::derived(id.0, name.as_bytes());
          let entries = (0..SECTIONS)
            .map(|section| {
              let index = group * SECTIONS + section;
              let pages = count / total_sections + usize::from(index < count % total_sections);
              let titles = (0..pages).map(|_| {
                let len = 12 + rng.next_u64() % 29;
                (0..len)
                  .map(|_| char::from(b'a' + (rng.next_u64() % 26) as u8))
                  .collect()
              });
              SectionEntry::Section(fixture_section(id.0, section + 1, titles))
            })
            .collect();
          SectionEntry::Group(SectionGroup { id, name, entries })
        })
        .collect()
    }
  };
  Notebook {
    format: FORMAT_VERSION,
    id,
    name,
    color: None,
    entries,
    assets: Default::default(),
    documents: Vec::new(),
  }
}

fn fixture_section(parent: Uuid, number: usize, titles: impl IntoIterator<Item = String>) -> Section {
  let name = format!("Section {number}");
  let id = SectionId::derived(parent, name.as_bytes());
  let pages = titles
    .into_iter()
    .enumerate()
    .map(|(index, title)| Page {
      id: PageId::derived(id.0, &(index as u64).to_le_bytes()),
      title,
      level: 0,
      created_ms: None,
      modified_ms: None,
      author: None,
      background: None,
      blocks: Vec::new(),
    })
    .collect();
  Section {
    id,
    name,
    color: None,
    pages,
  }
}

#[cfg(test)]
mod tests {
  use std::collections::{BTreeSet, HashSet};

  use super::*;

  const ALL: [Hard; 7] = [
    Hard::Empty,
    Hard::OnePage,
    Hard::LongTitles,
    Hard::Scripts,
    Hard::Deep,
    Hard::Many(3_000),
    Hard::Many(30_000),
  ];

  fn titles(notebook: &Notebook) -> Vec<&str> {
    notebook.pages().map(|page| page.title.as_str()).collect()
  }

  fn ids(entries: &[SectionEntry], out: &mut Vec<Uuid>) {
    for entry in entries {
      match entry {
        SectionEntry::Group(group) => {
          out.push(group.id.0);
          ids(&group.entries, out);
        }
        SectionEntry::Section(section) => {
          out.push(section.id.0);
          out.extend(section.pages.iter().map(|page| page.id.0));
        }
      }
    }
  }

  #[test]
  fn hard_empty_and_one_page() {
    assert!(hard_notebook(Hard::Empty).entries.is_empty());
    assert_eq!(titles(&hard_notebook(Hard::OnePage)), ["A page"]);
  }

  #[test]
  fn hard_long_titles() {
    let notebook = hard_notebook(Hard::LongTitles);
    let titles = titles(&notebook);
    let [unbroken, spaced, empty] = titles.as_slice() else {
      panic!("expected three pages");
    };
    assert_eq!(unbroken.chars().count(), 300);
    assert!(unbroken.chars().all(char::is_alphabetic));
    assert_eq!(spaced.chars().count(), 300);
    let words: Vec<_> = spaced.split(' ').collect();
    assert_eq!(words.len(), 60);
    assert!(words.iter().all(|word| (1..=5).contains(&word.chars().count())));
    assert_eq!(*empty, "");
  }

  #[test]
  fn hard_scripts() {
    let notebook = hard_notebook(Hard::Scripts);
    let titles = titles(&notebook);
    let samples = ["العربية", "עברית", "中文", "👩\u{200d}💻", "e\u{301}"];
    let (mixed, single) = titles.split_last().unwrap();
    assert_eq!(single, samples);
    assert!(samples.iter().all(|sample| mixed.contains(sample)));
  }

  #[test]
  fn hard_deep_tree() {
    let notebook = hard_notebook(Hard::Deep);
    let sections = notebook.sections();
    let [(path, section)] = sections.as_slice() else {
      panic!("expected exactly one section");
    };
    assert_eq!(path.len(), 12);
    let pages: Vec<_> = section
      .pages
      .iter()
      .map(|page| (page.level, page.title.as_str()))
      .collect();
    // a page at level 1 needs one at level 0 above it
    assert_eq!(
      pages,
      [
        (0, "Page at level 0"),
        (1, "Page at level 1"),
        (2, "Page at level 2"),
        (3, "Page at level 3"),
        (4, "Page at level 4"),
        (5, "Page at level 5"),
      ]
    );
  }

  #[test]
  fn hard_many_pages() {
    for count in [0, 201, 3_000, 30_000] {
      let notebook = hard_notebook(Hard::Many(count));
      assert_eq!(notebook.entries.len(), 20);
      let mut spread = Vec::new();
      for entry in &notebook.entries {
        let SectionEntry::Group(group) = entry else {
          panic!("expected a top-level group");
        };
        assert_eq!(group.entries.len(), 10);
        for entry in &group.entries {
          let SectionEntry::Section(section) = entry else {
            panic!("expected a section");
          };
          spread.push(section.pages.len());
        }
      }
      let expected: Vec<_> = (0..200)
        .map(|index| count / 200 + usize::from(index < count % 200))
        .collect();
      assert_eq!(spread, expected);
      assert!(notebook.pages().all(|page| page.level == 0));

      let titles = titles(&notebook);
      assert!(titles.iter().all(|title| title.chars().all(char::is_alphabetic)));
      assert_eq!(titles.iter().collect::<HashSet<_>>().len(), count);
      let lengths: BTreeSet<_> = titles.iter().map(|title| title.chars().count()).collect();
      assert!(lengths.iter().all(|len| (12..=40).contains(len)));
      if count >= 3_000 {
        assert!(lengths.into_iter().eq(12..=40));
      }
    }
  }

  #[test]
  fn hard_ids_are_unique() {
    for kind in ALL {
      let notebook = hard_notebook(kind);
      let mut all = vec![notebook.id.0];
      ids(&notebook.entries, &mut all);
      assert_eq!(all.iter().collect::<HashSet<_>>().len(), all.len(), "{kind:?}");
    }
  }

  #[test]
  fn hard_notebooks_are_repeatable() {
    for kind in ALL {
      assert!(hard_notebook(kind) == hard_notebook(kind), "{kind:?}");
    }
  }

  #[test]
  fn stable_page() {
    let page = ink_page(LARGE_STROKES);
    let strokes: usize = page
      .blocks
      .iter()
      .map(|b| match &b.content {
        BlockContent::Ink(i) => i.strokes.len(),
        _ => 0,
      })
      .sum();
    let segments: usize = page
      .blocks
      .iter()
      .map(|b| match &b.content {
        BlockContent::Ink(i) => i.strokes.iter().map(|s| s.points.len().max(1) - 1).sum(),
        _ => 0,
      })
      .sum();
    assert_eq!(page.blocks.len(), 200);
    assert_eq!(strokes, LARGE_STROKES);
    assert_eq!(segments, 2_487_406);
  }
}
