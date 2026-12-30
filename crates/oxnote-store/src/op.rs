//! The operation vocabulary written to the logs, see `docs/superpowers/specs/2026-12-04-m2-store-design.md`.
#![cfg_attr(
  not(test),
  deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)
)]

use oxnote_core::{
  Anchor, Asset, Block, BlockContent, BlockId, Color, PageBackground, PageId, PdfDocument, Point, SectionGroupId,
  SectionId, Size, Stroke, StrokeId,
};
use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};
use uuid::Uuid;

use crate::text::{TextId, TextRef};

/// A field that can be kept (`None`, absent in JSON), cleared (`Some(None)`, `null`) or set.
pub type Patch<T> = Option<Option<T>>;

fn patch<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Patch<T>, D::Error> {
  Option::<T>::deserialize(d).map(Some)
}

/// The strokes that an [`Op::MoveStrokes`] puts into one ink block. New ones there go behind `after` as for
/// [`Op::AddStrokes`]; one that comes back to a block goes to its place there.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MovedStrokes {
  pub block: BlockId,
  #[serde(with = "crate::compact::strokes")]
  pub strokes: Vec<Stroke>,
  #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "patch")]
  pub after: Patch<StrokeId>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Op {
  SetNotebook {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "patch")]
    color: Patch<Color>,
  },
  CreateGroup {
    id: SectionGroupId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parent: Option<SectionGroupId>,
    pos: String,
    name: String,
  },
  CreateSection {
    id: SectionId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parent: Option<SectionGroupId>,
    pos: String,
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    color: Option<Color>,
  },
  /// Applies to a group or a section; `parent: null` moves to the top level.
  UpdateEntry {
    id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "patch")]
    color: Patch<Color>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "patch")]
    parent: Patch<SectionGroupId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pos: Option<String>,
  },
  DeleteEntry {
    id: Uuid,
  },
  CreatePage {
    id: PageId,
    section: SectionId,
    pos: String,
    title: String,
    #[serde(default)]
    level: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    created_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    modified_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    background: Option<PageBackground>,
  },
  UpdatePage {
    id: PageId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    level: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    section: Option<SectionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pos: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    modified_ms: Option<i64>,
  },
  DeletePage {
    id: PageId,
  },
  /// Replaces the whole background; `null` removes it.
  SetPageBackground {
    page: PageId,
    background: Option<PageBackground>,
  },
  CreateBlock {
    page: PageId,
    pos: String,
    #[serde(with = "crate::compact::BlockDef")]
    block: Block,
  },
  UpdateBlock {
    id: BlockId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    position: Option<Point>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "patch")]
    size: Patch<Size>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "patch")]
    anchor: Patch<Anchor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pos: Option<String>,
    #[serde(
      default,
      skip_serializing_if = "Option::is_none",
      with = "crate::compact::content_opt"
    )]
    content: Option<BlockContent>,
  },
  /// The block is out of sight from here on, not lost: every operation still applies to it.
  DeleteBlock {
    id: BlockId,
  },
  /// Shows a deleted block again, with all that happened to it meanwhile. Of deletes and restores the one with the
  /// highest [`Envelope::turn`] counts, in whatever order they come.
  RestoreBlock {
    id: BlockId,
  },
  /// Strokes whose id is already on the block replace it in place, erased ones come back where they were. New ones go
  /// right behind `after`, erased or not (absent, or an id the block never had: at the end; `null`: at the start).
  AddStrokes {
    block: BlockId,
    #[serde(with = "crate::compact::strokes")]
    strokes: Vec<Stroke>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "patch")]
    after: Patch<StrokeId>,
    /// Bring back strokes that were removed (undo, redo). Without it a removed id stays removed, so a stroke moved on
    /// one device while another device erased it stays erased.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    revive: bool,
  },
  RemoveStrokes {
    block: BlockId,
    ids: Vec<StrokeId>,
  },
  /// Strokes go from the ink blocks `from` to others on the same page, as they are here. A stroke is in one ink block at
  /// a time: whichever operation puts it into one last takes it out of the others, also of one that `from` does not name
  /// because another device moved it on meanwhile. Erased ones stay erased.
  MoveStrokes {
    from: Vec<BlockId>,
    /// Each stroke once.
    to: Vec<MovedStrokes>,
  },
  /// A Yrs update of a text block's text (M6): concurrent typing merges per character. See [`crate::text`].
  TextUpdate {
    /// The text it was made for; it applies to no other.
    text: TextRef,
    #[serde(
      serialize_with = "crate::points::bytes64::serialize",
      deserialize_with = "text_update"
    )]
    update: Vec<u8>,
  },
  AddAsset {
    asset: Asset,
  },
  PutDocument {
    document: PdfDocument,
  },
}

