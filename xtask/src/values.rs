//! Colours and icon paths belong into `oxnote-ui`, which every platform reads. In the shells only those listed here may
//! stand, with the reason. It looks for how a colour or a path is written and does not understand the code: a named
//! colour in a script or numbers put together elsewhere are not noticed. The end of a Rust file from its tests on
//! is not looked at.

use std::path::{Path, PathBuf};

use crate::Finding;

const RUST: [&str; 2] = ["crates/oxnote-desktop/src", "crates/oxnote-web/src"];

const LASSO: &str = "the line of the lasso on the page: part of the canvas, the same in both themes";
const INK: &str = "ink: the text a page starts with";

/// File, text, how often it is there and why.
const ELSEWHERE: &[(&str, &str, usize, &str)] = &[
  (
    "web/index.html",
    r##"content="#161617""##,
    1,
    "needed before any file is there; web/test/shell.js compares it with --rail",
  ),
  (
    "web/index.html",
    r##""#f4f6fa" : "#161617""##,
    1,
    "needed before any file is there; web/test/shell.js compares them with --rail",
  ),
  (
    "web/shell.css",
    "background: var(--bad-fill); color: #fff;",
    2,
    "white on what deletes, in both themes; oxnote-ui tests its contrast",
  ),
  (
    "web/shell.css",
    "color-mix(in srgb, var(--bad-fill), #000 14%)",
    1,
    "darker under the pointer, made from the shared colour",
  ),
  (
    "web/shell.css",
    "inset 0 0 0 1px rgb(255 255 255 / .28), 0 0 0 1px rgb(0 0 0 / .12)",
    1,
    "the outline of an ink colour, light and dark because the ink can be either",
  ),
  (
    "web/shell.css",
    ".sample svg { background: #fff;",
    1,
    "the stroke sample lies on paper, in both themes",
  ),
  (
    "web/shell.css",
    "background: rgb(60 60 64 / .62)",
    1,
    "the scroll bar lies over the page, which is paper in both themes",
  ),
  (
    "web/shell.css",
    "background: rgb(40 40 44 / .82)",
    1,
    "the same scroll bar while it is held",
  ),
  (
    "web/icons.js",
    r##"`fill='${solid ? "#000" : "none"}' stroke='#000' stroke-width='2'`"##,
    1,
    "a mask: only what is covered counts, not the colour",
  ),
  (
    "web/icons.js",
    r#""M6 14Q20 1 30 10T54 6""#,
    1,
    "the stroke sample, not an icon",
  ),
  (
    "web/beat-switch.js",
    "background:rgba(12,14,18,.88);color:#f3f5f8;",
    1,
    "the switch for measurements, which users never see",
  ),
  (
    "crates/oxnote-desktop/src/app/chrome.rs",
    "[[rgb(0xc42b1c), rgb(0xffffff)], [rgba(0xc42b1ce6), rgba(0xffffffb3)]]",
    1,
    "the button that closes a window, as Windows 11 has it",
  ),
  (
    "crates/oxnote-desktop/src/pen.rs",
    "Color::rgba(60, 110, 210, 220)",
    1,
    LASSO,
  ),
  (
    "crates/oxnote-web/src/viewer.rs",
    "Color::rgba(60, 110, 210, 220)",
    1,
    LASSO,
  ),
  ("crates/oxnote-desktop/src/app.rs", "Color::rgb(20, 20, 20)", 1, INK),
  ("crates/oxnote-web/src/viewer.rs", "Color::rgb(20, 20, 20)", 1, INK),
];

