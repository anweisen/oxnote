# M25 One interface for all platforms

Status: in progress (2026-12-30)
Spec: [design](../specs/2026-12-30-m25-one-interface-design.md), [list of decisions](../specs/2026-12-30-m25-decision-list.md)
Plan: [plan](../plans/2026-12-30-m25-one-interface.md) (each step adds its tasks when it starts)

The interface is defined once in Rust and looks and behaves the same on every platform and screen size, and no platform
gets slower for it. This milestone lays the base; the page list and the other surfaces follow in M26, after the user has
revised the look.

### M25-1 Measure what there is

Status: in progress. Type check of the web layer, layout tests of today's interface with its known errors, difficult
notebooks, counters, every control pressed once, and today's numbers. Nothing visible changes.

### M25-2 Values

Status: open. Crate `oxnote-ui`; colours, sizes, motion and icon paths once, CSS and icons of the web generated, a guard
against new values in the shells. The desktop's new dark theme is a commit of its own.

### M25-3 Layout plan

Status: open. Which regions, commands and overlays there are at which size is decided in Rust.

### M25-4 Simple components and gallery

Status: open. Button, toggle, choice, tooltip, menu, card, notice; tool bar and title bar are built from them.

### M25-5 Field, list row, dialog

Status: open. The desktop gets a text field with input methods; a sample list works in the gallery.
