//! A text as one string with its marks inside (M12-7, `docs/superpowers/specs/2026-12-23-m12-text-format-design.md`).
//!
//! A paragraph is `START id field-marks BODY text-with-style-marks FENCE`. A mark is `MARK name:json END`, or
//! `MARK name END` for back to the default, and holds from there to the end of its paragraph. An object among the text
//! is `OBJECT name:json END`: none is written yet, and what has one keeps it.
//!
//! Paragraphs begin at a start and behind a fence. What another device typed into a paragraph that is deleted here
//! stays without a start: that is a paragraph too, with an id derived from its block. Anything else without a start
//! shows nothing and counts to the paragraph before it.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

use oxnote_core::{Alignment, NodeId, Paragraph, TextItem, TextRun};
use serde::Serialize;
use serde::de::DeserializeOwned;
use uuid::Uuid;

const MARK: char = '\u{1}';
const END: char = '\u{2}';
const START: char = '\u{3}';
const BODY: char = '\u{4}';
const FENCE: char = '\u{5}';
const OBJECT: char = '\u{6}';
const ID_LEN: usize = 22;
/// Bytes of a [`START`] and its id.
pub(super) const START_LEN: usize = 1 + ID_LEN;

const STYLES: [&str; 11] = [
  "bold",
  "italic",
  "underline",
  "strikethrough",
  "superscript",
  "subscript",
  "font",
  "size",
  "color",
  "highlight",
  "link",
];
const FIELDS: [&str; 4] = ["level", "list", "alignment", "tags"];

/// Values by name, without those at their default.
type Values = Vec<(&'static str, Cow<'static, str>)>;

fn is_control(b: u8) -> bool {
  b.wrapping_sub(1) < 6
}

/// How many blocks of `N` bytes come before the first with a control character.
fn plain_blocks<const N: usize>(s: &[u8]) -> usize {
  // a loop without a way out, which the compiler turns into a few instructions for all of a block
  let first = |block: &[u8; N]| block.iter().fold(u8::MAX, |min, b| min.min(b.wrapping_sub(1)));
  s.as_chunks::<N>()
    .0
    .iter()
    .take_while(|block| first(block) >= 6)
    .count()
}

/// Bytes up to the next control character.
fn plain_len(s: &[u8]) -> usize {
  let mut at = 0;
  at += 64 * plain_blocks::<64>(s);
  at += 8 * plain_blocks::<8>(s.get(at..).unwrap_or_default());
  let rest = s.get(at..).unwrap_or_default();
  at + rest.iter().position(|b| is_control(*b)).unwrap_or(rest.len())
}

fn json<T: Serialize>(value: &T) -> Cow<'static, str> {
  serde_json::to_string(value).unwrap_or_default().into()
}

fn style_of(r: &TextRun) -> Values {
  let s = &r.style;
  let mut out = Values::new();
  let flags = [
    s.bold,
    s.italic,
    s.underline,
    s.strikethrough,
    s.superscript,
    s.subscript,
  ];
  out.extend(
    STYLES
      .iter()
      .zip(flags)
      .filter(|(_, on)| *on)
      .map(|(n, _)| (*n, Cow::Borrowed("true"))),
  );
  out.extend(s.font.as_ref().map(|v| ("font", json(v))));
  out.extend(s.size.filter(|v| v.is_finite()).map(|v| ("size", json(&v))));
  out.extend(s.color.as_ref().map(|v| ("color", json(v))));
  out.extend(s.highlight.as_ref().map(|v| ("highlight", json(v))));
  out.extend(r.link.as_ref().map(|v| ("link", json(v))));
  out
}

fn fields_of(p: &Paragraph) -> Values {
  let mut out = Values::new();
  if p.level != 0 {
    out.push(("level", json(&p.level)));
  }
  out.extend(p.list.as_ref().map(|v| ("list", json(v))));
  if p.alignment != Alignment::default() {
    out.push(("alignment", json(&p.alignment)));
  }
  if !p.tags.is_empty() {
    out.push(("tags", json(&p.tags)));
  }
  out
}

/// Reads `v` into `to`, a mark without a value as the default. False, with nothing done, if it does not parse.
fn put_value<T: DeserializeOwned + Default>(to: &mut T, v: Option<&str>) -> bool {
  match v.map(serde_json::from_str) {
    None => *to = T::default(),
    Some(Ok(v)) => *to = v,
    Some(Err(_)) => return false,
  }
  true
}

fn put_flag(to: &mut bool, v: Option<&str>) -> bool {
  *to = match v {
    None => false,
    Some("true") => true,
    Some(_) => return false,
  };
  true
}

/// False, with nothing done, if the value does not parse.
fn set_style(r: &mut TextRun, name: &str, v: Option<&str>) -> bool {
  let s = &mut r.style;
  match name {
    "bold" => put_flag(&mut s.bold, v),
    "italic" => put_flag(&mut s.italic, v),
    "underline" => put_flag(&mut s.underline, v),
    "strikethrough" => put_flag(&mut s.strikethrough, v),
    "superscript" => put_flag(&mut s.superscript, v),
    "subscript" => put_flag(&mut s.subscript, v),
    "font" => put_value(&mut s.font, v),
    "size" => put_value(&mut s.size, v),
    "color" => put_value(&mut s.color, v),
    "highlight" => put_value(&mut s.highlight, v),
    "link" => put_value(&mut r.link, v),
    _ => false,
  }
}

/// As [`set_style`].
fn set_field(p: &mut Paragraph, name: &str, v: Option<&str>) -> bool {
  match name {
    "level" => put_value(&mut p.level, v),
    "list" => put_value(&mut p.list, v),
    "alignment" => put_value(&mut p.alignment, v),
    "tags" => put_value(&mut p.tags, v),
    _ => false,
  }
}

