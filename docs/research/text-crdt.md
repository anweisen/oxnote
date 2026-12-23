# Text merging for M6: Automerge vs Loro vs Yrs

Measured 2026-12-04 on a Linux x86_64 dev machine (release builds; wasm32 sizes with `opt-level = "s"`, LTO,
stripped). Versions from crates.io that day: `automerge` 0.12.0, `loro` 1.20.0, `yrs` 0.28.2 (the Rust port of Yjs).
All three are MIT licensed, which `deny.toml` allows. The throwaway benchmark is not in the repo.

## What oxnote needs

Since M2 a text block's content is replaced as a whole (`update_block`, last writer wins): two devices typing into
the same box at the same time lose one side. M6 asks for per-character merging. Constraints from the store
(`docs/superpowers/specs/2026-12-04-m2-store-design.md`): every change is an append-only log line per device, devices merge in any
order, no server, the web viewer (wasm) must stay small, and ink and structure already merge well with the own op
log. So the library only has to merge the text inside one block; its updates would travel as an op such as
`text_update { block, update }` in the existing log.

## Measurements

Scenario per library: one replica types 2,000 characters one at a time and exports an incremental update after every
key (worst case: the editor commits after a 500 ms pause, so real updates are bursts); a second replica applies all
2,000 updates; two replicas edit the same position concurrently ("hello world": one inserts `X` at 5, the other `Y` at
5 and deletes the first two characters) and exchange their updates in both orders.

| | bytes per key | typing 2,000 keys | replaying 2,000 updates | concurrent merge | wasm32 size (gzip) |
|---|---|---|---|---|---|
| Automerge 0.12 | 103.8 | 20.4 ms | 277.7 ms | equal (`lloXY world`) | 1.6 MB (0.53 MB), needs feature `wasm` |
| Loro 1.20 | 84.8 | 4.1 ms | 4.0 ms | equal (`lloXY world`) | 2.9 MB (1.03 MB) |
| Yrs 0.28 | 11.9 | 3.0 ms | 1.0 ms | equal (`lloXY world`) | 0.3 MB (0.11 MB) |

For scale: the web viewer is 13.9 MB (5.1 MB gzip) today; ink costs about 4 bytes per point in the compact encoding.

## Assessment

- **Yrs** is an order of magnitude smaller per edit and in wasm, and the fastest to apply. Text formatting attributes
  (bold, italic, links) are part of its text type, which covers oxnote's runs (not used since M12-7: the marks are in
  the text, `docs/superpowers/specs/2026-12-23-m12-text-format-design.md`); paragraphs can be one text per
  paragraph or newline-separated in one text per block. Mature data model (Yjs), many ports (JS, Swift via `y-swift`,
  Kotlin), which matters for the iPad shell only if it ever edits outside Rust (it does not plan to).
- **Loro** has the richest model (rich text with marks, movable lists and trees, undo manager, version time travel)
  but costs 7x more log per key and 9x more wasm than Yrs; oxnote already has its own structure log and undo, so most
  of that would go unused.
- **Automerge** merges correctly but replays 2,000 single-key changes in 278 ms (70x Yrs) and writes the most bytes;
  it also needs extra configuration for wasm.

## Outcome

The user approved `yrs` (2026-12-04); implemented in `crates/oxnote-store/src/text.rs` as described below. Tests:
`crates/oxnote-store/tests/text_merge.rs` (two replicas, concurrent typing, independent bases, whole replacement,
style round trip), `two_devices_typing_in_one_box_both_keep_their_text` in the editor tests, and a garbage-input test
(yrs panics on some malformed updates; caught).

## Recommendation

Adopt **Yrs** for text inside text blocks only; keep the own op log for structure, ink, assets and PDFs. Plan for the
step after approval: a `text_update { block, update }` op carrying Yrs update bytes (base64 in the JSON line, like
compact strokes), the block's `TextContent` derived from its Yrs document on replay, the editor exporting one update
per typing burst (the existing 500 ms commit), and the snapshot storing the encoded Yrs state per block. Imports and
existing logs keep working: a block without text updates keeps its last `update_block` content as the initial state.
Needs the user's OK for the `yrs` dependency.
