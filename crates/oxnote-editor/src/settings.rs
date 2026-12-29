//! Preferences of this installation, the same JSON document on every host: `settings.json` beside the device id on the
//! desktop, one `localStorage` entry on the web. Not part of a notebook.
//! Design: `docs/superpowers/specs/2026-12-21-m16-canvas-follow-ups-design.md` ("Pen settings").

use oxnote_core::{Color, InkTool};
use oxnote_ink::{InkStyle, Response, mm_to_pt};
use oxnote_store::Storage;
use serde::{Serialize, Serializer};
use serde_json::Value;

use crate::Editor;
use crate::route::TouchMode;

/// A colour a writing tool offers; stored by name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InkColor {
  pub name: &'static str,
  pub color: Color,
}

impl Serialize for InkColor {
  fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(self.name)
  }
}

const fn ink(name: &'static str, r: u8, g: u8, b: u8) -> InkColor {
  InkColor {
    name,
    color: Color::rgb(r, g, b),
  }
}

const PEN_COLORS: [InkColor; 8] = [
  ink("black", 0, 0, 0),
  ink("dark_grey", 64, 64, 64),
  ink("blue", 0, 79, 139),
  ink("light_blue", 0, 160, 215),
  ink("green", 0, 140, 58),
  ink("red", 231, 18, 36),
  ink("orange", 246, 99, 13),
  ink("purple", 91, 45, 144),
];
const HIGHLIGHTER_COLORS: [InkColor; 5] = [
  ink("yellow", 255, 235, 0),
  ink("green", 90, 230, 90),
  ink("blue", 90, 200, 255),
  ink("pink", 255, 110, 200),
  ink("orange", 255, 165, 0),
];

/// What a writing tool lets the user choose from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Presets {
  pub colors: &'static [InkColor],
  /// OneNote's widths in millimetres.
  pub widths_mm: &'static [f32],
  /// Empty for the highlighter, which ignores pressure.
  pub responses: &'static [Response],
}

impl Presets {
  pub fn of(tool: InkTool) -> Self {
    match tool {
      InkTool::Pen | InkTool::Pencil => Self {
        colors: &PEN_COLORS,
        widths_mm: &[0.25, 0.35, 0.5, 0.7, 1.0],
        responses: &Response::ALL,
      },
      InkTool::Highlighter => Self {
        colors: &HIGHLIGHTER_COLORS,
        widths_mm: &[3.0, 4.0, 6.0, 8.0],
        responses: &[],
      },
    }
  }

  pub fn color(&self, name: &str) -> Option<InkColor> {
    self.colors.iter().copied().find(|c| c.name == name)
  }

  pub fn width(&self, mm: f64) -> Option<f32> {
    self
      .widths_mm
      .iter()
      .copied()
      .find(|w| (f64::from(*w) - mm).abs() < 1e-3)
  }

  pub fn response(&self, name: &str) -> Option<Response> {
    self.responses.iter().copied().find(|r| response_name(*r) == name)
  }

  /// The size of a width's dot relative to the tool's widest one.
  pub fn dot(&self, width_mm: f32) -> f32 {
    width_mm / self.widths_mm.iter().copied().fold(width_mm, f32::max)
  }
}

pub fn response_name(response: Response) -> &'static str {
  match response {
    Response::Off => "off",
    Response::Normal => "normal",
    Response::Strong => "strong",
  }
}

/// One choice in the Settings panel's "Pen pressure" row, shared by desktop and web.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PressureOption {
  pub response: Response,
  pub name: &'static str,
  pub label: &'static str,
  pub description: &'static str,
}

pub const PRESSURE_OPTIONS: [PressureOption; 3] = [
  PressureOption {
    response: Response::Off,
    name: "off",
    label: "Off",
    description: "Constant width, ignores pressure.",
  },
  PressureOption {
    response: Response::Normal,
    name: "normal",
    label: "Normal",
    description: "Balanced response, like OneNote.",
  },
  PressureOption {
    response: Response::Strong,
    name: "strong",
    label: "Strong",
    description: "More variation for light-pressure pens.",
  },
];

pub fn parse_response(name: &str) -> Option<Response> {
  PRESSURE_OPTIONS.iter().find(|o| o.name == name).map(|o| o.response)
}

/// The chosen presets of one writing tool.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct ToolSettings {
  pub color: InkColor,
  pub width_mm: f32,
  /// `None` for the highlighter.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub response: Option<Response>,
}

