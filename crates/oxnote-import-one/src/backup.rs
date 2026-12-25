//! OneNote local backup folder detection, filename date parsing, and section revision comparison.
//!
//! OneNote Desktop writes local backups without a `.onetoc2` table of contents, naming each copy
//! `<Section Name> (<LocalizedPrefix> <ShortDate>).one` (e.g. `Notes (On 2025-11-01).one`,
//! `Notizen (Am 01.11.2025).one`, `Notes (Le 01-11-2025).one`, `Lab (On 11-1-2025).one`).
//!
//! Parsing is deliberately conservative: a file is treated as a dated backup copy only when its stem ends with
//! ` (<prefix> <date>)` for a known OneNote locale prefix and a valid 3-part calendar date with a 4-digit year,
//! leaving normal section names containing parentheses (such as `Notes (2025).one` or `Lecture (1).one`) untouched.

use std::fmt;
use std::str::FromStr;

use onenote_parser::contents::{Content, Ink, OutlineElement, OutlineItem};
use onenote_parser::page::PageContent;
use onenote_parser::section::Section as OneSection;

const MIN_YEAR: u16 = 1900;
const MAX_YEAR: u16 = 2999;

/// Calendar date `YYYY-MM-DD`, used to select a backup copy (`--backup-date`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BackupDate {
  pub year: u16,
  pub month: u8,
  pub day: u8,
}

impl BackupDate {
  /// Constructs a validated calendar date (`1900..=2999`).
  pub fn new(year: u16, month: u8, day: u8) -> Option<Self> {
    if !(MIN_YEAR..=MAX_YEAR).contains(&year) || !(1..=12).contains(&month) {
      return None;
    }
    if day < 1 || day > days_in_month(year, month) {
      return None;
    }
    Some(Self { year, month, day })
  }
}

impl fmt::Display for BackupDate {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
  }
}

/// Error returned when parsing a `--backup-date` value fails.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("invalid backup date {input:?} (expected YYYY-MM-DD)")]
pub struct ParseBackupDateError {
  input: String,
}

impl FromStr for BackupDate {
  type Err = ParseBackupDateError;

  fn from_str(s: &str) -> Result<Self, Self::Err> {
    let err = || ParseBackupDateError { input: s.to_string() };
    let mut parts = s.split('-');
    let (Some(y), Some(m), Some(d), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
      return Err(err());
    };
    if y.len() != 4 || m.len() != 2 || d.len() != 2 {
      return Err(err());
    }
    let year = parse_ascii_u16(y).ok_or_else(err)?;
    let month = parse_ascii_u8(m).ok_or_else(err)?;
    let day = parse_ascii_u8(d).ok_or_else(err)?;
    BackupDate::new(year, month, day).ok_or_else(err)
  }
}

/// Day/month ordering inferred from unambiguous dates in the same backup folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DateOrder {
  Dmy,
  Mdy,
}

/// Date parsed from a OneNote backup filename suffix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParsedDate {
  /// Unambiguous date (`YYYY-MM-DD`, `YYYY.MM.DD`, dot-separated `DD.MM.YYYY`, or dash-separated where one side
  /// exceeds 12 or both sides are equal).
  Exact(BackupDate),
  /// Dash-separated `XX-YY-YYYY` where both `XX` and `YY` are in `1..=12` and differ.
  Ambiguous {
    dmy: BackupDate,
    mdy: BackupDate,
    default_mdy: bool,
  },
}

impl ParsedDate {
  pub(crate) fn resolve(self, order: Option<DateOrder>) -> BackupDate {
    match self {
      Self::Exact(d) => d,
      Self::Ambiguous { dmy, mdy, default_mdy } => match order {
        Some(DateOrder::Dmy) => dmy,
        Some(DateOrder::Mdy) => mdy,
        None if default_mdy => mdy,
        None => dmy,
      },
    }
  }
}

/// Result of parsing a `.one` file stem as a OneNote dated backup copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedBackupName {
  /// Section name with the trailing ` (<prefix> <date>)` backup suffix removed.
  pub base_name: String,
  /// Date parsed from the suffix.
  pub date: ParsedDate,
  pub(crate) prefix: String,
  /// Ordering implied when a dash-separated `XX-YY-YYYY` date had one component > 12.
  pub(crate) implied_order: Option<DateOrder>,
}

