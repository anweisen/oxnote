use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use glyphon::{FontSystem, fontdb};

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
  /// Lower-case family name -> name as installed.
  families: HashMap<String, String>,
  /// Identifies the font database: text shaped with one `Fonts` refers to fonts by database IDs, so it can only be
  /// drawn with a `Fonts` of the same key (this one or a fork).
  pub key: u64,
}

impl Fonts {
  /// The bundled font, plus the system's fonts when `system_fonts` is set (ignored on the web, which has none).
  pub fn new(system_fonts: bool) -> Self {
    let mut db = fontdb::Database::new();
    for data in BUNDLED {
      db.load_font_source(fontdb::Source::Binary(Arc::new(data)));
    }
    #[cfg(not(target_arch = "wasm32"))]
    if system_fonts {
      db.load_system_fonts();
    }
    #[cfg(target_arch = "wasm32")]
    let _ = system_fonts;
    db.set_sans_serif_family(FALLBACK_FAMILY);
    let families = db
      .faces()
      .flat_map(|f| f.families.iter().map(|(name, _)| (name.to_lowercase(), name.clone())))
      .collect();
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
  /// missing math font (Cambria Math) maps to the bundled Noto Sans Math.
  pub fn installed(&self, name: Option<&str>) -> Option<String> {
    let name = name?;
    self
      .families
      .get(&name.trim().to_lowercase())
      .cloned()
      .or_else(|| is_math_font(name).then(|| MATH_FAMILY.to_string()))
  }
}

/// A font name like Cambria Math, used for equations; their letters are math alphanumerics with their own style.
pub fn is_math_font(name: &str) -> bool {
  name.to_lowercase().split_whitespace().any(|w| w == "math")
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn unknown_family_falls_back() {
    let fonts = Fonts::new(false);
    assert_eq!(fonts.installed(Some("noto sans")).as_deref(), Some("Noto Sans"));
    assert_eq!(fonts.installed(Some("Calibri")), None);
    assert_eq!(fonts.installed(None), None);
    assert_eq!(fonts.installed(Some("Cambria Math")).as_deref(), Some(MATH_FAMILY));
    assert!(!is_math_font("Mathematica Sans"));
  }
}
