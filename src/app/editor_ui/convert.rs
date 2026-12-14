//! Schnellaktionen „Umwandeln“ (#558): zur Datei des aktiven Reiters passende PDF-Werkzeuge als Knopf in der Reiterleiste,
//! im Kontextmenü des Reiters und in der Befehls-Palette. Eine Aktion öffnet nur das Fenster „PDF-Werkzeuge“ mit Werkzeug
//! und Datei; gestartet wird nie von selbst.

use std::path::{Path, PathBuf};

use super::EditorUi;
use super::view::Cmd;
use crate::app::pdf_tools_ui::ToolKind;
use crate::state::Lang;
use crate::style;
use eframe::egui::{self, Id};

/// Werkzeuge für eine Datei, nach der Endung (Groß-/Kleinschreibung egal). Leer = kein Knopf, kein Menüeintrag.
pub(super) fn actions(path: &Path) -> Vec<ToolKind> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if crate::pdf_tools::convert::images_pdf::EXTENSIONS.contains(&ext.as_str()) {
        return vec![ToolKind::ImagesToPdf];
    }
    match ext.as_str() {
        "md" | "txt" => vec![ToolKind::TextToPdf],
        "pdf" => vec![ToolKind::PdfToText, ToolKind::PdfToMarkdown, ToolKind::PdfToImages, ToolKind::ExtractImages, ToolKind::Compress, ToolKind::Ocr, ToolKind::Protect, ToolKind::Sign],
        _ => Vec::new(),
    }
}

/// Muss die Datei erst gespeichert werden? Nur Text/Markdown mit ungespeicherten Änderungen: das Werkzeug liest von der Platte.
pub(super) fn needs_save(tool: ToolKind, dirty: bool) -> bool {
    dirty && tool == ToolKind::TextToPdf
}

/// Beschriftung des Eintrags; sonst wie [`ToolKind::label`], nur Text/Markdown nach der Endung getrennt.
pub(super) fn label(tool: ToolKind, path: &Path, lang: Lang) -> String {
    if tool == ToolKind::TextToPdf {
        let md = path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("md"));
        return if md { lang.t("Markdown → PDF", "Markdown → PDF") } else { lang.t("Text → PDF", "Text → PDF") }.to_string();
    }
    tool.label(lang).to_string()
}

/// Datei eines Reiters: Pfad und, bei Dokumenten, die Kennung (für die Rückfrage bei Ungespeichertem).
fn target<V>(ed: &EditorUi, t: &super::panes::Tab<V>) -> Option<(PathBuf, Option<u64>)> {
    if t.diff.is_some() {
        return None;
    }
    if let Some(im) = t.image.and_then(|i| ed.images.get(&i)) {
        return Some((im.path.clone(), None));
    }
    let d = ed.docs.get(&t.doc)?;
    d.path.clone().map(|p| (p, Some(t.doc)))
}

/// Befehle der Aktionen für die Datei des aktiven Reiters der Teilung `g`: (Beschriftung, Befehl).
pub(super) fn entries(ed: &EditorUi, g: u64, lang: Lang) -> Vec<(String, Cmd)> {
    let Some(grp) = ed.panes.groups.get(&g) else { return Vec::new() };
    grp.active_tab().map(|t| entries_tab(ed, t, lang)).unwrap_or_default()
}

/// Wie [`entries`] für einen bestimmten Reiter (Kontextmenü).
pub(super) fn entries_tab<V>(ed: &EditorUi, t: &super::panes::Tab<V>, lang: Lang) -> Vec<(String, Cmd)> {
    let Some((path, doc)) = target(ed, t) else { return Vec::new() };
    actions(&path).into_iter().map(|t| (label(t, &path, lang), Cmd::Convert(t, path.clone(), doc))).collect()
}

/// Einträge der Befehls-Palette (nur im Editor, aktiver Reiter der fokussierten Teilung).
pub(super) fn palette_entries(ed: &EditorUi, lang: Lang) -> Vec<(String, String, Cmd)> {
    let pre = lang.t("Umwandeln:", "Convert:");
    entries(ed, ed.panes.focused, lang).into_iter().map(|(l, c)| (format!("{pre} {l} …"), String::new(), c)).collect()
}

