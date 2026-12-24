[← README](../../README.de.md) · [English](../en/local-ai.md) · **Deutsch**

# Der Reiter Local AI

Seit 3.9.0 steht alles rund um lokale Modelle in einem Reiter: **Local AI**, an zweiter Stelle in der Fensterleiste, direkt nach dem Terminal Hub (Chip-Symbol, **Alt+Umschalt+2** oder **Strg+2**). Der Terminal Hub zeigt nur noch Terminals; deine Chats, Modelle, Systemprompts und Wissensdatenbanken sind hier. An deinen Daten ändert sich nichts: Chats bleiben in ihren Projekten und Ordnern, und die [Agenten-Schnittstelle](agent-interface.md) verhält sich wie bisher.

## Ansichten

Eine Zeile Pillen oben wechselt die Ansicht:

| Ansicht | Was sie zeigt |
|---|---|
| **Chats** | links die Chat-Liste, rechts ein Chat – siehe [Chats mit lokalen Modellen](chat.md) |
| **Modelle** | alle Modelle deiner Server, Speicher, Startwerte |
| **Prompts** | die Bibliothek der Systemprompts |
| **Wissen** | die [Wissensdatenbank](knowledge-base.md) |
| **Bilder** | Bilder erzeugen mit stable-diffusion.cpp (seit 3.10.0) |
| **Galerie** | die erzeugten Bilder (seit 3.10.0) |

- **Alt+1 … Alt+6** (macOS **Cmd+1 … 6**) und **Strg+Bild↓ / Strg+Bild↑** wechseln die Ansicht – nur im Reiter.
- Die Pille *Chats* zählt Chats, die **auf deine Freigabe warten**; solange einer wartet, bekommt das Reitersymbol in der Fensterleiste einen gelben Punkt – auch aus dem Terminal Hub sichtbar. Die Pille *Wissen* zeigt den **Fortschritt beim Indexieren**, die Pille *Bilder* die Zahl laufender und wartender Bildaufträge. Ein fertiges, noch nicht gesehenes Bild setzt einen Punkt in Akzentfarbe an das Reitersymbol und an *Galerie*.
- Die **Speicheranzeige** oben rechts zeigt, wie voll Grafikspeicher (GPU) und Arbeitsspeicher sind, in jeder Ansicht. Sie misst etwa alle 2 Sekunden, solange der Reiter offen ist; der GPU-Teil braucht einen llama.cpp-Server mit GPU-Build (Vulkan oder CUDA). Ein Klick öffnet *Modelle*. Schmale Fenster lassen die Zahlen weg (sie stehen im Tooltip), sehr schmale die ganze Anzeige.
- **Optionen …** führt zu den Einstellungsseiten der Modelle: Server und Build, Werkzeuge, Kompaktieren, Systemprompts, Agentenmodus, Wissensdatenbank, Bilderzeugung.
- **Strg+Klick** auf den Reiter öffnet ein neues Fenster in derselben Ansicht; danach hat jedes Fenster seine eigene Ansicht und Auswahl.
- Die Befehls-Palette kennt *Local AI: Chats*, *Local AI: Modelle* usw.

## Chats

