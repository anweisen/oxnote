//! The store's on-disk form of blocks and strokes: the core model's JSON except that a stroke's points are one
//! compact string ([`crate::points`]). Mirrors of the core types via serde's remote derive, so a field added to the
//! model is a compile error here instead of a silently dropped value.
#![cfg_attr(
  not(test),
  deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)
)]

use oxnote_core::{
  Anchor, Block, BlockContent, BlockId, Color, FileContent, ImageContent, InkContent, InkTool, NodeId, PdfPageContent,
  Point, Size, Stroke, StrokeId, Table, TableCell, TableRow, TextContent, TextItem,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[derive(Serialize, Deserialize)]
#[serde(remote = "Block")]
pub(crate) struct BlockDef {
  id: BlockId,
  position: Point,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  size: Option<Size>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  anchor: Option<Anchor>,
  #[serde(with = "ContentDef")]
  content: BlockContent,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "BlockContent", tag = "kind", rename_all = "snake_case")]
pub(crate) enum ContentDef {
  Text(#[serde(with = "TextDef")] TextContent),
  Image(ImageContent),
  Ink(#[serde(with = "InkDef")] InkContent),
  File(FileContent),
  PdfPage(PdfPageContent),
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "TextContent")]
struct TextDef {
  #[serde(with = "text_items")]
  items: Vec<TextItem>,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "TextItem", tag = "type", rename_all = "snake_case")]
enum TextItemDef {
  Paragraph(oxnote_core::Paragraph),
  Table(#[serde(with = "TableDef")] Table),
  Image(ImageContent),
  Ink(#[serde(with = "InkDef")] InkContent),
  File(FileContent),
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "Table")]
struct TableDef {
  id: NodeId,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  column_widths: Vec<f32>,
  #[serde(default)]
  borders: bool,
  #[serde(with = "table_rows")]
  rows: Vec<TableRow>,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "TableRow")]
struct TableRowDef {
  id: NodeId,
  #[serde(with = "table_cells")]
  cells: Vec<TableCell>,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "TableCell")]
struct TableCellDef {
  id: NodeId,
  #[serde(with = "text_items")]
  items: Vec<TextItem>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  background: Option<Color>,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "InkContent")]
struct InkDef {
  #[serde(with = "strokes")]
  strokes: Vec<Stroke>,
}

// The four legacy channels fill the flag byte. Older readers reject trailing bytes,
// so keep the optional packed width channel beside the unchanged base string.
struct StrokeDef;

#[derive(Serialize, Deserialize)]
struct WireStroke {
  id: StrokeId,
  tool: InkTool,
  color: Color,
  width: f32,
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  fit_to_curve: bool,
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  flat_ends: bool,
  points: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  width_factor: Option<String>,
}

impl StrokeDef {
  fn serialize<S: Serializer>(stroke: &Stroke, s: S) -> Result<S::Ok, S::Error> {
    let Stroke {
      id,
      tool,
      color,
      width,
      fit_to_curve,
      flat_ends,
      points,
    } = stroke;
    let mut factors = Vec::new();
    oxnote_core::ink::packed::append_factors(points, &mut factors);
    WireStroke {
      id: *id,
      tool: *tool,
      color: *color,
      width: *width,
      fit_to_curve: *fit_to_curve,
      flat_ends: *flat_ends,
      points: crate::points::base64(&oxnote_core::ink::packed::encode_base(points)),
      width_factor: (!factors.is_empty()).then(|| crate::points::base64(&factors)),
    }
    .serialize(s)
  }

  fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Stroke, D::Error> {
    use serde::de::Error;
    let WireStroke {
      id,
      tool,
      color,
      width,
      fit_to_curve,
      flat_ends,
      points,
      width_factor,
    } = WireStroke::deserialize(d)?;
    let mut points =
      crate::points::decode_points(&points).map_err(|e| D::Error::custom(format!("stroke points: {e}")))?;
    if let Some(data) = width_factor {
      let bytes = crate::points::unbase64(&data).ok_or_else(|| D::Error::custom("invalid width_factor"))?;
      oxnote_core::ink::packed::decode_factors(&mut points, &bytes).map_err(D::Error::custom)?;
    }
    Ok(Stroke {
      id,
      tool,
      color,
      width,
      fit_to_curve,
      flat_ends,
      points,
    })
  }
}