/// Menüeinträge (Knopf und Kontextmenü des Reiters).
pub(super) fn menu_items(ui: &mut egui::Ui, items: &[(String, Cmd)], cmds: &mut Vec<Cmd>) {
    // Einträge nicht umbrechen (Klicktest 3.12.0: „Bilder herausziehen“ und „…“ standen in zwei Zeilen) – das Menü
    // wird so breit wie der längste Eintrag.
    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
    for (l, c) in items {
        if ui.button(format!("{l} …")).clicked() {
            cmds.push(c.clone());
            ui.close();
        }
    }
}

/// Rückfrage „Speichern und umwandeln“, solange `ed.convert_ask` gesetzt ist.
pub(super) fn dialog(ctx: &egui::Context, ed: &EditorUi, lang: Lang, cmds: &mut Vec<Cmd>) {
    let Some((doc, _, _)) = ed.convert_ask.clone() else { return };
    let name = ed.docs.get(&doc).map(|d| d.title(lang)).unwrap_or_default();
    let mut choice = None;
    let r = style::modal(Id::new("ed_convert_ask")).show(ctx, |ui| {
        ui.set_max_width(440.0);
        ui.heading(lang.t("Erst speichern?", "Save first?"));
        ui.add_space(style::S2);
        ui.label(format!(
            "{} {}",
            lang.q(&name),
            lang.t("hat ungespeicherte Änderungen. Das Werkzeug liest die Datei von der Platte.", "has unsaved changes. The tool reads the file from disk.")
        ));
        ui.add_space(style::S3);
        ui.horizontal(|ui| {
            if ui.button(lang.t("Speichern und umwandeln", "Save and convert")).clicked() {
                choice = Some(true);
            }
            if ui.button(lang.t("Abbrechen", "Cancel")).clicked() {
                choice = Some(false);
            }
        });
    });
    if r.should_close() && choice.is_none() {
        choice = Some(false);
    }
    if let Some(c) = choice {
        cmds.push(Cmd::ConvertAnswer(c));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(p: &str) -> Vec<ToolKind> {
        actions(Path::new(p))
    }

    #[test]
    fn images_get_images_to_pdf_in_any_case() {
        for p in ["a.jpg", "a.JPEG", "a.Png", "x/y.BMP", "a.webp", "a.WEBP"] {
            assert_eq!(a(p), vec![ToolKind::ImagesToPdf], "{p}");
        }
    }

    #[test]
    fn markdown_and_text_get_text_to_pdf() {
        for p in ["a.md", "a.MD", "a.txt", "dir/a.Txt"] {
            assert_eq!(a(p), vec![ToolKind::TextToPdf], "{p}");
        }
    }

    #[test]
    fn pdf_gets_the_eight_tools() {
        let want = vec![ToolKind::PdfToText, ToolKind::PdfToMarkdown, ToolKind::PdfToImages, ToolKind::ExtractImages, ToolKind::Compress, ToolKind::Ocr, ToolKind::Protect, ToolKind::Sign];
        assert_eq!(a("a.pdf"), want);
        assert_eq!(a("A.PDF"), want);
    }

    #[test]
    fn other_files_get_none() {
        // „.md“ ist ein Dateiname ohne Endung, nicht die Endung md.
        for p in ["a.rs", "a", "a.gif", "a.pdf.bak", "a.md.rs", ".md", "a.svg"] {
            assert!(a(p).is_empty(), "{p}");
        }
    }

    #[test]
    fn only_text_to_pdf_asks_to_save_and_only_when_dirty() {
        assert!(needs_save(ToolKind::TextToPdf, true));
        assert!(!needs_save(ToolKind::TextToPdf, false));
        for t in a("a.pdf").into_iter().chain(a("a.png")) {
            assert!(!needs_save(t, true), "{t:?}");
        }
    }

    #[test]
    fn labels_follow_the_file_type() {
        let l = Lang::En;
        assert_eq!(label(ToolKind::TextToPdf, Path::new("a.MD"), l), "Markdown → PDF");
        assert_eq!(label(ToolKind::TextToPdf, Path::new("a.txt"), l), "Text → PDF");
        assert_eq!(label(ToolKind::Compress, Path::new("a.pdf"), l), ToolKind::Compress.label(l));
    }
}
