# M20 UI redesign implementation plan

Follow the [spec](../specs/2026-12-28-m20-ui-redesign-design.md). Keep the renderer unchanged.
Use separate implementation and review for each shell. Add tests alongside changes and prove regressions before fixes.

1. **Direction and baseline (M20-1).** Compare two prototypes and a widget trial. Retain the current baseline
   executable and record open platform checks. Selected Outline, Noto Sans and existing GPUI.
2. **Desktop foundations (M20-2).** In oxnote-desktop register the existing font, factor shared visual roles,
   persist theme and dock preferences and test defaults, round trips and invalid values.
3. **Window (M20-3).** Integrate desktop commands into the title bar. Verify drag exclusions, OS-specific
   controls and child-window placement. Check narrow widths, maximize, scaling and closing with unsaved edits.
4. **Desktop workspace (M20-4, M20-5).** Rework app.rs and tree.rs around the virtualized hierarchy, movable dock,
   presets, panels and feedback. Keep automation geometry current. Test disclosure without activation, input
   routing, overlay dismissal and tool changes without canvas movement.
5. **Browser workspace (M20-2, M20-4, M20-5).** Apply equivalent roles, preferences, tree and dock to web/.
   Preserve file handles, saving and sync semantics. Extend web/test for keyboard use, sizing and persistence.
6. **Verification (M20-6).** Run the desktop and browser suites, cargo xtask ci, independent review and small
   and large interleaved benchmark matrices. Compare shell input and frame traces, page bounds and focus behavior.
   Record native platform checks separately and resolve regressions before adoption.
7. **Preview feedback (M20-7).** Implement the shared tree commands and the second round of the web shell.
   Store each multi-page change in one log entry (folder format 7). Test interrupted sync, changed delete targets,
   missing pages and unsaved input. Review the web preview with the user, then port the controls to desktop.
   Repeat the verification in step 6 with the final changes.
