[← README](../../README.de.md) · [English](../en/command-line.md) · **Deutsch**

# Kommandozeile

```
paneldeck.exe [Optionen]
paneldeck.exe mcp [--data-dir <ordner>] [--profile <name>] [--lang en|de] [--tools <liste>]
paneldeck.exe tickets search|get|export … [--data-dir <ordner>] [--profile <name>] [--lang en|de]
```

`paneldeck.exe --help` gibt dieselben Informationen aus, mit einem Beispiel zu jeder Option. Hilfe, Version und Fehlermeldungen erscheinen in der Konsole des aufrufenden Terminals (cmd, PowerShell); ohne Konsole (z. B. Win+R oder eine Verknüpfung) zeigt ein Meldungsfenster den Text.

Optionen mit Wert lassen sich auch als `--option=wert` schreiben (`--profile=arbeit`). **Unbekannte Optionen und überzählige Argumente sind ein Fehler** (Exit-Code 2) – vor 2.1.0 wurden sie still ignoriert.

## Überblick
| Option | Zweck |
|---|---|
| `--open <ordner>` | Neue Sitzung in `<ordner>` öffnen (eine Datei öffnet ihren Ordner) |
| `--claude` | Mit `--open`: Claude Code in der neuen Sitzung starten |
| `--edit <datei>` | `<datei>` in einem neuen Tab des [Editor-Reiters](editor.md) öffnen (seit 3.0.0) |
| `--ctx <aktion> <pfad…>` | Eintrag des Kontextmenüs mit diesen Pfaden ausführen (seit 3.11.0) |
| `--tray` | Minimiert im Tray starten |
| `--no-tray` | Kein Tray-Symbol für diesen Start |
| `--data-dir <ordner>` | `<ordner>` als Datenordner verwenden |
| `--profile <name>` | Profil `<name>` verwenden (eigener Datenordner) |
| `--backup-dir <ordner>` | Datenbank-Sicherungen für diesen Start nach `<ordner>` schreiben |
| `--lang en\|de` | Sprache der Oberfläche für diesen Start |
| `--reset-settings` | Einstellungen zurücksetzen (eine Sicherungskopie bleibt) |
| `--no-update-check` | Keine automatische Update-Prüfung für diesen Start |
| `--version` | Version ausgeben und beenden |
| `--help`, `-h`, `-?` | Hilfe ausgeben und beenden |
| `<ordner>` | Ein einzelner Ordner ohne Option wirkt wie `--open <ordner>` (ein Ordner namens `mcp` oder `tickets` braucht einen Pfad wie `.\tickets`) |
| `mcp` | Agenten-Schnittstelle (MCP-Server über stdin/stdout) |

`--hook` und `--uninstall-hooks` benutzen intern die Claude-Code-Hooks und das Deinstallationsprogramm. `--statusline` (seit 3.6.0) ist der Statuszeilen-Befehl von Claude Code, den Paneldeck einträgt, wenn *Einstellungen → Claude → Hooks → Nutzung in der Seitenleiste* an ist: Er liest das Statuszeilen-JSON von Claude aus stdin, meldet die Zahlen an den Hub und gibt die bisherige Statuszeile aus (oder eine kurze eigene). Zum Aufruf von Hand ist er nicht gedacht. `--statusline --wsl` (seit 3.12.1, intern) ist die Variante des einzeiligen `sh`-Befehls, den Paneldeck Claude-Sitzungen in WSL mitgibt: Sie liest das Statuszeilen-JSON und die `settings.json` der Distribution von stdin, meldet die Zahlen und sagt der Shell, welchen Befehl von dir sie ausführen soll, oder gibt ihre eigene Zeile aus; ohne `--wsl` bleibt alles wie bisher.

## Optionen im Einzelnen

