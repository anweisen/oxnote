# @name Deutsch
# Causes (store-*, key-*, editor-*, pdf-*, sync-header, sync-log) have no final full stop. The caller adds punctuation.
# notebook = Notizbuch, section = Abschnitt, section group = Abschnittsgruppe, page = Seite
# subpage = Unterseite, stroke = Strich, sync = Synchronisierung, operation = Vorgang
# log = Protokoll, block = Element, replace = ersetzen, PDF = PDF-Datei
# asset = Datei, device = Gerät, text box = Textfeld, pen pressure = Stiftdruck

color-black = Schwarz
color-dark-grey = Dunkelgrau
color-blue = Blau
color-light-blue = Hellblau
color-green = Grün
color-red = Rot
color-orange = Orange
color-purple = Violett
color-yellow = Gelb
color-pink = Pink
pressure-off = Aus
pressure-normal = Normal
pressure-strong = Stark
pressure-off-description = Gleichbleibende Strichbreite unabhängig vom Stiftdruck.
pressure-normal-description = Ausgewogene Druckempfindlichkeit wie in OneNote.
pressure-strong-description = Größere Unterschiede in der Strichbreite für Stifte mit schwachem Drucksignal.
dropped-text = Der zuletzt eingegebene Text wurde nicht gespeichert. Das Textfeld oder die Seite wurde auf einem anderen Gerät gelöscht.
dropped-strokes = { $n ->
    [one] Der zuletzt gezeichnete Strich wurde nicht gespeichert. Die Seite wurde auf einem anderen Gerät gelöscht.
   *[other] Die zuletzt gezeichneten Striche wurden nicht gespeichert. Die Seite wurde auf einem anderen Gerät gelöscht.
  }
dropped-both = { $n ->
    [one] Der zuletzt eingegebene Text und der letzte Strich wurden nicht gespeichert. Der zugehörige Inhalt wurde auf einem anderen Gerät gelöscht.
   *[other] Der zuletzt eingegebene Text und die letzten Striche wurden nicht gespeichert. Der zugehörige Inhalt wurde auf einem anderen Gerät gelöscht.
  }
dropped-changes = { $n ->
    [one] Das Textfeld oder die Seite wurde auf einem anderen Gerät gelöscht. Die letzte Änderung ging dabei verloren.
   *[other] Das Textfeld oder die Seite wurde auf einem anderen Gerät gelöscht. Dabei gingen { $n } Änderungen verloren.
  }

store-io = { $path }: { $source }
store-not-notebook = Kein oxnote-Notizbuchordner (oxnote.json fehlt)
store-header = oxnote.json: { $error }
store-format = Das Notizbuch hat Format { NUMBER($found) }, diese Version von oxnote liest Format { NUMBER($expected) }: mit einer passenden Version öffnen oder erneut importieren
store-another = Der Ordner enthält jetzt ein anderes Notizbuch: bitte den Ordner erneut öffnen
store-missing = oxnote.json fehlt oder ist nicht lesbar, die Bearbeitung pausiert bis zur Wiederherstellung der Datei
store-exists = Hier ist bereits ein Notizbuch vorhanden
store-invalid = Vorgang kann nicht gespeichert werden: { $detail }
store-log = Das Protokoll dieses Geräts ist derzeit nicht lesbar, die Bearbeitung ist so lange pausiert
store-read-only = Schreibgeschützt: Das Notizbuch wird auf diesem Gerät bereits in einem anderen oxnote-Fenster oder über die Befehlszeile bearbeitet
store-cache = Lokaler Zwischenspeicher: { $detail }
key-invalid = Ungültiger Sortierschlüssel { $key }
key-order = Falsche Reihenfolge der Sortierschlüssel: { $a } steht nicht vor { $b }
key-exhausted = Keine weiteren Sortierschlüssel verfügbar

