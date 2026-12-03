# Tooling, legal, naming: claim verification

Verified 2026-12-03 from primary sources (GitHub API, raw repo files, registries, official pages). Verdicts: CONFIRMED / PARTLY / REFUTED / UNVERIFIED / UNTESTED.

| # | Claim | Verdict |
|---|---|---|
| 1 | xtool builds, signs, installs SwiftPM iOS apps from Linux; needs Xcode.xip; no storyboards, asset catalogs, simulator, debugger; no App Store Connect upload | **PARTLY** (simulator part is wrong) |
| 2 | Implementing from [MS-ONESTORE]/[MS-ONE] is allowed; § 69e UrhG allows decompilation only if the info is not otherwise readily available | **CONFIRMED** (as text says; not legal advice) |
| 3 | Name "oxnote" | **PARTLY free**: package registries free, several same-name collisions elsewhere, trademarks UNVERIFIED |
| 4 | On2Od / "onenote-spatial" keeps spatial layout and ink | **PARTLY**: parses .one locally (no Graph API), has ink code; quality UNTESTED |
| 5a | Large attachments can live outside the .one file | **PARTLY**: external storage confirmed, "large" (size rule) UNVERIFIED |
| 5b | Pen latency budget: sampling ~4 ms, display ~8-16 ms | **CONFIRMED** for the inputs (240 Hz, 120 Hz); end-to-end budget UNVERIFIED (measure on device) |

---

## 1. xtool: PARTLY

Sources: README https://github.com/xtool-org/xtool (main), releases via GitHub API (latest: `2.0.0-beta.2`, 2026-11-25; latest stable `1.24.0`, 2026-10-26), Linux install doc `Documentation/xtool.docc/Installation-Linux.md`, Swift Forums post by the author (2025-05-08) https://forums.swift.org/t/xtool-cross-platform-xcode-replacement-build-ios-apps-on-linux-and-more/79803 .

