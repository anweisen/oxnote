# M26 Page list and surfaces, once

Status: open (after M25 and the revision of the look; M26-1 may start before the revision)
Spec: [design](../specs/2026-12-30-m25-one-interface-design.md), steps 6 to 10
Plan: none

- **M26-1** Page list, model: one model for both platforms, changes instead of the whole list. Open.
  - Scrolling the list on the web misses 43 % of its frames in the baseline (`docs/research/interface-baseline.md`,
    30,000 pages, no graphics chip), with only 4 ms of work a turn. First find out where the rest goes, on a machine with a
    graphics chip too. Desktop: not affected, none missed.
- **M26-2** Page list on the desktop: search, renaming, creating, moving, deleting as on the web. Open.
- **M26-3** Overlays: one stack, right-click menus on the desktop, dialogs and notices. Open. Found 2026-12-31:
  - The press that closes a menu should do nothing else (M20 design). Web: so it is, with a test. Desktop: the
    menu closes and the press goes on to what is below, so with the pen on the page it draws (tried on Linux). On Windows
    GPUI does not see a pen or finger on the canvas at all: to check there whether the menu closes.
  - Web: a notice that fades out (200 ms) lets the pointer through, so the second press of a double click on its close
    button lands on the page and draws a dot with the pen. Desktop: not affected, a notice there is beside the page.
- **M26-4** Settings with search and sync panel. Open.
- **M26-5** Close: guard without open entries, everything measured against M25-1, open device checks named. Open.
