# M2 Storage format + store

Status: closed 2026-12-04.

Spec: [`specs/2026-12-04-m2-store-design.md`](../specs/2026-12-04-m2-store-design.md).
Plan: none.

- **M2 Storage format + store:** `.one` writing failed the 3-notebook rule, so own folder format, `.one` import-only
  (`docs/research/onenote-write-experiments.md`). `oxnote-store`: per-device append-only JSONL logs, hash-named
  assets, deterministic replay; safe inside any synced folder (no shared mutable file, no locks).