fn put_mark(out: &mut String, name: &str, v: Option<&str>) {
  out.push(MARK);
  out.push_str(name);
  if let Some(v) = v {
    out.push(':');
    out.push_str(v);
  }
  out.push(END);
}

/// The first digit only holds two bits, the others six.
fn put_id(out: &mut String, id: NodeId) {
  const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
  let n = id.0.as_u128();
  for i in (0..ID_LEN).rev() {
    out.push(
      DIGITS
        .get((n >> (6 * i)) as usize & 63)
        .copied()
        .map_or('A', char::from),
    );
  }
}

fn read_id(s: &str) -> Option<NodeId> {
  if s.len() != ID_LEN {
    return None;
  }
  let digit = |b: u8| match b {
    b'A'..=b'Z' => Some(b - b'A'),
    b'a'..=b'z' => Some(b - b'a' + 26),
    b'0'..=b'9' => Some(b - b'0' + 52),
    b'-' => Some(62),
    b'_' => Some(63),
    _ => None,
  };
  let digits = s.bytes().map(digit);
  let n = digits.enumerate().try_fold(0u128, |n, (i, d)| {
    d.filter(|d| i > 0 || *d < 4).map(|d| n << 6 | u128::from(d))
  })?;
  Some(NodeId(Uuid::from_u128(n)))
}

fn get<'a>(values: &'a [(&'static str, Cow<'static, str>)], name: &str) -> Option<&'a str> {
  values.iter().find(|v| v.0 == name).map(|v| &*v.1)
}

/// Marks that lead from style `from` to `to`.
fn put_change(out: &mut String, from: &Values, to: &Values) {
  if from != to {
    for name in STYLES {
      let (a, b) = (get(from, name), get(to, name));
      if a != b {
        put_mark(out, name, b);
      }
    }
  }
}

fn put_text(out: &mut String, text: &str) {
  if plain_len(text.as_bytes()) == text.len() {
    out.push_str(text);
  } else {
    out.extend(
      text
        .chars()
        .map(|c| if u8::try_from(c).is_ok_and(is_control) { ' ' } else { c }),
    );
  }
}

fn put_start(out: &mut String, p: &Paragraph, id: NodeId) {
  out.push(START);
  put_id(out, id);
  for (name, v) in fields_of(p) {
    put_mark(out, name, Some(&v));
  }
  out.push(BODY);
}

/// `p` with `id` as it is written when nothing of it is there yet.
pub(super) fn encode(p: &Paragraph, id: NodeId, out: &mut String) {
  put_start(out, p, id);
  let mut now = Values::new();
  for run in p.runs.iter().filter(|r| !r.text.is_empty()) {
    let style = style_of(run);
    put_change(out, &now, &style);
    now = style;
    put_text(out, &run.text);
  }
  put_change(out, &now, &Values::new());
  out.push(FENCE);
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind<'a> {
  Text,
  Object,
  Start(NodeId),
  Body,
  Fence,
  /// A mark of the paragraph, before anything of its text.
  Field(&'static str, Option<&'a str>),
  Style(&'static str, Option<&'a str>),
  /// A mark with a name that a later version may know.
  Other(&'a str),
  /// Says nothing: a part of a token, or a mark out of its place.
  Stray,
}

#[derive(Clone, Copy, Debug)]
struct Token<'a> {
  at: usize,
  text: &'a str,
  kind: Kind<'a>,
}

impl Token<'_> {
  fn end(&self) -> usize {
    self.at + self.text.len()
  }
}

/// What a text is made of, for the reader and the writer alike.
struct Tokens<'a> {
  raw: &'a str,
  at: usize,
  /// Whether nothing of a paragraph's text came yet.
  head: bool,
}

impl<'a> Tokens<'a> {
  fn new(raw: &'a str) -> Self {
    Self { raw, at: 0, head: true }
  }
}

/// `s` from its first character to the [`END`] of it: the length and what is between them.
fn enclosed(s: &str) -> Option<(usize, &str)> {
  let rest = s.get(1..)?;
  let len = plain_len(rest.as_bytes());
  rest.get(len..)?.strip_prefix(END)?;
  Some((len + 2, rest.get(..len)?))
}

impl<'a> Iterator for Tokens<'a> {
  type Item = Token<'a>;

  fn next(&mut self) -> Option<Token<'a>> {
    let rest = self.raw.get(self.at..)?;
    let known = |names: &[&'static str], name| names.iter().find(|n| **n == name).copied();
    let (len, kind) = match char::from(*rest.as_bytes().first()?) {
      START => match rest.get(1..=ID_LEN).and_then(read_id) {
        Some(id) => (START_LEN, Kind::Start(id)),
        None => (1, Kind::Stray),
      },
      BODY if self.head => (1, Kind::Body),
      FENCE => (1, Kind::Fence),
      MARK => match enclosed(rest) {
        Some((len, body)) => {
          let (name, v) = body.split_once(':').map_or((body, None), |(n, v)| (n, Some(v)));
          let kind = match (known(&STYLES, name), known(&FIELDS, name)) {
            (Some(name), _) => Kind::Style(name, v),
            (_, Some(name)) if self.head => Kind::Field(name, v),
            (_, Some(_)) => Kind::Stray,
            _ => Kind::Other(name),
          };
          (len, kind)
        }
        None => (1, Kind::Stray),
      },
      OBJECT => enclosed(rest).map_or((1, Kind::Stray), |o| (o.0, Kind::Object)),
      BODY | END => (1, Kind::Stray),
      _ => (plain_len(rest.as_bytes()), Kind::Text),
    };
    match kind {
      Kind::Start(_) | Kind::Fence => self.head = true,
      Kind::Body | Kind::Text | Kind::Object => self.head = false,
      Kind::Style(..) | Kind::Field(..) | Kind::Other(_) | Kind::Stray => {}
    }
    let at = self.at;
    self.at += len;
    Some(Token {
      at,
      text: rest.get(..len)?,
      kind,
    })
  }
}

