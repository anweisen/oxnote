use std::collections::HashMap;
use std::sync::Arc;

use glyphon::{FontSystem, fontdb};

/// Noto Sans (SIL Open Font License 1.1, see `fonts/OFL.txt`), the fallback for every family not installed.
const BUNDLED: [&[u8]; 4] = [
  include_bytes!("../fonts/NotoSans-Regular.ttf"),
  include_bytes!("../fonts/NotoSans-Bold.ttf"),
  include_bytes!("../fonts/NotoSans-Italic.ttf"),
  include_bytes!("../fonts/NotoSans-BoldItalic.ttf"),
];
pub const FALLBACK_FAMILY: &str = "Noto Sans";

/// Font database and shaping state for text layout.
pub struct Fonts {
  pub system: FontSystem,
  /// Lower-case family name -> name as installed.
  families: HashMap<String, String>,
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
    Self {
      system: FontSystem::new_with_locale_and_db("en-US".into(), db),
      families,
    }
  }

  /// `name` if installed, else the fallback, so layout never depends on cosmic-text's platform fallback lists.
  pub fn installed(&self, name: Option<&str>) -> Option<String> {
    name.and_then(|n| self.families.get(&n.trim().to_lowercase())).cloned()
  }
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
  }
}
