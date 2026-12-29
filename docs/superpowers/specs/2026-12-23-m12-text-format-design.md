# M12-7 Text format with its marks in the text

Item: [M12-7](../milestones/m12-sync-follow-ups.md). Builds on the [store](2026-12-04-m2-store-design.md) (merge rules
of text), [text-crdt](../../research/text-crdt.md) (why Yrs) and M19-8 in [M19](../milestones/m19-responsiveness.md)
(`TextWriter`, `Reading`, `Journal`). No new dependency. Folder format 4 (M12-9); the snapshot
format has moved on with other items (`SNAPSHOT_FORMAT` in `oxnote-store/src/store.rs`).

## Decision

The Yrs document of a text block becomes **one plain string**. A paragraph starts with a `START` token (`U+0003` + id),
independent field marks, and a `BODY` token (`U+0004`); styles are short marks between the characters; a `FENCE`
(`U+0005`) ends the paragraph; `OBJECT` (`U+0006`) is reserved for future inline objects. Yrs' own formatting and
embedded items are not used at all.

- A mark is ordinary text: who deletes a line deletes its marks. What stays is only Yrs' record that something was
  deleted there: 23 bytes in all for 3,000 lines at one place, 15 to 16 bytes per line at different ones (before 55 to
  86 bytes per line in both cases).
- `START` and `BODY` are created and deleted together, while individual field marks between them remain independent so
  concurrent edits to different fields merge. No paragraph gets a random id on reading.
- A character that stays is never deleted and written again to change its style, so two devices that restyle or rewrite
  the same word no longer double it.

## Problem on `main`

A paragraph ends with `\n`, whose Yrs mark `p` holds id and fields; a run's style is the mark `s` on its characters.

- Yrs keeps the marks of removed text. 3,000 lines put in and deleted again add 80 to 200 KB to a small box, and each
  update from another device then goes through those marks.
- Concurrent edits can leave a `\n` without `p`: default fields, and a random id at each read.
- A restyle deletes the characters and inserts them again with the new `s`. Two devices that do this to the same word at
  the same time leave it there twice.

## Formats compared

All were built on Yrs 0.28.2 and run through the same tests against a copy of `main`'s code.

| | Format | Result |
|---|---|---|
| A1 | paragraph end as an embedded item with the fields, `s` only on runs that are not plain | small, but errors as on `main` (restyling still rewrites text), and the result depended on the order in 69 of 1,500 merges |
| A2 | paragraph start as an embedded item, one Yrs mark per style | no doubled text; marks of deleted styled lines still stay (44 KB after 3,000 bold lines), fields can still be lost, the base of the prose box takes 13 ms instead of 0.9 |
| B | Yrs array of paragraphs, each with its own text | a split or join moves text between texts, and what the other device typed there is lost: 466 characters in 1,500 merges; most memory (6.0 MB for 2,000 paragraphs, `main` 5.6); 10 bytes stay per removed line, also at one place |
| D | this format, always written in one canonical form | works; more wrong styles, as marks another device relies on get removed |
| **E** | **this format, marks that are still right stay** | **chosen** |

Two devices, 1,500 random merges, two edits each within two characters of one place (typing, deleting, bold, italic,
split, new line, deleting a paragraph, level, distinct multi-tag sets; corrected `killed` oracle and
resurrected-paragraph check):

| | `main` | A1 | A2 | B | D | **E (revised)** |
|---|---|---|---|---|---|---|
| Characters lost | 0 | 0 | 0 | 466 | 0 | **0** |
| Characters doubled | 332 | 332 | 0 | 279 | 0 | **0** |
| Merges with a paragraph error (no id, twice, gone, or wrong fields) | 286 | 302 | 92 | 40 | 0 | **0** |
| Merges with a wrong style | 168 | 120 | 194 | 91 | 225 | **206** |
| Wrong-style characters (total) | 343 | 261 | 526 | 164 | 542 | **458** |
| of these, typed into concurrently deleted text | 127 | 12 | 110 | 3 | 204 | **207** |
| Merges with a wrong style not beside a deletion or restyle | 97 | 111 | 72 | 85 | 69 | **42** |
| Merges with a character in another paragraph | 262 | 268 | 285 | 0 | 275 | **279** |
| Merges whose result depends on the order of the updates | 0 | 69 | 0 | 0 | 0 | **0** |
| Merges with any error | 29.8 % | 29.1 % | 18.5 % | 24.3 % | 15.0 % | **13.7 %** |
| Bytes in the log per merge | 439 | 301 | 123 | 248 | 98 | **96** |