/// Parses a `.one` file stem (without `.one`) if it matches OneNote's dated backup convention
/// `<base> (<prefix> <date>)`.
///
/// Returns `None` for normal section names, including names with parentheses like `Math (2025)` or `Lecture (1)`.
pub fn parse_backup_stem(stem: &str) -> Option<ParsedBackupName> {
  let without_close = stem.strip_suffix(')')?;
  let (base, inner) = without_close.rsplit_once(" (")?;
  if base.trim().is_empty() || inner.contains(['(', ')']) {
    return None;
  }
  let (prefix_raw, date_raw) = inner.rsplit_once(' ')?;
  let default_mdy = prefix_default_mdy(prefix_raw)?;
  let (date, implied_order) = parse_date_component(date_raw, default_mdy)?;
  Some(ParsedBackupName {
    base_name: base.to_string(),
    prefix: prefix_raw.to_lowercase(),
    date,
    implied_order,
  })
}

/// Infers a consistent DMY vs MDY ordering across a slice of parsed backup names in one folder.
/// Returns `None` when all dates are ambiguous/ISO or when files disagree.
pub(crate) fn infer_date_order<'a>(items: impl IntoIterator<Item = &'a ParsedBackupName>) -> Option<DateOrder> {
  let mut inferred = None;
  for item in items {
    let Some(order) = item.implied_order else { continue };
    match inferred {
      None => inferred = Some(order),
      Some(prev) if prev == order => {}
      Some(_) => return None,
    }
  }
  inferred
}

/// Returns `Some(default_mdy)` if `prefix` is a known OneNote localized backup date preposition.
fn prefix_default_mdy(prefix: &str) -> Option<bool> {
  if prefix.is_empty() || prefix != prefix.trim() {
    return None;
  }
  match prefix.to_lowercase().as_str() {
    // English (US uses M-D-YYYY; UK/AU/CA use D-M-YYYY or YYYY-MM-DD, disambiguated by folder inference).
    "on" => Some(true),
    // German, French, Spanish/Catalan, Italian, Portuguese, Dutch, Nordic, Polish, Czech, Slovak,
    // South Slavic, Romanian, Russian, Ukrainian, Greek, Finnish, Turkish, CJK.
    "am" | "le" | "el" | "il" | "em" | "op" | "den" | "på" | "dnia" | "w dniu" | "dne" | "dňa" | "dana" | "pe"
    | "la" | "от" | "на" | "від" | "στις" | "pvm" | "tarih" | "tarihinde" | "日付" | "于" | "於" => {
      Some(false)
    }
    _ => None,
  }
}

fn parse_date_component(s: &str, default_mdy: bool) -> Option<(ParsedDate, Option<DateOrder>)> {
  let (sep, trimmed) = if s.contains('-') && !s.contains('.') {
    ('-', s)
  } else if s.contains('.') && !s.contains('-') {
    // Some locales (e.g. Czech/Hungarian) include a trailing dot in Windows short dates.
    ('.', s.strip_suffix('.').unwrap_or(s))
  } else {
    return None;
  };

  let mut parts = trimmed.split(sep);
  let (Some(a), Some(b), Some(c), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
    return None;
  };

  // YYYY-MM-DD / YYYY-M-D / YYYY.MM.DD / YYYY.M.D
  if a.len() == 4 && (1..=2).contains(&b.len()) && (1..=2).contains(&c.len()) {
    let year = parse_ascii_u16(a)?;
    let month = parse_ascii_u8(b)?;
    let day = parse_ascii_u8(c)?;
    let date = BackupDate::new(year, month, day)?;
    return Some((ParsedDate::Exact(date), None));
  }

  // DD.MM.YYYY / D.M.YYYY / MM-DD-YYYY / M-D-YYYY / DD-MM-YYYY / D-M-YYYY
  if (1..=2).contains(&a.len()) && (1..=2).contains(&b.len()) && c.len() == 4 {
    let first = parse_ascii_u8(a)?;
    let second = parse_ascii_u8(b)?;
    let year = parse_ascii_u16(c)?;
    let as_dmy = BackupDate::new(year, second, first);
    let as_mdy = BackupDate::new(year, first, second);

    if sep == '.' {
      if let Some(d) = as_dmy {
        return Some((ParsedDate::Exact(d), None));
      }
      if let Some(m) = as_mdy {
        return Some((ParsedDate::Exact(m), None));
      }
      return None;
    }

    return match (as_dmy, as_mdy) {
      (Some(d), None) => Some((ParsedDate::Exact(d), Some(DateOrder::Dmy))),
      (None, Some(m)) => Some((ParsedDate::Exact(m), Some(DateOrder::Mdy))),
      (Some(d), Some(m)) if d == m => Some((ParsedDate::Exact(d), None)),
      (Some(dmy), Some(mdy)) => Some((ParsedDate::Ambiguous { dmy, mdy, default_mdy }, None)),
      (None, None) => None,
    };
  }

  None
}

