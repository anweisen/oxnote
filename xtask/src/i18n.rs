//! Heuristic check of literal text in shell UI calls. Keep each allowance at the current count or lower.

use crate::Finding;
use std::{
  collections::{BTreeMap, HashSet},
  path::PathBuf,
};

const ALLOWED: &[(&str, usize)] = &[];

fn quoted(s: &str) -> bool {
  s.starts_with(['"', '\'', '\x60'])
}

fn tokens(mut src: &str, js: bool) -> Vec<&str> {
  let mut out = Vec::new();
  while !src.is_empty() {
    if src.starts_with("//") {
      src = src.split_once('\n').map_or("", |(_, tail)| tail);
      continue;
    }
    if src.starts_with("/*") {
      src = src.split_once("*/").map_or("", |(_, tail)| tail);
      continue;
    }
    let c = src.chars().next().unwrap();
    let mut end = c.len_utf8();
    let regex = js
      && c == '/'
      && matches!(
        out.last().copied(),
        None | Some("=" | "(" | "," | "[" | "!" | ":" | "return" | ">")
      );
    if !js && src.starts_with("'\"'") {
      end = 3;
    } else if regex || c == '"' || js && matches!(c, '\'' | '\x60') {
      let mut escaped = false;
      let mut braces = 0;
      let mut class = false;
      for ch in src[end..].chars() {
        end += ch.len_utf8();
        if !escaped && c == '\x60' {
          if ch == '{' {
            braces += 1;
          }
          if ch == '}' && braces > 0 {
            braces -= 1;
          }
        }
        if regex && !escaped && matches!(ch, '[' | ']') {
          class = ch == '[';
        }
        if !escaped && ch == c && braces == 0 && !class {
          break;
        }
        escaped = !escaped && ch == '\\';
      }
    } else if c.is_alphanumeric() || c == '_' {
      end = src
        .find(|x: char| !x.is_alphanumeric() && x != '_')
        .unwrap_or(src.len());
    }
    if !c.is_whitespace() {
      out.push(&src[..end]);
    }
    src = &src[end..];
  }
  out
}

fn words(token: &str) -> bool {
  let mut depth = 0;
  let mut letters = 0;
  for c in token.chars() {
    match c {
      '{' => depth += 1,
      '}' if depth > 0 => depth -= 1,
      _ if depth == 0 && c.is_alphabetic() => letters += 1,
      _ => {}
    }
  }
  letters >= 2
}

