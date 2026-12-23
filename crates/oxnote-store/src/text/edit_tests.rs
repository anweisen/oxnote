//! Edits of texts with characters of all sizes, over and over.

use oxnote_core::NodeId;
use uuid::Uuid;

use super::*;

const BLOCK: BlockId = BlockId(Uuid::from_u128(12));

struct Rng(u64);

impl Rng {
  fn below(&mut self, n: usize) -> usize {
    self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = self.0;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    ((z ^ (z >> 31)) % n as u64) as usize
  }

  fn one_in(&mut self, n: usize) -> bool {
    self.below(n) == 0
  }
}

fn paragraph(runs: Vec<TextRun>) -> TextItem {
  TextItem::Paragraph(Paragraph {
    id: NodeId::new(),
    runs,
    ..Default::default()
  })
}

/// Characters of one to four bytes, some of which start or end with the same bytes, and some that only show together.
const PIECES: [&str; 14] = [
  "a",
  "b",
  "ab ",
  "ä",
  "ö",
  "a\u{308}",
  "\u{308}",
  "é",
  "€",
  "😀",
  "😁",
  "👨\u{200d}👩\u{200d}👧",
  "\u{200d}",
  "👍🏽",
];

fn run(r: &mut Rng) -> TextRun {
  let mut run = TextRun::plain(
    (0..1 + r.below(3))
      .map(|_| PIECES[r.below(PIECES.len())])
      .collect::<String>(),
  );
  run.style.bold = r.one_in(3);
  run.style.italic = r.one_in(4);
  run
}

fn text(r: &mut Rng, paragraphs: usize) -> TextContent {
  let items = (0..paragraphs).map(|_| paragraph((0..r.below(4)).map(|_| run(r)).collect()));
  TextContent { items: items.collect() }
}

/// What one commit of a text box can do, in one to three places.
fn edited(r: &mut Rng, text: &TextContent) -> TextContent {
  let mut items = text.items.clone();
  for _ in 0..1 + r.below(3) {
    let at = r.below(items.len() + 1);
    match r.below(8) {
      0 => items.insert(at, paragraph((0..r.below(3)).map(|_| run(r)).collect())),
      1 if at < items.len() => drop(items.remove(at)),
      2 if at < items.len() => {
        let moved = items.remove(at);
        let to = r.below(items.len() + 1);
        items.insert(to, moved);
      }
      3 if at + 1 < items.len() => {
        // joins two paragraphs
        if let (TextItem::Paragraph(p), TextItem::Paragraph(q)) = (items.remove(at + 1), &mut items[at]) {
          q.runs.extend(p.runs);
        }
      }
      _ => {
        let Some(TextItem::Paragraph(p)) = items.get_mut(at) else {
          continue;
        };
        match r.below(6) {
          0 => p.level = r.below(3) as u8,
          1 => p.runs.push(run(r)),
          2 if !p.runs.is_empty() => {
            let i = r.below(p.runs.len());
            p.runs[i].style.bold ^= true;
          }
          _ => {
            let Some(run) = p.runs.first_mut() else { continue };
            let chars: Vec<char> = run.text.chars().collect();
            let from = r.below(chars.len() + 1);
            let to = from + r.below(chars.len() - from + 1).min(2);
            let new = if r.one_in(3) { "" } else { PIECES[r.below(PIECES.len())] };
            run.text = chars[..from].iter().chain(&chars[to..]).collect();
            let byte = chars[..from].iter().map(|c| c.len_utf8()).sum();
            run.text.insert_str(byte, new);
          }
        }
      }
    }
  }
  TextContent { items }
}

fn same_text(a: &TextContent, b: &TextContent) -> bool {
  let (a, b) = (flatten(a).unwrap(), flatten(b).unwrap());
  let attribute = |c: &(char, &Chunk)| (c.0, c.1.value.clone());
  chars(&a).iter().map(attribute).eq(chars(&b).iter().map(attribute))
}

/// The same updates give the same document, whether they came one by one or as a saved document in between.
#[test]
fn a_saved_document_goes_on_like_the_live_one() {
  let id = BLOCK;
  for seed in 0..80 {
    let r = &mut Rng(1000 + seed);
    let mut now = text(r, 6);
    let mut as_saved = now.clone();
    let (mut live, mut saved) = (TextDocs::default(), TextDocs::default());
    for step in 0..40 {
      let new = edited(r, &now);
      let Some(update) = live.update(id, &now, &new, 5 + step / 7) else {
        continue;
      };
      if r.one_in(3) {
        saved = TextDocs::from_saved(saved.to_saved());
      }
      now = live.apply(id, &now, &update).unwrap();
      as_saved = saved.apply(id, &as_saved, &update).unwrap();
      assert!(same_text(&now, &new), "seed {seed}, step {step}");
      assert_eq!(now, as_saved, "seed {seed}, step {step}");
      let state = |docs: &TextDocs| docs.docs[&id].saved().state;
      assert!(
        state(&live) == state(&saved),
        "seed {seed}, step {step}: encoded documents"
      );
    }
  }
}