- Links: **Neuer Chat**, die Projekt-Pillen (die Zahl zählt die Chats je Projekt), ein Filter nach **Name, Modell oder #Tag** (**Strg+F**), die Chats (Ordner als aufklappbare Gruppen, Agenten-Chats mit der Marke *Agent*) und unten **Geladene Modelle**: jedes geladene Modell mit Zustand und **⏻** zum Entladen (ein Modell, das gerade antwortet, bleibt geladen). *Alle in „Modelle“ zeigen* öffnet die Modelle mit dem Filter *Geladen*.
- Rechts: **ein Chat** in einer Spalte von höchstens 880 pt. Sein Kopf zeigt Zustand, Name und ID und **Chips** für das Modell (öffnet *Modelle* bei diesem Modell), den Systemprompt des Chats (öffnet *Prompts*) und die Wissensdatenbank (Datenbank und Modus wählen), dann den Füllstand, *In eigenem Fenster öffnen* und ein Menü (Umbenennen, Tags, ID kopieren, Schließen).
- **Agentenmodus:** unter dem Kopf eine Zeile mit To-dos, Freigaben, Grenzen und dem Schalter **Im Projektordner ohne Nachfrage** (Standard aus); während eines Laufs zeigt eine **Statuszeile über der Eingabe** *Agent · Schritt 12/50 · 3 Dateien geändert · 4:12 · 41.2k Tokens · arbeitet* mit **■ Stopp**.
- **Strg+Klick** auf einen Chat (oder der Fenster-Knopf in seinem Kopf) öffnet ihn in einem neuen Fenster. Ein Chat darf in mehreren Fenstern zugleich offen sein; sie zeigen dieselbe Unterhaltung.
- Im Reiter öffnet **Strg+Umschalt+T** (das Kürzel *Neue Sitzung*) *Neuer Chat*; im Terminal Hub bleibt es *Neue Sitzung*. Die Kürzel *nächste/vorige Sitzung* wechseln zwischen den Chats.
- Der Terminal Hub behält seinen Knopf **Neuer Chat**: nach *Chat beginnen* wechselt Paneldeck zu Local AI mit dem neuen Chat.

## Modelle