impl ToolSettings {
  fn default_of(tool: InkTool) -> Self {
    let (color, width_mm, response) = match tool {
      InkTool::Pen => (PEN_COLORS[0], 0.5, Some(Response::Normal)),
      InkTool::Pencil => (PEN_COLORS[1], 0.5, Some(Response::Normal)),
      InkTool::Highlighter => (HIGHLIGHTER_COLORS[0], 4.0, None),
    };
    Self {
      color,
      width_mm,
      response,
    }
  }

  fn read(tool: InkTool, v: &Value) -> Self {
    let (presets, default) = (Presets::of(tool), Self::default_of(tool));
    let str_of = |key: &str| v[key].as_str();
    Self {
      color: str_of("color").and_then(|n| presets.color(n)).unwrap_or(default.color),
      width_mm: v["width_mm"]
        .as_f64()
        .and_then(|mm| presets.width(mm))
        .unwrap_or(default.width_mm),
      response: str_of("response")
        .and_then(|n| presets.response(n))
        .or(default.response),
    }
  }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Settings {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub language: Option<LanguageTag>,
  pub pen: ToolSettings,
  pub pencil: ToolSettings,
  pub highlighter: ToolSettings,
  pub touch: TouchMode,
  /// A pen was used here before, so touch pans from the start in [`TouchMode::Auto`].
  pub pen_seen: bool,
}

/// Keep settings Copy on the input path. Language support is decided by the catalog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LanguageTag([u8; 35]);

impl LanguageTag {
  pub fn new(tag: &str) -> Option<Self> {
    let mut bytes = [0; 35];
    if tag.is_empty() || !tag.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-') {
      return None;
    }
    bytes.get_mut(..tag.len())?.copy_from_slice(tag.as_bytes());
    Some(Self(bytes))
  }

  pub fn as_str(&self) -> &str {
    std::str::from_utf8(&self.0)
      .expect("ASCII tag")
      .trim_end_matches(char::from(0))
  }
}

impl Serialize for LanguageTag {
  fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(self.as_str())
  }
}

impl Default for Settings {
  fn default() -> Self {
    Self::parse("")
  }
}

/// Changes to a settings document, including any host-specific fields. Accumulate until a write succeeds.
/// A missing optional field (for example, switching back to the system language) removes its old value.
#[derive(Default)]
pub struct SettingsChanges {
  fields: std::collections::BTreeMap<Vec<String>, Option<Value>>,
}

impl SettingsChanges {
  pub fn record(&mut self, before: &Value, after: &Value) {
    self.compare(&mut Vec::new(), before, after);
  }

  fn compare(&mut self, path: &mut Vec<String>, before: &Value, after: &Value) {
    if before == after {
      return;
    }
    if let (Some(old), Some(new)) = (before.as_object(), after.as_object()) {
      for key in old.keys().chain(new.keys().filter(|k| !old.contains_key(*k))) {
        path.push(key.clone());
        if let Some(value) = new.get(key) {
          self.compare(path, &before[key], value);
        } else {
          self.fields.insert(path.clone(), None);
        }
        path.pop();
      }
    } else {
      self.fields.insert(path.clone(), Some(after.clone()));
    }
  }

  pub fn apply(&self, document: &mut Value) {
    for (path, value) in &self.fields {
      let Some((key, parents)) = path.split_last() else {
        continue;
      };
      let mut target = &mut *document;
      for name in parents {
        if !target.is_object() {
          *target = Value::Object(Default::default());
        }
        target = &mut target[name];
      }
      if !target.is_object() {
        *target = Value::Object(Default::default());
      }
      if let Some(value) = value {
        target[key] = value.clone();
      } else if let Some(object) = target.as_object_mut() {
        object.remove(key);
      }
    }
  }
}

impl Settings {
  /// Never fails: a field that is missing or invalid gets its default and leaves the others alone.
  pub fn parse(json: &str) -> Self {
    Self::from_value(&serde_json::from_str(json).unwrap_or_default())
  }