editor-read-only = Schreibgeschützt, da die OneNote-Datei direkt geöffnet wurde: zum Bearbeiten in einen .oxnote-Ordner importieren
editor-no-page = Keine Seite geöffnet
editor-page = Seite { $id } ist nicht vorhanden
editor-no-text = Kein Textfeld in Bearbeitung
editor-block = Element { $id } wurde auf einem anderen Gerät gelöscht
editor-document = PDF-Datei { $id } ist nicht vorhanden
editor-asset = Datei { $id } fehlt (noch nicht synchronisiert?)
editor-stale = Die PDF-Datei wurde geändert, nachdem das Ersetzen vorbereitet wurde
editor-entry = Diese Seite, dieser Abschnitt oder diese Abschnittsgruppe ist nicht mehr vorhanden
editor-name = Abschnitte und Abschnittsgruppen benötigen einen Namen
editor-indent = Einrücken nicht möglich: Die Seite darüber liegt auf einer anderen Ebene
editor-outdent = Diese Seite liegt bereits auf der obersten Ebene
editor-depth = Abschnittsgruppen können nicht weiter verschachtelt werden
editor-changed = Auf einem anderen Gerät geändert: bitte zuerst noch einmal ansehen
editor-not-stored = Ein gelöschtes oder verschobenes Element ist nicht gespeichert: Das zugehörige Protokoll fehlt

pdf-invalid = Keine lesbare PDF-Datei
pdf-encrypted = Die PDF-Datei ist verschlüsselt
pdf-page = { $n ->
    [one] Seite { NUMBER($index) } ist nicht vorhanden (die PDF-Datei hat 1 Seite)
   *[other] Seite { NUMBER($index) } ist nicht vorhanden (die PDF-Datei hat { $n } Seiten)
  }
pdf-size = Seite { NUMBER($index) } hat keine gültige Größe
pdf-large = Das Bild ist mit { NUMBER($width) } × { NUMBER($height) } Pixeln zu groß
pdf-request = Ungültige Anfrage zur Darstellung: { $detail }
pdf-failed = Die PDF-Bibliothek konnte diese Datei nicht verarbeiten: { $detail }

sync-ok = { $n ->
    [one] Auf dem neuesten Stand (1 Gerät)
   *[other] Auf dem neuesten Stand ({ $n } Geräte)
  }
sync-problems = { $n ->
    [one] 1 Synchronisierungsproblem
   *[other] { $n } Synchronisierungsprobleme
  }
sync-lost = { $n ->
    [one] { $status }, 1 Konflikt mit verlorenen Änderungen
   *[other] { $status }, { $n } Konflikte mit verlorenen Änderungen
  }
sync-merged = { $status }, { NUMBER($merged) } zusammengeführt
sync-this = Dieses Gerät
sync-device = Gerät { $id }
sync-empty = { $name }: keine Vorgänge
sync-ops = { $n ->
    [one] { $name }: 1 Vorgang, letzte Nummer { NUMBER($seq) }
   *[other] { $name }: { $n } Vorgänge, letzte Nummer { NUMBER($seq) }
  }
sync-paused = Bearbeitung pausiert: { $why }
sync-header = oxnote.json fehlt oder ist nicht lesbar
sync-log = Das Protokoll dieses Geräts ist nicht lesbar
sync-one-gap = Gerät { $id }: Vorgang { NUMBER($seq) } fehlt
sync-gap = Gerät { $id }: Vorgänge { NUMBER($a) } bis { NUMBER($b) } fehlen
sync-clash = { $n ->
    [one] Gerät { $id }: 1 Vorgang wurde mit unterschiedlichem Inhalt doppelt gespeichert. Zwei Installationen verwenden dieselbe Geräte-ID. Texte aus beiden Installationen können unvollständig sein.
   *[other] Gerät { $id }: { $n } Vorgänge wurden mit unterschiedlichem Inhalt doppelt gespeichert. Zwei Installationen verwenden dieselbe Geräte-ID. Texte aus beiden Installationen können unvollständig sein.
  }
