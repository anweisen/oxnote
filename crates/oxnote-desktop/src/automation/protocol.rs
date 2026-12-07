//! The automation channel's wire format: JSON lines, one request one response.

use oxnote_editor::{PointerKind, Sample, Tool};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
  Open {
    path: std::path::PathBuf,
  },
  Page {
    index: usize,
  },
  Tool {
    name: WireTool,
  },
  Pointer {
    kind: WireKind,
    phase: Phase,
    samples: Vec<WireSample>,
  },
  WaitIdle,
  Screenshot {
    path: std::path::PathBuf,
  },
  Stats,
  Quit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireTool {
  Pen,
  Pencil,
  Highlighter,
  Eraser,
  Lasso,
  Text,
  Hand,
  None,
}

impl WireTool {
  /// The editor's tool; `None` is the hand.
  pub fn tool(self) -> Option<Tool> {
    match self {
      WireTool::Pen => Some(Tool::Pen),
      WireTool::Pencil => Some(Tool::Pencil),
      WireTool::Highlighter => Some(Tool::Highlighter),
      WireTool::Eraser => Some(Tool::Eraser),
      WireTool::Lasso => Some(Tool::Lasso),
      WireTool::Text => Some(Tool::Text),
      WireTool::Hand | WireTool::None => None,
    }
  }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireKind {
  Pen,
  Touch,
  Mouse,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
  Down,
  Move,
  Up,
  Cancel,
}

/// One sample in page points; tilt in degrees from upright per axis (as `WM_POINTER` and `PointerEvent` report it).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct WireSample {
  pub x: f32,
  pub y: f32,
  #[serde(default = "half")]
  pub pressure: f32,
  #[serde(default)]
  pub tilt_x: f32,
  #[serde(default)]
  pub tilt_y: f32,
  #[serde(default)]
  pub t_ms: f64,
}

fn half() -> f32 {
  0.5
}

impl WireKind {
  pub fn pointer_kind(self) -> PointerKind {
    match self {
      WireKind::Pen => PointerKind::Pen,
      WireKind::Touch => PointerKind::Touch,
      WireKind::Mouse => PointerKind::Mouse,
    }
  }
}

impl WireSample {
  /// The editor's sample: pressure only from a pen, tilt converted like the Windows pen path.
  pub fn sample(&self, kind: WireKind) -> Sample {
    let (tx, ty) = (self.tilt_x, self.tilt_y);
    let tilted = kind == WireKind::Pen && (tx != 0.0 || ty != 0.0);
    Sample {
      pressure: (kind == WireKind::Pen).then_some(self.pressure.clamp(0.0, 1.0)),
      tilt: tilted.then(|| (tx.to_radians().tan().hypot(ty.to_radians().tan())).atan()),
      azimuth: tilted.then(|| ty.atan2(tx)),
      ..Sample::new(self.x, self.y, self.t_ms.max(0.0) as u32)
    }
  }
}

/// `{"ok":true,...}` or `{"ok":false,"error":"..."}`.
#[derive(Clone, Debug, PartialEq)]
pub enum Response {
  Ok(Map<String, Value>),
  Err(String),
}

impl Response {
  pub fn ok() -> Self {
    Response::Ok(Map::new())
  }

  /// Ok with the fields of `fields` (a JSON object; anything else is put under `value`).
  pub fn ok_with(fields: Value) -> Self {
    match fields {
      Value::Object(map) => Response::Ok(map),
      other => Response::Ok(Map::from_iter([("value".to_string(), other)])),
    }
  }

  pub fn err(error: impl Into<String>) -> Self {
    Response::Err(error.into())
  }

  pub fn unauthorized() -> Self {
    Response::err("unauthorized")
  }

  /// One line of JSON, without the newline.
  pub fn to_line(&self) -> String {
    // `ok` first, whatever the map's key order
    let (ok, fields) = match self {
      Response::Ok(fields) => (true, fields.clone()),
      Response::Err(e) => (false, Map::from_iter([("error".to_string(), Value::from(e.as_str()))])),
    };
    let mut line = format!("{{\"ok\":{ok}");
    for (k, v) in fields.iter().filter(|(k, _)| *k != "ok") {
      line.push(',');
      line.push_str(&Value::from(k.as_str()).to_string());
      line.push(':');
      line.push_str(&v.to_string());
    }
    line.push('}');
    line
  }
}