fn literals(src: &str, js: bool, wasm: bool, broad: bool) -> Vec<&str> {
  let t = tokens(src, js);
  let mut hits = HashSet::new();
  let mut skip = 0;
  for i in 0..t.len() {
    if i < skip {
      continue;
    }
    let rest = &t[i..];
    if !js
      && (rest.starts_with(&["#", "[", "cfg", "(", "test", ")", "]"]) || rest.starts_with(&["#", "[", "test", "]"]))
    {
      let mut depth = 0;
      for (j, &token) in rest.iter().enumerate() {
        if token == "{" {
          depth += 1;
        }
        if token == "}" {
          depth -= 1;
        }
        if depth == 0 && matches!(token, "}" | ";") {
          skip = i + j + 1;
          break;
        }
      }
      continue;
    }
    let ignored = match rest {
      ["console", ".", _, "(", ..] if js => Some((3, "(", ")")),
      [
        "querySelector" | "querySelectorAll" | "matches" | "closest" | "matchMedia" | "expect" | "font_family",
        "(",
        ..,
      ] => Some((1, "(", ")")),
      [name, "!", "(", ..]
        if !js && (*name == "path" || name.starts_with("assert") || matches!(*name, "eprintln" | "println")) =>
      {
        Some((2, "(", ")"))
      }
      ["#", "[", ..] if !js => Some((1, "[", "]")),
      _ => None,
    };
    if let Some((start, open, close)) = ignored {
      let mut depth = 0;
      for (j, &token) in rest.iter().enumerate().skip(start) {
        if token == open {
          depth += 1;
        }
        if token == close {
          depth -= 1;
        }
        if depth == 0 {
          skip = i + j + 1;
          break;
        }
      }
      continue;
    }
    if broad
      && quoted(t[i])
      && words(t[i])
      && t[i].split_whitespace().nth(1).is_some()
      && !t[i].starts_with("\"<svg ")
      && !t[i].ends_with("}px\x60")
      && !t[i].starts_with("\x60calc(")
    {
      hits.insert(i);
    }
    if i >= 2 && t[i - 2] == "worker" && t[i - 1] == "." && t[i] == "ask" {
      continue;
    }
    let (start, mut arg) = match rest {
      ["Error", "(", ..] if js && broad => (2, 0),
      ["notice" | "status" | "ask" | "openMenu" | "append", "(", ..] if js => (2, 0),
      [
        "textContent" | "innerText" | "innerHTML" | "title" | "placeholder" | "ariaLabel" | "hint" | "hintCut",
        "=",
        next,
        ..,
      ] if js && *next != "=" => (2, 0),
      [
        "setAttribute",
        "(",
        "\"aria-label\"" | "'aria-label'" | "\"title\"" | "'title'",
        ",",
        ..,
      ] if js => (4, 0),
      ["label" | "title" | "why" | "reason" | "cancel" | "other", ":", ..] if js => (2, 0),
      ["child" | "aria_label" | "feedback" | "fail" | "lose", "(", ..] if !js && !wasm => (2, 0),
      ["button" | "toggle", "(", ..] if !js && !wasm => (2, 1),
      ["tooltip" | "ok_or" | "new_static", "(", ..] if !js => (2, 0),
      ["SharedString", ":", ":", "from", "(", ..] | ["JsValue", ":", ":", "from_str", "(", ..] if !js => (5, 0),
      ["js_err" | "Err", "(", ..] if wasm => (2, 0),
      ["format", "!", "(", ..] if wasm => (3, 0),
      _ => continue,
    };
    let mut depth = 0;
    for (j, &token) in rest.iter().enumerate().skip(start) {
      match token {
        "," if depth == 0 && arg > 0 => arg -= 1,
        "," | ";" | ")" | "]" | "}" if depth == 0 => break,
        "(" | "[" | "{" => depth += 1,
        ")" | "]" | "}" => depth -= 1,
        _ if arg == 0
          && quoted(token)
          && words(token)
          && (depth == 0
            || rest[j - 1] == "(" && j > 1 && rest[j - 2] == "!"
            || rest[j - 1] == ">"
            || rest[j - 1] == "{"
            || rest[j - 1] == "?")
          && !(wasm && token.contains('/') && !token.contains(' ')) =>
        {
          hits.insert(i + j);
        }
        _ => {}
      }
    }
  }
  t.into_iter()
    .enumerate()
    .filter_map(|(i, v)| hits.contains(&i).then_some(v))
    .collect()
}

fn html(mut src: &str) -> Vec<&str> {
  let mut hits = Vec::new();
  while let Some((text, tail)) = src.split_once('<') {
    if text.contains(|c: char| c.is_ascii_alphabetic()) {
      hits.push(text.trim());
    }
    if tail.starts_with("!--") {
      src = tail.split_once("-->").map_or("", |(_, s)| s);
      continue;
    }
    if let Some(tag) = ["style", "script"].into_iter().find(|t| tail.starts_with(t)) {
      src = tail.split_once(&format!("</{tag}>")).map_or("", |(_, s)| s);
      continue;
    }
    let Some((tag, after)) = tail.split_once('>') else {
      break;
    };
    src = after;
    for name in [
      "title",
      "aria-label",
      "aria-description",
      "placeholder",
      "data-words",
      "data-hint",
      "data-hint-cut",
    ] {
      if let Some(value) = tag.match_indices(name).find_map(|(i, _)| {
        let (before, tail) = tag.split_at(i);
        before
          .ends_with(char::is_whitespace)
          .then(|| tail[name.len()..].trim_start().strip_prefix('='))
          .flatten()
      }) {
        let value = value.trim_start();
        if let Some(q @ ('"' | '\'')) = value.chars().next()
          && let Some((s, _)) = value[1..].split_once(q)
          && s.contains(|c: char| c.is_ascii_alphabetic())
        {
          hits.push(s);
        }
      }
    }
  }
  hits
}

