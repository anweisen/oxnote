# M17 Logo and app icons

## Source and generated files

Edit `tools/icons/mark.svg.in` (the only copy of the paths, 1024 units) and `tools/icons/palettes.json`. The mark is
a calligraphic `ox.` over a tapered swash: `o`, blue upstroke, ink downstroke on top of it, dot, swash. Fill and stroke
of each part use the same paint token, so a palette cannot split them. `dark_compact` overrides single values of
`dark`. No background ruling, export masks, fonts or external references.

`tools/icons/src/main.rs` places that mark in four variants, always with the same scale in x and y:

| Variant | Scale | Stroke boost | Tile | Outputs |
|---|---|---|---|---|
| full bleed | 1 | none | square, no border, light | `apple-touch-icon.png` (180 px, no alpha channel) |
| rounded | 1 | none | radius 228, 4 unit border | `oxnote.png` (512 px), `oxnote.ico` 64, 128, 256 px, all dark |
| compact | 1.18 | yes | inset 16, radius 200, 24 unit border, dark | `oxnote.ico` 16 to 48 px, `oxnote-48.png`, `favicon-32.png` |
| frameless | 1.34 | yes | none | `favicon-light.svg`, `favicon-dark.svg` |

The boost (14, 16, 10, 10, 24 units for the five parts in order) keeps hairlines and the swash visible at 16 to 48 px.
An `.ico` cannot follow the taskbar theme, so Windows gets the dark tile, whose light border also separates it from a
black taskbar. A frameless icon would lose either the navy or the white letters on one of the two taskbar themes.
Linux panels have the same limit and use the same dark icon.

Run `cargo icons` from the workspace. Track both inputs and all outputs under `tools/icons/`, with the outputs
in `tools/icons/generated/`.
This adds five small binaries and duplicates the resolved SVG paths, so the repository gate, local `cargo xtask ci`
and Linux release job run `cargo icons --check` to compare every byte. A checkout can build and package directly.
The generator is a separate workspace tool to keep the renderer out of hooks and ordinary web builds. The lockfile
pins resvg (0.49), its tiny-skia PNG encoder and image's ICO encoder. Render each size directly from vectors.
Use the pinned toolchain on Linux x86_64 for reference bytes when changing renderer versions. Review new images
before accepting an encoder or rasterizer update.

## Consumers

- The web build copies both SVG favicons, the PNG fallback and the touch icon into the ignored `web/pkg/`
  directory, which the web bundle serves.
  A light link works before script execution. A color-scheme listener
  changes the SVG link, including on a live preference change. The release step checks all four archived files.
- Windows embeds the shared `oxnote.ico` at resource ID 1, which GPUI also loads for the window class.
  The Windows SDK resource compiler is required for a native Windows build. The icon contains dark 16, 20, 24,
  32, 40, 48, 64, 128 and 256 px PNGs. CI and release read back group 1 and compare its frames to the source ICO.
- Linux uses the dark 512 px `oxnote.png` for the X11 window and the installed hicolor icon, plus the compact
  `oxnote-48.png` for hicolor 48x48. GPUI sets
  `oxnote` as the X11 class and Wayland app ID. Install the matching desktop file and PNG as described in the
  README. A portable zip cannot register a launcher by itself.
- macOS builds a desktop binary, but no release step assembles a .app or its Info.plist. M7 has no iPad target
  or asset catalog yet. Add export settings for platform padding, opaque backgrounds, masks and supported
  appearances when those bundles exist. Reuse the paths and palette table and test the installed bundles on Apple
  platforms. An app bundle needs a layered Icon Composer file for Liquid Glass: export the tile and the mark's parts
  as separate unmasked 1024 px SVG layers without boost, and check the thin swash there. The touch icon is a flat
  PNG, the only format Safari takes for home screen icons. Neither bundle is required for the three current archives.
