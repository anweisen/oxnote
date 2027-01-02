//! The words of a paragraph for a double press: the segments of Unicode's word rules (UAX #29). Umlauts, digits, an
//! apostrophe inside a word and an emoji of several code points stay whole. Han and Hiragana have no spaces to go by and
//! no dictionary is shipped for them: there every character is a word of its own.

use oxnote_core::Paragraph;
use unicode_segmentation::UnicodeSegmentation;

use crate::text;

/// The segment (from, to) that character `at` of `p` is in, the last one behind the end.
pub(crate) fn around(p: &Paragraph, at: usize) -> (usize, usize) {
  let breaks = |at| p.runs.iter().flat_map(|r| r.text.chars()).nth(at) == Some('\n');
  let at = at.min(text::len(p));
  if breaks(at) || at == text::len(p) && at > 0 && breaks(at - 1) {
    // an empty line beside a soft break
    return (at, at);
  }
  // no word goes over a space: a long paragraph is only looked at from the one before to the one behind
  let (mut from, mut near) = (0, String::new());
  for (i, c) in p.runs.iter().flat_map(|r| r.text.chars()).enumerate() {
    let space = c.is_whitespace();
    // a row of spaces is one segment, within its line
    if c == '\n' || near.ends_with(|last: char| last == '\n' || last.is_whitespace() != space) {
      if i > at {
        break;
      }
      (from, near) = (i, String::new());
    }
    near.push(c);
  }
  let mut start = from;
  let mut last = (from, from);
  for s in near.split_word_bounds() {
    last = (start, start + s.chars().count());
    if at < last.1 {
      break;
    }
    start = last.1;
  }
  last
}

#[cfg(test)]
mod tests {
  use super::*;
  use oxnote_core::TextRun;

  fn word(runs: &[&str], at: usize) -> String {
    let p = Paragraph {
      runs: runs
        .iter()
        .map(|t| TextRun {
          text: t.to_string(),
          style: Default::default(),
          link: None,
        })
        .collect(),
      ..Default::default()
    };
    let (a, b) = around(&p, at);
    crate::text::slice(&p, a, b)
  }

  #[test]
  fn words_end_where_a_reader_ends_them() {
    for (text, at, expected) in [
      ("hello world", 0, "hello"),
      ("hello world", 4, "hello"),
      ("hello world", 5, " "),
      ("hello world", 6, "world"),
      ("hello world", 99, "world"),
      ("a   b", 2, "   "),
      ("Grüße über Öl", 3, "Grüße"),
      ("Grüße über Öl", 7, "über"),
      // u and a combining diaeresis
      ("u\u{308}ber uns", 2, "u\u{308}ber"),
      ("costs 3.14 today", 7, "3.14"),
      ("in 2027-01-01", 4, "2027"),
      ("don't stop", 3, "don't"),
      ("don\u{2019}t stop", 1, "don\u{2019}t"),
      ("snake_case x", 7, "snake_case"),
      ("end. Next", 3, "."),
      ("(see) it", 1, "see"),
      ("ok 👩‍👩‍👧 x", 5, "👩‍👩‍👧"),
      ("ok👍🏽x", 3, "👍🏽"),
      ("漢字かな", 1, "字"),
      ("カタカナ語", 1, "カタカナ"),
      ("한국어 문장", 1, "한국어"),
      ("", 0, ""),
      ("one\n\ntwo", 2, "one"),
      ("one\n\ntwo", 4, ""),
      ("one\n", 4, ""),
      ("one \n two", 3, " "),
      ("one \n two", 5, " "),
    ] {
      assert_eq!(word(&[text], at), expected, "{text} at {at}");
    }
  }

  #[test]
  fn a_change_of_style_ends_no_word() {
    assert_eq!(word(&["one he", "ll", "o two"], 7), "hello");
  }
}
