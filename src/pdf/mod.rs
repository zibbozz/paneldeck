//! PDF im Editor (#523, 3.11.0): Ansehen und Bearbeiten. Kennt kein egui – die Oberfläche liegt in
//! `app/editor_ui/pdf_tab*.rs`, die Werkzeuge (#524) bauen auf denselben Bausteinen auf.
//!
//! Aufteilung (Entscheidungen in `decisions-3.11.0.md`, Recherche `research-522-pdf.md`):
//! - [`model`]: Struktur über `lopdf` (reines Rust, testbar): Seiten (geerbte Attribute), Links, Inhaltsverzeichnis,
//!   Signatur- und Verschlüsselungsstatus. Eigene Durchläufe haben Tiefen-, Zyklus- und Mengengrenzen (fremde Dateien).
//! - [`forms`]: Formularfelder lesen, ausfüllen und anlegen – mit eigenem Erscheinungsbild (`/AP`) und
//!   `/NeedAppearances` als Netz; Helvetica (WinAnsi) für Latin-1.
//! - [`annots`]: Anmerkungen (Notiz, Freitext, Hervorheben, Unter-/Durchstreichen, Wellenlinie, Rechteck, Kreis, Linie,
//!   Pfeil, Freihand, Stempel, Link, Bild-Stempel für Unterschriften) mit eigenem Erscheinungsbild.
//! - [`pages`]: Seiten drehen, löschen, umordnen, aus anderem PDF einfügen, herauslösen.
//! - [`save`]: Speichern schreibt immer die ganze Datei neu (nie inkrementell, Entscheidung des Nutzers) und entfernt
//!   dabei alles, was nicht mehr erreichbar ist (gelöschte Seiten, alte Stände) – atomar über eine Temp-Datei.
//! - [`history`]: Rückgängig/Wiederholen über Schnappschüsse (Bytes), höchstens 200 MB je Reiter.
//! - [`textsel`]: Zeichen mit Rechtecken (von PDFium), Suche, Auswahl → Text.
//! - [`geom`]: Umrechnung Seitenkoordinaten ↔ Ansicht (Drehung, CropBox).
//! - [`engine`]: PDFium (gepinnter Build, SHA-256 geprüft, per absolutem Pfad geladen) in einem eigenen Thread:
//!   Öffnen (mit Passwort), Seiten rendern, Text mit Zeichenrechtecken. JavaScript läuft nie (V8 wird nicht
//!   initialisiert; siehe [`engine`]).
//!
//! Sicherheit: PDFs sind fremde, feindliche Eingaben. Keine Aktion eines PDFs wird von selbst ausgeführt (kein
//! JavaScript, keine `/OpenAction`, keine Launch-Aktionen, keine eingebetteten Dateien); Links zeigen ihr Ziel und
//! öffnen erst nach Bestätigung (Oberfläche). Größen- und Mengengrenzen stehen unten.

pub mod annots;
pub mod ap;
pub mod engine;
pub mod forms;
pub mod geom;
pub mod history;
pub mod model;
pub mod pages;
pub mod save;
pub mod strings;
pub mod textsel;
pub mod viewstate;

#[cfg(test)]
pub(crate) mod testpdf;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_edit;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Größte PDF-Datei, die der Editor öffnet (Bytes).
pub const MAX_FILE_BYTES: u64 = 512 * 1024 * 1024;
/// Höchstens so viele Seiten werden ausgewertet (Seitenbaum).
pub const MAX_PAGES: usize = 100_000;
/// Höchstens so viele Formularfelder und Anmerkungen je Dokument.
pub const MAX_FIELDS: usize = 20_000;
pub const MAX_ANNOTS_PER_PAGE: usize = 5_000;
/// Tiefe von Seitenbaum, Feldbaum und Inhaltsverzeichnis (Schutz vor Zyklen und Stapelüberlauf).
pub const MAX_TREE_DEPTH: usize = 64;
/// Einträge im Inhaltsverzeichnis.
pub const MAX_OUTLINE_ITEMS: usize = 10_000;
/// Längster Text eines Feldwerts, einer Anmerkung oder eines Titels (Zeichen).
pub const MAX_TEXT_CHARS: usize = 100_000;
/// Rückgängig-Speicher je Reiter (Entscheidung C: 200 MB, älteste Stände fallen mit Hinweis weg).
pub const UNDO_BUDGET_BYTES: usize = 200 * 1024 * 1024;

