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
sync-unsaved = Not saved yet
sync-pending = Your latest changes are not in the notebook's folder yet.
sync-temporary = This notebook was opened without a folder, so your changes last only until you close it.
sync-save-key = Save them with { $key }.
sync-state-ok = Up to date
sync-means-ok = Your changes are saved, and everything that arrived from your other devices is in this notebook.
sync-todo-ok = Nothing to do.
sync-state-wait = Waiting for files
sync-means-wait = Another device made changes, but some of its files have not arrived here yet. They appear by themselves.
sync-todo-wait = If this takes long, check that OneDrive, Syncthing or whatever syncs your folder is running.
sync-state-local = Saved on this device, not in the folder yet
sync-means-local = The notebook's folder cannot be reached right now. Your changes are safe on this device.
sync-todo-local = oxnote keeps trying and writes them as soon as the folder is back.
sync-state-browser = Only in this browser
sync-means-browser = This notebook is stored in this browser and nowhere else. Clearing the browser's data deletes it.
sync-todo-browser = Keep it in a folder, or export a copy.
sync-state-lost = A change was replaced
sync-means-lost = The same thing was changed on two devices. The later change was kept, the other one is not in the notebook.
sync-todo-lost = Look at what was replaced, then mark it as seen.
sync-state-error = Some files cannot be read
sync-means-error = Part of this notebook is damaged or comes from a newer version of oxnote, so something may be missing here.
sync-todo-error = The details name the files.
sync-state-pause = Editing is paused
sync-means-pause = oxnote cannot safely save changes to this notebook right now, so it does not accept any.
sync-todo-pause = The details say what is wrong. Editing goes on by itself once it is fixed.
sync-state-read = View only
sync-means-read = This notebook comes straight from OneNote. You can read it here, but not change it.
sync-show-details = Show details
sync-keep-in-folder = Keep in a folder…
sync-export-copy = Export a copy…
sync-mark-seen = Mark as seen
sync-retry-now = Try again now
sync-saved-confirm = Everything is saved
touch-finger-draws = Finger draws
touch-finger-moves = Finger moves the page
touch-auto-draws = Finger draws (auto)
touch-auto-moves = Finger moves the page (auto)
touch-auto-why = Draws until you use a pen
touch-menu-say = What one finger does on the page. Two fingers always move and zoom.
open-in-settings = Open in Settings…

settings = Settings
language = Language
language-system = System
appearance = Appearance
dark = Dark
light = Light
text-size = Text size
text-size-percent = { NUMBER($percent) }%
pen-dock = Pen dock
top = Top
left = Left
right = Right
pen-pressure = Pen pressure
cmd-open-file = Open file
cmd-open-folder = Open folder
cmd-fit-width = Fit width
cmd-insert = Insert…
cmd-replace-pdf = Replace PDF…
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
sync-label = Sync: { $status }
sync-import = This notebook is imported from OneNote and is not synced.
no-notebook = no notebook
no-pages = This notebook has no pages.
loading = Loading…
loading-file = Loading { $name }…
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
pen-width = { $width } mm
decimal-separator = .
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
cmd-open-files = Open files
cmd-insert-web = Insert
insert-title = Insert images or PDFs
save-count = Save ({ NUMBER($n) })
close-sync = Close sync
writing-tools = Writing tools
pen-settings = Pen settings
previous-tools = Previous tools
more-tools = More tools
tools-top = Tools at the top
tools-left = Tools on the left
tools-right = Tools on the right
find-page = Find page…
find-page-label = Find page by title
clear = Clear
new-page-below = New page below
new-section = New section
new-section-below = New section below
new-group = New group
page = Page
pages = Pages
page-list = Page list
page-list-width = Width of the page list
section = Section
window = Window
text-box = Text box
page-title = Page title
name-field = Name
subpages-of = Subpages of { $name }
no-page-called = No page is called "{ $query }".
in-place = in { $name }
tree-section = { $name }, section
tree-group = { $name }, section group
tree-section-in = { $name }, section, in { $place }
tree-group-in = { $name }, section group, in { $place }
name-deleted = "{ $name }" was deleted.
name-deleted-lost = "{ $name }" was deleted. The new name "{ $typed }" is lost.
name-away = "{ $name }" is not in the notebook at the moment. It can be renamed when it is back.
expand-all = Expand all
collapse-all = Collapse all
open = Open
rename = Rename
rename-page = Rename page
delete = Delete
delete-more = Delete…
indent = Indent
outdent = Outdent
first-page-here = First page here
top-level = Top level
insert-image = Insert image or PDF…
select-all = Select all
paste-refused = The browser did not allow pasting from here. Press { $keys } instead.
not-cut = Not cut: the text was changed or closed meanwhile.
not-copied = Not copied: the text was changed or closed meanwhile.
not-pasted = Not pasted: the text was changed or closed meanwhile.
writing-settings = Writing settings…
show-page-list = Show page list
hide-page-list = Hide page list
settings-more = Settings…
delete-title = Delete "{ $name }"?
delete-changed = It was changed meanwhile.
delete-with-one = { $a } will be deleted with it.
delete-with-two = { $a } and { $b } will be deleted with it.
delete-with-three = { $a }, { $b } and { $c } will be deleted with it.
delete-forever = This cannot be undone.
section-count = { $n ->
    [one] 1 section
   *[other] { $n } sections
  }
