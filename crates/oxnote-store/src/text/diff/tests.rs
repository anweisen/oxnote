use super::*;
use crate::text::testing::{Rng, is_linear};

/// What stays of `old` in `new`, with `|` between the stretches.
fn kept(old: &str, new: &str) -> String {
  let same = same(old, new, &mut Limit::of(0));
  let texts: Vec<_> = same.iter().map(|s| &old[s.old..s.old_end()]).collect();
  for s in &same {
    assert_eq!(old[s.old..s.old_end()], new[s.new..s.new_end()]);
  }
  texts.join("|")
}

fn words_of(r: &mut Rng, n: usize) -> String {
  let common = ["the", "of", "and", "a", "to", "in"];
  let word = |r: &mut Rng| match r.below(5) {
    0 | 1 => common[r.below(6)].to_string(),
    _ => format!("w{}", r.below(2000)),
  };
  (0..n).map(|_| word(r) + " ").collect()
}

#[test]
fn text_between_changes_stays() {
  for (old, new, stays) in [
    ("abc", "abc", "abc"),
    ("middle", "XmiddleY", "middle"),
    ("m", "XmY", "m"),
    ("one two three", "1 two 3", " two "),
    ("one two three four five", "one 2 three 4 five", "one | three | five"),
    ("我们今天去学校", "他们今天去公园", "们今天去"),
    ("", "abc", ""),
  ] {
    assert_eq!(kept(old, new), stays, "{old:?} -> {new:?}");
  }
}

/// What is the same by chance goes with the words around it.
#[test]
fn words_are_not_torn_apart() {
  for (old, new, stays) in [
    ("house", "boat", ""),
    ("one two", "uno due", ""),
    ("walking home?", "sleeping late!", ""),
    ("ab ccx", "ab cncx ccx", "ab |ccx"),
    ("ab cncx ccx", "ab ccx", "ab |ccx"),
    ("a red car", "a red red car", "a red |car"),
  ] {
    assert_eq!(kept(old, new), stays, "{old:?} -> {new:?}");
  }
  // frequent words alone do not make two texts one
  let mut r = Rng(1);
  let texts = [0; 2].map(|_| {
    (0..300)
      .map(|_| words_of(&mut r, 2) + &format!("{} ", r.below(1 << 40)))
      .collect::<String>()
  });
  let same = same(&texts[0], &texts[1], &mut Limit::of(0));
  let len: usize = same.iter().map(|s| s.len).sum();
  assert!(same.len() < 60 && len < texts[0].len() / 10, "{} of {len}", same.len());
}

/// However long the texts are, and however much comes in between.
#[test]
fn text_beside_large_changes_stays() {
  let mut r = Rng(2);
  for n in [100, 1000, 10_000] {
    let (a, b) = (words_of(&mut r, n), words_of(&mut r, n));
    for paste in [20, 500, 20_000] {
      let paste = words_of(&mut r, paste);
      for (old, new) in [
        (format!("x {a}{b}y"), format!("1 {a}{paste}{b}2")),
        (format!("x {a}{paste}{b}y"), format!("1 {a}{b}2")),
        // the same text twice
        (format!("x {a}y"), format!("1 {a}{a}2")),
      ] {
        let same = same(&old, &new, &mut Limit::of(0));
        let len: usize = same.iter().map(|s| s.len).sum();
        let stays = if old.len() > a.len() + 5 {
          a.len() + b.len()
        } else {
          a.len()
        };
        assert!(len + 40 >= stays, "{len} of {stays}, {n} words");
        assert!(same.len() < 20, "{} stretches", same.len());
      }
    }
  }
}

