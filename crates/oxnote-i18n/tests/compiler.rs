#[path = "../generator.rs"]
mod generator;

fn compile(en: &str, de: &str, partial: bool) -> Result<String, String> {
  generator::generate(
    &[
      ("en".into(), format!("# @name English\n{en}")),
      ("de".into(), format!("# @name Deutsch\n{de}")),
    ],
    partial,
  )
}

#[test]
fn schema_errors() {
  let plural = "x = { $n ->\n [one] A\n *[other] B\n}";
  for (en, de, why) in [
    ("x = a", "", "missing x"),
    ("x = a", "x_y = b", "lowercase"),
    (plural, "x = { $n ->\n [one] { $id }\n *[other] B\n}", "same arguments"),
    ("x = a", "x = b\ny = c", "unknown message"),
    ("x = a", "x = b\nx = c", "duplicate"),
    ("x = a", "x = { $unknown }", "expected"),
    ("x = { $a } { $b }", "x = { $a }", "expected"),
    ("x = { NUMBER($n) }", "x = { $n }", "expected"),
    (plural, "x = { $n }", "expected"),
    (plural, "x = { $n ->\n [onee] A\n *[other] B\n}", "invalid plural"),
    (plural, "x = { $n ->\n *[other] B\n}", "missing plural"),
    (plural, "x = { $n ->\n *[one] A\n [other] B\n}", "invalid plural"),
    (
      plural,
      "x = { $n ->\n [one] A\n [one] C\n *[other] B\n}",
      "invalid plural",
    ),
    (plural, "x = { $n ->\n [1] A\n *[other] B\n}", "expected plural"),
    (
      plural,
      "x = { $n ->\n [one] { $n ->\n  [one] A\n *[other] B\n }\n *[other] C\n}",
      "nested plural",
    ),
    (
      plural,
      "x = before { $n ->\n [one] A\n *[other] B\n} after",
      "unsupported",
    ),
    ("x = a", "x = { FOO($v) }", "unsupported"),
    ("x = a", "x = { NUMBER(3) }", "expected NUMBER"),
    ("x = a", "x = { $a } { NUMBER($a) }", "inconsistent"),
    ("x = a", "x = { $a-b }", "invalid variable"),
    ("x = a", "x = b\n .attr = c", "attributes"),
    ("x = a", "-brand = b", "terms"),
    ("x = a", "x = {", ""),
  ] {
    let e = compile(en, de, false).unwrap_err();
    assert!(e.starts_with("locales/de/main.ftl:") && e.contains(why), "{de}: {e}");
  }
  assert!(compile("x = hello", "", true).unwrap().contains("Lang::De=>\"hello\""));
  assert!(compile("x = hello", "y = wrong", true).is_err());
  assert!(compile("x = { $a } { $b }", "x = { $b } { $a }", false).is_ok());
}

#[test]
fn locale_errors() {
  let en = ("en".to_string(), "# @name English\nx = Hello".to_string());
  let region = ("en-us".to_string(), en.1.clone());
  assert!(
    generator::generate(&[en.clone(), en.clone()], false)
      .unwrap_err()
      .contains("duplicate locale")
  );
  assert!(
    generator::generate(&[en.clone(), region, ("en-US".into(), en.1)], false)
      .unwrap_err()
      .contains("duplicate language")
  );
  for (tag, src, why) in [
    ("de", "# @name Deutsch", "English required"),
    ("en", "x = label", "@name"),
    ("fr", "# @name Français", "plural rule"),
  ] {
    assert!(
      generator::generate(&[(tag.into(), src.into())], false)
        .unwrap_err()
        .contains(why)
    );
  }
}

#[test]
fn other_keeps_count() {
  let numbered = "x = { $n ->\n [one] One\n *[other] { $n } files\n}";
  let implicit = "x = { $n ->\n [one] One\n *[other] Files\n}";
  for (en, de) in [(numbered, implicit), (implicit, numbered)] {
    assert!(compile(en, de, false).unwrap_err().contains("other"));
  }
}

#[test]
fn named_arguments() {
  let src = "pdf-large = { NUMBER($width) } x { NUMBER($height) }";
  let code = compile(src, src, false).unwrap();
  assert!(code.contains("pub struct PdfLarge") && code.contains("pub width:u64") && code.contains("pub height:u64"));
}

#[test]
fn causes_leave_punctuation_to_the_caller() {
  for dir in std::fs::read_dir("locales").unwrap() {
    let path = dir.unwrap().path().join("main.ftl");
    let src = std::fs::read_to_string(&path).unwrap();
    let mut cause = false;
    for line in src.lines() {
      if !line.starts_with(char::is_whitespace) {
        cause = ["store-", "editor-", "pdf-", "key-", "sync-header ", "sync-log "]
          .iter()
          .any(|prefix| line.starts_with(prefix));
      }
      assert!(!cause || !line.trim_end().ends_with('.'), "{}: {line}", path.display());
    }
  }
}

#[test]
fn string_literal_error() {
  assert!(
    compile("x = a", r#"x = { "{" }"#, false)
      .unwrap_err()
      .contains("string literal")
  );
}
