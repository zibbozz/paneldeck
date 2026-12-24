[← README](../../README.de.md) · [English](../en/linux.md) · **Deutsch**

# Linux

Ab 2.5.0 läuft Paneldeck unter Linux (x86_64). Mindestens: **Ubuntu 22.04, Debian 12, Fedora 39** oder eine gleich alte Distribution (glibc 2.35). X11 und Wayland funktionieren beide.

## Installieren
Jedes Release unter [GitHub Releases](https://github.com/zibbozz/paneldeck/releases) hat vier Linux-Dateien, von GitHub Actions aus dem getaggten Quelltext gebaut, dazu `SHA256SUMS.txt`:

| Datei | Für | Updates |
|---|---|---|
| `Paneldeck-<Version>-x86_64.AppImage` | jede Distribution, ohne Installation | **Selbst-Update** (siehe unten) |
| `paneldeck_<Version>_amd64.deb` | Debian, Ubuntu, Mint … | über das Paket (Paneldeck meldet neue Versionen nur) |
| `paneldeck-<Version>-1.x86_64.rpm` | Fedora, openSUSE … | über das Paket (nur Hinweis) |
| `paneldeck-<Version>-linux-x86_64.tar.gz` | irgendwo entpacken | von Hand (nur Hinweis) |

- **AppImage:** `chmod +x Paneldeck-*.AppImage`, dann starten. Ohne FUSE 2 (`libfuse2`) mit `--appimage-extract-and-run` starten oder das Paket `libfuse2`/`fuse-libs` installieren.
- **.deb:** `sudo apt install ./paneldeck_<Version>_amd64.deb` · **.rpm:** `sudo dnf install ./paneldeck-<Version>-1.x86_64.rpm`. Beide installieren `/usr/bin/paneldeck`, einen Menüeintrag und das Symbol.
- **Tarball:** entpacken, `paneldeck-<Version>/paneldeck` starten. Für einen Menüeintrag `paneldeck.desktop` nach `~/.local/share/applications/` kopieren (`Exec=` anpassen).
- Einen Download selbst prüfen: `sha256sum -c --ignore-missing SHA256SUMS.txt`.

## Datenordner
`~/.local/share/Paneldeck` (bzw. `$XDG_DATA_HOME/Paneldeck`), nur für dich lesbar (Ordner `0700`, Dateien `0600`; Paneldeck korrigiert die Rechte eines vorhandenen Ordners). **Portabel:** einen Ordner `paneldeck-data` neben dem Programm (Tarball) bzw. neben der `.AppImage`-Datei anlegen – gibt es ihn, nimmt Paneldeck ihn. Anders als unter Windows wird er nie von selbst angelegt, damit ein entpacktes Archiv nicht unbemerkt zum Datenordner wird. `--data-dir`, `PANELDECK_DATA` und `--profile` gelten wie überall (siehe [Kommandozeile](command-line.md)).

## Shells
Die Terminals nutzen die Shells aus `/etc/shells`; Standard ist deine Anmelde-Shell (`$SHELL`).

## Desktop-Integration
Alle Schalter stehen unter *Einstellungen → Allgemein → Desktop-Integration*. Geschrieben wird nur in deinen Benutzerordner (kein root), für jedes Paketformat gleich.
- **Tray:** ein StatusNotifierItem (KDE, Xfce, Cinnamon, MATE, Budgie …). **GNOME** braucht die Erweiterung *AppIndicator and KStatusNotifierItem Support*; ohne Tray läuft Paneldeck normal, nur *Schließen → Tray* und *Minimieren → Tray* wirken dann nicht.
- **Bei der Anmeldung starten** (standardmäßig aus): ein XDG-Autostart-Eintrag `~/.config/autostart/paneldeck.desktop` (Instanzen mit `--profile`/`--data-dir` bekommen eine eigene Datei), Start minimiert im Tray.
- **Kontextmenü des Dateimanagers** *(in 3.11.0 überarbeitet)*: dieselbe Gruppe **Paneldeck** und dieselben Schalter wie unter Windows (*Einstellungen → Allgemein → Kontextmenü*, [Einträge](windows-integration.md#explorer-kontextmenü)), geschrieben für **Dolphin** (je Eintrag ein Dienstmenü in `~/.local/share/kio/servicemenus/`, gesammelt im Untermenü *Paneldeck*), **Nemo** (Aktionen in `~/.local/share/nemo/actions/`, Beschriftungen beginnen mit „Paneldeck: “), **Nautilus** (Skripte in `~/.local/share/nautilus/scripts/Paneldeck/` → Rechtsklick *Skripte → Paneldeck*; ist nautilus-python installiert, stattdessen eine Erweiterung in `~/.local/share/nautilus-python/extensions/` mit echtem Untermenü, das nur passende Einträge zeigt) und **Thunar** (eigene Aktionen in `~/.config/Thunar/uca.xml` eingefügt; einmalig wird `uca.xml.paneldeck-backup` angelegt, deine eigenen Aktionen bleiben unberührt). Unterschiede: Nemo und Nautilus-Skripte zeigen kein Untermenü; die Dateiarten prüft der MIME-Typ (Dolphin, Nemo, Thunar) bzw. Paneldeck nach dem Klick (Nautilus-Skripte). Ausschalten eines Eintrags entfernt seine Dateien (Dateien ohne Paneldeck-Markierung bleiben unberührt). Ein Update von 3.10 übernimmt „In Paneldeck öffnen“ / „Mit Claude in Paneldeck starten“ als *Terminal hier öffnen* / *Claude hier starten*.
- **Als Standardprogramm** *(seit 3.15.0, standardmäßig aus)*: siehe [Editor → Als Standardprogramm](editor.md#als-standardprogramm).
- **Benachrichtigungen** (standardmäßig an) laufen über den Benachrichtigungsdienst des Desktops (D-Bus).

## API-Schlüssel der Chat-Server
API-Schlüssel landen nie im Klartext in einer Datei:
- Mit einem **Schlüsselbund des Systems** (Secret Service: GNOME Keyring, KWallet, KeePassXC …) legt Paneldeck dort einen zufälligen Schlüssel ab („Paneldeck – API key encryption“) und speichert die API-Schlüssel damit verschlüsselt in `settings.json`. Der Schlüsselbund fragt evtl. nach dem Entsperren.
- **Ohne Schlüsselbund** fragt Paneldeck nach einem **Master-Passwort** – erst beim ersten Zugriff auf einen Schlüssel (Schlüssel speichern, Chat mit einem Server mit Schlüssel), nie beim Start; Autostart und Tray bleiben still. Das Passwort bleibt bis zum Beenden im Speicher und wird nirgends gespeichert. Ohne es lassen sich gespeicherte Schlüssel nicht mehr lesen (Schlüssel neu eingeben).

## Selbst-Update (AppImage)
Die AppImage aktualisiert sich wie die portable Windows-Version: Die neue `.AppImage` wird von GitHub geladen, **gegen `SHA256SUMS.txt` geprüft**, an die Stelle der alten gesetzt (die bleibt als `.old`, bis die neue Version gestartet ist) und Paneldeck startet neu. Ehrlich gesagt: Die Prüfsumme schützt vor **Übertragungsfehlern und unvollständigen Downloads, nicht vor einem manipulierten Release** – eine eigene Signatur gibt es nicht. `.deb`, `.rpm` und der Tarball melden eine neue Version nur mit Link; sie werden über die Paketverwaltung bzw. von Hand aktualisiert.

## Agenten-Schnittstelle (MCP)
Funktioniert wie unter Windows. Der Hub ermittelt den aufrufenden Prozess selbst (Besitzer der TCP-Verbindung aus `/proc/net/tcp` und `/proc/<pid>/fd` und sein Prozessbaum). Ein Aufrufer, der sich nicht bestimmen lässt, wird **abgewiesen**.
- Zu einer Sitzung gehört ein Aufrufer nur, wenn er ihre Shell oder einer ihrer Nachfahren ist.
- Paneldeck ist *Child Subreaper*: Ein Programm, das sich von einer Sitzung löst (`setsid`, `nohup … &`, doppelter Fork, auch mit geleerter Umgebung), hängt danach unter Paneldeck statt unter init. Es gilt dann als „gehört zu Paneldeck, aber zu keiner nachweisbaren Sitzung“ und ist wie unter Windows eingeschränkt (schreibt in keine Kette, startet keine Agenten) – nie als externer Aufrufer.
- Jede Sitzung hat zusätzlich eine Markierung in der Umgebung. Jedes Programm desselben Benutzers kann sie lesen und kopieren; deshalb kann sie einen Aufrufer nur *einschränken*, ihm nie eine Sitzung geben.
- Der Prozessbaum muss bis init vollständig sein; ein Aufrufer mit einer Lücke im Baum (Vorfahre gerade beendet, neu vergebene Prozess-ID) wird abgewiesen, nie als externer Aufrufer gewertet. Aufrufer in einer kurzlebigen systemd-Unit mit dem Standardnamen (`systemd-run`, Unit `run-*`), die nach dem Start von Paneldeck entstand, und Aufrufer mit der Markierung einer Sitzung eines früheren Paneldeck-Laufs sind ebenfalls eingeschränkt; eine Unit mit eigenem Namen (`systemd-run --unit=…`) wird nicht erkannt und gilt als externer Aufrufer – wie die anderen Wege über schon laufende Programme.
- Grenzen (wie WMI oder die Aufgabenplanung unter Windows): Eine Anfrage, die über ein schon vorher laufendes Programm weitergereicht wird – ein ssh-ControlMaster (`ssh -O forward`), ein tmux-/screen-Server, ein VS-Code-Server, ein Container mit dem Netz des Hosts (`docker --network host`) – oder die ein Dienst startet, der die Markierung entfernt (`at`, D-Bus-Aktivierung), sieht wie ein externer Aufrufer aus. Wie unter Windows ist das keine Grenze gegen feindliche Programme desselben Benutzers, siehe [Agenten-Schnittstelle](agent-interface.md).

## Grenzen (2.5.0)
- Dateidialoge (Export, Import, Ordner wählen) laufen über das XDG-Desktop-Portal (GNOME, KDE und die meisten Desktops). Ohne Portal (z. B. ein reiner Fenstermanager) öffnen sie sich nicht; Exporte landen dann im Datenordner.
- Claude-Code-Hooks: Claude Code führt sie mit `/bin/sh` aus, egal welche Shell du nutzt (bash, zsh, fish); der Befehl setzt den Pfad des Programms (bei der AppImage die `.AppImage`-Datei) dafür in Anführungszeichen. `~/.claude` kommt aus `$HOME` (bzw. `$CLAUDE_CONFIG_DIR`).
- Ein Bild aus der Zwischenablage einfügen (Strg+V ins Terminal) nutzt X11 (unter Wayland über XWayland).
- macOS: siehe [macOS](macos.md) (experimentell).