sync-placeholder = { $path }: noch nicht heruntergeladen
sync-torn = { $path }: letzte Zeile unvollständig, wird noch synchronisiert
sync-broken = { $path }: ab Zeile { NUMBER($line) } nicht lesbar
sync-skipped-ops = { $n ->
    [one] Gerät { $id }: 1 Vorgang übersprungen, den diese Version nicht lesen kann
   *[other] Gerät { $id }: { $n } Vorgänge übersprungen, die diese Version nicht lesen kann
  }
sync-unreadable = { $path } ist nicht lesbar: { $error }
asset-missing = Datei { $path } fehlt
asset-placeholder = Datei { $path }: noch nicht heruntergeladen
asset-incomplete = Datei { $path }: unvollständig ({ NUMBER($have) } von { NUMBER($want) } Byte)
asset-unreadable = Datei { $path } ist nicht lesbar: { $error }
sync-overwritten = { $item } auf zwei Geräten bearbeitet. Die neuere Änderung von Gerät { $winner } ersetzt die von Gerät { $loser }.
sync-delete = { $item } auf Gerät { $winner } gelöscht. Die Änderung von Gerät { $loser } ging verloren.
sync-typing = { $item }: Texteingaben von Gerät { $winner } und Gerät { $loser } zusammengeführt
sync-replaced = { $item }: Text auf Gerät { $winner } ersetzt. Die Eingabe von Gerät { $loser } ging verloren.
sync-earlier = { $n ->
    [one] und 1 früherer Konflikt
   *[other] und { $n } frühere Konflikte
  }
sync-unsaved = Noch nicht gespeichert
sync-pending = Deine letzten Änderungen sind noch nicht im Ordner des Notizbuchs.
sync-temporary = Dieses Notizbuch wurde ohne Ordner geöffnet. Deine Änderungen gehen beim Schließen verloren.
sync-save-key = Speichere sie mit { $key }.
sync-state-ok = Alles aktuell
sync-means-ok = Deine Änderungen sind gespeichert, und alles, was von deinen anderen Geräten angekommen ist, steht in diesem Notizbuch.
sync-todo-ok = Nichts zu tun.
sync-state-wait = Wartet auf Dateien
sync-means-wait = Auf einem anderen Gerät wurde etwas geändert, aber einige Dateien sind hier noch nicht angekommen. Sie erscheinen von selbst.
sync-todo-wait = Falls es lange dauert: Läuft OneDrive, Syncthing oder was sonst deinen Ordner synchronisiert?
sync-state-local = Auf diesem Gerät gespeichert, noch nicht im Ordner
sync-means-local = Der Ordner des Notizbuchs ist gerade nicht erreichbar. Deine Änderungen sind auf diesem Gerät sicher.
sync-todo-local = oxnote versucht es weiter und schreibt sie, sobald der Ordner wieder da ist.
sync-state-browser = Nur in diesem Browser
sync-means-browser = Dieses Notizbuch liegt nur in diesem Browser. Wer die Browserdaten löscht, löscht es mit.
sync-todo-browser = Lege es in einem Ordner ab oder exportiere eine Kopie.
sync-state-lost = Eine Änderung wurde ersetzt
sync-means-lost = Dasselbe wurde auf zwei Geräten geändert. Die spätere Änderung gilt, die andere steht nicht im Notizbuch.
sync-todo-lost = Sieh nach, was ersetzt wurde, und markiere es als gesehen.
sync-state-error = Einige Dateien sind nicht lesbar
sync-means-error = Ein Teil des Notizbuchs ist beschädigt oder stammt aus einer neueren Version von oxnote. Hier kann also etwas fehlen.
sync-todo-error = Die Details nennen die Dateien.
sync-state-pause = Bearbeiten ist angehalten
sync-means-pause = oxnote kann Änderungen an diesem Notizbuch gerade nicht sicher speichern und nimmt deshalb keine an.
sync-todo-pause = Die Details sagen, woran es liegt. Danach geht es von selbst weiter.
sync-state-read = Nur ansehen
sync-means-read = Dieses Notizbuch kommt direkt aus OneNote. Du kannst es hier lesen, aber nicht ändern.
sync-show-details = Details anzeigen
sync-keep-in-folder = In einem Ordner ablegen…
sync-export-copy = Kopie exportieren…
sync-mark-seen = Als gesehen markieren
sync-retry-now = Jetzt noch einmal versuchen
sync-saved-confirm = Alles ist gespeichert
touch-finger-draws = Finger zeichnet
touch-finger-moves = Finger bewegt die Seite
touch-auto-draws = Finger zeichnet (Auto)
touch-auto-moves = Finger bewegt die Seite (Auto)
touch-auto-why = Zeichnet, bis du einen Stift benutzt
touch-menu-say = Was ein Finger auf der Seite macht. Zwei Finger bewegen und zoomen immer.
open-in-settings = In den Einstellungen öffnen…

