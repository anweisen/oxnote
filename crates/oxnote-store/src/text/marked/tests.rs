use oxnote_core::{Alignment, Color, ListKind, ListMarker, NodeId, Paragraph, Tag, TextItem, TextRun, TextStyle};
use uuid::Uuid;

use super::diff::Budget;
use super::*;
use crate::text::testing::{Rng, id, is_linear, raw};

const TAIL: NodeId = NodeId(Uuid::from_u128(0x7461_696c_0000_0000_0000_0000_0000_0001));

fn rand_para(r: &mut Rng, ids: &[NodeId]) -> Paragraph {
  let texts = [
    "",
    "a",
    "bc",
    "hello\nworld",
    "e\u{301}",
    "e\u{300}",
    "\u{1f469}\u{200d}\u{1f4bb}",
    "\u{1f44d}\u{1f3fb}",
    "\u{1f1e9}\u{1f1ea}",
    "äöü😀",
    "x\u{1}y\u{6}z",
  ];
  let fonts = [None, Some("Noto Sans"), Some("Mono")];
  let colors = [None, Some(Color::rgb(200, 10, 20)), Some(Color::rgb(0, 128, 0))];
  let links = [None, Some("https://example.com")];
  let runs = (0..r.below(4))
    .map(|_| TextRun {
      text: texts[r.below(texts.len())].into(),
      style: TextStyle {
        bold: r.one_in(3),
        italic: r.one_in(4),
        underline: r.one_in(6),
        strikethrough: r.one_in(8),
        superscript: r.one_in(10),
        subscript: r.one_in(10),
        font: fonts[r.below(fonts.len())].map(str::to_string),
        size: r.one_in(5).then(|| [10.0, 14.5, 24.0][r.below(3)]),
        color: colors[r.below(colors.len())],
        highlight: r.one_in(6).then(|| Color::rgb(255, 255, 0)),
      },
      link: links[r.below(links.len())].map(str::to_string),
    })
    .collect();
  let list = match r.below(4) {
    0 => None,
    1 => Some(ListMarker {
      kind: ListKind::Bullet,
      format: None,
      start: None,
    }),
    2 => Some(ListMarker {
      kind: ListKind::Ordered,
      format: Some("1.".into()),
      start: Some(1 + r.below(5) as i32),
    }),
    _ => None,
  };
  let tags = match r.below(4) {
    0 => vec![],
    1 => vec![Tag {
      label: "todo".into(),
      checked: Some(r.one_in(2)),
    }],
    2 => vec![Tag {
      label: "star".into(),
      checked: None,
    }],
    _ => vec![
      Tag {
        label: "todo".into(),
        checked: Some(true),
      },
      Tag {
        label: "imp".into(),
        checked: None,
      },
    ],
  };
  Paragraph {
    id: ids[r.below(ids.len())],
    level: r.below(4) as u8,
    list,
    alignment: [Alignment::Left, Alignment::Center, Alignment::Right][r.below(3)],
    runs,
    tags,
  }
}

#[test]
fn id_encoding_is_canonical_and_bijective() {
  let samples = [
    Uuid::nil(),
    Uuid::max(),
    Uuid::from_u128(1),
    Uuid::from_u128(1u128 << 127),
    Uuid::from_u128((1u128 << 127) | (1u128 << 126)),
    Uuid::new_v4(),
  ];
  for u in samples {
    let mut s = String::new();
    put_id(&mut s, NodeId(u));
    assert_eq!(s.len(), ID_LEN);
    assert!(matches!(s.as_bytes()[0], b'A'..=b'D'), "{s}");
    assert_eq!(read_id(&s), Some(NodeId(u)));
  }
  // first digit > 3 ('E'..='_') carries excess top bits and must be rejected
  assert_eq!(read_id("EAAAAAAAAAAAAAAAAAAAAA"), None);
  assert_eq!(read_id("_AAAAAAAAAAAAAAAAAAAAA"), None);
  assert_eq!(read_id("AAAAAAAAAAAAAAAAAAAAA"), None);
  assert_eq!(read_id("AAAAAAAAAAAAAAAAAAAAAAA"), None);
}