/// Parses one request line; the error is the response to send (the connection stays open).
pub fn parse(line: &str) -> Result<Request, Response> {
  serde_json::from_str(line.trim()).map_err(|e| Response::err(format!("bad request: {e}")))
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  #[test]
  fn parses_every_command() {
    let cases = [
      (
        r#"{"cmd":"open","path":"/tmp/a.oxnote"}"#,
        Request::Open {
          path: "/tmp/a.oxnote".into(),
        },
      ),
      (r#"{"cmd":"page","index":2}"#, Request::Page { index: 2 }),
      (
        r#"{"cmd":"tool","name":"highlighter"}"#,
        Request::Tool {
          name: WireTool::Highlighter,
        },
      ),
      (
        r#"{"cmd":"tool","name":"none"}"#,
        Request::Tool { name: WireTool::None },
      ),
      (
        r#"{"cmd":"pointer","kind":"pen","phase":"down","samples":[{"x":1,"y":2,"pressure":0.7,"tilt_x":0,"tilt_y":0,"t_ms":5}]}"#,
        Request::Pointer {
          kind: WireKind::Pen,
          phase: Phase::Down,
          samples: vec![WireSample {
            x: 1.0,
            y: 2.0,
            pressure: 0.7,
            tilt_x: 0.0,
            tilt_y: 0.0,
            t_ms: 5.0,
          }],
        },
      ),
      (
        r#"{"cmd":"pointer","kind":"touch","phase":"cancel","samples":[]}"#,
        Request::Pointer {
          kind: WireKind::Touch,
          phase: Phase::Cancel,
          samples: vec![],
        },
      ),
      (r#"{"cmd":"wait_idle"}"#, Request::WaitIdle),
      (
        r#"{"cmd":"screenshot","path":"shot.png"}"#,
        Request::Screenshot {
          path: "shot.png".into(),
        },
      ),
      (r#"{"cmd":"stats"}"#, Request::Stats),
      (r#"{"cmd":"quit"}"#, Request::Quit),
    ];
    for (line, want) in cases {
      assert_eq!(parse(line), Ok(want), "{line}");
    }
    assert_eq!(WireTool::Hand.tool(), None);
    assert_eq!(WireTool::None.tool(), None);
    assert_eq!(WireTool::Lasso.tool(), Some(Tool::Lasso));
  }

  #[test]
  fn rejects_unknown_command_as_error_response() {
    for line in [
      r#"{"cmd":"format_disk"}"#,
      r#"{"cmd":"tool","name":"chainsaw"}"#,
      r#"{"cmd":"page"}"#,
      "not json",
      "",
    ] {
      match parse(line) {
        Err(Response::Err(e)) => assert!(!e.is_empty(), "{line}"),
        other => panic!("{line}: {other:?}"),
      }
    }
    let line = parse(r#"{"cmd":"nope"}"#).unwrap_err().to_line();
    let v: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(v["ok"], json!(false));
    assert!(v["error"].as_str().unwrap().contains("nope"), "{line}");
  }

  #[test]
  fn pointer_samples_roundtrip() {
    let s = WireSample {
      x: 10.5,
      y: -3.0,
      pressure: 0.25,
      tilt_x: 30.0,
      tilt_y: 0.0,
      t_ms: 1234.0,
    };
    let back: WireSample = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
    assert_eq!(back, s);

    let pen = s.sample(WireKind::Pen);
    assert_eq!((pen.x, pen.y, pen.t_ms), (10.5, -3.0, 1234));
    assert_eq!(pen.pressure, Some(0.25));
    assert!((pen.tilt.unwrap() - 30f32.to_radians()).abs() < 1e-5);
    assert_eq!(pen.azimuth, Some(0.0));
    assert!(!pen.predicted);

    let mouse = s.sample(WireKind::Mouse);
    assert_eq!(mouse.pressure, None, "only a pen reports pressure");
    let upright = WireSample { tilt_x: 0.0, ..s }.sample(WireKind::Pen);
    assert_eq!((upright.tilt, upright.azimuth), (None, None));

    let minimal: WireSample = serde_json::from_str(r#"{"x":1,"y":2}"#).unwrap();
    assert_eq!(minimal.pressure, 0.5);
    assert_eq!(WireKind::Touch.pointer_kind(), PointerKind::Touch);
  }

  #[test]
  fn responses_serialise_with_ok_first() {
    assert_eq!(Response::ok().to_line(), r#"{"ok":true}"#);
    assert_eq!(
      Response::ok_with(json!({"width": 3})).to_line(),
      r#"{"ok":true,"width":3}"#
    );
    assert_eq!(
      Response::unauthorized().to_line(),
      r#"{"ok":false,"error":"unauthorized"}"#
    );
  }
}