/// A paragraph as it is in a text.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Piece {
  /// Its bytes, with what shows nothing up to the next one, and before the first one.
  pub(super) len: u32,
  /// Without a start that of the block's [`tail`](super::tail). Two can have the same: [`shown_ids`].
  pub(super) id: NodeId,
  pub(super) started: bool,
  /// Whether it ends with a fence: what comes next is then no part of it, whatever it is.
  pub(super) closed: bool,
}

/// Finds the paragraphs, from one token after the other.
struct Split {
  tail: NodeId,
  /// The pieces so far, with their first byte as the length.
  found: Vec<Piece>,
  from: usize,
  /// Whether the last one goes on.
  open: bool,
}

impl Split {
  fn new(tail: NodeId) -> Self {
    Self {
      tail,
      found: Vec::new(),
      from: 0,
      open: false,
    }
  }

  /// Whether a paragraph begins with what came since the last fence and `t`.
  fn step(&mut self, t: &Token) -> bool {
    let (id, started) = match t.kind {
      Kind::Start(id) => {
        self.from = t.at;
        (id, true)
      }
      Kind::Text | Kind::Object if !self.open => (self.tail, false),
      Kind::Fence => {
        (self.open, self.from) = (false, t.end());
        return false;
      }
      _ => return false,
    };
    self.open = true;
    let len = self.from as u32;
    self.found.push(Piece {
      len,
      id,
      started,
      closed: false,
    });
    true
  }

  /// The pieces of `raw`, which was all of it.
  fn pieces(mut self, raw: &str) -> Vec<Piece> {
    let mut end = raw.len() as u32;
    for (i, piece) in self.found.iter_mut().enumerate().rev() {
      let from = if i == 0 { 0 } else { piece.len };
      piece.len = end - from;
      piece.closed = raw.as_bytes().get((end - 1) as usize) == Some(&(FENCE as u8));
      end = from;
    }
    self.found
  }
}

/// The paragraphs of `raw`.
pub(super) fn pieces(raw: &str, tail: NodeId) -> Vec<Piece> {
  let mut split = Split::new(tail);
  for t in Tokens::new(raw) {
    split.step(&t);
  }
  split.pieces(raw)
}

/// The bytes before the first paragraph.
pub(super) fn lead(raw: &str, tail: NodeId) -> usize {
  let mut split = Split::new(tail);
  let _ = Tokens::new(raw).any(|t| split.step(&t));
  split.from
}

/// Not `Default`, which makes a random id.
fn blank(id: NodeId) -> Paragraph {
  Paragraph {
    id,
    level: 0,
    list: None,
    alignment: Alignment::default(),
    runs: Vec::new(),
    tags: Vec::new(),
  }
}

/// The paragraphs of `raw`, and what is in them. Their ids are as they are there.
pub(super) fn read(raw: &str, tail: NodeId) -> (Vec<Piece>, Vec<TextItem>) {
  let mut split = Split::new(tail);
  let mut items: Vec<TextItem> = Vec::new();
  // fields that came before anything of their paragraph
  let mut ahead = blank(tail);
  let mut now = TextRun::default();
  let mut same = false;
  for t in Tokens::new(raw) {
    if split.step(&t) {
      if let Kind::Start(id) = t.kind {
        ahead = blank(id);
        (now, same) = (TextRun::default(), false);
      }
      items.push(TextItem::Paragraph(std::mem::replace(&mut ahead, blank(tail))));
    }
    let p = match items.last_mut() {
      Some(TextItem::Paragraph(p)) if split.open => p,
      _ => &mut ahead,
    };
    match t.kind {
      Kind::Text => {
        match p.runs.last_mut() {
          Some(last) if same || (last.style == now.style && last.link == now.link) => last.text.push_str(t.text),
          _ => p.runs.push(TextRun {
            text: t.text.into(),
            style: now.style.clone(),
            link: now.link.clone(),
          }),
        }
        same = true;
      }
      Kind::Field(name, v) => {
        set_field(p, name, v);
      }
      Kind::Style(name, v) => {
        set_style(&mut now, name, v);
        same = false;
      }
      Kind::Fence => {
        ahead = blank(tail);
        (now, same) = (TextRun::default(), false);
      }
      Kind::Object | Kind::Start(_) | Kind::Body | Kind::Other(_) | Kind::Stray => {}
    }
  }
  (split.pieces(raw), items)
}

/// Whether a paragraph begins at byte `at`, whatever is before it: that can be read without what follows, and the other
/// way round.
pub(super) fn is_boundary(raw: &str, at: usize) -> bool {
  let Some((before, rest)) = raw.split_at_checked(at) else {
    return false;
  };
  let says = |t: &Token| matches!(t.kind, Kind::Text | Kind::Object | Kind::Start(_) | Kind::Fence);
  before.is_empty()
    || rest.is_empty()
    || match Tokens::new(rest).find(says) {
      Some(t) if matches!(t.kind, Kind::Start(_)) => t.at == 0,
      Some(t) => t.kind != Kind::Fence && before.ends_with(FENCE),
      None => false,
    }
}

