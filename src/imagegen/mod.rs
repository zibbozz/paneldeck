//! Lokale Bildgenerierung, Welle 1 (#483): stable-diffusion.cpp als optionale Komponente, von Paneldeck gestartet und
//! überwacht (`sd-server` je geladenem Bildmodell, `sd-cli` für Hochskalieren und GGUF-Umwandlung). Kein egui – die
//! Oberfläche (Reiter „Local AI“, Ansichten Bilder und Galerie, #482) baut darauf auf.
//!
//! * `settings` – `settings.json` → `image_gen` (Programm, Build-Wahl, Leerlauf, Modellordner, Speicherkonflikt),
//! * `layout` – fester Aufbau des Modellordners (`models\llm`, `checkpoints`, `loras`, `vae`, `upscale`, `embeddings`,
//!   `detect`) mit Platzhaltern,
//! * `meta` – Kopf von `.safetensors`/`.gguf` lesen (nur aus der Datei, nie aus dem Netz): Familie, Art, Quantisierung,
//! * `scan` – Bildmodelle in den Ordnern finden (`.ckpt`/`.pt`/`.pth` = Pickle werden abgelehnt),
//! * `program` – wo `sd-server`/`sd-cli` liegen (eigener Pfad > Komponente `sdcpp\<build>` > PATH), Rückfall auf CPU,
//! * `params` – Parameter eines Auftrags, Prüfung, Anfrage an sd-server, A1111-Infotext lesen/schreiben,
//! * `png` – Textblöcke in PNG-Dateien (A1111 `parameters` + vollständiges JSON `paneldeck`),
//! * `queue` – Warteschlange (Erzeugen = vor die eigenen Aufträge, Warteschlange = ans Ende; Agenten immer dahinter),
//! * `memory` – Speicherbedarf schätzen und Konflikt mit geladenen Sprachmodellen erkennen (nur die Entscheidung),
//! * `server` – laufende `sd-server`-Prozesse (Job Object, Leerlauf, „Jetzt entladen“, Ausgabe, Prozessliste),
//! * `client` – HTTP an den eigenen sd-server (`/sdcpp/v1/img_gen`, Aufträge abfragen, abbrechen),
//! * `gallery` – Bilder im Datenordner (`gallery\`) und ihre Datenbank `gallery.db`,
//! * `runner` – arbeitet die Warteschlange ab (Server laden, Fortschritt, Vorschau, Abbruch, Galerie),
//! * `cli` – Aufrufe von `sd-cli` (Hochskalieren mit ESRGAN, „In GGUF umwandeln“ samt Platzbedarf),
//! * `styles` – Bildstil-Bibliothek (`image-styles.json`, Import/Export).
//!
//! Welle 2 (#484):
//! * `encoders` – Text-Encoder für Flux/SD3 ohne eigene (Ordner `text_encoders`, `--diffusion-model`),
//! * `control` – ControlNet (Modell, Steuerbild, Stärke) und die eingebaute Canny-Vorverarbeitung,
//! * `chain` – Stufen-Ketten (Hochskalieren, Hires-Durchgang in Kacheln, Details nachbessern), Vorlagen, Austausch,
//! * `agent` – MCP-Werkzeuge für Agenten (`list_image_models`, `generate_image`, `get_image_job`, `read_image`).
//!
//! Alles offline: Paneldeck lädt nie Modelle herunter; sd-server startet ohne automatische Downloads (`--autodl`
//! bleibt aus), nur auf 127.0.0.1, mit eigenem Schlüssel und ohne Medienansicht.

// Schnittstelle für den Reiter „Local AI“ (#482/#483), der in einem eigenen Schritt gebaut wird; bis dahin nutzen nur die
// Tests einen Teil davon.
#![allow(dead_code)]

pub mod agent;
pub mod chain;
pub mod cli;
pub mod client;
pub mod control;
pub mod encoders;
pub mod gallery;
pub mod layout;
pub mod memory;
pub mod meta;
pub mod outpaint;
pub mod params;
pub mod png;
pub mod program;
pub mod queue;
pub mod runner;
pub mod scan;
pub mod server;
pub mod settings;
pub mod styles;
pub mod wildcards;
pub mod xy;

#[cfg(test)]
mod tests;
