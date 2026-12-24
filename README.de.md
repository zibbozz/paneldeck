<h1 align="center"><img src="docs/images/de/banner.png" alt="Paneldeck" width="100%"></h1>

<p align="center"><a href="README.md">English</a> · <strong>Deutsch</strong></p>

Zentrale für viele Terminals – gebaut für Claude Code, nutzbar als allgemeiner Terminal-Manager.
Für Windows 10 (1809+) / 11 (x64): wahlweise als Installer (pro Benutzer, ohne Administratorrechte) oder als portables ZIP mit einer einzelnen `paneldeck.exe`.
Paneldeck arbeitet **offline**: Es meldet sich nur bei GitHub, wenn du selbst nach Updates suchst oder die automatische Update-Prüfung einschaltest, und Chats sprechen nur mit den lokalen Modell-Servern, die du einrichtest (siehe [Datenschutz](#datenschutz-privacy)).

> Unabhängiges Open-Source-Projekt – nicht mit Anthropic verbunden und nicht von Anthropic unterstützt oder geprüft. „Claude“ und „Claude Code“ sind Marken von Anthropic, PBC. Details unter [Rechtliches](#rechtliches).

> [!IMPORTANT]
> **Fehler oder Idee melden?** [Issue anlegen](https://github.com/zibbozz/paneldeck/issues/new) – ein Label musst du nicht setzen, ich sichte neue Issues und vergebe die Labels selbst.

<p align="center"><img src="docs/images/de/app.png" alt="Paneldeck mit geteilten Terminals, Freigabe-Anfrage und Seitenleiste" width="100%"><br><sub>Mehrere Sitzungen in Projekten und Ordnern, geteilte Bereiche, „Wartet auf dich“-Posteingang – alles in einem Fenster.</sub></p>

## Funktionen
- **Terminals** mit voller Emulation (ConPTY): PowerShell 7, Windows PowerShell, CMD, Git Bash, WSL-Distributionen – geordnet in Projekten, mit frei teilbaren Bereichen, mehreren Fenstern und einer Befehls-Palette. Moderne Tastaturprotokolle (kitty, win32-input-mode), Links aus Programmen (OSC 8, Strg+Klick), Fortschritt und Benachrichtigungen von Programmen, jede installierte Festbreitenschrift (z. B. Nerd Fonts), WSL-Sitzungen, die in Linux-Ordnern starten, und ein mitgelieferter, neuerer Konsolen-Host von Microsoft.
- **Hintergrundprogramme:** Die Shell jedes Terminals läuft in einem eigenen Windows-Job-Object; Programme, die aus einer Sitzung gestartet werden, gehören dazu, auch losgelöst gestartet. Das gilt auch für langlebige Programme wie `code .`, einen Browser oder `wt`. Laufen solche Programme noch, wenn du eine Sitzung schließt oder neu lädst oder Paneldeck beendest, listet Paneldeck sie auf und fragt, ob sie weiterlaufen oder alle beendet werden sollen. „Alle beenden“ beendet sie sofort, ohne zu speichern. Programme in einer Sitzung können ihren Job nicht verlassen (`CREATE_BREAKAWAY_FROM_JOB` schlägt fehl); das ist gewollt.
- **Prozessliste:** Entwicklungsserver und Watcher (`npm run dev`, `ng serve` …) getrennt von deinen Terminals – starten, stoppen und neu starten (auch als Gruppe), mit ihrer Ausgabe in einem eigenen Bereich und einem Link auf die lokale Adresse ([Prozessliste](docs/de/processes.md)).
- **Claude-Modus** (abschaltbar): Statusanzeige per Hooks (arbeitet / Freigabe? / bereit), Benachrichtigungen, Token- und Kostenschätzung, Verlauf mit exaktem Fortsetzen, Startoptionen (Modell, Effort, Permission-Mode, Agent und mehr), Neu laden und Einstellungen je Sitzung.
- **Todo-Liste und Tickets:** eine einfache Todo-Liste, die im *Expertenmodus* zu einem kleinen Jira wird – Projekte, Tickettypen, Workflows, Boards, eine Abfragesprache, Sprints und Dashboards, alles lokal gespeichert. Jedes Ticket hat eine Beschreibung, eine Fälligkeit mit einstellbaren Markierungen und Labels; Icons aus dem Lucide-Satz und eine bearbeitbare Farbpalette. Eine [Wartungsseite](docs/de/todo-and-tickets.md#wartung) findet liegengebliebene, kaputte und doppelte Tickets und ungenutzte Konfiguration, archiviert Tickets und pflegt die Datenbank.
- **Themes:** ein [Theme-Editor](docs/de/themes.md) mit Live-Vorschau, Design-Prüfung und benannten Oberflächenfarben; ein neues Theme lässt sich aus einer Hintergrund- und einer Akzentfarbe erzeugen.
- **Aufräumen:** sehen, was Paneldeck speichert, und löschen, was du nicht mehr brauchst – Sicherungen, Verläufe, Protokolle, Inhalte, Einstellungen – bis zum kompletten Zurücksetzen ([Aufräumen](docs/de/data-and-backups.md#aufräumen)).
- **Editor:** ein Reiter mit einfachem Texteditor – Ordnerbaum, Tabs, freie Teilungen, mehrere Cursor, Minimap, Suchen/Ersetzen (auch regulär) und Suche in Dateien (beachtet `.gitignore`); behält Kodierung und Zeilenenden, speichert atomar, rettet ungespeicherte Änderungen über einen Neustart und bleibt auch bei Dateien mit mehreren hundert MB flüssig. Agenten können ihn lesen und – nur mit deinen Schaltern – Dateien öffnen, bearbeiten und speichern.
- **Zeit:** Wecker (Wochentage oder einmalig, Schlummern, eigene Klänge), mehrere Timer mit Vorlagen, ein Kalender (Monat/Woche/Tag, wiederkehrende Termine per Cron, Fälligkeiten und Sprints deiner Projekte, iCal-Import/-Export), Stoppuhren mit Runden, Weltuhren und Geburtstage mit Alter und Countdown in einem eigenen Reiter – Timer und Stoppuhren überstehen einen Neustart, verpasste Wecker werden gemeldet, und Zeit lässt sich an Tickets buchen ([Zeit](docs/de/time.md)).
- **Local AI:** ein eigener Reiter für lokale Modelle – Chats mit Ollama, LM Studio, llama.cpp oder vLLM auf diesem Rechner oder im eigenen Netz, Modelle mit Speicheranzeige und Startwerten, eine Bibliothek für Systemprompts und die Wissensdatenbank. Das Modell kann Paneldecks Werkzeuge nutzen, in Grenzen, die du je Modell festlegst ([Local AI](docs/de/local-ai.md)).
- **Agenten-Schnittstelle (MCP):** KI-Agenten können Sitzungen sehen, Terminals lesen, Befehle ausführen und mit deiner Todo-Liste und deinen Tickets arbeiten – standardmäßig aus, mit einstellbarem Systemprompt.
- **Kommandozeile und Profile:** getrennte Datenordner und Profile, die nebeneinander laufen, jedes mit eigenem Autostart- und MCP-Eintrag.
- **Selbst-Update** aus den GitHub-Releases auf Wunsch, geprüft gegen `SHA256SUMS.txt`.
- **Englisch und Deutsch** (Standard: Englisch).

<p align="center"><img src="docs/images/de/todo-dashboard.png" alt="Ein Dashboard mit Burndown-Diagramm, Sprint-Fortschritt und Diagrammen" width="100%"><br><sub>Expertenmodus: ein Dashboard mit Burndown-Diagramm, Sprint-Fortschritt, Tickets nach Status und Priorität und erfasster Zeit.</sub></p>

<p align="center"><img src="docs/images/de/kosten.png" alt="Kosten-Übersicht" width="85%"><br><sub>Kosten-Übersicht: heute, 7 Tage, Gesamt, Tagesbudget und teuerste Sitzungen.</sub></p>

## Download
Paneldeck gibt es nur über **GitHub Releases**: https://github.com/zibbozz/paneldeck/releases – je Release ein Installer (`Paneldeck-Setup-<Version>.exe`, mit llama.cpp als optionaler Komponente, standardmäßig nicht angehakt), ein portables ZIP (`paneldeck-<Version>-windows-x64.zip`, mit llama.cpp) und ab 2.1.0 `SHA256SUMS.txt` mit den Prüfsummen; ab 3.5.0 außerdem der **Full-Installer** (`Paneldeck-Setup-<Version>-full.exe`: llama.cpp und das Sprachpaket für den Editor, beide standardmäßig angehakt) und das **Full-ZIP** (`paneldeck-<Version>-windows-x64-full.zip`: alles), alles aus diesem Repository gebaut. Paneldecks eigener Sprachserver `paneldeck-ls.exe` gehört zu allen vier Windows-Dateien (neben `paneldeck.exe`).

**Portable Kopien bis 3.4.0:** Das portable ZIP von 3.5.0 ist größer als die 64 MiB, die diese Versionen im Selbst-Update annehmen; sie kündigen 3.5.0 deshalb nur an. **Einmal von Hand** aktualisieren: ZIP laden, Paneldeck beenden und den Ordner `paneldeck-3.5.0/` über den portablen Ordner auspacken (Einstellungen und Daten bleiben) – danach geht das Selbst-Update wieder. Installierte Kopien aktualisieren sich wie gewohnt. Details: [Updates](docs/de/updates.md).

**Linux** (ab 2.5.0, x86_64; Ubuntu 22.04 / Debian 12 / Fedora 39 oder neuer): eine AppImage (aktualisiert sich selbst), ein `.deb`, ein `.rpm` und ein Tarball, gebaut von GitHub Actions; ihre Prüfsummen stehen in derselben `SHA256SUMS.txt`. Installation, Datenordner und Desktop-Integration: [Linux](docs/de/linux.md).

**macOS** (ab 2.5.0, **experimentell**, macOS 12 oder neuer, Apple Silicon und Intel): eine Universal-`Paneldeck.app` als `.dmg` und `.zip` (die App aktualisiert sich selbst), gebaut von GitHub Actions; Prüfsummen in derselben `SHA256SUMS.txt`. Die App ist **nicht signiert** – der erste Start braucht Rechtsklick → *Öffnen* (macOS 15: *Systemeinstellungen → Datenschutz & Sicherheit → Dennoch öffnen*) oder `xattr -d com.apple.quarantine /Applications/Paneldeck.app`. Details: [macOS](docs/de/macos.md).

### Hinweis: Programm ist (noch) nicht signiert
Installer und `paneldeck.exe` sind **nicht code-signiert**. Ein Zertifikat kostet Geld, und Paneldeck soll ein kostenloses Hobbyprojekt bleiben. Deshalb gilt bis auf Weiteres:
- Beim ersten Start zeigt **Windows SmartScreen** evtl. „Der Computer wurde durch Windows geschützt“. Auf **„Weitere Informationen“ → „Trotzdem ausführen“** klicken.
- Manche Virenscanner (auch Microsoft Defender) schlagen bei neuen, unsignierten Programmen mit Tray-Symbol und Autostart gelegentlich fälschlich an. Der Quelltext ist offen einsehbar, und du kannst Paneldeck selbst bauen (siehe [Bauen](docs/de/building.md)); siehe auch [Fehlersuche](docs/de/troubleshooting.md#fehlalarme-von-virenscannern).

## Erste Schritte
1. **Installer** `Paneldeck-Setup-<Version>.exe` ausführen – oder das **portable ZIP** entpacken und `paneldeck.exe` starten.
2. Paneldeck startet mit einem leeren Terminal Hub: **Strg+Umschalt+T** öffnet eine neue Sitzung, **Strg+Umschalt+P** die Befehls-Palette, **Strg+Umschalt+D/E** teilt einen Bereich.
3. Für Claude: Button mit dem Funken-Symbol, Ordner wählen, fertig.
4. **Alt+Umschalt+3** (oder der Reiter *Todo-Liste* in der Fensterleiste) öffnet die Todo-Liste, **Strg+1** führt zurück zum Terminal Hub. **Strg+Klick** auf einen Reiter öffnet ihn in einem neuen Fenster.
5. Beim ersten Start bietet Paneldeck eine **kurze Tour** (etwa 3 Minuten) direkt im Fenster an; sie und ihre Kapitel stehen jederzeit in der Befehls-Palette (*Tutorial*) und unter *Einstellungen → Info → Tutorial* – siehe [Tutorial](docs/de/tutorial.md).

Alle Kürzel lassen sich unter *Einstellungen → Tastenkürzel* ändern.

## Dokumentation
Die Anleitungen liegen in [`docs/de/`](docs/de/) (Englisch: [`docs/en/`](docs/en/)) und werden mit dem Code versioniert:

- [Tutorial](docs/de/tutorial.md) – die geführte Tour und Kapitel in der App
- [Terminals und Sitzungen](docs/de/terminals.md) – Sitzungen, Projekte, Teilen, Palette, Tastenkürzel
- [Mehrere Fenster](docs/de/windows.md) – Strg+Klick auf einen Reiter, der leere Terminal Hub
- [Claude Code](docs/de/claude-code.md) – Claude-Modus, Status, Kosten, Verlauf
- [Todo-Liste und Tickets](docs/de/todo-and-tickets.md) – einfacher und Expertenmodus, Boards, Sprints, Dashboards, Schnellaktionen, Wartung und Archiv
- [Abfragesprache](docs/de/query-language.md) – Tickets suchen, Beispiele, Referenz
- [Prozessliste](docs/de/processes.md) – Entwicklungsserver und Watcher mit ihrer Ausgabe in einem eigenen Bereich
- [Editor](docs/de/editor.md) – der Editor-Reiter: Dateien und Ordner, Teilungen, Suchen/Ersetzen, Suche in Dateien, Kodierungen, Hot Exit, Ausführen von Dateien, Projekten und Tests, große Dateien, Agenten
- [PDF-Werkzeuge](docs/de/pdf-tools.md) – PDFs umwandeln, komprimieren, schützen, vergleichen und Text erkennen, auch im Stapel
- [PDF: Schwärzen und Signieren](docs/de/pdf-redact-sign.md) – Schwärzen, das den Inhalt wirklich entfernt, digitale Signaturen (PAdES, offline) und ihre Prüfung
- [Zeit](docs/de/time.md) – der Reiter „Zeit“: Wecker, Timer, Kalender (Wiederholungen, iCal), Stoppuhren, Weltuhren, Geburtstage, Benachrichtigungen und Klänge, Zeiterfassung
- [Der Reiter Local AI](docs/de/local-ai.md) – Chats, Modelle, Prompts und Wissen in einem Reiter, Speicheranzeige, Tasten, Fenster
- [Chats mit lokalen Modellen](docs/de/chat.md) – Ollama und OpenAI-kompatible Server, Modelle, Werkzeuge und Freigaben, Sicherheit
- [Wissensdatenbank](docs/de/knowledge-base.md) – Bücher und Dokumente für Chats und Agenten: Import, Suche, Chat, MCP
- [Themes und der Theme-Editor](docs/de/themes.md) – Themes bearbeiten und erzeugen, Design-Prüfung, Dateiformat und Farbnamen
- [Agenten-Schnittstelle (MCP)](docs/de/agent-interface.md) – Stufen, Werkzeuge, Sicherheit, Systemprompt
- [Kommandozeile](docs/de/command-line.md) – alle Optionen, Suche des Datenordners, Profile, Exit-Codes
- [Datenordner und Sicherungen](docs/de/data-and-backups.md) – Dateien, Sicherungen, Aufräumen, portabel oder installiert
- [Windows-Integration](docs/de/windows-integration.md) – Tray, Autostart, Explorer-Kontextmenü
- [Linux](docs/de/linux.md) – Pakete, Datenordner, Tray, Autostart, Dateimanager, API-Schlüssel, Selbst-Update der AppImage
- [macOS](docs/de/macos.md) (experimentell) – die unsignierte App installieren, Datenordner, Menüleiste, Autostart, Schlüsselbund, Selbst-Update
- [Updates](docs/de/updates.md) – Selbst-Update, Prüfsummen, Datenschutz
- [Fehlersuche](docs/de/troubleshooting.md) – häufige Probleme, Fehlalarme von Virenscannern
- [Bauen](docs/de/building.md) – aus dem Quelltext bauen, Release-Dateien

Den Changelog gibt es auf Deutsch ([`Changelog.de.md`](Changelog.de.md)) und Englisch ([`Changelog.md`](Changelog.md)); die Entwickler-Notizen (`CLAUDE.md`, `TESTPLAN.md`) sind auf Deutsch.

## Datenschutz (Privacy)
Dieses Programm überträgt keine Informationen an andere Systeme im Netzwerk, außer der Nutzer oder die Person, die es installiert oder bedient, verlangt das ausdrücklich. (This program will not transfer any information to other networked systems unless specifically requested by the user or the person installing or operating it.)

- Paneldeck sendet keine Telemetrie. Es liest lokal Claude-Transkripte (`~/.claude`) für Verlauf und Kostenschätzung; alles bleibt auf deinem Rechner, auch deine Todo-Liste und deine Tickets (lokale Datenbank `paneldeck.db`).
- **Update-Prüfung:** Paneldeck fragt GitHub nur dann nach dem neuesten Release, wenn du auf *Nach Updates suchen* klickst (*Einstellungen → Info → Updates*) oder dort die automatische Prüfung einschaltest (standardmäßig aus; beim Start, höchstens einmal am Tag). Die Anfrage geht an die öffentliche GitHub-API (`api.github.com`), Downloads kommen von `github.com` und den Download-Servern von GitHub – alles über HTTPS, ohne Anmeldung. GitHub sieht dabei deine IP-Adresse und die Paneldeck-Version (im `User-Agent`, z. B. `Paneldeck/2.1.0`); weitere Daten werden nicht gesendet. Siehe [Updates](docs/de/updates.md).
- Die Agenten-Schnittstelle (MCP) ist standardmäßig aus und nur vom eigenen Rechner aus erreichbar (`127.0.0.1`).
- **Chats mit lokalen Modellen** verbinden sich nur mit den Modell-Servern, die du selbst einrichtest, und nur auf diesem Rechner oder in privaten Netzen (siehe [Chats](docs/de/chat.md#datenschutz)).
- Links in Terminals und Tickets öffnen sich nur auf Klick im Browser.

## Issues und Mitarbeit
Alle können Issues für Fehlerberichte und Ideen anlegen. Ein Label musst du nicht setzen – das können auf GitHub nur die Betreuer des Projekts; ich sichte neue Issues und vergebe die Labels selbst. Eine Meldung ist keine Zusage: Was umgesetzt wird, entscheide ich. Pull Requests von anderen werden noch nicht angenommen; das Projekt wird weiter geöffnet, sobald es einen Stand erreicht hat, mit dem ich zufrieden bin.

## Rechtliches
- **Lizenz:** MIT (`LICENSE`). Die Software wird ohne jede Gewährleistung bereitgestellt; die Nutzung erfolgt auf eigene Gefahr – das gilt besonders für die Agenten-Schnittstelle, die KI-Agenten in deine Terminals schreiben lässt.
- **Keine Verbindung zu Anthropic:** Paneldeck ist ein unabhängiges Projekt. „Claude“ und „Claude Code“ sind Marken von Anthropic, PBC und werden hier nur genannt, um zu beschreiben, mit welchem Programm Paneldeck zusammenarbeitet. Paneldeck enthält keinen Code und keine Logos von Anthropic.
- **Datenschutz:** siehe [Datenschutz](#datenschutz-privacy).
- **Drittanbieter-Software:** Lizenzen und Hinweise stehen in `THIRD_PARTY.md` und `THIRD_PARTY_LICENSES.txt` (liegen Installer und ZIP bei). Die eingebetteten Schriften Cascadia Mono und Noto Color Emoji stehen unter der SIL Open Font License 1.1 (`assets/fonts/LICENSE-*.txt`), die eingebetteten Lucide-Icons unter der ISC-Lizenz (`assets/fonts/LICENSE-Lucide.txt`). Installer und ZIP enthalten den Konsolen-Host ConPTY von Microsoft (`conpty.dll`, `OpenConsole.exe`, unverändert, MIT-Lizenz; `licenses/LICENSE-ConPTY.txt`).