/// The ids to show for those of the paragraphs in a text, `None` if these can be shown. Two devices that both put a
/// paragraph back leave it there twice: all but the first get another id, a hash of theirs and of how often it was there.
/// It is never written, and depends on nothing but the ids, so all devices show the same.
pub(super) fn shown_ids(ids: impl Iterator<Item = NodeId> + Clone) -> Option<Vec<NodeId>> {
  let mut taken: HashSet<NodeId> = HashSet::with_capacity(ids.size_hint().0);
  let repeated: Vec<bool> = ids.clone().map(|id| !taken.insert(id)).collect();
  if !repeated.contains(&true) {
    return None;
  }
  let mut last: HashMap<NodeId, u32> = HashMap::new();
  let another = |(id, repeated): (NodeId, bool)| {
    let mut shown = id;
    if repeated {
      let n = last.entry(id).or_default();
      while !taken.insert(shown) {
        *n += 1;
        shown = NodeId::derived(id.0, &n.to_le_bytes());
      }
    }
    shown
  };
  Some(ids.zip(repeated).map(another).collect())
}

/// Bytes `at..at + remove` go, `insert` comes in front of them.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Edit {
  pub(super) at: usize,
  pub(super) remove: usize,
  pub(super) insert: String,
}

fn apply(raw: &str, edits: &[Edit]) -> String {
  let mut out = String::with_capacity(raw.len() + edits.iter().map(|e| e.insert.len()).sum::<usize>());
  let mut from = 0;
  for e in edits {
    out.push_str(raw.get(from..e.at).unwrap_or_default());
    out.push_str(&e.insert);
    from = e.at + e.remove;
  }
  out.push_str(raw.get(from..).unwrap_or_default());
  out
}

/// `a` and `b` say the same, whatever their ids are.
pub(super) fn same(a: &Paragraph, b: &Paragraph) -> bool {
  let text = |p: &Paragraph| {
    let mut out = String::new();
    encode(p, NodeId(Uuid::nil()), &mut out);
    out
  };
  let fields = |p: &Paragraph| (p.level, p.alignment);
  fields(a) == fields(b) && a.list == b.list && a.tags == b.tags && (a.runs == b.runs || text(a) == text(b))
}

/// Whether `a` and `b` say the same, whatever the ids of their paragraphs are.
pub(super) fn same_items(a: &[TextItem], b: &[TextItem]) -> bool {
  let pair =
    |pair: (&TextItem, &TextItem)| matches!(pair, (TextItem::Paragraph(p), TextItem::Paragraph(q)) if same(p, q));
  a.len() == b.len() && a.iter().zip(b).all(pair)
}

/// What becomes of a text that an edit changes.
pub(super) struct Change {
  /// In order.
  pub(super) edits: Vec<Edit>,
  pub(super) raw: String,
  pub(super) pieces: Vec<Piece>,
  pub(super) items: Vec<TextItem>,
}

/// Turns `raw`, whole paragraphs, into a text of `new`. What stays is not written again, however it is styled then, and
/// marks stay where they still are right. `first` is the id in `raw` of its first paragraph, if that is the first of
/// `new` too. With `fence`, what follows needs one before it.
pub(super) fn change(raw: &str, first: Option<NodeId>, new: &[TextItem], tail: NodeId, fence: bool) -> Option<Change> {
  let mut paragraphs = Vec::with_capacity(new.len());
  for (i, item) in new.iter().enumerate() {
    let TextItem::Paragraph(p) = item else { return None };
    paragraphs.push((p, first.filter(|_| i == 0).unwrap_or(p.id)));
  }
  let mut out = Change::of(raw, edits(raw, first.is_some(), &paragraphs, tail), tail);
  let pairs = out.items.iter().zip(&paragraphs);
  let is_new = |(a, b): (&TextItem, &(&Paragraph, NodeId))| matches!(a, TextItem::Paragraph(p) if same(p, b.0));
  if out.items.len() != new.len() || !pairs.into_iter().all(is_new) {
    // parts of tokens, which nothing leaves, can become one when what was between them goes
    let broken = Tokens::new(raw).any(|t| t.kind == Kind::Stray);
    debug_assert!(broken, "{raw:?} -> {new:?}: {:?}", out.raw);
    let whole = Edit {
      at: 0,
      remove: raw.len(),
      insert: encode_all(&paragraphs),
    };
    out = Change::of(raw, vec![whole], tail);
  }
  if fence && let Some(last) = out.pieces.last_mut().filter(|p| !p.closed) {
    out.raw.push(FENCE);
    last.len += 1;
    last.closed = true;
    push(&mut out.edits, raw.len(), 0, "\u{5}");
  }
  Some(out)
}

impl Change {
  fn of(raw: &str, edits: Vec<Edit>, tail: NodeId) -> Self {
    let now = apply(raw, &edits);
    let (pieces, items) = read(&now, tail);
    Self {
      edits,
      raw: now,
      pieces,
      items,
    }
  }
}

fn encode_all(paragraphs: &[(&Paragraph, NodeId)]) -> String {
  let mut out = String::new();
  for (p, id) in paragraphs {
    encode(p, *id, &mut out);
  }
  out
}

/// A paragraph among the tokens of a text.
struct Part {
  started: bool,
  first: usize,
  /// The marks before its text, up to its body or its last field.
  head: Range<usize>,
  /// What holds after them.
  style: Values,
  /// Its text and the marks in it.
  body: Range<usize>,
}

