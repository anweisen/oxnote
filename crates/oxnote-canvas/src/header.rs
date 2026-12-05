//! The page header OneNote draws above the content: the page title, a thin rule under it and the created date.
//!
//! Positions are in page points, measured on a OneNote render of an imported page (title at the default title
//! offset, 0 half inches, which OneNote shows at the same 0.5 in left margin as a default outline). Imported content
//! already sits below this area, so the header never moves blocks.

use oxnote_core::{Color, Point, Rect};

/// Left edge of the title and date text: OneNote's default outline margin of 0.5 in.
pub const LEFT: f32 = 36.0;
/// Top of the title's line box; puts its baseline at about 32 pt like OneNote's.
pub const TITLE_TOP: f32 = 12.0;
/// OneNote's default title font is 20 pt Calibri Light.
pub const TITLE_SIZE: f32 = 20.0;
pub const TITLE_FONT: &str = "Calibri Light";
/// Top of the rule under the title.
pub const RULE_Y: f32 = 40.0;
/// 1 px at 100 % zoom.
pub const RULE_HEIGHT: f32 = 0.75;
/// The rule starts this far left of the title text and ends this far right of it.
pub const RULE_LEAD: f32 = 10.0;
pub const RULE_TAIL: f32 = 43.0;
/// OneNote's minimum title outline width (4.5 half inches).
pub const RULE_MIN_WIDTH: f32 = 162.0;
/// Top of the date line's box; puts its baseline at about 51 pt.
pub const DATE_TOP: f32 = 41.0;
pub const DATE_SIZE: f32 = 10.0;
pub const DATE_FONT: &str = "Calibri";

pub const TITLE_COLOR: Color = Color::rgb(0, 0, 0);
pub const RULE_COLOR: Color = Color::rgb(138, 136, 134);
pub const DATE_COLOR: Color = Color::rgb(118, 118, 118);

/// Where the header's parts go for a title `title_width` points wide.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeaderLayout {
  pub title: Point,
  pub rule: Rect,
  pub date: Point,
}

pub fn layout(title_width: f32) -> HeaderLayout {
  let width = (title_width.max(0.0) + RULE_LEAD + RULE_TAIL).max(RULE_MIN_WIDTH);
  HeaderLayout {
    title: Point::new(LEFT, TITLE_TOP),
    rule: Rect::new(LEFT - RULE_LEAD, RULE_Y, width, RULE_HEIGHT),
    date: Point::new(LEFT, DATE_TOP),
  }
}

/// `YYYY-MM-DD HH:MM` at `offset_minutes` from UTC: locale-independent until the header is localized.
pub fn format_date(unix_ms: i64, offset_minutes: i32) -> String {
  let secs = unix_ms.div_euclid(1000) + i64::from(offset_minutes) * 60;
  let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
  let (y, m, d) = civil_from_days(days);
  format!("{y:04}-{m:02}-{d:02} {:02}:{:02}", rem / 3600, rem % 3600 / 60)
}

/// Proleptic Gregorian date of a day count since 1970-01-01 (Howard Hinnant's algorithm).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
  let z = days + 719_468;
  let era = z.div_euclid(146_097);
  let doe = z.rem_euclid(146_097);
  let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
  let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
  let mp = (5 * doy + 2) / 153;
  let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
  let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
  (yoe + era * 400 + i64::from(m <= 2), m, d)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn layout_positions() {
    let l = layout(270.0);
    assert_eq!(l.title, Point::new(36.0, 12.0));
    assert_eq!(l.date, Point::new(36.0, 41.0));
    // measured on OneNote: the rule runs from 10 pt left of the title to 43 pt past its end
    assert_eq!(l.rule, Rect::new(26.0, 40.0, 323.0, 0.75));
    assert!(l.rule.bottom() <= l.date.y);
  }

  #[test]
  fn short_title_gets_the_minimum_rule() {
    assert_eq!(layout(20.0).rule.size.width, RULE_MIN_WIDTH);
    assert_eq!(layout(-5.0).rule.size.width, RULE_MIN_WIDTH);
  }

  #[test]
  fn dates() {
    assert_eq!(format_date(0, 0), "1970-01-01 00:00");
    // a sample page created on 16 Sep 2025, 10:50 CEST
    assert_eq!(format_date(1_758_012_645_000, 0), "2025-09-16 08:50");
    assert_eq!(format_date(951_782_400_000, 0), "2000-02-29 00:00");
    assert_eq!(format_date(-1, 0), "1969-12-31 23:59");
    // the same page in CEST (UTC+2), as OneNote shows it; offsets carry across midnight both ways
    assert_eq!(format_date(1_758_012_645_000, 120), "2025-09-16 10:50");
    assert_eq!(format_date(0, -90), "1969-12-31 22:30");
    assert_eq!(format_date(1_758_065_400_000, 60), "2025-09-17 00:30");
  }
}
