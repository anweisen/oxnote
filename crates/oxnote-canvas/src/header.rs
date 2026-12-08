//! The page header OneNote draws above the content: the page title, a thin rule under it and the created date with
//! the time set apart.
//!
//! Positions are in page points, measured at 100 % on a OneNote page whose title uses the PageTitle QuickStyle (title at
//! the default offset, the 0.5 in left margin of a default outline). Text is placed by its baseline, so the installed
//! font and the bundled fallback sit on the same line. Imported content already sits below this area, so the header
//! never moves blocks.

use oxnote_core::{Color, Point, Rect};

/// Left edge of the title text: OneNote's default outline margin of 0.5 in.
pub const LEFT: f32 = 36.0;
pub const TITLE_BASELINE: f32 = 35.6;
/// OneNote's PageTitle style: 20 pt Calibri Light.
pub const TITLE_SIZE: f32 = 20.0;
pub const TITLE_FONT: &str = "Calibri Light";
/// Top of the rule under the title.
pub const RULE_Y: f32 = 43.5;
/// 1 px at 100 % zoom.
pub const RULE_HEIGHT: f32 = 0.75;
/// The rule starts this far left of the title text and ends this far right of it.
pub const RULE_LEAD: f32 = 9.0;
pub const RULE_TAIL: f32 = 43.5;
pub const RULE_MIN_WIDTH: f32 = 216.0;
pub const DATE_LEFT: f32 = 36.75;
pub const DATE_BASELINE: f32 = RULE_Y + 10.9;
pub const DATE_SIZE: f32 = 9.0;
pub const DATE_FONT: &str = "Segoe UI";
/// The time starts this far after the end of the date.
pub const TIME_GAP: f32 = 25.0;

pub const TITLE_COLOR: Color = Color::rgb(0, 0, 0);
pub const RULE_COLOR: Color = Color::rgb(138, 136, 134);
pub const DATE_COLOR: Color = Color::rgb(118, 118, 118);

/// A page's created time as the header shows it: the long date and the time, drawn apart.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeaderDate {
  pub date: String,
  pub time: String,
}

/// Formats a created time (Unix ms) for the header; hosts pass one that follows the user's locale and time zone.
pub type HeaderDateFormat = fn(created_ms: i64) -> HeaderDate;

/// A laid-out line of header text: its width and the distance from its box top to its baseline.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Line {
  pub width: f32,
  pub baseline: f32,
}

/// Where the header's parts go (text positions are box tops).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeaderLayout {
  pub title: Point,
  pub rule: Rect,
}

pub fn layout(title: Line) -> HeaderLayout {
  let width = (title.width.max(0.0) + RULE_LEAD + RULE_TAIL).max(RULE_MIN_WIDTH);
  HeaderLayout {
    title: Point::new(LEFT, TITLE_BASELINE - title.baseline),
    rule: Rect::new(LEFT - RULE_LEAD, RULE_Y, width, RULE_HEIGHT),
  }
}

/// Box tops of the date and the time, whose line is `time_baseline` from its top to its baseline.
pub fn date_layout(date: Line, time_baseline: f32) -> (Point, Point) {
  (
    Point::new(DATE_LEFT, DATE_BASELINE - date.baseline),
    Point::new(
      DATE_LEFT + date.width.max(0.0) + TIME_GAP,
      DATE_BASELINE - time_baseline,
    ),
  )
}

const WEEKDAYS: [&str; 7] = [
  "Monday",
  "Tuesday",
  "Wednesday",
  "Thursday",
  "Friday",
  "Saturday",
  "Sunday",
];
const MONTHS: [&str; 12] = [
  "January",
  "February",
  "March",
  "April",
  "May",
  "June",
  "July",
  "August",
  "September",
  "October",
  "November",
  "December",
];

/// English long date and 24-hour time in UTC ("Tuesday, 16 September 2025", "14:05"): hosts without a locale source
/// (Linux, macOS, `oxnote render`) and the golden tests.
pub fn format_header_date(created_ms: i64) -> HeaderDate {
  let secs = created_ms.div_euclid(1000);
  let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
  let (y, m, d) = civil_from_days(days);
  // 1970-01-01 was a Thursday
  let weekday = WEEKDAYS[(days + 3).rem_euclid(7) as usize];
  HeaderDate {
    date: format!("{weekday}, {d} {} {y}", MONTHS[m as usize - 1]),
    time: format!("{:02}:{:02}", rem / 3600, rem % 3600 / 60),
  }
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

  fn line(width: f32, baseline: f32) -> Line {
    Line { width, baseline }
  }

  #[test]
  fn layout_positions() {
    let l = layout(line(270.0, 20.0));
    // the title's baseline lands on OneNote's whatever the font's ascent
    assert_eq!(l.title.x, 36.0);
    assert!((l.title.y + 20.0 - 35.6).abs() < 1e-4);
    assert_eq!(layout(line(270.0, 24.0)).title.y + 24.0, l.title.y + 20.0);
    // measured on OneNote: the rule runs from 9 pt left of the title to 43.5 pt past its end
    assert_eq!(l.rule, Rect::new(27.0, 43.5, 322.5, 0.75));
  }

  #[test]
  fn short_title_gets_the_minimum_rule() {
    assert_eq!(layout(line(20.0, 20.0)).rule.size.width, RULE_MIN_WIDTH);
    assert_eq!(layout(line(-5.0, 20.0)).rule.size.width, RULE_MIN_WIDTH);
  }

  #[test]
  fn date_baseline_under_the_rule_and_time_set_apart() {
    let (date, time) = date_layout(line(120.0, 10.0), 10.0);
    assert_eq!(date.x, 36.75);
    assert!((date.y + 10.0 - (43.5 + 10.9)).abs() < 1e-4);
    assert_eq!(time, Point::new(36.75 + 120.0 + 25.0, date.y));
    assert!(date.y > RULE_Y, "the date line starts below the rule");
  }

  fn english(ms: i64) -> (String, String) {
    let d = format_header_date(ms);
    (d.date, d.time)
  }

  #[test]
  fn english_long_dates() {
    // a sample page created on 16 Sep 2025, 08:50 UTC
    assert_eq!(
      english(1_758_012_645_000),
      ("Tuesday, 16 September 2025".into(), "08:50".into())
    );
    assert_eq!(english(0), ("Thursday, 1 January 1970".into(), "00:00".into()));
    assert_eq!(english(-1), ("Wednesday, 31 December 1969".into(), "23:59".into()));
    assert_eq!(
      english(951_782_400_000),
      ("Tuesday, 29 February 2000".into(), "00:00".into())
    );
    // the last millisecond of year 9999
    assert_eq!(
      english(253_402_300_799_999),
      ("Friday, 31 December 9999".into(), "23:59".into())
    );
    assert_eq!(english(1_758_031_500_000).1, "14:05");
  }
}