subpage-count = { $n ->
    [one] 1 subpage
   *[other] { $n } subpages
  }
stroke-count = { $n ->
    [one] 1 stroke
   *[other] { $n } strokes
  }
hint-title = Open a notebook
hint-open = Open or drop an oxnote folder, a OneNote folder or .one files.
hint-private = Nothing leaves this browser.
notices = Notices
cancel = Cancel
crashed = oxnote stopped working. What was not saved is lost. The page has to be loaded again
load-again = Load again
load-failed = oxnote could not be loaded.
crash-saving = saving still goes on. The page is loaded again as soon as it is done
no-gpu = no WebGPU or WebGL2: { $error }
cannot-draw = This browser cannot draw notebooks: it has neither WebGPU nor WebGL2.
ready = ready | { $backend }
reading-files = { $n ->
    [one] reading 1 file…
   *[other] reading { $n } files…
  }
saving-before = saving { $name } before the other notebook opens…
name-refused = the name "{ $name }" was refused
no-folder = it was not opened from a folder this page may write to
still-edited = somebody still edits it
lose-title = Open the other notebook and lose edits?
lose-since-opened = Everything changed in "{ $name }" since it was opened would be lost. It cannot be saved: { $why }.
lose-since-saved = Everything changed in "{ $name }" since it was saved at { $time } would be lost. It cannot be saved: { $why }.
lose-edits = Lose edits
stay = Stay
save-and-open = Save and open
not-opened-unsaved = not opened: the open notebook has edits that are not saved ({ $why })
not-opened = not opened: { $error }
log-gone = the notebook's log is not in its folder any more
opened-status = { $pages }, { $warnings }, opened in { NUMBER($ms) } ms | { $backend }
opened-facts = { $pages }, { $warnings }, opened in { NUMBER($ms) } ms.
opened-warnings = { $n ->
    [one] Opened with 1 warning
   *[other] Opened with { $n } warnings
  }
name-and-more = { $name } and { NUMBER($n) } more
insert-other-page = { $name } not inserted: another page was opened
inserted = inserted { $name }
image-too-large = { $name }: image too large ({ NUMBER($width) } x { NUMBER($height) } pixels, at most { NUMBER($max) } megapixels)
copy-refused = the browser did not allow copying
not-in-folder = not in the folder
not-downloaded-cloud = not downloaded yet (cloud placeholder)
temporary-edits = Temporary edits
folder = Folder
edits-paused = Edits paused
temporary-title = Edits stay in this tab. Open a writable folder to save changes.
facts-temporary = Edits stay in this tab. Open a writable folder to save them.
facts-folder = Saved in the folder "{ $name }".
facts-onenote = OneNote files are read-only.
taking-over = this tab takes the notebook over, it reads what the other one wrote
folder-unreadable = read-only: no other tab writes this notebook, but its folder cannot be read now ({ $error })
trying-again = { $why }, trying again
paused-trying = edits are paused, trying again: { $cause }
paused = edits are paused
waiting-changes = { $why }. Your changes are waiting to be saved
tab-writes = this tab writes the notebook now: the other one let go of it
edit-lost = the last edit could not be done and is not kept: { $error }
save-stopped = save stopped: another notebook was opened
waits-log = some of your changes are waiting to be saved: the log with what they change is not in the folder now
nothing-to-save = Nothing to save
saved-in = Saved in "{ $name }"
saved-files = { $n ->
    [one] saved 1 file
   *[other] saved { $n } files
  }
saved-but-name = { $n ->
    [one] saved 1 file, but not the name "{ $name }": it was refused
   *[other] saved { $n } files, but not the name "{ $name }": it was refused
  }
log-back = this device's log can be read again, edits go on
saving-failed = saving failed: { $why }
saving-failed-trying = saving failed: { $why }, trying again
log-changing = somebody else keeps changing this device's log, try again
open-again = Open again
search = Search
search-settings = Search settings
settings-categories = Settings categories
writing = Writing
about = About
theme = Theme
theme-text = Colours of the window. Pages keep their own.
theme-auto = Auto
toolbar-position = Tool bar position
toolbar-position-text = Where pens and tools sit beside the page.
touch = Touch
touch-text = What one finger does while a tool is selected. Automatic draws until a pen is used.
automatic = Automatic
draw = Draw
pressure-text = How much pressing harder widens pen and pencil strokes.
version = Version
copy-details = Copy details
details-copied = Details copied
renderer = Renderer
not-started = Not started
no-notebook-open = No notebook is open.
your-data = Your data
your-data-text = Notebooks stay in this browser and in the folder you opened. Nothing is uploaded.
licenses = Licenses
license-line = oxnote: MIT or Apache 2.0. Noto Sans:
close-settings = Close settings
search-results = Search results
no-setting = No setting matches "{ $query }".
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
words-shortcut = keyboard shortcut key
words-theme = auto system automatic dark light mode colour color night day look
words-language = language german english
words-toolbar = toolbar tools dock side bar layout left-handed right-handed
words-touch = finger hand palm rejection pan scroll draw tablet
words-pressure = stylus thickness width sensitivity curve response
words-version = build release number update
words-renderer = graphics gpu webgpu webgl backend driver card
words-notebook = pages warnings folder storage save location read-only temporary facts
words-data = privacy data upload cloud network
words-licenses = license open source mit apache mpl font noto copyright legal
