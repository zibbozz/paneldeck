[← README](../../README.de.md) · [English](../en/pdf-redact-sign.md) · **Deutsch**

# PDF: Schwärzen und digitale Signatur

Teil der [PDF-Werkzeuge](pdf-tools.md) (#524, 3.11.0): die Werkzeuge **Schwärzen**, **Digital signieren (Zertifikat)** und **Signaturen prüfen** im Fenster *PDF-Werkzeuge* (Editor-Menü *Werkzeuge → PDF-Werkzeuge …* oder direkt *Werkzeuge → PDF: Schwärzen …* usw.; dieselben Einträge stehen in der Befehlspalette). Wie alle PDF-Werkzeuge laufen sie in einem eigenen Helferprozess mit Speichergrenze, *Abbrechen* beendet ihn. Alles läuft offline. Ergebnis ist immer eine **neue Datei**; das Original wird nie verändert und nichts überschrieben (den Haken *Vorhandene Dateien überschreiben* gibt es bei diesen Werkzeugen nicht). Agenten dürfen nie schwärzen oder signieren (auch nicht mit Stufe *Steuern*).

## Schwärzen

Schwärzen entfernt Inhalte wirklich – ein schwarzer Kasten über dem Text reicht nicht, denn der Text stünde weiter in der Datei. Paneldeck erzeugt darum jede Seite mit einer Schwärzung als **Bild** neu. Geschwärzt wird immer **genau ein PDF**.

**1. Finden, was weg soll**

- Suchbegriffe (je Zeile einer; *Groß/klein beachten*, *Nur ganze Wörter*);
- ein regulärer Ausdruck;
- fertige Muster: E-Mail-Adressen, IBAN (mit Prüfsumme), Telefonnummern, Datumsangaben, Steuer-ID (mit Prüfziffer);
- *Ganze Seiten schwärzen* (z. B. `2,4-5`).

*Suchen (Vorschau)* sucht auf allen Seiten (braucht PDFium) und verändert nichts. Jeder Treffer steht mit Seite in der Liste und ist **abgehakt**; was bleiben soll, abwählen (*Alle* / *Keine*). Bleibt derselbe Text an anderer Stelle abgewählt, nennt eine Warnung diese Seiten. Scans ohne Textebene finden nichts – erst mit OCR durchsuchbar machen. Mehr als 2000 Treffer werden abgeschnitten (Suche enger fassen). Von Hand gezogene Rechtecke und das Schwärzen einer Textauswahl gibt es noch nicht.

**Lesezeichen.** Die Vorschau listet auch die Lesezeichen zum Behalten; solche, deren Titel einen gefundenen Begriff enthält, sind mit ⚠ markiert und abgewählt.

**2. Schwärzen**

| Teil | Ergebnis |
|---|---|
| Seiten mit Schwärzung | mit 300 dpi gerastert (150–600 einstellbar; sehr große Seiten automatisch niedriger), die schwarzen Flächen werden in die Bildpunkte gebrannt. Optional *Textebene per OCR*: unsichtbare Textebene ohne die geschwärzten Wörter (Engine und Modelle wie beim Werkzeug *Texterkennung (OCR)*). |
| Übrige Seiten | bleiben Text/Vektor, werden aber bereinigt: versteckte Ebenen, ungenutzte Schriften/Bilder, Eigenschaften markierter Inhalte (ActualText/Alt), JPEG-Metadaten (EXIF/XMP/IPTC/Kommentare) fallen weg; Formularfelder werden flach übernommen. Was sich nicht sicher bereinigen lässt (Inline-Bilder, unbekannte Filter, JPEG 2000, unklare Ebenen-Regeln), wird ebenfalls gerastert. |
| Ganze Datei | komplett neu geschrieben (nie inkrementell): kein Info-Verzeichnis, keine XMP-Metadaten, keine Anmerkungen, Formularfelder, Signaturen, Anhänge, JavaScript/Aktionen, Strukturbaum, Ebenen, Seitenbeschriftungen oder alten Stände; neue Datei-ID. |
| Lesezeichen | nur die in der Vorschau abgehakten. |

**Selbstprüfung vor dem Speichern.** Das Ergebnis wird nach den geschwärzten Begriffen durchsucht – Rohdatei, jeder dekodierte Strom, alle Zeichenketten, Textoperatoren und der extrahierte Text jeder Seite – und nach verbotenen Strukturen (zweiter Stand, Info-Verzeichnis, Metadaten, Anhänge, JavaScript …). Ein Fund außerhalb der als Text übernommenen Seiten bricht ab: Es wird nichts geschrieben. Begriffe, die auf als Text übernommenen Seiten noch stehen (dort nicht markiert), meldet der Bericht als Warnung ⚠.

Die Ausgabe heißt `<name>-geschwärzt.pdf` (englische Oberfläche: `<name>-redacted.pdf`, der Anhang ist änderbar) und liegt neben dem Original oder im Zielordner; gibt es den Namen schon, `<name>-geschwärzt (2).pdf` usw. Passwortgeschützte PDFs brauchen das Passwort im Feld *Passwort der Eingabe*; es gilt nur für den laufenden Auftrag.

## Digitale Signatur

Das Werkzeug **Digital signieren (Zertifikat)** erzeugt eine digitale Signatur nach **PAdES B-B** (`ETSI.CAdES.detached`), ohne Zeitstempel – Paneldeck spricht mit keinem Server. Das ist **nicht** das Unterschriftsbild des PDF-Editors (Werkzeug *Unterschrift* in einem geöffneten PDF): Das ist nur ein Bild auf der Seite, ohne Zertifikat.

**Schlüssel und Zertifikat**

- eine `.pfx`/`.p12`-Datei (alle Plattformen). Das Passwort öffnet nur die Datei im Helferprozess; es wird nie gespeichert oder protokolliert.
- Windows: der Zertifikatspeicher des Benutzers (*Eigene Zertifikate*), auch Smartcards. Der private Schlüssel bleibt in Windows; die PIN fragt Windows bzw. der Kartentreiber ab. Der Speicher wird nur lesend geöffnet. Aufgelistet werden nur Zertifikate mit privatem Schlüssel, die signieren dürfen (Schlüsselverwendung *Digitale Signatur* oder *Nichtabstreitbarkeit*); ⟳ liest die Liste neu ein (z. B. nach dem Einstecken einer Karte).
- Unterstützte Schlüssel: RSA, ECDSA P-256 und P-384.

**Aussehen**

- *Unsichtbar*;
- *Kasten auf der Seite*: auf der letzten oder einer gewählten Seite in einer Ecke (unten rechts/links, oben rechts/links, 10 mm vom Rand, Größe in mm), mit *Name im Kasten* (Standard: aus dem Zertifikat), Datum (Uhr dieses Rechners), Grund, Ort und optional einem Bild (PNG/JPEG);
- *Vorhandenes Signaturfeld*: *Felder lesen* listet die leeren Signaturfelder des PDFs (nur solange das PDF noch keine Signatur hat und nur bei genau einer Datei).

Mehrere PDFs lassen sich in einem Lauf signieren (unsichtbar oder mit Kasten). Die Signatur wird an eine Kopie angehängt, `<name>-signiert.pdf` (englisch: `<name>-signed.pdf`); vorhandene Signaturen bleiben gültig. Verschlüsselte PDFs erst entsperren.

## Signaturen prüfen

Das Werkzeug **Signaturen prüfen** liest die Dateien nur (auch mehrere): Unversehrtheit des signierten Bereichs, die CMS-Signatur und die Zertifikatskette. **Vertrauenswürdig nur, wenn das Zertifikat (oder eine Stammstelle der Kette) in deiner Vertrauensliste steht** – die Stammzertifikate des Systems (Windows-Zertifikatspeicher, ca-certificates, Schlüsselbund) liest Paneldeck dafür nicht; auch eine Signatur einer öffentlichen Zertifizierungsstelle gilt erst als vertrauenswürdig, wenn du deren Stammzertifikat in die Liste aufnimmst. Ergebnis je Signatur: *gültig*, *gültig, Aussteller nicht vertrauenswürdig* (z. B. selbst signiert), *ungültig*, *nicht prüfbar*; dazu „nach dem Signieren geändert“, der Vertrauensanker und Hinweise. **Der Sperrstatus wird nicht geprüft** (das bräuchte Internet) – Paneldeck sagt das immer dazu. Die angezeigte Signierzeit ist die vom Unterzeichner behauptete (kein Zeitstempel).

### Eigene Vertrauensliste (`pdf-trust`)

Zertifikate, denen du selbst vertraust, sind Dateien im Ordner `pdf-trust` im [Datenordner](data-and-backups.md) – nur für Paneldeck, mit dem Datenordner portabel und in seinen Sicherungen enthalten. Windows-Zertifikatspeicher werden für diese Liste **weder gelesen noch geändert**.

- *Diesem Zertifikat vertrauen* neben einer geprüften Signatur legt das Stammzertifikat ihrer Kette (bzw. das selbst signierte Zertifikat) als `<SHA-256>.cer` in die Liste. Nur tun, wenn du weißt, wem es gehört – der Hover-Text zeigt den Fingerabdruck zum Vergleichen. Danach wird neu geprüft.
- *Aus Vertrauensliste entfernen* nimmt es wieder heraus.
- Unter *Vertrauensliste*: alle vertrauten Zertifikate, *Zertifikat hinzufügen …* (`.cer`, `.crt`, `.der`, `.pem`, auch mehrere in einer PEM-Datei), *Entfernen* und *Ordner zeigen*. Steckt das Stammzertifikat nicht in der Signatur, seine Datei hier hinzufügen.
- Zertifikatsdateien darfst du auch selbst in den Ordner kopieren. Paneldeck liest `.cer`/`.crt`/`.der`/`.pem` direkt im Ordner (keine Unterordner, keine Verknüpfungen, höchstens 1000 Dateien bis je 1 MB) und löscht nur Dateien, die genau dieses eine Zertifikat enthalten; eine Sammeldatei mit mehreren Zertifikaten bleibt unberührt.

## Agenten

Schwärzen, Signieren, ihre Vorschau und *Signaturen prüfen* gibt es über die Agenten-Schnittstelle nie: `pdf_tool` lehnt `redact` und `sign` mit `forbidden` ab (siehe [PDF-Werkzeuge → Agenten](pdf-tools.md#agenten-mcp)).