/// Serialize vectors through their compact definitions.
macro_rules! vec_of {
  ($name:ident, $ty:ty, $def:ident) => {
    pub(crate) mod $name {
      use super::*;

      struct Ser<'a>(&'a $ty);

      impl Serialize for Ser<'_> {
        fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
          $def::serialize(self.0, s)
        }
      }

      struct De($ty);

      impl<'de> Deserialize<'de> for De {
        fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
          $def::deserialize(d).map(De)
        }
      }

      pub fn serialize<S: Serializer>(items: &[$ty], s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(items.iter().map(Ser))
      }

      pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<$ty>, D::Error> {
        Ok(Vec::<De>::deserialize(d)?.into_iter().map(|x| x.0).collect())
      }
    }
  };
}

vec_of!(text_items, TextItem, TextItemDef);
vec_of!(table_rows, TableRow, TableRowDef);
vec_of!(table_cells, TableCell, TableCellDef);
vec_of!(strokes, Stroke, StrokeDef);

/// `Option<BlockContent>` in the compact form.
pub(crate) mod content_opt {
  use super::*;

  #[derive(Serialize, Deserialize)]
  struct Wrap(#[serde(with = "ContentDef")] BlockContent);

  pub fn serialize<S: Serializer>(v: &Option<BlockContent>, s: S) -> Result<S::Ok, S::Error> {
    match v {
      Some(c) => s.serialize_some(&Ref(c)),
      None => s.serialize_none(),
    }
  }

  struct Ref<'a>(&'a BlockContent);

  impl Serialize for Ref<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
      ContentDef::serialize(self.0, s)
    }
  }

  pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<BlockContent>, D::Error> {
    Ok(Option::<Wrap>::deserialize(d)?.map(|w| w.0))
  }
}

#[cfg(test)]
mod tests {
  use oxnote_core::{BlockContent, InkPoint, Paragraph, TextRun};
  use serde_json::json;

  use super::*;

