//! Per-character merging of text blocks (M6, `oxnote_store::text`).

mod common;

use common::*;
use oxnote_core::{
  Alignment, Block, BlockContent, BlockId, Color, ListKind, ListMarker, Paragraph, Point, Tag, TextContent, TextItem,
  TextRun, TextStyle,
};
use oxnote_store::text::{device_client, mergeable};
use oxnote_store::{MemoryStorage, Op, Store};

fn para(text: &str) -> TextItem {
  TextItem::Paragraph(Paragraph {
    runs: vec![TextRun::plain(text)],
    ..Default::default()
  })
}

fn content(paras: &[&str]) -> TextContent {
  TextContent {
    items: paras.iter().map(|p| para(p)).collect(),
  }
}

fn plain(store: &Store<MemoryStorage>, block: BlockId) -> Vec<String> {
  let BlockContent::Text(t) = store.block(block).unwrap().unwrap().block.content else {
    panic!("not text")
  };
  t.items
    .iter()
    .map(|i| match i {
      TextItem::Paragraph(p) => p.plain_text(),
      _ => "?".into(),
    })
    .collect()
}

/// Two replicas sharing one text block with `initial`.
fn pair_with_text(initial: &[&str]) -> (Store<MemoryStorage>, Store<MemoryStorage>, BlockId) {
  let mut a = replica(device(1));
  let mut b = replica(device(2));
  let s = oxnote_core::SectionId::new();
  let p = oxnote_core::PageId::new();
  let block = Block::new(Point::ZERO, BlockContent::Text(content(initial)));
  let id = block.id;
  a.apply(
    vec![
      create_section(s, "a0", "Math"),
      create_page(p, s, "a0", "Week 1"),
      Op::CreateBlock {
        page: p,
        pos: "a0".into(),
        block,
      },
    ],
    1,
  )
  .unwrap();
  sync(&a, &mut b);
  (a, b, id)
}

/// Edits the block like the editor does: paragraphs keep their ids, text changes in place. `new[i]` replaces the text
/// of the paragraph `keep[i]` (an index into the current paragraphs), or makes a new paragraph for `None`.
fn edit(store: &mut Store<MemoryStorage>, block: BlockId, new: &[(Option<usize>, &str)], now: i64) {
  let BlockContent::Text(cur) = store.block(block).unwrap().unwrap().block.content else {
    panic!()
  };
  let items = new
    .iter()
    .map(|(keep, text)| match keep {
      Some(i) => {
        let TextItem::Paragraph(mut p) = cur.items[*i].clone() else {
          panic!()
        };
        p.runs = vec![TextRun::plain(*text)];
        TextItem::Paragraph(p)
      }
      None => para(text),
    })
    .collect();
  let client = device_client(store.device());
  let op = store
    .text_update(block, &TextContent { items }, client)
    .unwrap()
    .expect("a text update");
  store.apply(vec![op], now).unwrap();
}

/// Each paragraph keeps its place and id.
fn type_into(store: &mut Store<MemoryStorage>, block: BlockId, new: &[&str], now: i64) {
  let new: Vec<_> = new.iter().enumerate().map(|(i, t)| (Some(i), *t)).collect();
  edit(store, block, &new, now);
}

fn exchange(a: &mut Store<MemoryStorage>, b: &mut Store<MemoryStorage>) {
  sync(a, b);
  sync(b, a);
  assert_eq!(a.notebook(), b.notebook(), "replicas diverged");
}

#[test]
fn concurrent_typing_in_one_box_keeps_both() {
  let (mut a, mut b, id) = pair_with_text(&["hello world", "second"]);
  type_into(&mut a, id, &["hello brave world", "second"], 2);
  type_into(&mut b, id, &["hello world!", "second line"], 2);
  exchange(&mut a, &mut b);
  assert_eq!(plain(&a, id), ["hello brave world!", "second line"]);
  // more rounds on top of merged text, and a new paragraph from one side
  edit(
    &mut a,
    id,
    &[
      (Some(0), "hello brave world!"),
      (None, "first insert"),
      (Some(1), "second line"),
    ],
    3,
  );
  type_into(&mut b, id, &["Hello brave world!", "second line"], 3);
  exchange(&mut a, &mut b);
  assert_eq!(plain(&b, id), ["Hello brave world!", "first insert", "second line"]);
  // a replica that reopens from the logs gets the same text
  assert_eq!(restart(&a).notebook(), a.notebook());
}

