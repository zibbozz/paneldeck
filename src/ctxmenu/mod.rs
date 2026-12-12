//! Kontextmenü im Dateimanager (#525, seit 3.11.0): **eine** Gruppe „Paneldeck ▸“ mit einzeln schaltbaren Einträgen
//! (Einstellungen → Allgemein → Kontextmenü). Dieses Modul beschreibt die Einträge ([`ENTRIES`]), die Einstellung
//! ([`Settings`], `settings.json` → `context_menu`), die Aufrufe der Einträge (`paneldeck --ctx <aktion> <pfade…>`,
//! [`Call`]) und das Sammeln von Einzelaufrufen im Hub ([`Collector`]).
//!
//! Umsetzung je System (alles reine Pläne, getestet; ausgeführt wird nur auf ausdrücklichen Wunsch des Nutzers):
//! * Windows: [`windows`] – klassisches Menü als Kaskade unter HKCU (bei Windows 11 unter „Weitere Optionen anzeigen“),
//!   dazu optional das erste Windows-11-Menü über ein Sparse-Paket mit `paneldeck_shell.dll` ([`win11`]).
//! * Linux: [`linux`] – Dolphin-Servicemenüs, Nemo-Aktionen, Nautilus-Skripte, Thunar-Aktionen (`uca.xml`).
//! * macOS: [`macos`] – Finder-Schnellaktionen (experimentell).
//!
//! Agenten (MCP) ändern das Kontextmenü nie: Es gibt kein Werkzeug dafür, und die Einstellung schreibt nur die Oberfläche
//! (Entscheidung „MCP-Vollsteuerung“: Autostart/Kontextmenü/Installer sind Sicherheitsfunktionen).

// Die Pläne der anderen Systeme werden auf jedem System kompiliert (Tests), benutzt aber nur auf ihrem.
#![cfg_attr(not(test), allow(dead_code))]

pub mod linux;
pub mod macos;
pub mod windows;
pub mod win11;
#[cfg(windows)]
pub mod win11_pkg;

use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

/// Wofür ein Eintrag gilt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// Ordner (Rechtsklick auf einen Ordner oder in den leeren Bereich eines Ordners).
    Folder,
    /// Dateien.
    Files,
}

/// Dateiarten eines Datei-Eintrags.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kinds {
    Any,
    Pdf,
    Images,
    PdfOrImages,
    /// Nur die Bildformate, die das Werkzeug *Bilder → PDF* liest
    /// ([`crate::pdf_tools::convert::images_pdf::EXTENSIONS`]: JPG, JPEG, PNG, BMP, WebP).
    PdfImages,
}

/// Endungen der Bilder, die Paneldeck öffnen kann (klein, ohne Punkt).
pub const IMAGE_EXTS: [&str; 10] = ["png", "jpg", "jpeg", "gif", "bmp", "webp", "tif", "tiff", "ico", "svg"];

impl Kinds {
    /// Endungen (klein, ohne Punkt); leer = alle Dateien.
    pub fn exts(self) -> Vec<&'static str> {
        match self {
            Kinds::Any => Vec::new(),
            Kinds::Pdf => vec!["pdf"],
            Kinds::Images => IMAGE_EXTS.to_vec(),
            Kinds::PdfOrImages => std::iter::once("pdf").chain(IMAGE_EXTS).collect(),
            Kinds::PdfImages => crate::pdf_tools::convert::images_pdf::EXTENSIONS.to_vec(),
        }
    }

    /// Passt die Datei (nach Endung)?
    pub fn matches(self, path: &str) -> bool {
        let exts = self.exts();
        if exts.is_empty() {
            return true;
        }
        let ext = std::path::Path::new(path).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        exts.contains(&ext.as_str())
    }

    /// MIME-Typen (Linux-Dateimanager).
    pub fn mime(self) -> &'static [&'static str] {
        match self {
            Kinds::Any => &["all/allfiles"],
            Kinds::Pdf => &["application/pdf"],
            Kinds::Images => &["image/*"],
            Kinds::PdfOrImages => &["application/pdf", "image/*"],
            Kinds::PdfImages => &["image/jpeg", "image/png", "image/bmp", "image/webp"],
        }
    }
}