settings = Einstellungen
language = Sprache
language-system = System
appearance = Darstellung
dark = Dunkel
light = Hell
pen-dock = Stiftleiste
top = Oben
left = Links
right = Rechts
pen-pressure = Stiftdruck
cmd-open-file = Datei öffnen
cmd-open-folder = Ordner öffnen
cmd-fit-width = Seitenbreite
cmd-insert = Einfügen...
cmd-replace-pdf = PDF ersetzen...
cmd-undo = Rückgängig
cmd-redo = Wiederholen
tool-hand = Hand
tool-pen = Stift
tool-pencil = Bleistift
tool-marker = Textmarker
tool-eraser = Radierer
tool-lasso = Lasso
tool-text = Text
tool-temp = Temporär
temporary-eraser = Temporärer Radierer
dismiss = Schließen
close-lose = Änderungen verwerfen und schließen
notebook-navigation = Notizbuchnavigation
notebook = Notizbuch
more = Mehr
untitled = Ohne Titel
toggle-item = { $name } ein- oder ausklappen
minimize = Minimieren
maximize = Maximieren
close = Schließen
read-only = Schreibgeschützt
sync = Synchronisierung
sync-label = Synchronisierung: { $status }
sync-read-only = Synchronisierung: schreibgeschützt
sync-import = Dieses Notizbuch wurde aus OneNote importiert und wird nicht synchronisiert.
no-notebook = Kein Notizbuch
no-pages = Dieses Notizbuch enthält keine Seiten.
loading = Wird geladen…
loading-file = { $name } wird geladen...
loading-path = { $path } wird geladen
key-ctrl = Strg
key-shift = Umschalt
key-command = ⌘
key-mac-shift = ⇧
open-hint = Öffnen Sie einen .oxnote-Ordner, eine .one- oder .onetoc2-Datei oder einen Ordner mit diesen Dateien ({ $file }, { $folder }).
loaded = { $pages }, { $warnings }, in { NUMBER($ms) } ms geladen
more-count = { NUMBER($n) } weitere
page-not-opened = Seite nicht geöffnet. { $error }
not-erased = Nicht radiert. { $error }
nothing-selected = Nichts ausgewählt. { $error }
text-not-opened = Der Text wurde nicht geöffnet. { $error }
stroke-not-drawn = Der letzte Strich wurde nicht gezeichnet. { $error }
hand-ink-not-removed = Die mit dem Finger gezeichneten Striche wurden nicht entfernt. { $error }
not-deleted = Nicht gelöscht. { $error }
not-undone = Die Änderung konnte nicht rückgängig gemacht werden. { $error }
not-redone = Die Änderung konnte nicht wiederholt werden. { $error }
not-inserted = { $name } nicht eingefügt. { $error }
insert-closed = { $name } nicht eingefügt. Die Seite wurde vor Abschluss des Lesevorgangs geschlossen.
not-image-pdf = { $path }: Kein Bild und keine PDF-Datei
select-pdf = Wählen Sie mit dem Lasso eine PDF-Seite aus, um die PDF-Datei zu ersetzen.
replace-closed = PDF-Datei nicht durch { $name } ersetzt: Das Notizbuch wurde geschlossen, bevor die Datei gelesen wurde.
pdf-not-replaced = PDF-Datei nicht ersetzt. { $error }
last-change = Die letzte Änderung wurde nicht gespeichert. Wiederholen Sie die Änderung. { $error }
save-retrying = Die Änderungen sind noch nicht gespeichert. oxnote versucht es erneut. ({ $cause })
kept-open = Notizbuch bleibt geöffnet
close-failed = { $error } Das Notizbuch bleibt geöffnet.
reading = Lesen noch nicht abgeschlossen: { $names }.
save-reading = { $error } Lesen noch nicht abgeschlossen: { $names }.
text-not-saved = Text nicht gespeichert. { $error }.
changes-not-saved = Änderungen nicht gespeichert. { $error }
save-failed = Die letzten Änderungen konnten nicht gespeichert werden.
cache-write = Fehler beim Schreiben des Zwischenspeichers: { $error }
open-error = Fehler beim Öffnen von { $path }: { $error }
import-error = Fehler beim Importieren von { $path }: { $error }
device-location = Speicherort für die Geräte-ID nicht gefunden: { $error }
trace-saved = Bildprotokoll gespeichert: { $path }
trace-started = Bildprotokoll wird in { $path } gespeichert (mit { $keys } beenden)
trace-failed = Kein Bildprotokoll: { $path }: { $error }
import-unsupported = { $path }: Nicht unterstützte Eingabe (erwartet wird eine .one- oder .onetoc2-Datei oder ein Ordner mit diesen Dateien)
import-no-sections = { $path }: Kein Abschnitt konnte gelesen werden: { $errors }
import-parser = { $path }: Fehler beim Lesen des Dateiformats: { $error }
import-path = { $path }: Pfad ist kein gültiges UTF-8
import-backup = { $path }: Keine Sicherungskopie vom { $date } oder früher gefunden
import-invalid = { $path }: Ungültiger Pfad im Dateisatz: { $reason }
import-missing = Importierte Datei { $id } kann nicht mehr gelesen werden
page-count = { $n ->
    [one] 1 Seite
   *[other] { $n } Seiten
    }