pub fn check(files: &[(PathBuf, Vec<u8>)]) -> Vec<Finding> {
  let mut findings = Vec::new();
  let mut seen = vec![false; ELSEWHERE.len()];
  for (path, bytes) in files {
    let Some(rust) = shell(path) else { continue };
    let name = path.to_string_lossy().replace('\\', "/");
    let mut text = code(&String::from_utf8_lossy(bytes), rust);
    for (i, (_, listed, wanted, _)) in ELSEWHERE.iter().enumerate().filter(|(_, e)| e.0 == name) {
      seen[i] = true;
      let there = text.matches(listed).count();
      if there != *wanted {
        findings.push(Finding {
          path: path.clone(),
          line: 0,
          what: format!("{there} times `{listed}`, {wanted} are listed in xtask/src/values.rs"),
        });
      }
      text = text.replace(listed, "");
    }
    for (n, line) in text.lines().enumerate() {
      if let Some(what) = value(line, rust) {
        findings.push(Finding {
          path: path.clone(),
          line: n + 1,
          what: format!("{what}: take it from oxnote-ui, or list it with a reason in xtask/src/values.rs"),
        });
      }
    }
  }
  for (file, listed, ..) in ELSEWHERE.iter().zip(seen).filter(|(_, seen)| !seen).map(|(e, _)| e) {
    findings.push(Finding {
      path: file.into(),
      line: 0,
      what: format!("the file is gone, but `{listed}` is listed in xtask/src/values.rs"),
    });
  }
  findings
}

/// Whether the file is one of a shell, and if so whether it is Rust.
fn shell(path: &Path) -> Option<bool> {
  let ends = path.extension()?.to_str()?;
  if path.parent() == Some(Path::new("web")) {
    return ["js", "ts", "css", "html"].contains(&ends).then_some(false);
  }
  (ends == "rs" && RUST.iter().any(|dir| path.starts_with(dir))).then_some(true)
}

/// Without comments, with the same lines.
fn code(text: &str, rust: bool) -> String {
  let mut out = String::new();
  let mut end = None;
  let mut lines = text.lines().peekable();
  while let Some(line) = lines.next() {
    if rust && line == "#[cfg(test)]" && lines.peek().is_some_and(|next| next.split(' ').any(|w| w == "mod")) {
      break;
    }
    let mut rest = line;
    while !rest.is_empty() {
      if let Some(close) = end {
        let Some((_, after)) = rest.split_once(close) else {
          break;
        };
        (rest, end) = (after, None);
        continue;
      }
      // behind anything but a space it is part of a text: `image/*`, `https://`
      let opens = |mark: &str| {
        let mut at = rest.match_indices(mark).map(|(i, _)| i);
        at.find(|i| rest[..*i].chars().next_back().is_none_or(char::is_whitespace))
      };
      let first = [("//", None), ("/*", Some("*/")), ("<!--", Some("-->"))]
        .into_iter()
        .filter_map(|(mark, close)| Some((opens(mark)?, mark.len(), close)))
        .min_by_key(|(at, ..)| *at);
      let Some((at, long, close)) = first else {
        out.push_str(rest);
        break;
      };
      out.push_str(&rest[..at]);
      if close.is_none() {
        break;
      }
      (rest, end) = (&rest[at + long..], close);
    }
    out.push('\n');
  }
  out
}