  #[derive(Serialize, Deserialize, PartialEq, Debug)]
  struct W(#[serde(with = "BlockDef")] Block);

  fn ink(points: Vec<InkPoint>) -> InkContent {
    InkContent {
      strokes: vec![Stroke {
        id: StrokeId(uuid::Uuid::from_u128(5)),
        tool: InkTool::Highlighter,
        color: Color::rgb(1, 2, 3),
        width: 2.5,
        fit_to_curve: false,
        flat_ends: false,
        points: points.into(),
      }],
    }
  }

  #[test]
  fn factors_leave_the_legacy_points_string_intact() {
    let base = InkPoint::with_pressure(1., 2., 0.75);
    let custom = InkPoint {
      width_factor: Some(3.),
      ..base
    };
    let block = W(Block::new(Point::ZERO, BlockContent::Ink(ink(vec![custom, base]))));
    let mut json = serde_json::to_value(&block).unwrap();
    let stroke = &json["content"]["strokes"][0];
    assert_eq!(stroke["points"], crate::points::encode(&[base, base]));
    assert!(stroke["width_factor"].is_string());
    assert_eq!(serde_json::from_value::<W>(json.clone()).unwrap(), block);
    json["content"]["strokes"][0]["width_factor"] = json!("AQ");
    assert!(serde_json::from_value::<W>(json).is_err());
  }

  #[test]
  fn ink_points_become_one_string() {
    let block = Block::new(
      Point::new(1.0, 2.0),
      BlockContent::Ink(ink(vec![InkPoint::new(0.0, 0.0), InkPoint::new(1.0, 0.5)])),
    );
    let v = serde_json::to_value(W(block.clone())).unwrap();
    assert_eq!(v["content"]["kind"], "ink");
    assert!(v["content"]["strokes"][0]["points"].is_string(), "{v}");
    assert_eq!(v["content"]["strokes"][0]["tool"], "highlighter");
    assert_eq!(serde_json::from_value::<W>(v).unwrap(), W(block.clone()));
    // everything but the points is the model's own JSON
    let mut model = serde_json::to_value(&block).unwrap();
    model["content"]["strokes"][0]["points"] = json!(null);
    let mut compact = serde_json::to_value(W(block)).unwrap();
    compact["content"]["strokes"][0]["points"] = json!(null);
    assert_eq!(model, compact);
  }

  #[test]
  fn inline_ink_in_tables() {
    let inline = TextItem::Ink(ink(vec![InkPoint::with_pressure(3.0, 4.0, 0.5)]));
    let table = Table {
      rows: vec![TableRow {
        cells: vec![TableCell {
          items: vec![inline.clone()],
          background: Some(Color::rgb(9, 9, 9)),
          ..Default::default()
        }],
        ..Default::default()
      }],
      column_widths: vec![10.0],
      ..Default::default()
    };
    let text = TextContent {
      items: vec![
        TextItem::Paragraph(Paragraph {
          runs: vec![TextRun::plain("hi")],
          ..Default::default()
        }),
        inline,
        TextItem::Table(table),
      ],
    };
    let block = Block::new(Point::new(0.0, 0.0), BlockContent::Text(text));
    let s = serde_json::to_string(&W(block.clone())).unwrap();
    assert!(
      !s.contains("pressure") && s.matches("\"points\":\"").count() == 2,
      "{s}"
    );
    assert_eq!(serde_json::from_str::<W>(&s).unwrap(), W(block));
  }

  #[test]
  fn fit_to_curve_round_trips() {
    let mut block = Block::new(
      Point::new(0.0, 0.0),
      BlockContent::Ink(ink(vec![InkPoint::new(1.0, 1.0)])),
    );
    let v = serde_json::to_value(W(block.clone())).unwrap();
    assert!(v["content"]["strokes"][0].get("fit_to_curve").is_none(), "{v}");
    let BlockContent::Ink(ink) = &mut block.content else {
      unreachable!()
    };
    ink.strokes[0].fit_to_curve = true;
    let v = serde_json::to_value(W(block.clone())).unwrap();
    assert_eq!(v["content"]["strokes"][0]["fit_to_curve"], true);
    assert_eq!(serde_json::from_value::<W>(v).unwrap(), W(block));
  }

  #[test]
  fn flat_ends_round_trips_and_costs_nothing_when_false() {
    let mut block = Block::new(
      Point::new(0.0, 0.0),
      BlockContent::Ink(ink(vec![InkPoint::new(1.0, 1.0), InkPoint::new(10.0, 1.0)])),
    );
    let v = serde_json::to_value(W(block.clone())).unwrap();
    assert!(v["content"]["strokes"][0].get("flat_ends").is_none(), "{v}");
    let BlockContent::Ink(ink) = &mut block.content else {
      unreachable!()
    };
    ink.strokes[0].flat_ends = true;
    let v = serde_json::to_value(W(block.clone())).unwrap();
    assert_eq!(v["content"]["strokes"][0]["flat_ends"], true);
    assert_eq!(serde_json::from_value::<W>(v).unwrap(), W(block));
  }

  #[test]
  fn old_stroke_json_loads_without_flag() {
    let block = Block::new(
      Point::new(0.0, 0.0),
      BlockContent::Ink(ink(vec![InkPoint::new(1.0, 1.0)])),
    );
    let mut v = serde_json::to_value(W(block)).unwrap();
    v["content"]["strokes"][0]
      .as_object_mut()
      .unwrap()
      .remove("fit_to_curve");
    let BlockContent::Ink(ink) = serde_json::from_value::<W>(v).unwrap().0.content else {
      panic!("ink block");
    };
    assert!(!ink.strokes[0].fit_to_curve);
  }

  #[test]
  fn corrupt_points_are_a_parse_error() {
    let block = Block::new(
      Point::new(0.0, 0.0),
      BlockContent::Ink(ink(vec![InkPoint::new(1.0, 1.0)])),
    );
    let mut v = serde_json::to_value(W(block)).unwrap();
    v["content"]["strokes"][0]["points"] = json!("@@");
    let e = serde_json::from_value::<W>(v).unwrap_err();
    assert!(e.to_string().contains("stroke points"), "{e}");
  }
}
