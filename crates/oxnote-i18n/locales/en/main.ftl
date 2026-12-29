# @name English
# Causes (store-*, key-*, editor-*, pdf-*, sync-header, sync-log) have no final full stop. The caller adds punctuation.

color-black = black
color-dark-grey = dark grey
color-blue = blue
color-light-blue = light blue
color-green = green
color-red = red
color-orange = orange
color-purple = purple
color-yellow = yellow
color-pink = pink
pressure-off = Off
pressure-normal = Normal
pressure-strong = Strong
pressure-off-description = Constant width, ignores pressure.
pressure-normal-description = Balanced response, like OneNote.
pressure-strong-description = More variation for light-pressure pens.
dropped-text = Your last text was not saved: its text box or page was deleted on another device.
dropped-strokes = { $n ->
    [one] Your last stroke was not saved: its page was deleted on another device.
   *[other] Your last strokes were not saved: their page was deleted on another device.
  }
dropped-both = { $n ->
    [one] Your last text and stroke were not saved: what they were on was deleted on another device.
   *[other] Your last text and strokes were not saved: what they were on was deleted on another device.
  }
dropped-changes = { $n ->
    [one] another device deleted the text box or page, and your last change is lost with it
   *[other] another device deleted the text box or page, and { $n } of your changes are lost with it
  }

store-io = { $path }: { $source }
store-not-notebook = not an oxnote notebook folder (no oxnote.json)
store-header = oxnote.json: { $error }
store-format = this notebook has format { NUMBER($found) }, this oxnote reads format { NUMBER($expected) }: open it with a matching version or import it again
store-another = the folder holds another notebook now: open it again
store-missing = oxnote.json is missing or unreadable, edits are paused until it returns
store-exists = there already is a notebook here
store-invalid = operation cannot be stored: { $detail }
store-log = this device's log cannot be read right now, edits are paused until it can
store-read-only = read-only: another oxnote window or command is writing this notebook as this device
store-cache = snapshot cache: { $detail }
key-invalid = invalid order key { $key }
key-order = order keys out of order: { $a } is not before { $b }
key-exhausted = order key space exhausted

editor-read-only = this notebook is open read-only (a OneNote file opened directly); import it into an .oxnote folder to edit it
editor-no-page = no page is open
editor-page = page { $id } does not exist
editor-no-text = no text box is being edited
editor-block = block { $id } was deleted on another device
editor-document = PDF document { $id } does not exist
editor-asset = asset { $id } is missing (not synced yet?)
editor-stale = the PDF document changed since the replace was planned
editor-entry = this page, section or group does not exist any more
editor-name = a section or group needs a name
editor-indent = this page cannot be indented: the page above it is not on its level
editor-outdent = this page is on the top level already
editor-depth = groups cannot be nested any deeper
editor-changed = this was changed on another device: look at it again first
editor-not-stored = something that was erased or moved is not stored: the log that has it is missing

pdf-invalid = not a readable PDF file
pdf-encrypted = the PDF is encrypted
pdf-page = { $n ->
    [one] page { NUMBER($index) } does not exist (the PDF has 1 page)
   *[other] page { NUMBER($index) } does not exist (the PDF has { $n } pages)
  }
pdf-size = page { NUMBER($index) } has no usable size
pdf-large = a { NUMBER($width) } x { NUMBER($height) } px bitmap is too large
pdf-request = invalid render request: { $detail }
pdf-failed = the PDF library failed on this file: { $detail }

sync-ok = { $n ->
    [one] in sync (1 device)
   *[other] in sync ({ $n } devices)
  }
sync-problems = { $n ->
    [one] 1 sync problem
   *[other] { $n } sync problems
  }
sync-lost = { $n ->
    [one] { $status }, 1 conflict with lost edits
   *[other] { $status }, { $n } conflicts with lost edits
  }
