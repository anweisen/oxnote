# M22 Dark pages: design

Milestone: [m22](../milestones/m22-dark-pages.md). Written 2027-01-02.

Goal: the page itself is dark on request, as close to its original colours as possible. Only what is shown changes.
Notebook files, sync, copies, exports, `oxnote render` and the goldens of today stay light.

## Setting

Pages: light (default), dark, like the theme. A device setting in `oxnote_editor::Settings`, beside the theme, on desktop
and web. A page whose own background is dark already (OKLab lightness under 0.5) is shown as it is, in every mode.

## Colours: one function

`dark(Color) -> Color` in `oxnote-core`, the only definition, used by everything below.

- In OKLCH: hue stays. Lightness is mirrored onto the range from the dark paper to a soft white:
  `L' = L_paper + (1 - L) * (L_white - L_paper)`, with the paper `#1b1b1d` (that of the panels) and `L_white` 0.93. White
  becomes the paper, black nearly white, and what was darker than another colour is lighter than it.
- Chroma stays as far as sRGB can show it; beyond that it is lowered at the same lightness and hue, never clipped per
  channel.
- Pure colours that come out pale or dull against the original (yellow, blue) may get a correction of the lightness, if a
  sheet of all preset colours side by side shows that they need it. Ink of every preset has at least 3:1 on the paper,
  text 4.5:1 where it had that on white.
- Alpha stays.

## What is converted, and when

Once, when a colour enters the scene (laid out text, strokes, backgrounds, lines, tables, header, selection marks) or the
mode changes. Nothing per frame and nothing in the shaders of ink: a stroke costs what it costs today. A change of the
mode prepares the page again, as a new page does, and keeps the view.

Wet ink, the hover tip, dragged ink and the pen colours in the toolbar go through the same function: no jump when the pen
lifts.

## Highlighters

On white they take light away (M18-18: the darkest tint wins). On dark paper they add it, by the mirrored rule: the
layer holds added light, per channel the strongest wins, so crossing colours mix, the same colour twice stays as it is
and no order shows. The paper, pictures and PDF pages below get `p + e * (1 - p)`. Text on a marked place keeps 4.5:1 in
each preset colour. Same pass, same texture, same blend operation; only what the layer holds and how it is read differ,
chosen by one value in the uniforms or by the pipeline, whichever is not slower.

## PDF pages

Converted when a tile is rendered, in the PDF worker, with a table made from `dark` (33 steps per channel, interpolated),
so that a tile costs at most 10 % more. The mode is part of the key of a tile; both modes are not kept at once. Photos
in a PDF page should stay as they are: if the renderer tells where images lie, they are judged like pictures, else this
is an item of its own.

## Pictures

Judged once when they are decoded, on a small copy: a picture is a drawing or a scan if most of it is near white or
transparent and little of it is strongly coloured; then it is converted, else it stays as it is. A photo on dark paper is
not dimmed. The rule is tested with synthetic pictures and the public samples: screenshot, scan, diagram with
transparent ground, photo, photo with a white sky. A switch for one picture comes only if the rule proves wrong in use.

## Steps

1. **M22-1, usable alone:** setting, `dark`, paper, lines, ink, text, header, highlighters, toolbar colours, on all hosts.
   PDF pages and pictures stay light for now.
2. **M22-2:** PDF tiles and pictures.
3. **M22-3:** numbers (`bench --matrix --quick`, `--picture-highlighter`, PDF tiles, both modes), contrast tests, goldens of a
   few pages in dark, side by side pictures for the user.

## Not in it

Dark exports, a page colour chosen by the user, a slow change between the modes.