/// What is written in this line as a value of its own.
fn value(line: &str, rust: bool) -> Option<&'static str> {
  let hex = |at: usize| line[at..].bytes().take_while(u8::is_ascii_hexdigit).count();
  let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '-');
  let alone = |from: usize, to: usize| !word(line[..from].chars().next_back()) && !word(line[to..].chars().next());
  let hash = line.match_indices('#').any(|(i, _)| {
    let n = hex(i + 1);
    [3, 4, 6, 8].contains(&n) && !word(line[i + 1 + n..].chars().next())
  });
  let number = rust
    && line.match_indices("0x").any(|(i, _)| {
      let n = hex(i + 2);
      [6, 8].contains(&n) && alone(i, i + 2 + n)
    });
  // CSS knows no case
  let lower = if rust {
    line.to_string()
  } else {
    line.to_ascii_lowercase()
  };
  let call = ["rgb", "rgba", "hsl", "hsla", "hwb", "lab", "lch", "oklab", "oklch"]
    .iter()
    .any(|name| {
      lower.match_indices(&format!("{name}(")).any(|(i, all)| {
        let inside = lower[i + all.len()..].trim_start();
        let first = |c: char| c.is_ascii_digit() || ".-+".contains(c);
        // `rgba(0)` is no colour at all
        alone(i, i + name.len()) && inside.starts_with(first) && !(rust && inside.starts_with("0)"))
      })
    });
  let named = !rust
    && ["white", "black"]
      .iter()
      .any(|name| line.match_indices(name).any(|(i, _)| alone(i, i + name.len())));
  let path = line.match_indices('M').any(|(i, _)| {
    line[..i].ends_with(['"', '\'', '`'])
      && line[i + 1..]
        .trim_start_matches([' ', '-', '.'])
        .starts_with(|c: char| c.is_ascii_digit())
  });
  if hash || number || call || named {
    Some("a colour")
  } else {
    path.then_some("the path of an icon")
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn shells(file: &str, more: &str) -> Vec<(PathBuf, Vec<u8>)> {
    let mut files: Vec<(PathBuf, Vec<u8>)> = Vec::new();
    for (file, listed, n, _) in ELSEWHERE {
      let text = format!("{listed}\n").repeat(*n);
      match files.iter_mut().find(|(p, _)| p == Path::new(file)) {
        Some((_, all)) => all.extend(text.bytes()),
        None => files.push((file.into(), text.into_bytes())),
      }
    }
    files.push((file.into(), more.as_bytes().to_vec()));
    files
  }

  #[test]
  fn a_value_of_its_own_is_reported_with_its_line() {
    for (file, text) in [
      ("web/new.css", "a { color: #1b1b1d; }"),
      ("web/new.css", "a { color: rgb(27 27 29 / .5); }"),
      ("web/new.css", "a { background: white; }"),
      ("web/new.css", "a { color: hsl(20 10% 5%); }"),
      ("web/new.css", "a { color: RGB(255 0 0); }"),
      ("web/new.css", "a { color: hsl(-30 80% 50%); }"),
      ("web/new.html", r##"<i style="color:#fff">"##),
      ("web/new.js", "x.style.color = `rgba(1, 2, 3, .4)`;"),
      ("web/new.ts", r#"const path = "M3 4h18v16H3z";"#),
      ("crates/oxnote-desktop/src/app/new.rs", ".bg(rgb(0x1b1b1d))"),
      ("crates/oxnote-desktop/src/app/new.rs", "const GREY: u32 = 0x1b1b1d;"),
      ("crates/oxnote-desktop/src/app/new.rs", ".bg(hsla(0.5, 0.1, 0.2, 1.0))"),
      ("crates/oxnote-desktop/src/app/new.rs", r#"icon("M4 12H20")"#),
      ("crates/oxnote-web/src/new.rs", "Color::rgb(1, 2, 3)"),
    ] {
      let found = check(&shells(file, &format!("first\n{text}\n")));
      assert_eq!((found.len(), found[0].line), (1, 2), "{file}: {text}: {found:?}");
      assert_eq!(found[0].path, Path::new(file));
    }
  }

  #[test]
  fn what_only_looks_like_one_passes() {
    for (file, text) in [
      (
        "web/new.css",
        "/* was #1b1b1d,\n rgb(1 2 3) */ a { color: var(--fg); white-space: nowrap }",
      ),
      (
        "web/new.css",
        "#added a, #here { color: color-mix(in srgb, var(--fg) 24%, transparent) }",
      ),
      ("web/new.html", "<!-- #fff --> <a href=\"#menu\">"),
      (
        "web/new.js",
        "// #1b1b1d\nconst rgba = tile.rgba(); // \"M3 4h18\"\nconst M = \"Mail\";",
      ),
      (
        "crates/oxnote-desktop/src/app/new.rs",
        ".bg(rgba(0)).bg(rgb(p.panel)) // 0x1b1b1d\nif flags & 0x1F != 0 {}",
      ),
      (
        "crates/oxnote-web/src/new.rs",
        "fn a() {}\n#[cfg(test)]\nmod tests {\n  const RED: &str = \"#ff0a00\";\n}",
      ),
      ("web/test/new.js", "const red = \"#ff0a00\";"),
      ("crates/oxnote-ui/src/new.rs", "Rgba(0x1b1b1dff)"),
    ] {
      assert_eq!(check(&shells(file, text)), [], "{file}: {text}");
    }
  }

  #[test]
  fn an_exception_that_is_not_used_is_reported() {
    let mut files = shells("web/new.css", "");
    files[0].1.clear();
    assert!(!check(&files).is_empty());
    files.remove(0);
    let found = check(&files);
    assert!(
      !found.is_empty() && found.iter().all(|f| f.what.contains("is gone")),
      "{found:?}"
    );
  }
}
