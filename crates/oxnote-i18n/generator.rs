use std::collections::{BTreeMap, BTreeSet};

use fluent_syntax::ast::{
  Entry, Expression, InlineExpression as Inline, Pattern, PatternElement as Element, VariantKey,
};

type Args = BTreeMap<String, &'static str>;

struct Message {
  line: usize,
  args: Args,
  code: String,
  js: String,
  implicit_other: Option<String>,
}

struct Locale {
  name: String,
  variant: String,
  messages: BTreeMap<String, Message>,
}

/// A message as Rust and as JavaScript.
struct Code {
  rust: String,
  js: String,
}

/// A JavaScript string literal.
fn quoted(text: &str) -> String {
  let mut out = String::from("\"");
  for c in text.chars() {
    match c {
      '"' | '\\' => out.extend(['\\', c]),
      '\n' => out.push_str("\\n"),
      '<' => out.push_str("\\x3c"),
      c if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') => out.push_str(&format!("\\u{:04x}", u32::from(c))),
      c => out.push(c),
    }
  }
  out.push('"');
  out
}

const PSEUDO: &str = "#[cfg(any(debug_assertions,test,feature=\"pseudo\"))]";

fn accent(text: &str) -> String {
  let mut out = String::new();
  for (i, c) in text.chars().enumerate() {
    let c = match c {
      'a' => 'á',
      'e' => 'ë',
      'i' => 'ï',
      'o' => 'ö',
      'u' => 'ü',
      's' => 'š',
      'n' => 'ñ',
      'A' => 'Á',
      'E' => 'Ë',
      'I' => 'Ï',
      'O' => 'Ö',
      'U' => 'Ü',
      c => c,
    };
    out.push(c);
    if i % 3 == 1 && c.is_alphabetic() {
      out.push(c);
    }
  }
  out
}

fn pattern(
  p: &Pattern<&str>,
  args: &mut Args,
  pseudo: bool,
  selector: Option<&str>,
  implicit_other: &mut Option<String>,
) -> Result<Code, String> {
  if let [
    Element::Placeable {
      expression: Expression::Select {
        selector: Inline::VariableReference { id },
        variants,
      },
    },
  ] = p.elements.as_slice()
  {
    if selector.is_some() {
      return Err("nested plural".into());
    }
    let n = id.name;
    if n.contains('-') {
      return Err("use underscores in variable names".into());
    }

    let mut arms = BTreeMap::new();
    for v in variants {
      let VariantKey::Identifier { name } = v.key else {
        return Err("expected plural category".into());
      };
      if !matches!(name, "one" | "other") || v.default != (name == "other") || arms.contains_key(name) {
        return Err(format!(
          "invalid plural category or default {name}, expected [one] and *[other]"
        ));
      }
      let mut branch = Args::new();
      let code = pattern(&v.value, &mut branch, pseudo, Some(n), implicit_other)?;
      if branch.insert(n.into(), "u64").is_none() && name == "other" {
        *implicit_other = Some(n.into());
      }
      if !args.is_empty() && *args != branch {
        return Err("plural branches must use the same arguments".into());
      }
      *args = branch;
      arms.insert(name, code);
    }
    let (Some(one), Some(other)) = (arms.get("one"), arms.get("other")) else {
      return Err("missing plural category".into());
    };
    return Ok(Code {
      rust: format!("if super::one(arg_{n}) {{ {} }} else {{ {} }}", one.rust, other.rust),
      js: format!("arg_{n} === 1 ? {} : {}", one.js, other.js),
    });
  }
  let mut text = String::new();
  let mut js = Vec::new();
  let mut literal = String::new();
  let mut interpolated = false;
  for element in &p.elements {
    let (name, ty) = match element {
      Element::TextElement { value } => {
        let value = if pseudo { accent(value) } else { (*value).to_owned() };
        text.push_str(&value);
        literal.push_str(&value);
        continue;
      }
      Element::Placeable {
        expression: Expression::Inline(Inline::VariableReference { id }),
      } => (id.name, if selector == Some(id.name) { "u64" } else { "&str" }),
      Element::Placeable {
        expression: Expression::Inline(Inline::FunctionReference { id, arguments }),
      } if id.name == "NUMBER" && arguments.named.is_empty() => {
        let [Inline::VariableReference { id }] = arguments.positional.as_slice() else {
          return Err("expected NUMBER($var)".into());
        };
        (id.name, "u64")
      }
      Element::Placeable {
        expression: Expression::Inline(Inline::StringLiteral { .. }),
      } => return Err("unsupported string literal".into()),
      Element::Placeable {
        expression: Expression::Select { .. },
      } => return Err("unsupported embedded plural (a plural must fill the message)".into()),
      _ => return Err("unsupported Fluent expression".into()),
    };
    if name.contains('-') || args.insert(name.into(), ty).is_some_and(|old| old != ty) {
      return Err(format!("invalid variable or inconsistent type for {name}"));
    }
    interpolated = true;
    text.push_str(&format!("{{arg_{name}}}"));
    if !literal.is_empty() {
      js.push(quoted(&std::mem::take(&mut literal)));
    }
    // the number that chooses the plural form is grouped as the language does it
    js.push(if selector == Some(name) {
      format!("count(arg_{name})")
    } else {
      format!("String(arg_{name})")
    });
  }
  if pseudo {
    text = format!("[{text}]");
    literal.push(']');
    match js.first_mut() {
      Some(first) => *first = format!("\"[\" + {first}"),
      None => literal.insert(0, '['),
    }
  }
  if !literal.is_empty() || js.is_empty() {
    js.push(quoted(&literal));
  }
  Ok(Code {
    rust: if interpolated {
      format!("format!({text:?})")
    } else if selector.is_some() {
      format!("{text:?}.to_owned()")
    } else {
      format!("{text:?}")
    },
    js: js.join(" + "),
  })
}