#[test]
fn shown_ids_is_two_pass_and_never_steals_real_ids() {
  assert_eq!(shown_ids([1, 2, 3].map(id).into_iter()), None);
  // twin 2 must not steal 3 from the later paragraph
  let got = shown_ids([1, 2, 2, 3].map(id).into_iter()).unwrap();
  assert_eq!(got[0], id(1));
  assert_eq!(got[1], id(2));
  assert_eq!(got[3], id(3));
  assert_ne!(got[2], id(2));
  assert_ne!(got[2], id(3));
  let unique: HashSet<_> = got.iter().copied().collect();
  assert_eq!(unique.len(), 4);
}

#[test]
fn malformed_values_are_skipped_without_resetting_active_state() {
  let s = raw("[1]{level:2}{level:\"bad\"}^{font:\"Arial\"}a{font:123}b{font}{bold:true}c{bold:123}d|");
  let (_, items) = read(&s, TAIL);
  let TextItem::Paragraph(p) = &items[0] else { panic!() };
  assert_eq!(p.level, 2);
  assert_eq!(p.runs.len(), 2);
  assert_eq!(p.runs[0].text, "ab");
  assert_eq!(p.runs[0].style.font.as_deref(), Some("Arial"));
  assert_eq!(p.runs[1].text, "cd");
  assert_eq!(p.runs[1].style.font, None);
  assert!(p.runs[1].style.bold);
}

#[test]
fn unknown_marks_and_reserved_objects_survive_edits_elsewhere() {
  let obj = format!("{OBJECT}eq:{{\"tex\":\"x^2\"}}{END}");
  let s = format!("{}{obj}{}", raw("[1]^hello{future:42} "), raw("world|"));
  let (_, items) = read(&s, TAIL);
  let TextItem::Paragraph(mut p) = items[0].clone() else {
    panic!()
  };
  assert_eq!(p.plain_text(), "hello world");
  p.runs[0].text.push('!');
  let c = change(
    &s,
    Some(id(1)),
    &[TextItem::Paragraph(p)],
    TAIL,
    false,
    &mut Budget::new(),
  )
  .unwrap();
  assert_eq!(
    c.raw,
    format!("{}{obj}{}", raw("[1]^hello{future:42} "), raw("world!|"))
  );
}

#[test]
fn a_style_counts_without_a_body_before_it() {
  let s = raw("[1]{level:1}{bold:true}hi{bold}|");
  let (_, items) = read(&s, TAIL);
  let TextItem::Paragraph(p) = &items[0] else { panic!() };
  assert_eq!(p.id, id(1));
  assert_eq!(p.level, 1);
  assert_eq!(p.runs.len(), 1);
  assert_eq!(p.runs[0].text, "hi");
  assert!(p.runs[0].style.bold);
}

#[test]
fn replacing_a_paragraph_replaces_start_and_body_atomically() {
  let s = raw("[2]^hi|");
  let p3 = Paragraph {
    id: id(3),
    level: 1,
    runs: vec![TextRun::plain("hi")],
    ..Default::default()
  };
  let c = change(&s, None, &[TextItem::Paragraph(p3)], TAIL, false, &mut Budget::new()).unwrap();
  assert_eq!(c.raw, raw("[3]{level:1}^hi|"));
  // "hi" is untouched; START(2)+BODY were deleted and START(3)+level+BODY inserted together
  assert_eq!(c.edits.len(), 1);
  assert_eq!(c.edits[0].at, 0);
  assert_eq!(c.edits[0].remove, 24);
  assert_eq!(c.edits[0].insert, raw("[3]{level:1}^"));
}