"Wrong style" is counted strictly: a new character should have the style it was typed with. Format E has more
wrong-style merges (206 / 458 chars) than `main` (168 / 343 chars) as a direct, intentional trade-off against tombstone
growth: `main` leaves Yrs formatting marks on deleted tombstones forever, so typing into concurrently deleted bold text
still inherits bold (127 chars in deleted text on `main` vs 207 on E), while unexplained style errors drop by more than
half (97 -> 42 merges).

Additional 1,500-merge suites with the same corrected oracle (`main` -> revised E):

- **With `list`, `alignment` and distinct multi-tag sets:** doubled 244 -> 0, paragraph errors 342 -> 1 (one device
  changed a field and changed it back while the other edited it), wrong style 134 -> 177 (unexplained 81 -> 36), any
  error 31.6 % -> 11.9 %.
- **Plus undo (20 % second step reverts to base):** doubled 276 -> 2, paragraph errors 363 -> 13 (undoing a field edit
  back to base conflicts with the other device's edit), wrong style 117 -> 141 (unexplained 79 -> 50), any error
  31.7 % -> 9.9 %.
- **Plus paragraph moves and undo:** doubled 389 -> 69, paragraph errors 314 -> 51 (moves are delete + insert), wrong
  style 104 -> 125 (unexplained 77 -> 61), any error 28.1 % -> 11.5 %.
- **After six earlier rounds of merges (`CHAIN=6`):** doubled 303 -> **0**, paragraph errors 430 -> 11 (startless
  paragraphs created in earlier rounds shifting under later deletes), wrong style 160 -> 205 (unexplained 114 -> 51),
  any error 38.0 % -> 14.3 %, lost 0, order 0.

Ways that were dropped:

- Leaving marks where they are when their text goes: that is the growth.
- Removing old marks "once every device has seen them": a device that never comes back blocks it for good.
- Styles as id ranges beside the text (as Peritext does): Yrs does not give out ids per position.
- Fields in a Yrs map beside the text: a paragraph and its fields can then be there without each other again.
- The sketch from M19-8 (embedded item with a buffer): Yrs writes embedded items as JSON in v1 updates, where a buffer
  does not come back as one.

## Encoding

```
text      = paragraph*
paragraph = U+0003 id mark* U+0004 (mark | object | character)* U+0005
id        = 22 characters, base64url of the 128 bits of the NodeId (first digit in 'A'..='D')
mark      = U+0001 name ":" json U+0002      the property has this value from here on
          | U+0001 name U+0002               it is back to its default from here on
object    = U+0006 name ":" json U+0002      reserved for future inline objects (equations, embeds)
```

- `id` is 22 base64url characters (`A-Z a-z 0-9 - _`). The first digit carries only the top 2 bits (`0..=3`,
  `'A'..='D'`) and the remaining 21 carry 6 bits each (`2 + 21 * 6 = 128`). Decoding rejects any length != 22 or first
  digit `> 3`, so valid 22-byte encodings are strictly bijective with `NodeId`.
- Marks before `U+0004` are fields: `level`, `list`, `alignment`, `tags`. Marks after it are styles: `bold`, `italic`,
  `underline`, `strikethrough`, `superscript`, `subscript`, `font`, `size`, `color`, `highlight`, `link`. One mark holds
  one property, always written in this order, and only where it is not the default. So bold on one device and italic on
  the other are two marks that do not touch.
- A style ends at the end of its paragraph at the latest. The writer closes it there, and the reader resets styles at
  every `START` and `FENCE`.
- The fence `U+0005` closes a paragraph for both reader and writer. It keeps text typed at the end of a paragraph apart
  from a paragraph inserted after it, and keeps text typed into a concurrently deleted paragraph on its own line rather
  than gluing it onto its neighbour.
- `U+0006` (`OBJECT`) is reserved for future inline objects. The format writes none, skips them on read, and preserves
  them on edits elsewhere in the paragraph.
- The six control characters `U+0001..=U+0006` in user text become a space. JSON escapes them in values. `\n` is an
  ordinary character: an imported soft line break survives an edit, which turns it into a space on `main`.

`aB` with a bold `B`, level 1: `<3>AAAA...<4>a<1>bold:true<2>B<1>bold<2><5>`, with the level as `<1>level:1<2>` before
`<4>`. A plain paragraph costs 25 bytes beside its text.

**Base.** The first `text_update` of a block builds the document from its content, with client id 1.
The text has a random id (`TextId`, see "Which text an update is for"). Repeated paragraph ids are made different with
the `shown_ids` rule below when the block is written (`with_unique_ids`, M12-8), so its ids stay the same with the first
update, which undo relies on. A log can still hold repeated ones from before; the base gets them made different by the
same rule, so every device builds the same one. Paragraphs are inserted from last to first at index 0, one insertion each, so each stays an item of its own and later edits do not
search one huge string. No map is iterated and no mark is formatted, so `the_base_is_the_same_every_time` holds by
construction.

## Reading

The text alone says what a document shows; the only other input is `tail`, an id made from block and text id
(`NodeId::derived`). So the live state, the reopened one and that of another device are the same at any time.
`text/marked.rs` has one tokenizer (`Tokens`) for reader and writer:

1. A `START` counts only with its 22 digits behind it, a `MARK` or `OBJECT` only up to its `END` with no other control
   character between. Anything else is a stray character of one byte that shows nothing.
2. A paragraph begins at each `START`, and where text or an object comes behind a `FENCE` or at the very beginning. The
   latter has no start of its own: another device typed into a paragraph that was deleted here. Its id is `tail`, and
   what marks are between the fence and its text are its own. Marks with no text behind them show nothing and count to
   the paragraph before.
3. Fields count until the text or `BODY` begins, styles anywhere in a paragraph, also ahead of `BODY` or of a field.
4. A mark without a value sets the default. One with an unknown name or a value that does not parse is skipped, and what
   held before it still holds.
5. Two paragraphs can have the same id (both devices bring one back, or both type into deleted ones). All but the first
   are shown with a hash of the id and of how often it was there before, counting on while another paragraph has that
   one, also further down (`shown_ids`). These ids are only shown, never written when something else is edited.
6. An embedded item, which only another program can have put there, is no text and shows nothing. Yrs counts it in its
   places, so such a document is always read as a whole.

`TextDoc::pieces` keeps where the paragraphs are: length, id, whether there is a start, whether a fence is the last
byte. After a single update from the logs only those paragraphs are read again that it changed, together with their
neighbours up to the next place where a paragraph begins whatever is before it (`is_boundary`); ids that change with
them are updated in the others.

## Writing

`marked::change` turns whole paragraphs into the new ones and gives the edits for it, in time linear in both texts:

- **Which paragraphs belong together.** By shown id, the longest run in the same order (`changed_ranges`). Each one that
  changed is compared with itself and those that came or went right behind it. "All bold" in 2,000 paragraphs is 2,000
  small comparisons.
- **The start of a paragraph stays or goes as a whole.** For a paragraph that stays, nothing of `START` and id is
  written, only the fields that changed. A new one gets its own start, fields and `BODY`, also where its text is that
  of the old one and stays. A paragraph that is moved or brought back is a new one with the id that it was shown with.
- **A paragraph without a start is edited in place.** It only gets a start when it is emptied, as it would be gone
  otherwise. If the paragraph before it goes, a fence has to stay between them.
- **Text.** What stays is found by `text/diff.rs` (M12-3), whatever its style: what both begin and end with, and of the
  rest the stretches that are in both. [How](#what-stays-between-changes). A cut never separates what people see as one
  character: combining marks, joiners, variation selectors, skin tones, tags, Hangul vowels and pairs of regional
  indicators (`is_cut`). This is a short list, not all of UAX #29, which would need a new dependency.
- **Marks.** Where nothing changes beside them and the wanted style holds, they are not touched. Elsewhere one mark per
  style stays if it says what is wanted, also if it is not needed, as another device may be changing what makes it so;
  the others go. That includes marks in deleted text: one that opens the style of the text behind it stays.
- **What this version does not know.** Marks with an unknown name stay (the last one per name), also when the text
  around them goes, but not when their paragraph goes. Objects stay unless the text on both sides is deleted.
- **One pass.** All edits of a commit go to Yrs as one `apply_delta`: a single `insert` looks for its place from the
  start of the document, which made "all bold" quadratic.

`TextWriter` keeps the pieces and, for paragraphs that are not as `encode` would write them, their raw text, so that it
does not have to read the document again. If a text cannot be turned into the new one this way (only seen with broken
tokens from the fuzzer), the paragraphs are written anew.

### What stays between changes

(M12-3) A commit writes several ranges, and text between them is neither deleted nor written again. The store compares
the texts; the editor does not say which ranges it edited. Undo, a rebase, a paste and a restyle all hand over whole
contents, so ranges would have to go through all of them, and typing in one place needs no comparison: what is left
between the common start and end is empty in one of the texts.

1. **Few changes** are found exactly (`few_changes`, Myers), on characters. It gives up after 48 to 96 changes, after
   16 if it has got nowhere by then, or when it has looked at 8 times the text.
2. **Otherwise landmarks** say what belongs together: each word of a short text, about 64 places of a long one, chosen
   by what is written there, so they are the same in both. Only those that are rare in both count, unless there are no
   others. The longest run in the same order stays, grown as far as the texts are alike, and what is between two of them
   is compared again, up to 5 times.
3. **Few and long ranges rather than many tiny ones** (`thin`): a stretch goes that is no longer than what is taken out
   and what is put in beside it, unless it holds a whole word. Two texts that have less than an eighth in common, and
   more than a few changes, are different ones. So "house" to "boat" is one replacement.
4. **An insertion begins where a word does** (`slide`) if it can be said to begin in several places: in `ab |ac |ad`,
   not in `ab a|c a|d`. What another device puts in there does not come into a word then.

5. **A budget for each commit** (`Budget`). Yrs takes a piece of text apart at both ends of each stretch that stays,
   here and on every device that reads it, and copies what is behind that place in the piece each time: 5,600 ranges in
   200 KB took 150 ms. So all is counted in bytes that could be written in the same time (about 2.5 ns each):
   - Taking a paragraph apart at one place takes as long as 400 bytes and a hundredth of what is behind it there.
     Comparing takes half of the shorter text and 3 for each step of `few_changes`.
   - What stays need not be written, which pays for that. A stretch that pays for itself always stays. The others stay,
     the longest first, while the commit has some of its 24,000 bytes left (0.06 ms).
   - Once they are used up, further paragraphs are not compared. Only what is around their middle is looked at, and
     stays if it pays for itself, so that text put in at both ends still leaves a long middle alone.

   Measured on a text that was not edited before, in which each paragraph is one piece. In smaller pieces it takes less.

The comparison takes time linear in both texts. Beside it, the budget bounds what a commit takes longer than one
replacement per paragraph, however many places change; stretches that pay for themselves are not counted, but each of
them saves at least what it takes. The operation has the text that changed and some 10 bytes for each range. Many small
changes close to each other can make it a little larger than one replacement: every third word of 300 bytes 534 -> 631
bytes.

**When a block does not show its document.** It shows its imported text until the first update that applies. The document
has other ids where a log from before M12-8 repeats one, so an edit is compared with the document and not with the block.

**An update applies once all is there that it builds on** (M12-8, `text/waiting.rs`). `Incoming::read` finds the
characters that an update stands next to, with Yrs' own decoder. If one is not there, the update waits outside of Yrs,
under that character; when it comes, the update is looked at again. So each update is tried about once for each
character it lacks, and neither a key nor another update goes through what waits. Yrs could hold them itself, but of a
chain of blocks that wait it only keeps what the last one waits for and can leave them out for good, it goes through all
of them for each update, and where one of them fails nothing says which.

- An update shows whole or not at all, but what it deletes and is not there yet does not hold it up: that is deleted
  when it comes (`Waiting::deletes`).
- What a text shows depends on the set of its updates, not on their order or on how they were split into runs. That
  holds for updates that Yrs can have written. A damaged one can decode and apply all the same, with a left neighbour
  that stands behind the right one or with numbers of characters that others have: then the text can be another one
  after a snapshot (about 6 of 1,000 random damaged histories, 4 before) or, in 4 of 60,000, with other runs.
- An update must hold all it needs that may be missing elsewhere, or two can wait for each other for good. One edit
  does. What an open box brings along (`TextDocs::update_from`) is put together from many: if it has characters that
  were not typed in that box, all of the text goes along, which builds on nothing else. That happens once after files of
  a log went away under an open box with unwritten text, and in the write after a failed one.
- A document has no gap as far as Yrs knows, so it can be encoded, and a `TextWriter` stays while something is missing.
  Snapshots keep what waits beside the state.
- Most logs miss nothing: there the updates of a run go into one Yrs transaction, which takes less time than one each.

**A damaged update goes, and nothing else** (M12-8). Since M20-9 one that cannot be read takes its
line of the log with it, and that is told. One that does not decode, that has something with one
character on both sides, or that puts something inside of a character, which Yrs refuses only once that character is
there, is left out before any of it is applied, so also before it waits. No update of this app has any of these. Yrs has
no way back from one that fails for another reason after a part of it is in: the document is then loaded again from its
`Journal`, without that update.

`text_update` gives `None`, and the editor replaces the block as a whole, which loses what another device types at the
same time, only if

- the content has something other than paragraphs, or
- the document does not load, or has an embedded item in it, behind which the places would be wrong.

An edit that changes the words in which the text is described but not what it says (two runs of one style become one)
gives an update that changes nothing. It does not replace the block.

## Merge rules

`|` separates paragraphs, `*x*` is bold. Each row is verified with the updates in both orders.

| Device 1 | Device 2 | Result |
|---|---|---|
| types in a paragraph | types at the same place | both, one after the other, same order everywhere |
| splits `ab` into `a` and `b` | types `x` after `b` | `a` and `bx`; the first half keeps the id |
| joins `a` and `b` | types `x` in `b` | `abx`, id and fields of `a` |
| deletes paragraph `b` | types `x` in `b` | `a` untouched, `x` on its own line (derived `tail` id); nothing typed is lost |
| deletes the first paragraph | types `x` in it | `x` on its own line before the next paragraph (derived `tail` id); nothing lost |
| makes `ab` bold | types `x` between | `*axb*` |
| makes `ab` bold | makes `ab` italic | both |
| sets level 1 | sets a tag | both |
| sets level 1 | sets level 2 | one of the two, the same everywhere |
| puts a line in after `a` | types `x` at the end of `a` | `ax`, then the line |
| replaces paragraph 2 with id 3 (`level: 1`) | joins 1 and 2 and makes `hi` bold | paragraph 3 keeps `BODY` and `*hi*` |
| makes three paragraphs bold | splits the second | all bold but the new half (below) |
| moves a paragraph | types `x` in it | the paragraph at its new place, `x` where it was |
| moves a paragraph | moves the same one | it can be there twice, the second with a derived id; later edits elsewhere leave twins alone |

A move is a deletion and an insertion, as on `main`; the editor has no command for it, only cut and paste. For undo:
concurrent offline edits of surviving text merge cleanly; offline undo of a deletion re-inserts the deleted text as new
Yrs items (so concurrent typing inside a deleted word or paragraph lands beside the restored text or in a startless
paragraph); local undo after a remote refresh uses the editor's rebase so remote edits in other paragraphs stay. The
importer is not touched, since imported content enters a document only through the base.

## What stays imperfect

The first three points are about styles only, the others are rare.

- **Typed into text that the other device deletes at the same time** (207 of the wrong characters in 1,500 merges). The
  deleted marks were its style; it takes that of the text before it. Keeping the marks would be the growth again.
- **Typed at the edge of a restyle.** The character can get the new style or not; either reading is defensible.
- **A split while the other device restyles across the split.** The new half starts without styles, so it misses a
  style that was opened before it. In return no wrong style can run on into the paragraphs after it.
- **Text typed into a deleted paragraph** stays as a paragraph without a start. It has the fields and styles that the
  typing device gave it at that time, not those of the deleted paragraph. If another such paragraph comes before it, it
  is shown with another id from then on. A field or style that one device sets at its very beginning is lost if the
  other one puts a paragraph in right before it at the same time.
- **Between two changes that are close** (M12-3), letters inside a replaced word, or only spaces, are written again if
  they are no longer than the changes on both sides, and so can be very short text beside a replacement of more than a
  kilobyte. So is what the budget does not pay for: a word replaced all over a long text, or several places in many
  paragraphs of one commit. In paragraphs of 200 to 2,000 bytes it is enough for two places in each of 11 to 13 of them
  (in all if about 900 bytes are between), for five in 3 and ten in 2; in paragraphs of 10 KB for three places in all,
  five in 7 and ten in 3; in paragraphs of 100 KB for ten in all. Text that is written again is doubled if the other
  device does the same there at the same time. A paragraph that is moved is deleted and written again.
- **Styles where both devices edit within the same few words** (M12-3) are wrong slightly more often than with one
  replacement per commit, as the text between now stays and takes the marks of both (1,807 against 1,313 of 184,116
  words).
- **Two devices that both paste the same text or both undo the same deletion** have it twice, as on `main`. So has a
  paragraph that both move.
- **Characters outside the list above** that people see as one (Indic conjuncts, a row of flags) can still be cut.

## Future extensions (reserved, not built in M12-7)

- **Inline objects and equations:** reserved token `U+0006 name:json U+0002` (`OBJECT`) inside paragraph bodies. Today's
  readers skip it without displaying control characters or JSON, and writers keep it intact across edits elsewhere in
  the paragraph.
- **Overlapping ranges (comments):** stored out-of-band using Yrs `StickyIndex` anchors on `"t"`. Because this format
  never deletes and re-inserts restyled characters, anchors survive restyling (unlike `main`). Mapping a raw byte offset to
  `(paragraph, char)` scans only the owning paragraph past marks.
- **Remote cursors:** also via Yrs `StickyIndex` on `"t"`, anchored to visible characters, `BODY`, or `FENCE` (never to
  marks, which `settle` may replace). They survive commits that change several places (M12-3).
- **Tables:** sibling root types in the same Yrs `Doc` (since `"t"` is just one root key).

## Time and size

`text_bench` against `ecffb82`, medians of 5 to 7 runs in turns, in ms (2026-12-23):

| | small | 2,000 formatted paragraphs | 500 x 1 KB prose |
|---|---|---|---|
| Store: first commit | 0.36 -> 0.18 | 23.2 -> 4.5 | 8.8 -> 1.7 |
| Store: later commits | 0.008 -> 0.008 | 0.26 -> 0.07 | 0.052 -> 0.029 |
| Editor: first commit | 0.38 -> 0.21 | 3.3 -> 2.2 | 1.02 -> 0.79 |
| Editor: later commits | 0.017 -> 0.017 | 1.38 -> 1.23 | 0.33 -> 0.30 |
| Commit after switching to another box | 0.12 -> 0.05 | 2.0 -> 1.5 | 0.53 -> 0.50 |
| Commit after an update from another device | 0.12 -> 0.05 | 3.1 -> 2.3 | 0.87 -> 0.72 |
| Update from another device, first after a snapshot | 0.022 -> 0.017 | 0.89 -> 0.52 | 0.187 -> 0.184 |
| Update from another device | 0.019 -> 0.011 | 0.76 -> 0.13 | 0.16 -> 0.10 |
| 100 updates at once | 0.24 -> 0.22 | 3.8 -> 1.0 | 0.71 -> 0.40 |
| Open without a snapshot | 0.31 -> 0.22 | 13.0 -> 5.0 | 2.3 -> 1.5 |
| Undo of 1, of 10 steps | 0.020 -> 0.019, 0.17 -> 0.06 | 1.7 -> 1.1, 6.2 -> 4.8 (on disk) | 0.33 -> 0.29, 1.6 -> 1.4 |
| Everything bold, the first time | | 1,025 -> 87 | 27 -> 3.6 |
| Everything bold or plain again, later | | 1,059 -> 9.1 | 21 -> 1.4 |

| Other | |
|---|---|
| One paragraph of 200 KB: a character, a word bold, everything bold | 0.94 -> 0.07, 0.95 -> 0.06, 0.37 -> 0.06 |
| First key after opening many boxes | 0.017 -> 0.017 |
| After 3,000 removed lines: commit, update from another device, open | 0.19 -> 0.01, 0.50 -> 0.09, 18.3 -> 10.1 |
| Memory while editing 2,000 formatted paragraphs | 14.1 -> 3.3 MB |

In a box of 20 paragraphs the first commits after opening take 3 to 6 us longer (2nd: 41 -> 47 us, 10th: 28 -> 32 us), later
ones less (100th: 38 -> 33 us), as the old format got slower with each edit; everything else is faster or the same.

**The first restyle of a whole text is not linear.** It cuts every paragraph into runs, and Yrs keeps the pieces of one
client in one list, into which each cut inserts. Later ones find the cuts there and are linear. Bold on or off in all
formatted paragraphs:

| Paragraphs | First | Later |
|---|---|---|
| 500 | 75 -> 9.0 | 60 -> 2.8 |
| 1,000 | 263 -> 26 | 245 -> 5.5 |
| 2,000 | 1,025 -> 87 | 1,059 -> 9.1 |
| 4,000 | 4,043 -> 233 | 5,244 -> 18.4 |

**Undo of ten steps in 2,000 paragraphs held in memory** looks slower in the full run of `text_bench`, 6.3 -> 6.6, but
only because of the order of the cases: it touches 6 MB for the first time there (1,660 page faults), while the format
before has that much left over from the cases ahead of it (none). With the same number of page faults it is faster
(medians of 11 runs in turns):

| Undo of ten steps | Before | Now | Page faults |
|---|---|---|---|
| Alone in a process, first box | 7.9 | 6.5 | 1,566, 1,606 |
| Alone, third box | 6.2 | 5.1 | 1, 0 |
| Full order of `text_bench` | 6.3 | 6.6 | 0, 1,660 |
| Full order, memory touched before | 6.4 | 5.0 | 0, 0 |

Size of the encoded document, against `ecffb82`:

| | Before | Now |
|---|---|---|
| 2,000 formatted paragraphs | 900 KB | 260 KB |
| 500 x 1 KB prose | 622 KB | 528 KB |
| 3,000 lines put in and removed at one place, plain and bold | 250, 164 KB | 23 bytes |
| 3,000 lines at 40 places, plain and bold | 259, 179 KB | 47 KB, 16 bytes per line |
| 1,000 lines at 100 places, plain and bold | 82, 64 KB | 15 KB, 15 bytes per line |

What stays is Yrs' own record of what was deleted. In memory (prototype against `16faaaf`): 5.6 -> 0.7 MB for the
formatted paragraphs, 1.24 -> 0.65 MB for the prose.

## Format numbers

- `FOLDER_FORMAT` 2 -> 3 with this format, 3 -> 4 with the ids of texts (M12-9), both in
  `crates/oxnote-store/src/store.rs`. Folders of format 1 to 3 are refused with the existing
  `UnsupportedFormat` message ("open it with a matching version or import it again"). No reader for the old format, no
  conversion: there are no real notebooks yet.
- `SNAPSHOT_FORMAT` 8 -> 9 with this format, 9 -> 10 with M12-8 and M12-9, 10 -> 11 with M12-2; later ones
  do not concern text. Older caches rebuild from logs.
- A later style or field only needs a new name. An older reader skips it and keeps it across edits elsewhere in the
  paragraph; adding one still bumps `SNAPSHOT_FORMAT` by the existing rule.

## What carries over from M19-8

- `Journal`, `take_all`, runs of updates, `apply_own`, `prepare` and freeing on another
  thread are as they were.
- `cleanup_formatting: false` stays, so that an update with formatting from a broken writer cannot make the text depend
  on the order of the updates.
- After a single update only the paragraphs it changed are read (`text/reading.rs`), wherever the text before and behind
  them says by itself that a paragraph begins there (`is_boundary`). Where the paragraphs were is not known yet, after
  opening, everything from the first change to the last one is read.
- Client ids: the base has 1, one byte in each reference to it; writers have a random one with bit 52 set, so the two
  never meet.
- Gone: the attributes `s` and `p`, their cache, `flatten` and random ids on reading.

## Which text an update is for

(M12-9) Yrs names a character by client id and number. Two characters of one block must never have the same name: an
update that builds on one of them would find its place at the other, on some devices or on all. Two rules rule it out:

- **A text has an id.** An operation that writes a text as a whole (`create_block`, `update_block` with content) carries
  a random `text` (`TextId`) in its envelope, and each `text_update` names the one it was made for
  (`TextRef`: block and text in one string of 32 characters, which keeps the line shorter than it was before; a refresh
  reads all of a segment, so 24 bytes more per key made it up to 19 % slower). An update applies to
  the text it names and to no other, whatever order the segments come in. Before, a generation number counted the
  replacements on each device; the base of a text that nobody had typed in and that of its replacement had the same
  names, so typing into "hello world" went into "quite another text" that replaced it.
- **A writer has a client id of its own for each text**, and a new one when the text does not have exactly what it wrote
  last (`State::client`): an edit that was given up, that failed to be written, or that was made from an older base.

What was typed into a text that another device replaced at the same time is not shown, on any device, as before. It
stays in the log. The conflict report says so as before: an `overwritten` entry if an earlier whole replacement was not
known to the later one, and a `text_replaced` entry for typing that a replacement did not know of (M12-2).

## Tests

- `text/marked/tests.rs`: `change` on random texts, what it keeps, linear time (also with many repeated ids). Fuzz
  target `marked_text`: any text is read the same as a whole and in two parts, and can be turned into any other. Its
  seeds and the inputs that once failed are in `fuzz/regressions/marked_text`.
- `a_commit_writes_a_limited_number_of_ranges` in `text/writer/tests.rs` (M12-3) counts them for changes that are close
  to each other or some hundred bytes apart, in one paragraph and in up to 500, up to 1 MB: at most 50 more than
  paragraphs. `text_bench grid` looks for the slowest commits: one change each 10 to 5,000 bytes, in texts of 4 KB to
  1 MB of paragraphs of 100 bytes to 1 MB.
- `text/diff/tests.rs` (M12-3): what stays between changes and beside large pastes, words that are not torn apart, any
  two texts, linear time also for texts that repeat themselves.
- `tests/text_ranges.rs` (M12-3): two devices that change both ends at the same time, the size of an operation, texts
  with drawings between their paragraphs, and random histories of two and three devices with several edits per commit:
  what nobody deleted is there once, in any order of the files. `OXNOTE_RANGE_ROUNDS` for more. All of it fails on one
  replacement per commit.
- `text/cases.rs`: whole documents with a given raw text. One test per finding of the design review (repeated ids,
  replaced and joined paragraphs, imported ids and control characters, no start, unknown and broken marks, characters of
  several code points, linear restyling), and random edits of three devices on random raw texts: live, reopened and
  merged are equal after every step, and no shown id is written. Typing while the block shows something else than its
  document, fields that were set twice, embedded items.
- `text/writer/tests.rs`, `text/reading/tests.rs` (M19-8): stores with failing folders, garbage and missing updates;
  `OXNOTE_TEXT_ROUNDS` for more histories.
- `what_waits_is_tried_once` counts what Yrs is given while updates wait, so that the cost cannot grow with the square
  unnoticed.
- The same two files (M12-8): updates in any order, also with damaged ones that would wait, with an open text box,
  against a document that gets them in order;
  segments of three devices in any order, in part, gone for a while, with restarts, against a store that is opened then.
- `what_a_box_brings_along_waits_only_for_what_is_missing`: boxes of four devices write while files are missing;
  wherever others are missing, no updates wait only for each other. Two fixed cases in `tests/text_merge.rs`.
- `tests/text_rounds.rs`: random edits on two devices, three merges in a row, and on three stores whose files arrive one
  by one and late. Nothing typed is lost, nothing is doubled without moves, paragraphs are there once with the right
  fields, and at most 10 % of the histories have a wrong style that no deletion or restyle beside it explains.
  `OXNOTE_MERGE_ROUNDS` for more. All three tests fail on the format before.
- `tests/text_merge.rs`: growth after removed lines, paragraphs that both devices bring back, undo beside typing, typing
  on two devices with every combination of repeated imported ids and an update that does not decode.
- `oxnote-editor/tests/editor.rs`: a key that is taken back does not replace an imported text, undo in one
  that repeats an id.