/// With more changes than the limit has, the longest stretches stay, and with none left still a long middle.
#[test]
fn the_longest_stretches_stay() {
  let mut r = Rng(5);
  let long: Vec<String> = [900, 700, 400].iter().map(|n| words_of(&mut r, n / 4)).collect();
  let old = format!("a {}b c d {}e f g {}h", long[0], long[1], long[2]);
  let new = format!("1 {}2 c 3 {}4 f 5 {}6", long[0], long[1], long[2]);
  let part = |text: &str| text.trim_end().to_string();
  for (limit, stays) in [(8, 5), (3, 3), (2, 2), (1, 1), (0, 1)] {
    let mut left = Limit(limit);
    let same = same(&old, &new, &mut left);
    assert_eq!(same.len(), stays, "{limit}: {same:?}");
    let short = same.iter().filter(|s| s.len < Limit::PAYS).count();
    assert_eq!(left.0, limit - short);
    for text in long.iter().take(stays).filter(|_| limit > 0) {
      assert!(
        same.iter().any(|s| old[s.old..s.old_end()].contains(&part(text))),
        "{limit}: {same:?}"
      );
    }
  }
  // a few words of a long text are not worth a range each
  let old = words_of(&mut r, 30_000);
  let same = same(&old, &old.replace('e', "E"), &mut Limit::of(old.len()));
  assert!(same.iter().all(|s| s.old == 0 || s.old_end() == old.len()), "{same:?}");
}

#[test]
fn any_two_texts_can_be_compared() {
  let chars = [
    'a',
    'a',
    'b',
    ' ',
    'é',
    '\u{301}',
    '👍',
    '\u{1f3fb}',
    '\u{200d}',
    '🇩',
    '中',
    OLD_BREAK,
    NEW_BREAK,
  ];
  let mut r = Rng(3);
  let mut text = |n: usize| (0..r.below(n)).map(|_| chars[r.below(chars.len())]).collect::<String>();
  for round in 0..20_000 {
    let n = if round % 100 == 0 { 3000 } else { 20 };
    let (old, new) = (text(n).replace(NEW_BREAK, "b"), text(n).replace(OLD_BREAK, "b"));
    let (mut old_at, mut new_at) = (0, 0);
    let mut limit = Limit(round % 5);
    for s in same(&old, &new, &mut limit) {
      assert!(s.len > 0 && s.old >= old_at && s.new >= new_at);
      assert_eq!(old[s.old..s.old_end()], new[s.new..s.new_end()]);
      for at in [s.old, s.old_end()] {
        assert!(is_cut(&old, at));
      }
      for at in [s.new, s.new_end()] {
        assert!(is_cut(&new, at));
      }
      (old_at, new_at) = (s.old_end(), s.new_end());
    }
  }
}

#[test]
fn large_texts_take_linear_time() {
  let mut r = Rng(4);
  let mut text = |kind: usize, n: usize| -> String {
    match kind {
      0 => words_of(&mut r, n),
      1 => words_of(&mut r, n).replace(' ', ""),
      2 => "m".repeat(5 * n),
      3 => "ab ".repeat(2 * n),
      4 => (0..n).map(|_| ["aaaa", "aaab"][r.below(2)]).collect(),
      _ => (0..n)
        .map(|i| {
          if i % 2 == 0 {
            "same "
          } else {
            ["x ", "y ", "zz "][r.below(3)]
          }
        })
        .collect(),
    }
  };
  let texts: Vec<Vec<String>> = (0..6)
    .map(|kind| {
      [500, 4000]
        .iter()
        .flat_map(|n| [text(kind, *n), text(kind, *n)])
        .collect()
    })
    .collect();
  for old in &texts {
    for new in &texts {
      let time = |n: usize| {
        let i = if n == 500 { 0 } else { 2 };
        let (a, b) = (format!("1{}2", old[i]), format!("3{}4", new[i + 1]));
        let t = std::time::Instant::now();
        std::hint::black_box(same(&a, &b, &mut Limit::of(0)));
        t.elapsed().as_secs_f64() * 1000.0
      };
      assert!(is_linear(500, time), "{:?} {:?}", &old[0][..20], &new[0][..20]);
    }
  }
}