/// A damaged one is refused here, and with it the line it is in: applied, it would leave its text as it is without a word.
fn text_update<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
  let update = crate::points::bytes64::deserialize(d)?;
  match crate::text::is_update(&update) {
    true => Ok(update),
    false => Err(serde::de::Error::custom("damaged text update")),
  }
}

impl Op {
  /// Snaps the ink this operation carries onto the stored grid ([`oxnote_core::InkPoint::canonical`]), so that the
  /// applied operation equals the one read back from the log.
  pub fn canonicalize_ink(&mut self) {
    match self {
      Op::CreateBlock { block, .. } => block.content.canonicalize_ink(),
      Op::UpdateBlock { content: Some(c), .. } => c.canonicalize_ink(),
      Op::AddStrokes { strokes, .. } => strokes.iter_mut().for_each(Stroke::canonicalize),
      Op::MoveStrokes { to, .. } => {
        let strokes = to.iter_mut().flat_map(|t| &mut t.strokes);
        strokes.for_each(Stroke::canonicalize)
      }
      _ => {}
    }
  }

  /// The block that it deletes or restores.
  pub(crate) fn turns(&self) -> Option<BlockId> {
    match self {
      Op::DeleteBlock { id } | Op::RestoreBlock { id } => Some(*id),
      _ => None,
    }
  }

  /// Whether it concerns the blocks of a page and nothing above them.
  pub(crate) fn changes_a_block(&self) -> bool {
    match self {
      Op::CreateBlock { .. }
      | Op::UpdateBlock { .. }
      | Op::DeleteBlock { .. }
      | Op::RestoreBlock { .. }
      | Op::AddStrokes { .. }
      | Op::MoveStrokes { .. }
      | Op::RemoveStrokes { .. }
      | Op::TextUpdate { .. } => true,
      Op::SetNotebook { .. }
      | Op::CreateGroup { .. }
      | Op::CreateSection { .. }
      | Op::UpdateEntry { .. }
      | Op::DeleteEntry { .. }
      | Op::CreatePage { .. }
      | Op::UpdatePage { .. }
      | Op::SetPageBackground { .. }
      | Op::DeletePage { .. }
      | Op::AddAsset { .. }
      | Op::PutDocument { .. } => false,
    }
  }

  /// Whether it writes a text as a whole that can merge per character.
  pub(crate) fn writes_text(&self) -> bool {
    let content = match self {
      Op::CreateBlock { block, .. } => &block.content,
      Op::UpdateBlock { content: Some(c), .. } => c,
      _ => return false,
    };
    matches!(content, BlockContent::Text(t) if crate::text::mergeable(t))
  }

  /// See [`crate::text::with_unique_ids`].
  pub(crate) fn make_ids_unique(&mut self) {
    let content = match self {
      Op::CreateBlock { block, .. } => &mut block.content,
      Op::UpdateBlock { content: Some(c), .. } => c,
      _ => return,
    };
    if let Some(unique) = crate::text::with_unique_ids(content) {
      *content = unique;
    }
  }

