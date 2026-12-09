use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use glyphon::{FontSystem, Weight, fontdb};

/// Noto Sans (SIL Open Font License 1.1, see `fonts/OFL.txt`), the fallback for every family not installed, and Noto
/// Sans Math for the math alphanumerics and operators OneNote equations import as.
const BUNDLED: [&[u8]; 5] = [
  include_bytes!("../fonts/NotoSans-Regular.ttf"),
  include_bytes!("../fonts/NotoSans-Bold.ttf"),
  include_bytes!("../fonts/NotoSans-Italic.ttf"),
  include_bytes!("../fonts/NotoSans-BoldItalic.ttf"),
  include_bytes!("../fonts/NotoSansMath-Regular.ttf"),
];
pub const FALLBACK_FAMILY: &str = "Noto Sans";
pub const MATH_FAMILY: &str = "Noto Sans Math";
const LOCALE: &str = "en-US";

/// Font database and shaping state for text layout.
pub struct Fonts {
  pub system: FontSystem,
  /// Lower-case family name -> name as installed, plus legacy names like "Calibri Light" (see [`legacy_names`]).
  families: HashMap<String, InstalledFont>,
  /// Identifies the font database: text shaped with one `Fonts` refers to fonts by database IDs, so it can only be
  /// drawn with a `Fonts` of the same key (this one or a fork).
  pub key: u64,
}

impl Fonts {
  /// The bundled font, plus the system's fonts when `system_fonts` is set (ignored on the web, which has none).
  pub fn new(system_fonts: bool) -> Self {
    Self::with_fonts(system_fonts, Vec::new())
  }

  /// Like [`Self::new`], with the fonts in `extra` added.
  pub(crate) fn with_fonts(system_fonts: bool, extra: Vec<Vec<u8>>) -> Self {
    let mut db = fontdb::Database::new();
    for data in BUNDLED {
      db.load_font_source(fontdb::Source::Binary(Arc::new(data)));
    }
    for data in extra {
      db.load_font_data(data);
    }
    #[cfg(not(target_arch = "wasm32"))]
    if system_fonts {
      db.load_system_fonts();
    }
    #[cfg(target_arch = "wasm32")]
    let _ = system_fonts;
    db.set_sans_serif_family(FALLBACK_FAMILY);
    let mut families = HashMap::new();
    for f in db.faces() {
      for (name, _) in &f.families {
        let font = InstalledFont {
          family: name.clone(),
          weight: None,
        };
        families.insert(name.to_lowercase(), font);
      }
    }
    for f in db.faces() {
      for (name, _) in &f.families {
        for legacy in legacy_names(name, f.weight) {
          let font = InstalledFont {
            family: name.clone(),
            weight: Some(f.weight),
          };
          families.entry(legacy).or_insert(font);
        }
      }
    }
    static NEXT_KEY: AtomicU64 = AtomicU64::new(1);
    Self {
      system: FontSystem::new_with_locale_and_db(LOCALE.into(), db),
      families,
      key: NEXT_KEY.fetch_add(1, Ordering::Relaxed),
    }
  }

  /// A second shaping state over a copy of the same database: font IDs stay valid between the two, so text shaped
  /// with the fork on another thread draws with this one.
  pub fn fork(&self) -> Self {
    Self {
      system: FontSystem::new_with_locale_and_db(LOCALE.into(), self.system.db().clone()),
      families: self.families.clone(),
      key: self.key,
    }
  }

  /// `name` if installed, else the fallback, so layout never depends on cosmic-text's platform fallback lists. A
  /// missing math font (Cambria Math) maps to the bundled Noto Sans Math. A legacy name such as "Calibri Light"
  /// resolves to its family ("Calibri") with that face's weight.
  pub fn installed(&self, name: Option<&str>) -> Option<InstalledFont> {
    let name = name?;
    self
      .families
      .get(&name.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase())
      .cloned()
      .or_else(|| {
        is_math_font(name).then(|| InstalledFont {
          family: MATH_FAMILY.to_string(),
          weight: None,
        })
      })
  }
}

/// An installed family, and the weight when the requested name selects one face of it.
#[derive(Clone, Debug, PartialEq)]
pub struct InstalledFont {
  pub family: String,
  pub weight: Option<Weight>,
}

