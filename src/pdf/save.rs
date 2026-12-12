//! Speichern (Entscheidungen A/B): immer die ganze Datei neu schreiben, nie inkrementell – so bleibt nichts zurück, was
//! der Nutzer gelöscht hat (alte Stände, gelöschte Seiten, entfernte Anmerkungen). Vor dem Schreiben wird alles
//! Unerreichbare entfernt und das Ergebnis zur Probe neu gelesen; geschrieben wird atomar (Temp-Datei, dann ersetzen).

use super::model;
use super::PdfError;
use lopdf::Document;
use std::path::Path;

/// Dokument für das Speichern fertig machen und in Bytes wandeln: Inkrement-Spuren im Trailer weg (`/Prev`,
/// `/XRefStm`), Unerreichbares weg (`prune_objects`), komplett neu geschrieben, zur Probe neu gelesen.
pub fn finalize(doc: &mut Document) -> Result<Vec<u8>, PdfError> {
    if model::is_encrypted(doc) {
        // lopdf schriebe die entschlüsselten Objekte mit /Encrypt im Trailer – kaputt. Bearbeiten ist dann gesperrt.
        return Err(PdfError::Encrypted);
    }
    for k in [b"Prev".as_slice(), b"XRefStm"] {
        doc.trailer.remove(k);
    }
    let pages_before = model::pages(doc).len();
    doc.prune_objects();
    let bytes = model::to_bytes(doc)?;
    // Probe: lesbar, gleich viele Seiten
    let check = model::load(&bytes, None)?;
    let pages_after = model::pages(&check).len();
    if pages_after != pages_before {
        return Err(PdfError::Parse(format!("check failed: {pages_before} pages before, {pages_after} after")));
    }
    Ok(bytes)
}

/// Bytes atomar in die Datei schreiben (Temp-Datei im selben Ordner, dann ersetzen; Schreibschutz wird respektiert).
pub fn write_file(path: &Path, bytes: &[u8]) -> Result<(), PdfError> {
    crate::editor::file::atomic_write(path, |w| w.write_all(bytes)).map(|_| ()).map_err(|e| PdfError::Io(e.to_string()))
}
