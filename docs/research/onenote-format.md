# OneNote file format: verification of planning claims

Verified 2026-12-03 from primary sources: spec text, source code, and code that was actually run. Everything was downloaded or cloned into a throwaway scratch directory. Spec versions used: **[MS-ONESTORE] v13.3 (2025-05-20)** and **[MS-ONE] v3.4 (2022-11-15)**, the newest .docx files linked from the spec landing pages on learn.microsoft.com.

| # | Claim | Verdict |
|---|---|---|
| 1 | Writing `.one` that OneNote accepts is very hard | **PARTLY**: the spec work is large, but writers exist, and one (OfficeIMO, MIT) says OneNote opened its output |
| 2 | Desktop packaging (2.3) and FSSHTTPB packaging (2.8) differ | **CONFIRMED**. Source-to-packaging mapping: **PARTLY** (see table) |
| 3 | MS-ONE and MS-ONESTORE are covered by the Open Specifications Promise | **CONFIRMED** (MS-FSSHTTPB is **not** on the list) |
| 4 | `onenote_parser` is read-only and does NOT support OneNote 2016 desktop `.one` | read-only: **CONFIRMED**. "No desktop support": **REFUTED** since 2.0.0 |
| 5 | Joplin `@joplin/onenote-converter` | Rust and WASM, derived from onenote.rs/one2html, MPL-2.0. It added desktop support, which has since been merged upstream |
| 6 | Large attachments can live outside the `.one` file | **CONFIRMED** (`<file>` reference into `<section>_onefiles/`, `.onebin`). The size threshold is **UNVERIFIED** |
| 7 | PDF printouts are one image per page plus an optional attached PDF | **PARTLY**: confirmed on one real single-page sample. The spec has no printout flag, and multi-page behaviour is **UNVERIFIED** |
| C4 | Planned PDF features (linked document, update, range delete, layers) can round-trip through OneNote | (a) **PARTLY**, (b) **UNVERIFIED**, (c) images **CONFIRMED**, PDF consistency **UNVERIFIED**, (d) flattened. See "Claim 4: planned features vs MS-ONE" |

---

## 1. Writing `.one` / `.onepkg`: PARTLY

### What the spec requires of a writer (MS-ONESTORE v13.3)

- The structures a writer has to produce: a 1024-byte Header (2.3.1); a transaction log (2.3.3, `fcrTransactionLog` "MUST NOT be fcrZero and MUST NOT be fcrNil", `cTransactionsInLog` "MUST NOT be zero"); a root file node list (2.1.14, also required non-nil); object space manifest lists, revision manifest lists, revision manifests, global ID tables, and object groups (2.1.x, 2.5.x). The free chunk list (2.3.2) and hashed chunk list (2.3.4) are optional ("If the value ... is fcrZero or fcrNil, the ... list does not exist"). Section 2.5 defines **33 FileNode types**, and MS-ONE then defines the object model that sits on top of them.
- The header has four `ffv*` version fields, each of which "MUST be one of the values in the following table". There are also MUST-zero reserved fields (`rgbReserved` is 728 bytes).
- **CRCs**, from 2.1.2: "A revision store file contains cyclic redundancy check (CRC) values that are used to ensure the integrity of the file." The algorithm differs by file type: `.one` uses RFC 3309 CRC-32 (polynomial 0x04C11DB7), and `.onetoc2` uses `MsoCrc32Compute` from [MS-OSHARED] 2.4.3.2. The CRC sites are:
  - `Header.crcName` (2.3.1): the CRC of the file name, "calculated using the CRC algorithm for the .one file ... regardless of this revision store file format". It is also used as `ExtendedGUID.n` to build the file's identity (line ~4048 of the spec), so **renaming a file changes a value inside it**.
  - FreeChunkListFragment `crc` (2.3.2.1).
  - Transaction log sentinel `TransactionEntrySwitch` (2.3.3.2): this "SHOULD be equal to CRC ... of all TransactionEntry structures". The change log says this was **"Updated MUST to SHOULD"** in the latest revision.
  - `ObjectInfoDependencyOverridesFND.crc` over reference counts (2.5.20).
- **"Undocumented required properties": UNVERIFIED.** The spec cannot show what it leaves out. Two indirect signs: the Notecraft writer was built from reverse engineering ("located with REA + Ghidra on the shipped arm64 binary" of OneNote for Mac), and the OfficeIMO docs say their "Writers canonicalize [direct page content] into an outline ... producing the interoperable native hierarchy". Both suggest that following the spec alone is not enough.

