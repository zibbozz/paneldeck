[← README](../../README.de.md) · [English](../en/pdf-tools.md) · **Deutsch**

# PDF-Werkzeuge

Das Fenster **PDF-Werkzeuge** wandelt um, fügt zusammen, komprimiert, schützt, vergleicht, erkennt Text, schwärzt und signiert PDFs digital – eine Datei oder viele auf einmal. Geöffnet wird es im Reiter Editor: Menü *Werkzeuge → PDF-Werkzeuge …* – oder gleich mit einem Werkzeug: *Werkzeuge → PDF: Komprimieren …* usw. Die Befehlspalette hat dieselben Einträge (`PDF: …`). Aus dem Explorer bzw. Dateimanager: Die Kontextmenü-Gruppe *Paneldeck ▸ PDF ▸* öffnet das Fenster mit Werkzeug und markierten Dateien vorbelegt – die Einträge schaltest du unter *Einstellungen → Allgemein → Kontextmenü* ein ([Windows-Integration](windows-integration.md)). Der Lauf startet immer erst mit deinem Klick auf **Start**. *(Seit 3.11.0.)*

Links steht die Werkzeugliste mit Suchfeld. Rechts: die Dateien, die Optionen des Werkzeugs, die Ausgabe und **Start**. Darunter zeigt eine Zeile je Datei das Ergebnis, die geschriebenen Dateien (Klick = im Ordner zeigen) und Hinweise.

Mehrere Dateien sind ein **Stapel**: Jede Datei wird für sich bearbeitet, eine fehlerhafte hält die anderen nicht auf, und der Bericht sagt, welche fehlgeschlagen sind und warum.

Die **Dateiliste** behält die gewählte Reihenfolge: eine Zeile am Griff (die drei Striche links) ziehen oder ↑/↓ verwenden; ✕ entfernt eine Datei. Die Reihenfolge zählt bei *PDFs zusammenfügen* und *Bilder → PDF* (ein PDF).

## Werkzeuge