#[test]
fn startless_paragraph_stays_startless_on_edits_and_keeps_text() {
  let s = "hello world";
  let (_, items) = read(s, TAIL);
  let TextItem::Paragraph(mut p) = items[0].clone() else {
    panic!()
  };
  assert_eq!(p.id, TAIL);
  p.runs[0].text.push('!');
  let c = change(
    s,
    Some(TAIL),
    &[TextItem::Paragraph(p)],
    TAIL,
    false,
    &mut Budget::new(),
  )
  .unwrap();
  assert_eq!(c.raw, "hello world!");
  assert_eq!(
    c.edits,
    vec![Edit {
      at: 11,
      remove: 0,
      insert: "!".into()
    }]
  );
  // Clearing all text of a startless paragraph writes START..FENCE so the empty paragraph exists
  let empty = Paragraph {
    id: TAIL,
    ..Default::default()
  };
  let c = change(
    s,
    Some(TAIL),
    &[TextItem::Paragraph(empty)],
    TAIL,
    false,
    &mut Budget::new(),
  )
  .unwrap();
  assert_eq!(c.pieces.len(), 1);
  assert!(c.pieces[0].started);
}

#[test]
fn malformed_start_is_stray_for_both_reader_and_writer() {
  // Both plain edit and style edit (which touches marks) must leave the text behind a stray `<` intact
  let s = raw("[1]^a|<hello world and some more text|");
  let (_, items) = read(&s, TAIL);
  assert_eq!(items.len(), 2);
  let TextItem::Paragraph(p0) = &items[0] else { panic!() };
  let TextItem::Paragraph(p1) = &items[1] else { panic!() };
  assert_eq!(p0.plain_text(), "a");
  assert_eq!(p1.plain_text(), "hello world and some more text");

  let mut bold_a = p0.clone();
  bold_a.runs[0].style.bold = true;
  let c = change(
    &s,
    Some(id(1)),
    &[TextItem::Paragraph(bold_a), TextItem::Paragraph(p1.clone())],
    TAIL,
    false,
    &mut Budget::new(),
  )
  .unwrap();
  assert!(c.raw.contains("hello world and some more text"), "{:?}", c.raw);
  assert!(c.items.len() == 2);
}

#[test]
fn diff_edges_do_not_cut_grapheme_clusters() {
  for (old, new) in [
    ("e\u{301}", "e\u{300}"),
    ("\u{1f469}\u{200d}\u{1f4bb}", "\u{1f469}\u{200d}\u{1f52c}"),
    ("\u{1f1e9}\u{1f1ea}", "\u{1f1e9}\u{1f1f0}"),
    ("\u{1f44d}\u{1f3fb}", "\u{1f44d}\u{1f3ff}"),
    ("a\u{fe0f}", "a\u{fe0e}"),
  ] {
    let (start, end) = diff::common(old, new);
    assert_eq!((start, end), (0, 0), "{old:?} vs {new:?}");
  }
  // 4-byte UTF-8 chars that share leading UTF-8 bytes
  let (start, end) = diff::common("😀", "😁");
  assert_eq!((start, end), (0, 0));
}

#[test]
fn control_chars_become_spaces_and_newlines_stay() {
  let p = Paragraph {
    id: id(1),
    runs: vec![TextRun::plain("a\u{1}b\u{2}c\u{3}d\u{4}e\u{5}f\u{6}g\nh")],
    ..Default::default()
  };
  let mut out = String::new();
  encode(&p, p.id, &mut out);
  let (_, items) = read(&out, TAIL);
  let TextItem::Paragraph(got) = &items[0] else { panic!() };
  assert_eq!(got.plain_text(), "a b c d e f g\nh");
}

#[test]
fn equal_text_produces_no_edits() {
  let p = Paragraph {
    id: id(1),
    level: 2,
    runs: vec![
      TextRun::plain("hello "),
      TextRun {
        text: "bold".into(),
        style: TextStyle {
          bold: true,
          ..Default::default()
        },
        link: Some("https://example.com".into()),
      },
    ],
    ..Default::default()
  };
  let mut s = String::new();
  encode(&p, p.id, &mut s);
  let c = change(
    &s,
    Some(p.id),
    &[TextItem::Paragraph(p)],
    TAIL,
    false,
    &mut Budget::new(),
  )
  .unwrap();
  assert!(c.edits.is_empty());
  assert_eq!(c.raw, s);
}