warning-count = { $n ->
    [one] 1 Warnung
   *[other] { $n } Warnungen
    }
pdf-replaced = { $removed ->
    [one] PDF-Datei ersetzt: { NUMBER($same) } unveränderte, { NUMBER($changed) } geänderte, { NUMBER($added) } neue, 1 ausgeblendete Seite
   *[other] PDF-Datei ersetzt: { NUMBER($same) } unveränderte, { NUMBER($changed) } geänderte, { NUMBER($added) } neue, { $removed } ausgeblendete Seiten
    }
zoom-level = { NUMBER($percent) } %
view-info = { $status } | { $host } | Zoom { NUMBER($zoom) } %
view-switch = { $status } | { $host } | Zoom { NUMBER($zoom) } % | Seitenwechsel { $ms } ms
host-readback = Rücklesen
host-child-window = Unterfenster

shortcuts = Tastenkürzel
general = Allgemein
tools = Werkzeuge
tool-keys-hint = Tippen wechselt das Werkzeug, Halten verwendet es nur kurz.
pen-width = { $width } mm
decimal-separator = ,
new-page = Neue Seite
new-subpage = Neue Unterseite
shortcut-rename = In der Seitenliste umbenennen
shortcut-delete = In der Seitenliste löschen
save = Speichern
delete-selection = Auswahl löschen
bold-italic = Fett, kursiv
cut = Ausschneiden
copy = Kopieren
paste = Einfügen
zoom = Zoom
pan = Verschieben
scroll-sideways = Seitlich scrollen
context-menu = Kontextmenü
search-the-settings = In den Einstellungen suchen
frame-trace = Bildprotokoll
cmd-open-files = Dateien öffnen
cmd-insert-web = Einfügen
insert-title = Bilder oder PDF-Dateien einfügen
save-count = Speichern ({ NUMBER($n) })
close-sync = Synchronisierung schließen
writing-tools = Schreibwerkzeuge
pen-settings = Stifteinstellungen
previous-tools = Vorherige Werkzeuge
more-tools = Weitere Werkzeuge
tools-top = Werkzeuge oben
tools-left = Werkzeuge links
tools-right = Werkzeuge rechts
find-page = Seite suchen…
find-page-label = Seite nach Titel suchen
clear = Leeren
new-page-below = Neue Seite darunter
new-section = Neuer Abschnitt
new-section-below = Neuer Abschnitt darunter
new-group = Neue Abschnittsgruppe
page = Seite
pages = Seiten
page-list = Seitenliste
page-list-width = Breite der Seitenliste
section = Abschnitt
window = Fenster
text-box = Textfeld
page-title = Seitentitel
name-field = Name
subpages-of = Unterseiten von { $name }
no-page-called = Keine Seite heißt „{ $query }“.
in-place = in { $name }
tree-section = { $name }, Abschnitt
tree-group = { $name }, Abschnittsgruppe
tree-section-in = { $name }, Abschnitt, in { $place }
tree-group-in = { $name }, Abschnittsgruppe, in { $place }
name-deleted = „{ $name }“ wurde gelöscht.
name-deleted-lost = „{ $name }“ wurde gelöscht. Der neue Name „{ $typed }“ ging verloren.
name-away = „{ $name }“ ist derzeit nicht im Notizbuch. Umbenennen ist möglich, sobald der Eintrag wieder vorhanden ist.
expand-all = Alle ausklappen
collapse-all = Alle einklappen
open = Öffnen
rename = Umbenennen
rename-page = Seite umbenennen
delete = Löschen
delete-more = Löschen…
indent = Einrücken
outdent = Ausrücken
first-page-here = Erste Seite hier
top-level = Oberste Ebene
insert-image = Bild oder PDF-Datei einfügen…
select-all = Alles auswählen
paste-refused = Der Browser hat das Einfügen hier nicht erlaubt. Drücken Sie stattdessen { $keys }.
not-cut = Nicht ausgeschnitten: Der Text wurde inzwischen geändert oder geschlossen.
not-copied = Nicht kopiert: Der Text wurde inzwischen geändert oder geschlossen.
not-pasted = Nicht eingefügt: Der Text wurde inzwischen geändert oder geschlossen.
writing-settings = Schreibeinstellungen…
show-page-list = Seitenliste einblenden
hide-page-list = Seitenliste ausblenden
settings-more = Einstellungen…
delete-title = „{ $name }“ löschen?
delete-changed = Der Eintrag wurde inzwischen geändert.
delete-with-one = Ebenfalls gelöscht: { $a }.
delete-with-two = Ebenfalls gelöscht: { $a } und { $b }.
delete-with-three = Ebenfalls gelöscht: { $a }, { $b } und { $c }.
delete-forever = Dies kann nicht rückgängig gemacht werden.
section-count = { $n ->
    [one] 1 Abschnitt
   *[other] { $n } Abschnitte
  }
