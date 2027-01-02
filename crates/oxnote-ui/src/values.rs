//! Colours, sizes and shadows, once for every platform. The web gets them as CSS ([`crate::web`]), the desktop reads them.

/// `0xrrggbbaa`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgba(pub u32);

impl Rgba {
  /// `0xrrggbb`, for the opaque ones.
  pub const fn rgb(self) -> u32 {
    self.0 >> 8
  }
}

/// Below what lies over the page: `y` down and `blur` wide, in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shadow {
  pub y: f32,
  pub blur: f32,
  pub color: Rgba,
}

/// The colours of a theme by what they are for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Colors {
  /// Ground of the bars and the page list.
  pub rail: Rgba,
  /// Ground of panels and dialogs.
  pub panel: Rgba,
  /// Ground of menus, notices and fields.
  pub raised: Rgba,
  pub fg: Rgba,
  /// Text and icons that stand back.
  pub dim: Rgba,
  /// Ground under the pointer.
  pub hover: Rgba,
  /// Ground of what is selected.
  pub sel: Rgba,
  /// Text and icons on `sel`.
  pub on: Rgba,
  /// Separates, need not be seen.
  pub line: Rgba,
  /// Outline of a control that nothing else shows.
  pub edge: Rgba,
  pub accent: Rgba,
  pub warn: Rgba,
  pub bad: Rgba,
  /// Ground of a button that deletes, with white text.
  pub bad_fill: Rgba,
  /// Over the window behind a dialog.
  pub shade: Rgba,
  pub lift: Shadow,
}

pub const DARK: Colors = Colors {
  rail: Rgba(0x161617ff),
  panel: Rgba(0x1b1b1dff),
  raised: Rgba(0x242426ff),
  fg: Rgba(0xececeeff),
  dim: Rgba(0xa4a4a9ff),
  hover: Rgba(0x29292cff),
  sel: Rgba(0x38383cff),
  on: Rgba(0xffffffff),
  line: Rgba(0x2c2c2fff),
  edge: Rgba(0x727278ff),
  accent: Rgba(0x8ab8ffff),
  warn: Rgba(0xf2b67cff),
  bad: Rgba(0xff9b91ff),
  bad_fill: Rgba(0xb3362bff),
  shade: Rgba(0x0000008c),
  lift: Shadow {
    y: 8.,
    blur: 28.,
    color: Rgba(0x00000073),
  },
};

pub const LIGHT: Colors = Colors {
  rail: Rgba(0xf4f6faff),
  panel: Rgba(0xffffffff),
  raised: Rgba(0xffffffff),
  fg: Rgba(0x20293bff),
  dim: Rgba(0x566479ff),
  hover: Rgba(0xe6ebf3ff),
  sel: Rgba(0xdae7ffff),
  on: Rgba(0x17408fff),
  line: Rgba(0xdce1eaff),
  edge: Rgba(0x818c9eff),
  accent: Rgba(0x2456b8ff),
  warn: Rgba(0x97410eff),
  bad: Rgba(0xb3261eff),
  bad_fill: Rgba(0xb3261eff),
  shade: Rgba(0x20293b52),
  lift: Shadow {
    y: 8.,
    blur: 28.,
    color: Rgba(0x20293b2e),
  },
};

/// Logical pixels. Those of tooltips and key caps are in [`crate::hint::look`].
pub mod size {
  /// The smallest side of a control for a mouse.
  pub const TARGET_MOUSE: f32 = 32.;
  /// The smallest side of a control for a finger.
  pub const TARGET_TOUCH: f32 = 44.;
  /// A row of a list.
  pub const ROW: f32 = 26.;
  pub const ROW_TOUCH: f32 = 34.;
  /// What the title bar is higher than its controls.
  pub const TITLE_ROOM: f32 = 4.;
  /// Width of a window button for a mouse; for a finger it takes [`TARGET_TOUCH`].
  pub const CAPTION_MOUSE: f32 = 38.;
  /// What the tool bar is thicker than its controls.
  pub const DOCK_ROOM: f32 = 8.;
  pub const ICON: f32 = 18.;
  /// Corners of a control.
  pub const RADIUS: f32 = 6.;
  pub const TEXT: f32 = 13.;
  /// Interface text sizes offered on the desktop, in percent.
  pub const TEXT_SIZES: [u16; 4] = [100, 125, 150, 200];
}

/// Contrast of two opaque colours after WCAG 2: 1 for the same, 21 for black on white.
pub fn contrast(a: Rgba, b: Rgba) -> f32 {
  let luminance = |Rgba(c): Rgba| {
    let [r, g, b, _] = c.to_be_bytes().map(|v| {
      let v = f32::from(v) / 255.;
      if v <= 0.04045 {
        v / 12.92
      } else {
        ((v + 0.055) / 1.055).powf(2.4)
      }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
  };
  let (a, b) = (luminance(a), luminance(b));
  (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn contrast_is_that_of_wcag() {
    let [black, white, grey] = [0x000000ff, 0xffffffff, 0x767676ff].map(Rgba);
    assert!((contrast(black, white) - 21.).abs() < 1e-3);
    assert!((contrast(white, grey) - 4.54).abs() < 5e-3);
    assert_eq!(contrast(grey, grey), 1.);
  }

  #[test]
  fn text_and_outlines_are_seen_on_their_grounds() {
    for (theme, c) in [("dark", DARK), ("light", LIGHT)] {
      let mut pairs = vec![
        ("on", c.on, "sel", c.sel, 4.5),
        ("white", Rgba(0xffffffff), "bad_fill", c.bad_fill, 4.5),
        ("edge", c.edge, "panel", c.panel, 3.),
      ];
      for (ground, below) in [
        ("rail", c.rail),
        ("panel", c.panel),
        ("raised", c.raised),
        ("hover", c.hover),
        ("sel", c.sel),
      ] {
        for (text, color) in [
          ("fg", c.fg),
          ("dim", c.dim),
          ("warn", c.warn),
          ("bad", c.bad),
          ("accent", c.accent),
        ] {
          pairs.push((text, color, ground, below, 4.5));
        }
      }
      for (text, color, ground, below, least) in pairs {
        assert!(
          [color, below].iter().all(|c| c.0 & 0xff == 0xff),
          "{theme}: {text} on {ground}"
        );
        let is = contrast(color, below);
        assert!(is >= least, "{theme}: {text} on {ground} has {is:.2}, needs {least}");
      }
    }
  }
}
