# M13 Import coverage

Status: open (after M9). Goal: everything a OneNote user has can be imported or is clearly reported.

Spec: none.
Plan: none.

### M13-1 OneNote feature parity table

Status: open.

Expected: `docs/onenote-parity.md`, one row per OneNote content and page feature (ink kinds, highlighter, page
backgrounds, tags, tables, equations, audio, attachments, printouts, links, protected sections, ...) with status
(imported / reported / missing) and the test that covers it. Used to pick M9 and M13 items. Real-file deviations from
the spec that we meet get one section in `docs/research/onenote-format.md`.

### M13-2 Highlighter recognised like OneNote

Status: open.

Problem: highlighter strokes are recognised by pen tip only. Expected: the rule OneNote uses (pen tip, raster
operation, transparency), confirmed with the oracle before it is adopted. Verify: a page with every OneNote highlighter
colour and width.

### M13-3 Import from OneNote's local backup folder

Status: open.

Problem: for notebooks that live only in the cloud, OneNote's local backup folder is often the only local copy; it
holds dated section copies without a `.onetoc2`, which the importer does not understand.

Expected: dated copies are grouped per section and the newest by content (latest revision, not the file name) is
taken, or the user picks a date; folders become section groups; the backup folder is only read. Verify: a synthetic
folder of renamed public samples.

### M13-4 Password-protected sections reported

Status: open.

Problem: a password-protected section is not recognised. Expected: it is reported by name in the CLI, desktop and web
and the rest of the notebook imports; no attempt to decrypt. Verify: a self-made protected sample (publishable).