- **Build/sign/install from Linux: CONFIRMED.** README: "Cross-platform Xcode replacement. Build and deploy iOS apps with SwiftPM on Linux, Windows, and macOS." and "Build a SwiftPM package into an iOS app / Sign and install iOS apps / Interact with Apple Developer Services programmatically". Windows is via WSL with USB passthrough (usbipd).
- **Needs Xcode.xip: CONFIRMED.** Installation-Linux.md: "Download **Xcode 27.1** from <https://developer.apple.com/download/all/?q=Xcode>. Note the path where `Xcode.xip` is saved." and "xtool will extract the Xcode XIP to generate and install an iOS Swift SDK for you." Download requires an Apple ID login in a browser.
- **No storyboards / asset catalogs on Linux: CONFIRMED.** 2.0.0-beta.1 notes: "On Linux/WSL we don't yet support some tools (asset catalogs, app intents, storyboards) but many of these will come in future releases." Forum post: asset catalogs "require reverse engineering", images can be shipped as raw files. Open issues #219, #325 (asset catalog compilation).
- **No simulator: REFUTED as stated.** 1.11.4 release notes: "On any platform: `xtool dev build --triple arm64-apple-ios-simulator` builds for sim" and "On macOS: `xtool dev --simulator` builds and installs to sim". 2.0 adds hot reload in the simulator, on macOS. Correct wording: *no simulator on Linux* (Apple's simulator only runs on macOS), building for it works.
- **No debugger: CONFIRMED (as of the forum post, no release note adds it).** Forum: "LLDB debugging: ... Apple has recently made a number of changes to the way you invoke LLDB's debugserver on iOS ... I definitely want to integrate this into xtool down the road." No release note in the 34 releases mentions lldb/debug support.
- **No App Store Connect upload: CONFIRMED, still open.** Forum: "it doesn't let you deploy builds to App Store Connect yet. Luckily 1) iTMSTransporter is cross-platform and 2) we have all the other infra in place to interact with the ASC API". Issues #117 "Upload build to App Store" (opened 2025-06-13) and #327 "xtool: add upload command for App Store Connect" (2026-10-12) are both **open**; no release note through 2.0.0-beta.2 mentions upload/TestFlight/Transporter. (xtool can authenticate with an App Store Connect API key, but that is for signing/provisioning, not uploading.)
- Other limits from the forum post worth carrying: only "Application" targets at the time (app extensions later; repo now has `Appex.md` docs), Apple-proprietary macros (e.g. SwiftData) do not work on Linux. 2.0 betas add Xcode project builds, macOS app builds (no Mac signing yet) and Metal on Linux via Wine.

## 2. Legal: CONFIRMED (text only, not legal advice)

**Microsoft Open Specifications notice**, shown on https://learn.microsoft.com/en-us/openspecs/office_file_formats/ms-onestore/ and .../ms-one/ :

> "Copyrights. This documentation is covered by Microsoft copyrights. Regardless of any other terms that are contained in the terms of use for the Microsoft website that hosts this documentation, you can make copies of it in order to develop implementations of the technologies that are described in this documentation and can distribute portions of it in your implementations that use these technologies or in your documentation as necessary to properly document the implementation."

> "No Trade Secrets. Microsoft does not claim any trade secret rights in this documentation."

> "Patents. Microsoft has patents that might cover your implementations ... However, a given Open Specifications document might be covered by the Microsoft Open Specifications Promise or the Microsoft Community Promise."

The Open Specification Promise page (https://learn.microsoft.com/en-us/openspecs/dev_center/ms-devcentlp/1c24c7c8-28b0-4ce1-a47d-95fe1ff504bc, revised 2023-02-24) lists under Office File Formats both **"[MS-ONE]: OneNote File Format"** and **"[MS-ONESTORE]: OneNote Revision Store File Format"** as Covered Specifications: "Microsoft irrevocably promises not to assert any Microsoft Necessary Claims against you for making, using, selling, offering for sale, importing or distributing any implementation to the extent it conforms to a Covered Specification". The promise lapses for anyone who sues Microsoft over its implementation of the same spec. Trademarks ("OneNote") are explicitly not licensed: "This notice does not grant any licenses under those rights."

**§ 69e UrhG** (https://www.gesetze-im-internet.de/urhg/__69e.html, "Dekompilierung"), relevant condition, Abs. 1 Nr. 2:

> "(1) Die Zustimmung des Rechtsinhabers ist nicht erforderlich, wenn die Vervielfältigung des Codes oder die Übersetzung der Codeform ... unerläßlich ist, um die erforderlichen Informationen zur Herstellung der Interoperabilität eines unabhängig geschaffenen Computerprogramms mit anderen Programmen zu erhalten, sofern folgende Bedingungen erfüllt sind: ... 2. die für die Herstellung der Interoperabilität notwendigen Informationen sind für die in Nummer 1 genannten Personen noch nicht ohne weiteres zugänglich gemacht; 3. die Handlungen beschränken sich auf die Teile des ursprünglichen Programms, die zur Herstellung der Interoperabilität notwendig sind."

Also Abs. 1 Nr. 1 (only a licensee or other authorised user), Abs. 2 (information may not be used for other purposes, passed on except as needed for interoperability, or used to build a program with substantially similar expression). Reading: where the published specs already contain the needed information, decompiling OneNote to get it is not covered by § 69e. Gaps the specs do not cover (if any) would have to meet all three conditions. Note § 69e is about decompiling the program; analysing your own `.one` data files is a different question that this text does not address.

## 3. Name "oxnote": PARTLY free

| Where | Result | Source |
|---|---|---|
| crates.io `oxnote` | 404, free; search `q=oxnote` returns no crates | https://crates.io/api/v1/crates/oxnote |
| npm `oxnote` | 404, free | https://registry.npmjs.org/oxnote |
| PyPI `oxnote` | 404, free | https://pypi.org/pypi/oxnote/json |
| GitHub user `oxnote` | **Taken**: a personal *User* account (not an org), created 2013-03-14, South Korea, company field "vjs Co. Ltd.", 11 public repos, 0 followers: `vjs` (JS mini framework, 2 stars), `vjs.core`, `vpack`, `vjstutor`, `epsession`, `cvtutor`, `docker-scripts`, `redmine-alpine`, `rmagick-alpine`, `unreal-mcpython` (pushed 2025-06), `hwpxjs` (pushed 2025-09). None is a note app. `github.com/oxnote` is not available for us. | https://api.github.com/users/oxnote |
| GitHub repos named oxnote | 15 hits for `in:name`. Relevant: **`bartl3by/OXNote`**, "a desktop application for Open-Xchange AppSuite users designed for taking, organizing and sharing richtext notes", Python, GPL-3.0, 3 stars, created 2018, last release v0.1.2-alpha (2018), last push 2025-02. Others: `sparkymat/oxnotes` (terminal note app, Go, 2021), `hozzijeong/oxnote` (O/X quiz notes), `della2809-gif/oxNote` (2026-08, no description), `channingbreeze/oxnote`, `jung33010/oxnote`. | GitHub search API |
| Apple App Store (`entity=software`, `macSoftware`, `iPadSoftware`, US) | No app named oxnote; only fuzzy note-app matches | https://itunes.apple.com/search?term=oxnote&entity=software |
| Google Play | **"OxNotes"** (subtitle "private notebook") (`com.creativesapp.oxnotes`), notes/reminders/widgets app, 10+ downloads, updated 2026-10-16 | https://play.google.com/store/apps/details?id=com.creativesapp.oxnotes |
| Web search | Top hit is the `bartl3by/OXNote` repo; near names: "Oxid Note" (macOS sticky notes in Rust), "Voxnote" (iOS transcription) | web search 2026-12-03 |
| oxnote.com | **Registered** since 2016-11-02, expires 2027-11-02, registrar Gabia, Inc. (KR), NS `ns.domainca.com`; resolves to 121.254.178.238, serves a frameset page | https://rdap.org/domain/oxnote.com |
| oxnote.app, oxnote.dev | Not found in Google Registry RDAP (404), likely free | https://pubapi.registry.google/rdap/domain/oxnote.app |
| oxnote.io | WHOIS `whois.nic.io`: "Domain not found." | port 43 |
| oxnote.org | Not found in PIR RDAP (404) | https://rdap.publicinterestregistry.org/rdap/domain/oxnote.org |
| oxnote.de | DENIC WHOIS: "Status: free" | `whois.denic.de` |
| Trademarks | **UNVERIFIED**: USPTO search API refused scripted access (405), no EUIPO/DPMA API reachable. Check by hand: EUIPO eSearch https://euipo.europa.eu/eSearch/ , DPMAregister https://register.dpma.de/DPMAregister/marke/basis , USPTO https://tmsearch.uspto.gov/ , WIPO Global Brand Database https://branddb.wipo.int/ (covers EU and DE marks too) | |

Takeaway: registry names (crates, npm, PyPI) and `.app`/`.dev`/`.io`/`.de` are open; the GitHub handle and `.com` are taken; two other small note apps already use OXNote / OxNotes (an inactive GPL desktop app and a tiny Android app). Neither is evidence of a trademark, but both are same-category name collisions.

## 4. On2Od ("onenote-spatial"): PARTLY, ink quality UNTESTED

- Listing https://community.obsidian.md/plugins/onenote-spatial : display name **"On2Od"**, author `lalogeorgi`, 235 downloads, "Spatial import and GPU rendering of Microsoft OneNote notebooks in Obsidian using PixiJS." `community-plugins.json` (obsidianmd/obsidian-releases): `"id": "onenote-spatial"`, `"repo": "lalogeorgi/OneNote2Obsidian"`, description ends "This plugin has not been manually reviewed by Obsidian staff."
- Repo https://github.com/lalogeorgi/OneNote2Obsidian : TypeScript, MIT, 3 stars, created 2026-08-21, last push 2026-09-22 (HEAD `aef9df3`). README status "Alpha / In Active Development".
- **How it gets the data: local `.one` / `.onepkg` parsing, not Graph API. CONFIRMED from code.** `src/parser/binary/` holds `MsOneStoreParser.ts` (838 lines), `MsOneDocumentBuilder.ts` (2188), `CabExtractor.ts` (for `.onepkg`), `IsfParser.ts` (259). No `graph.microsoft`, MSAL or OAuth anywhere in `src`; README: "100% Local & Offline: Zero telemetry, zero analytics, zero external network requests". Desktop only (Node APIs); no password-protected sections, no pre-2010 formats.
- **Spatial layout: code present.** README: "preserves exact 2D coordinates"; output is a `.onecanvas.json` sidecar plus a Markdown projection. Note the builder also *adjusts* layout (comments around lines 1296-1407 shrink outline widths and resolve overlaps), so it is not a pure 1:1 coordinate copy.
- **Ink: code present, fidelity doubtful.** `convertInk` reads property `0x340b` (`INK_DATA`) from `INK_NODE` (JCID `0x0014`) objects and hands bytes to `IsfParser.parse`. That parser's primary path decodes the bytes as a flat stream of variable-length signed integers and *guesses* the channel count from divisibility (`totalCount % 5 === 0` then 5 channels, else 3, else 2), then delta-decodes X/Y/pressure; the fallback walks a few tag bytes (`0x00/0x01` attributes, `0x08/0x0a` packets). There is no real ISF decoder (no Huffman / bit-packing / gorilla decompression of packet data). Pen type (pen/highlighter/pencil) is inferred from colour and width heuristics.
- README claims "67 Suites / 340 Passed" tests, but the cloned repo contains **no `*.test.ts` files and no `.one` fixtures**, so the claims are not backed by anything in the public tree.
- **"Try on a real notebook": UNTESTED.**

## 5a. Attachments outside the .one file: PARTLY

[MS-ONESTORE] 1.1 Glossary (https://learn.microsoft.com/en-us/openspecs/office_file_formats/ms-onestore/ba2ccfe9-f8d9-4a32-ad9c-3b0b6e1037d6):

> "file data object: An object that represents a file that was inserted into a OneNote revision store file. It can be stored internally as a data stream in the revision store file, or externally in the onefiles folder."

> "onefiles folder: A folder that stores file data objects for a OneNote revision store file. It is located in the same directory as the revision store file ... if the revision store file is named "section.one" the onefiles folder is named "section_onefiles"."

2.5.27 ObjectDeclarationFileData3RefCountFND (https://learn.microsoft.com/en-us/openspecs/office_file_formats/ms-onestore/da2bbc7d-0529-4bf4-a843-6f3f55c87e8f): `FileDataReference` must start with `<file>` ("A file in the onefiles folder ... The name portion of the file name MUST be a string form of a UUID ... The extension MUST be "onebin""), `<ifndf>` (an internal FileDataStoreObject, by GUID) or `<invfdo>` (invalid reference).

So: external storage of attachments is **confirmed** (`<section>_onefiles/<uuid>.onebin`). That it happens for *large* files, and at what size, is **not stated in the spec: UNVERIFIED** (check with real notebooks). Import implication: a lone `.one` can have dangling `<file>` references; the importer must look for the sibling `_onefiles` folder and handle `<invfdo>`.

## 5b. Pen latency inputs: CONFIRMED (inputs only)

- **Sampling ~4 ms.** Apple, "Handling input from Apple Pencil" (https://developer.apple.com/documentation/uikit/handling-input-from-apple-pencil): "Devices that work with Apple Pencil can report touches at up to 240 Hz. Because UIKit usually reports touches at around 60 Hz, any additional touches are coalesced into a single touch representing the last location." Same in `UIEvent.coalescedTouches(for:)`: "Some devices gather touch data at rates up to 240 Hz". 1/240 s = **4.17 ms**. Apple says "up to", not "always", and does not tie it to iPad Pro only. (The 2015 iPad Pro press release only says latency was "dramatically" reduced, no number; the WWDC16 "Leveraging Touch Input" session page now redirects to the index.)
- **Display ~8 ms.** iPad Pro tech specs (https://www.apple.com/ipad-pro/specs/): "ProMotion technology with adaptive refresh rates from 10Hz to 120Hz". 1/120 s = **8.33 ms** per frame; 60 Hz iPads (non-ProMotion) = 16.7 ms. Adaptive refresh means the app must keep the display at 120 Hz while drawing.
- Implication for the app: UIKit delivers events at display rate, so the 240 Hz samples only arrive via `coalescedTouches`; Apple also documents `predictedTouches` (https://developer.apple.com/documentation/uikit/minimizing-latency-with-predicted-touches) to hide latency.
- **End-to-end pen-to-pixel budget for oxnote (Rust renderer + compositor): UNVERIFIED**, must be measured on device.