/// Lower-case names Windows and Office use for a face that is not regular or bold: fontdb files a face under its
/// typographic family (name ID 16, "Calibri") with its weight, but documents name it by its legacy family (name ID 1,
/// "Calibri Light"), which is the family plus the weight's name.
fn legacy_names(family: &str, weight: Weight) -> Vec<String> {
  let words: &[&str] = match weight.0 {
    100 => &["thin", "hairline"],
    200 => &["extralight", "extra light", "ultralight", "ultra light"],
    300 => &["light"],
    350 => &["semilight", "semi light"],
    500 => &["medium"],
    600 => &["semibold", "semi bold", "demibold", "demi bold"],
    800 => &["extrabold", "extra bold", "ultrabold", "ultra bold"],
    900 => &["black", "heavy"],
    _ => &[],
  };
  let family = family.to_lowercase();
  words.iter().map(|w| format!("{family} {w}")).collect()
}

/// A font name like Cambria Math, used for equations; their letters are math alphanumerics with their own style.
pub fn is_math_font(name: &str) -> bool {
  name.to_lowercase().split_whitespace().any(|w| w == "math")
}

/// Bundled Noto Sans renamed to `names` (name ID, text) with weight class `weight`, to test font lookup by name
/// without system fonts or a font file.
#[cfg(test)]
pub(crate) fn renamed_font(names: &[(u16, &str)], weight: u16) -> Vec<u8> {
  let be16 = |d: &[u8], at: usize| u16::from_be_bytes([d[at], d[at + 1]]) as usize;
  let be32 = |d: &[u8], at: usize| u32::from_be_bytes([d[at], d[at + 1], d[at + 2], d[at + 3]]) as usize;
  let mut font = BUNDLED[0].to_vec();
  let records = |font: &[u8]| (0..be16(font, 4)).map(|i| 12 + 16 * i).collect::<Vec<_>>();
  let find = |font: &[u8], tag: &[u8]| *records(font).iter().find(|&&r| &font[r..r + 4] == tag).unwrap();

  let mut strings = Vec::new();
  let mut table = Vec::new();
  table.extend_from_slice(&0u16.to_be_bytes());
  table.extend_from_slice(&(names.len() as u16).to_be_bytes());
  table.extend_from_slice(&(6 + 12 * names.len() as u16).to_be_bytes());
  for (id, text) in names {
    let utf16: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
    // Windows, Unicode BMP, en-US
    for v in [3, 1, 0x409, *id, utf16.len() as u16, strings.len() as u16] {
      table.extend_from_slice(&v.to_be_bytes());
    }
    strings.extend(utf16);
  }
  table.extend(strings);

  while !font.len().is_multiple_of(4) {
    font.push(0);
  }
  let name = find(&font, b"name");
  let at = font.len() as u32;
  font[name + 8..name + 12].copy_from_slice(&at.to_be_bytes());
  font[name + 12..name + 16].copy_from_slice(&(table.len() as u32).to_be_bytes());
  font.extend(table);
  let os2 = be32(&font, find(&font, b"OS/2") + 8);
  font[os2 + 4..os2 + 6].copy_from_slice(&weight.to_be_bytes());
  font
}

/// Calibri Light as Windows ships it (name ID 1 "Calibri Light", typographic family "Calibri", weight 300) next to
/// a regular Calibri, both renamed Noto Sans.
#[cfg(test)]
pub(crate) fn calibri_light_fonts() -> Vec<Vec<u8>> {
  vec![
    renamed_font(
      &[
        (1, "Calibri Light"),
        (2, "Regular"),
        (4, "Calibri Light"),
        (6, "Calibri-Light"),
        (16, "Calibri"),
        (17, "Light"),
      ],
      300,
    ),
    renamed_font(&[(1, "Calibri"), (2, "Regular"), (4, "Calibri"), (6, "Calibri")], 400),
  ]
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn unknown_family_falls_back() {
    let fonts = Fonts::new(false);
    let family = |name| fonts.installed(Some(name)).map(|f| f.family);
    assert_eq!(family("noto sans").as_deref(), Some("Noto Sans"));
    assert_eq!(family("Calibri"), None);
    assert_eq!(fonts.installed(None), None);
    assert_eq!(family("Cambria Math").as_deref(), Some(MATH_FAMILY));
    assert!(!is_math_font("Mathematica Sans"));
  }

  #[test]
  fn legacy_family_name_selects_the_family_with_its_weight() {
    let fonts = Fonts::with_fonts(false, calibri_light_fonts());
    let light = Some(InstalledFont {
      family: "Calibri".into(),
      weight: Some(Weight(300)),
    });
    assert_eq!(fonts.installed(Some(crate::header::TITLE_FONT)), light);
    assert_eq!(fonts.installed(Some(" calibri  light ")), light);
    let regular = fonts.installed(Some("Calibri")).unwrap();
    assert_eq!((regular.family.as_str(), regular.weight), ("Calibri", None));
    assert_eq!(fonts.installed(Some("Calibri Semibold")), None);
  }
}