fn scan<'a>(path: &str, src: &'a str) -> Vec<&'a str> {
  if path == "web/index.html" {
    html(src)
  } else if path.starts_with("web/") && path.ends_with(".js") && path.matches('/').count() == 1 {
    let broad = matches!(
      path,
      "web/main.js"
        | "web/shell.js"
        | "web/settings.js"
        | "web/tree.js"
        | "web/notices.js"
        | "web/menu.js"
        | "web/modal.js"
        | "web/hints.js"
        | "web/keys.js"
    );
    literals(src, true, false, broad)
  } else if path.ends_with(".rs")
    && ["desktop", "ui", "web"]
      .iter()
      .any(|name| path.starts_with(&format!("crates/oxnote-{name}/src/")))
  {
    let broad = matches!(
      path.strip_prefix("crates/oxnote-desktop/src/"),
      Some("app.rs" | "app/chrome.rs" | "app/messages.rs" | "sync_panel.rs" | "load.rs")
    );
    literals(src, false, path.starts_with("crates/oxnote-web/"), broad)
  } else {
    Vec::new()
  }
}

pub fn check(files: &[(PathBuf, Vec<u8>)]) -> Vec<Finding> {
  compare(files, ALLOWED)
}

fn compare(files: &[(PathBuf, Vec<u8>)], limits: &[(&str, usize)]) -> Vec<Finding> {
  let mut findings = Vec::new();
  let mut allowed: BTreeMap<_, _> = limits.iter().copied().collect();
  let mut references = HashSet::new();
  let mut keys = Vec::new();
  for (path, bytes) in files {
    let name = path.to_string_lossy();
    let Ok(src) = std::str::from_utf8(bytes) else { continue };
    if name == "crates/oxnote-i18n/locales/en/main.ftl" {
      for (i, line) in src.lines().enumerate() {
        if line.starts_with(|c: char| c.is_ascii_alphabetic())
          && let Some((key, _)) = line.split_once('=')
        {
          keys.push((path, i + 1, key.trim().replace('-', "_")));
        }
      }
    }
    if name.starts_with("crates/") && name.contains("/src/") && name.ends_with(".rs")
      || name.starts_with("web/")
        && name.matches('/').count() == 1
        && (name.ends_with(".js") || name.ends_with(".html"))
    {
      for prefix in [
        "msg::",
        "t.",
        "data-i18n=\"",
        "data-i18n-hint=\"",
        "data-i18n-aria=\"",
        "data-i18n-description=\"",
        "data-i18n-placeholder=\"",
        "data-i18n-words=\"",
      ] {
        for (offset, _) in src.match_indices(prefix) {
          if src[..offset].ends_with(|c: char| c.is_alphanumeric() || c == '_') {
            continue;
          }
          let part = &src[offset + prefix.len()..];
          references.insert(
            part
              .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
              .next()
              .unwrap(),
          );
        }
      }
    }
    let expected = allowed.remove(name.as_ref()).unwrap_or_default();
    let mut hits = Vec::new();
    for literal in scan(&name, src) {
      let offset = literal.as_ptr() as usize - src.as_ptr() as usize;
      let line = src[..offset].bytes().filter(|&b| b == b'\n').count() + 1;
      let content = src.lines().nth(line - 1).unwrap_or_default();
      if matches!(
        literal.trim_matches(['"', '\'']),
        "oxnote" | "SIL Open Font License 1.1"
      ) || content.contains("// i18n-ok:")
        || content.contains("<!-- i18n-ok:")
      {
        continue;
      }
      hits.push(Finding {
        path: path.clone(),
        line,
        what: format!("untranslated UI text: {literal}"),
      });
    }
    if expected != hits.len() {
      findings.push(Finding {
        path: path.clone(),
        line: 0,
        what: format!("{} untranslated, expected {expected}", hits.len()),
      });
      if hits.len() > expected {
        findings.extend(hits);
      }
    }
  }
  for (name, _) in allowed {
    findings.push(Finding {
      path: name.into(),
      line: 0,
      what: "remove stale allowance".into(),
    });
  }
  for (path, line, key) in keys {
    if !references.contains(key.as_str()) {
      findings.push(Finding {
        path: path.clone(),
        line,
        what: format!("unused message {key}"),
      });
    }
  }
  findings
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn detects_ui_literals() {
    assert_eq!(
      html(
        r#"<script>skip()</script><style>body{}</style><!-- ignore -->
      <p title='Tip' aria-label="Read" aria-description="Desc" data-words="word"
        data-hint="Hint" data-hint-cut="Cut" placeholder="Search">Text</p><p data-i18n-hint="another"></p>"#
      ),
      ["Tip", "Read", "Desc", "Search", "word", "Hint", "Cut", "Text"]
    );
    let js = r#"status(
    "Oops"); notice('Note'); ask("Sure?"); openMenu("Menu");
    el.textContent = `Hello ${name}`; el.title="Title"; el.placeholder='Type'; el.ariaLabel="Close";
    el.setAttribute("aria-label","More");
    f({label: "One",why:"Two", reason:"Three",cancel:"Four",other:"Five"});
    // notice("ignored");
    el.title=t.name; status(t.ready,"info"); el.textContent="+";"#;
    assert_eq!(literals(js, true, false, false).len(), 14);
    let desktop = r#"p.button("id","Open"); p.toggle("id","Choose",true); self.lose("Lost");
    self.feedback(format!("Saved {n}")); self.fail("Failed"); el.child("Text").aria_label("Title");
    #[cfg(test)] mod tests { fn example(){ el.child("ignored"); } }
    println!("Log"); el.child(msg::open(lang));"#;
    assert_eq!(literals(desktop, false, false, false).len(), 7);
    assert_eq!(
      literals(
        r#"js_err("Bad"); Err("Failed".into()); format!("Oops {n}");"#,
        false,
        true,
        false
      )
      .len(),
      3
    );
  }

  #[test]
  fn exact_counts_and_dead_keys() {
    let files = vec![
      (
        "web/ui.js".into(),
        b"status('Allowed'); // i18n-ok: brand\nstatus('Problem'); status(t.used);".to_vec(),
      ),
      ("web/test/test.js".into(), b"notice('skip');".to_vec()),
      (
        "crates/oxnote-i18n/locales/en/main.ftl".into(),
        b"used = Yes\nunused = No".to_vec(),
      ),
    ];
    let run = |n| compare(&files, &[("web/ui.js", n)]);
    assert_eq!(run(1).len(), 1);
    assert_eq!(run(1)[0].what, "unused message unused");
    assert_eq!(run(2).len(), 2);
    assert_eq!(run(0).len(), 3);
    assert_eq!(run(0)[1].line, 2);
    assert_eq!(compare(&[], &[("gone", 2)]).len(), 1);
  }

  #[test]
  fn text_outside_calls_and_after_quotes() {
    let js = r#"const re = /["']/; notice('Lost'); const list=['New group','New section']; el.append("Save");
    console.warn("Ignore me"); el.querySelector("a b"); el.innerText="Type"; new Error("Missing");
    el.setAttribute("title","Open"); const o={title:"Cancel"};"#;
    assert_eq!(scan("web/settings.js", js).len(), 8);
    let rs = r##"let c='"'; self.fail("Gone"); let a="Not saved"; el.tooltip("Hover");
      SharedString::new_static("Open"); eprintln!("Ignore me"); assert_eq!(a,"Ignore me"); #[doc="not text"]"##;
    assert_eq!(scan("crates/oxnote-desktop/src/app.rs", rs).len(), 4);
    assert_eq!(
      scan("crates/oxnote-ui/src/menus.rs", rs).len(),
      scan("crates/oxnote-desktop/src/app/card.rs", rs).len()
    );
    assert!(!scan("crates/oxnote-ui/src/menus.rs", rs).is_empty());
    assert_eq!(
      scan(
        "crates/oxnote-web/src/lib.rs",
        r#"v.ok_or("Lost"); JsValue::from_str("Failed");"#
      )
      .len(),
      2
    );
  }
}
