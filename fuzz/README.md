# Fuzzing

`cargo-fuzz` (libFuzzer) targets for everything that parses untrusted files. Needs nightly Rust and Linux or macOS.

```sh
cargo install cargo-fuzz
mkdir -p fuzz/corpus/import_section && cp testdata/**/*.one fuzz/corpus/import_section/   # seeds
cargo +nightly fuzz run import_section fuzz/corpus/import_section -- -max_total_time=300 -rss_limit_mb=4096
mkdir -p fuzz/corpus/import_notebook && cp testdata/**/*.onetoc2 fuzz/corpus/import_notebook/
```

| Target | Input |
|---|---|
| `import_section` | bytes as a `.one` section through `import_section_bytes`, then JSON/Markdown/HTML export |
| `import_notebook` | bytes as a `.onetoc2` in a `MemoryFiles` set next to two real sections, through `import_files` |
| `backup_names` | UTF-8 strings as OneNote backup filenames, `--backup-date` values and `MemoryFiles` backup groups through `parse_backup_stem` and `import_files_with_options` |
| `replay_segment` | bytes as a log segment of a notebook folder (from two devices, read in two steps) through `oxnote_store::Store`: open, refresh, materialize, a snapshot must reopen to the same notebook, and steps of several operations must give what these give one by one; seeds are segments of fresh imports |
| `cache_codec` | snapshot payloads from a public ink import, stripped of the 8-byte header and 32-byte checksum. The target restores both for each reader and checks index and page round trips and block lookups. |
| `stroke_builder` | bytes as pen, mouse or touch events (coalesced and predicted samples, NaN and huge values) through `oxnote_ink::StrokeBuilder`: no panic, finite wet points, canonical stored stroke |
| `marked_text` | bytes as two texts in the text format of the store, split at the first NUL, with `U+0010` to `U+001F` for starts of paragraphs: read as a whole and in parts, and one turned into the other; seeds are in `regressions/marked_text` |
| `pdf_open` | bytes as a PDF through `oxnote_pdf::open`: page sizes (finite, positive), text, content hash and a tiny render of the first pages; seeds are `testdata/pdf/*.pdf` |

CI: `.github/workflows/fuzz.yml`, weekly and by hand, seeded from `testdata/` and `regressions/`. A crash leaves its
input in `fuzz/artifacts/<target>/` (uploaded as a workflow artifact); turn it into a regression test before fixing it.
Never seed the corpus with private notebooks.

## Known crash inputs

`regressions/<target>/` keeps crash inputs found by CI (mutations of the vendored samples, same licenses as
`testdata/`). CI copies them into the corpus next to the testdata seeds, so a crash that comes back fails the next run.
Reproduce with `cargo +nightly fuzz run <target> regressions/<target>/<file>`.

| Input | Found | Problem | Status |
|---|---|---|---|
| `marked_text/crash-32a5ce23…`, `crash-48f37136…`, `crash-719c7823…` | 2026-12-23, while M12-7 was written | a paragraph without a start and with an object in it was gone when it was emptied; the change of a text with parts of tokens in it | fixed; test `fuzz_inputs_of_before_hold` |
| `import_section/crash-21a1cac5…` | 2026-12-03, first CI run | panic in `onenote_parser` 2.1.0 and master `0f4c841` `onestore/desktop/common/file_chunk_reference.rs:22` (`stp + cb` overflows) | fixed in `onenote_parser` 2.1.1 (2026-12-08); test `crash_seeds_return_errors` |
| `import_section/crash-b29550ed…` | 2026-12-07, run 47833156829 | same overflow, other input | fixed in 2.1.1; `crash_seeds_return_errors` and the browser test (`web/test/smoke.js`) |
| `pdf_open/crash-42021938c3a373dc-min` | 2026-12-08, run 47942149025 (minimized with `cargo fuzz tmin`) | a `MediaBox` number too large for `f32` gave an infinite page width | `page_size` and `render` return `PdfError::BadPageSize` (M9-9); test `crash_seeds_give_usable_page_sizes_or_errors` |