/// Anzahl markierter Elemente, für die ein Eintrag passt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Count {
    /// Genau eins.
    One,
    /// Genau zwei (Vergleichen).
    Two,
    /// Mindestens zwei (Zusammenfügen).
    AtLeastTwo,
    /// Eins oder mehr.
    Any,
}

impl Count {
    pub fn ok(self, n: usize) -> bool {
        match self {
            Count::One => n == 1,
            Count::Two => n == 2,
            Count::AtLeastTwo => n >= 2,
            Count::Any => n >= 1,
        }
    }

    /// (mindestens, höchstens) – `None` = unbegrenzt.
    pub fn range(self) -> (usize, Option<usize>) {
        match self {
            Count::One => (1, Some(1)),
            Count::Two => (2, Some(2)),
            Count::AtLeastTwo => (2, None),
            Count::Any => (1, None),
        }
    }
}

/// Untergruppe innerhalb von „Paneldeck ▸“.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sub {
    Main,
    /// „PDF ▸“.
    Pdf,
}

/// Ein Eintrag der Gruppe.
#[derive(Debug)]
pub struct Entry {
    /// Feste Kennung (in `settings.json`, in `--ctx <aktion>` und in den Schlüsselnamen) – nie umbenennen.
    pub id: &'static str,
    pub de: &'static str,
    pub en: &'static str,
    pub hint_de: &'static str,
    pub hint_en: &'static str,
    pub target: Target,
    pub kinds: Kinds,
    pub count: Count,
    pub sub: Sub,
    /// Gab es den Eintrag schon vor 3.11.0 (als einzelner Explorer-/Dateimanager-Eintrag)? Dann übernimmt das Update
    /// seinen Zustand; alle neuen sind standardmäßig aus.
    pub legacy: bool,
}

impl Entry {
    pub fn label(&self, lang: crate::state::Lang) -> &'static str {
        lang.t(self.de, self.en)
    }

    pub fn hint(&self, lang: crate::state::Lang) -> &'static str {
        lang.t(self.hint_de, self.hint_en)
    }

    /// Nimmt der Aufruf mehrere Pfade auf einmal (`--ctx`)? `--open`/`--edit` nehmen genau einen.
    pub fn multi(&self) -> bool {
        !matches!(self.id, "terminal" | "claude" | "open")
    }

    /// Argumente des Aufrufs vor den Pfaden (ohne Programm und Instanz-Argumente).
    pub fn args(&self) -> Vec<String> {
        match self.id {
            "terminal" => vec!["--open".into()],
            "claude" => vec!["--claude".into(), "--open".into()],
            "open" => vec!["--edit".into()],
            id => vec!["--ctx".into(), id.into()],
        }
    }

    /// Eintrag „Terminal hier“ mit einem bestimmten Profil (Profil-Untermenü).
    pub fn profile_args(profile: u64) -> Vec<String> {
        vec!["--ctx".into(), format!("terminal:{profile}")]
    }
}

