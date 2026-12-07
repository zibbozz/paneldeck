[← README](../../README.de.md) · [English](../en/pdf-redact-sign.md) · **Deutsch**

# PDF: Schwärzen und digitale Signatur

Teil der PDF-Werkzeuge (#524, 3.11.0). Beides läuft offline und schreibt immer eine **neue Datei**; das Original wird nie verändert. Agenten dürfen nie schwärzen oder signieren (auch nicht mit Stufe *Steuern*).

## Schwärzen

Schwärzen entfernt den Inhalt wirklich – ein schwarzer Kasten über Text reicht nicht, der Text stünde weiter in der Datei. Paneldeck erzeugt deshalb jede Seite mit Schwärzung als **Bild** neu.

**Was geschwärzt wird**

- Rechteck aufziehen oder Text auswählen;
- Suchbegriff oder regulärer Ausdruck (ganze Wörter / Groß-/Kleinschreibung wählbar);
- fertige Muster: E-Mail, IBAN (mit Prüfsumme), Telefonnummer, Datum, Steuer-ID (mit Prüfziffer).

Alle Treffer erscheinen vorher in einer Vorschauliste zum Abhaken.

**Was passiert**

| Teil | Ergebnis |
|---|---|
| Seiten mit Schwärzung | mit 300 dpi gerastert (150–600 einstellbar; sehr große Seiten automatisch geringer), die schwarzen Flächen werden in die Bildpunkte gebrannt. Optional: unsichtbare OCR-Textebene ohne die geschwärzten Wörter. |
| Übrige Seiten | bleiben Text/Vektor, werden aber bereinigt: versteckte Ebenen, ungenutzte Schriften/Bilder, Eigenschaften von markiertem Inhalt (ActualText/Alt), JPEG-Metadaten (EXIF/XMP/IPTC/Kommentare) fallen weg; Formularfelder werden flach. Was sich nicht sicher bereinigen lässt (Inline-Bilder, unbekannte Filter, JPEG 2000, unklare Ebenen-Regeln), wird ebenfalls als Bild gerastert. |
| Ganze Datei | komplett neu geschrieben (nie inkrementell): ohne Dokumentinfo, XMP-Metadaten, Anmerkungen, Formularfelder, Signaturen, Anhänge, JavaScript/Aktionen, Strukturbaum, Ebenen, Seitenbeschriftungen und alte Stände; neue Datei-ID. |
| Lesezeichen | nur die in der Prüfliste angehakten; Lesezeichen mit geschwärztem Begriff im Titel sind markiert. |

**Selbstprüfung vor dem Speichern.** Das Ergebnis wird nach den geschwärzten Begriffen durchsucht – Rohdatei, jeder dekodierte Strom, alle Strings, Textoperatoren und der extrahierte Text jeder Seite – und nach verbotenen Strukturen (zweiter Stand, Dokumentinfo, Metadaten, Anhänge, JavaScript …). Ein Fund außerhalb der als Text übernommenen Seiten bricht ab: Es wird nichts geschrieben. Begriffe, die auf als Text übernommenen Seiten (dort ist nichts markiert) noch stehen, kommen als Warnung.

Die Ausgabe heißt `<name>-geschwärzt.pdf` (englische Oberfläche: `<name>-redacted.pdf`) und liegt neben dem Original; eine vorhandene Datei wird nie überschrieben (`-2`, `-3` …). Bei passwortgeschützten PDFs fragt Paneldeck nach dem Passwort; es wird nicht gespeichert.

## Digitale Signatur

Signaturen nach **PAdES B-B** (`ETSI.CAdES.detached`), ohne Zeitstempel – Paneldeck spricht mit keinem Server.

**Schlüssel und Zertifikat**

- `.pfx`/`.p12`-Datei (alle Plattformen). Das Passwort dient nur zum Öffnen der Datei; es wird nie gespeichert oder protokolliert.
- Windows: Zertifikatsspeicher des Benutzers (*Eigene Zertifikate*) inklusive Smartcards. Der private Schlüssel bleibt in Windows; nach der PIN fragt Windows bzw. der Kartentreiber. Der Speicher wird nur lesend geöffnet. Angeboten werden nur Zertifikate, die signieren dürfen (Schlüsselverwendung *Digitale Signatur* oder *Nichtabstreitbarkeit*).
- Unterstützte Schlüssel: RSA, ECDSA P-256 und P-384.

**Aussehen**

- sichtbar: Kasten mit Name, Datum, Grund, Ort und optionalem Bild (PNG/JPEG), per Ziehen platziert; oder in ein vorhandenes leeres Signaturfeld des Dokuments;
- unsichtbar.

Die Signatur wird an eine Kopie `<name>-signiert.pdf` (englisch: `<name>-signed.pdf`) angehängt; vorhandene Signaturen bleiben gültig.

**Signaturen prüfen** (beim Öffnen eines signierten PDFs) liest nur: Unversehrtheit des signierten Bereichs, CMS-Signatur und Zertifikatskette gegen die Stammzertifikate des Systems plus eine eigene Vertrauensliste (Zertifikatsdateien `.cer`/`.crt`/`.der`/`.pem`). Ergebnis: *gültig*, *gültig, aber nicht vertrauenswürdig* (z. B. selbst signiert), *ungültig*, *nicht prüfbar*; dazu „nach dem Signieren geändert“. **Der Sperrstatus wird nicht geprüft** (das bräuchte Internet) – Paneldeck sagt das immer dazu. Die angezeigte Signierzeit ist die vom Unterzeichner behauptete Zeit (kein Zeitstempel).
