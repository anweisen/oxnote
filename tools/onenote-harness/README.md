# OneNote test harness

Automatic tests for every `.one` interface: oxnote's importer today, any `.one` writer (OfficeIMO now, oxnote's own
export later), and round trips through real OneNote. Results of the first runs:
[docs/research/onenote-write-experiments.md](../../docs/research/onenote-write-experiments.md).

## How it works

- **Cases** (`cases/*.json`) describe a notebook writer-neutrally: sections, groups, pages, outlines, lists, tables,
  ink, images. From a case the harness derives the **expected probe**.
- **Writers** turn a case into a notebook folder (`.onetoc2` + `.one`). Today: OfficeIMO.OneNote (NuGet, MIT).
- **Readers** each produce a **probe**, a reader-neutral JSON summary (below):
  - `oxnote`: `target/debug/oxnote probe <path>` (the Rust importer, `crates/oxnote-cli/src/probe.rs`);
  - `officeimo`: OfficeIMO's reader, in process;
  - `onenote`: desktop OneNote through its COM API, the reference. Opens a copy, exports hierarchy and page XML,
    closes it again, and reports files OneNote rewrote, created or removed.
- The harness diffs each probe against the expected one (cases) or against OneNote's probe (real notebooks).

Two tiers:

| Tier | Needs | Use |
|---|---|---|
| fast: `run` without `--onenote` | .NET 10 SDK, a built `oxnote` | every change (change correctness); runs on any OS |
| full: `run --onenote`, `real --onenote` | Windows, desktop OneNote | developing importer/writer features (development correctness), format decisions |

## Known failures

`known-failures.json` lists accepted failures with their reason, keyed `case/reader` (e.g. `08-table/onenote`) or
`real:<notebook>/<column>`, with `@onenote` appended for results that depend on OneNote being the reference. They
show as `xfail`. Any other failure fails the run, and so does a listed failure that now passes (`XPASS`): fixing a
gap means deleting its entry in the same commit. `--all-failures` ignores the list.

## CI

| Workflow | Runner | Runs |
|---|---|---|
| `.github/workflows/ci.yml` | GitHub-hosted | every push to `main` and PR: fmt, clippy, tests on Linux/Windows/macOS (macOS not on PRs), MSRV 1.88, harness fast tier (`run`, `real` on `testdata/onenote-rs/New Section Group`); results uploaded on failure |
| `.github/workflows/onenote.yml` | self-hosted `[self-hosted, windows, onenote]` | by hand (`workflow_dispatch`): `run --onenote`, `real --onenote` |

GitHub-hosted runners have no OneNote (no Office install, no signed-in desktop), so the OneNote tier needs a
self-hosted runner: a Windows machine with desktop OneNote, the .NET 10 SDK and Rust with the MSVC tools. Register it
under the repo's Settings > Actions > Runners with the extra label `onenote` and start it with `run.cmd` in the
signed-in user session (not as a service: OneNote's COM server needs the interactive desktop). Only for this private
repository: a self-hosted runner executes whatever a workflow on the repo asks for.

Private notebooks used for testing never go into the repo, CI or artifacts. Publishable fixtures come from small
notebooks made for that purpose.

## Commands

```sh
cargo build -p oxnote-cli                                    # the oxnote reader
cd tools/onenote-harness
dotnet run -- run                                            # cases, without OneNote
dotnet run -- run --onenote                                  # cases, with OneNote as oracle
dotnet run -- run --onenote --only 08-table                  # one case
dotnet run -- real <notebook dir>... --onenote               # real notebooks: read, re-save, edit
dotnet run -- probe <oxnote|officeimo|onenote> <path>        # one reader's probe
dotnet run -- selftest                                       # the harness's own compare and XML parsing checks
```

Output goes to `%TEMP%/oxnote-harness` (`--work DIR`): per case `expected.json`, `<reader>.json`,
`<reader>.diff.txt`, OneNote's raw XML in `onenote-xml/`. Exit code 1 if any comparison fails.

`real` copies each notebook into the work dir, takes OneNote's view of a pristine copy as the reference, compares
oxnote and OfficeIMO with it, then lets OfficeIMO re-save the notebook unchanged (`resave`) and with one added
paragraph (`edit`) and checks that OneNote still shows the same content.

## Probe schema

```json
{
  "reader": "oxnote", "source": "<path>",
  "sections": [ { "path": ["Group", "Section"], "pages": [ {
    "title": "...", "level": 0,
    "texts": ["paragraph text, normalized", "..."],
    "tables": [ [ ["cell", "cell"], ["cell", "cell"] ] ],
    "images": 1, "files": 0, "ink_objects": 1, "ink_strokes": 3,
    "ink_pressure_strokes": 3, "ink_curve_strokes": 0,
    "image_rects": [ [36, 86.4, 320, 240] ], "ink_rects": [ [40.5, 300, 120.25, 48] ]
  } ] } ],
  "errors": [], "notes": []
}
```

- Sections in hierarchy order, sections of a level before its groups; recycle bin excluded.
- `texts`: non-empty paragraphs outside tables, in document order, whitespace collapsed, NBSP to space, NFC.
  Table cells join their paragraphs with a space.
- `files` counts attachments and audio/video recordings. PDF printout pages count as images.
- `ink_strokes` is null when the reader cannot count strokes (OneNote's page XML has one `InkDrawing` per ink object),
  so ink is compared by presence plus stroke count where both sides know it.
- `ink_pressure_strokes`, `ink_curve_strokes`: strokes with pressure on their points and strokes drawn fit-to-curve.
  Only oxnote reports them (null from OneNote and OfficeIMO), so they are not compared.
- `image_rects`, `ink_rects`: `[x, y, w, h]` in pt from the page origin, of images (PDF printout pages included) and ink
  drawings placed directly on the page; images and ink inside outlines and blocks anchored to something else are
  not listed. OneNote: `Position` and `Size` of the page's `one:Image` and `one:InkDrawing` children; oxnote: the
  block position plus the image size (0 x 0 when the model stores none) or the ink stroke bounds. Null when the
  reader cannot tell (OfficeIMO, cases); compared only when both sides have them: each expected rect is paired with
  the nearest unpaired actual rect and reported when any coordinate differs by more than 1 pt, unpaired rects too.

## Safety

The OneNote oracle opens notebooks in the running OneNote, next to whatever notebooks are open there. It refuses
any folder outside the work dir and always works on copies; each opened notebook is closed again.

## Gotchas

- OneNote's COM type library is registered for Win32 only, so 64-bit .NET cannot late-bind its out parameters
  (`TYPE_E_LIBNOTREGISTERED`; `dynamic` gives `E_FAIL`). The COM calls therefore live in `oracle.ps1` (Windows
  PowerShell), which dumps XML that `OneNoteOracle.cs` parses.
- OneNote loads sections a few seconds after `OpenHierarchy`; the oracle polls the hierarchy until every `.one` file
  shows up (30 s limit). In PowerShell, `-Filter *.one` also matches `.onetoc2`.
- OneNote names the TOC it creates in the UI language (`Notizbuch öffnen.onetoc2` on German Windows).
- OneNote crashing (RPC errors `0x800706BE` / `0x800706BA`) shows up as an oracle error for that case; the next case
  starts a fresh OneNote.
