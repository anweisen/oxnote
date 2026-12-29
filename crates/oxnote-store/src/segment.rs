//! Parsing one log segment (JSON Lines), tolerant of a tail that is still being synced.
#![cfg_attr(
  not(test),
  deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)
)]

use std::collections::BTreeMap;

use serde::Deserialize;
use serde::de::IgnoredAny;
use uuid::Uuid;

use oxnote_core::ContentHash;

use crate::op::{Envelope, Missing};

/// Segment number of a file in a device's log folder. Sync clients keep the eight digits and the extension when they
/// put a second version beside a segment (`00000003 (1).jsonl`, `00000003-LAPTOP.jsonl`), so any such name is one to
/// read; only the plain name is ever written.
pub(crate) fn segment_number(name: &str) -> Option<u32> {
  let digits = name.strip_suffix(".jsonl")?.get(..8)?;
  digits
    .bytes()
    .all(|b| b.is_ascii_digit())
    .then(|| digits.parse().ok())
    .flatten()
}

/// The device a folder in `log/` belongs to: named by its id, or a copy of such a folder (`<id> (1)`).
pub(crate) fn folder_device(name: &str) -> Option<Uuid> {
  let id = name.get(..36)?;
  Uuid::parse_str(id).ok().filter(|u| u.to_string() == id)
}

/// The last byte of a line that was cut off and does not count (CAN): JSON never holds it as it is.
pub(crate) const VOID: u8 = 0x18;

/// Whether `line`, with or without its end, is one that a later append made void.
pub(crate) fn is_void(line: &[u8]) -> bool {
  let line = line.strip_suffix(b"\n").unwrap_or(line);
  line.strip_suffix(b"\r").unwrap_or(line).ends_with(&[VOID])
}

/// `log/<device>/...` -> the device, also for a copy of its folder.
pub(crate) fn device_of(path: &str) -> Option<Uuid> {
  folder_device(path.strip_prefix("log/")?.split('/').next()?)
}

pub(crate) fn segment_path(device: Uuid, n: u32) -> String {
  format!("log/{device}/{n:08}.jsonl")
}

/// For a copy of a segment, or a segment in a copy of a device folder: the path of the segment itself.
pub(crate) fn original_of(path: &str) -> Option<String> {
  let n = segment_number(path.rsplit('/').next()?)?;
  let original = segment_path(device_of(path)?, n);
  (original != path).then_some(original)
}

/// A line whose envelope parsed but whose operation did not (an unknown type from a newer version, or a bad
/// field): its `seq` still counts, the operation is skipped.
#[derive(Clone, Debug, PartialEq)]
pub struct SkippedOp {
  pub seq: u64,
  pub clock: u64,
  pub time: i64,
  pub seen: Option<BTreeMap<Uuid, u64>>,
  pub missing: Missing,
  pub line: usize,
  pub error: String,
  /// Hash of the line as JSON with sorted keys and no white space.
  pub hash: ContentHash,
}