fn parts(tokens: &[Token], tail: NodeId) -> Vec<Part> {
  let mut split = Split::new(tail);
  for t in tokens {
    split.step(t);
  }
  let first = |p: &Piece| tokens.partition_point(|t| t.at < p.len as usize);
  let ends = split.found.iter().skip(1).map(first).chain([tokens.len()]);
  let part = |(p, end): (&Piece, usize)| {
    let find = |from: usize, f: fn(&Kind) -> bool| {
      let place = tokens.get(from..end).and_then(|t| t.iter().position(|t| f(&t.kind)));
      place.map_or(end, |n| from + n)
    };
    let first = first(p);
    let from = first + usize::from(p.started);
    let ahead = from..find(from, |k| {
      matches!(k, Kind::Text | Kind::Object | Kind::Body | Kind::Fence)
    });
    let has_body = tokens.get(ahead.end).is_some_and(|t| t.kind == Kind::Body);
    let ahead = tokens.get(ahead).unwrap_or_default();
    let last = ahead
      .iter()
      .rposition(|t| has_body || matches!(t.kind, Kind::Field(..)));
    let head = from..from + last.map_or(0, |n| n + 1);
    let mut style = TextRun::default();
    for t in ahead.iter().take(head.len()) {
      if let Kind::Style(name, v) = t.kind {
        set_style(&mut style, name, v);
      }
    }
    let body = head.end + usize::from(has_body);
    Part {
      started: p.started,
      first,
      body: body..find(body, |k| *k == Kind::Fence),
      head,
      style: style_of(&style),
    }
  };
  split.found.iter().zip(ends).map(part).collect()
}

enum What {
  Text(Values),
  /// Between two paragraphs, before the one with that number.
  Break(usize),
}

/// The text of the new paragraphs, as it shows.
struct New<'a> {
  paragraphs: &'a [(&'a Paragraph, NodeId)],
  /// With a character for each break.
  text: String,
  /// Where each ends.
  runs: Vec<(usize, What)>,
}

/// Stand for the start of a paragraph that is to go, and of one to come: they never match.
const OLD_BREAK: char = START;
const NEW_BREAK: char = BODY;
static PLAIN: Values = Values::new();

impl<'a> New<'a> {
  fn of(paragraphs: &'a [(&'a Paragraph, NodeId)], paired: bool) -> Self {
    let mut out = Self {
      paragraphs,
      text: String::new(),
      runs: Vec::new(),
    };
    for (n, (p, _)) in paragraphs.iter().enumerate() {
      if n > 0 || !paired {
        out.text.push(NEW_BREAK);
        out.runs.push((out.text.len(), What::Break(n)));
      }
      for run in p.runs.iter().filter(|r| !r.text.is_empty()) {
        put_text(&mut out.text, &run.text);
        out.runs.push((out.text.len(), What::Text(style_of(run))));
      }
    }
    out
  }

  /// The runs from byte `at` on.
  fn from(&self, at: usize) -> impl Iterator<Item = &(usize, What)> {
    self.runs.iter().skip(self.runs.partition_point(|r| r.0 <= at))
  }

  /// The style of what is at byte `at`. Behind all text, and at the end of a paragraph, none goes on.
  fn style(&self, at: usize) -> &Values {
    match self.from(at).next() {
      Some((_, What::Text(style))) => style,
      _ => &PLAIN,
    }
  }

  /// Writes bytes `range` behind a text in which `now` holds; what holds after them. `closed`: nothing is open there.
  fn put<'b>(&'b self, out: &mut String, range: Range<usize>, mut now: &'b Values, mut closed: bool) -> &'b Values {
    let mut at = range.start;
    for (end, what) in self.from(at) {
      if at >= range.end {
        break;
      }
      let end = *end.min(&range.end);
      match what {
        What::Text(style) => {
          put_change(out, now, style);
          out.push_str(self.text.get(at..end).unwrap_or_default());
          now = style;
        }
        What::Break(n) => {
          if !closed {
            put_change(out, now, &PLAIN);
            out.push(FENCE);
          }
          if let Some((p, id)) = self.paragraphs.get(*n) {
            put_start(out, p, *id);
          }
          now = &PLAIN;
        }
      }
      (at, closed) = (end, false);
    }
    now
  }
}

/// Whether `c` belongs to the character before it: the usual combining marks, emoji and Hangul.
fn joins(c: char) -> bool {
  matches!(c,
    '\u{300}'..='\u{36f}' | '\u{483}'..='\u{489}' | '\u{591}'..='\u{5bd}' | '\u{64b}'..='\u{65f}'
    | '\u{1160}'..='\u{11ff}' | '\u{1ab0}'..='\u{1aff}' | '\u{1dc0}'..='\u{1dff}' | '\u{200d}'
    | '\u{20d0}'..='\u{20ff}' | '\u{fe00}'..='\u{fe0f}' | '\u{fe20}'..='\u{fe2f}'
    | '\u{1f3fb}'..='\u{1f3ff}' | '\u{e0020}'..='\u{e007f}' | '\u{e0100}'..='\u{e01ef}')
}

/// Whether what is before and after `at` are no parts of one character as people see it.
fn is_cut(s: &str, at: usize) -> bool {
  let Some((before, after)) = s.split_at_checked(at) else {
    return false;
  };
  let (Some(a), Some(b)) = (before.chars().next_back(), after.chars().next()) else {
    return true;
  };
  let flag = |c| matches!(c, '\u{1f1e6}'..='\u{1f1ff}');
  matches!(a, OLD_BREAK | NEW_BREAK)
    || matches!(b, OLD_BREAK | NEW_BREAK)
    || !(joins(b) || a == '\u{200d}' || flag(a) && flag(b))
}

