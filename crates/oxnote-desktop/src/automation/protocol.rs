//! The automation channel's wire format: JSON lines, one request one response.

use oxnote_editor::route::Button;
use oxnote_editor::{PointerKind, Sample, Tool};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
  /// What is open, for the test of the layout; [`Request::ReadLayout`] answers once it is drawn.
  #[cfg(gui_test)]
  Layout {
    state: String,
    #[serde(default)]
    double: bool,
    #[serde(default)]
    text_size: Option<u16>,
    lost: bool,
  },
  #[cfg(gui_test)]
  ReadLayout,
  /// After a scroll: what `ReadLayout` reads next is drawn from now on.
  #[cfg(gui_test)]
  LayoutAgain,
  /// The focus goes from one Tab stop to the next until it is on the control with this key, or
  /// goes to the `page`; an error if Tab does not come there.
  #[cfg(gui_test)]
  TabTo {
    key: String,
  },
  /// All of them before the next frame, with the answer of the last, or of the first that fails. For those that answer at
  /// once, and events of the mouse, which come after the others.
  #[cfg(gui_test)]
  Several {
    requests: Vec<Request>,
  },
  /// From now on what the system would be asked for (a file dialog, the window) is only written down, see `asked`.
  #[cfg(gui_test)]
  CatchAsks,
  /// Simulate an asynchronous status update during an input gesture.
  #[cfg(gui_test)]
  Notice {
    message: Option<String>,
    /// The error that kept the notebook open instead of an ordinary notice.
    #[serde(default)]
    close: bool,
    /// That error stays until the next one of these, although nothing waits to be written.
    #[serde(default)]
    hold: bool,
  },
  /// What a look at the notebook folder ended with: an error, or none.
  #[cfg(gui_test)]
  Refreshed {
    error: Option<String>,
  },
  /// One event of a mouse button at window point (`x`, `y`), with frames in between, unlike `click`.
  #[cfg(gui_test)]
  Mouse {
    phase: Phase,
    x: f32,
    y: f32,
    #[serde(default)]
    button: WireButton,
    /// The second click of two.
    #[serde(default)]
    again: bool,
    #[serde(default)]
    shift: bool,
    /// What Windows made the mouse event from, while it is handled.
    #[serde(default)]
    by: Option<WireKind>,
  },
  /// Preview a sync state and/or reduced-motion override for GUI tests and screenshots.
  #[cfg(gui_test)]
  SyncPreview {
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    reduced_motion: Option<bool>,
  },
  /// One event of fingers on a trackpad over window point (`x`, `y`), which move the view by `d` pixels.
  #[cfg(gui_test)]
  Trackpad {
    pad: WirePad,
    phase: Phase,
    x: f32,
    y: f32,
    #[serde(default)]
    d: f32,
    /// A scroll in lines and without a phase, as X11 reports it, instead of pixels.
    #[serde(default)]
    lines: bool,
    #[serde(default)]
    ctrl: bool,
  },
  /// Files dropped on the canvas.
  #[cfg(gui_test)]
  Insert {
    paths: Vec<std::path::PathBuf>,
  },
  /// The file chosen for the PDF of the selected page.
  #[cfg(gui_test)]
  ReplacePdf {
    path: std::path::PathBuf,
  },
  /// The window or the app gets or loses the focus, which driven windows take from each other all the time.
  #[cfg(gui_test)]
  Activation {
    active: bool,
  },
  /// Releases a key: buttons are clicked by the release of Enter or Space.
  #[cfg(gui_test)]
  KeyUp {
    keys: String,
    /// When, instead of now.
    #[serde(default)]
    t_ms: Option<u32>,
  },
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
    /// The eraser flag of a pen's pointer; held as long as the events say so.
    #[serde(default)]
    eraser: bool,
    /// The side button of a pen.
    #[serde(default)]
    barrel: bool,
    /// What the pen's own report says from now on.
    #[serde(default)]
    report: WireReport,
    #[serde(default)]
    button: WireButton,
    #[serde(default)]
    ctrl: bool,
    /// Which finger, for `touch`.
    #[serde(default)]
    finger: u8,
    /// `x`, `y` are canvas pixels instead of page points.
    #[serde(default)]
    px: bool,
  },
  /// A wheel or touchpad scroll at canvas pixel (`x`, `y`), deltas in GPUI units.
  Wheel {
    x: f32,
    y: f32,
    #[serde(default)]
    dx: f32,
    #[serde(default)]
    dy: f32,
    #[serde(default)]
    unit: WheelUnit,
    #[serde(default)]
    ctrl: bool,
    #[serde(default)]
    shift: bool,
  },
  /// Opens the text box at page point (`x`, `y`) (a new one where there is none) and types `text` into it.
  Type {
    x: f32,
    y: f32,
    text: String,
    /// Has the page prepared again, types once it is ready, before the frame that shows it, and asks for one more.
    #[serde(default)]
    on_arrival: bool,
  },
  /// Dispatch a scroll in logical window pixels, including panels.
  ScrollWindow {
    x: f32,
    y: f32,
    dy: f32,
  },
  /// A left click at window point (`x`, `y`) in logical pixels, dispatched as platform input through the whole window
  /// (toolbar, page list and canvas); `state` gives the `toolbar` buttons' and the `canvas` bounds.
  Click {
    x: f32,
    y: f32,
  },
  /// The mouse moves to window point (`x`, `y`) with no button held, dispatched like `click`; `state` says what the
  /// canvas shows of it (`preview`).
  Hover {
    x: f32,
    y: f32,
    /// What Windows made the mouse event from, while it is handled.
    #[cfg(gui_test)]
    #[serde(default)]
    by: Option<WireKind>,
  },
  /// A key press such as `ctrl-shift-t`, dispatched through the window.
  Key {
    keys: String,
    /// A repeat of the key that is held down.
    #[serde(default)]
    held: bool,
    /// When, instead of now.
    #[cfg(gui_test)]
    #[serde(default)]
    t_ms: Option<u32>,
    /// What is held chooses the character (`ctrl-alt-7->{`), as Windows says for AltGr.
    #[cfg(gui_test)]
    #[serde(default)]
    types: bool,
  },
  /// Dispatch a modifier change through the window without an ordinary key press.
  Modifiers {
    shift: bool,
    control: bool,
  },
  /// Resizes the window to logical `width` by `height` pixels.
  Resize {
    width: f32,
    height: f32,
    /// Asks for no frame of its own: only the window system says when the size is there.
    #[cfg(gui_test)]
    #[serde(default)]
    only: bool,
  },
  State,
  WaitIdle,
  Screenshot {
    path: std::path::PathBuf,
  },
  Stats {
    /// Clears the samples after answering.
    #[serde(default)]
    reset: bool,
  },
  Quit,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireButton {
  #[default]
  Left,
  Middle,
  Right,
}

