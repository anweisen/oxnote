# M20 UI redesign

## Direction

Use Outline on desktop and web. Keep controls quiet and compact so the page gets the available space. Use the
bundled Noto Sans for app controls, with platform fallback for missing glyphs. Leave system menus, window buttons
and document typography native to their existing renderers. No changes to paper, PDFs, ink or note content.

Use reusable GPUI controls on the existing pin. The GPUI Kit trial bound Tab before the editing guard and
introduced dependencies outside the current license policy. Changing GPUI versions is separate work in M11-7.

## Layout

- One desktop title row integrates app commands and document identity with native window affordances. Aim for
  36 logical pixels, expanding for platform requirements or text scaling. Reserve caption controls and a drag
  region before truncating titles. Do not duplicate desktop window controls in the browser.
- A collapsible navigation pane shows notebook groups, sections, pages and nested subpages in source order.
  Disclosure is independent of page activation. Keep selection stable while browsing, retain the current page
  on refresh and preserve virtualization. Make depth, selection and focus distinct. Handle untitled pages.
- Start the pen dock at the top. Offer top, left and right in Settings. Rotate its layout for a side position,
  retaining tool order and access to presets. Keep targets stable across tool and color changes. Show a stroke
  sample and selected width. Maintain a distinct temporary eraser indication. Do not move the page when changing
  tools. Keep overflow reachable on small screens. Floating placement remains an open idea.
- Support light and dark chrome, with Auto as the default following the system setting live (also across browser tabs),
  while keeping explicit dark or light choices. Persist theme and dock location per device, independently of notebook
  storage and sync. Invalid settings fall back safely. A preference change must preserve the open page, tool, selection
  and unsaved content.
- Retain file, insertion, PDF, undo, save, settings, sync, warning, loading, read-only and recovery actions.
  Distinguish temporary browser edits from writable folders. Never dismiss a failure merely because refresh ran.

## Interaction

Use semantic colors for surfaces, dividers, text, focus, selection and warnings. Group commands by task and use
visible focus, concise labels and recognizable icons. Show selection through more than hue. Keep targets usable
with a pen. Reserve hover for feedback. Support keyboard use, Escape and focus return without intercepting text
input, IME or pointer capture. Controls above the Windows canvas need measured cutouts and input isolation.

## Acceptance

Compare usable page bounds against the old shell at equal window dimensions with navigation open and closed.
Check both themes, all three dock positions, narrow and wide layouts, text scaling, long labels and deep trees.
Verify window dragging, double-click settings, resize, system menu, Windows Snap Layouts, macOS traffic lights,
full screen and close veto on the actual platforms. Keep M19 latency and frame budgets on small and large pages.

## Second round (user feedback on the web preview, 2026-12-28)

Web first, then the desktop once the look is approved. Where this section differs from the ones above, it wins.

### Page tree

A single tree stays: sections remain visible beside their pages, which is why Outline was chosen. Considered and
rejected: a separate section list beside the page list (OneNote), which costs a second column, and drilling into one
section at a time, which hides where a page sits. The tree gets shorter instead:

- Rows are 26 px with a mouse and 34 px with touch, 12 px indent per level, faint guide lines, one line per row.
- A notebook opens with only the branch of the open page expanded. Collapsed sections show their page count. Expanded
  state is remembered per notebook and device.
- The levels are notebook, section groups, sections, pages, subpages, and each row shows which it is. The notebook is a
  header line with a book above the filter, not a level: named like its folder without `.oxnote`, or like the OneNote
  folder or file. It takes no selection, and a right click offers what the empty space of the list does. It has a line
  of its own because at 200 to 320 px a name, the filter and "+ Page" in one line leave none of them enough room; it
  costs one row of height.
- Groups have a folder in the dim text colour, open while their rows show. Sections have a divider with a tab, filled in
  their OneNote colour, or neutral without one. Its edge is the same colour, made lighter or darker only as far as 3:1
  against the row needs. Pages have no icon, so an icon means that something is inside. The line of the current section,
  the filter's results and the menus use the same drawings. Tooltips and accessible names of groups and sections say the
  kind ("Mathematics, section group"), the tree is labelled with the notebook's name.
- The section of the rows in view, with its groups as one line, stays at the top while its pages scroll.
- A filter field above the tree finds pages by title and shows the matches with their path. Escape clears it.
- The pane width can be dragged, is remembered, and resets on double click.

### Creating and arranging pages

In a deep notebook the place where a page goes is nearly always next to the open one, so creating must not need
finding or scrolling to a row first.