  pub fn from_value(v: &Value) -> Self {
    let mut pen = ToolSettings::read(InkTool::Pen, &v["pen"]);
    let mut pencil = ToolSettings::read(InkTool::Pencil, &v["pencil"]);
    // One shared pen-pressure setting: reconcile existing configs where pen and pencil differed.
    let pen_raw = v["pen"]["response"]
      .as_str()
      .and_then(|n| Presets::of(InkTool::Pen).response(n));
    let pencil_raw = v["pencil"]["response"]
      .as_str()
      .and_then(|n| Presets::of(InkTool::Pencil).response(n));
    let shared = pen_raw.or(pencil_raw).unwrap_or_default();
    pen.response = Some(shared);
    pencil.response = Some(shared);
    Self {
      language: v["language"].as_str().and_then(LanguageTag::new),
      pen,
      pencil,
      highlighter: ToolSettings::read(InkTool::Highlighter, &v["highlighter"]),
      touch: v["touch"].as_str().and_then(TouchMode::parse).unwrap_or_default(),
      pen_seen: v["pen_seen"].as_bool().unwrap_or_default(),
    }
  }

  pub fn to_json(&self) -> String {
    serde_json::to_string_pretty(self).expect("plain data")
  }

  pub fn tool(&self, tool: InkTool) -> &ToolSettings {
    match tool {
      InkTool::Pen => &self.pen,
      InkTool::Pencil => &self.pencil,
      InkTool::Highlighter => &self.highlighter,
    }
  }

  pub fn tool_mut(&mut self, tool: InkTool) -> &mut ToolSettings {
    match tool {
      InkTool::Pen => &mut self.pen,
      InkTool::Pencil => &mut self.pencil,
      InkTool::Highlighter => &mut self.highlighter,
    }
  }

  /// Pen pressure response (pen and pencil). Reads from pen so stored choices stay valid.
  pub fn pressure_response(&self) -> Response {
    self.pen.response.unwrap_or_default()
  }

  /// Sets the pen pressure response for both pressure-sensitive writing tools (pen and pencil).
  pub fn set_pressure_response(&mut self, response: Response) {
    self.pen.response = Some(response);
    self.pencil.response = Some(response);
  }

  pub fn style(&self, tool: InkTool) -> InkStyle {
    let t = self.tool(tool);
    InkStyle {
      tool,
      color: t.color.color,
      width: mm_to_pt(t.width_mm),
      response: match tool {
        InkTool::Pen | InkTool::Pencil => self.pressure_response(),
        InkTool::Highlighter => Response::Off,
      },
    }
  }

