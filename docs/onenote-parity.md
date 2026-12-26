# OneNote import coverage

What survives the trip from a OneNote file into the oxnote model, as of 2026-12-26.
Rendering, editing and export have separate limits. To inspect one import, run
`oxnote info <path> --warnings`. Keep this table current when changing the importer.

- **Imported** means the model keeps the data described in the row. Some mappings are approximate.
- **Reported** means oxnote warns about a loss or fallback, or returns an error.
- **Missing** means there is no dedicated mapping or reliable diagnostic for this feature.

Test names refer to [import fixtures](../crates/oxnote-import-one/tests/fixtures.rs) unless marked
[backup](../crates/oxnote-import-one/tests/backup.rs), [probe](../crates/oxnote-cli/tests/probe_snapshots.rs)
or [unit](../crates/oxnote-import-one/src/). **None** means no direct assertion was found.
**Fetched** checks require [optional samples](../testdata/README.md#not-vendored) and can skip in CI.
The [harness](../tools/onenote-harness/README.md) tracks [known failures](../tools/onenote-harness/known-failures.json)
separately. In particular, its OfficeIMO cases fail before content conversion when an original author is absent.

## Files and notebook structure

| Feature | Status | What survives or goes wrong | Test |
|---|---|---|---|
| Desktop revision store | Imported | Individual sections, including embedded data | `embedded_file` |
| OneDrive FSSHTTPB | Imported | Section content and notebook table of contents | `rich_text_section`, `notebook_with_section_group` |
| Notebook order | Imported | Named sections follow the table of contents | `notebook_with_section_group` |
| Section groups | Imported | Nested entries from the table of contents or directory tree | Backup `backup_folder_groups_copies_and_picks_newest_by_content_not_filename` checks folders only |
| Notebook and section colours | Imported | Stored colours, zero alpha treated as opaque | None |
| Browser folder selection | Imported | Same notebook tree as the file system | `notebook_from_memory_matches_notebook_from_disk` |
| Stable identities | Imported | Section and page GUIDs seed IDs. Repeated section IDs get separate namespaces | `ids_are_deterministic`, [CLI](../crates/oxnote-cli/tests/store_cli.rs) `import_and_info_on_onenote_backup_folder` |
| Local backups | Imported | Dated copies grouped by folder and section. Content revision wins by default | Backup `backup_folder_groups_copies_and_picks_newest_by_content_not_filename` |
| Dated restore | Imported | Latest readable copy on or before the cutoff, with locale inference | Backup `backup_date_selects_exact_or_newest_on_or_before_date`, `backup_date_disambiguates_uk_and_us_short_dates` |
| Unreadable backup copy | Reported | Warn and fall back when a readable copy exists | Backup `corrupted_newest_backup_falls_back_to_readable_older_copy` |
| Unreadable sections | Reported | Loose folder scan skips bad files. If all fail, the error lists them | `dir_with_only_unreadable_sections_reports_their_errors` |
| Empty table of contents | Reported | If sibling files supply entries, warn and use them | None for the warning |
| Password protection | Missing | Generic parse errors do not identify protected sections. See [M13-4](superpowers/milestones/m13-import-coverage.md#m13-4-password-protected-sections-reported) | None |
| Notebook package (.onepkg) | Missing | Package extraction is disabled | None |
| Recycle bin | Missing | Directory scans exclude names beginning with `OneNote_` | Backup `backup_folder_groups_copies_and_picks_newest_by_content_not_filename` checks exclusion |
| Page version history | Missing | No history of earlier revisions in the imported page | None |

## Pages and outlines

| Feature | Status | What survives or goes wrong | Test |
|---|---|---|---|
| Page title | Imported | Trimmed title, empty when untitled | `rich_text_section`, `untitled_page_keeps_an_empty_title` |
| Page timestamps | Imported | Creation and modification at whole-second precision | `rich_text_section` |
| Page author | Imported | Page author string | None |
| Subpages | Imported | Page level relative to the lowest level in the section | None for nested levels |
| Page colour | Imported | Manual RGB or no fill for automatic | `backgrounds_match_oracle`, unit `automatic_page_colour_alone_is_no_background` |
| Rule lines and margin | Imported | Spacing, line colours and optional margin | `backgrounds_match_oracle` |
| Grids | Imported | Horizontal and vertical line sets | `backgrounds_match_oracle` |
| Invalid line definitions | Reported | Skip unsupported or incomplete sets | Unit `invalid_spacing_or_missing_colour_is_skipped_with_a_warning`, `unknown_kinds_and_a_horizontal_margin_are_skipped_with_a_warning` |
| Fixed paper size | Missing | Page stays unbounded | None. The A4 case in `backgrounds_match_oracle` checks the grid only |
| Outline placement | Imported | Horizontal and vertical offsets and optional maximum width in points | `rich_text_section` counts outlines only |
| Paragraph hierarchy | Imported | Child depth preserved, outline groups flattened | None for depth |
| Paragraph alignment | Imported | Centre and right preserved, other values become left | None |
| Rich text | Imported | Unicode text split at UTF-16 run boundaries | `rich_text_section`, probe `new_section_1` |
| Emphasis | Imported | Bold, italic, underline and strikeout | `rich_text_section` asserts bold and strikeout |
| Superscript and subscript | Imported | Per-run flags | `rich_text_section` |
| Font family, size and colour | Imported | Point size and manual RGB | None |
| Text highlight | Imported | Manual highlight colour | `rich_text_section` |
| Bullets | Imported | First marker, non-control marker text | `rich_text_section` checks kind |
| Numbered lists | Imported | Number placeholder identifies ordered items, restart value retained | `rich_text_section` checks kind |
| Checkboxes | Imported | Checked and unchecked states from tag definitions | `rich_text_section` |
| Other tags | Imported | Label when a definition exists. No custom icon or colour | None for custom tags |
| Text hyperlinks | Imported | Visible runs carry targets, hidden field codes removed | `rich_text_section` |
| Internal OneNote navigation | Missing | No conversion of OneNote targets to oxnote page IDs | None |
| Tables | Imported | Rows, cells and nested content | `rich_text_section` counts tables, probe `new_section_1` checks cell text |
| Table formatting | Imported | Column widths, border visibility and cell backgrounds | None |
| Inline equations | Reported | Plain text with a warning, no editable math structure | Probe `new_section_1`, `handwriting_recognition` |
| Unknown page or outline elements | Reported | Skip unknown element and warn with its location | None |

## Ink

| Feature | Status | What survives or goes wrong | Test |
|---|---|---|---|
| Pen strokes | Imported | Point paths relative to their ink block | `handwriting_is_spread_over_the_page` |
| Container offsets | Imported | Add the container origin to the stroke bounds | Unit `container_offsets_move_container_relative_strokes`, fetched `container_offsets_place_ink` |
| Colour and opacity | Imported | RGB and inverted transparency | `ink_colors` checks RGB ranges only |
| Pen width | Imported | Larger tip dimension, nominal width retained on resize | Fetched `scaled_ink_keeps_nominal_width` |
| Pressure | Imported | Normalised pressure drives the point width unless ignored | `handwriting_has_pressure`, unit `ignore_pressure_drops_the_pressure` |
| Fit to curve | Imported | Stroke flag retained | `fit_to_curve_imported` needs fetched data for the positive case |
| Highlighter | Imported | Rectangular tip heuristic, half opacity when otherwise opaque. [M13-2](superpowers/milestones/m13-import-coverage.md#m13-2-highlighter-recognised-like-onenote) tracks recognition | Fetched `highlighters_have_no_pressure` checks pressure only |
| Pencil and other pen types | Missing | No distinct tool beyond pen and highlighter | None |
| Tilt and sample timing | Missing | Neither is transferred | None |
| Raster operation and anti-alias flag | Missing | No per-stroke mapping | None |
| Ink groups | Imported | Child strokes flattened into the parent | None for nesting |
| Inline ink | Imported | Ink becomes an outline item, embedded ink follows its paragraph | None for ordering |
| Handwriting recognition | Missing | No recognised transcript attached to strokes | None. `handwriting_has_pressure` checks stroke data |
| Editable geometric shapes | Missing | No separate shape objects | None |

## Pictures, files and printouts

| Feature | Status | What survives or goes wrong | Test |
|---|---|---|---|
| Images | Imported | Inline and page images backed by assets | `rich_text_section` checks JPEG data |
| Image size and position | Imported | Layout box preferred over intrinsic size, page offsets applied | `image_sizes_match_onenote_oracle`, unit `display_size_fallbacks_and_invalid_values` |
| Background images | Imported | Background flag | None |
| Alt text and OCR | Imported | Alt text takes precedence over image text. No separate OCR index | None for precedence |
| Image links | Imported | Hyperlink URL | None |
| Web picture fallback | Imported | Prefer available fallback for EMF, WMF, TIFF or absent primary data | None |
| Missing image bytes | Reported | Warn on unavailable status or read error | None |
| Embedded web content | Reported | Warn and omit the iframe | None |
| Embedded attachments | Imported | Filename and bytes when available | `embedded_file` checks bytes |
| External attachments | Missing | No resolver for `*_onefiles/*.onebin`. The parser can reject the section | None |
| Unavailable attachment data | Reported | Keep filename and warn when the parser returns a file without bytes | None |
| Audio recordings | Missing | No playback timeline or note synchronisation. A generic attachment can retain bytes | None |
| Video recordings | Missing | No dedicated video object or playback | None |
| PDF printout | Imported | Match a page-level `.pdf` image to a same-page PDF attachment by name and retain preview and text | `printout_becomes_pdf_document`, unit `printout_names` |
| Multi-page PDF | Imported | Ordered source page references | Fetched `multi_page_printout` (large samples) |
| Printout size | Imported | PDF page size and displayed image box kept separately | `printout_pages_carry_the_pdf_page_size`, unit `printout_images_add_onenotes_border` |
| Unmatched PDF printout | Reported | Keep the page-level `.pdf` image and warn when no matching PDF is attached | None |
| Non-PDF printouts | Missing | No document reconstruction beyond images and files | None |
| Annotation anchors | Missing | Existing ink over a printout remains separate page content | None |

See [real-file observations](research/onenote-format.md#real-files-and-the-specification) for the limits of these rules.