fn parse(tag: &str, src: &str, pseudo: bool) -> Result<Locale, String> {
  let error = |line, why: &str| format!("locales/{tag}/main.ftl:{line}: {why}");
  let line = |pos: usize| {
    src.as_bytes()[..pos.min(src.len())]
      .iter()
      .filter(|&&c| c == b'\n')
      .count()
      + 1
  };
  let name = src
    .lines()
    .next()
    .and_then(|s| s.strip_prefix("# @name "))
    .map(str::trim)
    .filter(|s| !s.is_empty())
    .ok_or_else(|| error(1, "expected # @name Native Name"))?;
  if !matches!(tag.split('-').next(), Some("en" | "de"))
    || tag
      .split('-')
      .any(|s| s.is_empty() || !s.bytes().all(|c| c.is_ascii_alphanumeric()))
  {
    return Err(error(1, "invalid tag or missing plural rule"));
  }
  let resource = fluent_syntax::parser::parse(src)
    .map_err(|(_, errors)| error(line(errors[0].pos.start), &errors[0].to_string()))?;
  let mut messages = BTreeMap::new();
  for entry in resource.body {
    let m = match entry {
      Entry::Message(m) => m,
      Entry::Term(t) => {
        return Err(error(
          line(t.id.name.as_ptr() as usize - src.as_ptr() as usize),
          "terms unsupported",
        ));
      }
      _ => continue,
    };
    let id = m.id.name;
    let at = line(id.as_ptr() as usize - src.as_ptr() as usize);
    if id.contains('_') || id.bytes().any(|c| c.is_ascii_uppercase()) {
      return Err(error(at, "use lowercase message ids with hyphens"));
    }
    if !m.attributes.is_empty() || m.value.is_none() {
      return Err(error(at, "expected message value without attributes"));
    }
    let mut args = Args::new();
    let mut implicit_other = None;
    let code =
      pattern(&m.value.unwrap(), &mut args, pseudo, None, &mut implicit_other).map_err(|why| error(at, &why))?;
    if messages
      .insert(
        id.replace('-', "_"),
        Message {
          line: at,
          args,
          code: code.rust,
          js: code.js,
          implicit_other,
        },
      )
      .is_some()
    {
      return Err(error(at, "duplicate message"));
    }
  }
  let variant = tag
    .split('-')
    .map(|s| s[..1].to_uppercase() + &s[1..].to_lowercase())
    .collect();
  Ok(Locale {
    name: name.into(),
    variant,
    messages,
  })
}

struct Catalogs<'a> {
  locales: BTreeMap<&'a str, Locale>,
  pseudo: Locale,
}