/// Alle Einträge in Menü-Reihenfolge (Ordner, Dateien, PDF).
pub const ENTRIES: &[Entry] = &[
    Entry {
        id: "terminal",
        de: "Terminal hier öffnen",
        en: "Open terminal here",
        hint_de: "Neue Sitzung in diesem Ordner (bisher „In Paneldeck öffnen“); mit Profil-Untermenü, wenn eingeschaltet",
        hint_en: "New session in this folder (formerly “Open in Paneldeck”); with a profile submenu if switched on",
        target: Target::Folder,
        kinds: Kinds::Any,
        count: Count::One,
        sub: Sub::Main,
        legacy: true,
    },
    Entry {
        id: "claude",
        de: "Claude hier starten",
        en: "Start Claude here",
        hint_de: "Neue Claude-Sitzung in diesem Ordner (bisher „Mit Claude in Paneldeck starten“)",
        hint_en: "New Claude session in this folder (formerly “Start with Claude in Paneldeck”)",
        target: Target::Folder,
        kinds: Kinds::Any,
        count: Count::One,
        sub: Sub::Main,
        legacy: true,
    },
    Entry {
        id: "chat",
        de: "Neuer lokaler Chat mit diesem Ordner",
        en: "New local chat with this folder",
        hint_de: "Öffnet „Neuer Chat“ (Local AI) mit dem Ordner als Home-Ordner",
        hint_en: "Opens “New chat” (Local AI) with the folder as home folder",
        target: Target::Folder,
        kinds: Kinds::Any,
        count: Count::One,
        sub: Sub::Main,
        legacy: false,
    },
    Entry {
        id: "editor_folder",
        de: "Ordner im Editor öffnen",
        en: "Open folder in the editor",
        hint_de: "Zeigt den Ordner als Baum im Editor",
        hint_en: "Shows the folder as a tree in the editor",
        target: Target::Folder,
        kinds: Kinds::Any,
        count: Count::One,
        sub: Sub::Main,
        legacy: false,
    },
    Entry {
        id: "project",
        de: "Als Projekt hinzufügen",
        en: "Add as project",
        hint_de: "Öffnet „Neues Projekt“ (Aufgaben) mit dem Ordner als Arbeitsordner",
        hint_en: "Opens “New project” (Tasks) with the folder as working folder",
        target: Target::Folder,
        kinds: Kinds::Any,
        count: Count::One,
        sub: Sub::Main,
        legacy: false,
    },
    Entry {
        id: "open",
        de: "In Paneldeck öffnen",
        en: "Open in Paneldeck",
        hint_de: "Datei in einem Editor-Reiter (Text, Bild oder PDF je nach Art; bisher „In Paneldeck-Editor öffnen“)",
        hint_en: "File in an editor tab (text, image or PDF by type; formerly “Open in Paneldeck editor”)",
        target: Target::Files,
        kinds: Kinds::Any,
        count: Count::Any,
        sub: Sub::Main,
        legacy: true,
    },
    Entry {
        id: "compare",
        de: "Zwei Dateien vergleichen",
        en: "Compare two files",
        hint_de: "Genau zwei markierte Dateien im Vergleichs-Reiter des Editors",
        hint_en: "Exactly two selected files in the editor's comparison tab",
        target: Target::Files,
        kinds: Kinds::Any,
        count: Count::Two,
        sub: Sub::Main,
        legacy: false,
    },
    Entry {
        id: "img2img",
        de: "Als Eingabebild verwenden (Local AI)",
        en: "Use as input image (Local AI)",
        hint_de: "Setzt das Bild als Eingabebild der Bilderzeugung (img2img)",
        hint_en: "Sets the image as input image of image generation (img2img)",
        target: Target::Files,
        kinds: Kinds::Images,
        count: Count::One,
        sub: Sub::Main,
        legacy: false,
    },
    Entry {
        id: "to_chat",
        de: "An Chat übergeben",
        en: "Hand to a chat",
        hint_de: "Fügt die Pfade in das Eingabefeld des aktiven lokalen Chats ein (Bilder als Anhang)",
        hint_en: "Inserts the paths into the input of the active local chat (images as attachments)",
        target: Target::Files,
        kinds: Kinds::Any,
        count: Count::Any,
        sub: Sub::Main,
        legacy: false,
    },
    Entry {
        id: "pdf_merge",
        de: "PDFs zusammenfügen",
        en: "Merge PDFs",
        hint_de: "Mindestens zwei markierte PDFs zu einer Datei",
        hint_en: "At least two selected PDFs into one file",
        target: Target::Files,
        kinds: Kinds::Pdf,
        count: Count::AtLeastTwo,
        sub: Sub::Pdf,
        legacy: false,
    },
    Entry {
        id: "pdf_compress",
        de: "PDF komprimieren",
        en: "Compress PDF",
        hint_de: "Verkleinert die markierten PDFs (Ergebnis als neue Datei)",
        hint_en: "Shrinks the selected PDFs (result as a new file)",
        target: Target::Files,
        kinds: Kinds::Pdf,
        count: Count::Any,
        sub: Sub::Pdf,
        legacy: false,
    },
    Entry {
        id: "images_to_pdf",
        de: "Bilder → PDF",
        en: "Images → PDF",
        hint_de: "Die markierten Bilder als PDF",
        hint_en: "The selected images as a PDF",
        target: Target::Files,
        kinds: Kinds::PdfImages,
        count: Count::Any,
        sub: Sub::Pdf,
        legacy: false,
    },
    Entry {
        id: "pdf_to_images",
        de: "PDF → Bilder",
        en: "PDF → images",
        hint_de: "Seiten der markierten PDFs als Bilder",
        hint_en: "Pages of the selected PDFs as images",
        target: Target::Files,
        kinds: Kinds::Pdf,
        count: Count::Any,
        sub: Sub::Pdf,
        legacy: false,
    },
    Entry {
        id: "pdf_tools",
        de: "Weitere PDF-Werkzeuge …",
        en: "More PDF tools …",
        hint_de: "Öffnet den Dialog „PDF-Werkzeuge“ mit den markierten Dateien",
        hint_en: "Opens the “PDF tools” dialog with the selected files",
        target: Target::Files,
        kinds: Kinds::PdfOrImages,
        count: Count::Any,
        sub: Sub::Pdf,
        legacy: false,
    },
];

