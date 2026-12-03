# Getting notes back into OneNote: verification

Checked 2026-12-03 against primary sources (Microsoft Support, Microsoft Learn, the Graph docs source repo `microsoftgraph/microsoft-graph-docs-contrib`, Wayback Machine snapshots of the support page). Quotes are verbatim. Nothing was tested against a real OneNote install.

Verdicts: CONFIRMED / PARTLY / REFUTED / UNVERIFIED / UNTESTED.

---

## Claim 1: a `.one` file written by oxnote does not really get you back into OneNote

**Verdict: PARTLY.** The web import route is gone (confirmed). The desktop app can still open local `.one` section files and local notebooks and move them to OneDrive (confirmed by official docs), so a valid `.one` written by oxnote *could* be a way back through the Windows desktop app. Whether OneNote accepts a `.one` that oxnote writes is **UNTESTED**.

### 1a. Web "OneNote Notebook Importer": CONFIRMED deprecated

Page: "Export OneNote notebooks", https://support.microsoft.com/en-us/office/export-and-import-onenote-notebooks-a4b60da5-8f33-464e-b1ba-b95ce540f309 (meta `ms.date` 04/30/2025, `updated_at` 2026-11-26).

> Import a OneNote notebook
> This functionality is now deprecated. To reuse your OneNote pages, see Export notes from OneNote as a PDF.

- **No date is given on the page.** The Wayback Machine brackets when the note appeared: the snapshot of 2025-06-03 (`20250603004529`) still has the full import steps ("In any browser, go to the OneNote Notebook Importer ... select Import"); the snapshot of 2025-06-13 (`20250613023012`) has the deprecation note. So the note was added between **2025-06-03 and 2025-06-13**. Snapshots from 2025-08 to 2026-03 show the note above the old steps; the current page has removed the steps.
- Export still exists, web only and personal OneDrive only: "Exporting notebooks through OneNote for the web is only available for notebooks stored on personal OneDrive accounts. It will not work for notebooks stored on OneDrive (work or school) or SharePoint."
- The page's own way to open an exported notebook is the Windows desktop app: "you can open the downloaded notebook in the OneNote Windows app ... Extract (unzip) the downloaded ZIP file ... open the OneNote app and double-click the file named OneNote Table of Contents" and "This process is only supported in OneNote for Windows and isn't supported on iOS."

### 1b. OneNote (desktop, formerly 2016) opening local `.one` / `.onepkg`, moving to OneDrive

- **Opening a local `.one` section file: CONFIRMED (official).** "Moving to OneNote on Windows", https://support.microsoft.com/en-us/office/moving-to-onenote-on-windows-4ba7b498-aafc-44b1-8326-a582a6c71196 (ms.date 04/10/2026), on recovering unsynced notes from the backup folder:
  > Each .one file is a section, double-click to open it, then right-click to Move or Copy it into your notebook. Repeat until all sections are restored.

  This is the most useful official evidence for a way back: open a loose `.one` section, then Move or Copy it into a cloud notebook. Note the files there are OneNote's own backups, not third-party files.