/// Every catalog, checked against English.
fn catalogs(files: &[(String, String)], partial: bool) -> Result<Catalogs<'_>, String> {
  let mut locales = BTreeMap::new();
  let mut pseudo = None;
  for (tag, src) in files {
    let locale = parse(tag, src, false)?;
    if tag == "en" {
      pseudo = Some(parse(tag, src, true)?);
    }
    if locales.insert(tag.as_str(), locale).is_some() {
      return Err("duplicate locale".into());
    }
  }
  let en = locales.get("en").ok_or("locales/en/main.ftl:1: English required")?;
  let mut variants = Vec::new();
  for (tag, l) in &locales {
    if variants.contains(&&l.variant) {
      return Err(format!("locales/{tag}/main.ftl:1: duplicate language variant"));
    }
    variants.push(&l.variant);
    for (id, m) in &l.messages {
      let loc = format!("locales/{tag}/main.ftl:{}: {id}", m.line);
      let source = en.messages.get(id).ok_or_else(|| format!("{loc}: unknown message"))?;
      if source.implicit_other != m.implicit_other {
        return Err(format!("{loc}: expected the same count in [other] as English"));
      }
      if source.args != m.args {
        return Err(format!("{loc}: expected {:?}, got {:?}", source.args, m.args));
      }
    }
    if let Some(id) = en.messages.keys().find(|id| !partial && !l.messages.contains_key(*id)) {
      return Err(format!("locales/{tag}/main.ftl:1: missing {id}"));
    }
  }
  Ok(Catalogs {
    locales,
    pseudo: pseudo.ok_or("locales/en/main.ftl:1: English required")?,
  })
}

/// Which of `ids` the page's `sources` (path and text) name: `t.id` in a script that has the texts, `data-i18n*="id"`,
/// and every id that fits a template like `t[`tool_${name}`]`. A name that is none of them is an error.
fn used<'a>(sources: &[(String, String)], ids: &[&'a str]) -> Result<BTreeSet<&'a str>, String> {
  let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
  let mut used = BTreeSet::new();
  for (path, src) in sources {
    let mut named = Vec::new();
    if src.contains("oxLang") || src.contains("oxFailed") {
      for (at, _) in src.match_indices("t.") {
        if !src[..at].ends_with(|c: char| word(c) || c == '.' || c == '$') {
          let rest = &src[at + 2..];
          named.push(&rest[..rest.find(|c| !word(c)).unwrap_or(rest.len())]);
        }
      }
    }
    for (at, _) in src.match_indices("data-i18n") {
      let rest = src[at + "data-i18n".len()..].trim_start_matches(|c: char| c == '-' || c.is_ascii_lowercase());
      if let Some(value) = rest.strip_prefix("=\"") {
        named.push(&value[..value.find('"').unwrap_or(0)]);
      }
    }
    for id in named {
      let found = ids.iter().find(|have| **have == id);
      used.insert(*found.ok_or_else(|| format!("{path}: no message {id}"))?);
    }
    // a name built at run time: `prefix_${...}_suffix`, in `t[...]` or `dataset.i18n = ...`
    for before in ["t[`", "dataset.i18n = `"] {
      for (at, _) in src.match_indices(before) {
        let template = &src[at + before.len()..];
        let template = &template[..template.find('`').unwrap_or(0)];
        let (Some((prefix, rest)), Some((_, suffix))) = (template.split_once("${"), template.rsplit_once('}')) else {
          return Err(format!("{path}: cannot tell which messages `{template}` names"));
        };
        let fits: Vec<_> = ids
          .iter()
          .filter(|id| id.len() >= prefix.len() + suffix.len() && id.starts_with(prefix) && id.ends_with(suffix))
          .collect();
        if prefix.is_empty() || rest.is_empty() || fits.is_empty() {
          return Err(format!("{path}: no message fits `{template}`"));
        }
        used.extend(fits.into_iter().copied());
      }
    }
  }
  Ok(used)
}

