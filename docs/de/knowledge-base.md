[← README](../../README.de.md) · [English](../en/knowledge-base.md) · **Deutsch**

# Wissensdatenbank

Die **Wissensdatenbank** (seit 3.8.0) macht Bücher und Dokumente durchsuchbar – für lokale Modelle im eingebauten [Chat](chat.md) und, nur lesend, für Agenten über die [Agenten-Schnittstelle](agent-interface.md#wissensdatenbank). Alles bleibt auf diesem Rechner und geht offline. Die Originale werden nur verknüpft, nie kopiert.

Sie ist **standardmäßig aus**. Einschalten unter *Einstellungen → Modelle → Wissensdatenbank* und verwalten im [Reiter Local AI](local-ai.md) → **Wissen** (seit 3.9.0; davor ein Fenster hinter dem Bücher-Knopf der Seitenleiste). Beim ersten Mal zeigt Paneldeck einen kurzen Hinweis zum Urheberrecht: Importiere nur, was du nutzen darfst.

## Datenbanken und Projekte

- Eine **Datenbank** ist eine Sammlung von Dokumenten mit eigenen Einstellungen. Jede Datenbank ist eine SQLite-Datei in `knowledge/` im Datenordner; `knowledge/bases.json` listet sie. Das innere Format dieser Dateien ist intern und kann sich ändern.
- Eine Datenbank gehört zu einem **Projekt** der Seitenleiste oder zu **Allgemein**. Neue Datenbanken landen in Allgemein; das Projekt ändert man in den Einstellungen der Datenbank. Die Ansicht filtert mit denselben Projekt-Pillen wie die Seitenleiste und beginnt beim aktiven Projekt.
- **Privat**: Eine Datenbank oder ein einzelnes Dokument kann privat sein. Agenten sehen es nicht (es wirkt, als gäbe es es nicht), im eigenen Chat ist es nutzbar.
- **Sicherung**: Datenbanken sind nur in der [Komplett-Sicherung](data-and-backups.md), wenn *In die Komplett-Sicherung aufnehmen* angekreuzt ist. Die Originaldateien sind nie dabei.

## Importieren

Dateien auf die Ansicht ziehen oder *Dateien hinzufügen …* wählen. Über MCP lässt sich nichts importieren.

| Format | Was gelesen wird | Quelle |
|---|---|---|
| PDF | die Textebene (Parser in reinem Rust, in einem eigenen Prozess) | Seite; Kapitel aus dem Inhaltsverzeichnis |
| EPUB | die Kapitel in Lesereihenfolge | Kapitel (Überschriften) |
| TXT | der Text (UTF-8, UTF-16 mit BOM oder Windows-1252) | Kapitel bei Zeilen wie „Kapitel 3“ |
| Markdown | der Text | Kapitel aus Überschriften `#`–`###` |
| JPG, PNG | das Bild, beschrieben von einem Bildmodell | – |

- **Bilder**: Abbildungen in PDF und EPUB sowie Bilddateien beschreibt ein Modell mit Bildverständnis. PDF-Seiten ohne Textebene (Scans) liest das Bildmodell Seite für Seite. Ohne Bildmodell werden Bilder übersprungen, das Dokument zeigt wie viele. Bilder in Formaten ohne Decoder (JBIG2, CCITT, JPEG 2000) werden ebenfalls übersprungen.
- **Zerlegung**: Der Text wird nach Struktur (Kapitel, Absätze, Sätze) in Abschnitte von etwa 800 Tokens mit 15 % Überlappung geteilt. Beide Werte, die Zahl der erzeugten Fragen und die Extras lassen sich je Datenbank ändern; sie gelten für neue Importe.
- Dieselbe unveränderte Datei wird nicht doppelt gelesen; *Neu einlesen* (↻) importiert ein Dokument erneut.

## Arbeit im Hintergrund

Die Volltextsuche geht gleich nach dem Import. Die langsamen Schritte laufen nacheinander in einer Warteschlange im Hintergrund:

1. **Bilder** (Bildmodell),
2. **Einbettungen** (nur mit Einbettungsmodell),
3. **Extras**: bis zu 10 (Standard 3) erzeugte Fragen und Stichwörter je Abschnitt,
4. **Kapitel-Zusammenfassungen**.

Extras und Zusammenfassungen schreibt das Textmodell der Datenbank – standardmäßig das zuletzt genutzte Chat-Modell – in der Sprache des Buchs. Die Warteschlange lässt sich pausieren, je Datenbank abbrechen, Fehlgeschlagenes wiederholen. Sie läuft nach einem Neustart weiter.

## Suche

- **Volltext** (SQLite FTS5) geht immer.
- **Vektoren**: Mit einem Einbettungsmodell bekommt jeder Abschnitt einen Vektor, und die Suche ist **hybrid** – beide Trefferlisten werden zusammengeführt (Reciprocal Rank Fusion).
- Einbettungsmodelle: eine **verwaltete llama.cpp-Instanz** mit `--embedding` und einer selbst gewählten GGUF-Datei (Vorschlag bge-m3; nichts wird heruntergeladen), **Ollama** oder ein **OpenAI-kompatibler Server** auf diesem Rechner oder im eigenen Netz. Nie Cloud-Dienste.
- Die llama.cpp-Einbettungs-Instanz erscheint als eigener Eintrag `embedding: <Datei>` in der Prozessliste und zählt bei *Höchstens geladen* und der Speicherprüfung mit.
- **Ein Wechsel des Einbettungsmodells** macht die vorhandenen Vektoren unbrauchbar. Die Ansicht sagt das und bietet *Neu aufbauen …* an, das vorher die geschätzte Dauer nennt. Bis dahin geht die Volltextsuche weiter.

## Im Chat

Im Kopf eines Chats wählt der Knopf 📚 Datenbank und Modus:

- **Automatisch beilegen** (Standard): Zu jeder Frage werden die besten Abschnitte (Standard 5; *Einstellungen → Modelle → Wissensdatenbank*) gesucht und an den Systemprompt gehängt. Platz dafür ist im Kontext reserviert.
- **Modell sucht selbst**: Das Modell bekommt für diese Unterhaltung die Werkzeuge `search_knowledge` und `read_knowledge` (braucht Werkzeug-Unterstützung).

Antworten zitieren wie `[Buch, Kapitel, S. 12]`. Eine aufklappbare Liste **Quellen** unter der Antwort zeigt die genutzten Abschnitte; ein Klick öffnet die Textstelle mit ihren Nachbarn.

Private Dokumente der gewählten Datenbank werden nur in eigenen Unterhaltungen genutzt – nicht, wenn ein Agent die Runde ausgelöst hat.

## Im Agentenmodus

In einem Chat im [Agentenmodus](chat.md#agentenmodus) dürfen der Hauptagent und seine Subagenten Explore und Plan die Wissensdatenbank selbst durchsuchen: Sobald die Wissensdatenbank eingeschaltet ist und der Chat mindestens eine Datenbank sehen darf, bekommen sie `list_knowledge_bases`, `search_knowledge` und `read_knowledge` – nur lesend, ohne Freigabe und ohne Haken am Modell. General-Subagenten bekommen sie nie. Sie sehen, was der Chat sieht: Datenbanken von Projekten, die der Chat lesen darf, und – wenn du im Kopf des Chats eine private Datenbank gewählt hast – auch diese (ihre privaten Dokumente nur, wenn kein externer Agent den Lauf gestartet hat).

## Für Entwickler: Such-API (#328)

Der lokale Agentenmodus (#328) ruft die drei Werkzeuge über den normalen Werkzeug-Weg des Chats auf (Aufrufer = der Chat; `AgentEnv::knowledge_agent`, `AgentRole::permits`). Andere Aufrufer in der App nutzen `crate::knowledge::api`:

- `App::knowledge_ctx(caller, how, chosen) -> Ctx` baut die Sicht eines Aufrufers: nur Datenbanken, für deren Projekt der Aufrufer mindestens die Stufe Lesen hat; Privates nur für die gewählte Datenbank des eigenen Chats.
- `api::list(&ctx)`, `api::search(&ctx, query, mode, limit, base, document) -> Found`, `api::read(&ctx, base, chunk, neighbours)` und `api::run_tool(&ctx, tool, args)` (die drei MCP-Werkzeuge als JSON). Alle blockieren: in einem Hilfsthread aufrufen; `ctx.cancel` bricht eine laufende Einbettung ab.
- `api::auto_context(&ctx, base, frage, n)` liefert den Auszugsblock für einen Prompt und die `SourceRef`s für eine Quellenliste.
- Ergebnisse enthalten importierten Text und Modellausgaben: als nicht vertrauenswürdige Daten behandeln.