- **Opening local notebooks:** "Open a notebook in OneNote for Windows", https://support.microsoft.com/en-us/onenote/onenote-help-and-learning/open-a-notebook-in-onenote-for-windows (ms.date 04/21/2026, applies to OneNote for Microsoft 365 / 2024 / 2021 / 2016): File > Open, "If the notebook you want isn't stored in the same location as the notebook you currently have open, click one of the available locations under Open from other locations". Plus the "OneNote Table of Contents" double-click route quoted in 1a.
- **Importing `.onepkg`: UNVERIFIED.** No current official page found that documents opening/importing a `.onepkg` in the desktop app. Only Microsoft Q&A community answers (not primary) say it works by double-click in the desktop app. Official negative evidence only: OneNote for the web "can't open notebooks in other file formats. For example, these formats are not supported: OneNote 2003 or OneNote 2007 notebooks (.one), OneNote Package (.onepkg), and Portable Document Format (PDF)." (https://support.microsoft.com/en-us/onenote/onenote-for-web-help-and-learning/differences-between-using-a-notebook-in-the-browser-and-in-onenote)
- **Moving a local notebook to OneDrive: CONFIRMED, but the menu path changed.** "Move a OneNote notebook to OneDrive", https://support.microsoft.com/en-us/office/move-a-onenote-notebook-to-onedrive-0af0a141-0bdf-49ab-9e50-45dbcca44082 (ms.date 04/06/2026). Current app (OneNote for Microsoft 365): "Click on File > Save a Copy ... Browse to navigate to your desired folder on your OneDrive ... click Save to move the notebook into the desired location in OneDrive." OneNote 2016 to 2024: "Click on File > Share. Select the OneDrive you wish to move the Notebook to." The "Share > Move Notebook" wording appears only on the OneNote 2013 page (https://support.microsoft.com/en-us/office/how-to-move-my-local-notebooks-to-onedrive-or-sharepoint-7343c424-cdee-4bbf-9245-312549e81fc0): "click File > Share ... Click Move Notebook", with "OneNote notebooks saved in OneDrive are limited to 2GB."
- **Physical test (does OneNote accept a `.one` written by oxnote, and does it survive Save a Copy to OneDrive): UNTESTED.** Needs a Windows machine with the OneNote desktop app.

### 1c. OneNote for Windows 10 (UWP): CONFIRMED retired

Same "Moving to OneNote on Windows" page:
> As of October 14, 2025, OneNote for Windows 10 has officially reached End of Support (EOS) and will now transition into a read-only mode. This means: You can still open and view your existing notes but not create, edit, or sync content because it's no longer supported.

Also: "OneNote for Windows 10 is no longer included in Windows 11 versions as an inbox app." Learn migration guide (https://learn.microsoft.com/en-us/microsoft-365-apps/deploy/onenote-for-windows-10-migration-guide, ms.date 2025-05-08): "OneNote for Windows 10 will reach end of support in October 2025." Step-by-step guide (https://support.microsoft.com/en-us/onenote/step-by-step-migration-guide-onenote-for-windows-10-to-onenote-on-windows) repeats October 14, 2025. The UWP app was cloud-only anyway, so it was never a target for local files.

---

## Claim 2: Microsoft Graph as a way back without writing `.one`

**Verdict: PARTLY.** Graph can create pages from HTML with absolute positioning, images, attachments and rendered PDFs. It **cannot create ink** according to current docs, so it is not a lossless way back for handwritten notes.

Sources: Graph docs repo `concepts/` and `api-reference/v1.0/` (main branch, fetched 2026-12-03), rendered at https://learn.microsoft.com/en-us/graph/...

- **Input format** (onenote-create-page, ms.date 11/07/2024): `POST /me/onenote/sections/{id}/pages` (also `/me/onenote/pages` for the default section). Body is HTML (`text/html`) or `multipart/form-data` with a required `Presentation` part. "If you're sending binary data, you must use a multipart request." "Input HTML should be UTF-8 encoded and well-formed XHTML." "JavaScript code, included files, and CSS are removed." "Microsoft Graph supports a subset of HTML elements": head/body, title/meta (title and `created` date), h1-h6, p, ul/ol/li, table/tr/td (nested), pre, b/i, plus img/object/iframe. "Features that don't exist in OneNote have nothing to be translated to."
- **Absolute positioning** (onenote-abs-pos, ms.date 11/07/2024): "The body element must specify `data-absolute-enabled="true"`." "Only `div`, `img`, and `object` elements can be absolute positioned elements." They "must be direct children of the `body` element" and "cannot be nested". CSS: top/left on all, width on div/img, height on img only ("For divs, height is calculated at runtime"). "Other position attributes, such as `z-index`, are ignored." Coordinates are pixels.
- **Images / files / PDF** (onenote-images-files, ms.date 11/07/2024): `img` with public `src`, binary part `src="name:part"`; `img data-render-src="https://..."` renders a webpage snapshot; `data-render-src="name:part"` with HTML renders HTML as an image; with a PDF part "Renders each PDF page as a separate image on the OneNote page." Attachments: `<object data="name:part" data-attachment="file.ext" type="media/type" />`. Video via `iframe` from supported sites.
- **Size limits** (same page): "The Microsoft Graph REST API has a 4 MB request limit." "The maximum number of images per page is 150." Error codes page: multipart max 500 parts, 75 MB. Sections have a page-count limit (HTTP 507 "Exceeded the maximum number of pages allowed per section"; number not given).
- **Ink creation: REFUTED for current Graph (no documented way).** `InkML`, `includeInkML` and the word "ink" (outside "link") do not appear in any current Graph OneNote concept or API page (grep of the downloaded docs; GitHub code search of the docs repo for `inkml` and `includeinkML` returned 0 hits). The only primary source is a 2017 blog post, "OneNote Ink BETA Apis" (https://devblogs.microsoft.com/microsoft365dev/onenote-ink-beta-apis/), for the old `www.onenote.com/api/beta` endpoint: write ink by adding a multipart part with "Content-Type 'application/inkml+xml' and content name 'presentation-onenote-inkml'". Whether that legacy beta endpoint still works: **UNVERIFIED** (not documented in Graph; likely not usable).
- **Ink reading: UNVERIFIED / not documented.** Same 2017 beta post: "you can now also get ink content by adding ?includeInkML=true ... we will return a multipart response with both OneNote 'normal' content as HTML, and OneNote ink content as InkML." The current Graph page-get reference documents only `GET /me/onenote/pages/{id}/content[?includeIDs=true]`. Behavior of `includeInkML` on Graph today is undocumented.
- **Throttling** (includes/throttling-onenote.md, linked from throttling-limits): delegated, per app per user: "120 requests per 1 minute and 400 per 1 hour", "Five concurrent requests". App-only: 240/min, 800/h, 20 concurrent. "The resources listed earlier don't return a `Retry-After` header on `429 Too Many Requests` responses." 400 requests/hour is the binding limit: writing a notebook of a few hundred pages takes hours.
- **Deprecation status:** "The Microsoft Graph OneNote API will no longer support app-only authentication effective March 31, 2025." (https://learn.microsoft.com/en-us/graph/integrate-with-onenote, live page checked). API overview (ms.date 06/30/2025): "The Microsoft Graph OneNote API doesn't support app-only authentication." The per-method permission tables still list Application permissions (docs inconsistency). No deprecation notice for the delegated OneNote API was found.
- **Personal Microsoft accounts:** supported. Overview: "The location can be user notebooks on Microsoft 365 or consumer OneDrive"; create/update/get pages say "Applies to: Consumer notebooks on OneDrive | Enterprise notebooks on Microsoft 365". No personal-account-specific limits found; **UNVERIFIED** whether any exist beyond the generic ones. National clouds: "global-only".
- **Permissions:** create page: least privileged `Notes.Create` (personal and work), higher `Notes.ReadWrite`. Get page: `Notes.Read`. List notebooks: `Notes.Create` least, `Notes.Read`/`Notes.ReadWrite` higher. Delegated only in practice (see above).

---

## Claim 3: Graph for exporting (listing personal OneDrive notebooks)

**Verdict: CONFIRMED, with fidelity loss.**

- Listing works for consumer OneDrive: `GET /me/onenote/{notebooks | sections | sectionGroups | pages}` (onenote-api-overview: "To access personal notebooks on consumer OneDrive or OneDrive for Business, use one of the following URLs").
- Content is **HTML only**: "You can use the page's `content` endpoint to get the HTML content of a page" (page-get). Images and attachments come as resource URLs (`/onenote/resources/{id}/$value`, with `data-fullres-src`).
- **Positions are preserved for top-level elements only**: output HTML wraps content in absolute divs (`<div data-id="_default" style="position:absolute;left:48px;top:120px;width:624px">`), images and objects can carry position; nested positioning, z-order and div height are not represented. Ink is not in the documented output (see claim 2).
- Microsoft warns against this use: "If you're building a solution that supports one of the following scenarios, you will reach OneNote API limitations: Backup/restore OneNote sections, Backup/restore OneNote notebooks" and points to OneDrive file scanning instead (onenote-get-content, ms.date 06/30/2025). Error 10008: libraries with "more than 5000 OneNote items ... cannot be queried using the API."
- Combined with 400 requests/hour, a full-fidelity notebook export through Graph is slow and lossy; downloading the `.one` files (web export ZIP, or OneDrive file APIs) keeps more.

---

## Claim 4: "OneNote can import HTML reasonably well"

**Verdict: PARTLY.** Official evidence exists only for the Graph API: HTML is the page-creation format, but it is a restricted subset ("Microsoft Graph accepts a limited set of HTML that better fits how people use OneNote ... If a tag's not listed there, it'll probably be ignored"; CSS removed). Integrate-with-OneNote: "Microsoft Graph supports a set of standard HTML and CSS for OneNote page layout, so you can use tables, inline images, and basic formatting." No official documentation found for importing an HTML *file* into the desktop app or for paste fidelity; that part is **UNVERIFIED** (anecdotal only).

---

## Implications for the storage-format decision

- **There is no supported file import path in OneNote for the web any more** (deprecated June 2025). Any way back through files needs the **Windows desktop app**: open a `.one` section (or a notebook folder with `OneNote Table of Contents`), then Move/Copy into a cloud notebook or File > Save a Copy to OneDrive. Mac, web, mobile and the retired UWP app are out.
- So writing `.one` is the only route that could carry ink and exact layout back, but it depends on oxnote producing files the desktop app accepts. That is unproven and costly (revision store format). Treat it as optional, not as a reason to make `.one` the native storage format.
- **Graph is a realistic, documented fallback** for text, tables, images, attachments and top-level absolute positions, but it **drops ink** (no documented ink write) and is throttled to 400 requests/hour per user. Rendering ink to an image (or PDF via `data-render-src`) is the only documented way to carry handwriting, as a non-editable picture.
- Practical consequence: keep oxnote's own storage format independent of OneNote. Design the internal model so it can be serialized to Graph-subset HTML (div/img/object direct children of body, pixel left/top/width) for a best-effort export, and keep ink as vector data internally with a raster/SVG-to-image fallback for export.
- Open items to test on Windows: (1) does OneNote desktop open an oxnote-written `.one`; (2) does `includeInkML=true` still return InkML on Graph `pages/{id}/content`; (3) does a Graph-created page with absolute positioning round-trip acceptably.