/// Bytes that `a` and `b` have in common at the start and, of the rest, at the end.
fn common(a: &str, b: &str) -> (usize, usize) {
  let (x, y) = (a.as_bytes(), b.as_bytes());
  let blocks = x
    .as_chunks::<64>()
    .0
    .iter()
    .zip(y.as_chunks::<64>().0.iter())
    .take_while(|(x, y)| x == y)
    .count()
    * 64;
  let mut start = blocks + x.iter().zip(y).skip(blocks).take_while(|(x, y)| x == y).count();
  while !(is_cut(a, start) && is_cut(b, start)) {
    start -= 1;
  }
  let (x, y) = (x.get(start..).unwrap_or_default(), y.get(start..).unwrap_or_default());
  let blocks = x
    .rchunks_exact(64)
    .zip(y.rchunks_exact(64))
    .take_while(|(x, y)| x == y)
    .count()
    * 64;
  let mut end = blocks
    + x
      .iter()
      .rev()
      .zip(y.iter().rev())
      .skip(blocks)
      .take_while(|(x, y)| x == y)
      .count();
  while !(is_cut(a, a.len() - end) && is_cut(b, b.len() - end)) {
    end -= 1;
  }
  (start, end)
}

fn push(out: &mut Vec<Edit>, at: usize, remove: usize, insert: &str) {
  match out.last_mut().filter(|e| e.at + e.remove == at) {
    _ if remove == 0 && insert.is_empty() => {}
    Some(e) if insert.is_empty() => e.remove += remove,
    Some(e) if e.remove == 0 => {
      e.insert.push_str(insert);
      e.remove = remove;
    }
    _ => out.push(Edit {
      at,
      remove,
      insert: insert.into(),
    }),
  }
}

/// What to do with marks so that a style holds after them.
#[derive(Default)]
struct Settled {
  remove: Vec<Range<usize>>,
  insert: String,
  /// Marks removed and inserted.
  changes: usize,
}

/// `marks` where the text around them changes; `from` holds before them, `to` has to hold after them. Of each name one
/// stays that says what is wanted, also if it is not needed: another device may be changing what makes it so. What
/// this version does not know stays as well, the last of each name.
fn settle(marks: &[&Token], from: &Values, to: &Values) -> Settled {
  let mut out = Settled::default();
  let mut kept: Vec<&str> = Vec::new();
  let mut others: Vec<&str> = Vec::new();
  for t in marks.iter().rev() {
    let stays = match t.kind {
      Kind::Style(name, v) if set_style(&mut TextRun::default(), name, v) => {
        let stays = v == get(to, name) && !kept.contains(&name);
        kept.extend(stays.then_some(name));
        stays
      }
      Kind::Style(name, _) | Kind::Other(name) => {
        let stays = !others.contains(&name);
        others.extend(stays.then_some(name));
        stays
      }
      Kind::Object => true,
      _ => false,
    };
    if !stays {
      out.remove.push(t.at..t.end());
    }
  }
  out.remove.reverse();
  out.changes = out.remove.len();
  if from != to || !out.remove.is_empty() {
    for name in STYLES {
      if !kept.contains(&name) && get(from, name) != get(to, name) {
        put_mark(&mut out.insert, name, get(to, name));
        out.changes += 1;
      }
    }
  }
  out
}

/// Marks, from which on only the first and the last place between them are tried for new text.
const MANY_MARKS: usize = 32;

struct Edits<'a> {
  tokens: &'a [Token<'a>],
  new: &'a New<'a>,
  out: Vec<Edit>,
}