- "New page" is fixed above the tree. It adds a page after the open page and its subpages, on the same level.
- Every section row adds a page at its end and every page row a subpage, through a plus button on hover, on the open
  row and in the context menu.
- Shortcuts follow OneNote: Ctrl+Alt+N for a page below the open one, Ctrl+Alt+Shift+N for a subpage. Browsers keep
  Ctrl+N, on the desktop it adds a page at the end of the section.
- The new page opens at once, its branch expands, the row scrolls into view and its title is edited in place. Enter
  keeps it, Escape leaves it untitled, writing on the page just works.
- Context menus rename, indent, outdent and delete pages, and create, rename and delete sections and groups. Moving
  by drag is a later item. Deleting a page cannot be undone in the format, so it asks first and says how many subpages
  and strokes go with it. Read-only notebooks show no such commands.
- Deleting a page takes its subpages along and opens the next page of the section, else the one before, else the
  nearest elsewhere. A section keeps existing without pages. Indenting needs a page directly above on at least the same
  level; pages after an outdented one can become its subpages. Creating sets both times, a title change the modified
  time, moving neither. A running stroke and typed text are stored before any of these commands.
- Known limit: two offline devices that each add a page at one place and a subpage below it can end up with a subpage
  under the other device's page. Nothing is lost.

### Settings

A modal inside the app window, never a window of its own: a column with the search and the categories on the left,
content on the right. The search is the first entry of the column and looks like a category: no field around it, with
"/" at its end, or a button that clears it. "/" goes there from anywhere in the modal except from a text field, and does
nothing while the search is already empty. The
right side has a slim header with the path ("Settings / Writing", "Settings / Search results") and the close button, in
line with the search. Categories: Appearance (theme: Auto, Dark, Light; Auto first and default, following
`prefers-color-scheme` live and across tabs while keeping saved Dark or Light), Writing (dock position, pen pressure,
touch), Shortcuts, About
(version, renderer, notebook facts, licenses). Search covers names, descriptions and synonyms, shows results across
categories with their category, and says so when nothing matches. Changes apply at once.

A press on the backdrop closes it only if it began and ended there, so selecting text past the edge does not. Neither
press nor release reaches the page. Escape clears the search first, then closes. Focus stays inside and returns to the
opener. The last category is kept while the app runs. Small windows get the modal full size: the search and the close
button in the first line, the categories below, no path.

### No status bar

Nothing replaces it as a strip. Loading shows on the page area. Unsaved changes show on Save. Read-only and temporary
notebooks carry a small label at the title. Results such as an inserted file are short notices that leave on their own,
problems stay until dismissed. Notices float over the page's lower edge without changing its size, wait while a stroke
or pan is running and never take pen input beyond their own bounds. Version and renderer are in Settings, About.

### Canvas scroll bars

Thin overlay bars in the interface style. They appear while the view moves (wheel, pan, touch, keys, zoom), stay 900 ms
after the last movement and fade over 250 ms. They go at once when a stroke starts and never appear while writing. A
mouse near the edge brings them back and can drag them; pen and touch pass through. No fade with reduced motion. They
must not cost canvas frames.

Their range is all that scrolling can reach (`nav::scroll_range` and the view at its end), wherever the view is. So the
thumb changes its length only with the zoom, the window or the content, touches the ends of the track at the ends of the
range, and a drag over the track goes over the whole range. A view outside of it for a moment leaves the thumb at the
end. Nearly every page scrolls sideways a little, so each bar shows only when the view moved in its direction, or for a
mouse at its own edge; a zoom shows both.

### Selection and dark colours

Selected rows and tools get one plain rounded fill, no edge bar, underline or outline. Weight or text strength carries
it besides colour. The 2 px focus ring appears for keyboard use only.

Dark is rebuilt on neutral greys instead of navy, with the accent only for links, focus and small state marks. Light
keeps its colours. Text keeps at least 4.5:1, control marks 3:1.

### Context menus

One menu component for rows, empty tree space, page, selection, text, tools, title bar and text fields. The browser's
own menu never opens in the app. A right click selects nothing by itself but marks its target. Long press opens it on
touch, the Menu key and Shift+F10 on the keyboard. It lists only what works there, unavailable items stay visible when
they explain themselves, destructive ones come last. It flips at window edges, supports arrows, type-ahead and Escape,
and the press that closes it does nothing else. Existing right-button drags on the page keep working: the menu opens on
release without movement. The system menu of the desktop window frame stays native.
