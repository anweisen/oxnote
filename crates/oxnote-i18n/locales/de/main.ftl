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
