# M17 Logo and app icons

## Source and generated files

Edit `tools/icons/mark.svg.in` and `tools/icons/palettes.json`. Both themes use the light draft's 512-unit tile,
corner radii, gradient coordinates, letter paths, dot and underline. The tile has a gradient and a fine inner rim.
Keep the art self-contained, with no background ruling, export masks, fonts or external references.

Run `cargo icons` from the workspace. Track both inputs and all four outputs under `tools/icons/`, with the outputs
in `tools/icons/generated/`.
This adds two small binaries and duplicates the resolved SVG paths, so the repository gate, local `cargo xtask ci`
and Linux release job run `cargo icons --check` to compare every byte. A checkout can build and package directly.
The generator is a separate workspace tool to keep the renderer out of hooks and ordinary web builds. The lockfile
pins resvg (0.49), its tiny-skia PNG encoder and image's ICO encoder. Render each size directly from vectors.
Use the pinned toolchain on Linux x86_64 for reference bytes when changing renderer versions. Review new images
before accepting an encoder or rasterizer update.

## Consumers

- The web build copies both SVGs into the ignored `web/pkg/` directory, which the web bundle serves.
  A light link works before script execution. A color-scheme listener
  changes the single link, including on a live preference change. The release step checks both archived files.
- Windows embeds the shared `oxnote.ico` at resource ID 1, which GPUI also loads for the window class.
  The Windows SDK resource compiler is required for a native Windows build. The icon contains light 16, 20, 24,
  32, 40, 48, 64 and 256 px PNGs. CI and release read back group 1 and compare its frames to the source ICO.
- Linux uses the light 512 px `oxnote.png` for the X11 window and the installed hicolor icon. GPUI sets
  `oxnote` as the X11 class and Wayland app ID. Install the matching desktop file and PNG as described in the
  README. A portable zip cannot register a launcher by itself.
- macOS builds a desktop binary, but no release step assembles a .app or its Info.plist. M7 has no iPad target
  or asset catalog yet. Add export settings for platform padding, opaque backgrounds, masks and supported
  appearances when those bundles exist. Reuse the paths and palette table and test the installed bundles on Apple
  platforms. Neither bundle is required for the three current archives.
