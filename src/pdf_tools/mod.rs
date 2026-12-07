//! PDF-Werkzeuge (#524) ohne egui: reine Funktionen auf PDF-Bytes. Laufen in der App in einem Helferprozess
//! (Absturzschutz, Entscheidung „Detail-Runde B“).
//!
//! * `redact` – Schwärzen: betroffene Seiten werden als Bild neu erzeugt, die Datei wird komplett neu geschrieben
//!   (nie inkrementell), Metadaten/Anmerkungen/Formulare/Anhänge/JavaScript/Struktur/versteckte Ebenen/alte Stände
//!   fallen weg; eine Prüffunktion sucht die Ausgabe nach Resten ab.
//! * `sign` – digitale Signatur (PAdES B-B, ohne Zeitstempel, offline) und lesende Prüfung vorhandener Signaturen.

pub mod redact;
pub mod sign;
