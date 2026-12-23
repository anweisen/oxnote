# M17 Logo and app icons

Status: in progress.

Spec: [design](../specs/2026-12-20-m17-logo-and-app-icons-design.md).
Plan: [implementation](../plans/2026-12-20-m17-logo-and-app-icons.md).

Goal: ship the same Oxnote mark across app icons from one editable source.

### M17-1 Set the geometry and palettes

Status: done. Both SVGs match the reviewed variants byte for byte. The dot and underline
remain visible at all five sizes on both surfaces.

Use the original light draft for the mark, canvas, corner shape and gradient directions. Remove the export masks,
redundant clips, square backing and any background linework. Keep the underline as part of the mark. Use a single
vector template with named paint values for the ink, blue and cyan accents, tile and rim. Keep palette choices outside
the geometry so a shape change applies to both themes.

Verify: inspect both variants at 16, 24, 32, 48 and 512 px on light and dark surfaces. Confirm transparent corners,
a plain tile background and legibility of the dot and underline at small sizes.

### M17-2 Generate and check the icon assets

Status: done. Regenerating from scratch reproduced all four files byte for byte.
The check rejected a modified SVG and left it untouched. Both asset tests passed.

Generate self-contained light and dark SVGs with resolved paint values for compatibility with rasterizers. Derive
native icon files and sizes from the same template and palette table. Where a platform applies its own mask or
padding, express that in export settings while keeping the mark geometry shared.

Verify: compare SVG structure and geometry across palettes, validate packaged image sizes and alpha, and add a CI
check that detects stale generated outputs. Choose and document a reproducible renderer before wiring release builds.

### M17-3 Install the web icon

Status: done. Chromium decoded the light, dark and light icons in sequence.
The release zip contained both SVGs unchanged and excluded the test directory.

Replace the placeholder favicon in `web/index.html` with the generated SVGs. Select light or dark based on the
browser's color-scheme preference and provide the light fallback. Include the files in the web release archive.

Verify: the browser smoke test loads the icons without errors and checks the selection in both color schemes.
Inspect the released web archive for the referenced files.

### M17-4 Install the native icons

Status: done. GIO launched the extracted Linux build from the installed desktop entry under X11.
The icon name and both window class fields were `oxnote`. The window advertised a 512 px icon with a
transparent corner.
The Windows release build and archive passed, with all eight embedded icon frames matching the ICO in both
executables. The app icon appeared in the taskbar, Alt+Tab and window title bar. Explorer Details displayed
the icon, with limited legibility at that size.
The Windows PowerShell 5.1 run used a compatibility wrapper for the resource verifier's error message.
The verifier now uses the same compatible expression directly.

Use a single generated fallback palette on surfaces that take one icon and use appearance-specific variants on
surfaces that support them. Verify the Windows executable icon and its small-size variants, and ship the Linux icon
with the launcher. Use the same generator for macOS and iPad as their bundles become available.

Verify: inspect the Windows and Linux release archives, the Windows running app icon and the installed Linux launcher.
For available Apple bundles, check that the platform mask preserves the mark and that the supported appearances
render correctly.

### M17-5 Publish the complete system

Status: done. The source, generator, checks, integrations and generated icons land together.

### M17-6 Check desktop icon appearance

Status: needs check (Linux X11 and Wayland, Explorer Small). Windows part done on the laptop 2026-12-21: `check-windows-icon.ps1` passes on PowerShell 5.1, Explorer Details and Large look right.

Check Explorer Small and Large icon views and the legibility of the mark in Details view. Check icon appearance and
window grouping in Linux desktop sessions on X11 and Wayland. Run the updated verifier on Windows PowerShell 5.1.

### M17-7 Replace the artwork with the calligraphic mark

Status: needs check (Windows build and appearance of the new icon).

Replace the first artwork with the final `ox.` mark and swash. Add the size variants: a compact dark tile with
thicker strokes up to 48 px in the Windows icon, frameless light and dark favicons, a PNG favicon fallback and an
opaque touch icon. The paths stay in one template. Values and outputs per variant are in the spec.

Verify: asset tests, `cargo icons --check`, the browser smoke test, and all sizes on white and black. On Windows, run
`check-windows-icon.ps1` on a release build and look at Explorer Small, the taskbar and Alt+Tab.