  /// Whether any float outside canonicalized ink points is NaN or infinite (JSON writes those as `null`, so the
  /// serialized op would not read back equal).
  pub(crate) fn has_non_finite(&self) -> bool {
    let pt = |p: Point| !p.x.is_finite() || !p.y.is_finite();
    let sz = |s: Size| !s.width.is_finite() || !s.height.is_finite();
    let bg = |b: &PageBackground| {
      b.lines.as_ref().is_some_and(|l| {
        l.horizontal.is_some_and(|r| !r.spacing.is_finite()) || l.vertical.is_some_and(|r| !r.spacing.is_finite())
      })
    };
    let ink = |strokes: &[Stroke]| strokes.iter().any(|s| !s.width.is_finite());
    fn content_bad(c: &BlockContent) -> bool {
      match c {
        BlockContent::Text(t) => {
          let mut bad = false;
          t.walk(&mut |item| match item {
            oxnote_core::TextItem::Paragraph(p) => {
              if p.runs.iter().any(|r| r.style.size.is_some_and(|v| !v.is_finite())) {
                bad = true;
              }
            }
            oxnote_core::TextItem::Table(tbl) => {
              if tbl.column_widths.iter().any(|w| !w.is_finite()) {
                bad = true;
              }
            }
            oxnote_core::TextItem::Image(i) => {
              if i.size.is_some_and(|s| !s.width.is_finite() || !s.height.is_finite()) {
                bad = true;
              }
            }
            oxnote_core::TextItem::Ink(i) => {
              if i.strokes.iter().any(|s| !s.width.is_finite()) {
                bad = true;
              }
            }
            oxnote_core::TextItem::File(_) => {}
          });
          bad
        }
        BlockContent::Image(i) => i.size.is_some_and(|s| !s.width.is_finite() || !s.height.is_finite()),
        BlockContent::Ink(i) => i.strokes.iter().any(|s| !s.width.is_finite()),
        BlockContent::PdfPage(p) => p.size.is_some_and(|s| !s.width.is_finite() || !s.height.is_finite()),
        BlockContent::File(_) => false,
      }
    }
    match self {
      Op::CreatePage { background, .. } | Op::SetPageBackground { background, .. } => {
        background.as_ref().is_some_and(bg)
      }
      Op::CreateBlock { block, .. } => pt(block.position) || block.size.is_some_and(sz) || content_bad(&block.content),
      Op::UpdateBlock {
        position,
        size,
        content,
        ..
      } => position.is_some_and(pt) || size.flatten().is_some_and(sz) || content.as_ref().is_some_and(content_bad),
      Op::AddStrokes { strokes, .. } => ink(strokes),
      Op::MoveStrokes { to, .. } => to.iter().any(|t| ink(&t.strokes)),
      Op::PutDocument { document } => {
        document.pages.iter().any(|p| p.size.is_some_and(sz))
          || document.removed.iter().any(|r| r.page.size.is_some_and(sz))
      }
      Op::SetNotebook { .. }
      | Op::CreateGroup { .. }
      | Op::CreateSection { .. }
      | Op::UpdateEntry { .. }
      | Op::DeleteEntry { .. }
      | Op::UpdatePage { .. }
      | Op::DeletePage { .. }
      | Op::DeleteBlock { .. }
      | Op::RemoveStrokes { .. }
      | Op::RestoreBlock { .. }
      | Op::TextUpdate { .. }
      | Op::AddAsset { .. } => false,
    }
  }
}

/// Inclusive ranges of sequence numbers for each device.
pub type Missing = BTreeMap<Uuid, Vec<(u64, u64)>>;

/// Ranges of one device that an operation names in [`Envelope::missing`]. A gap is a file that is late, so there are few.
pub const MAX_MISSING: usize = 16;

/// What a device had read of the others: [`Envelope::seen`] and [`Envelope::missing`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Frontier {
  pub(crate) seen: BTreeMap<Uuid, u64>,
  #[serde(default, skip_serializing_if = "Missing::is_empty")]
  pub(crate) missing: Missing,
}

impl Frontier {
  pub(crate) fn new(seen: Option<BTreeMap<Uuid, u64>>, missing: Missing) -> Option<Self> {
    seen.map(|seen| Self { seen, missing })
  }

  pub(crate) fn has(&self, key: OrderKey) -> bool {
    let missing = || self.missing.get(&key.device).into_iter().flatten();
    self.seen.get(&key.device).is_some_and(|s| *s >= key.seq) && !missing().any(|(a, b)| (*a..=*b).contains(&key.seq))
  }
}