/// The page's texts for the web viewer: each message its `sources` name, in every language, as a string or a function
/// with the arguments of the Rust one. `pseudo` adds the layout test language. Also the few lines that need nothing
/// else, for a page whose texts do not load. Run by `cargo xtask web-texts`.
pub fn javascript(
  files: &[(String, String)],
  sources: &[(String, String)],
  pseudo: bool,
) -> Result<(String, String), String> {
  let catalogs = catalogs(files, false)?;
  let ids: Vec<_> = catalogs.pseudo.messages.keys().map(String::as_str).collect();
  let used = used(sources, &ids)?;
  let mut failed = String::new();
  let mut languages = String::new();
  let mut out = String::new();
  let tables = catalogs.locales.iter().map(|(tag, l)| (*tag, l));
  for (tag, locale) in tables.chain(pseudo.then_some(("pseudo", &catalogs.pseudo))) {
    if tag != "pseudo" {
      languages.push_str(&format!("[{}, {}], ", quoted(tag), quoted(&locale.name)));
    }
    // grouping as in the language of the test
    let number = quoted(if tag == "pseudo" { "en" } else { tag });
    out.push_str(&format!("{}: ((count) => ({{\n", quoted(tag)));
    let alone: Vec<_> = ["load_failed", "load_again"]
      .iter()
      .filter_map(|id| Some(format!("{id}: {}", locale.messages.get(*id)?.js)))
      .collect();
    failed.push_str(&format!("{}: {{ {} }},\n", quoted(tag), alone.join(", ")));
    for (id, m) in locale.messages.iter().filter(|(id, _)| used.contains(id.as_str())) {
      let params: Vec<_> = m.args.keys().map(|k| format!("arg_{k}")).collect();
      let params = match params.as_slice() {
        [] => String::new(),
        [one] => format!("({one}) => "),
        many => {
          let fields: Vec<_> = m.args.keys().map(|k| format!("{k}: arg_{k}")).collect();
          debug_assert_eq!(many.len(), fields.len());
          format!("({{ {} }}) => ", fields.join(", "))
        }
      };
      out.push_str(&format!("{id}: {params}{},\n", m.js));
    }
    out.push_str(&format!("}}))((n) => n.toLocaleString({number})),\n"));
  }
  let body = format!("languages: [{languages}],\ntables: {{\n{out}}},\n}};\n");
  // tells the page that the file it ran is another one than the server has now (FNV-1a)
  let version = body.bytes().fold(0xcbf29ce484222325_u64, |h, b| {
    (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
  });
  let texts = format!(
    "// generated from crates/oxnote-i18n/locales by cargo xtask web-texts\nwindow.oxText = {{\nversion: \"{version:x}\",\n{body}"
  );
  let head = "// generated from crates/oxnote-i18n/locales by cargo xtask web-texts";
  Ok((texts, format!("{head}\nwindow.oxFailed = {{\n{failed}}};\n")))
}

pub fn generate(files: &[(String, String)], partial: bool) -> Result<String, String> {
  let Catalogs { locales, pseudo } = catalogs(files, partial)?;
  let en = &locales["en"];
  let mut variants = String::new();
  let mut list = String::new();
  for (tag, l) in &locales {
    let v = &l.variant;
    variants.push_str(&format!("{v},"));
    list.push_str(&format!("(Lang::{v},{tag:?},{:?}),", l.name));
  }
  let mut out = format!(
    "#[derive(Clone,Copy,Debug,Eq,Hash,PartialEq)] pub enum Lang{{{variants}{PSEUDO} Pseudo}}
    pub const LANGUAGES:&[(Lang,&str,&str)]=&[{list}];
    pub mod msg {{use super::Lang;"
  );
  let mut table = String::new();
  for (id, m) in &en.messages {
    let params = if m.args.len() >= 2 {
      let name: String = id
        .split('_')
        .filter(|s| !s.is_empty())
        .map(|s| s[..1].to_uppercase() + &s[1..])
        .collect();
      let borrowed = m.args.values().any(|ty| *ty == "&str");
      let mut fields = String::new();
      let mut bindings = String::new();
      for (key, ty) in &m.args {
        let ty = if *ty == "&str" { "&'a str" } else { ty };
        fields.push_str(&format!("pub {key}:{ty},"));
        bindings.push_str(&format!("{key}:arg_{key},"));
      }
      let lifetime = if borrowed { "<'a>" } else { "" };
      out.push_str(&format!("pub struct {name}{lifetime}{{{fields}}}\n"));
      let lifetime = if borrowed { "<'_>" } else { "" };
      format!(",{name}{{{bindings}}}:{name}{lifetime}")
    } else if let Some((name, ty)) = m.args.first_key_value() {
      format!(",arg_{name}:{ty}")
    } else {
      String::new()
    };
    let ty = if params.is_empty() {
      table.push_str(&format!("({id:?},{id}),"));
      "&'static str"
    } else {
      "String"
    };
    out.push_str(&format!("pub fn {id}(lang:Lang{params})->{ty}{{ match lang {{"));
    for l in locales.values() {
      let translated = l.messages.get(id).unwrap_or(m);
      out.push_str(&format!("Lang::{}=>{},", l.variant, translated.code));
    }
    out.push_str(&format!("{PSEUDO} Lang::Pseudo=>{},}}}}", pseudo.messages[id].code));
  }
  out.push_str(&format!(
    "pub type Label=fn(Lang)->&'static str; pub static STATIC_STRINGS:&[(&str,Label)]=&[{table}];}}"
  ));
  Ok(out)
}