subpage-count = { $n ->
    [one] 1 Unterseite
   *[other] { $n } Unterseiten
  }
stroke-count = { $n ->
    [one] 1 Strich
   *[other] { $n } Striche
  }
hint-title = Notizbuch öffnen
hint-open = Öffnen Sie einen oxnote-Ordner, einen OneNote-Ordner oder .one-Dateien, oder ziehen Sie sie hierher.
hint-private = Nichts verlässt diesen Browser.
notices = Hinweise
cancel = Abbrechen
crashed = oxnote funktioniert nicht mehr. Nicht gespeicherte Änderungen gingen verloren. Die Seite muss neu geladen werden
load-again = Neu laden
load-failed = oxnote konnte nicht geladen werden.
crash-saving = Es wird noch gespeichert. Danach wird die Seite neu geladen
no-gpu = Weder WebGPU noch WebGL2 verfügbar: { $error }
cannot-draw = Dieser Browser kann keine Notizbücher darstellen: Er unterstützt weder WebGPU noch WebGL2.
ready = Bereit | { $backend }
reading-files = { $n ->
    [one] 1 Datei wird gelesen…
   *[other] { $n } Dateien werden gelesen…
  }
saving-before = { $name } wird gespeichert, bevor das andere Notizbuch geöffnet wird…
name-refused = Der Name „{ $name }“ wurde abgelehnt
no-folder = Das Notizbuch wurde nicht aus einem Ordner geöffnet, in den diese Seite schreiben darf
still-edited = Das Notizbuch wird noch bearbeitet
lose-title = Anderes Notizbuch öffnen und Änderungen verwerfen?
lose-since-opened = Alle Änderungen in „{ $name }“ seit dem Öffnen würden verloren gehen. Speichern ist nicht möglich: { $why }.
lose-since-saved = Alle Änderungen in „{ $name }“ seit dem Speichern um { $time } würden verloren gehen. Speichern ist nicht möglich: { $why }.
lose-edits = Verwerfen
stay = Bleiben
save-and-open = Speichern und öffnen
not-opened-unsaved = Nicht geöffnet: Das geöffnete Notizbuch hat ungespeicherte Änderungen ({ $why })
not-opened = Nicht geöffnet: { $error }
log-gone = Das Protokoll des Notizbuchs ist nicht mehr in seinem Ordner
opened-status = { $pages }, { $warnings }, in { NUMBER($ms) } ms geöffnet | { $backend }
opened-facts = { $pages }, { $warnings }, in { NUMBER($ms) } ms geöffnet.
opened-warnings = { $n ->
    [one] Mit 1 Warnung geöffnet
   *[other] Mit { $n } Warnungen geöffnet
  }