#[test]
fn ten_thousand_random_paragraph_pairs_roundtrip_cleanly() {
  let mut r = Rng(0x1234_5678_9abc_def0);
  let ids: Vec<NodeId> = (1..=6).map(id).collect();
  for round in 0..10_000 {
    let old_n = r.below(4);
    let new_n = r.below(4);
    let old_ps: Vec<Paragraph> = (0..old_n).map(|_| rand_para(&mut r, &ids)).collect();
    let new_ps: Vec<TextItem> = (0..new_n)
      .map(|_| TextItem::Paragraph(rand_para(&mut r, &ids)))
      .collect();
    let mut raw_old = String::new();
    for (i, p) in old_ps.iter().enumerate() {
      if i == 0 && r.one_in(8) && p.runs.iter().any(|run| !run.text.is_empty()) {
        // startless paragraph
        for run in &p.runs {
          put_text(&mut raw_old, &run.text);
        }
        if r.one_in(2) {
          raw_old.push(FENCE);
        }
      } else {
        encode(p, p.id, &mut raw_old);
        if r.one_in(10) && raw_old.ends_with(FENCE) {
          raw_old.pop();
        }
      }
    }
    if r.one_in(10) {
      // sprinkle an unknown mark or reserved object
      raw_old.push_str(&raw("{future:1}"));
      raw_old.push(OBJECT);
      raw_old.push_str("obj:{\"k\":1}");
      raw_old.push(END);
    }
    let (pieces_old, items_old) = read(&raw_old, TAIL);
    assert_eq!(pieces_old.len(), items_old.len(), "round {round}");
    assert_eq!(pieces(&raw_old, TAIL), pieces_old, "round {round}");

    let first = pieces_old
      .first()
      .and_then(|p| matches!(new_ps.first(), Some(TextItem::Paragraph(q)) if q.id == p.id).then_some(p.id));
    let fence = r.one_in(4);
    let c = change(&raw_old, first, &new_ps, TAIL, fence, &mut Budget::new()).unwrap();
    assert_eq!(c.items.len(), new_ps.len(), "round {round}");
    for (got, want) in c.items.iter().zip(&new_ps) {
      let (TextItem::Paragraph(g), TextItem::Paragraph(w)) = (got, want) else {
        panic!()
      };
      assert!(same(g, w), "round {round}: got {g:?}, want {w:?}");
    }
    if fence && !new_ps.is_empty() {
      assert!(c.raw.ends_with(FENCE), "round {round}: {:?}", c.raw);
    }
    let (rp, ri) = read(&c.raw, TAIL);
    assert_eq!(rp, c.pieces, "round {round}");
    assert_eq!(ri, c.items, "round {round}");
  }
}

#[test]
fn paste_over_many_styles_is_linear() {
  let time = |n: usize| {
    let mut s = raw("[1]^");
    for i in 0..n {
      s.push_str(&raw(if i % 2 == 0 { "{bold:true}ab" } else { "{bold}cd" }));
    }
    s.push(FENCE);
    let new = vec![TextItem::Paragraph(Paragraph {
      id: id(1),
      runs: vec![TextRun::plain("x".repeat(n * 100))],
      ..Default::default()
    })];
    let t = std::time::Instant::now();
    let c = change(&s, Some(id(1)), &new, TAIL, false, &mut Budget::new()).unwrap();
    assert_eq!(c.items.len(), 1);
    t.elapsed().as_secs_f64() * 1000.0
  };
  assert!(is_linear(250, time));
}

#[test]
fn a_boundary_is_where_a_paragraph_begins_whatever_is_before() {
  let at = |a: &str, b: &str| is_boundary(&(raw(a) + &raw(b)), raw(a).len());
  assert!(at("", "x"));
  assert!(at("", "{level:1}[1]^x|"));
  assert!(at("[1]^a", ""));
  assert!(at("[1]^a", "[2]^b|"));
  assert!(at("[1]^a|", "b|"));
  assert!(at("[1]^a|", "{level:1}b|"));
  assert!(!at("[1]^a", "b|"));
  assert!(!at("[1]^a", "<AB|"));
  // marks that no text follows count to the paragraph before
  assert!(!at("[1]^a|", "{level:1}[2]^b|"));
  assert!(!at("[1]^a|", "{level:1}"));
  assert!(!at("[1]^a|", "|x"));
}

