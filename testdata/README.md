# Test data

OneNote sample files used by the integration tests. They are third-party files; each keeps its original license.

| Path | Source | License |
|---|---|---|
| `onenote-rs/New Section 1.one` | [msiemens/onenote.rs](https://github.com/msiemens/onenote.rs) `crates/parser/tests/samples/`, commit `0f4c8417c8b0c1773096ca241918910157abbfe3` | MPL-2.0 ([LICENSE-MPL-2.0](LICENSE-MPL-2.0)) |
| `onenote-rs/handwriting_recognition.one` | same | MPL-2.0 |
| `onenote-rs/New Section Group/` | same | MPL-2.0 |
| `interop/OneWithFileData.one` | onenote.rs `samples/onenote-2016/`, originally [OfficeDev/Interop-TestSuites](https://github.com/OfficeDev/Interop-TestSuites) | MIT ([interop/LICENSE](interop/LICENSE)) |
| `joplin-converter/Printout.one`, `joplin-converter/ink.one` | [laurent22/joplin](https://github.com/laurent22/joplin) `packages/onenote-converter/test-data/`, commit `805e1a0737c6e098ff702d1f0d514c58a2bb41d8` | MPL-2.0 (the package declares `MPL-2.0-no-copyleft-exception`) |

The files are unmodified. MPL-2.0 is a file-level license: these files stay under MPL-2.0 regardless of oxnote's own
license.

## Not vendored

`scripts/fetch-testdata.sh` downloads further samples into `testdata/fetched/` (gitignored); tests that need them skip
when they are absent.

- `fetched/joplin/`: onenote.rs's copy of Joplin's app fixtures, AGPL-3.0-or-later, so they are not redistributed here.
- `fetched/large/` (only with `--large`): `Large Desktop.one` (113 MB) and `Large OneDrive.one` (161 MB), MPL-2.0 but
  too big for the repository.
