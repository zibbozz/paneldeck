[← README](../../README.de.md) · [English](../en/windows.md) · **Deutsch**

# Mehrere Fenster und der leere Terminal Hub

## Einen Reiter in einem neuen Fenster öffnen
**Strg+Klick** auf einen Reiter der Fensterleiste (*Terminal Hub* oder *Todo-Liste*) wechselt nicht den Reiter, sondern öffnet ein **neues Fenster** mit diesem Reiter. Die Tooltips der Reiter weisen darauf hin („Strg+Klick: in neuem Fenster öffnen“).

- Ein neues Fenster öffnet sich leicht versetzt, gleich groß, mit eigener Fensterleiste und seiner [Nummer](#fensternummern) im Titel („#2 · Paneldeck“; mit fokussierter Sitzung „#2 · <Sitzung> – Paneldeck“). Es lässt sich wie das Hauptfenster verschieben, maximieren, in der Größe ändern und minimieren (das Snap-Layouts-Menü von Windows 11 gibt es nur am Hauptfenster).
- Alle Fenster laufen im **selben Prozess**: Sie nutzen denselben Datenordner und dasselbe Profil und teilen sich Einstellungen, Datenbank, Tray, Agenten-Schnittstelle und Sicherungen. Ein weiteres Fenster ist keine neue Instanz (anders als ein [Profil](command-line.md#profile-und-mehrere-instanzen)).
- Ein **Terminal-Hub-Fenster hat eigene Sitzungen**: eigene Seitenleiste, eigenes Layout, aktives Projekt und eigener Reiter. Ein neues Terminal-Hub-Fenster startet **leer**; Sitzungen, die du dort anlegst oder teilst, erscheinen nur in diesem Fenster. Sitzungen zwischen Fenstern verschieben geht in 2.1.0 nicht.
- Ein **Todo-Listen-Fenster** zeigt dieselben Daten wie das Hauptfenster: Eine Karte oder ein Ticket, das in einem Fenster angelegt oder geändert wird, erscheint sofort in den anderen.
- Jedes Fenster behält seine eigene Ansicht: Reiter, Scroll-Positionen, Textfelder, offene Dialoge und Akzentfarbe gehen nicht auf andere Fenster über; ein *Rückgängig*-Hinweis wirkt in seinem eigenen Fenster.

## Fensternummern
*(Seit 3.12.1.)* Jedes Paneldeck-Fenster hat eine Nummer. Das Hauptfenster ist immer **1**, weitere Fenster zählen ab **2**.

- **Im Titel:** Solange mehr als ein Fenster offen ist, zeigen Fensterleiste, Taskleiste und Alt+Tab die Nummer vor dem Titel – `#1 · …` beim Hauptfenster, `#2 · …` beim nächsten. Schließt das letzte weitere Fenster, verschwindet die Nummer. Abgedockte Terminals und das Einstellungsfenster haben keine.
- **Ein neues Fenster bekommt die kleinste freie Nummer.** Schließt du Fenster 2, während Fenster 3 offen ist, wird das nächste neue Fenster wieder 2. Offene Fenster behalten ihre Nummer, auch nach einem Neustart.
- **Für Agenten** ist dieselbe Nummer die `window_id` („öffne das in Fenster 2“) – siehe [Agenten](#agenten).

## Wo Dateien und Tickets aufgehen
*(Seit 3.12.1.)* Alle Fenster teilen sich denselben Editor und dieselbe Todo-Liste; nur der Reiter gehört jedem Fenster selbst. Welches Fenster zeigt, was du anklickst, entscheidet die Reihenfolge unten. Sie gilt für:

- **Dateien im Terminal**, die per Strg+Klick im [Editor](editor.md) öffnen: Pfade in Linux-Schreibweise in Git-Bash- und WSL-Sitzungen (`/c/work/a.txt`, `~/a.txt`, `src/main.rs:12`). In PowerShell und cmd zählen nur `~/…` und `/mnt/c/…` dazu; Windows-Pfade (`C:\…`) und relative Pfade öffnen dort weiter im Standardprogramm, ebenso alle Pfade unter Linux und macOS;
- **Tickets**: der Ticket-Chip einer Sitzung (Seitenleiste und Kopfzeile des Bereichs) und Ticket-Treffer in der Befehls-Palette.

Die Reihenfolge:

1. Das angeklickte Fenster zeigt den passenden Reiter (Editor bzw. Todo-Liste) schon: Es öffnet sich gleich dort.
2. Ein anderes Fenster zeigt ihn: Das **zuletzt benutzte** davon kommt nach vorn – auch wenn es minimiert ist – und bekommt die Tastatur. Das angeklickte Fenster bleibt, wie es ist; dein Terminal bleibt also zu sehen.
3. Kein Fenster zeigt ihn: Das angeklickte Fenster wechselt den Reiter, wie bisher.

`paneldeck --edit <Datei>` und *In Paneldeck öffnen* im Explorer haben kein angeklicktes Fenster; für sie gilt dieselbe Reihenfolge ab dem Hauptfenster. Ein Klick in einem [abgedockten](terminals.md) Terminal geht vom Fenster aus, zu dem die Sitzung gehört.

## Über Fenster hinweg arbeiten
- Befehls-Palette und Verweise finden Sitzungen aller Fenster: Wählst du im Hauptfenster eine Sitzung von Fenster 2, kommt Fenster 2 mit dieser Sitzung nach vorn. Dasselbe gilt für den Terminal-Chip eines Tickets.
- Eine aus Fenster 2 abgedockte Sitzung kehrt nach Fenster 2 zurück, wenn ihr abgedocktes Fenster geschlossen wird.
- Hinweise einer Sitzung (fertig, Freigabe nötig) erscheinen in ihrem eigenen Fenster, und der Taskleistenknopf dieses Fensters blinkt.
- Mit *Schließen → Tray* kann das Hauptfenster im Tray verschwinden, während die anderen Fenster offen bleiben und sich weiter aktualisieren.

## Schließen und Wiederherstellen
- Beim Schließen eines weiteren Fensters **fragt Paneldeck immer nach** („Fenster schließen?“), wenn darin noch Sitzungen laufen, eine seiner Sitzungen abgedockt ist oder eine Sitzung einen Git-Worktree hat – auch bei ausgeschaltetem *Schließen bestätigen*, weil ein ganzes Fenster viele Sitzungen auf einmal beendet:
  - die Rückfrage nennt die Anzahl der noch laufenden Sitzungen; **Fenster schließen** beendet sie;
  - **abgedockte Sitzungen** bleiben in ihren eigenen Fenstern offen und gehören danach zum Hauptfenster;
  - **Sitzungen mit Git-Worktree** werden nie still geschlossen: Jede hat einen Knopf **Schließen …**, der die gewohnte Worktree-Rückfrage öffnet (Worktree behalten, entfernen oder mergen). *Fenster schließen* bleibt gesperrt, bis sie geschlossen sind.

  - **Hintergrundprogramme**, die Sitzungen des Fensters gestartet haben und die weiterlaufen würden (z. B. ein Editor oder Browser, siehe [Sitzungen schließen und Hintergrundprogramme](terminals.md#sitzungen-schließen-und-hintergrundprogramme)), werden aufgelistet; die Knöpfe heißen dann *Schließen, weiterlaufen lassen* und *Schließen, alle beenden* (nach 3 Sekunden frei; beendet sie sofort, ohne zu speichern).

  *Abbrechen* (oder `Esc`) lässt das Fenster offen. Ein Fenster ohne Sitzungen (oder nur mit beendeten Sitzungen) schließt ohne Nachfrage.
- **Das Hauptfenster zu schließen, schließt alle Fenster** (mit *Schließen → Tray* geht es stattdessen in den Tray).
- Beendest du Paneldeck mit offenen weiteren Fenstern, stellt der nächste Start sie an Position und in Größe wieder her, mit ihren Sitzungen. Liegt die gespeicherte Lage auf keinem Monitor mehr, wird das Fenster auf einen sichtbaren Monitor gesetzt. Wiederhergestellte Fenster nehmen dem Hauptfenster nicht den Fokus, und startet Paneldeck im Tray (`--tray`, *Mit Windows starten*), bleiben sie verborgen, bis das Hauptfenster angezeigt wird.
- Die Fenster stehen in `state.json` (Feld `extra_windows` und `window` je Sitzung; dort ist das Hauptfenster 0, weitere zählen ab 1). Ein älteres Paneldeck (2.0.0) liest diese Datei weiterhin und zeigt alle Sitzungen im Hauptfenster.

## Agenten
Ein Agent bleibt in dem Fenster, in dem er läuft: Sitzungen, die er anlegt, und Dateien, die er zeigt, erscheinen dort. Bei einem Chat mit einem lokalen Modell ist das das zuletzt benutzte Fenster, das den Chat zeigt; Agenten außerhalb von Paneldeck nutzen Fenster 1. Nur wenn du ein anderes Fenster nennst („starte den Server in Fenster 2“), gibt der Agent dessen Nummer als `window_id` an `create_session` oder `editor_open`; welche Fenster offen sind, sagt ihm `list_windows`. Eine Nummer, die es nicht gibt, liefert `window_not_found`, und es wird nichts angelegt oder geöffnet. Agenten nehmen nie die Tastatur und holen nie ein Fenster nach vorn; das Fenster ändert nie das Projekt oder die Rechte einer Sitzung.

`list_sessions` meldet das Fenster jeder Sitzung doppelt: `window_id` ist die Nummer im Titel (1 = Hauptfenster), `window` das ältere Feld, das ab 0 zählt (0 = Hauptfenster). `focus_session` zeigt eine Sitzung in ihrem eigenen Fenster. Ein `screenshot` einer Sitzung in einem anderen Fenster liefert `not_visible` mit einer Erklärung. Siehe [Agenten-Schnittstelle](agent-interface.md).

## Der leere Terminal Hub
Paneldeck **startet immer ohne offenes Terminal**, wenn nichts wiederherzustellen ist (erster Start oder alle Sitzungen geschlossen). Stattdessen zeigt der leere Terminal Hub mittig einen Hinweis mit **Neues Terminal** (im Claude-Modus auch **Neue Claude-Sitzung …**) und den Kürzeln für Palette, neue Sitzung und Teilen – in deiner Sprache und mit deinen eigenen Tastenbelegungen.

- Sitzungen des letzten Laufs werden wie bisher wiederhergestellt; es öffnet sich kein zusätzliches Terminal.
- Schließt du das letzte Terminal, kommt der leere Hub zurück.
- Auch ein neues Terminal-Hub-Fenster (Strg+Klick) startet leer.
- Hat das aktive Projekt eines Fensters keine Sitzungen, sagt der Hinweis das.