#[test]
fn both_devices_start_from_the_same_base() {
  // neither device has a text document yet: each builds the base on its own, the base is identical, nothing doubles
  let (mut a, mut b, id) = pair_with_text(&["abc"]);
  type_into(&mut a, id, &["abcX"], 2);
  type_into(&mut b, id, &["Yabc"], 2);
  exchange(&mut a, &mut b);
  assert_eq!(plain(&a, id), ["YabcX"]);
}

#[test]
fn replacing_the_whole_content_starts_over() {
  let (mut a, mut b, id) = pair_with_text(&["one"]);
  type_into(&mut a, id, &["one two"], 2);
  exchange(&mut a, &mut b);
  // b replaces the content as a whole (e.g. pasted a table), a types concurrently into the old text
  let table = TextContent {
    items: vec![TextItem::Table(oxnote_core::Table::default())],
  };
  b.apply(
    vec![Op::UpdateBlock {
      id,
      position: None,
      size: None,
      anchor: None,
      pos: None,
      content: Some(BlockContent::Text(table.clone())),
    }],
    5,
  )
  .unwrap();
  type_into(&mut a, id, &["one two three"], 3);
  exchange(&mut a, &mut b);
  let BlockContent::Text(t) = a.block(id).unwrap().unwrap().block.content else {
    panic!()
  };
  assert_eq!(
    t, table,
    "the later whole replacement wins; the older text update does not apply to it"
  );
  assert!(
    a.text_update(id, &content(&["x"]), 1).unwrap().is_none(),
    "a table cannot merge per character"
  );
}

#[test]
fn styles_lists_tags_and_ids_survive_the_round_trip() {
  let rich = TextContent {
    items: vec![
      TextItem::Paragraph(Paragraph {
        level: 1,
        list: Some(ListMarker {
          kind: ListKind::Ordered,
          format: Some("1.".into()),
          start: Some(3),
        }),
        alignment: Alignment::Center,
        tags: vec![Tag {
          label: "todo".into(),
          checked: Some(true),
        }],
        runs: vec![
          TextRun::plain("plain "),
          TextRun {
            text: "bold red".into(),
            style: TextStyle {
              bold: true,
              color: Some(Color::rgb(200, 0, 0)),
              ..Default::default()
            },
            link: None,
          },
          TextRun {
            text: " link".into(),
            style: TextStyle::default(),
            link: Some("https://example.com".into()),
          },
        ],
        ..Default::default()
      }),
      TextItem::Paragraph(Paragraph::default()),
      para("ünïcödé ✓ 𝑎"),
    ],
  };
  assert!(mergeable(&rich));
  let (mut a, mut b, id) = pair_with_text(&["x"]);
  // the first update replaces "x" with the rich content (attributes included) through Yrs
  let op = a.text_update(id, &rich, device_client(a.device())).unwrap().unwrap();
  a.apply(vec![op], 2).unwrap();
  exchange(&mut a, &mut b);
  let BlockContent::Text(t) = b.block(id).unwrap().unwrap().block.content else {
    panic!()
  };
  assert_eq!(t, rich);
  // a style-only change is an update too
  let mut bolder = rich.clone();
  let TextItem::Paragraph(p) = &mut bolder.items[2] else {
    panic!()
  };
  p.runs[0].style.italic = true;
  let op = b.text_update(id, &bolder, device_client(b.device())).unwrap().unwrap();
  b.apply(vec![op], 3).unwrap();
  exchange(&mut a, &mut b);
  let BlockContent::Text(t) = a.block(id).unwrap().unwrap().block.content else {
    panic!()
  };
  assert_eq!(t, bolder);
  assert!(a.text_update(id, &bolder, 1).unwrap().is_none(), "no change, no update");
}