/// Found by the fuzzer: an object that goes with the text around it does not hold the paragraph.
#[test]
fn a_paragraph_without_a_start_is_there_when_it_is_emptied() {
  let mut start = String::new();
  put_start(&mut start, &blank(TAIL), TAIL);
  let object = "\u{6}o:1\u{2}";
  for (old, new) in [
    (format!("a{object}b\u{5}"), start.clone() + "\u{5}"),
    (format!("{object}b\u{5}"), format!("{object}\u{5}")),
    ("ab\u{5}".into(), start.clone() + "\u{5}"),
  ] {
    let done = change(
      &old,
      Some(TAIL),
      &[TextItem::Paragraph(blank(TAIL))],
      TAIL,
      false,
      &mut Budget::new(),
    )
    .unwrap();
    assert_eq!(done.raw, new);
  }
  // Enter in front of it
  let (old, id) = (format!("a{object}"), NodeId(Uuid::from_u128(5)));
  let mut second = blank(id);
  second.runs.push(TextRun::plain("a"));
  let new = [blank(TAIL), second].map(TextItem::Paragraph);
  let done = change(&old, Some(TAIL), &new, TAIL, false, &mut Budget::new()).unwrap();
  let mut start_of_second = String::new();
  put_start(&mut start_of_second, &blank(id), id);
  assert_eq!(done.raw, format!("{start}\u{5}{start_of_second}{old}"));
}

#[test]
fn control_characters_are_found_wherever_they_are() {
  for len in 0..200 {
    let mut text = vec![b'a'; len];
    assert_eq!(plain_len(&text), len);
    for at in 0..len {
      for (byte, found) in [(0, len), (1, at), (6, at), (7, len), (0xff, len)] {
        text[at] = byte;
        assert_eq!(plain_len(&text), found, "{byte} at {at} of {len}");
      }
      text[at] = b'a';
    }
  }
}

/// As many ids in a row, each of them twice.
#[test]
fn repeated_ids_next_to_each_other_take_linear_time() {
  assert!(is_linear(500, |n| {
    let ids = (0..2 * n).map(|i| id(1 + i as u128 / 2));
    let t = std::time::Instant::now();
    let shown = shown_ids(ids.clone()).unwrap();
    let t = t.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(shown.iter().collect::<HashSet<_>>().len(), shown.len());
    assert!(shown.iter().zip(ids).step_by(2).all(|(shown, id)| *shown == id));
    t
  }));
}

/// Inputs that crashed the fuzz target, and those it starts from.
#[test]
fn fuzz_inputs_of_before_hold() {
  let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fuzz/regressions/marked_text");
  let inputs: Vec<_> = std::fs::read_dir(dir).unwrap().map(|f| f.unwrap().path()).collect();
  assert!(inputs.len() >= 6, "{inputs:?}");
  for input in inputs {
    println!("{}", input.display());
    fuzz_marked_text(&std::fs::read(input).unwrap());
  }
}

/// Paragraphs with their ids, and `|` between runs. Those with `*` before them are bold.
fn paragraphs(texts: &[(u128, &str)]) -> Vec<TextItem> {
  let run = |text: &str| {
    let mut run = TextRun::plain(text.trim_start_matches('*'));
    run.style.bold = text.starts_with('*');
    run
  };
  let paragraph = |(n, text): &(u128, &str)| {
    let mut p = blank(id(*n));
    p.runs = text.split('|').map(run).collect();
    TextItem::Paragraph(p)
  };
  texts.iter().map(paragraph).collect()
}