impl<'a> Edits<'a> {
  fn tokens(&self, range: Range<usize>) -> &'a [Token<'a>] {
    self.tokens.get(range).unwrap_or_default()
  }

  /// The fields of a paragraph that stays, in the marks before byte `end`.
  fn fields(&mut self, head: Range<usize>, end: usize, p: &Paragraph) {
    let marks = self.tokens(head);
    let wanted = fields_of(p);
    let mut insert = String::new();
    let mut remove = Vec::new();
    for name in FIELDS {
      let here = marks
        .iter()
        .filter(|t| matches!(t.kind, Kind::Field(n, _) if n == name));
      let value = |t: &Token<'a>| match t.kind {
        Kind::Field(_, v) if set_field(&mut blank(p.id), name, v) => Some(v),
        _ => None,
      };
      let want = get(&wanted, name);
      if here.clone().rev().find_map(value).flatten() != want {
        remove.extend(here.map(|t| t.at..t.end()));
        if want.is_some() {
          put_mark(&mut insert, name, want);
        }
      }
    }
    remove.sort_unstable_by_key(|r| r.start);
    for r in remove {
      push(&mut self.out, r.start, r.len(), "");
    }
    push(&mut self.out, end, 0, &insert);
  }

  fn settled(&mut self, s: &Settled, end: usize) {
    for r in &s.remove {
      push(&mut self.out, r.start, r.len(), "");
    }
    push(&mut self.out, end, 0, &s.insert);
  }

  /// `marks` that nothing changes beside, before byte `at`: they stay as they are if `to` holds after them.
  fn untouched(&mut self, marks: &[&'a Token<'a>], from: &Values, to: &Values, at: usize) {
    let holds = |name: &&str| {
      let value = |t: &&&'a Token<'a>| match t.kind {
        Kind::Style(n, v) => n == *name && set_style(&mut TextRun::default(), n, v),
        _ => false,
      };
      let last = marks.iter().rev().find(value).map(|t| match t.kind {
        Kind::Style(_, v) => v,
        _ => None,
      });
      last.unwrap_or_else(|| get(from, name)) == get(to, name)
    };
    if marks.is_empty() && from == to || !marks.is_empty() && STYLES.iter().all(holds) {
      return;
    }
    let settled = settle(marks, from, to);
    self.settled(&settled, at);
  }

  /// Text that stays, bytes `raw` among `tokens` and from byte `at` of the new text on. What holds after it, and the
  /// marks that follow.
  fn keep(
    &mut self,
    tokens: Range<usize>,
    raw: Range<usize>,
    mut at: usize,
    mut now: &'a Values,
  ) -> (&'a Values, Vec<&'a Token<'a>>) {
    let mut marks = Vec::new();
    let new = self.new;
    for t in self.tokens(tokens) {
      if t.at >= raw.end {
        break;
      }
      if t.kind != Kind::Text {
        if t.at >= raw.start {
          marks.push(t);
        }
        continue;
      }
      let mut from = t.at.max(raw.start);
      let end = t.end().min(raw.end);
      if from >= end {
        continue;
      }
      for (run_end, what) in new.from(at) {
        let What::Text(style) = what else { break };
        self.untouched(&marks, now, style, from);
        marks.clear();
        now = style;
        let len = (run_end - at).min(end - from);
        (from, at) = (from + len, at + len);
        if from == end {
          break;
        }
      }
    }
    (now, marks)
  }

  /// Bytes `raw` among `tokens` become bytes `put` of the new text, between a text in which `now` holds and one that
  /// needs `want`. `closed`: `put` begins with a paragraph, and the one before has ended.
  fn replace(
    &mut self,
    tokens: Range<usize>,
    raw: Range<usize>,
    put: Range<usize>,
    closed: bool,
    now: &Values,
    want: &Values,
  ) {
    let place = |t: &Token| t.at.max(raw.start)..t.end().min(raw.end);
    let here = self.tokens(tokens).iter().filter(|t| match t.kind {
      Kind::Text => !place(t).is_empty(),
      _ => raw.start <= t.at && t.at < raw.end,
    });
    let here: Vec<&Token> = here.collect();
    let breaks = |t: &&Token| matches!(t.kind, Kind::Start(_) | Kind::Body | Kind::Fence);
    let goes = |t: &&Token| t.kind == Kind::Text || breaks(t);
    let gone = here.iter().position(goes).zip(here.iter().rposition(goes));
    if gone.is_none() && put.is_empty() {
      return self.untouched(&here, now, want, raw.end);
    }
    let new = self.new;
    let mut text = String::new();
    let mut before = Settled::default();
    let (mut behind, mut last) = (0, now);
    if closed {
      last = new.put(&mut text, put, now, true);
    } else if !put.is_empty() {
      let first = new.style(put.start);
      last = new.put(&mut text, put, first, false);
      let settled = |at: usize| {
        let (a, b) = here.split_at_checked(at).unwrap_or_default();
        (settle(a, now, first), settle(b, last, want).changes)
      };
      behind = gone.map_or_else(
        || {
          let step = if here.len() <= MANY_MARKS { 1 } else { here.len() };
          let changes = |at: &usize| settled(*at).0.changes + settled(*at).1;
          (0..=here.len()).step_by(step).min_by_key(changes).unwrap_or(0)
        },
        |g| g.0,
      );
      before = settled(behind).0;
    }
    // A style set in what goes is as good as a new mark for it. What this version does not know may still hold behind
    // it, unless its paragraph goes too.
    let own = here.iter().rposition(breaks);
    let stays = |(i, t): &(usize, &&Token)| match t.kind {
      Kind::Style(..) => true,
      Kind::Other(_) => own.is_none_or(|own| *i > own) || gone.is_some_and(|g| *i < g.0),
      _ => !goes(t) && gone.is_none_or(|(a, b)| *i < a || *i > b),
    };
    let rest = here.iter().enumerate().skip(behind);
    let marks: Vec<&Token> = rest.clone().filter(stays).map(|t| *t.1).collect();
    let mut after = settle(&marks, last, want);
    after
      .remove
      .extend(rest.clone().filter(|t| !stays(t)).map(|t| place(t.1)));
    after.remove.sort_unstable_by_key(|r| r.start);
    let at = here.get(behind).map_or(raw.end, |t| place(t).start);
    self.settled(&before, at);
    push(&mut self.out, at, 0, &text);
    self.settled(&after, raw.end);
  }
}

