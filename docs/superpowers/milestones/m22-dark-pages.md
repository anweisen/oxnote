# M22 Dark pages

Status: open (user request 2026-12-28, repeated 2026-12-29). After M20.

Spec: [design](../specs/2027-01-02-m22-dark-pages-design.md)
Plan: none.

Goal: an optional full dark mode in which the page itself is dark, with colours as close to the original as possible:
they are only mirrored along their lightness. PDFs turn dark as well. Notebook data never changes.

Direction (2026-12-29):

- Mirror the lightness in a perceptual colour space (OKLCH) and keep hue and, as far as the screen can show it, chroma.
  White paper becomes the dark page colour, black ink nearly white, a dark blue a light blue, red stays red.
- Only what is shown changes. Files, sync, export and the light view keep the original colours.
- A setting of its own beside the theme: pages light, dark or like the theme.

### M22-1 Ink, text, background lines and highlighters

Status: open. Colours are converted once when they are loaded or changed, not for each frame. A highlighter darkens what
is under it on white paper and has to lighten it on a dark page. Pen colours in the toolbar show what the pen will draw.

### M22-2 PDFs and pictures

Status: open. PDF pages are converted when a tile is drawn. Photos stay as they are, scans and line drawings are the
open question: a rule that decides, or a switch per picture. Text and thin lines have to stay readable.

### M22-3 Speed and look

Status: open. Frame time and input delay as in light mode, on small and large pages, all hosts. Goldens for both modes.
Contrast checked with real pages, compared with the original side by side.
