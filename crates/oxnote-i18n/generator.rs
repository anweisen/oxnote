use std::collections::BTreeMap;

use fluent_syntax::ast::{
  Entry, Expression, InlineExpression as Inline, Pattern, PatternElement as Element, VariantKey,
};

type Args = BTreeMap<String, &'static str>;

struct Message {
  line: usize,
  args: Args,
  code: String,
  implicit_other: Option<String>,
}

struct Locale {
  name: String,
  variant: String,
  messages: BTreeMap<String, Message>,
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
) -> Result<String, String> {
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
    return Ok(format!("if super::one(arg_{n}) {{ {one} }} else {{ {other} }}"));
  }
  let mut text = String::new();
  let mut interpolated = false;
  for element in &p.elements {
    let (name, ty) = match element {
      Element::TextElement { value } => {
        if pseudo {
          text.push_str(&accent(value))
        } else {
          text.push_str(value)
        }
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
  }
  if pseudo {
    text = format!("[{text}]");
  }
  Ok(if interpolated {
    format!("format!({text:?})")
  } else if selector.is_some() {
    format!("{text:?}.to_owned()")
  } else {
    format!("{text:?}")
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
          code,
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

pub fn generate(files: &[(String, String)], partial: bool) -> Result<String, String> {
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
  let mut variants = String::new();
  let mut list = String::new();
  for (tag, l) in &locales {
    let v = &l.variant;
    if variants.split(',').any(|other| other == v) {
      return Err(format!("locales/{tag}/main.ftl:1: duplicate language variant"));
    }
    variants.push_str(&format!("{v},"));
    list.push_str(&format!("(Lang::{v},{tag:?},{:?}),", l.name));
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
    for (tag, l) in &locales {
      let translated = match l.messages.get(id) {
        Some(t) => t,
        None if partial => m,
        None => return Err(format!("locales/{tag}/main.ftl:1: missing {id}")),
      };
      out.push_str(&format!("Lang::{}=>{},", l.variant, translated.code));
    }
    out.push_str(&format!(
      "{PSEUDO} Lang::Pseudo=>{},}}}}",
      pseudo.as_ref().unwrap().messages[id].code
    ));
  }
  out.push_str(&format!(
    "pub type Label=fn(Lang)->&'static str; pub static STATIC_STRINGS:&[(&str,Label)]=&[{table}];}}"
  ));
  Ok(out)
}