/// Titel der Gruppe und der Untergruppe (in allen Sprachen gleich).
pub const GROUP_TITLE: &str = "Paneldeck";
pub const PDF_TITLE: &str = "PDF";

/// Eintrag zu einer Kennung.
pub fn entry(id: &str) -> Option<&'static Entry> {
    ENTRIES.iter().find(|e| e.id == id)
}

/// Sind die PDF-Werkzeuge (#524) in diesem Stand eingebaut? Solange nicht, lassen sich die Einträge der Untergruppe
/// „PDF ▸“ nicht einschalten (die Einstellung zeigt den Grund) und ein Aufruf meldet es nur. Seit 3.11.0 (#524 Teil 1)
/// öffnen die Einträge das Fenster „PDF-Werkzeuge“ mit Werkzeug und Dateien vorbelegt (`app/ctxmenu.rs`).
pub const PDF_TOOLS_READY: bool = true;

/// PDF-Einträge, für die es noch kein Werkzeug gibt. Sie lassen sich nicht einschalten (die Einstellung zeigt den Grund),
/// ein Aufruf über `--ctx` meldet es nur. Seit dem Werkzeug *PDFs zusammenfügen* (#524) leer.
pub const PDF_PENDING: &[&str] = &[];

/// Lässt sich der Eintrag in diesem Stand einschalten?
pub fn available(e: &Entry) -> bool {
    e.sub != Sub::Pdf || (PDF_TOOLS_READY && !PDF_PENDING.contains(&e.id))
}

/// Einstellung `context_menu` in `settings.json` (seit 3.11.0). Fehlt sie (Update von einer älteren Version), übernimmt
/// der erste Start den Zustand des Systems (`adopted = false`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Schon vom System übernommen (bisherige Einträge an, alles Neue aus)?
    pub adopted: bool,
    /// Eingeschaltete Einträge (Kennungen aus [`ENTRIES`]; unbekannte einer neueren Version bleiben erhalten).
    pub on: Vec<String>,
    /// „Terminal hier öffnen“ als Untermenü mit den Profilen.
    pub profile_submenu: bool,
    /// Windows 11: zusätzlich im ersten Rechtsklickmenü (Sparse-Paket, siehe [`win11`]). Standard aus.
    pub win11: bool,
}

impl Settings {
    /// Tolerant lesen: Unlesbares ergibt den Standard (wird beim nächsten Start neu übernommen).
    pub fn lenient<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Settings, D::Error> {
        let v = serde_json::Value::deserialize(d)?;
        Ok(serde_json::from_value::<Settings>(v).unwrap_or_default())
    }

    pub fn is_on(&self, id: &str) -> bool {
        self.on.iter().any(|x| x == id) && entry(id).is_some_and(available)
    }

    pub fn set(&mut self, id: &str, on: bool) {
        self.on.retain(|x| x != id);
        if on {
            self.on.push(id.to_string());
        }
        // Reihenfolge wie im Menü (unbekannte Kennungen hinten), damit die Datei stabil bleibt.
        self.on.sort_by_key(|x| ENTRIES.iter().position(|e| e.id == x).unwrap_or(usize::MAX));
    }