### --open \<ordner\>
Öffnet im laufenden Paneldeck (oder nach dem Start) eine neue Terminal-Sitzung in `<ordner>`. Ist `<ordner>` eine Datei, gilt ihr Ordner. Das Explorer-Kontextmenü nutzt das; Laufwerkswurzeln wie `"C:\"` funktionieren auch. Ein relativer Pfad gilt ab dem aktuellen Ordner des Aufrufers; Linux-Pfade (`/…`, `~`) gelten in der Sitzung, in der der Befehl getippt wurde (ihre WSL-Distribution bzw. Git Bash), sonst in der WSL-Standard-Distribution; ein WSL-Ordner bekommt eine WSL-Sitzung dieser Distribution.

    paneldeck.exe --open "C:\Dev\meine-app"

### --claude
Zusammen mit `--open`: Die neue Sitzung startet Claude Code (Claude-Modus nötig).

    paneldeck.exe --open "C:\Dev\meine-app" --claude

Die Sitzung nutzt deine Standard-[Claude-Startoptionen](claude-code.md#startoptionen). In einem Paneldeck-Terminal eingegeben, wendet `--open … --claude` deine Standards für zusätzliche Ordner, erlaubte Werkzeuge, eine MCP-Konfiguration oder `--safe-mode` nie an, und die neue Sitzung wird nur mit einer [Agenten-Kette](agent-interface.md#sicherheit) markiert, wenn dieses Terminal eine hat.

### --edit \<datei\>
*(Seit 3.0.0.)* Öffnet `<datei>` im laufenden Paneldeck (oder nach dem Start) in einem neuen Tab des [Editor-Reiters](editor.md); eine schon offene Datei wird stattdessen nach vorn geholt, nicht doppelt geöffnet. Bei mehreren Fenstern erscheint sie in dem, das den Editor schon zeigt (seit 3.12.1, siehe [Mehrere Fenster](windows.md#wo-dateien-und-tickets-aufgehen)). Ein relativer Pfad gilt ab dem aktuellen Ordner des Aufrufers; ein Linux-Pfad (`/home/ich/x`) aus einer WSL-Sitzung öffnet die Datei dieser Distribution (sonst die der Standard-Distribution). `--edit` geht nicht zusammen mit `--open`, `--claude` oder einem Ordner ohne Option (Exit-Code 2), nur mit den Instanz-Optionen (`--profile`, `--data-dir`, `--lang` …). *(Seit 3.15.0)* Antwortet die laufende Instanz nicht, versucht es der Aufruf bis zu 30 Sekunden und endet dann mit einer Fehlermeldung mit dem Dateinamen (Exit-Code 1). Die [Dateitypen](editor.md#als-standardprogramm) rufen `--edit` auf. Der Kontextmenü-Eintrag *In Paneldeck öffnen* nutzt das (siehe [Windows-Integration](windows-integration.md#explorer-kontextmenü)). Eine so geöffnete Datei zählt nie als Aktion eines Agenten, auch wenn der Befehl in einem Paneldeck-Terminal getippt wird.

    paneldeck.exe --edit "C:\Dev\meine-app\README.md"

### --ctx \<aktion\> \<pfad…\>
*(Seit 3.11.0.)* Führt einen Eintrag des Kontextmenüs im laufenden Paneldeck (oder nach dem Start) mit allen folgenden Pfaden aus: `chat`, `editor_folder`, `project`, `compare`, `img2img`, `to_chat`, `terminal:<Profil-ID>` (und die PDF-Einträge `pdf_merge`, `pdf_compress`, `images_to_pdf`, `pdf_to_images`, `pdf_tools`, die bis zu den PDF-Werkzeugen nur einen Hinweis zeigen). Aufrufe derselben Aktion innerhalb von 300 ms fasst Paneldeck zu einem zusammen (der Explorer startet je markierter Datei einen Prozess) und prüft Art und Anzahl der Pfade (z. B. genau zwei Dateien bei `compare`). Relative Pfade gelten ab dem aktuellen Ordner des Aufrufers. Jedes Wort nach der Aktion ist ein Pfad – auch eines, das mit `-` beginnt –, Optionen wie `--profile` oder `--data-dir` stehen deshalb vor `--ctx`. `--ctx` braucht mindestens einen Pfad und geht nicht zusammen mit `--open`, `--claude` oder `--edit` (Exit-Code 2). Die Einträge beschreibt [Windows-Integration](windows-integration.md#explorer-kontextmenü).

    paneldeck.exe --ctx compare "C:\Dev\a.txt" "C:\Dev\b.txt"

### --tray
Startet minimiert im Tray (so startet *Mit Windows starten*). Läuft Paneldeck schon, wird es stattdessen angezeigt.

    paneldeck.exe --tray

### --no-tray
Startet ohne Tray-Symbol. *Schließen → Tray* und *Minimieren → Tray* verhalten sich dann wie bei einem normalen Fenster (Schließen beendet, Minimieren in die Taskleiste); *Einstellungen → Allgemein → Fenster & Tray* zeigt einen Hinweis.

    paneldeck.exe --no-tray

### --data-dir \<ordner\>
Nutzt `<ordner>` für Einstellungen, Sitzungen, Datenbank und alles Weitere. Der Ordner wird bei Bedarf angelegt; lässt er sich nicht anlegen oder beschreiben, bricht Paneldeck mit einer Fehlermeldung ab, die den Ordner nennt (Exit-Code 1, kein stiller Rückfall). Ein relativer Pfad gilt relativ zum aktuellen Verzeichnis.

    paneldeck.exe --data-dir "D:\PaneldeckDaten"

### --profile \<name\>
Nutzt `<Datenordner>\profiles\<name>` und läuft als eigene Instanz neben der normalen. Namen: 1–40 Zeichen aus `A–Z`, `a–z`, `0–9`, `_` und `-`; Windows-Gerätenamen (`CON`, `NUL`, `COM1` …) sind nicht erlaubt. Kombinierbar mit `--data-dir` oder `PANELDECK_DATA`.

    paneldeck.exe --profile arbeit
    paneldeck.exe --data-dir "D:\PaneldeckDaten" --profile kunde-a

### --backup-dir \<ordner\>
Schreibt Datenbank-Sicherungen für diesen Start nach `<ordner>`. *Einstellungen → Daten & Sicherung → Sicherung* zeigt den Ordner mit „(festgelegt mit --backup-dir)“ und sperrt die Ordnerwahl; der gespeicherte Sicherungsordner bleibt unverändert.

    paneldeck.exe --backup-dir "E:\Sicherungen\Paneldeck"

### --lang en|de
Sprache von Oberfläche und Meldungen für diesen Start (auch für `--help` und Fehlermeldungen). Die gespeicherte Sprache bleibt; Texte, die Paneldeck speichert (z. B. Standardnamen), behalten die gespeicherte Sprache. Wählst du bei einem solchen Start unter *Einstellungen → Allgemein → Sprache & Start* eine Sprache, wird diese Wahl gespeichert.

    paneldeck.exe --lang en

### --reset-settings
Benennt `settings.json` in `settings.json.bak-<JJJJMMTT-HHMMSS>` um und startet mit Standard-Einstellungen; ein Hinweis nennt die Sicherung. Sitzungen, Prompts, Themes und Datenbank bleiben unberührt. Nicht möglich, solange Paneldeck mit demselben Datenordner läuft (Fehler, Exit-Code 1).

    paneldeck.exe --reset-settings
    paneldeck.exe --profile arbeit --reset-settings

### --no-update-check
Unterdrückt die automatische Update-Prüfung für diesen Start, auch wenn sie unter *Einstellungen → Info → Updates* eingeschaltet ist. Eine Prüfung von Hand bleibt möglich. Siehe [Updates](updates.md).

    paneldeck.exe --no-update-check

### --version
Gibt die Versionsnummer aus.

    paneldeck.exe --version

### --help, -h, -?
Gibt die Hilfe aus (in der Sprache von `--lang` bzw. der gespeicherten Einstellungen).

    paneldeck.exe --help > paneldeck-hilfe.txt

### Ein einzelner Ordner ohne Option
Genau ein Argument ohne Option, das ein vorhandener Ordner ist, wirkt wie `--open <ordner>`; eine vorhandene Datei öffnet ihren Ordner. Das passiert, wenn du einen Ordner oder eine Datei auf `paneldeck.exe` ziehst. Es lässt sich mit anderen Optionen kombinieren (z. B. `--profile`), aber nicht mit `--open` oder `mcp`; ein zweites solches Argument oder ein Pfad, den es nicht gibt, ist ein Fehler (Exit-Code 2).

    paneldeck.exe "C:\Dev\meine-app"

### mcp
Startet den MCP-Server für KI-Agenten über stdin/stdout und spricht mit dem laufenden Paneldeck. Den Hub sucht er in dieser Reihenfolge: `--data-dir`/`--profile`, das Paneldeck-Terminal, aus dem er gestartet wurde, dann die Suche des Datenordners unten. Nach `mcp` sind nur `--data-dir`, `--profile`, `--lang`, `--tools` und `--help` erlaubt. Die Agenten-Schnittstelle muss unter *Einstellungen → Agenten → Zugriff* eingeschaltet sein – siehe [Agenten-Schnittstelle](agent-interface.md).

    claude mcp add paneldeck --scope user -- "C:\Program Files\Paneldeck\paneldeck.exe" mcp
    paneldeck.exe mcp --profile arbeit
    paneldeck.exe mcp --tools core,editor_read

`--tools <liste>` (seit 3.7.0) zeigt dem Agenten in `tools/list` nur einen Teil der Werkzeuge: die Profile `full` (Standard), `core`, `read`, `sessions`, `planning`, `editor` und einzelne Werkzeugnamen, mit Komma getrennt (Groß-/Kleinschreibung egal). Ein unbekanntes Profil oder Werkzeug, eine leere Liste oder `--tools` ohne `mcp` ist ein Fehler (Exit-Code 2). Ein Profil ist keine Sicherheitsgrenze: Paneldeck nimmt weiter jeden Aufruf an, den die Stufe erlaubt – siehe [Werkzeug-Profile](agent-interface.md#werkzeug-profile).

### tickets
Liest seit 3.12.0 (#554) Tickets des laufenden Paneldeck und gibt **JSON auf stdout** aus – für Skripte und Agenten ohne MCP:

    paneldeck.exe tickets search --project <KEY> [--query "<JQL>"] [--filter <name>] [--json]
    paneldeck.exe tickets get <KEY-N> [--history] [--json]
    paneldeck.exe tickets export --project <KEY> [--out <datei> [--force]] [--json]

- `search` führt die [Abfragesprache](agent-interface.md#werkzeuge) von `search_tickets` aus (`--query`) oder einen gespeicherten Filter (`--filter`, nach Namen); `get` liefert ein Ticket wie `get_ticket`, mit `--history` auch die erste Seite seines Verlaufs; `export` liefert das ganze Projekt (`export_project`); `--out` schreibt es in eine Datei und überschreibt eine vorhandene Datei nur mit `--force`. `--json` ist freiwillig (JSON ist die einzige Ausgabe).
- Spricht wie `mcp` mit der laufenden Instanz (gleiche Suche des Hubs, `--data-dir`/`--profile`) und **ruft nur Lese-Werkzeuge auf, braucht also mindestens die Stufe *Lesen***: Die Agenten-Schnittstelle muss an sein, gesperrte Projekte antworten `project_locked`, private Tickets bleiben unsichtbar (`not_found`). Es wird nur gelesen. Steuer- und täuschende Zeichen aus Ticket-Texten (auch C1- und Bidi-Steuerzeichen) erscheinen als `\uXXXX`, die Ausgabe kann das Terminal also nicht steuern.
- Unter Windows ist `paneldeck.exe` ein Fensterprogramm: Eine interaktive cmd oder PowerShell wartet nicht darauf. Für JSON und Exit-Code die Ausgabe umleiten oder weiterreichen (`> datei.json`, `| ConvertFrom-Json`).
- Fehler stehen auf **stderr** als `Paneldeck: <code>: <meldung>`, stdout bleibt leer: kein laufendes Paneldeck → `hub_not_running`, Agenten-Schnittstelle aus → `mcp_disabled`, eine Instanz ohne `export_project` → `not_supported`, vorhandene `--out`-Datei → `exists`. Exit-Codes: 0 = ok, 1 = Fehler, 2 = ungültige Kommandozeile. `paneldeck.exe tickets --help` zeigt die Hilfe (Deutsch oder Englisch).

    paneldeck.exe tickets get PAN-12 --history > PAN-12.json
    paneldeck.exe tickets search --project PAN --query "status != Done ORDER BY priority"

## Suche des Datenordners
Der Datenordner wird in dieser Reihenfolge gewählt (der erste Treffer gilt):
1. `--data-dir <ordner>`
2. die Umgebungsvariable **`PANELDECK_DATA`**
3. der portable Ordner `paneldeck-data` neben `paneldeck.exe` (wenn beschreibbar – dort liegen auch die Daten der Installation pro Benutzer)
4. `%APPDATA%\Paneldeck`
5. das aktuelle Verzeichnis (Notlösung)

`--profile <name>` nutzt dann den Unterordner `profiles\<name>` dieses Ordners. Zeigt `--data-dir` oder `PANELDECK_DATA` auf einen unbrauchbaren Ordner, bricht Paneldeck mit einer Fehlermeldung ab, statt auszuweichen.
*Einstellungen → Info → Version* und *Einstellungen → Daten & Sicherung → Diagnose* (*Diagnose kopieren*) zeigen den Datenordner, seine Herkunft (Parameter, Umgebungsvariable, portabel, `%APPDATA%`), das Profil und die aktiven Startoptionen. Siehe [Datenordner und Sicherungen](data-and-backups.md).

## Profile und mehrere Instanzen
- **Pro Datenordner läuft nur ein Paneldeck** (Instanzsperre). Ein zweiter Start mit demselben Ordner übergibt an das laufende (und holt dessen Fenster nach vorn).
- Profile und andere Datenordner laufen **nebeneinander**: Jedes hat eine eigene Instanz, eigene Einstellungen, Sitzungen und Datenbank.
- Integrationen folgen der Instanz: Autostart, Kontextmenü und MCP-Registrierung einer Profil-Instanz tragen ihr `--profile`/`--data-dir` (siehe [Windows-Integration](windows-integration.md) und [Agenten-Schnittstelle](agent-interface.md#instanzen-mit-eigenem-datenordner-oder-profil)).
- Ein weiteres *Fenster* (Strg+Klick auf einen Reiter) ist keine neue Instanz: Es gehört zum selben Prozess und Datenordner (siehe [Mehrere Fenster](windows.md)).

## Was an eine laufende Instanz übergeben wird
Läuft Paneldeck schon mit demselben Datenordner, übergibt ein neuer Start nur **`--open`/`--claude`** oder **`--edit`** (bzw. zeigt bei `--tray` und einem schlichten Start das Fenster). Die Optionen, die nur den Start einer Instanz betreffen – **`--lang`, `--backup-dir`, `--no-tray`, `--no-update-check`** – wirken dann nicht, und **`--reset-settings`** schlägt mit einer Fehlermeldung fehl. Vorher Paneldeck beenden.

## Exit-Codes
| Code | Bedeutung |
|---|---|
| `0` | ok (auch bei `--help` und `--version`) |
| `1` | Fehler, z. B. unbrauchbarer Datenordner, `--reset-settings` bei laufendem Paneldeck |
| `2` | ungültige Kommandozeile (unbekannte Option, fehlender Wert, ungültiger Profilname oder ungültige Sprache, überzähliges Argument) |

## Umgebungsvariablen
| Variable | Bedeutung |
|---|---|
| `PANELDECK_DATA` | fester Datenordner (Schritt 2 der Suche) |

Paneldeck setzt in seinen Terminals weitere Variablen (z. B. damit Hooks und MCP-Brücke ihren Hub finden); sie sind intern und können sich ändern.
