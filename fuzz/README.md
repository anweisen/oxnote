# Fuzzing

`cargo-fuzz` (libFuzzer) targets for everything that parses untrusted files. Needs nightly Rust and Linux or macOS.

```sh
cargo install cargo-fuzz
mkdir -p fuzz/corpus/import_section && cp testdata/**/*.one fuzz/corpus/import_section/   # seeds
cargo +nightly fuzz run import_section fuzz/corpus/import_section -- -max_total_time=300 -rss_limit_mb=4096
```

| Target | Input |
|---|---|
| `import_section` | bytes as a `.one` section through `import_section_bytes`, then JSON/Markdown/HTML export |

CI: `.github/workflows/fuzz.yml`, weekly and by hand. A crash leaves its input in `fuzz/artifacts/<target>/`
(uploaded as a workflow artifact); turn it into a regression test before fixing it. Never seed the corpus with private
notebooks.