    /// Eingeschaltete Einträge in Menü-Reihenfolge.
    pub fn enabled(&self) -> Vec<&'static Entry> {
        ENTRIES.iter().filter(|e| self.is_on(e.id)).collect()
    }

    /// Ist irgendein Eintrag an?
    pub fn any_on(&self) -> bool {
        !self.enabled().is_empty()
    }
}

/// Profil für das Untermenü „Terminal hier öffnen ▸“: Kennung und Name.
pub type ProfileItem = (u64, String);

// ------------------------------------------------------------------------------------------------- Aufrufe

/// Ein Aufruf eines Eintrags: `paneldeck --ctx <aktion> <pfade…>` (die Einträge „Terminal“, „Claude“ und „Öffnen“ nutzen
/// weiter `--open`/`--claude`/`--edit`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    /// Kennung des Eintrags.
    pub action: String,
    /// Profil (nur `terminal:<id>`).
    pub profile: Option<u64>,
}

impl Call {
    /// `--ctx`-Wert lesen: eine bekannte Kennung, nur `terminal` mit `:<profil>`.
    pub fn parse(v: &str) -> Option<Call> {
        let (id, arg) = match v.split_once(':') {
            Some((a, b)) => (a, Some(b)),
            None => (v, None),
        };
        let e = entry(id)?;
        let profile = match arg {
            None => None,
            Some(p) if e.id == "terminal" => Some(p.parse::<u64>().ok()?),
            Some(_) => return None,
        };
        Some(Call { action: e.id.to_string(), profile })
    }

    /// Wert für `--ctx` bzw. die Weiterleitung an den Hub.
    pub fn spec(&self) -> String {
        match self.profile {
            Some(p) => format!("{}:{p}", self.action),
            None => self.action.clone(),
        }
    }

    pub fn entry(&self) -> &'static Entry {
        entry(&self.action).unwrap_or(&ENTRIES[0])
    }
}

/// Was der Hub mit einem gesammelten Aufruf tun soll – geprüft gegen Art und Anzahl der Pfade.
pub fn check(call: &Call, paths: &[String], is_dir: &dyn Fn(&str) -> bool, lang: crate::state::Lang) -> Result<(), String> {
    let e = call.entry();
    if paths.is_empty() {
        return Err(lang.t("Kein Pfad übergeben.", "No path given.").to_string());
    }
    match e.target {
        Target::Folder => {
            if let Some(p) = paths.iter().find(|p| !is_dir(p)) {
                return Err(format!("{} {p}", lang.t("Kein Ordner:", "Not a folder:")));
            }
        }
        Target::Files => {
            if let Some(p) = paths.iter().find(|p| is_dir(p)) {
                return Err(format!("{} {p}", lang.t("Ordner werden hier nicht unterstützt:", "Folders are not supported here:")));
            }
            if let Some(p) = paths.iter().find(|p| !e.kinds.matches(p)) {
                return Err(format!("{} {p}", lang.t("Diese Dateiart passt nicht:", "This file type does not fit:")));
            }
        }
    }
    if !e.count.ok(paths.len()) {
        return Err(match e.count {
            Count::Two => lang.t("Bitte genau zwei Dateien markieren.", "Please select exactly two files.").to_string(),
            Count::AtLeastTwo => lang.t("Bitte mindestens zwei Dateien markieren.", "Please select at least two files.").to_string(),
            _ => lang.t("Bitte genau eine Datei bzw. einen Ordner markieren.", "Please select exactly one file or folder.").to_string(),
        });
    }
    Ok(())
}

/// Zeitfenster, in dem Einzelaufrufe derselben Aktion zusammengefasst werden (klassisches Explorer-Menü: ein Prozess je
/// markierter Datei; Entscheidung „Detail-Runde L“).
pub const WINDOW: Duration = Duration::from_millis(300);

/// Längeres Fenster für Aufrufe kurz nach dem Start des Hubs: Die übrigen Prozesse einer Mehrfachauswahl warten dann
/// erst auf ihn (bis zu 5 s, `main.rs`).
pub const STARTUP_WINDOW: Duration = Duration::from_millis(2500);

