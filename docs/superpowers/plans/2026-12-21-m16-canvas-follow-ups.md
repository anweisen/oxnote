# M16 Canvas follow-ups implementation plan

Use Superpowers subagent-driven development. Review each task independently. See the
[design](../specs/2026-12-21-m16-canvas-follow-ups-design.md) and [milestone](../milestones/m16-canvas-follow-ups.md).

### Task 1: Shared PDF ink (M16-1)

- [x] In oxnote-editor, reproduce adoption on the wrong copy and annotations left behind after deletion.
  Run the tests on the original code and record each failure.
- [x] Resolve loose ink against individual placements during adoption. Preserve page coordinates and avoid
  double adoption. Remove or hide dependent layers with their owner in a single undo step.
- [x] Check the untouched copy, undo and redo. Run `cargo test -p oxnote-editor` and `cargo xtask ci`.

### Task 2: Calibrate presets (M16-2)

- [ ] Wait for M15-3. Use its pressure ramps and dot sizes to choose widths and pressure responses for each
  writing tool. Record the values in the design. Add reference strokes and golden tests in oxnote-ink.

### Task 3: Persist tool choices (M16-2)

- [ ] Extend device preferences for each writing tool. Test missing values, invalid values and independent
  round trips. Verify that changing a preference leaves existing ink unchanged.

### Task 4: Connect controls and rendering (M16-2)

- [ ] Connect width and response controls to the active tool. Compare live, committed and reopened strokes
  against the references from Task 2 on desktop and web.

### Task 5: Device verification and review (M16-2)

- [ ] On Windows, test light and heavy pressure, dots, switching tools and restarting. Record results in the
  milestone. Run the full gate, review the whole milestone and verify hosted CI before closing.
