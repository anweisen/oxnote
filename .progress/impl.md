# impl progress (M1)

## Done
- Workspace (edition 2024, rustfmt.toml 2/120), crates core, import-one, export, cli
- oxnote-core: model, ids, own SHA-256, PdfDocument with stable page ids, anchors; unit tests
- import-one: notebooks/sections/dirs, rich text, lists, tables, tags, images, files, ink, printouts -> PdfDocument
- export: json/md/html; HTML screenshots checked (ink placement, text, printout preview)
- testdata vendored (testdata/README.md) + scripts/fetch-testdata.sh; 40 tests
- build, test, clippy -D warnings, fmt --check: all EXIT=0; CLI converted all 65 fixtures x 3 formats without failure
- README.md

## In progress
- nothing

## Next
- user review, commit