/// Herkunft eines Aufrufs, vom Hub aus dem Absender aufgelöst (#152): die Sitzung, aus der er kam, und ob er sich
/// keiner Sitzung zuordnen ließ (losgelöster Prozess). `Default` = außerhalb von Paneldeck (Explorer, Dateimanager).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Origin {
    pub session: Option<u64>,
    pub orphan: bool,
}

#[derive(Debug)]
struct Batch {
    call: Call,
    paths: Vec<String>,
    /// Herkunft – gehört zum Schlüssel des Bündels.
    origin: Origin,
    due: Instant,
}

/// Sammelt Aufrufe im Hub: gleiche Aktion und gleiche Herkunft innerhalb von [`WINDOW`] → ein Aufruf mit allen Pfaden
/// (doppelte fallen weg). Aufrufe verschiedener Herkunft werden nie gebündelt (Security-Review 3.11.0, M1: sonst landeten
/// Pfade eines Agenten im Bündel eines Explorer-Aufrufs und liefen mit dessen Herkunft).
#[derive(Debug, Default)]
pub struct Collector {
    pending: Vec<Batch>,
}

impl Collector {
    /// Aufruf aufnehmen. `window`: Wartezeit nach diesem Aufruf (normal [`WINDOW`]).
    pub fn push(&mut self, call: Call, paths: Vec<String>, origin: Origin, now: Instant, window: Duration) {
        if let Some(b) = self.pending.iter_mut().find(|b| b.call == call && b.origin == origin) {
            for p in paths {
                if !b.paths.contains(&p) {
                    b.paths.push(p);
                }
            }
            b.due = b.due.max(now + window);
            return;
        }
        let mut uniq: Vec<String> = Vec::new();
        for p in paths {
            if !uniq.contains(&p) {
                uniq.push(p);
            }
        }
        self.pending.push(Batch { call, paths: uniq, origin, due: now + window });
    }

    /// Fällige Aufrufe (in Eingangsreihenfolge) herausnehmen.
    pub fn take_due(&mut self, now: Instant) -> Vec<(Call, Vec<String>, Origin)> {
        let (due, rest): (Vec<Batch>, Vec<Batch>) = std::mem::take(&mut self.pending).into_iter().partition(|b| b.due <= now);
        self.pending = rest;
        due.into_iter().map(|b| (b.call, b.paths, b.origin)).collect()
    }

    /// Bis wann der nächste Aufruf fällig wird (zum Neuzeichnen).
    pub fn next_due(&self, now: Instant) -> Option<Duration> {
        self.pending.iter().map(|b| b.due.saturating_duration_since(now)).min()
    }

    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Lang;