/// One line of a log segment.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Envelope {
  pub seq: u64,
  pub clock: u64,
  /// Wall clock in ms; informational, never used for ordering.
  pub time: i64,
  /// The highest seq the writer had applied from each other device; written on the first op of a batch when it
  /// changed since the last one this device wrote.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub seen: Option<BTreeMap<Uuid, u64>>,
  /// With `seen`: what the writer had not read of the operations below that seq, as inclusive ranges. At most
  /// [`MAX_MISSING`] for each device, the oldest in one range that also names what was read between them.
  #[serde(default, skip_serializing_if = "Missing::is_empty")]
  pub missing: Missing,
  /// The id of the text that `op` writes as a whole, see [`Op::writes_text`].
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub text: Option<TextId>,
  /// How often the block that `op` deletes or restores was that, with this one: odd is deleted. One more than what the
  /// writer had read, so what does not know of each other has the same number and is one step.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub turn: Option<u32>,
  pub op: Op,
  /// The other operations of the same step, applied in order right after `op` and with its place among all operations.
  /// Being one line, a crash or a sync client that is not done leaves all of a step or none of it.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub more: Vec<More>,
}

/// One of [`Envelope::more`], with what the envelope says of a single operation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct More {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub text: Option<TextId>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub turn: Option<u32>,
  pub op: Op,
}

impl Envelope {
  pub(crate) fn stamp(&self) -> Stamp {
    Stamp {
      text: self.text,
      turn: self.turn,
    }
  }
}

impl More {
  pub(crate) fn stamp(&self) -> Stamp {
    Stamp {
      text: self.text,
      turn: self.turn,
    }
  }
}

/// What the store adds to an operation: [`Envelope::text`] and [`Envelope::turn`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Stamp {
  pub(crate) text: Option<TextId>,
  pub(crate) turn: Option<u32>,
}