  /// Every writing tool of `editor` draws with these settings from its next stroke on.
  pub fn apply<S: Storage, C: Storage>(&self, editor: &mut Editor<S, C>) {
    for tool in [InkTool::Pen, InkTool::Pencil, InkTool::Highlighter] {
      editor.set_style(self.style(tool));
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn changed() -> Settings {
    let mut s = Settings::default();
    s.pen.color = Presets::of(InkTool::Pen).color("red").unwrap();
    s.pen.width_mm = 0.35;
    s.set_pressure_response(Response::Strong);
    s.highlighter.width_mm = 8.0;
    s.highlighter.color = Presets::of(InkTool::Highlighter).color("pink").unwrap();
    s.touch = TouchMode::Pan;
    s.pen_seen = true;
    s
  }

  #[test]
  fn defaults_are_the_editors_styles() {
    for tool in [InkTool::Pen, InkTool::Pencil, InkTool::Highlighter] {
      assert_eq!(Settings::default().style(tool), InkStyle::for_tool(tool));
    }
  }

  #[test]
  fn widths_are_onenotes() {
    let pt = |tool| {
      let widths = Presets::of(tool).widths_mm.iter();
      widths
        .map(|w| (mm_to_pt(*w) * 100.0).round() / 100.0)
        .collect::<Vec<_>>()
    };
    assert_eq!(pt(InkTool::Pen), [0.71, 0.99, 1.42, 1.98, 2.83]);
    assert_eq!(pt(InkTool::Pencil), pt(InkTool::Pen));
    assert_eq!(pt(InkTool::Highlighter), [8.5, 11.34, 17.01, 22.68]);
  }

  #[test]
  fn every_preset_round_trips() {
    for tool in [InkTool::Pen, InkTool::Pencil, InkTool::Highlighter] {
      let presets = Presets::of(tool);
      let mut s = changed();
      for color in presets.colors {
        s.tool_mut(tool).color = *color;
        assert_eq!(Settings::parse(&s.to_json()), s);
      }
      for width in presets.widths_mm {
        s.tool_mut(tool).width_mm = *width;
        assert_eq!(Settings::parse(&s.to_json()), s);
      }
      for response in presets.responses {
        s.set_pressure_response(*response);
        assert_eq!(Settings::parse(&s.to_json()), s);
      }
    }
    for touch in [TouchMode::Auto, TouchMode::Draw, TouchMode::Pan] {
      let s = Settings { touch, ..changed() };
      assert_eq!(Settings::parse(&s.to_json()), s);
    }
  }

  #[test]
  fn a_bad_field_falls_back_alone() {
    let good: Value = serde_json::from_str(&changed().to_json()).unwrap();
    let default: Value = serde_json::from_str(&Settings::default().to_json()).unwrap();
    let fields = [
      "/pen/color",
      "/pen/width_mm",
      "/pencil/color",
      "/pencil/width_mm",
      "/highlighter/color",
      "/highlighter/width_mm",
      "/touch",
      "/pen_seen",
    ];
    for field in fields {
      let mut want = good.clone();
      *want.pointer_mut(field).unwrap() = default.pointer(field).unwrap().clone();
      let (parent, key) = field.rsplit_once('/').unwrap();
      let mut missing = good.clone();
      missing
        .pointer_mut(parent)
        .unwrap()
        .as_object_mut()
        .unwrap()
        .remove(key);
      let mut bad = vec![missing];
      for value in [Value::Null, "chartreuse".into(), (-3).into(), Value::Array(vec![])] {
        let mut v = good.clone();
        *v.pointer_mut(field).unwrap() = value;
        bad.push(v);
      }
      for v in bad {
        let got: Value = serde_json::from_str(&Settings::parse(&v.to_string()).to_json()).unwrap();
        assert_eq!(got, want, "{field} in {v}");
      }
    }
    // Bad or missing shared pressure response falls back to Normal without disturbing other fields.
    let mut want_default_resp = good.clone();
    want_default_resp["pen"]["response"] = default["pen"]["response"].clone();
    want_default_resp["pencil"]["response"] = default["pencil"]["response"].clone();
    for value in [Value::Null, "chartreuse".into(), (-3).into(), Value::Array(vec![])] {
      let mut v = good.clone();
      v["pen"]["response"] = value.clone();
      v["pencil"]["response"] = value;
      let got: Value = serde_json::from_str(&Settings::parse(&v.to_string()).to_json()).unwrap();
      assert_eq!(got, want_default_resp, "response in {v}");
    }
  }

  #[test]
  fn an_unreadable_document_is_the_defaults() {
    for text in ["", "{", "[]", "7", "null", "\u{0}\u{1}", "touch=pan\npen=1\n"] {
      assert_eq!(Settings::parse(text), Settings::default(), "{text:?}");
    }
  }

  #[test]
  fn pressure_setting_applies_to_pen_and_pencil_and_keeps_stored_choices() {
    let mut s = Settings::default();
    assert_eq!(s.pressure_response(), Response::Normal);
    assert_eq!(PRESSURE_OPTIONS.len(), Response::ALL.len());
    for (opt, want) in PRESSURE_OPTIONS.iter().zip(Response::ALL) {
      assert_eq!(opt.response, want);
      assert_eq!(opt.name, response_name(want));
      assert!(!opt.label.is_empty() && !opt.description.is_empty());
    }

    s.set_pressure_response(Response::Strong);
    assert_eq!(s.pressure_response(), Response::Strong);
    assert_eq!(s.pen.response, Some(Response::Strong));
    assert_eq!(s.pencil.response, Some(Response::Strong));
    assert_eq!(s.highlighter.response, None);

    let stored = Settings::parse(r#"{"pen":{"response":"strong"},"pencil":{"response":"off"}}"#);
    assert_eq!(stored.pen.response, Some(Response::Strong));
    assert_eq!(stored.pencil.response, Some(Response::Strong));
    assert_eq!(stored.style(InkTool::Pen).response, Response::Strong);
    assert_eq!(stored.style(InkTool::Pencil).response, Response::Strong);
    assert_eq!(stored.pressure_response(), Response::Strong);

    let pencil_only = Settings::parse(r#"{"pencil":{"response":"strong"}}"#);
    assert_eq!(pencil_only.pen.response, Some(Response::Strong));
    assert_eq!(pencil_only.pencil.response, Some(Response::Strong));
    assert_eq!(pencil_only.style(InkTool::Pen).response, Response::Strong);
    assert_eq!(pencil_only.style(InkTool::Pencil).response, Response::Strong);
    assert_eq!(pencil_only.pressure_response(), Response::Strong);
  }
}