name-and-more = { $name } und { NUMBER($n) } weitere
insert-other-page = { $name } nicht eingefügt: Eine andere Seite wurde geöffnet
inserted = { $name } eingefügt
image-too-large = { $name }: Bild zu groß ({ NUMBER($width) } × { NUMBER($height) } Pixel, höchstens { NUMBER($max) } Megapixel)
copy-refused = Der Browser hat das Kopieren nicht erlaubt
not-in-folder = nicht im Ordner
not-downloaded-cloud = noch nicht heruntergeladen (Cloud-Platzhalter)
temporary-edits = Nur in diesem Tab
folder = Ordner
edits-paused = Bearbeitung pausiert
temporary-title = Änderungen bleiben in diesem Tab. Öffnen Sie einen beschreibbaren Ordner, um sie zu speichern.
facts-temporary = Änderungen bleiben in diesem Tab. Öffnen Sie einen beschreibbaren Ordner, um sie zu speichern.
facts-folder = Gespeichert im Ordner „{ $name }“.
facts-onenote = OneNote-Dateien sind schreibgeschützt.
taking-over = Dieser Tab übernimmt das Notizbuch und liest, was der andere geschrieben hat
folder-unreadable = Schreibgeschützt: Kein anderer Tab schreibt in dieses Notizbuch, aber der Ordner ist derzeit nicht lesbar ({ $error })
trying-again = { $why }. Neuer Versuch folgt
paused-trying = Die Bearbeitung ist pausiert, neuer Versuch folgt: { $cause }
paused = Die Bearbeitung ist pausiert
waiting-changes = { $why }. Ihre Änderungen warten auf das Speichern
tab-writes = Dieser Tab schreibt jetzt in das Notizbuch: Der andere hat es freigegeben
edit-lost = Die letzte Änderung war nicht möglich und wurde verworfen: { $error }
save-stopped = Speichern abgebrochen: Ein anderes Notizbuch wurde geöffnet
waits-log = Einige Ihrer Änderungen warten auf das Speichern: Das Protokoll mit den zugehörigen Inhalten ist derzeit nicht im Ordner
nothing-to-save = Nichts zu speichern
saved-in = In „{ $name }“ gespeichert
saved-files = { $n ->
    [one] 1 Datei gespeichert
   *[other] { $n } Dateien gespeichert
  }
