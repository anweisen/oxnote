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
touch-draw = Touch: Zeichnen
touch-pan = Touch: Verschieben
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
sync-alert = Synchronisierungsproblem
sync-lost-edits = Änderungen verloren
sync-label = Synchronisierung: { $status }
sync-read-only = Synchronisierung: schreibgeschützt
sync-import = Dieses Notizbuch wurde aus OneNote importiert und wird nicht synchronisiert.
no-notebook = Kein Notizbuch
no-pages = Dieses Notizbuch enthält keine Seiten.
loading = Wird geladen...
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

shortcuts = Tastenkombinationen
general = Allgemein
tools = Werkzeuge
tool-keys-hint = Tippen wechselt das Werkzeug, Halten verwendet es nur kurz.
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
