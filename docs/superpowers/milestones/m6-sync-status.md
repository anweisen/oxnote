# M6 Sync

Status: closed 2026-12-05.

Spec: [`specs/2026-12-05-m6-sync-status-design.md`](../specs/2026-12-05-m6-sync-status-design.md).
Plan: [`plans/2026-12-05-m6-sync-status.md`](../plans/2026-12-05-m6-sync-status.md).

- **M6 Sync:** per-character text merge with Yrs; partially synced folders and cloud placeholders are skipped and
  reported, edits pause while this device's own log is unreadable; `SyncStatus`, `oxnote status`, sync panels in
  desktop and web; conflicts (overwritten, delete won, text merged) reported via the optional `seen` field
  (`specs/2026-12-05-m6-sync-status-design.md`). Follow-ups in M12; iOS file coordination belongs to M7, an optional relay is
  unscheduled. Deferred minor: the desktop sync panel redraws on every poll while a problem persists.