saved-but-name = { $n ->
    [one] 1 Datei gespeichert, aber nicht der Name „{ $name }“: Er wurde abgelehnt
   *[other] { $n } Dateien gespeichert, aber nicht der Name „{ $name }“: Er wurde abgelehnt
  }
log-back = Das Protokoll dieses Geräts ist wieder lesbar. Die Bearbeitung geht weiter
saving-failed = Speichern fehlgeschlagen: { $why }
saving-failed-trying = Speichern fehlgeschlagen: { $why }. Neuer Versuch folgt
log-changing = Das Protokoll dieses Geräts wird laufend von anderer Seite geändert; bitte versuchen Sie es erneut
open-again = Erneut öffnen
search = Suchen
search-settings = Einstellungen durchsuchen
settings-categories = Einstellungskategorien
writing = Schreiben
about = Info
theme = Design
theme-text = Farben des Fensters. Seiten behalten ihre eigenen.
theme-auto = Auto
toolbar-position = Position der Werkzeugleiste
toolbar-position-text = Wo Stifte und Werkzeuge neben der Seite liegen.
touch = Touch
touch-text = Was ein Finger tut, während ein Werkzeug ausgewählt ist. „Auto“ zeichnet, bis ein Stift verwendet wird.
automatic = Auto
draw = Zeichnen
pressure-text = Wie stark festeres Drücken Stift- und Bleistiftstriche verbreitert.
version = Version
copy-details = Details kopieren
details-copied = Details kopiert
renderer = Grafikausgabe
not-started = Nicht gestartet
no-notebook-open = Kein Notizbuch geöffnet.
your-data = Ihre Daten
your-data-text = Notizbücher bleiben in diesem Browser und in dem Ordner, den Sie geöffnet haben. Nichts wird hochgeladen.
licenses = Lizenzen
license-line = oxnote: MIT oder Apache 2.0. Noto Sans:
close-settings = Einstellungen schließen
search-results = Suchergebnisse
no-setting = Keine Einstellung passt zu „{ $query }“.
keys-or = oder
key-alt = Alt
key-mac-alt = ⌥
key-delete = Entf
key-backspace = Rücktaste
key-space = Leertaste
key-wheel = Mausrad
key-drag = Ziehen
key-middle = Mittlere Maustaste
key-context-menu = Menütaste

# Found by the search of the settings beside the name
words-add = hinzufügen anlegen erstellen
words-add-child = hinzufügen anlegen erstellen untergeordnet
words-rename = Titel Name
words-delete = entfernen
words-save = schreiben sichern
words-undo = zurück
words-redo = erneut
words-delete-selection = entfernen radieren
words-format = Text Format Stil
words-fit = Zoom Ansicht
words-zoom = vergrößern verkleinern Ansicht
words-pan = bewegen scrollen Hand
words-sideways = horizontal waagerecht quer
words-context = Rechtsklick
words-settings = Optionen Einstellungen
words-find = finden
words-tool = Werkzeug
words-highlighter = Marker markieren
words-open = laden importieren
words-trace = Leistung Aufzeichnung
words-shortcut = Tastatur Tastenkombinationen Kürzel Taste
words-theme = System automatisch dunkel hell Modus Farbe Nacht Tag Aussehen
words-language = Sprache Deutsch Englisch
words-toolbar = Symbolleiste Werkzeuge Stiftleiste Seite Leiste Anordnung Linkshänder Rechtshänder
words-touch = Finger Hand Handballen automatisch verschieben scrollen zeichnen Tablet
words-pressure = Eingabestift Dicke Breite Empfindlichkeit Kurve
words-version = Stand Ausgabe Nummer Aktualisierung
words-renderer = Grafik Treiber Grafikkarte
words-notebook = Seiten Warnungen Ordner Speicher speichern Ort schreibgeschützt vorübergehend
words-data = Datenschutz Daten hochladen Cloud Netzwerk
words-licenses = Lizenz Schrift Urheberrecht rechtlich