/// Total order of all operations: Lamport clock, then device, then the device's sequence number. Two installations
/// sharing a device id can write different operations with one key; those sort by the hash of their content.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct OrderKey {
  pub clock: u64,
  pub device: Uuid,
  pub seq: u64,
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  /// Variants of `Op` and their fields as declared in this file, one variant per line.
  fn op_fields() -> String {
    let body = include_str!("op.rs")
      .split("pub enum Op {\n")
      .nth(1)
      .and_then(|rest| rest.split("\n}\n").next())
      .expect("enum Op in op.rs");
    let mut out = String::new();
    for line in body.lines() {
      if let Some(v) = line.strip_prefix("  ").filter(|l| l.starts_with(char::is_uppercase)) {
        if !out.is_empty() {
          out.push('\n');
        }
        out.push_str(v.trim_end_matches([' ', '{', ',']));
        out.push(':');
      } else if let Some(f) = line.strip_prefix("    ").filter(|l| l.starts_with(char::is_lowercase))
        && let Some((name, _)) = f.split_once(':')
      {
        out.push(' ');
        out.push_str(name);
      }
    }
    out
  }

  /// Fields of the named structs as declared in `src`, one struct per line.
  fn struct_fields(src: &str, names: &[&str]) -> String {
    let mut out = Vec::new();
    for name in names {
      let body = src
        .split(&format!("pub struct {name} {{\n"))
        .nth(1)
        .and_then(|rest| rest.split("\n}\n").next())
        .unwrap_or_else(|| panic!("struct {name}"));
      let fields = body
        .lines()
        .filter_map(|l| l.strip_prefix("  pub ")?.split_once(':').map(|(f, _)| f))
        .collect::<Vec<_>>();
      out.push(format!("{name}: {}", fields.join(" ")));
    }
    out.join("\n")
  }

  /// The op list and stroke fields `SNAPSHOT_FORMAT` was last reviewed against.
  const REVIEWED: (u32, &str, &str) = (
    22,
    "SetNotebook: name color\n\
     CreateGroup: id parent pos name\n\
     CreateSection: id parent pos name color\n\
     UpdateEntry: id name color parent pos\n\
     DeleteEntry: id\n\
     CreatePage: id section pos title level created_ms modified_ms author background\n\
     UpdatePage: id title level section pos modified_ms\n\
     DeletePage: id\n\
     SetPageBackground: page background\n\
     CreateBlock: page pos block\n\
     UpdateBlock: id position size anchor pos content\n\
     DeleteBlock: id\n\
     RestoreBlock: id\n\
     AddStrokes: block strokes after revive\n\
     RemoveStrokes: block ids\n\
     MoveStrokes: from to\n\
     TextUpdate: text update\n\
     AddAsset: asset\n\
     PutDocument: document",
    "MovedStrokes: block strokes after\n\
     Stroke: id tool color width fit_to_curve flat_ends points\n\
     InkPoint: x y pressure width_factor tilt azimuth t_ms",
  );

  #[test]
  fn snapshot_format_reviewed_for_every_op_and_field() {
    let fields = [
      struct_fields(include_str!("op.rs"), &["MovedStrokes"]),
      struct_fields(include_str!("../../oxnote-core/src/ink.rs"), &["Stroke", "InkPoint"]),
    ]
    .join("\n");
    assert_eq!(
      (crate::SNAPSHOT_FORMAT, op_fields().as_str(), fields.as_str(),),
      REVIEWED,
      "Op, Stroke or InkPoint changed: a reader that skips the new op or field builds snapshots without it, so bump \
       SNAPSHOT_FORMAT (store.rs; AGENTS.md gotcha) unless replay is unaffected, then update REVIEWED"
    );
  }

  #[test]
  fn wire_format() {
    let id = Uuid::from_u128(1);
    let op = Op::UpdateEntry {
      id,
      name: Some("Math".into()),
      color: Some(None),
      parent: None,
      pos: None,
    };
    let v = serde_json::to_value(&op).unwrap();
    assert_eq!(
      v,
      json!({"type": "update_entry", "id": "00000000-0000-0000-0000-000000000001", "name": "Math", "color": null})
    );
    assert_eq!(serde_json::from_value::<Op>(v).unwrap(), op);

    let set = Op::UpdateEntry {
      id,
      name: None,
      color: Some(Some(Color::rgb(1, 2, 3))),
      parent: Some(Some(SectionGroupId(id))),
      pos: Some("a0".into()),
    };
    let v = serde_json::to_value(&set).unwrap();
    assert_eq!(v["color"], json!({"r": 1, "g": 2, "b": 3, "a": 255}));
    assert_eq!(serde_json::from_value::<Op>(v).unwrap(), set);

    let clear = Op::SetPageBackground {
      page: PageId(id),
      background: None,
    };
    let v = serde_json::to_value(&clear).unwrap();
    assert_eq!(
      v,
      json!({"type": "set_page_background", "page": "00000000-0000-0000-0000-000000000001", "background": null})
    );
    assert_eq!(serde_json::from_value::<Op>(v).unwrap(), clear);

    let env = Envelope {
      missing: Missing::new(),
      text: None,
      turn: None,
      seq: 12,
      clock: 40,
      time: 1_764_845_000_000,
      seen: None,
      op: Op::DeletePage { id: PageId(id) },
      more: Vec::new(),
    };
    assert_eq!(
      serde_json::to_string(&env).unwrap(),
      r#"{"seq":12,"clock":40,"time":1764845000000,"op":{"type":"delete_page","id":"00000000-0000-0000-0000-000000000001"}}"#
    );
    let env = Envelope {
      text: None,
      seen: Some(BTreeMap::from([(Uuid::from_u128(2), 7)])),
      ..env
    };
    let line = r#"{"seq":12,"clock":40,"time":1764845000000,"seen":{"00000000-0000-0000-0000-000000000002":7},"op":{"type":"delete_page","id":"00000000-0000-0000-0000-000000000001"}}"#;
    assert_eq!(serde_json::to_string(&env).unwrap(), line);
    assert_eq!(serde_json::from_str::<Envelope>(line).unwrap(), env);
    let env = Envelope {
      seen: None,
      turn: Some(2),
      op: Op::RestoreBlock { id: BlockId(id) },
      ..env
    };
    let line = r#"{"seq":12,"clock":40,"time":1764845000000,"turn":2,"op":{"type":"restore_block","id":"00000000-0000-0000-0000-000000000001"}}"#;
    assert_eq!(serde_json::to_string(&env).unwrap(), line);
    assert_eq!(serde_json::from_str::<Envelope>(line).unwrap(), env);
    let more = More {
      text: None,
      turn: Some(3),
      op: Op::DeleteBlock { id: BlockId(id) },
    };
    let env = Envelope {
      more: vec![more],
      ..env
    };
    let line = r#"{"seq":12,"clock":40,"time":1764845000000,"turn":2,"op":{"type":"restore_block","id":"00000000-0000-0000-0000-000000000001"},"more":[{"turn":3,"op":{"type":"delete_block","id":"00000000-0000-0000-0000-000000000001"}}]}"#;
    assert_eq!(serde_json::to_string(&env).unwrap(), line);
    assert_eq!(serde_json::from_str::<Envelope>(line).unwrap(), env);
  }

  #[test]
  fn floats_survive_the_round_trip() {
    let block = Block::new(Point::new(0.1, 1.0 / 3.0), BlockContent::Ink(Default::default()));
    let op = Op::CreateBlock {
      page: PageId::new(),
      pos: "a0".into(),
      block,
    };
    let back: Op = serde_json::from_str(&serde_json::to_string(&op).unwrap()).unwrap();
    assert_eq!(back, op);
  }

  #[test]
  fn order_key_sorts_clock_first() {
    let k = |clock, device, seq| OrderKey {
      clock,
      device: Uuid::from_u128(device),
      seq,
    };
    let mut keys = vec![k(2, 1, 1), k(1, 2, 5), k(1, 1, 9), k(1, 2, 4)];
    keys.sort();
    assert_eq!(keys, vec![k(1, 1, 9), k(1, 2, 4), k(1, 2, 5), k(2, 1, 1)]);
  }

  #[test]
  fn has_non_finite_detects_every_float_op_variant() {
    use oxnote_core::{InkTool, LineSet, PdfPage, PdfPageId, RuleLines, Stroke};
    let mut block = Block::new(Point::new(f32::NAN, 0.0), BlockContent::Ink(Default::default()));
    assert!(
      Op::CreateBlock {
        page: PageId::new(),
        pos: "a0".into(),
        block: block.clone(),
      }
      .has_non_finite()
    );
    block.position = Point::ZERO;
    assert!(
      !Op::CreateBlock {
        page: PageId::new(),
        pos: "a0".into(),
        block,
      }
      .has_non_finite()
    );
    assert!(
      Op::UpdateBlock {
        id: BlockId::new(),
        position: None,
        size: Some(Some(Size::new(1.0, f32::INFINITY))),
        anchor: None,
        pos: None,
        content: None,
      }
      .has_non_finite()
    );
    assert!(
      Op::SetPageBackground {
        page: PageId::new(),
        background: Some(PageBackground {
          color: None,
          lines: Some(RuleLines {
            horizontal: Some(LineSet {
              spacing: f32::NAN,
              color: Color::BLACK,
            }),
            vertical: None,
            margin: None,
          }),
        }),
      }
      .has_non_finite()
    );
    assert!(
      Op::AddStrokes {
        block: BlockId::new(),
        strokes: vec![Stroke {
          id: StrokeId::new(),
          tool: InkTool::Pen,
          color: Color::BLACK,
          width: f32::NEG_INFINITY,
          fit_to_curve: false,
          flat_ends: false,
          points: Default::default(),
        }],
        after: None,
        revive: false,
      }
      .has_non_finite()
    );
    assert!(
      Op::PutDocument {
        document: PdfDocument {
          id: oxnote_core::DocumentId::new(),
          asset: oxnote_core::AssetId::new(),
          title: None,
          pages: vec![PdfPage {
            id: PdfPageId::new(),
            source_index: 0,
            size: Some(Size::new(f32::NAN, 10.0)),
          }],
          removed: Vec::new(),
        },
      }
      .has_non_finite()
    );
  }
}