/// What turns `raw` into a text of `new`; `paired` if the first paragraph of both is the same one.
fn edits(raw: &str, paired: bool, new: &[(&Paragraph, NodeId)], tail: NodeId) -> Vec<Edit> {
  let tokens: Vec<Token> = Tokens::new(raw).collect();
  let parts = parts(&tokens, tail);
  let ((Some(first), Some(last)), Some((p, _))) = ((parts.first(), parts.last()), new.first()) else {
    let mut out = Vec::new();
    push(
      &mut out,
      0,
      if parts.is_empty() { 0 } else { raw.len() },
      &encode_all(new),
    );
    return out;
  };
  // without a start and without text it would not be there, unless an object beside the text stays
  let body = tokens.get(first.body.clone()).unwrap_or_default();
  let shows = |t: &&Token| matches!(t.kind, Kind::Text | Kind::Object);
  let ends = [body.iter().find(shows), body.iter().rfind(shows)];
  let has_object = new.len() == 1 && ends.iter().flatten().any(|t| t.kind == Kind::Object);
  let paired = paired && (first.started || p.runs.iter().any(|r| !r.text.is_empty()) || has_object);
  let mut old = String::with_capacity(raw.len());
  // where a token's text is in `old`
  let mut texts: Vec<(usize, usize)> = Vec::new();
  for (n, part) in parts.iter().enumerate() {
    if n > 0 || !paired {
      old.push(OLD_BREAK);
    }
    for (i, t) in part.body.clone().zip(tokens.get(part.body.clone()).unwrap_or_default()) {
      if t.kind == Kind::Text {
        texts.push((old.len(), i));
        old.push_str(t.text);
      }
    }
  }
  let new = New::of(new, paired);
  let (start, end) = common(&old, &new.text);
  let at = |token: usize| tokens.get(token).map_or(raw.len(), |t| t.at);
  let token_at = |place: usize| {
    let n = texts.partition_point(|t| t.0 <= place).checked_sub(1)?;
    texts.get(n).map(|(from, token)| (*token, at(*token) + place - from))
  };
  let mut e = Edits {
    tokens: &tokens,
    new: &new,
    out: Vec::new(),
  };
  let mut now = &PLAIN;
  // the text that both begin with
  let mut same_to = 0;
  if paired {
    e.fields(first.head.clone(), at(first.head.end), p);
    let from = at(first.body.start);
    same_to = if start == 0 {
      from
    } else {
      token_at(start - 1).map_or(from, |t| t.1 + 1)
    };
    now = e.keep(first.body.clone(), from..same_to, 0, &first.style).0;
  }
  let new_end = new.text.len() - end;
  // the text that both end with
  let tail = if end > 0 { token_at(old.len() - end) } else { None };
  let single = parts.len() == 1 || new.paragraphs.len() == 1;
  if !paired {
    match tail {
      Some((token, to)) => e.replace(0..token + 1, 0..to, 0..new_end, true, now, new.style(new_end)),
      None => push(&mut e.out, 0, raw.len(), &encode_all(new.paragraphs)),
    }
  } else if let Some((token, to)) = tail.filter(|_| single) {
    let tokens = first.body.start..token + 1;
    e.replace(tokens, same_to..to, start..new_end, false, now, new.style(new_end));
  } else {
    // its fence stays its own: what another device types before it stays in front of what comes behind it here
    let breaks = new.runs.iter().find(|r| matches!(r.1, What::Break(_)));
    let first_end = breaks.map_or(new.text.len(), |r| r.0 - NEW_BREAK.len_utf8());
    e.replace(
      first.body.clone(),
      same_to..at(first.body.end),
      start..first_end,
      false,
      now,
      &PLAIN,
    );
    let fence = tokens.get(first.body.end).filter(|t| t.kind == Kind::Fence);
    let rest = parts
      .get(1)
      .map_or(fence.map_or(at(first.body.end), Token::end), |p| at(p.first));
    match (tail, parts.get(1)) {
      (Some((token, to)), Some(second)) => {
        e.replace(
          second.first..token + 1,
          rest..to,
          first_end..new_end,
          true,
          &PLAIN,
          new.style(new_end),
        );
      }
      (_, second) => {
        let remove = second.map_or(0, |_| raw.len() - rest);
        push(
          &mut e.out,
          rest,
          remove,
          &encode_all(new.paragraphs.get(1..).unwrap_or_default()),
        );
      }
    }
  }
  if let Some((token, from)) = tail {
    let to = at(last.body.end);
    let (now, marks) = e.keep(token..last.body.end, from..to, new_end, new.style(new_end));
    e.untouched(&marks, now, &PLAIN, to);
  }
  e.out
}

/// Reads the first part of `data` as a text, and turns it into what the second part says. `U+0010` to `U+001F` stand
/// for starts of paragraphs, which random bytes would not find.
#[cfg(any(test, feature = "fuzzing"))]
pub fn fuzz_marked_text(data: &[u8]) {
  let tail = NodeId(Uuid::from_u128(9));
  let mut texts = data.splitn(2, |b| *b == 0).map(|part| {
    let mut raw = String::new();
    for c in String::from_utf8_lossy(part).chars() {
      match u32::from(c) {
        n @ 0x10..=0x1f => {
          raw.push(START);
          put_id(&mut raw, NodeId(Uuid::from_u128(u128::from(n) - 0x10)));
        }
        _ => raw.push(c),
      }
    }
    raw
  });
  let (old, new) = (texts.next().unwrap_or_default(), texts.next().unwrap_or_default());
  let (found, items) = read(&old, tail);
  assert_eq!(found, pieces(&old, tail));
  assert_eq!(found.len(), items.len());
  if let Some(shown) = shown_ids(found.iter().map(|p| p.id)) {
    assert_eq!(shown.iter().collect::<HashSet<_>>().len(), found.len());
  }
  let len = |p: &[Piece]| p.iter().map(|p| p.len as usize).sum::<usize>();
  assert!(found.is_empty() || len(&found) == old.len());
  // in two parts it is what it is as a whole
  for at in (0..=old.len()).filter(|at| is_boundary(&old, *at)) {
    let Some((a, b)) = old.split_at_checked(at) else {
      continue;
    };
    let (mut a, b) = (read(a, tail), read(b, tail));
    if !b.0.is_empty() && !a.0.is_empty() {
      a.0.extend(b.0);
      a.1.extend(b.1);
      assert_eq!(a, (found.clone(), items.clone()));
    }
  }
  let (_, new) = read(&new, tail);
  for first in [None, found.first().map(|p| p.id)] {
    for fence in [false, true] {
      let Some(done) = change(&old, first.filter(|_| !new.is_empty()), &new, tail, fence) else {
        continue;
      };
      assert_eq!(apply(&old, &done.edits), done.raw);
      assert_eq!(read(&done.raw, tail), (done.pieces, done.items.clone()));
      assert!(same_items(&done.items, &new));
      assert!(!fence || new.is_empty() || done.raw.ends_with(FENCE));
    }
  }
}

#[cfg(test)]
mod tests;