/// (M12-3) What an edit takes out and puts in is only what is another text or style then.
#[test]
fn only_what_changed_is_written() {
  let count = |s: &str| {
    Tokens::new(s)
      .filter(|t| t.kind == Kind::Text)
      .map(|t| t.text.len())
      .sum::<usize>()
  };
  type Texts<'a> = &'a [(u128, &'a str)];
  let cases: [(Texts, Texts, usize, usize); 9] = [
    // both ends
    (&[(1, "a middle of it b")], &[(1, "c middle of it d")], 2, 2),
    // another style over text that stays, with and without a change in it
    (&[(1, "a middle of it b")], &[(1, "a |*middle| of it b")], 0, 0),
    (&[(1, "a middle of it b")], &[(1, "c |*middle of it| d")], 2, 2),
    (&[(1, "a |*middle of it| b")], &[(1, "a middle of it d")], 1, 1),
    // split, joined, and both ends changed with that
    (&[(1, "a middle of it b")], &[(1, "a middle"), (2, " of it b")], 0, 0),
    (&[(1, "a middle"), (2, " of it b")], &[(1, "a middle of it b")], 0, 0),
    (&[(1, "a middle of it b")], &[(1, "c middle"), (2, " of it d")], 2, 2),
    (&[(1, "a middle"), (2, " of it b")], &[(1, "c middle of it d")], 2, 2),
    // a paragraph between the halves of another
    (
      &[(1, "one two three")],
      &[(1, "one two"), (2, "new"), (3, " three")],
      0,
      3,
    ),
  ];
  for (old, new, removed, inserted) in cases {
    let raw = old.iter().zip(paragraphs(old)).map(|((n, _), p)| {
      let TextItem::Paragraph(p) = p else { unreachable!() };
      let mut s = String::new();
      encode(&p, id(*n), &mut s);
      s
    });
    let raw: String = raw.collect();
    let items = paragraphs(new);
    let c = change(&raw, Some(id(1)), &items, TAIL, false, &mut Budget::new()).unwrap();
    assert!(same_items(&c.items, &items));
    let gone: usize = c.edits.iter().map(|e| count(&raw[e.at..e.at + e.remove])).sum();
    let come: usize = c.edits.iter().map(|e| count(&e.insert)).sum();
    assert_eq!((gone, come), (removed, inserted), "{old:?} -> {new:?}: {:?}", c.raw);
  }
}

/// (M12-3) Several edits at once in a text with objects and marks that this version does not know: the text is what it
/// is to be, and what is between two words that stay stays with them.
#[test]
fn objects_stay_between_words_that_stay() {
  let mut r = Rng(12);
  // unlike each other, or one word becomes the next with less than what it takes to delete it
  let word = |i: usize| -> String {
    let mut r = Rng(i as u64);
    (0..6)
      .map(|_| char::from(b'a' + r.below(26) as u8))
      .chain([' '])
      .collect()
  };
  for round in 0..3000 {
    let n = 10 + r.below(60);
    let mut raw_old = raw("[1]^");
    let mut kept = Vec::new();
    for i in 0..n {
      raw_old.push_str(&word(i));
      if r.one_in(6) {
        let token = if r.one_in(3) {
          format!("{{unknown{i}:1}}")
        } else {
          format!("~ink:{i}}}")
        };
        raw_old.push_str(&raw(&token));
        kept.push((i, raw(&token)));
      }
    }
    raw_old.push(FENCE);
    let mut words: Vec<Option<String>> = (0..n).map(|i| Some(word(i))).collect();
    let edits = 1 + r.below(8);
    for e in 0..edits {
      let i = r.below(n);
      words[i] = match r.below(3) {
        0 => None,
        1 => Some(format!("other{e} ")),
        _ => words[i].take().map(|w| format!("{w}more{e} ")),
      };
    }
    let mut runs: Vec<TextRun> = words.iter().flatten().map(TextRun::plain).collect();
    for run in &mut runs {
      run.style.bold = r.one_in(5);
    }
    let mut p = blank(id(1));
    p.runs = runs;
    let new = [TextItem::Paragraph(p)];
    let little = r.one_in(4);
    let mut budget = if little { Budget(1) } else { Budget::new() };
    let c = change(&raw_old, Some(id(1)), &new, TAIL, false, &mut budget).unwrap();
    assert!(same_items(&c.items, &new), "round {round}");
    assert_eq!(apply(&raw_old, &c.edits), c.raw);
    let stays = |i: usize| !little && words.get(i).is_none_or(|w| w.as_ref() == Some(&word(i)));
    for (i, token) in &kept {
      if stays(*i) && stays(i + 1) {
        assert!(
          c.raw.contains(token),
          "round {round}: {token:?} in {raw_old:?} -> {:?}",
          c.raw
        );
      }
    }
  }
}