/// The same for every way to write the JSON value of `line`.
fn json_hash(line: &[u8]) -> ContentHash {
  // sorted here: with the feature `preserve_order`, which GPUI turns on for Windows and macOS, a map keeps its order
  let canonical = serde_json::from_slice::<serde_json::Value>(line).and_then(|mut v| {
    v.sort_all_objects();
    serde_json::to_vec(&v)
  });
  canonical.map_or_else(|_| ContentHash::of(line), |c| ContentHash::of(&c))
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ParsedSegment {
  pub ops: Vec<Envelope>,
  pub skipped: Vec<SkippedOp>,
  /// Bytes up to the end of the last line that was taken; a later read continues here.
  pub consumed: usize,
  /// The rest after `consumed` is an unterminated or unreadable last line, probably still uploading.
  pub torn: bool,
  /// A line in the middle did not parse: the segment is broken from there on (1-based line number, error).
  pub broken: Option<(usize, String)>,
}

#[derive(Deserialize)]
struct RawEnvelope {
  seq: u64,
  clock: u64,
  time: i64,
  #[serde(default)]
  seen: Option<BTreeMap<Uuid, u64>>,
  #[serde(default)]
  missing: Missing,
  #[allow(dead_code)]
  op: IgnoredAny,
}

/// Parses `data`, the part of a segment after `first_line - 1` lines that were already read.
pub fn parse_segment(data: &[u8], first_line: usize) -> ParsedSegment {
  let mut out = ParsedSegment::default();
  let mut start = 0;
  let mut line_no = first_line;
  while let Some(rest) = data.get(start..).filter(|rest| !rest.is_empty()) {
    let Some(line) = rest.iter().position(|&b| b == b'\n').and_then(|len| rest.get(..len)) else {
      out.torn = true;
      break;
    };
    let end = start + line.len() + 1;
    let line_trimmed = line.strip_suffix(b"\r").unwrap_or(line);
    if is_void(line) || line_trimmed.iter().all(u8::is_ascii_whitespace) {
      start = end;
      out.consumed = end;
      line_no += 1;
      continue;
    }
    match serde_json::from_slice::<Envelope>(line_trimmed) {
      Ok(env) => out.ops.push(env),
      Err(op_error) => match serde_json::from_slice::<RawEnvelope>(line_trimmed) {
        Ok(raw) => out.skipped.push(SkippedOp {
          seq: raw.seq,
          clock: raw.clock,
          time: raw.time,
          seen: raw.seen,
          missing: raw.missing,
          line: line_no,
          error: op_error.to_string(),
          hash: json_hash(line_trimmed),
        }),
        Err(e) => {
          if end == data.len() {
            out.torn = true;
          } else {
            out.broken = Some((line_no, e.to_string()));
          }
          break;
        }
      },
    }
    start = end;
    out.consumed = end;
    line_no += 1;
  }
  out
}

#[cfg(test)]
mod tests {
  use super::*;

  const A: &str =
    r#"{"seq":1,"clock":1,"time":0,"op":{"type":"delete_page","id":"00000000-0000-0000-0000-000000000001"}}"#;
  const B: &str =
    r#"{"seq":2,"clock":5,"time":0,"op":{"type":"delete_page","id":"00000000-0000-0000-0000-000000000002"}}"#;

  #[test]
  fn complete_lines() {
    let data = format!("{A}\n\n{B}\n");
    let p = parse_segment(data.as_bytes(), 1);
    assert_eq!(p.ops.len(), 2);
    assert_eq!(p.consumed, data.len());
    assert!(!p.torn && p.broken.is_none());
  }

  #[test]
  fn torn_tail_is_not_consumed() {
    let data = format!("{A}\n{}", &B[..30]);
    let p = parse_segment(data.as_bytes(), 1);
    assert_eq!(p.ops.len(), 1);
    assert_eq!(p.consumed, A.len() + 1);
    assert!(p.torn);
    // a complete but unreadable last line is treated the same (zero-filled upload)
    let data = format!("{A}\n\0\0\0\n");
    let p = parse_segment(data.as_bytes(), 1);
    assert_eq!((p.ops.len(), p.consumed, p.torn), (1, A.len() + 1, true));
  }

  #[test]
  fn every_truncation_and_corruption_is_reported_not_a_panic() {
    let good = format!("{A}\r\n\n{B}\n");
    for cut in 0..=good.len() {
      let p = parse_segment(&good.as_bytes()[..cut], 1);
      assert!(p.consumed <= cut, "cut {cut}");
      assert_eq!(p.torn, p.consumed < cut, "cut {cut}");
    }
    for bad in [
      &b"\xff\xfe\n"[..],
      b"\n\n\n",
      b"\r",
      b"{\"seq\":1}\n",
      b"[1,2]\nx\n",
      &[0x80; 64],
    ] {
      let mut data = format!("{A}\n").into_bytes();
      data.extend_from_slice(bad);
      let p = parse_segment(&data, 1);
      assert_eq!(p.ops.len(), 1);
      assert!(p.consumed <= data.len());
    }
  }

  #[test]
  fn bad_line_in_the_middle_breaks_the_segment() {
    let data = format!("{A}\nnot json\n{B}\n");
    let p = parse_segment(data.as_bytes(), 1);
    assert_eq!(p.ops.len(), 1);
    assert_eq!(p.broken.as_ref().map(|b| b.0), Some(2));
    assert!(!p.torn);
  }

  #[test]
  fn unknown_op_is_skipped_but_counted() {
    let data = format!(
      "{A}\n{}\n{B}\n",
      r#"{"seq":7,"clock":3,"time":0,"op":{"type":"teleport"}}"#
    );
    let p = parse_segment(data.as_bytes(), 10);
    assert_eq!(p.ops.len(), 2);
    assert_eq!(p.skipped.len(), 1);
    assert_eq!((p.skipped[0].seq, p.skipped[0].line), (7, 11));
    assert_eq!(p.consumed, data.len());
  }

  #[test]
  fn copy_names() {
    for name in [
      "00000003.jsonl",
      "00000003 (1).jsonl",
      "00000003-LAPTOP.jsonl",
      "00000003.sync-conflict-20261222-101010-ABCDEFG.jsonl",
      "00000003 (Zo\u{eb}'s conflicted copy 2026-12-22).jsonl",
    ] {
      assert_eq!(segment_number(name), Some(3), "{name}");
    }
    for name in [
      "",
      ".jsonl",
      "0000003.jsonl",
      ".00000003.jsonl",
      "00000003.jsonl.tmp",
      "000000\u{eb}3.jsonl",
    ] {
      assert_eq!(segment_number(name), None, "{name}");
    }
    let id = Uuid::from_u128(0xabc);
    let plain = format!("log/{id}/00000003.jsonl");
    assert_eq!(original_of(&plain), None);
    assert_eq!(
      original_of(&format!("log/{id}/00000003 (1).jsonl")),
      Some(plain.clone())
    );
    assert_eq!(original_of(&format!("log/{id}-LAPTOP/00000003.jsonl")), Some(plain));
    assert_eq!(folder_device(&id.to_string().to_uppercase()), None);
    assert_eq!(folder_device("notes"), None);
  }

  #[test]
  fn a_void_line_is_read_over() {
    let half = &A[..A.len() / 2];
    // cut off anywhere, also just before its end, and voided more than once
    for void in [
      half,
      A,
      "",
      &format!("{half}\u{18}"),
      "\0\0",
      &format!("{half}\u{18}\r"),
    ] {
      let data = format!("{void}\u{18}\n{A}\n{void}\u{18}\n{void}\u{18}\r\n{B}\n{void}\u{18}\n");
      let p = parse_segment(data.as_bytes(), 1);
      let seqs: Vec<u64> = p.ops.iter().map(|o| o.seq).collect();
      assert_eq!((seqs, p.consumed), (vec![1, 2], data.len()), "{void:?}");
      assert!(!p.torn && p.broken.is_none() && p.skipped.is_empty(), "{void:?}");
      let p = parse_segment(&data.as_bytes()[..data.len() - 1], 1);
      assert!(p.torn && p.ops.len() == 2);
    }
    // raw it is in no valid line, and escaped it is no void
    let title = r#"{"seq":1,"clock":1,"time":0,"op":{"type":"set_notebook","name":"\u0018"}}"#;
    assert_eq!(parse_segment(format!("{title}\n").as_bytes(), 1).ops.len(), 1);
    let raw = format!("{}\n{B}\n", title.replace("\\u0018", "\u{18}"));
    assert!(parse_segment(raw.as_bytes(), 1).broken.is_some());
  }

  #[test]
  fn crlf_lines() {
    let data = format!("{A}\r\n{B}\r\n");
    assert_eq!(parse_segment(data.as_bytes(), 1).ops.len(), 2);
  }
}