sync-merged = { $status }, { NUMBER($merged) } merged
sync-this = this device
sync-device = device { $id }
sync-empty = { $name }: no ops
sync-ops = { $n ->
    [one] { $name }: 1 op, last seq { NUMBER($seq) }
   *[other] { $name }: { $n } ops, last seq { NUMBER($seq) }
  }
sync-paused = edits paused: { $why }
sync-header = oxnote.json is missing or unreadable
sync-log = this device's log cannot be read
sync-one-gap = device { $id }: operation { NUMBER($seq) } missing
sync-gap = device { $id }: operations { NUMBER($a) } to { NUMBER($b) } missing
sync-clash = { $n ->
    [one] device { $id }: 1 operation written twice with different content (device id used by two installations), text typed in both may be incomplete
   *[other] device { $id }: { $n } operations written twice with different content (device id used by two installations), text typed in both may be incomplete
  }
sync-placeholder = { $path }: not downloaded yet
sync-torn = { $path }: last line incomplete, still syncing
sync-broken = { $path }: unreadable from line { NUMBER($line) }
sync-skipped-ops = { $n ->
    [one] device { $id }: 1 operation skipped that this version cannot read
   *[other] device { $id }: { $n } operations skipped that this version cannot read
  }
sync-unreadable = { $path }: cannot be read: { $error }
asset-missing = asset { $path }: missing
asset-placeholder = asset { $path }: not downloaded yet
asset-incomplete = asset { $path }: incomplete ({ NUMBER($have) } of { NUMBER($want) } bytes)
asset-unreadable = asset { $path }: cannot be read: { $error }
sync-overwritten = edited on two devices, later edit kept on { $item }: device { $winner } over device { $loser }
sync-delete = edit lost to a delete on { $item }: device { $winner } over device { $loser }
sync-typing = typed on two devices, merged on { $item }: device { $winner } over device { $loser }
sync-replaced = typing lost to a replaced text on { $item }: device { $winner } over device { $loser }
sync-earlier = and { NUMBER($n) } earlier

settings = Settings
language = Language
language-system = System
appearance = Appearance
dark = Dark
light = Light
pen-dock = Pen dock
top = Top
left = Left
right = Right
pen-pressure = Pen pressure
cmd-open-file = Open file
cmd-open-folder = Open folder
cmd-fit-width = Fit width
touch-draw = Touch: draw
touch-pan = Touch: pan
cmd-insert = Insert...
cmd-replace-pdf = Replace PDF...
cmd-undo = Undo
cmd-redo = Redo
tool-hand = Hand
tool-pen = Pen
tool-pencil = Pencil
tool-marker = Highlighter
tool-eraser = Eraser
tool-lasso = Lasso
tool-text = Text
tool-temp = Temp
temporary-eraser = Temporary eraser
dismiss = Dismiss
close-lose = Close and lose them
notebook-navigation = Notebook navigation
notebook = Notebook
more = More
untitled = Untitled
toggle-item = Toggle { $name }
minimize = minimize
maximize = maximize
close = close
read-only = Read-only
sync = Sync
sync-alert = Sync !
sync-lost-edits = Sync: lost edits
sync-label = Sync: { $status }
sync-read-only = Sync: read-only
sync-import = This notebook is imported from OneNote and is not synced.
no-notebook = no notebook
no-pages = This notebook has no pages.
loading = Loading...
loading-file = Loading { $name }...
loading-path = loading { $path }
key-ctrl = Ctrl
key-shift = Shift
key-command = ⌘
key-mac-shift = ⇧
open-hint = Open a .oxnote folder, a .one or .onetoc2 file or a folder of them ({ $file }, { $folder })
loaded = { $pages }, { $warnings }, loaded in { NUMBER($ms) } ms
more-count = { NUMBER($n) } more
page-not-opened = Page not opened. { $error }
not-erased = Not erased. { $error }
nothing-selected = Nothing selected. { $error }
text-not-opened = The text was not opened. { $error }
stroke-not-drawn = The last stroke was not drawn. { $error }
hand-ink-not-removed = The ink of the hand was not removed. { $error }
not-deleted = Not deleted. { $error }
not-undone = Could not undo the change. { $error }
not-redone = Could not redo the change. { $error }
not-inserted = { $name } not inserted. { $error }
insert-closed = { $name } not inserted: the page was closed before reading finished
not-image-pdf = { $path }: not an image or PDF
select-pdf = Select a PDF page with Lasso to replace its PDF.
replace-closed = PDF not replaced by { $name }: its notebook was closed before the file was read
pdf-not-replaced = PDF not replaced. { $error }
last-change = The last change was not saved and has to be done again. { $error }
save-retrying = Changes are waiting to be saved. oxnote keeps trying. ({ $cause })
kept-open = Notebook kept open
close-failed = { $error } Notebook kept open.
reading = Reading is still in progress: { $names }.
save-reading = { $error } Reading is still in progress: { $names }.
text-not-saved = Text not saved. { $error }.
changes-not-saved = Changes not saved. { $error }
save-failed = The last changes could not be saved.
cache-write = writing the snapshot cache: { $error }
open-error = opening { $path }: { $error }
import-error = importing { $path }: { $error }
device-location = finding a place for this device's id: { $error }
trace-saved = Frame trace saved: { $path }
trace-started = Tracing frames to { $path } ({ $keys } ends it)
trace-failed = No frame trace: { $path }: { $error }
import-unsupported = { $path }: unsupported input (expected a .one, .onetoc2 or a directory containing them)
import-no-sections = { $path }: no section could be read: { $errors }
import-parser = { $path }: parser crashed: { $error }
import-path = { $path }: path is not valid UTF-8
import-backup = { $path }: no backup copy found on or before { $date }
import-invalid = { $path }: invalid path in the file set: { $reason }
import-missing = cannot read back imported asset { $id }
page-count = { $n ->
    [one] 1 page
   *[other] { $n } pages
    }