fn parse_ascii_u16(s: &str) -> Option<u16> {
  if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
    return None;
  }
  s.parse().ok()
}

fn parse_ascii_u8(s: &str) -> Option<u8> {
  if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
    return None;
  }
  s.parse().ok()
}

fn is_leap_year(year: u16) -> bool {
  (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400)
}

fn days_in_month(year: u16, month: u8) -> u8 {
  match month {
    1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
    4 | 6 | 9 | 11 => 30,
    2 if is_leap_year(year) => 29,
    2 => 28,
    _ => 0,
  }
}

/// Content-based revision fingerprint of a parsed OneNote section.
///
/// Compared directly on `onenote_parser`'s output before converting assets/PDFs so discarded backup copies
/// never write into the asset sink.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct SectionRevision {
  /// Page last-modified timestamps sorted descending (newest page first).
  updated_desc: Vec<i128>,
  /// Page creation timestamps sorted descending.
  created_desc: Vec<i128>,
  /// Total number of pages in the section.
  page_count: usize,
  /// Total content items (blocks, outline items, ink strokes) across all pages.
  content_count: usize,
}

impl SectionRevision {
  pub(crate) fn of(section: &OneSection) -> Self {
    let mut updated_desc = Vec::new();
    let mut created_desc = Vec::new();
    let mut content_count = 0usize;

    for series in section.page_series() {
      for page in series.pages() {
        updated_desc.push(page.updated_time().unix_timestamp_nanos());
        created_desc.push(page.created_time().unix_timestamp_nanos());
        for content in page.contents() {
          content_count = content_count.saturating_add(1);
          match content {
            PageContent::Outline(o) => {
              content_count = content_count.saturating_add(outline_items_count(o.items()));
            }
            PageContent::Ink(ink) => {
              content_count = content_count.saturating_add(ink_stroke_count(ink));
            }
            PageContent::Image(_) | PageContent::EmbeddedFile(_) | PageContent::Unknown => {}
          }
        }
      }
    }

    updated_desc.sort_unstable_by(|a, b| b.cmp(a));
    created_desc.sort_unstable_by(|a, b| b.cmp(a));
    let page_count = updated_desc.len();
    Self {
      updated_desc,
      created_desc,
      page_count,
      content_count,
    }
  }
}

fn outline_items_count(items: &[OutlineItem]) -> usize {
  let mut total = 0usize;
  for item in items {
    total = total.saturating_add(1);
    match item {
      OutlineItem::Element(el) => total = total.saturating_add(element_count(el)),
      OutlineItem::Group(g) => total = total.saturating_add(outline_items_count(g.outlines())),
    }
  }
  total
}

fn element_count(el: &OutlineElement) -> usize {
  let mut total = el.contents().len();
  for content in el.contents() {
    if let Content::Ink(ink) = content {
      total = total.saturating_add(ink_stroke_count(ink));
    }
  }
  total.saturating_add(outline_items_count(el.children()))
}

fn ink_stroke_count(ink: &Ink) -> usize {
  let mut total = ink.ink_strokes().len();
  for child in ink.child_groups() {
    total = total.saturating_add(ink_stroke_count(child));
  }
  total
}

#[cfg(test)]
mod tests {
  use super::*;

  fn d(year: u16, month: u8, day: u8) -> BackupDate {
    BackupDate::new(year, month, day).unwrap()
  }