### Implementations that write

| Project | Writes? | Packaging | Evidence that OneNote opens the output |
|---|---|---|---|
| **OfficeIMO.OneNote** (github.com/EvotecIT/OfficeIMO, **MIT**, .NET, 756 stars, active 2026-12) | Yes. Create, write and read-edit-write for **desktop `.one`, FSSHTTP `.one`, `.onetoc2`, `.onepkg`** ([Docs/officeimo.onenote.current-state.md](https://github.com/EvotecIT/OfficeIMO/blob/master/Docs/officeimo.onenote.current-state.md)). "new native artifacts default to the desktop revision store"; `.onepkg` is written as uncompressed CAB | **Claimed by the project, not independently verified**: "Manual desktop validation used Microsoft OneNote only as an interoperability oracle: generated sections containing rich text, tags/tasks, conflict pages, and version history were opened, edited, saved, closed, and reopened." |
| **Aspose.Note** (commercial, closed source) | Yes. The [supported formats table](https://docs.aspose.com/note/net/supported-file-formats/) ticks Load and Save for ONE ("OneNote 2010, 2013 and 2016, OneNote Online (SharePoint)"). ONETOC2 has neither tick. [`SaveFormat.One = 7`](https://reference.aspose.com/note/net/aspose.note/saveformat/) | Vendor claim only. Which packaging it writes: **UNVERIFIED** |
| **Notecraft `onenote-re/writer-rs`** (github.com/joshmaster2165/Notecraft, **no license**, so all rights reserved) | Yes. `.one` in revision-store format (the doc test asserts `guidFileFormat` `{109ADD3F...}`) and a notebook folder with `Open Notebook.onetoc2`. Computes `crcName`, the transaction log CRC, the reference-count CRC, and MsoCrc32 for `.onetoc2` | **No.** From its PARITY.md: "**Not yet opened in OneNote itself**". It is validated only against its own parser and `onenote_parser` |
| **LibMsON** (github.com/blu-base/libmson, LGPL-2.1, C++/Qt, last push 2021-03) | Partly. `RevisionStoreFileWriter` plus a `one2one` tool ("Test Parser/Builder for .one files") that re-serialises a parsed file and recomputes the CRCs. The README says it is "mainly an exercise", with parsing still incomplete | None found |
| Aspose.Note-FOSS for Rust/Python, onenote.rs, Joplin, AlienTechSoftware/notecraft, RSWilli/oneviewer, one2md, onenote-ferry, ... | **No.** All are readers. Examples: Aspose FOSS says "writing `.one` back out is not implemented"; onenote.rs lists it under "Non-Goals: The ability to write OneNote files"; oneviewer says "no round-tripping back to .one" | n/a |
| jli-software/OneNoteBackupExporter | Produces `.onepkg` by driving OneNote Desktop through the **COM API**. It is not a format writer | n/a |

Search method: `gh search repos` ("onenote writer", "onestore writer", "onepkg", "MS-ONESTORE") and GitHub code search ("FileNodeListFragment write", "TransactionLogFragment write", "crcName write onenote", "guidFileFormat 109ADD3F"), then reading the README and source of each hit.

**Verdict:** the claim that writing is hard holds: dozens of structures, several CRC algorithms, and file-name-derived identity. But "nobody has done it" would be wrong. One MIT library claims round-trips that OneNote accepts. Nobody outside that project has confirmed it.

## 2. Desktop vs FSSHTTPB packaging: CONFIRMED (mapping PARTLY)

Spec ([MS-ONESTORE](https://learn.microsoft.com/en-us/openspecs/office_file_formats/ms-onestore/ae670cd2-4b38-4b24-82d1-87cfb2cc3725) v13.3):

- **2.3 File Structure** ([link](https://learn.microsoft.com/en-us/openspecs/office_file_formats/ms-onestore/a1d17d79-f0aa-45fc-a90f-e70f9df16f34)) is the revision store file. In 2.3.1 Header: `guidFileType` is `{7B5C52E4-D88C-4DA7-AEB1-5378D02996D3}` (.one) or `{43FF2FA1-EFD9-4C76-9EE2-10EA5722765F}` (.onetoc2); `guidLegacyFileVersion` "MUST be {00000000-...}"; `guidFileFormat` "MUST be {109ADD3F-911B-49F5-A5D0-1791EDC8AED8}".
- **2.7** ([link](https://learn.microsoft.com/en-us/openspecs/office_file_formats/ms-onestore/189f186c-84ea-4892-afca-633c22bf9389)) covers how the revision store maps onto MS-FSSHTTPB cells, revisions and object groups.
- **2.8 "Alternative Encoding Using the File Synchronization via SOAP Over HTTP Protocol"** ([link](https://learn.microsoft.com/en-us/openspecs/office_file_formats/ms-onestore/c65f7aa8-4f0e-45dc-aabd-96db97cedbd4)): "The alternative packaging format is used as the file format for .one and .onetoc2 files **stored on a server**. ... effectively an envelope format that contains the equivalent of the results of an Query Changes sub-request [MS-FSSHTTPB 2.2.2.1.3]". In 2.8.1: `guidFileType` MUST be `{7B5C52E4...}` **for both .one and .onetoc2**; `guidLegacyFileVersion` "SHOULD be globally unique"; `guidFileFormat` MUST be `{638DE92F-A6D4-4bc1-9A36-B3FC2511A5B7}`. The file type is then carried by `guidCellSchemaId`: `{1F937CB4-...}` for .one, `{E4DBFD38-...}` for .onetoc2.

Both packagings share the first 64 bytes of layout, and **the GUID at offset 48 (`guidFileFormat`) is the discriminator**. onenote.rs dispatches exactly this way (`sniff_store_format` in `crates/parser/src/onenote/mod.rs`).

**Source-to-packaging mapping:**

| Source | Packaging | Status / evidence |
|---|---|---|
| OneDrive website "download folder" (zip) | FSSHTTPB (2.8) | **CONFIRMED (strong)**: spec 2.8 ("stored on a server"); onenote.rs README ("files downloaded from OneDrive (using the FSSHTTP packaging format, [MS-ONESTORE] 2.8)"); fixture `Large OneDrive.one` has header GUID 638DE92F. Caveat: some `.onetoc2` files in OneDrive-style fixtures are revision-store, e.g. `joplin/audio-test/.onetoc2` and `non-legacy/Open Notebook.onetoc2`, so **an importer must sniff every file, not every notebook** |
| OneNote desktop (2016 / M365) File > Export > Section "OneNote 2010-2016 Section (*.one)" | Revision store (2.3) | **CONFIRMED (strong)**: Joplin docs ([import_export.md](https://github.com/laurent22/joplin/blob/dev/readme/apps/import_export.md)) describe this export path, and Joplin's fixture `onenote_desktop.one` plus onenote.rs's `Large Desktop.one` are 109ADD3F with a zero legacy GUID. onenote.rs issue #31 is about the same export path ("exported to Onenote 2016 via OneNote Desktop") and the desktop parser |
| OneNote desktop local notebook folder (cache-less local notebook) | Revision store (2.3) | **PARTLY**: the spec examples (section 3) are OneNote 2010 files, and MS-ONE/ONESTORE describe the local `.one`. No fixture is explicitly labelled as such |
| `.onepkg` (desktop File > Export > Notebook > OneNote Package) | CAB container; the packaging **inside** it is **UNVERIFIED** | onenote.rs `onepkg.rs`: "a Microsoft cabinet (CAB) archive that contains a single .onetoc2 ... plus the .one section files". No `.onepkg` fixture exists in onenote.rs or Joplin. Most likely revision store, but no evidence was found |
| OneNote for the web export | **UNVERIFIED** | No source found. Notecraft's PARITY.md says OneNote for the web "won't open any .one uploaded through the OneDrive website (it asks for conversion, even for OneNote's own files)" |
| OneNote for Windows 10 / Mac | **UNVERIFIED** | onenote.rs README lists both as sources but does not say which packaging they produce |

**Header GUID of each onenote.rs fixture.** I read bytes 0..64 with a Python script: type@0, guidFileFormat@48.

- **Revision store (2.3), `109ADD3F`, legacy GUID zero:** `Large Desktop.one` (113 MB), `handwriting_recognition.one`, `onenote-2016/OneWithFileData.one` (from OfficeDev/Interop-TestSuites, MIT), `joplin/{Math, checkboxes_and_unicode, desktop_missing_ink, onenote_desktop, scaled_ink}.one`. The `.onetoc2` files are `non-legacy/Open Notebook.onetoc2`, `joplin/audio-test/.onetoc2`, and `object-revision/Open Notebook.onetoc2` (the test comment says "exported from OneNote Desktop").
- **FSSHTTPB (2.8), `638DE92F`:** `Large OneDrive.one` (161 MB), `New Section 1.one`, `Schnelle Notizen.one`, `Open Notebook.onetoc2`, `non-legacy/New Section {1 2,2,3}.one`, `New Section Group/*`, `OneNote_RecycleBin/*`, and every other `joplin/*` file (`new_section.one`, `default-edited`, `Notebook created on OneNote App/**`, `aaa/**`, `Second/**`, `Simple notebook/**`, `hyperlink_is_broken`, `notebook_with_chinese_char_on_link`, `audio-test/Quick Notes.one`, `Notebook with subsections and subpages/**`). FSSHTTPB `.onetoc2` files carry the `.one` type GUID at offset 0, as 2.8.1 requires.
- Joplin `packages/onenote-converter/test-data`: `Page versions.one`, `Printout.one`, `ink.one`, `onenote-2016/OneWithFileData.one`, and `single-page/Open Notebook.onetoc2` are revision store; `single-page/Untitled Section.one` is FSSHTTPB.

## 3. Open Specifications Promise: CONFIRMED

Source: [[MS-DEVCENTLP]: Open Specification Promise](https://learn.microsoft.com/en-us/openspecs/dev_center/ms-devcentlp/1c24c7c8-28b0-4ce1-a47d-95fe1ff504bc) ("Published: September 12, 2006 | Revised: February 24, 2023"). Under "Covered Specifications" > "Office File Formats" the list includes, verbatim:

> [MS-ONE]: OneNote File Format
> [MS-ONESTORE]: OneNote Revision Store File Format

Scope quotes: "Microsoft irrevocably promises not to assert any Microsoft Necessary Claims against you for making, using, selling, offering for sale, importing or distributing any implementation to the extent it conforms to a Covered Specification". "Microsoft Necessary Claims" are limited to "the required portions of the Covered Specification that are described in detail and not merely referenced". Also: "This promise applies to the identified version of the following specifications. New versions of previously covered specifications will be separately considered". The promise is void for anyone who sues Microsoft over an implementation of the same spec.

Caveats:
- **[MS-FSSHTTPB] does not appear** on the OSP page. The text was grepped for "FSSHTTP" and there were no hits. The 2.8 packaging delegates its whole payload to MS-FSSHTTPB, which in turn is "merely referenced" from MS-ONESTORE. Its patent status needs separate checking (protocol specs fall under a different Microsoft licensing programme). **UNVERIFIED** here.
- [MS-OSHARED] (MsoCrc32 for `.onetoc2`) **is** listed.

## 4. `onenote_parser` (msiemens/onenote.rs)

- **Latest version: 2.1.0** (crates.io API, published 2026-10-19). License **MPL-2.0** (crates.io and the LICENSE file). Repo HEAD `0f4c841` (2026-11-24) is newer than the release and includes FileNode fragment and page-series fixes.
- **Read-only: CONFIRMED.** README: "Non-Goals: The ability to write OneNote files". The only write paths are `FileSystem::write_file` helpers for extracting attachments.
- **Packaging: both. The claim that it lacks desktop support is REFUTED.** README: "supports reading OneNote files in the OneNote desktop format ([MS-ONESTORE] 2.3), plus files downloaded from OneDrive (using the FSSHTTP packaging format, [MS-ONESTORE] 2.8)". CHANGELOG 2.0.0 (2026-08-06): "**OneNote desktop file parsing** (2016, 2019, LTSC, ...) for `.one`/`.onetoc2` files. The top-level entry point sniffs the header GUIDs and dispatches". Code: `onestore/desktop/` (revision store) and `onestore/fsshttpb/` plus `fsshttpb/`. `sniff_store_format()` reads `guidFileFormat`: 638DE92F means FSSHTTPB; 109ADD3F with a zero legacy GUID means desktop, unless an embedded packaging is found. `.onepkg` is supported via `Parser::parse_package` behind the `onepkg` feature (CAB decompressed in memory, `cab` crate).
- **Known gaps found in the source:**
  - External `<file>` attachments are **not loaded**: `AttachmentInfo::load_data` returns `"Not supported: Loading an attachment from a file"`, with `// TODO: Find a test .one file that uses this` (`onestore/desktop/file_node/shared.rs`). `<ifndf>` (internal) and `<invfdo>` (invalid) are handled.
  - Encrypted sections are not handled. This was not investigated further.
  - Issue #39 is open: "Parsing fails after copying an Outline/Text Container from another OneNote section".
- **What I ran** (rustc 1.98.1 stable):
  - `cargo test --workspace --all-features` **fails to compile on stable**. The `backtrace` feature enables `#![feature(error_generic_member_access)]`, which needs nightly. This was my invocation error, not a bug in the crate.
  - `cargo test --workspace --features onenote_parser/onepkg` **passes, EXIT=0**: 74 unit tests, 39 integration tests (`tests/lib.rs`, insta snapshots), and 1 doctest (2 ignored), with 0 failures.
  - `inspect <file> --section` parses all six Joplin `test-data` files without error, including FSSHTTPB `Untitled Section.one`. The release build parses `Large Desktop.one` (113 MB) and `Large OneDrive.one` (161 MB) in about a second each.

## 5. Joplin `@joplin/onenote-converter`

Source: [packages/onenote-converter](https://github.com/laurent22/joplin/tree/dev/packages/onenote-converter), sparse clone of `dev`, last commit touching it 2026-12-02.

- **What it is:** a Rust workspace (`parser`, `parser-utils`, `parser-macros`, `renderer`) compiled to **WebAssembly** with wasm-pack (`renderer` uses `wasm-bindgen`, `cdylib`) and called from Node. README: "The code is based on the `one2html` and `onenote.rs` projects created by https://github.com/msiemens. We adapted it to target WebAssembly, adding Node.js functions that could interface with the host machine." The renderer turns the parsed notebook into HTML (askama templates). Joplin then pulls ink `<svg>` out into image resources and runs its HTML importer.
- **License:** `package.json` says `"MPL-2.0-no-copyleft-exception"`; `LICENSE` is the MPL-2.0 text headed "The OneNote converter is also based on github.com/msiemens/onenote.rs". The Joplin app around it is AGPL-3.0-or-later (the fixtures vendored into onenote.rs carry that notice).
- **What it added:** a desktop (revision store) parser, `parser/src/local_onestore/` ("Desktop: Support importing `.one` files from OneNote 2016 (#13391)", 2025-10-16), alongside `fsshttpb_onestore/`. `onestore::parse_onestore` tries the local format first and falls back to FSSHTTPB on `NotLocalOneStore`. Later commits added: chunked reading of large files (PRs #15117 and #15195, per onenote.rs issue #30), printout fixes (#15124), invalid attachments imported as empty (#14177), and the correct page version (#13850). **This work was merged upstream into onenote.rs 2.0.0** (onenote.rs PR #28: "This incorporates the work from .../joplin/.../onenote-converter. This includes the new parser for OneNote desktop files ..."). So the Joplin package is now a parallel, WASM-oriented fork rather than the only source of desktop support. It is not published as a crate (`parser` is version 0.0.1).
- **Accepted inputs** (`InteropService_Importer_OneNote.ts`): `.zip` (OneDrive download), `.one`, and `.onepkg`. The docs say "`*.onepkg` files can only be imported if Joplin is running on Windows". Inside the zip it reads `.one`, `.onepkg`, and `.onetoc2`, and skips `OneNote_RecycleBin.onetoc2`.

## 6. Attachments outside the `.one` file: CONFIRMED (threshold UNVERIFIED)

- MS-ONESTORE 1.1 Glossary: "**file data object**: An object that represents a file that was inserted into a OneNote revision store file. It can be stored internally as a data stream in the revision store file, or externally in the onefiles folder." And: "**onefiles folder**: A folder that stores file data objects for a OneNote revision store file. It is located in the same directory as the revision store file and the folder name maps to the name of the revision store file. For example, if the revision store file is named "section.one" the onefiles folder is named "section_onefiles"." MS-ONE 2.1.5 "File Data Object" repeats this.
- MS-ONESTORE 2.5.27 `ObjectDeclarationFileData3RefCountFND` ([link](https://learn.microsoft.com/en-us/openspecs/office_file_formats/ms-onestore/da2bbc7d-0529-4bf4-a843-6f3f55c87e8f)) and 2.5.28: `FileDataReference` "MUST begin with one of the following strings: "<file>"; "<ifndf>"; "<invfdo>"".
  - `<file>` is "A file in the onefiles folder", and SHOULD name an existing file whose "name portion ... MUST be a string form of a UUID ... The extension MUST be "onebin"".
  - `<ifndf>` references a `FileDataStoreObject` (2.6.13) "that MUST represent one of the FileDataStoreObjectReferenceFND.guidReference fields" (2.5.22, reached via `FileDataStoreListReferenceFND` 2.5.21 in the root file node list).
  - `<invfdo>` marks an invalid reference "followed by an empty string".
- 2.6.13 `FileDataStoreObject`: `guidHeader` `{BDE316E7-...}`, an 8-byte `cbLength`, the data padded to 8 bytes, then `guidFooter` `{71FBA722-...}`.
- `.onetoc2` is the notebook table of contents (MS-ONE 2.1.15: "This data is stored in a table of contents (.onetoc2) file"; its root MUST be `jcidPersistablePropertyContainerForTOC`). It does not hold attachments.
- **UNVERIFIED:** the size or condition that makes OneNote choose `<file>` over `<ifndf>`. Neither spec states one. No fixture in onenote.rs or Joplin uses `<file>`; the onenote.rs TODO says as much. Also unknown: whether `_onefiles` folders survive a OneDrive download or `.onepkg` export.

## 7. PDF printouts: PARTLY

- **The spec has no printout flag. CONFIRMED absent:** MS-ONE contains no "printout", "PDF" or "XPS" string. The relevant spec items are:
  - `jcidImageNode` (2.2.24, JCID 0x00060011) with `PictureContainer`, `ImageFilename` (2.2.75, "the name of a file that was inserted into a page as an image"), `RichEditTextUnicode` (OCR text), `IsBackground` (2.3.61), and **`DisplayedPageNumber`** (2.3.95): "the zero-based page number that is displayed for an image in a series of images when jcidImageNode.PictureContainer references an image format that supports multiple pages."
  - `jcidEmbeddedFileNode` (2.2.32, 0x00060035) with `EmbeddedFileContainer`, `EmbeddedFileName`, `SourceFilepath`, and a `PictureContainer` icon that "MUST be set".
- **Observed on a real sample.** Joplin's `test-data/Printout.one` (revision store, added in "Fix PDF printouts are imported as broken images (#15124)", 2026-04-19) was dumped with `onenote.rs inspect --section`. The page contains:
  1. an `Image` whose data is **PNG** (`89504e47...`), with `image_filename: "test4_1.pdf"`, `displayed_page_number: 1`, OCR `text: "Test \nTest! \nmaln "`, `picture_width/height` about 17.0 x 22.0 (half-inch units), positioned on the page;
  2. an `Outline` containing an `EmbeddedFile` `"test4.pdf"` whose data starts with `%PDF-1.7` (`25504446...`), with a PNG icon.
- So, for a one-page PDF: one rasterised PNG image node carrying the page number and OCR text, plus the original PDF as an embedded file.
- **UNVERIFIED:**
  - how other producers encode multi-page PDFs (see [the eight-page check](#real-files-and-the-specification));
  - whether the attachment is optional (the user can choose a printout without the file, but that was not confirmed here);
  - why `DisplayedPageNumber` is 1 when the spec says it is zero-based (it could be 1-based in practice, or the PDF's page 2; one sample cannot tell);
  - XPS or other printout sources.

---

## Claim 4: planned features vs MS-ONE (PDF handling)

This extra claim was added by the coordinator. It is separate from claim 4 above (`onenote_parser`). The question: can OneNote's format represent oxnote's planned PDF model in a way that OneNote would keep, or would OneNote drop or flatten it?

### How a printout is actually stored

The evidence is Joplin's `Printout.one`, dumped raw with `inspect --onestore` and compared against the MS-ONE v3.4 property ID table.

- **Image node** (`jcidImageNode`, JCID 0x00060011) placed directly on the page (`ElementChildNodesOfPage`, MS-ONE 2.2.x). It carries:
  - documented properties: `ImageFilename` 0x1C001DD7 = `"test4_1.pdf"`; `DisplayedPageNumber` 0x14003480 = 1; `PictureWidth`/`PictureHeight`; OCR text in `RichEditTextUnicode`; LCID; offsets; and `PictureContainer` pointing to a `jcidPictureContainer14` file data object that holds a **PNG**, not the PDF;
  - **undocumented properties** (absent from the MS-ONE property ID table and from onenote.rs's `PropertyType` enum): `0x1D84` (16-byte value), `0x1D85` (bool true), `0x1DF9` (u32 1), `0x3481` (u32 0, the ID right after DisplayedPageNumber), `0x3403`, `0x35C1` (an ObjectID reference), `0x1DFB`, `0x1DFC` (byte blobs), `0x1D61`, `0x35D1`, `0x35D2`.
- **Embedded file node** (`jcidEmbeddedFileNode`, 0x00060035) inside an outline. It carries `EmbeddedFileName` `"test4.pdf"`, `SourceFilepath` 0x1C001D9D = `"C:\Users\...\Downloads\test4.pdf"`, and an `EmbeddedFileContainer` holding the full PDF bytes.
- **Link between the page image and the source file.** None is documented: MS-ONE's `jcidImageNode` (2.2.24) and `jcidEmbeddedFileNode` (2.2.32) child-element lists contain no reference to each other. In the sample, **the undocumented property `0x1D84` holds the identical 16-byte value on both the image node and the embedded file node** (`19 7B A3 54 E9 EA C1 4E 87 1C CA 14 BC 08 FA 14`). That points to an undocumented printout-group or link GUID. This is an inference from a single sample: **UNVERIFIED**.
- **Spec support for multi-page images:** `DisplayedPageNumber` (MS-ONE 2.3.95) is "the zero-based page number that is displayed for an image in a series of images when jcidImageNode.PictureContainer references an image format that supports multiple pages". The spec therefore has a concept of several image nodes showing different pages of **one multi-page image** (such as TIFF). It does not cover a PDF; in the sample each page image is a separate PNG.
- **Extensibility rule** (MS-ONESTORE 1.6, Versioning): "Programs that implement this structure specification that encounter data that identifies itself as a type that is unknown to the application will ignore that data and leave it unchanged when persisting the file again." This covers new FileNode types, object types (JCIDs) and PropertyIDs. Whether OneNote itself honours this, and what happens when a user edits or moves an object that carries foreign properties, is **UNVERIFIED** (that needs a test against real OneNote).

### Each planned feature

| Feature | Representable in the OneNote format so that OneNote keeps it? | Verdict |
|---|---|---|
| **(a)** The PDF stays one linked document object whose pages are referenced | **Partly.** One `jcidEmbeddedFileNode` with the whole PDF plus N `jcidImageNode` page images is exactly what OneNote writes, so on export the PDF stays a single object. The page-to-PDF link, however, is only the undocumented `0x1D84` (and maybe `0x35C1`, `0x1DF9`, `0x3481`), and MS-ONE has no documented "page N of embedded file X" reference. Each page still has to be a raster image node for OneNote to show anything. The model "one document whose pages are rendered on demand" cannot be expressed: OneNote has no PDF-rendering node type | **PARTLY**: storage as one file plus page images is CONFIRMED from the sample; the link semantics are **UNVERIFIED** |
| **(b)** Update the PDF (replace selected pages) and keep annotations on the right pages | **No documented mechanism.** Nothing in MS-ONE ties an annotation (ink, or an outline placed over the image) to a page image. Annotations are just siblings on the page, positioned by `OffsetFromParentHoriz/Vert`. A replaced page becomes a new image node and a new embedded PDF; OneNote's own behaviour on "update printout" is not in the spec. oxnote can keep its own page-identity mapping internally, but on export to `.one` that mapping survives only as unknown properties, if OneNote preserves them | **UNVERIFIED** (not in spec). Expect OneNote to treat the result as flat images plus loose annotations |
| **(c)** Delete page ranges (e.g. from page 600, or before page 120) | **Yes for the visible pages**: each page is an independent `jcidImageNode`, and dropping nodes is ordinary page content. The embedded PDF would still contain all pages unless oxnote rewrites it, and the undocumented `DisplayedPageNumber`/`0x1D84` relationship to a now-shorter PDF is untested | Dropping images: **CONFIRMED** representable. Consistency with the embedded PDF: **UNVERIFIED** |
| **(d)** Annotation layers over pages | **No layer concept in MS-ONE.** Page content is a flat list (`ElementChildNodesOfPage`: image, outline and embedded file nodes) with z-order only implied by order. Ink is not documented in MS-ONE at all (0 hits for ink JCIDs; onenote.rs reads ink from undocumented structures). Layers would have to be flattened into ordinary page objects on export, or kept as unknown object types and properties that MS-ONESTORE 1.6 says should be preserved | **Flattened on export** for anything OneNote must show. Preserving the layers: **UNVERIFIED** |

**Bottom line:** the planned PDF model is richer than anything MS-ONE documents. On import, oxnote can rebuild (a) from OneNote data by grouping image nodes and the embedded PDF (via `ImageFilename` like `<name>_<n>.pdf`, `DisplayedPageNumber`, and the shared undocumented `0x1D84`), then treat (b) to (d) as oxnote-only features. For export back to OneNote, plan to flatten: one embedded PDF plus one image node per kept page, with annotations as plain page objects. Only test against real OneNote could show whether oxnote metadata stored as unknown properties survives an edit.

---

## Implications for the importer

- **Build on `onenote_parser` 2.1 (MPL-2.0, Rust).** It reads both packagings, `.onetoc2`, and `.onepkg` (feature `onepkg`), passes its full suite on stable, handles 100+ MB files, and exposes images with `displayed_page_number`, OCR text, embedded files, ink, and math. MPL-2.0 is file-level copyleft: using it as a dependency is fine, but changes to its own files must be shared. Track HEAD, which has useful fixes since 2.1.0.
- **Do not build on the Joplin fork.** It is WASM/Node-oriented, unpublished, and its desktop work is already upstream.
- **Sniff per file, not per notebook.** Read `guidFileFormat` at offset 48. Mixed notebooks exist (FSSHTTPB sections next to a revision-store `.onetoc2`).
- **Risks:**
  - `<file>` attachments in `*_onefiles/*.onebin` are unsupported upstream and have no fixture. We would need our own resolver (the format is documented) and a real sample.
  - Printouts: match image names to embedded PDFs heuristically. The spec has no printout flag.
  - Encrypted sections and the open parser bug #39 (copied outlines).
  - OneNote for the web, Mac, and Windows 10 export packaging is unverified. We need real exports from each.
  - Patent cover: MS-ONE and MS-ONESTORE are under the OSP, but MS-FSSHTTPB, which the 2.8 packaging depends on, is not on the OSP list. Get a legal check before shipping.
- **Export back to OneNote (if ever wanted):** no Rust option is usable. Notecraft's writer has no license and has never been opened in OneNote. OfficeIMO (MIT, .NET) is the only open writer that claims OneNote round-trips, and it would be the reference to study or validate against. Expect real OneNote testing on Windows to be mandatory.

## Real files and the specification

These observations explain the [import coverage](../onenote-parity.md). They describe specific files and OneNote
behaviour. They do not establish new requirements for other producers.

- **PDF page numbers.** MS-ONE 2.3.95 describes a zero-based index into a multi-page image. In `Printout.one`,
  the image is a single PNG and its `DisplayedPageNumber` is 1 for the only page of the attached PDF. The
  [importer](../../crates/oxnote-import-one/src/printout.rs) prefers the one-based suffix in `test4_1.pdf`,
  falling back to the stored number as-is and then zero. The [fixture tests](../../crates/oxnote-import-one/tests/fixtures.rs)
  check index 0 in `printout_becomes_pdf_document` and eight image blocks mapped to indices 0 through 7 in
  `multi_page_printout` (optional large desktop sample). This leaves unsuffixed names less certain.
- **Display dimensions.** The stored layout box alone underestimates a printout's displayed width and height
  by 1.44 pt each in OneNote's page XML. The [M15 measurements](../superpowers/milestones/m15-ink-fidelity.md#m15-4-images-not-matched-by-position-against-onenote)
  include resized printouts. Ordinary pictures keep their layout dimensions. See `image_sizes_match_onenote_oracle`.
- **Missing properties.** In `ink.one`, a text run refers to a missing style and an ink stroke lacks ink bias.
  The parser defaults the bias to `Both` and reports both issues in the
  [probe snapshot](../../crates/oxnote-cli/tests/snapshots/probe_snapshots__joplin_ink.snap).
  By contrast, the [OfficeIMO cases](../../tools/onenote-harness/known-failures.json) lack an original author
  on outline elements. The parser rejects these sections even when OneNote can read them.

## What was run

- Cloned msiemens/onenote.rs; ran `cargo test` (two variants, above) and `inspect` on fixtures and Joplin test-data.
- Sparse-cloned laurent22/joplin `packages/onenote-converter` and fetched `InteropService_Importer_OneNote.ts` and `readme/apps/import_export.md`.
- Sparse-cloned joshmaster2165/Notecraft (`onenote-re/writer-rs`, `notecraft/docs`). Its tests were not run.
- Downloaded the [MS-ONESTORE]-250520.docx and [MS-ONE]-221115.docx specs and extracted their text. Fetched the OSP page, the Aspose docs and API reference, OfficeIMO's current-state doc, and LibMsON source.
- A Python script decoded header GUIDs (bytes_le) at offsets 0, 16, 32, and 48 for every fixture.
