[← README](../../README.de.md) · [English](../en/macos.md) · **Deutsch**

# macOS (experimentell)

Ab 2.5.0 läuft Paneldeck unter macOS 12 (Monterey) oder neuer, auf Macs mit Apple Silicon und Intel (eine Universal-App). **Die macOS-Version ist experimentell:** Sie wird von GitHub Actions unter macOS automatisch gebaut und getestet, aber noch nicht täglich auf einem echten Mac benutzt. Bitte alles, was nicht funktioniert, als [Issue](https://github.com/zibbozz/paneldeck/issues) melden. Die Seite *Info* in den Einstellungen weist ebenfalls darauf hin.

## Installieren
Jedes Release auf [GitHub Releases](https://github.com/zibbozz/paneldeck/releases) hat zwei macOS-Dateien, von GitHub Actions aus dem getaggten Quelltext gebaut, dazu `SHA256SUMS.txt`:

| Datei | Inhalt |
|---|---|
| `Paneldeck-<version>-macos-universal.dmg` | Disk-Image: `Paneldeck.app` auf *Programme* (Applications) ziehen |
| `paneldeck-<version>-macos-universal.zip` | `Paneldeck.app` als ZIP (entpacken, nach *Programme* verschieben) – auch das, was das Selbst-Update lädt |

Einen Download vor dem Öffnen selbst prüfen: `shasum -a 256 -c --ignore-missing SHA256SUMS.txt`.

### Die App ist nicht signiert – das erste Öffnen
Paneldeck hat keine Apple-Developer-ID (die kostet Geld; das Projekt bleibt kostenlos). Die App ist nur *ad hoc* signiert, deshalb blockiert Gatekeeper den ersten Start einer heruntergeladenen Kopie („kann nicht geöffnet werden, da Apple sie nicht auf Schadsoftware überprüfen kann“). Folgendes nur für eine Datei von der Release-Seite tun, deren Prüfsumme passt:
- **macOS 12–14:** in *Programme* Rechtsklick (oder Ctrl+Klick) auf `Paneldeck.app` → **Öffnen** → **Öffnen**. macOS merkt sich die Entscheidung.
- **macOS 15 (Sequoia) und neuer:** die App doppelklicken, die Meldung schließen, dann *Systemeinstellungen → Datenschutz & Sicherheit*, nach unten zu „Paneldeck wurde blockiert …“ → **Dennoch öffnen** und bestätigen.
- **Terminal (alle Versionen):** `xattr -d com.apple.quarantine /Applications/Paneldeck.app` entfernt die Download-Markierung; danach öffnet sich die App normal.

Aus *Programme* starten, nicht aus dem Disk-Image: Eine aus dem Disk-Image (oder aus einem Ordner unter Quarantäne, „App Translocation“) gestartete App läuft von einem schreibgeschützten Ort und kann sich nicht selbst aktualisieren.

## Datenordner
`~/Library/Application Support/Paneldeck`, nur für dich lesbar (Ordner `0700`, Dateien `0600`). **Portabler Modus:** Ein Ordner `paneldeck-data` neben dem Programm im Inneren der App ist unter macOS nicht praktikabel; stattdessen `--data-dir` oder `PANELDECK_DATA` nehmen. `--data-dir`, `PANELDECK_DATA` und `--profile` funktionieren wie überall (siehe [Kommandozeile](command-line.md)); das Programm selbst ist `/Applications/Paneldeck.app/Contents/MacOS/paneldeck`.

## Shells
Die Terminals nutzen die Shells aus `/etc/shells`; Standard ist deine Anmelde-Shell (`$SHELL`, normalerweise **zsh**). Sie starten als Login-Shell (`-l`), `PATH` und Profil sind also wie in Terminal.app eingerichtet und `claude` wird gefunden. zsh und fish bekommen die Shell-Integration (Befehlsmarken, Exit-Codes, Ordner-Verfolgung, exaktes `run_command`), ohne dass deine `.zshrc` geändert wird – siehe [Terminals](terminals.md).

## Desktop-Integration
Alle Schalter stehen unter *Einstellungen → Allgemein → Desktop-Integration*.
- **Fenster** (ab 4.1.0): Die Fenster haben links die Knöpfe von macOS (Schließen, Minimieren, Vollbild), dazu Schatten und runde Ecken vom System; die Reiter von Paneldeck liegen in derselben Leiste. An der Leiste ziehen verschiebt das Fenster, ein Doppelklick zoomt es.
- **App-Menü und Dock** (ab 4.1.0): *Paneldeck → Einstellungen … ⌘,* öffnet die Einstellungen, *Paneldeck → Vollbild ⌃⌘F* schaltet das aktive Fenster in den Vollbildmodus und zurück. **⌘Q** (und *Beenden* im App-Menü oder im Dock) beendet wie *Beenden* am Menüleisten-Symbol – mit denselben Rückfragen wie beim Schließen, wenn noch Programme laufen; auch ein Abmelden oder Ausschalten wartet deshalb auf diese Antwort. Ein Klick auf das Dock-Symbol holt ein minimiertes oder in der Menüleiste verstecktes Fenster zurück. Ein Menü *Bearbeiten* gibt es bewusst nicht: Seine Kürzel nähmen dem Terminal ⌘C/⌘V weg.
- **Menüleiste:** Statt eines Tray-Symbols zeigt Paneldeck ein Symbol in der Menüleiste (Klick = Fenster zeigen, Menü: *Paneldeck anzeigen* / *Beenden*). *Schließen → Tray* und *Minimieren → Tray* nutzen es.
- **Bei der Anmeldung starten** (standardmäßig aus): ein LaunchAgent `~/Library/LaunchAgents/io.github.zibbozz.paneldeck.plist` (Instanzen mit `--profile`/`--data-dir` bekommen eine eigene Datei), der Paneldeck bei der nächsten Anmeldung minimiert startet. macOS meldet „Hintergrundobjekt hinzugefügt“ und führt ihn unter *Systemeinstellungen → Allgemein → Anmeldeobjekte*. Ausschalten entfernt die Datei wieder (eine Datei ohne die Paneldeck-Markierung wird nie angefasst). Solange Paneldeck aus dem Disk-Image oder einem verschobenen Ort (App Translocation) läuft, lässt er sich nicht einschalten – die App zuerst nach *Programme* ziehen.
- **Benachrichtigungen** (standardmäßig an) laufen über `osascript`. Weil die App nicht signiert ist, erscheinen sie unter dem Namen **„Skript-Editor“**; erlauben (oder abschalten) unter *Systemeinstellungen → Mitteilungen → Skript-Editor*.
- **Dateidialoge** (Export, Import, Ordner wählen) sind die von macOS.
- **Finder: Kontextmenü** *(seit 3.11.0)*: Die Schalter unter *Einstellungen → Allgemein → Kontextmenü* ([Einträge](windows-integration.md#explorer-kontextmenü)) schreiben je Eintrag eine **Schnellaktion** nach `~/Library/Services` (Name „Paneldeck – …“; Rechtsklick → *Dienste*; auch unter *Schnellaktionen*, sobald du sie dort mit *Anpassen …* einschaltest). Unterschiede: Der Finder zeigt keine Gruppe – jeder Eintrag steht einzeln mit dem Präfix „Paneldeck –“; die Dateiarten legt jede Schnellaktion fest (Ordner, PDFs, Bilder oder alle Dateien), die Anzahl prüft Paneldeck nach dem Klick. Eine Schnellaktion ohne Paneldeck-Markierung wird nie überschrieben oder entfernt. Solange Paneldeck aus dem Disk-Image oder einem verschobenen Ort läuft, lässt sich nichts einschalten – die App zuerst nach *Programme* ziehen. Eine vor 3.11.0 von Hand angelegte Schnellaktion (Automator, „Shell-Skript ausführen“ mit `--open`) übernimmt der erste Start, wenn sie dieses Paneldeck startet.

## Tastatur
Paneldeck nutzt die Mac-Tasten (ab 4.1.0): Jedes App-Kürzel nimmt **Cmd**, wo Windows und Linux Strg nehmen, und Menüs, Tooltips und *Einstellungen → Tastenkürzel* zeigen sie mit den Mac-Symbolen (`⇧⌘T`).
- **Ctrl bleibt Ctrl**, wo es auf dem Mac dieselbe Taste ist: Ctrl+Tab / Ctrl+Umschalt+Tab (nächste/vorige Sitzung bzw. Reiter), Ctrl+Leertaste (Vervollständigen) und im Terminal alles für das Programm (Ctrl+C bricht ab, Ctrl+R, Ctrl+A …).
- **Terminal:** Cmd kommt nie beim Programm an. ⌘C kopiert die Auswahl (ohne Auswahl passiert nichts), ⌘V fügt ein, ⌘-Klick öffnet Links und Pfade. **Option tippt Zeichen** (Option+L = `@`, Option+7 = `|` auf deutschen Tastaturen) – es ist kein Meta.
- **Editor:** ⌘S, ⌘Z/⇧⌘Z, ⌘F, ⌘A … wie in jeder Mac-App; ⌘←/→ Zeilenanfang/-ende, ⌘↑/↓ Anfang/Ende der Datei, ⌥←/→ und ⌥⌫ wortweise, Ctrl+A/E Zeilenanfang/-ende. **Ersetzen ist ⌥⌘F** (⌘H blendet die App aus).
- **Andere Standards**, weil macOS die Tasten belegt: Warteschlange **⇧⌘U** (⇧⌘Q meldet ab), Projekte **⌘1…9** (⇧⌘3/4/5 sind Bildschirmfotos), Bereiche **⌥⌘+Pfeile** (Ctrl+Pfeile wechseln die Spaces). Die zweiten Belegungen der Reiter (unter Windows Strg+1/2) sind leer; Option+Umschalt+1…5 wechseln die Reiter. Im Editor sind Zurück/Vor **⌃⌘←/→** und Auswahl erweitern/verkleinern **⌃⇧⌘→/←** (Option+Pfeile springen wortweise), Dokumentation am Cursor ist **F1** (⌘Q beendet).
- Selbst geänderte Kürzel bleiben. `settings.json` speichert sie als `Cmd+…` (ein echtes Ctrl als `Ctrl+…`); eine Datei vom Mac funktioniert auch unter Windows und Linux (`Cmd` ist dort Strg).

## API-Schlüssel von Chat-Servern
API-Schlüssel werden nie im Klartext gespeichert. Paneldeck legt einen zufälligen Schlüssel in deinem **Anmelde-Schlüsselbund** ab (Objekt „Paneldeck“, Account „api-key-encryption“) und speichert die API-Schlüssel damit verschlüsselt in `settings.json`. Weil die App nicht signiert ist, fragt macOS evtl. einmal, ob Paneldeck dieses Objekt verwenden darf – *Immer erlauben* wählen. Nach einem Update kann die Frage wiederkommen (die Signatur der neuen Version ist eine andere). Gibt es keinen nutzbaren Schlüsselbund, fragt Paneldeck beim ersten Zugriff auf einen Schlüssel (nie beim Start) nach einem **Master-Passwort**, wie unter Linux.

## Selbst-Update
Die App aktualisiert sich selbst: Das neue `paneldeck-<version>-macos-universal.zip` wird von GitHub geladen, **gegen `SHA256SUMS.txt` geprüft**, neben der App entpackt und an die Stelle der alten `Paneldeck.app` gesetzt (die alte bleibt versteckt als `.Paneldeck.app.old` liegen, bis die neue Version gestartet ist), danach startet Paneldeck neu. Dafür braucht es Schreibrechte im Ordner der App (für einen Admin-Benutzer in `/Applications` normal); sonst meldet Paneldeck die neue Version nur mit Link. Vor dem Tausch wird die entpackte App mit `codesign --verify --deep --strict` geprüft; ein beschädigtes Bündel wird verworfen.

Ehrlich gesagt: Die Prüfsumme schützt vor **Übertragungsfehlern und unvollständigen Downloads, nicht vor einem manipulierten Release** – eine eigene Signatur gibt es nicht. Die vom Selbst-Update geschriebene App hat **kein Quarantäne-Attribut**, Gatekeeper prüft Updates also gar nicht. Vertrauen entsteht allein über den Abgleich mit `SHA256SUMS.txt` des GitHub-Releases.

## Agenten-Schnittstelle (MCP)
Funktioniert wie unter Windows und Linux. Der Hub ermittelt den aufrufenden Prozess selbst (Besitzer der TCP-Verbindung über `libproc` und sein Prozessbaum). Ein nicht zuordenbarer Aufrufer wird **abgewiesen**. Zu einer Sitzung gehört ein Aufrufer nur, wenn er ihre Shell oder einer ihrer Nachfahren ist. macOS hat keinen „Subreaper“: Ein Programm, das sich nach dem Start des Hubs von einer Sitzung löst (seine Elternkette endet bei `launchd`), gilt als „gehört zu keiner nachweisbaren Sitzung“ und wird wie unter Windows eingeschränkt. Wie unter Windows und Linux ist das keine Grenze gegen feindliche Programme desselben Benutzers, siehe [Agenten-Schnittstelle](agent-interface.md).

Bekannte Umwege (wie WMI oder die Aufgabenplanung unter Windows): Eine Sitzung kann ein **schon laufendes** Programm etwas für sich starten lassen. Dieses Programm ist dann kein Nachfahre der Sitzung, und der Hub zählt es als externen Aufrufer. Beispiele:
- `open -a Terminal x.command` oder `open x.command`: Terminal.app führt das Skript in einem neuen Fenster aus;
- `osascript -e 'tell application "Terminal" to do script "…"'` (ebenso für iTerm2): ein Befehl, getippt in ein schon offenes Terminalfenster;
- ein vorher oder außerhalb der Sitzung gestarteter `tmux`-/`screen`-Server: `tmux new-window …`, `tmux send-keys …`;
- `launchctl`-Jobs oder Anmeldeobjekte.

Die Ketten-Regeln schützen vor gelenkten Agenten (Prompt Injection), nicht vor feindlichen lokalen Programmen. Ein Agent mit Stufe *Steuern*, der Shell-Befehle ausführen kann, kann diese Umwege nutzen. Wem das wichtig ist, lässt die Stufe auf *Aus* oder *Lesen*.

## Grenzen (2.5.0)
- **Experimentell**, nicht signiert, nicht notarisiert.
- Tastatur: Option lässt sich noch nicht auf Meta umstellen; ⌘V fügt nur Text ein (keine Bilder aus der Zwischenablage ins Terminal).
- **Die Schnellaktion *Claude hier starten* fragt erst nach** (ab 4.1.0; vorher abgelehnt): macOS führt Schnellaktionen in einem eigenen Dienst-Prozess aus, der weder dir noch einer Sitzung zuzuordnen ist. Damit so kein gelenkter Agent Claude startet, zeigt Paneldeck den Ordner und startet Claude erst nach deinem Klick auf *Claude starten* – nie mit *bypassPermissions*. Brich ab, wenn du den Eintrag nicht selbst gewählt hast. Dieselbe Frage kommt bei anderen Programmen, die Paneldeck nicht zuordnen kann und die `paneldeck --claude --open` aufrufen.
- Ein Klick auf einen Pfad im Terminal startet nie ein Programm: Apps (`.app`), `.command`/`.tool`/`.terminal`, AppleScripts, Installer (`.pkg`), `.webloc`/`.inetloc`/`.fileloc`, `.prefPane`, Shell-Skripte und jede Datei mit Ausführungsrecht werden nur im Finder gezeigt.
- Benachrichtigungen erscheinen als „Skript-Editor“.
- Ab macOS 27 verbirgt das System die Umgebung von Apples eigenen Programmen (`/bin/sleep`, `/bin/zsh`, `/usr/bin/…`) vor anderen Prozessen. Ein Prozess eines solchen Programms, der sich von einer Sitzung **löst** (sein Elternprozess wird `launchd`), ist über Paneldecks Sitzungsmarke nicht mehr zu erkennen und fehlt deshalb bei „noch laufend“ und *Alle beenden*. Programme, die noch an der Sitzung hängen, findet Paneldeck wie bisher über den Prozessbaum; die Agenten-Schnittstelle bleibt so streng wie bisher (die Marke kann nur einschränken).
- Installierte Festbreitenschriften werden aus `/System/Library/Fonts`, `/Library/Fonts` und `~/Library/Fonts` gelesen.