  #[test]
  fn parses_common_onenote_backup_locales_and_date_formats() {
    let iso = parse_backup_stem("Section Name (On 2025-11-01)").unwrap();
    assert_eq!(iso.base_name, "Section Name");
    assert_eq!(iso.date, ParsedDate::Exact(d(2025, 11, 1)));

    let de = parse_backup_stem("Notizen (Am 01.11.2025)").unwrap();
    assert_eq!(de.base_name, "Notizen");
    assert_eq!(de.date, ParsedDate::Exact(d(2025, 11, 1)));

    let de_short = parse_backup_stem("Notizen (Am 1.2.2025)").unwrap();
    assert_eq!(de_short.base_name, "Notizen");
    assert_eq!(de_short.date, ParsedDate::Exact(d(2025, 2, 1)));

    let fr = parse_backup_stem("Notes (Le 01-11-2025)").unwrap();
    assert_eq!(fr.base_name, "Notes");
    assert_eq!(fr.date.resolve(None), d(2025, 11, 1));

    let es = parse_backup_stem("Notas (El 15-11-2025)").unwrap();
    assert_eq!(es.base_name, "Notas");
    assert_eq!(es.date, ParsedDate::Exact(d(2025, 11, 15)));
    assert_eq!(es.implied_order, Some(DateOrder::Dmy));

    let us_ambig = parse_backup_stem("Notes (On 11-1-2025)").unwrap();
    assert_eq!(us_ambig.date.resolve(None), d(2025, 11, 1));
    assert_eq!(us_ambig.date.resolve(Some(DateOrder::Dmy)), d(2025, 1, 11));

    let us_exact = parse_backup_stem("Notes (On 11-25-2025)").unwrap();
    assert_eq!(us_exact.date, ParsedDate::Exact(d(2025, 11, 25)));
    assert_eq!(us_exact.implied_order, Some(DateOrder::Mdy));

    let pl = parse_backup_stem("Notatki (W dniu 01.11.2025)").unwrap();
    assert_eq!(pl.base_name, "Notatki");
    assert_eq!(pl.date, ParsedDate::Exact(d(2025, 11, 1)));

    let cz = parse_backup_stem("Poznamky (Dne 01.11.2025.)").unwrap();
    assert_eq!(cz.base_name, "Poznamky");
    assert_eq!(cz.date, ParsedDate::Exact(d(2025, 11, 1)));

    let nested = parse_backup_stem("Math (Algebra) (On 2025-11-01)").unwrap();
    assert_eq!(nested.base_name, "Math (Algebra)");
    assert_eq!(nested.date, ParsedDate::Exact(d(2025, 11, 1)));
  }

  #[test]
  fn rejects_non_backup_parentheses_and_invalid_dates() {
    for stem in [
      "Math (2025)",
      "Lecture (1)",
      "Notes (Fall 2025)",
      "Meeting (Draft 2025-11-01)",
      "Section (2025-11-01)",
      "Notes(On 2025-11-01)",
      " (On 2025-11-01)",
      "(On 2025-11-01)",
      "Notes (On 2025-13-01)",
      "Notes (On 2025-02-29)",
      "Notes (On 2025-11.01)",
      "Notes (On 11-1-25)",
      "Notes (On  2025-11-01)",
      "Notes (On 2025-11-01) (extra)",
      "Notes (On (2025-11-01))",
      "Notes (On 0000-01-01)",
      "Notes (On 1899-12-31)",
    ] {
      assert!(parse_backup_stem(stem).is_none(), "falsely parsed {stem:?}");
    }
    // Leap day IS accepted on a leap year.
    let leap = parse_backup_stem("Notes (On 2024-02-29)").unwrap();
    assert_eq!(leap.date, ParsedDate::Exact(d(2024, 2, 29)));
  }

  #[test]
  fn backup_date_from_str_and_display() {
    let parsed: BackupDate = "2025-11-01".parse().unwrap();
    assert_eq!(parsed, d(2025, 11, 1));
    assert_eq!(parsed.to_string(), "2025-11-01");
    for bad in ["2025-1-1", "01-11-2025", "2025-02-29", "2025-13-01", "not-a-date", ""] {
      assert!(bad.parse::<BackupDate>().is_err(), "{bad:?} should fail");
    }
  }

  #[test]
  fn infers_folder_date_order_when_unambiguous() {
    let a = parse_backup_stem("A (On 01-11-2025)").unwrap();
    let b = parse_backup_stem("B (On 15-11-2025)").unwrap();
    assert_eq!(infer_date_order([&a, &b]), Some(DateOrder::Dmy));
    assert_eq!(a.date.resolve(Some(DateOrder::Dmy)), d(2025, 11, 1));

    let c = parse_backup_stem("C (On 11-15-2025)").unwrap();
    assert_eq!(infer_date_order([&a, &c]), Some(DateOrder::Mdy));
    assert_eq!(infer_date_order([&b, &c]), None);
  }
}
