# M12 Sync follow-ups implementation plan

Use superpowers:subagent-driven-development. [Design](../specs/2026-12-22-m12-sync-follow-ups-design.md),
[milestone](../milestones/m12-sync-follow-ups.md). Starts after M14-6 (same crate).

**Constraints:** no new dependencies; the folder format stays 1; bump the snapshot format when its content changes;
equal op sets give equal state and equal conflict lists on every device; wasm32 keeps building.

### Task 1: Read conflict copies and keep clashing ops (M12-1)

- [x] Failing tests per naming style, device folder copies, clash order and status line.
- [x] Segment naming rule, content hash as the last part of the order, clash reporting, fuzz target.

### Task 2: Notice a cloned installation (M12-1)

- [ ] Failing tests: clone, restored backup, crash, first open with a foreign log under our id.
- [ ] Record per notebook, new id before the next write; desktop, CLI and web.

### Task 3: Report every edit a delete drops (M12-2)

- [ ] Failing tests for both orders per level.
- [ ] Newest write per device, containers by walking the tree.

### Task 4: Final review and close

- [ ] Whole-milestone review, `cargo xtask ci`, hosted CI, close the milestone.