| Werkzeug | Was es tut |
|---|---|
| Bilder → PDF | JPG, PNG, BMP, WebP in ein PDF (oder je Bild eins). Seite = Bildgröße (aus den dpi der Datei, sonst die eingestellten dpi) oder ein Papierformat (A3, A4, A5, Letter, Legal) mit Rand und Ausrichtung (automatisch, hoch, quer). JPEG wird unverändert eingebettet, andere Bilder verlustfrei, Transparenz bleibt. Die EXIF-Drehung von Fotos wird berücksichtigt. |
| Text/Markdown → PDF | `.md` als Markdown (Überschriften, fett/kursiv/Code, Listen und Aufgabenlisten, Codeblöcke, Zitate, Tabellen, Trennlinien, Links – nur `http`, `https` und `mailto` werden anklickbar), andere Dateien als Klartext (ein Seitenvorschub beginnt eine neue Seite). Papierformat, quer, Rand, Schriftgröße, Seitenzahlen. Der Text ist durchsuchbar; die Schriften (Ubuntu Light, Hack) werden als Teilmenge eingebettet. Zeichen, die den Schriften fehlen, erscheinen als `?` und werden im Bericht gezählt. |
| PDF → Text | Die Textebene als `.txt`, wahlweise mit Trennzeile je Seite und für einen Seitenbereich. Scans haben keine Textebene – vorher OCR verwenden. |
| PDF → Markdown | Wie PDF → Text, dazu eine Heuristik: größere Schriftgrößen werden Überschriften (bis vier Ebenen), Aufzählungszeichen und Nummern Listen, getrennte Wörter am Zeilenende werden zusammengefügt. |
| PDF → Bilder | Jede Seite (oder ein Seitenbereich) als PNG oder JPEG mit 72–600 dpi. Sehr große Seiten bekommen eine kleinere Auflösung, damit ein Bild unter 120 Megapixeln bleibt. Braucht PDFium. |
| Bilder herausziehen | Eingebettete Bilder als Dateien: JPEG und JPEG 2000 unverändert, alles andere als PNG. Bilder, die Paneldeck nicht entschlüsseln kann (z. B. CCITT, JBIG2), werden als übersprungen gezählt. |
| PDFs zusammenfügen | Zwei oder mehr PDFs zu **einer neuen PDF**, in der Reihenfolge der Dateiliste; dieselbe Datei darf mehrfach vorkommen (z. B. ein Deckblatt vorne und hinten). *Lesezeichen je Datei* (Standard an): ein Lesezeichen mit dem Dateinamen, das zur ersten Seite der Datei springt, die eigenen Lesezeichen der Datei darunter; aus: die vorhandenen Lesezeichen hintereinander. Benannte Sprungziele werden je Datei aufgelöst, damit Links und Lesezeichen auf die richtige Seite zeigen. Formularfelder, deren Name schon in einer früheren Datei vorkommt, werden umbenannt (`name_2`, …) – in einem PDF teilen sich gleichnamige Felder sonst einen Wert. Passwortgeschützte PDFs oder solche mit Rechte-Sperre vorher entsperren; sie und defekte Dateien werden je Datei gemeldet, und dann wird **nichts** geschrieben. Digitale Signaturen der Eingaben gelten im Ergebnis nicht mehr (der Bericht sagt das; die Originale bleiben gültig). Nicht übernommen werden Tags (Struktur für Barrierefreiheit), Dateianhänge, Seitenbeschriftungen, die Ebenen-Liste (alle Ebenen bleiben sichtbar), Dokument-Skripte und Startaktionen – der Bericht nennt, was vorhanden war. Ergebnis ist `<erste Datei>-zusammengefügt.pdf` neben der ersten Datei (oder im Zielordner), nie überschrieben. |
| Komprimieren | *Verlustfrei*: ungenutzte Objekte entfernen, Ströme komprimieren, gleiche Ströme zusammenlegen. *Bildschirm* (96 dpi), *Standard* (150 dpi), *Druck* (300 dpi): zusätzlich werden Farb- und Graustufenbilder, die mehr Pixel haben als für ihre Größe auf der Seite nötig, verkleinert und als JPEG gespeichert – nur wenn sie dadurch kleiner werden. Wird die ganze Datei nicht kleiner, entsteht keine Datei und der Bericht sagt das. |
| Schützen | AES-256 (PDF 2.0 / ab Acrobat X). *Öffnen-Passwort*: nötig zum Öffnen. *Besitzer-Passwort*: nötig, um die Rechte zu ändern; ohne wird ein zufälliges verwendet. Ohne Öffnen-Passwort öffnet sich die Datei frei, es gelten nur die Rechte – die sind nur ein Hinweis, viele Reader ignorieren sie. Eine schon geschützte Datei lässt sich nicht erneut schützen: erst entsperren. |
| Entsperren | Entfernt den Schutz, wenn du ein Passwort kennst. Eine Datei mit reiner Rechte-Sperre (öffnet ohne Passwort) braucht das **Besitzer-Passwort**. |
| Vergleichen | Genau zwei PDFs. *Text*: eine `.diff`-Datei (Unified-Format, mit einer Markierungszeile je Seite) und die geänderten Seiten im Bericht. *Optisch*: je geänderter Seite ein Bild mit den Unterschieden – rot = nur in der ersten Datei, grün = nur in der zweiten, orange = geändert (braucht PDFium). |
| Texterkennung (OCR) | Fügt eine unsichtbare Textebene hinzu, damit das PDF durchsuchbar und kopierbar wird; wahlweise zusätzlich eine `.txt` oder `.md` mit dem erkannten Text. Seiten mit Text werden übersprungen, außer *Auch Seiten mit Text neu erkennen* ist an. Gescannte Seiten (ein Bild über die Seite) werden direkt gelesen; andere Seiten muss PDFium erst zeichnen. |
| Werkzeugkette | Komprimieren → OCR → Schützen in einem Lauf, eine Ausgabedatei. Schützen kommt immer zuletzt. Die gewählten Schritte und Optionen lassen sich als **Vorlage** speichern (Name + *Als Vorlage speichern*; *Laden …* und *Löschen* an derselben Stelle). Vorlagen liegen in `pdf-chains.json` im Datenordner; **Passwörter werden nie gespeichert** – beim *Schützen* merkt sich eine Vorlage nur die Rechte, die Passwörter werden bei jedem Lauf abgefragt. |
| Schwärzen | Entfernt Inhalte aus **einem** PDF wirklich: Suchbegriffe, reguläre Ausdrücke, Muster (E-Mail, IBAN, …) oder ganze Seiten, Vorschau zum Abhaken, betroffene Seiten werden zum Bild, alles Versteckte fällt weg. Siehe [Schwärzen und digitale Signatur](pdf-redact-sign.md#schwärzen). |
| Digital signieren (Zertifikat) | PAdES-Signatur mit einer `.pfx`/`.p12`-Datei oder (Windows) einem Zertifikat aus dem Zertifikatspeicher / von der Smartcard; unsichtbar, als Kasten in einer Ecke oder in einem vorhandenen Signaturfeld. Offline, ohne Zeitstempel. Siehe [Digitale Signatur](pdf-redact-sign.md#digitale-signatur). |
| Signaturen prüfen | Prüft vorhandene digitale Signaturen offline (ohne Sperrstatus) und verwaltet die eigene Vertrauensliste `pdf-trust`. Schreibt keine Dateien. Siehe [Signaturen prüfen](pdf-redact-sign.md#signaturen-prüfen). |

## Ausgabe

- **Neben der Quelle** (Standard) oder in einem **Zielordner**.
- An den Dateinamen kommt ein **Anhang** (Standard je Werkzeug, z. B. `-komprimiert`). Umgewandelte Dateien behalten den Namen mit neuer Endung (`bericht.md` → `bericht.pdf`); Seiten und Bilder bekommen `-p1`, `-p2` …
- Paneldeck **überschreibt nie** eine vorhandene Datei oder die Quelle, sondern wählt `name (2).pdf`. Nur mit Haken bei *Vorhandene Dateien überschreiben (auch die Quelle!)* werden Dateien ersetzt – geschrieben wird erst in eine temporäre Datei, die dann getauscht wird. *PDFs zusammenfügen*, *Schwärzen* und *Digital signieren* haben diese Option nicht: ihr Ergebnis ist immer eine neue Datei.

## Passwörter

- Das Feld *Passwort der Eingabe* öffnet geschützte PDFs für jedes Werkzeug (Komprimieren, Umwandeln, OCR …). Ein Ergebnis aus einem passwortgeschützten PDF ist **nicht mehr geschützt** – der Bericht sagt das; mit der Werkzeugkette und *Schützen* lässt es sich wieder schützen.
- Eine Datei mit reiner Rechte-Sperre (öffnet ohne Passwort) wird von Komprimieren, OCR und der Kette nur mit dem Besitzer-Passwort verändert.
- Passwörter stehen nur in den Eingabefeldern und im laufenden Auftrag. Die Felder werden beim Start geleert; Paneldeck speichert oder protokolliert nie ein Passwort, und es steht nicht in der Befehlszeile des Helferprozesses.

## OCR-Engine

- **ocrs** (eingebaut, reines Rust) braucht zwei Modelldateien (zusammen etwa 12 MB, Lizenz CC-BY-SA 4.0). Paneldeck lädt sie erst nach Klick auf *Modelle laden* in den OCR-Optionen – von `huggingface.co/robertknight/ocrs` in einem festen Stand –, prüft Größe und SHA-256 und legt sie im Modellordner unter `ocr` ab (Standard `paneldeck-data\models\ocr`). Vor jeder Nutzung werden sie erneut geprüft; eine veränderte Datei wird nie geladen. ocrs erkennt lateinische Schrift (Englisch am besten).
- **Tesseract** wird verwendet, wenn es installiert ist (gesucht in `PATH`, `C:\Program Files\Tesseract-OCR`, `%LOCALAPPDATA%\Programs\Tesseract-OCR`, `/usr/bin`, `/opt/homebrew/bin` …). Sprachen sind die Kürzel von Tesseract, mit `+` verbunden (z. B. `deu+eng`); die Sprachdaten müssen mit Tesseract installiert sein.
- *Automatisch* nimmt ocrs, wenn die Modelle da sind, sonst Tesseract. Ohne beides meldet OCR je Datei einen Fehler. Ohne Klick wird nichts heruntergeladen.

## PDFium

*PDF → Bilder*, der optische Vergleich und OCR von Seiten, die keine reinen Scans sind, zeichnen Seiten mit PDFium (dieselbe Bibliothek wie die PDF-Ansicht). Sie wird mit Paneldeck geliefert und genauso geladen: nur aus dem Programmordner und nur, wenn ihr SHA-256 zum in Paneldeck eingebauten Wert passt. Ohne sie (oder mit einer nicht passenden Datei) melden diese Werkzeuge je Datei einen Fehler; die anderen Werkzeuge gehen ohne.

## Sicherheit

PDFs von außen gelten als feindliche Eingabe:

- Die Arbeit läuft in einem eigenen Helferprozess (`paneldeck --pdf-tools-worker`, intern). Lässt eine Datei ihn abstürzen oder hängen, scheitert nur dieser Auftrag; *Abbrechen* und Schließen des Fensters beenden ihn.
- Der Helfer hat eine **Speichergrenze**: der halbe Arbeitsspeicher, mindestens 2 GB, höchstens 8 GB (Windows: ein Job-Objekt, das den Helfer auch beendet, wenn Paneldeck endet; Linux: `RLIMIT_DATA`; macOS: nur die Grenzen unten). Braucht eine Datei mehr, scheitert sie mit „Der Helferprozess wurde unerwartet beendet“.
- Grenzen: Dateien bis 512 MiB, bis 10 000 Seiten, entpackte Ströme bis 256 MiB, Bilder bis 120 Megapixel, Textausgabe bis 32 MiB, verschachtelte Formulare bis 8 Ebenen.
- JavaScript, Formular-Aktionen und eingebettete Dateien eines PDFs werden nie ausgeführt oder geöffnet.

## Agenten (MCP)

Mit der Stufe **Steuern** (Bereich *Allgemein*) können Agenten die PDF-Werkzeuge über das MCP-Werkzeug `pdf_tool` starten: Bilder/Text → PDF, PDF → Text/Markdown/Bilder, Bilder herausziehen, Komprimieren, Vergleichen, OCR und Zusammenfügen – auf bis zu 50 Dateien je Aufruf; der Aufruf wartet auf das Ergebnis (`timeout_seconds`, Standard 600). Die Regeln:

- Ergebnisse sind immer **neue Dateien** neben der Quelle (mit dem Anhang des Werkzeugs bzw. `name (2).pdf`, wenn der Name schon existiert; *merge* neben der ersten Datei); nichts wird überschrieben, einen Zielordner gibt es nicht.
- **Nie** Schützen, Entsperren, Schwärzen oder Signieren und **nie Passwörter** – passwortgeschützte PDFs scheitern.
- Nur Dateien mit zum Werkzeug passender Endung (Bilder, `.txt`/`.md`/… oder `.pdf`). Dateien im Datenordner von Paneldeck, in gesperrten Projekten und in Projekten, die der Agent nur lesen darf, werden abgelehnt.
- Nur **lokale** Dateien, mit denselben Regeln wie `editor_open`: nie Netzwerk- oder UNC-Pfade (`\\server\freigabe`, `\\wsl.localhost\…`, verbundene Netzlaufwerke), Gerätepfade (`\\.\…`, `\\?\…`, `CON`, `NUL` …, `/dev`, `/proc`) oder Datenströme (`datei.pdf:strom`) – `forbidden` bzw. `bad_args`. Der Pfad wird erst als Text geprüft, bevor auf eine Datei zugegriffen wird, und nach dem Auflösen noch einmal (ein Link auf eine Freigabe wird abgelehnt).
- In **Chats** folgt `pdf_tool` den Datei-Regeln des Chats: nur Dateien im Projektordner und in den Zusatzordnern des Chats, nie gesperrte Pfade (`.ssh`, Datenordner von Paneldeck …), keine Ergebnisse neben einer Quelle in `.git` oder im Programmordner, und eine sensible Datei (z. B. `secrets.txt`) erst nach deiner Freigabe – wie bei `read_file`, auch ohne *Vor Schreib-Aktionen nachfragen*.
- Jeder Aufruf steht im Aufrufprotokoll (*Einstellungen → Agenten*) mit Werkzeug, Zahl der Dateien und ihren Namen (ohne Ordner). Für Chats mit lokalen Modellen ist das Werkzeug standardmäßig aus und je Modell anhakbar.

Siehe [Agenten-Schnittstelle](agent-interface.md#pdf-werkzeuge).
