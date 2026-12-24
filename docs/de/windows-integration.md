[← README](../../README.de.md) · [English](../en/windows-integration.md) · **Deutsch**

# Windows-Integration

Alles, was Paneldeck in Windows einrichtet, gilt pro Benutzer (`HKCU`, ohne Administratorrechte) und lässt sich wieder ausschalten. Die Einstellungen stehen unter *Einstellungen → Allgemein → Windows-Integration* (nur für dich, ohne Administratorrechte).

## Tray
- **Schließen → Tray:** Das Fenster verschwindet im Tray, statt sich zu beenden (Beenden über das Tray-Menü).
- **Minimieren → Tray:** kein Taskleistenknopf, solange minimiert; ein Klick aufs Tray-Symbol holt das Fenster zurück.
- `--no-tray` startet ohne Tray-Symbol; beide Optionen verhalten sich dann für diesen Start wie bei einem normalen Fenster (siehe [Kommandozeile](command-line.md#--no-tray)).
- Weitere Fenster (Strg+Klick auf einen Reiter) bleiben offen und aktualisieren sich weiter, während das Hauptfenster im Tray ist.

## Mit Windows starten (Autostart)
Startet Paneldeck nach der Anmeldung minimiert im Tray (`"<exe>" --tray`, Run-Wert `Paneldeck` unter `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`).

**Je Instanz:** Eine Instanz, die mit `--profile` oder `--data-dir` gestartet wurde, bekommt einen eigenen Run-Wert mit ihren eigenen Parametern, sodass jede Instanz unabhängig mit Windows starten kann:

| Instanz | Run-Wert | Befehl |
|---|---|---|
| Standard | `Paneldeck` | `"<exe>" --tray` |
| `--profile arbeit` | `Paneldeck (arbeit)` | `"<exe>" --profile arbeit --tray` |
| `--data-dir D:\pd` | `Paneldeck (<hash>)` | `"<exe>" --data-dir "D:\pd" --tray` |
| beides | `Paneldeck (arbeit-<hash>)` | `"<exe>" --data-dir "D:\pd" --profile arbeit --tray` |

`<hash>` ist ein kurzer, stabiler Hash aus 8 Zeichen über den Datenordner. Schaltet eine Instanz den Autostart aus, entfernt sie nur ihren eigenen Wert.

## Explorer-Kontextmenü
*(In 3.11.0 überarbeitet.)* Rechtsklick auf einen Ordner, den leeren Hintergrund eines Ordnerfensters (auch einer Laufwerkswurzel wie `C:\`) oder eine oder mehrere Dateien: eine Gruppe **Paneldeck ▸** mit den Einträgen, die unter *Einstellungen → Allgemein → Kontextmenü* eingeschaltet sind. Jeder Eintrag hat einen eigenen Schalter; ein Eintrag erscheint nur, wenn er zur Auswahl passt, und eine Gruppe ohne passenden Eintrag ist verborgen.

| Eintrag | Für | Aufruf |
|---|---|---|
| Terminal hier öffnen | einen Ordner | `--open "%1"` (auf Wunsch ein Untermenü: Standardprofil + jedes Terminal-Profil, `--ctx terminal:<id>`) |
| Claude hier starten | einen Ordner | `--claude --open "%1"` |
| Lokaler Chat in diesem Ordner | einen Ordner | `--ctx chat` – Dialog *Neuer Chat* mit diesem Ordner als Home-Ordner |
| Ordner im Editor öffnen | einen Ordner | `--ctx editor_folder` – Ordnerbaum des [Editor-Reiters](editor.md) |
| Als Projekt hinzufügen | einen Ordner | `--ctx project` – Dialog *Neues Projekt* mit diesem Ordner als Standardordner |
| In Paneldeck öffnen | Dateien | `--edit "%1"` – Editor-Reiter (ein Aufruf je Datei) |
| Zwei Dateien vergleichen | genau zwei Dateien | `--ctx compare` – Vergleich im Editor |
| Als Eingabebild (img2img) | ein Bild | `--ctx img2img` – *Lokale KI → Bilder* |
| An einen Chat übergeben | Dateien | `--ctx to_chat` – Dialog *Neuer Chat*, die Pfade stehen im Eingabefeld |
| PDF ▸ PDF komprimieren | PDFs | `--ctx pdf_compress` – Fenster [PDF-Werkzeuge](pdf-tools.md) mit *Komprimieren* und den Dateien vorbelegt |
| PDF ▸ Bilder → PDF | JPG, JPEG, PNG, BMP, WebP | `--ctx images_to_pdf` – Fenster *PDF-Werkzeuge* mit *Bilder → PDF* |
| PDF ▸ PDF → Bilder | PDFs | `--ctx pdf_to_images` – Fenster *PDF-Werkzeuge* mit *PDF → Bilder* |
| PDF ▸ Weitere PDF-Werkzeuge … | PDFs/Bilder | `--ctx pdf_tools` – Fenster *PDF-Werkzeuge* mit den Dateien (nur JPG-/PNG-/BMP-/WebP-Bilder: *Bilder → PDF*) |
| PDF ▸ PDFs zusammenfügen | mindestens zwei PDFs | `--ctx pdf_merge` – Fenster *PDF-Werkzeuge* mit *PDFs zusammenfügen* und den Dateien in der Reihenfolge, die der Explorer übergibt (meist die Reihenfolge der Auswahl; im Fenster per Ziehen oder ↑/↓ änderbar) |

Alle Einträge sind **standardmäßig aus**, außer denen, die du vor 3.11.0 schon hattest (siehe unten). Die Befehle sind `"<exe>" [Instanz-Optionen] <aufruf> "<pfad>"`. Der Explorer startet je markierter Datei einen Prozess; Paneldeck sammelt die Aufrufe desselben Eintrags 300 ms lang (direkt nach dem eigenen Start 2,5 s) und führt sie einmal mit allen Pfaden aus. Art und Anzahl prüft Paneldeck noch einmal – ein falscher Aufruf zeigt einen Hinweis. Aufrufe verschiedener Herkunft werden nie zusammengefasst. Einen Aufruf, dessen Absender Paneldeck nicht ermitteln kann, lehnt es ab, und ein Aufruf aus einer Agenten-Sitzung (oder einem losgelösten Prozess) – auch `paneldeck --open` – öffnet nie ein Profil, das als Administrator startet oder ein eigenes Programm, eigene Argumente oder einen Startbefehl hat – dieselben Regeln wie für Agenten über MCP (`create_session`).

Die Schlüssel sind `HKCU\Software\Classes\Directory\shell\Paneldeck`, `…\Directory\Background\shell\Paneldeck` und `…\*\shell\Paneldeck` (Kaskade mit `MUIVerb`, `SubCommands`, `AppliesTo` für die Dateiarten, `MultiSelectModel`; der Wert `PaneldeckCommand` nennt die Instanz, die sie geschrieben hat). Unter Windows 11 steht die Gruppe unter *Weitere Optionen anzeigen* (Umschalt+F10).

### Windows 11: im ersten Menü (experimentell)
**Experimentell:** noch nicht auf echten Systemen getestet – am besten zuerst in einer virtuellen Maschine oder einem Testkonto ausprobieren.

Der Schalter *Im ersten Windows-11-Menü (experimentell)* (Standard aus, nur Windows 11) setzt dieselbe Gruppe **direkt ins erste Rechtsklickmenü**. Windows erlaubt das nur für einen `IExplorerCommand` aus einem Paket mit vertrauenswürdiger Signatur. Paneldeck macht das ohne kostenpflichtige Zertifikate:

- Installer und portables ZIP enthalten `paneldeck_shell.dll` (eine kleine Bibliothek ohne egui, sie liest nur die Einträge und startet `paneldeck.exe`) und das **unsignierte** Sparse-Paket `paneldeck-shell.msix` (nur Manifest und Logo; der Programmordner ist sein externer Ort). Fehlen die beiden Dateien (eigener Build), ist der Schalter ausgegraut.
- Einschalten: Paneldeck kopiert das Paket in den Datenordner (`shell\`), erzeugt **auf diesem Rechner** einen RSA-Schlüssel, stellt ein Zertifikat `CN=Paneldeck Local Shell` (nur Codesignatur) aus, signiert das Paket und **löscht den privaten Schlüssel sofort** (auch bei Fehlern). Nur das öffentliche Zertifikat kommt unter *Vertrauenswürdige Personen* deines Benutzers (`shell\paneldeck-shell.cer` bleibt als Kopie). Dann registriert `Add-AppxPackage -Path … -ExternalLocation <Programmordner>` das Paket nur für deinen Benutzer.
- Lehnt Windows ein Zertifikat ab, dem nur dein Benutzer vertraut (`0x800B01…`), fragt Windows einmal nach Administratorrechten (UAC), und `certutil -addstore TrustedPeople` vertraut ihm auf dem Rechner; *Nein* schaltet die Option wieder aus. `certutil` (wie PowerShell) startet mit absolutem Pfad aus dem Windows-Systemordner; Paneldeck schreibt `paneldeck-shell.cer` direkt vor der Frage neu, prüft und sperrt sie, bis `certutil` fertig ist, und prüft danach, dass genau dieses Zertifikat eingetragen wurde.
- Die DLL liest die Einträge bei jedem Öffnen des Menüs aus `HKCU\Software\Paneldeck\ShellMenu` (von Paneldeck aus denselben Schaltern wie das klassische Menü geschrieben) und startet Paneldeck mit **allen** markierten Pfaden in einem Aufruf. Sie läuft in einem COM-Surrogat-Prozess (`dllhost.exe`), nicht im Explorer.
- Ausschalten, *Zurücksetzen* und Deinstallieren entfernen das Paket und das Zertifikat deines Benutzers. Ein Zertifikat auf dem Rechner (nach der UAC-Abfrage) bleibt – ohne privaten Schlüssel lässt sich damit nichts signieren; bei Bedarf mit `certlm.msc` entfernen.
- Die klassische Gruppe unter *Weitere Optionen anzeigen* bleibt in jedem Fall.

*Terminal hier öffnen* auf einem WSL-Ordner (`\\wsl.localhost\<Distro>\…`) öffnet eine WSL-Sitzung dieser Distribution im passenden Linux-Pfad (siehe [WSL-Startordner](terminals.md#wsl-startordner)).

Es gibt **nur ein Kontextmenü**: Die Instanz, die zuletzt einen Eintrag einschaltet, wird von ihm gestartet. Eine andere Instanz zeigt dann auf der Einstellungsseite einen Hinweis mit diesem Befehl; schaltet man dort einen Eintrag ein, übernimmt sie das Menü. Beim Start schreibt Paneldeck nur ein Menü neu, das ihm gehört (z. B. nach einem Wechsel der Sprache oder der Profile).

**Update von 3.10 oder älter:** Beim ersten Start übernimmt Paneldeck die Einträge, die auf es zeigen – *In Paneldeck öffnen* (Ordner) wird *Terminal hier öffnen*, *Mit Claude in Paneldeck starten* wird *Claude hier starten*, *In Paneldeck-Editor öffnen* wird *In Paneldeck öffnen* – und entfernt die alten Schlüssel (`PaneldeckClaude`, `PaneldeckEdit`). Einträge eines anderen Paneldeck bleiben unberührt. Agenten (MCP) können das Kontextmenü nie ändern.

<!-- screenshot-manual: Explorer-Kontextmenü eines Ordners mit der Gruppe „Paneldeck ▸“ -->

## Als Standardprogramm
*(Seit 3.15.0, standardmäßig aus.)* Paneldeck kann sich für Text- und Codedateien unter *Öffnen mit* und in den Standard-Apps eintragen: siehe [Editor → Als Standardprogramm](editor.md#als-standardprogramm). Das Kontextmenü oben ist davon unabhängig.

## Status in den Einstellungen
Für den Autostart zeigt *Einstellungen → Allgemein → Windows-Integration*, ob der Eintrag **aus** ist, **an** (genau mit dem Befehl dieser Instanz) oder auf ein **anderes Paneldeck** zeigt (eine andere `.exe` oder eine andere Instanz).

Enthält der Pfad von `paneldeck.exe` ein `%`, kann Paneldeck diese Befehle nicht sicher schreiben und lehnt sie mit einer Meldung ab.

## Installer und Deinstallation
- Der Installer bietet Desktop-Verknüpfung, Autostart und Kontextmenü (Gruppe *Paneldeck ▸* mit *Terminal hier öffnen* und *Claude hier starten*) nur für die **Standardinstanz** an. Ein stilles Update (auch das [Selbst-Update](updates.md)) behält deine Wahl: Eine gelöschte Desktop-Verknüpfung oder ein abgeschaltetes Kontextmenü kommen nicht zurück. Verwaltet Paneldeck das Menü schon (3.11.0 oder neuer), lässt der Installer es so, wie es in Paneldeck eingestellt ist.
- Die Deinstallation entfernt die Standard-Einträge, die ganze Gruppe des Kontextmenüs (auch die Einträge bis 3.10), die Autostart-Werte `Paneldeck (…)` von Profil-Instanzen, die auf das installierte Programm zeigen, die Dateitypen aus [Als Standardprogramm](editor.md#als-standardprogramm), die Claude-Code-Hooks und die MCP-Registrierungen dieses Paneldeck (siehe [Agenten-Schnittstelle](agent-interface.md#deinstallieren)). Fremde Einträge bleiben unberührt. Sie entfernt auch den mitgelieferten Konsolen-Host (`conpty.dll`, `OpenConsole.exe`) und fragt, ob der Datenordner gelöscht werden soll.

## Sprache
Die Beschriftungen des Kontextmenüs stehen in der gespeicherten Sprache der Instanz, die es geschrieben hat (Englisch oder Deutsch; `--lang` ändert sie nicht).