    #[test]
    fn catalog_is_consistent() {
        let mut ids: Vec<&str> = ENTRIES.iter().map(|e| e.id).collect();
        let n = ids.len();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), n, "Kennungen eindeutig");
        for e in ENTRIES {
            assert!(e.id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'), "{}", e.id);
            assert!(!e.de.is_empty() && !e.en.is_empty() && !e.hint_de.is_empty() && !e.hint_en.is_empty(), "{}", e.id);
            if e.sub == Sub::Pdf {
                assert_eq!(e.target, Target::Files);
            }
            if e.target == Target::Folder {
                assert_eq!(e.count, Count::One, "Ordner-Einträge gelten je Ordner");
            }
        }
        // Nur die drei Einträge von vor 3.11.0 übernimmt das Update; alle neuen sind aus.
        let legacy: Vec<&str> = ENTRIES.iter().filter(|e| e.legacy).map(|e| e.id).collect();
        assert_eq!(legacy, ["terminal", "claude", "open"]);
        assert_eq!(entry("terminal").unwrap().args(), ["--open"]);
        assert_eq!(entry("claude").unwrap().args(), ["--claude", "--open"]);
        assert_eq!(entry("open").unwrap().args(), ["--edit"]);
        assert_eq!(entry("compare").unwrap().args(), ["--ctx", "compare"]);
        assert!(!entry("open").unwrap().multi() && entry("pdf_merge").unwrap().multi());
    }

    #[test]
    fn settings_round_trip_and_defaults() {
        let s = Settings::default();
        assert!(!s.adopted && s.on.is_empty() && !s.win11 && !s.profile_submenu, "alles Neue aus");
        let mut s = Settings { adopted: true, ..Default::default() };
        s.set("compare", true);
        s.set("terminal", true);
        s.set("future_entry", true);
        assert_eq!(s.on, ["terminal", "compare", "future_entry"], "Menü-Reihenfolge, Unbekanntes hinten");
        assert!(s.is_on("terminal") && !s.is_on("future_entry"), "unbekannt = nie aktiv");
        s.set("terminal", false);
        assert_eq!(s.on, ["compare", "future_entry"]);
        let v = serde_json::to_value(&s).unwrap();
        assert_eq!(serde_json::from_value::<Settings>(v).unwrap(), s);
        #[derive(Deserialize)]
        struct W {
            #[serde(deserialize_with = "Settings::lenient", default)]
            c: Settings,
        }
        assert_eq!(serde_json::from_str::<W>(r#"{"c": 5}"#).unwrap().c, Settings::default());
        assert_eq!(serde_json::from_str::<W>(r#"{"c": {"adopted": true, "on": ["claude"]}}"#).unwrap().c.on, ["claude"]);
        // PDF-Einträge mit den PDF-Werkzeugen (#524), seit dem Werkzeug auch „Zusammenfügen“
        s.set("pdf_compress", true);
        s.set("pdf_merge", true);
        assert!(s.is_on("pdf_compress"));
        assert!(s.is_on("pdf_merge"));
        assert_eq!(s.enabled().iter().filter(|e| e.sub == Sub::Pdf).count(), 2);
    }

    #[test]
    fn pdf_entries_follow_the_pdf_tools() {
        // #524 ist eingebaut: alle PDF-Einträge lassen sich einschalten (keiner wartet mehr, auch nicht „Zusammenfügen“).
        assert!(PDF_PENDING.is_empty());
        assert!(available(entry("pdf_merge").unwrap()));
        for e in ENTRIES.iter().filter(|e| e.sub == Sub::Pdf) {
            assert_eq!(available(e), !PDF_PENDING.contains(&e.id), "{}", e.id);
        }
        for id in PDF_PENDING {
            assert_eq!(entry(id).map(|e| e.sub), Some(Sub::Pdf), "{id}");
        }
        assert!(ENTRIES.iter().filter(|e| e.sub == Sub::Main).all(available));
        // Kein Eintrag für Schwärzen/Signieren/Schützen/OCR (Entscheidung Kontextmenü-Interview Runde 1).
        for id in ["pdf_redact", "pdf_sign", "pdf_protect", "pdf_ocr"] {
            assert!(entry(id).is_none(), "{id}");
        }
    }

    #[test]
    fn calls_parse_and_check() {
        assert_eq!(Call::parse("compare"), Some(Call { action: "compare".into(), profile: None }));
        assert_eq!(Call::parse("terminal:7"), Some(Call { action: "terminal".into(), profile: Some(7) }));
        assert_eq!(Call::parse("terminal:7").unwrap().spec(), "terminal:7");
        assert_eq!(Call::parse("terminal:x"), None);
        assert_eq!(Call::parse("compare:1"), None);
        assert_eq!(Call::parse("rm"), None);
        let dir = |p: &str| p.ends_with('\\');
        let c = Call::parse("compare").unwrap();
        let l = Lang::En;
        assert!(check(&c, &["a.txt".into(), "b.txt".into()], &dir, l).is_ok());
        assert!(check(&c, &["a.txt".into()], &dir, l).unwrap_err().contains("exactly two"));
        assert!(check(&c, &["a.txt".into(), "d\\".into()], &dir, l).is_err());
        let m = Call::parse("pdf_merge").unwrap();
        assert!(check(&m, &["a.PDF".into(), "b.pdf".into()], &dir, l).is_ok());
        assert!(check(&m, &["a.pdf".into(), "b.png".into()], &dir, l).unwrap_err().contains("type"));
        let t = Call::parse("terminal").unwrap();
        assert!(check(&t, &["C:\\x\\".into()], &dir, l).is_ok());
        assert!(check(&t, &["C:\\x.txt".into()], &dir, l).is_err());
        assert!(check(&t, &[], &dir, l).is_err());
        assert!(Kinds::Images.matches("C:\\a\\B.JPG") && !Kinds::Images.matches("x.pdf") && Kinds::Any.matches("x"));
        // „Bilder → PDF“ nimmt nur, was das Werkzeug lesen kann (JPG, JPEG, PNG, BMP, WebP).
        let i = Call::parse("images_to_pdf").unwrap();
        assert_eq!(entry("images_to_pdf").unwrap().kinds, Kinds::PdfImages);
        assert_eq!(Kinds::PdfImages.exts(), vec!["jpg", "jpeg", "png", "bmp", "webp"]);
        assert!(check(&i, &["a.JPG".into(), "b.jpeg".into(), "c.png".into(), "d.bmp".into(), "e.WebP".into()], &dir, l).is_ok());
        for bad in ["x.gif", "x.tif", "x.tiff", "x.ico", "x.svg", "x.pdf"] {
            assert!(check(&i, &["a.png".into(), bad.into()], &dir, l).is_err(), "{bad}");
        }
        assert!(Kinds::PdfImages.mime().iter().all(|m| m.starts_with("image/") && !m.contains('*')));
    }

    #[test]
    fn collector_merges_single_calls() {
        let t0 = Instant::now();
        let mut c = Collector::default();
        let merge = Call::parse("pdf_merge").unwrap();
        let user = Origin::default();
        c.push(merge.clone(), vec!["a.pdf".into()], user, t0, WINDOW);
        c.push(Call::parse("open").unwrap(), vec!["x.txt".into()], user, t0, WINDOW);
        c.push(merge.clone(), vec!["b.pdf".into(), "a.pdf".into()], user, t0 + Duration::from_millis(200), WINDOW);
        assert!(c.take_due(t0 + Duration::from_millis(299)).is_empty());
        let due = c.take_due(t0 + Duration::from_millis(300));
        assert_eq!(due.len(), 1, "„Öffnen“ ist fällig, das Zusammenfügen wartet noch (letzter Aufruf + 300 ms)");
        assert_eq!(due[0].1, ["x.txt"]);
        assert_eq!(c.next_due(t0 + Duration::from_millis(300)), Some(Duration::from_millis(200)));
        let due = c.take_due(t0 + Duration::from_millis(500));
        assert_eq!(due[0].0, merge);
        assert_eq!(due[0].1, ["a.pdf", "b.pdf"], "doppelte fallen weg, Reihenfolge bleibt");
        assert!(c.is_empty());
        // verschiedene Profile sind verschiedene Aufrufe
        c.push(Call::parse("terminal:1").unwrap(), vec!["d".into()], user, t0, WINDOW);
        c.push(Call::parse("terminal:2").unwrap(), vec!["d".into()], user, t0, WINDOW);
        assert_eq!(c.take_due(t0 + WINDOW).len(), 2);
    }

    /// Security-Review 3.11.0, M1: Aufrufe verschiedener Herkunft werden nie gebündelt – Pfade eines Agenten laufen nie mit
    /// der Herkunft eines Explorer-Aufrufs (und umgekehrt).
    #[test]
    fn collector_keeps_origins_apart() {
        let t0 = Instant::now();
        let mut c = Collector::default();
        let claude = Call::parse("claude").unwrap();
        let user = Origin::default();
        let agent = Origin { session: Some(7), orphan: false };
        let orphan = Origin { session: None, orphan: true };
        c.push(claude.clone(), vec!["C:\\u".into()], user, t0, WINDOW);
        c.push(claude.clone(), vec!["C:\\a".into()], agent, t0 + Duration::from_millis(10), WINDOW);
        c.push(claude.clone(), vec!["C:\\o".into()], orphan, t0 + Duration::from_millis(20), WINDOW);
        c.push(claude.clone(), vec!["C:\\a2".into()], agent, t0 + Duration::from_millis(30), WINDOW);
        let due = c.take_due(t0 + Duration::from_secs(1));
        assert_eq!(due.len(), 3);
        assert_eq!(due[0], (claude.clone(), vec!["C:\\u".to_string()], user));
        assert_eq!(due[1], (claude.clone(), vec!["C:\\a".to_string(), "C:\\a2".to_string()], agent));
        assert_eq!(due[2], (claude, vec!["C:\\o".to_string()], orphan));
    }
}
