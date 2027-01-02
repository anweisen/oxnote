//! The shared values as the files of the web page: `scripts/build-web.sh` writes them into `web/pkg` with
//! `examples/web.rs`.

use std::fmt::Write;

use crate::focus::{Event, goes};
use crate::hint::look;
use crate::icons::{Icon, STROKE_WIDTH};
use crate::layout;
use crate::motion::{self, morph};
use crate::values::{Colors, DARK, LIGHT, Rgba, size};

const HEAD: &str = "made from crates/oxnote-ui by scripts/build-web.sh";

/// Relative to the text size chosen in the browser.
fn rem(px: f32) -> String {
  format!("{}rem", px / 16.)
}

/// The condition of a media query for a window up to this width. The style sheet has to repeat it: a query cannot read a
/// custom property.
fn up_to(width: f32) -> String {
  format!("(width <= {})", rem(width))
}

fn color(Rgba(c): Rgba) -> String {
  let [r, g, b, a] = c.to_be_bytes();
  if a == 0xff {
    return format!("#{:06x}", c >> 8);
  }
  // in hundredths, as it was chosen: a step of 1/255 beside it is another colour on a large ground
  let alpha = (f32::from(a) / 255. * 100.).round() / 100.;
  format!("rgb({r} {g} {b} / {alpha})")
}