- Oben ein **Speicherband** je Gerät (jede Grafikkarte und der Arbeitsspeicher): wie viel frei ist.
- Links alle Modelle, **nach Server gruppiert**, mit Suchfeld und den Filtern **Alle · Geladen · Sprache · Einbettung · Bild**. Jedes llama.cpp-Modell zeigt seinen Zustand oder eine grobe Schätzung: *passt*, *knapp* oder *passt nicht*.
- Unter den Servern die Gruppe **Bildmodelle**: Checkpoints, LoRAs, VAE, Hochskalierer und Embeddings aus den Modellordnern (siehe [Bilder](#bilder)). Pickle-Dateien (`.ckpt`, `.pt`, `.pth`, `.bin`) stehen als abgelehnt mit Grund darin. Die Details zeigen Familie, Art, Format, Datentyp und Größe, **In Bilder verwenden**, **Jetzt entladen** (solange ein `sd-server` das Modell geladen hat) und **In GGUF umwandeln** (q8_0, q5_K, q4_K; vorher wird der Platzbedarf gezeigt, das Original bleibt).
- Rechts das gewählte Modell: bei llama.cpp **Laden / Entladen / Neu starten**, die [Speicher-Vorschau](chat.md) mit Empfehlung, die Startwerte **Kontextlänge, GPU-Schichten, parallele Plätze** und **Experten auf der CPU** (nur MoE-Modelle), der **Standard-Systemprompt** und die Prozesszeile (Kennung, Port, Build, Kontext). Ollama und OpenAI-kompatible Server laden und entladen selbst – diese Knöpfe sind ausgegraut.
- Geändert werden dieselben Einstellungen wie unter *Einstellungen → Modelle → Server & Modelle*. **Alle Optionen …** öffnet diese Seite mit dem Modell aufgeklappt.

## Prompts

- Die Bibliothek deiner **Systemprompts**: *Neuer Prompt*, *Importieren …* (Paneldeck-JSON oder `.txt`/`.md`), *Alle exportieren …*, Suche.
- Die Liste zeigt, für wie viele Modelle ein Prompt der Standard ist. Der Editor speichert **ausdrücklich**: die Marke *ungespeicherte Änderungen* zeigt offene Änderungen, **Speichern** (oder **Strg+S**) speichert sie, **Änderungen verwerfen** nimmt sie zurück. *Duplizieren*, *Exportieren …* und *Löschen …* (mit Rückfrage) stehen daneben; die Chips unter *Standard für* öffnen das Modell in *Modelle*.
- Wer mit ungespeicherten Änderungen zu einem anderen Prompt wechselt, wird erst gefragt: *Speichern*, *Verwerfen* oder *Abbrechen*.
- Der Umschalter **Systemprompts | Bildstile** zeigt die [Bildstile](#bildstile).

## Wissen

Die [Wissensdatenbank](knowledge-base.md) als Ansicht: links die Projekt-Pillen (*Allgemein* zuerst), ein Feld zum **Anlegen** einer Datenbank im gewählten Bereich, die Datenbanken mit Zustand (*bereit*, *indexiert 38 %*, *angehalten*, *Fehler*) und die Hintergrund-Warteschlange; rechts die gewählte Datenbank. Dateien, die du auf die Ansicht ziehst, kommen in die gewählte Datenbank.

## Bilder

Seit 3.10.0 erzeugt Paneldeck Bilder mit [stable-diffusion.cpp](https://github.com/leejet/stable-diffusion.cpp) auf deinem Rechner – offline; heruntergeladen wird nur auf Klick (stable-diffusion.cpp selbst, das CUDA-Paket für Bilder), nie Modelle. **Die Verantwortung für erzeugte Bilder liegt bei dir; Paneldeck filtert keine Inhalte.**

- **stable-diffusion.cpp:** Full-Installer und Full-ZIP (Windows) bringen es mit. Sonst lädt **stable-diffusion.cpp installieren** (in *Bilder* und unter *Einstellungen → Modelle → Bilderzeugung*) genau den in Paneldeck festgelegten Build aus dem offiziellen Release und prüft seinen SHA-256 – Windows: CPU- und Vulkan-Build neben Paneldeck (`sdcpp\`), Linux (x86_64): CPU- und Vulkan-Build, macOS (Apple Silicon): Metal-Build, beide in den Datenordner (`paneldeck-data/sdcpp/`). Ist ein anderer Build installiert, heißt der Knopf **stable-diffusion.cpp aktualisieren**.
  - Bekanntes Problem: Auf manchen NVIDIA-Grafikkarten (getestet: RTX 5070 Ti) stürzt der Vulkan-Build `master-1203` beim Start seines Grafik-Backends ab (Fehler `0xC0000005`). Dort den Build *CUDA* (mit dem *CUDA-Pack für Bilder*) oder *CPU* wählen.
- **CUDA (Windows, NVIDIA):** unter *Einstellungen → Modelle → Bilderzeugung* den Build *CUDA* wählen; **CUDA für Bilder installieren** lädt dann das CUDA-Paket für Bilder (etwa 1 GB, `sdcpp\cuda`) aus dem Release deiner Paneldeck-Version. Paneldeck prüft den NVIDIA-Treiber (mindestens 527.41, empfohlen 572.61) und startet bei fehlendem oder zu altem Treiber mit Hinweis den CPU-Build.

- **Modelle:** `.safetensors`- oder `.gguf`-Dateien legst du selbst in den Modellordner – standardmäßig `paneldeck-data\models` mit den Unterordnern `checkpoints`, `loras`, `vae`, `upscale` und `embeddings`. Weitere Ordner (etwa die von ComfyUI oder A1111) fügst du unter *Einstellungen → Modelle → Bilderzeugung* hinzu; Paneldeck liest sie, durchsucht aber nie von selbst andere Programme.
- **Eingaben (links):** die Art – *Text → Bild*, *Bild → Bild*, *Inpainting*, *Hochskalieren* –, das Bildmodell (bei der Wahl kommen die zuletzt damit benutzten Werte zurück), Prompt und Negativ-Prompt, **Stil ▾** (setzt einen Bildstil ein), **✨ Verbessern** (formuliert den Prompt mit einem geladenen Sprachmodell aus; *Verbessern rückgängig* holt den alten zurück), Größen-Vorgaben der Modellfamilie, Schritte, CFG, Seed (🎲 = zufällig, *Fixieren* übernimmt den Seed des letzten Bildes), Anzahl (Bilder je Durchgang) und Varianten (Durchgänge mit fortlaufendem Seed). **Erweitert** hat Sampler, Scheduler, Clip-Skip, VAE, LoRAs mit Stärke, VAE in Kacheln und bei Flux die Führung. *Bild → Bild* und *Inpainting* brauchen ein Eingabebild; fürs Inpainting öffnet **Maske malen …** einen Pinsel (weiß = neu erzeugen).
- **Erzeugen** (**Strg+Eingabe**) stellt den Auftrag vor deine eigenen wartenden, **In Warteschlange** (**Strg+Umschalt+Eingabe**) ans Ende. Aufträge von Agenten warten immer hinter deinen.
- **Vorschau (Mitte):** Stufe, Schritt, Bildnummer und Restzeit, beim Erzeugen mit Live-Vorschau; danach das Ergebnis (ein Klick öffnet es in der Galerie). Passen Bildmodell und ein geladenes Sprachmodell nicht zusammen in den Speicher, fragt ein **Band** über der Vorschau: *Sprachmodell vorübergehend entladen* (es wird wieder geladen, sobald die Warteschlange leer ist), *Trotzdem erzeugen* oder *Abbrechen*.
- **Warteschlange (rechts; unter etwa 1100 pt ein Knopf):** der laufende Auftrag, die wartenden (↑ ↓ umsortieren, abbrechen), die fertigen (ein Klick zeigt das Ergebnis), **Anhalten** und das geladene Bildmodell mit **Jetzt entladen**. Der `sd-server` wird nach 10 Minuten Leerlauf entladen (Einstellung) und steht in der Prozessliste als `sdcpp-<n>`.
- **Ein Bild hineinziehen** (auf *Bilder* oder *Galerie*): seine Parameter werden übernommen (PNGs von Paneldeck und A1111; Modell und LoRAs werden nach Namen gesucht, fehlende genannt); ein Bild ohne Parameter wird Eingabebild für *Bild → Bild*.

Seit 3.11.0:

- **Weitere Ordner und Familien:** `controlnet` für ControlNet-Modelle und `text_encoders` für CLIP-L, CLIP-G, T5-XXL und Sprachmodell-Encoder (Qwen3, Qwen2.5-VL …). Reine Diffusionsdateien (SD3, Flux, Z-Image, Flux.2, Chroma, Qwen-Image) bekommen ihre Encoder automatisch von dort (nach Dateikopf oder Name) oder wie unter *Erweitert* gewählt; ein fehlender wird vor dem Laden genannt. *Erweitert* hat außerdem *Flow-Verschiebung* (0–20; Qwen-Image beginnt mit 3).
- **ControlNet** (zugeklappter Abschnitt): Modell, Vorverarbeitung *keine* oder *Canny* (Schwellen 100/200 wie in A1111), Stärke 0–2 und das Steuerbild.
- **Stufen nach dem Erzeugen** (zugeklappter Abschnitt): *Hochskalieren* (ESRGAN und/oder Lanczos), *Hires-Durchgang* (Bild zu Bild mit niedriger Stärke, bei großen Bildern in überlappenden Kacheln) und *Details nachbessern* (mit *Bereiche ziehen …* gewählte Bereiche werden größer neu gemalt und zurückgesetzt). Bis zu 8 Stufen; *Vorlage ▾* speichert, wendet an, importiert und exportiert Ketten (`chain-templates.json`).
- **Inpainting-Komfort:** Das Maskenfenster kann die Maske *umkehren* und ihr einen *weichen Rand* geben. *Nur maskierter Bereich* rechnet nur den Ausschnitt um die Maske (mit Rand) in der Grundgröße des Modells und setzt ihn zurück. **Bild erweitern …** vergrößert die Leinwand je Seite (Outpainting): Der neue Rand wird aus dem Bildrand vorgefüllt, die Maske überlappt weich ins Bild, dann malt Inpainting ihn.
- **Vergleichsraster …** (neben *In Warteschlange*): dieselben Eingaben einmal je Wert einer oder zweier Achsen – CFG, Schritte, Seed, Sampler, Scheduler, Stärke oder *Prompt S/R* (der erste Wert steht im Prompt und wird ersetzt) – mit demselben Seed; bis 12 Werte je Achse und 64 Bilder. Die Vorschau zeigt das Raster mit Beschriftung; in die Galerie kommt jedes Bild mit seinen eigenen Werten.
- **Wildcards** (Standard aus; *Einstellungen → Modelle → Bilderzeugung → Wildcards und dynamische Prompts*): `{rot|grün|blau}` wählt je Bild eine Möglichkeit, `__farbe__` eine zufällige Zeile aus `paneldeck-data\wildcards\farbe.txt` (Unterordner mit `/`; leere Zeilen und Zeilen mit `#` am Anfang zählen nicht; bis 8 Ebenen verschachtelt). Die Wahl hängt am Seed: derselbe Seed ergibt denselben Prompt. Im Bild stehen der aufgelöste Prompt und die Vorlage. Prompts von Agenten werden nie aufgelöst.

## Galerie

- Ein Raster aller erzeugten Bilder mit Suche (Prompt, Modell, Schlagwort), **★ Favoriten**, Schlagwort-Filter und **Papierkorb**. ☆ auf einer Kachel schaltet den Favoriten um.
- Klick wählt, **Strg+Klick** nimmt hinzu oder heraus, **Umschalt+Klick** wählt einen Bereich. Ab zwei gewählten Bildern erscheint eine **Aktionsleiste**: *Vergleichen* (genau zwei – nebeneinander oder mit Schieberegler), *★ Favorit*, *In den Papierkorb*, *Auswahl aufheben*.
- Rechts das gewählte Bild: Prompt, Negativ-Prompt, Modell, Seed, Größe, Werte, Herkunft, **Schlagwörter**, **Parameter übernehmen**, **Neuer Seed**, **Als Eingabebild**, **An img2img**, **An Inpainting**, **Hochskalieren**, **Bild beschreiben** (ein geladenes Sprachmodell mit Bildverständnis – llama.cpp mit mmproj-Datei – beschreibt das Bild als Prompt; *Als Prompt übernehmen* setzt ihn ein), *Datei öffnen*, *Im Ordner zeigen*, *Ohne Metadaten exportieren …* (Kopie ohne PNG-Textblöcke; die Blöcke enthalten nur Dateinamen, keine lokalen Pfade), *In den Papierkorb*. Im Papierkorb: *Wiederherstellen* und *Endgültig löschen*.
- **Aufräumen …** verschiebt Nicht-Favoriten älter als N Tage in den Papierkorb (nach Rückfrage); **Papierkorb leeren …** löscht die Dateien endgültig (nach Rückfrage).
- Die Dateien sind PNGs in `paneldeck-data\gallery\JJJJ-MM\` mit allen Parametern darin (A1111-Textblock `parameters` und JSON). Die Vollsicherung enthält immer `gallery.db`, die Bilder nur mit *Bilder der Galerie in die Vollsicherung aufnehmen*.

## Bildstile

*Prompts* → **Bildstile**: Stile ergänzen Prompt und Negativ-Prompt. `{prompt}` in einem Stil markiert, wo dein Prompt eingesetzt wird; ohne wird der Stil angehängt. Der Editor speichert ausdrücklich (**Speichern**, **Strg+S**, **Verwerfen**, *ungespeicherte Änderungen*); **Importieren …** liest Paneldeck-JSON und A1111-`styles.csv` (gleiche Stile werden übersprungen, andere mit gleichem Namen bekommen „(2)“), **Alle exportieren …** schreibt JSON. Gespeichert werden die Stile in `image-styles.json`.

## Schmale Fenster

Unter etwa 820 pt zeigen die Ansichten eine Spalte: erst die Liste, dann Chat, Modell, Prompt oder Datenbank mit **← Zurück** (auch **Esc** oder **Alt+←**); *Bilder* zeigt Eingaben, Warteschlangen-Knopf und Vorschau untereinander. Die Pillen werden zu Symbolen, wenn ihre Beschriftungen nicht passen.

## Helle Themes

Seit 3.9.0 leiten helle Themes Links und Hauptknöpfe (`link`, `chat_send`) aus der Akzentfarbe **30 % dunkler** ab, damit sie einen Kontrast von mindestens 4,5:1 erreichen. Dunkle Themes und Themes, die diese Farben selbst setzen, bleiben unverändert (siehe [Themes](themes.md)).