impl WireButton {
  pub fn button(self) -> Button {
    match self {
      WireButton::Left => Button::Primary,
      WireButton::Middle => Button::Middle,
      WireButton::Right => Button::Secondary,
    }
  }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireReport {
  /// None came with this event.
  #[default]
  Same,
  Draws,
  Erases,
  /// The pen is away.
  Away,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WheelUnit {
  #[default]
  Lines,
  Pixels,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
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

  /// The name of the viewer's tool; `None` is the hand.
  pub fn of(tool: Option<Tool>) -> Self {
    match tool {
      Some(Tool::Pen) => WireTool::Pen,
      Some(Tool::Pencil) => WireTool::Pencil,
      Some(Tool::Highlighter) => WireTool::Highlighter,
      Some(Tool::Eraser) => WireTool::Eraser,
      Some(Tool::Lasso) => WireTool::Lasso,
      Some(Tool::Text) => WireTool::Text,
      None => WireTool::Hand,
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

#[cfg(gui_test)]
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WirePad {
  Scroll,
  Pinch,
  /// As the Windows child window sees it.
  Host,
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
  /// The editor's pointer kind, of a pen without its buttons.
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
          eraser: false,
          barrel: false,
          report: WireReport::Same,
          button: WireButton::Left,
          ctrl: false,
          finger: 0,
          px: false,
        },
      ),
      (
        r#"{"cmd":"pointer","kind":"touch","phase":"cancel","samples":[]}"#,
        Request::Pointer {
          kind: WireKind::Touch,
          phase: Phase::Cancel,
          samples: vec![],
          eraser: false,
          barrel: false,
          report: WireReport::Same,
          button: WireButton::Left,
          ctrl: false,
          finger: 0,
          px: false,
        },
      ),
      (
        r#"{"cmd":"pointer","kind":"mouse","phase":"up","samples":[],"eraser":true,"button":"middle","ctrl":true,"px":true}"#,
        Request::Pointer {
          kind: WireKind::Mouse,
          phase: Phase::Up,
          samples: vec![],
          eraser: true,
          barrel: false,
          report: WireReport::Same,
          button: WireButton::Middle,
          ctrl: true,
          finger: 0,
          px: true,
        },
      ),
      (
        r#"{"cmd":"wheel","x":10,"y":20,"dy":-3}"#,
        Request::Wheel {
          x: 10.0,
          y: 20.0,
          dx: 0.0,
          dy: -3.0,
          unit: WheelUnit::Lines,
          ctrl: false,
          shift: false,
        },
      ),
      (
        r#"{"cmd":"wheel","x":1,"y":2,"dx":4,"dy":5,"unit":"pixels","ctrl":true,"shift":true}"#,
        Request::Wheel {
          x: 1.0,
          y: 2.0,
          dx: 4.0,
          dy: 5.0,
          unit: WheelUnit::Pixels,
          ctrl: true,
          shift: true,
        },
      ),
      (
        r#"{"cmd":"hover","x":1,"y":2}"#,
        Request::Hover {
          x: 1.0,
          y: 2.0,
          #[cfg(gui_test)]
          by: None,
        },
      ),
      (
        r#"{"cmd":"resize","width":800,"height":700}"#,
        Request::Resize {
          width: 800.0,
          height: 700.0,
          #[cfg(gui_test)]
          only: false,
        },
      ),
      (r#"{"cmd":"state"}"#, Request::State),
      (r#"{"cmd":"stats","reset":true}"#, Request::Stats { reset: true }),
      (r#"{"cmd":"wait_idle"}"#, Request::WaitIdle),
      (
        r#"{"cmd":"screenshot","path":"shot.png"}"#,
        Request::Screenshot {
          path: "shot.png".into(),
        },
      ),
      (r#"{"cmd":"stats"}"#, Request::Stats { reset: false }),
      (r#"{"cmd":"quit"}"#, Request::Quit),
    ];
    for (line, want) in cases {
      assert_eq!(parse(line), Ok(want), "{line}");
    }
    assert_eq!(WireTool::Hand.tool(), None);
    assert_eq!(WireTool::None.tool(), None);
    assert_eq!(WireTool::Lasso.tool(), Some(Tool::Lasso));
    assert_eq!(WireButton::Right.button(), Button::Secondary);
    assert_eq!(WireButton::default().button(), Button::Primary);
    for t in [
      WireTool::Pen,
      WireTool::Pencil,
      WireTool::Highlighter,
      WireTool::Eraser,
      WireTool::Lasso,
      WireTool::Text,
      WireTool::Hand,
    ] {
      assert_eq!(WireTool::of(t.tool()), t);
    }
    assert_eq!(serde_json::to_value(WireTool::Hand).unwrap(), json!("hand"));
  }

  #[test]
  fn rejects_unknown_command_as_error_response() {
    for line in [
      r#"{"cmd":"format_disk"}"#,
      r#"{"cmd":"tool","name":"chainsaw"}"#,
      r#"{"cmd":"page"}"#,
      r#"{"cmd":"pointer","kind":"mouse","phase":"down","samples":[],"button":"back"}"#,
      r#"{"cmd":"wheel","x":1,"y":2,"unit":"pages"}"#,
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
    assert_eq!(WireKind::Pen.pointer_kind(), PointerKind::Pen);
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