/// Einstellungen der PDF-Ansicht (`settings.json` → `editor.pdf`; nur additiv ändern).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PdfSettings {
    /// Autor neuer Anmerkungen (`/T`). Standard leer (Entscheidung C).
    pub author: String,
    /// PDF-JavaScript (V8) erlauben. Standard aus (Entscheidung B). Solange aus, wird V8 nie initialisiert.
    pub javascript: bool,
}

impl Default for PdfSettings {
    fn default() -> Self {
        PdfSettings { author: String::new(), javascript: false }
    }
}

impl PdfSettings {
    /// Tolerant lesen: falscher Typ = Standard, JavaScript nur bei ausdrücklichem `true`.
    pub fn from_value(v: Option<&Value>) -> PdfSettings {
        let Some(o) = v.and_then(Value::as_object) else { return PdfSettings::default() };
        PdfSettings {
            author: o.get("author").and_then(Value::as_str).map(|s| s.trim().chars().filter(|c| !c.is_control()).take(200).collect()).unwrap_or_default(),
            javascript: o.get("javascript").and_then(Value::as_bool) == Some(true),
        }
    }
}

/// Beginnt der Inhalt wie ein PDF? Nach der Norm darf die Kopfzeile `%PDF-` irgendwo in den ersten 1024 Bytes stehen
/// (Erkennung nach Inhalt, Entscheidung „Inhalt entscheidet, Endung als Hinweis“).
pub fn sniff(head: &[u8]) -> bool {
    let n = head.len().min(1024);
    head[..n].windows(5).any(|w| w == b"%PDF-")
}

/// Erste Bytes einer Datei lesen und [`sniff`] anwenden. Fehler beim Lesen = kein PDF (der Text-Editor meldet ihn).
pub fn sniff_file(path: &std::path::Path) -> bool {
    use std::io::Read;
    let Ok(f) = std::fs::File::open(path) else { return false };
    let mut buf = Vec::with_capacity(1024);
    if f.take(1024).read_to_end(&mut buf).is_err() {
        return false;
    }
    sniff(&buf)
}

/// Endung `.pdf` (Hinweis, z. B. für WSL-Pfade, die im UI-Thread nie gelesen werden).
pub fn has_pdf_extension(path: &std::path::Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
}

/// Fehler der PDF-Schicht (Texte für Menschen werden in der Oberfläche gebildet).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PdfError {
    /// Datei zu groß ([`MAX_FILE_BYTES`]).
    TooLarge,
    /// Passwort nötig bzw. falsch.
    Password,
    /// Struktur nicht lesbar (lopdf) – Ansehen geht evtl. trotzdem (PDFium ist nachsichtiger).
    Parse(String),
    /// Verschlüsselt: Bearbeiten in diesem Stand nicht möglich (Speichern würde den Schutz entfernen).
    Encrypted,
    /// Ein Feld, eine Seite oder eine Anmerkung gibt es nicht.
    NotFound(String),
    /// Ungültiger Wert (z. B. Option, die das Feld nicht kennt).
    Invalid(String),
    /// Feld ist schreibgeschützt.
    ReadOnly(String),
    Io(String),
}

impl std::fmt::Display for PdfError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PdfError::TooLarge => write!(f, "file too large"),
            PdfError::Password => write!(f, "password required or wrong"),
            PdfError::Parse(e) => write!(f, "structure not readable: {e}"),
            PdfError::Encrypted => write!(f, "encrypted PDF: editing not supported"),
            PdfError::NotFound(s) => write!(f, "not found: {s}"),
            PdfError::Invalid(s) => write!(f, "invalid value: {s}"),
            PdfError::ReadOnly(s) => write!(f, "read-only field: {s}"),
            PdfError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl From<lopdf::Error> for PdfError {
    fn from(e: lopdf::Error) -> Self {
        PdfError::Parse(e.to_string())
    }
}