fn colors(c: &Colors) -> [(&'static str, String); 16] {
  let lift = format!("0 {}px {}px {}", c.lift.y, c.lift.blur, color(c.lift.color));
  [
    ("rail", color(c.rail)),
    ("panel", color(c.panel)),
    ("raised", color(c.raised)),
    ("fg", color(c.fg)),
    ("dim", color(c.dim)),
    ("hover", color(c.hover)),
    ("sel", color(c.sel)),
    ("on", color(c.on)),
    ("line", color(c.line)),
    ("edge", color(c.edge)),
    ("accent", color(c.accent)),
    ("warn", color(c.warn)),
    ("bad", color(c.bad)),
    ("bad-fill", color(c.bad_fill)),
    ("shade", color(c.shade)),
    ("lift", lift),
  ]
}

/// The same in both themes.
fn measures() -> Vec<(&'static str, String)> {
  let px = |v: f32| format!("{v}px");
  let ms = |v: u32| format!("{v}ms");
  let share = |v: f32| (v * 100.).round();
  let drawer = format!("min({}, {}vw)", rem(layout::DRAWER_WIDTH), share(layout::DRAWER_SHARE));
  vec![
    ("target", rem(size::TARGET_MOUSE)),
    ("row", rem(size::ROW)),
    ("dock", format!("calc(var(--target) + {}px)", size::DOCK_ROOM)),
    ("icon", rem(size::ICON)),
    ("radius", px(size::RADIUS)),
    ("text", rem(size::TEXT)),
    ("page-width", rem(layout::PAGE_WIDTH)),
    ("list-width", rem(layout::LIST_WIDTH)),
    ("drawer-width", drawer),
    ("panel-width", rem(layout::PANEL_WIDTH)),
    ("notice-width", rem(layout::NOTICE_WIDTH)),
    ("notices-height", format!("{}%", share(layout::NOTICES_SHARE))),
    ("indent-step", px(layout::INDENT_STEP)),
    ("indent-deep", px(layout::INDENT_DEEP)),
    ("indent-full", px(layout::INDENT_FULL as f32 * layout::INDENT_STEP)),
    ("press", ms(motion::PRESS_MS)),
    ("press-scale", motion::PRESS_SCALE.to_string()),
    ("click", ms(motion::CLICK_MS)),
    ("ease-out", motion::EASE_OUT_CSS.into()),
    ("hint-text", px(look::TEXT)),
    ("hint-width", px(look::MAX_WIDTH)),
    ("hint-margin", px(look::MARGIN)),
    ("hint-pad-x", px(look::PAD_X)),
    ("hint-pad-y", px(look::PAD_Y)),
    ("hint-radius", px(look::RADIUS)),
    ("hint-gap", px(look::NAME_GAP)),
    ("cap-text", px(look::CAP_TEXT)),
    ("cap-height", px(look::CAP_HEIGHT)),
    ("cap-width", px(look::CAP_MIN_WIDTH)),
    ("cap-pad", px(look::CAP_PAD_X)),
    ("cap-radius", px(look::CAP_RADIUS)),
    ("cap-gap", px(look::CAP_GAP)),
    ("arrow", mask(Icon::Arrow)),
    ("plus", mask(Icon::Plus)),
  ]
}

/// For what the style sheet draws itself.
fn mask(icon: Icon) -> String {
  format!(
    "url(\"data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24' fill='none' \
     stroke='%23000' stroke-width='{STROKE_WIDTH}' stroke-linecap='round' stroke-linejoin='round'%3E\
     %3Cpath d='{}'/%3E%3C/svg%3E\")",
    icon.path()
  )
}

/// `values.css`: every custom property of the page that is not set by a script.
pub fn css() -> String {
  let mut out = format!("/* {HEAD} */\n");
  let mut block = |rule: &str, values: &[(&str, String)]| {
    let _ = writeln!(out, "{rule} {{");
    for (name, value) in values {
      let _ = writeln!(out, "  --{name}: {value};");
    }
    let _ = writeln!(out, "}}");
  };
  block(":root", &[&colors(&DARK)[..], &measures()].concat());
  block(":root[data-theme=\"light\"]", &colors(&LIGHT));
  let _ = writeln!(
    out,
    "@media (pointer: coarse) {{ :root:not([data-touch=\"false\"]) {{ --target: {}; --row: {}; }} }}",
    rem(size::TARGET_TOUCH),
    rem(size::ROW_TOUCH),
  );
  let _ = writeln!(
    out,
    ":root[data-touch=\"true\"] {{ --target: {}; --row: {}; }}",
    rem(size::TARGET_TOUCH),
    rem(size::ROW_TOUCH),
  );
  out
}

/// `values.js`: what the scripts need.
pub fn js() -> String {
  let mut out = format!("// {HEAD}\nexport const PATHS = {{\n");
  for icon in Icon::ALL {
    let _ = writeln!(out, "  {}: \"{}\",", icon.name(), icon.path());
  }
  let _ = writeln!(
    out,
    "}};\nexport const ICON_LINE = {STROKE_WIDTH};\nexport const MOTION = {{"
  );
  let steps = |(at, ms): (u32, u32)| format!("[{at}, {ms}]");
  for (name, value) in [
    ("pressMs", motion::PRESS_MS.to_string()),
    ("pressScale", motion::PRESS_SCALE.to_string()),
    ("clickMs", motion::CLICK_MS.to_string()),
    ("menuOpenMs", motion::MENU_OPEN_MS.to_string()),
    ("menuStartScale", motion::MENU_START_SCALE.to_string()),
    ("tooltipShowMs", motion::TOOLTIP_SHOW_MS.to_string()),
    ("confirmMs", motion::CONFIRM_MS.to_string()),
    ("confirmScale", motion::CONFIRM_SCALE.to_string()),
    ("stateChangeMs", motion::STATE_CHANGE_MS.to_string()),
    ("easeOut", format!("\"{}\"", motion::EASE_OUT_CSS)),
    ("stepCurve", format!("\"{}\"", motion::STEP_CURVE_CSS)),
    ("goneScale", morph::GONE_SCALE.to_string()),
    ("goneBlurPx", morph::GONE_BLUR_PX.to_string()),
    ("turnEndMs", morph::TURN_END_MS.to_string()),
    ("turnScale", morph::TURN_SCALE.to_string()),
    ("turnBlurPx", morph::TURN_BLUR_PX.to_string()),
    ("turnDeg", morph::TURN_DEG.to_string()),
    ("turnRoundDeg", morph::TURN_ROUND_DEG.to_string()),
    ("frameOutFrac", morph::FRAME_OUT_FRAC.to_string()),
    ("frameInDelayFrac", morph::FRAME_IN_DELAY_FRAC.to_string()),
    ("markBlendDelayFrac", morph::MARK_BLEND_DELAY_FRAC.to_string()),
    ("signDrawStartMs", morph::SIGN_DRAW_START_MS.to_string()),
    ("signDrawDurationMs", morph::SIGN_DRAW_DURATION_MS.to_string()),
    ("lostStem", steps(morph::LOST_STEM)),
    ("lostArms", steps(morph::LOST_ARMS)),
    ("lostHeads", steps(morph::LOST_HEADS)),
  ] {
    let _ = writeln!(out, "  {name}: {value},");
  }
  let _ = writeln!(out, "}};\nexport const LONG_PRESS_MS = {};", motion::LONG_PRESS_MS);
  // by a pointer, by keys
  let _ = writeln!(out, "export const FOCUS = {{");
  for event in Event::ALL {
    let [pointer, keys] = [false, true].map(|keys| goes(event, keys).name());
    let _ = writeln!(out, "  {}: [\"{pointer}\", \"{keys}\"],", event.name());
  }
  let _ = writeln!(out, "}};");
  let _ = writeln!(
    out,
    "export const LAYOUT = {{\n  narrow: \"{}\",\n  listWidth: {},\n  listMin: {},\n  listMax: {},\n}};",
    up_to(layout::LIST_BESIDE),
    layout::LIST_WIDTH,
    layout::LIST_MIN,
    layout::LIST_MAX
  );
  out
}

#[cfg(test)]
mod tests {
  use super::*;

  /// The names a block of `css` defines.
  fn names<'a>(css: &'a str, rule: &str) -> Vec<&'a str> {
    let (_, rest) = css.split_once(&format!("{rule} {{\n")).unwrap();
    let (block, _) = rest.split_once("\n}").unwrap();
    block
      .lines()
      .map(|l| l.trim().strip_prefix("--").unwrap().split_once(": ").unwrap().0)
      .collect()
  }

  #[test]
  fn each_property_is_there_once_for_each_theme() {
    let css = css();
    let (dark, light) = (names(&css, "\n:root"), names(&css, "\n:root[data-theme=\"light\"]"));
    for names in [&dark, &light] {
      let mut once = names.clone();
      once.sort_unstable();
      once.dedup();
      assert_eq!(once.len(), names.len(), "{names:?}");
    }
    assert_eq!(light, dark[..light.len()], "the colours of both themes");
    assert!(css.contains("  --shade: rgb(0 0 0 / 0.55);\n"));
    assert!(css.contains("  --lift: 0 8px 28px rgb(32 41 59 / 0.18);\n"));
    assert!(css.contains("  --rail: #161617;\n") && css.contains("  --target: 2rem;\n"));
  }

  #[test]
  fn the_style_sheet_uses_what_there_is() {
    let css = css();
    let there = names(&css, "\n:root");
    let sheet = include_str!("../../../web/shell.css");
    for name in &there {
      let used = format!("var(--{name})");
      assert!(sheet.contains(&used) || css.contains(&used), "--{name} is not used");
      assert!(!sheet.contains(&format!(" --{name}: ")), "--{name} has a second value");
    }
    // set by tree.js for each row and for the list
    let by_script = ["left", "folder", "group", "section", "section-fill"];
    for used in sheet.split("var(--").skip(1) {
      let end = used.find([',', ')']).unwrap();
      let name = &used[..end];
      let set = there.contains(&name) || sheet.contains(&format!("--{name}: ")) || by_script.contains(&name);
      assert!(set || used[end..].starts_with(','), "nothing sets --{name}");
    }
  }

  fn from(width: f32) -> String {
    format!("(width >= {})", rem(width))
  }

  fn below(width: f32) -> String {
    format!("(width < {})", rem(width))
  }

  #[test]
  fn the_page_changes_at_the_sizes_of_the_plan() {
    let sheet = include_str!("../../../web/shell.css");
    assert_eq!(layout::LIST_BESIDE, layout::COMMANDS_SHOWN, "two queries if not");
    let low = format!("(height <= {})", rem(layout::SETTINGS_WHOLE));
    let sizes = [
      low,
      up_to(layout::LIST_BESIDE),
      up_to(layout::COMMANDS_NAMED),
      below(layout::HISTORY_SHOWN),
      from(layout::TOOLS_NAMED),
    ];
    let queries = sheet
      .split("@media ")
      .skip(1)
      .flat_map(|rest| rest.split_once(" {").unwrap().0.split(", "))
      .flat_map(|q| q.split(" and "));
    let mut queries: Vec<_> = queries
      .filter(|q| q.contains("width") || q.contains("height"))
      .collect();
    queries.sort_unstable();
    queries.dedup();
    assert_eq!(queries, {
      let mut sizes = sizes.each_ref().map(String::as_str);
      sizes.sort_unstable();
      sizes
    });
    // before any file is there
    let stored = format!("pane >= {} && pane <= {}", layout::LIST_MIN, layout::LIST_MAX);
    assert!(include_str!("../../../web/index.html").contains(&stored));
  }

  #[test]
  fn the_scripts_get_every_icon() {
    let js = js();
    for icon in Icon::ALL {
      assert!(js.contains(&format!("\n  {}: \"{}\",\n", icon.name(), icon.path())));
    }
    assert!(js.contains("\n  goneBlurPx: 1.5,\n") && js.contains("\n  lostStem: [180, 170],\n"));
    assert!(js.contains("\nexport const LONG_PRESS_MS = 500;\n"));
    assert!(js.contains("\n  closes: [\"page\", \"opener\"],\n"));
    assert!(js.contains("\n  narrow: \"(width <= 42rem)\",\n  listWidth: 248,\n"));
  }
}