warning-count = { $n ->
    [one] 1 warning
   *[other] { $n } warnings
    }
pdf-replaced = { $removed ->
    [one] PDF replaced: { NUMBER($same) } unchanged, { NUMBER($changed) } changed, { NUMBER($added) } new, 1 hidden page
   *[other] PDF replaced: { NUMBER($same) } unchanged, { NUMBER($changed) } changed, { NUMBER($added) } new, { $removed } hidden pages
    }
zoom-level = { NUMBER($percent) }%
view-info = { $status } | { $host } | zoom { NUMBER($zoom) }%
view-switch = { $status } | { $host } | zoom { NUMBER($zoom) }% | page switch { $ms } ms
host-readback = readback
host-child-window = child window

shortcuts = Shortcuts
general = General
tools = Tools
tool-keys-hint = Tap to switch, hold to use a tool briefly.
new-page = New page
new-subpage = New subpage
shortcut-rename = Rename in the page list
shortcut-delete = Delete in the page list
save = Save
delete-selection = Delete selection
bold-italic = Bold, italic
cut = Cut
copy = Copy
paste = Paste
zoom = Zoom
pan = Pan
scroll-sideways = Scroll sideways
context-menu = Context menu
search-the-settings = Search the settings
frame-trace = Frame trace
keys-or = or
key-alt = Alt
key-mac-alt = ⌥
key-delete = Del
key-backspace = Backspace
key-space = Space
key-wheel = Wheel
key-drag = Drag
key-middle = Middle button
key-context-menu = Menu key

# Found by the search of the settings beside the name
words-add = add create
words-add-child = add create child
words-rename = title name
words-delete = remove
words-save = write
words-undo = back
words-redo = again repeat
words-delete-selection = remove erase
words-format = text format style
words-fit = zoom view
words-zoom = scale view
words-pan = move scroll hand
words-sideways = horizontal
words-context = right click
words-settings = preferences options
words-find = find
words-tool = tool
words-highlighter = marker
words-open = load import
words-trace = trace performance frame
