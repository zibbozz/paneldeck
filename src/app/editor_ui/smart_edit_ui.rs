//! Oberfläche zu Umbenennen, Quick-Fixes und der Vorschau der Änderungen (#397, 3.5.0): kleines Eingabefeld am
//! Cursor (F2), Menü der Code-Aktionen (Glühbirne, Strg+.), Fenster *Änderungen prüfen* mit einem Diff und einem Häkchen
//! je Datei, abgelehnten Teilen und *Anwenden*. Die Logik liegt in [`super::smart_edit`].

use super::smart_edit::{diff_mark, PreviewKind};
use super::view::Cmd;
use super::EditorUi;
use crate::lsp::edit::PartKind;
use crate::state::Lang;
use crate::style;
use eframe::egui::{self, Id, Pos2, RichText, Ui, Vec2};

/// Höchstzahl Diff-Zeilen je Datei in der Vorschau (der Rest wird nur gezählt).
const PREVIEW_LINES: usize = 400;

/// Höhe der Dateiliste im Fenster *Änderungen prüfen*: Platz für Titel, Kopf, Fehlerzeile und Knöpfe (etwa 230 px, je
/// abgelehnter Zeile 18 px mehr) bleibt frei, höchstens 560 px, mindestens 80 px.
pub(super) fn preview_list_height(screen_h: f32, refused_rows: usize) -> f32 {
    (screen_h - 230.0 - 18.0 * refused_rows as f32).clamp(80.0, 560.0)
}

/// Eingabefeld beim Umbenennen unter der Cursorzeile (`at` = Unterkante des Cursors).
pub(super) fn rename_box(ui: &mut Ui, at: Pos2, ed: &mut EditorUi, lang: Lang, cmds: &mut Vec<Cmd>) {
    let Some(b) = ed.smart.edit.rename.as_mut() else { return };
    let id = style::salted(Id::new(("ed_rename", b.group)));
    let field = id.with("field");
    egui::Area::new(id).order(egui::Order::Foreground).fixed_pos(at + Vec2::new(0.0, 2.0)).constrain(true).show(ui.ctx(), |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(lang.t("Umbenennen", "Rename")).small().strong());
                if b.waiting {
                    ui.spinner();
                }
                let r = ui.add_enabled(!b.waiting, egui::TextEdit::singleline(&mut b.text).id(field).desired_width(240.0).font(egui::TextStyle::Monospace));
                if b.focus && !b.waiting {
                    r.request_focus();
                    // Alles markieren, sobald das Feld seinen Zustand hat (im ersten Bild noch nicht).
                    if let Some(mut st) = egui::text_edit::TextEditState::load(ui.ctx(), field) {
                        let n = b.text.chars().count();
                        st.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(n))));
                        st.store(ui.ctx(), field);
                        b.focus = false;
                    }
                }
                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    cmds.push(Cmd::RenameConfirm);
                }
                ui.label(RichText::new(lang.t("Enter übernimmt · Esc bricht ab", "Enter applies · Esc cancels")).small().color(style::dim(ui)));
            });
        });
    });
}

/// Menü der Code-Aktionen der Cursorzeile (Glühbirne bzw. Strg+.): anwendbare Einträge, ausgegraute mit Grund.
pub(super) fn fix_menu(ui: &mut Ui, at: Pos2, ed: &mut EditorUi, g: u64, doc: u64, lang: Lang, cmds: &mut Vec<Cmd>) {
    let Some((entries, waiting)) = ed.fix_entries(g, doc) else { return };
    let id = style::salted(Id::new(("ed_quick_fix", g)));
    let r = egui::Area::new(id).order(egui::Order::Foreground).fixed_pos(at + Vec2::new(0.0, 2.0)).constrain(true).show(ui.ctx(), |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            ui.set_min_width(240.0);
            ui.set_max_width(520.0);
            ui.label(RichText::new(lang.t("Quick-Fixes und Aktionen", "Quick fixes and actions")).small().strong());
            if waiting {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new(lang.t("Lädt …", "Loading …")).small().color(style::dim(ui)));
                });
            }
            for (i, (title, why)) in entries.iter().enumerate().take(100) {
                let b = ui.add_enabled(why.is_none(), egui::Button::new(RichText::new(title).small()).frame(false));
                let b = match why {
                    Some(w) => b.on_disabled_hover_text(w.as_str()),
                    None => b,
                };
                if b.clicked() {
                    cmds.push(Cmd::QuickFixPick(i));
                }
            }
        });
    });
    // Klick daneben schließt.
    let outside = ui.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !r.response.rect.contains(p)));
    if outside {
        cmds.push(Cmd::QuickFixClose);
    }
}

/// Glühbirne am Rand (Kreis mit Sockel); `full` = mindestens ein Quick-Fix ist anwendbar.
pub(super) fn paint_bulb(p: &egui::Painter, r: egui::Rect, full: bool) {
    let u = style::ui();
    let col = if full { u.warning } else { u.warning.gamma_multiply(0.45) };
    let rad = (r.height() * 0.24).min(r.width() * 0.42);
    let c = egui::pos2(r.center().x, r.top() + r.height() * 0.42);
    p.circle_filled(c, rad, col);
    let base = egui::Rect::from_center_size(egui::pos2(c.x, c.y + rad + 1.5), Vec2::new(rad * 1.1, 2.5));
    p.rect_filled(base, 0.5, col.gamma_multiply(0.8));
}

/// Fenster *Änderungen prüfen*: je Datei Häkchen, Name, +/−, Diff; abgelehnte Teile; *Anwenden* / *Abbrechen*.
pub(super) fn preview_window(ctx: &egui::Context, ed: &mut EditorUi, lang: Lang, cmds: &mut Vec<Cmd>) {
    let Some(p) = ed.smart.edit.preview.as_mut() else { return };
    let u = style::ui();
    let title = match &p.kind {
        PreviewKind::Rename(n) => format!("{} „{n}“", lang.t("Umbenennen in", "Rename to")),
        PreviewKind::Action(t) => format!("{} „{t}“", lang.t("Aktion", "Action")),
        PreviewKind::Format { selection: true } => lang.t("Auswahl formatieren (Sprachserver)", "Format selection (language server)").to_string(),
        PreviewKind::Format { selection: false } => lang.t("Formatieren (Sprachserver)", "Format (language server)").to_string(),
    };
    let mut open = true;
    let multi = p.files.len() > 1;
    let can = p.can_apply();
    let (applying, loading) = (p.applying(), p.loading());
    // Klicktest 3.5.0: Die Liste wuchs mit der verfügbaren Höhe, das Fenster sprang nach oben und *Anwenden*/*Abbrechen*
    // lagen halb unter dem Rand. Die Liste hat jetzt eine feste Obergrenze nach der Fensterhöhe, die Knöpfe bleiben sichtbar.
    let screen_h = ctx.content_rect().height();
    let list_h = preview_list_height(screen_h, p.refused.len().min(50));
    let win = egui::Window::new(lang.t("Änderungen prüfen", "Review changes")).id(style::salted(Id::new("ed_edit_preview"))).default_width(720.0).max_height((screen_h - 24.0).max(200.0));
    win.open(&mut open).resizable([true, false]).constrain(true).collapsible(false).show(ctx, |ui| {
        ui.label(RichText::new(&title).strong());
        let n_on = p.files.iter().filter(|f| f.on).count();
        let sum: usize = p.files.iter().filter(|f| f.on).map(|f| f.edits.len()).sum();
        let head = match lang {
            Lang::De => format!("{n_on} von {} Datei(en), {sum} Änderung(en). Geschlossene Dateien werden in Reitern geöffnet und geändert, aber nicht gespeichert.", p.files.len()),
            Lang::En => format!("{n_on} of {} file(s), {sum} change(s). Closed files are opened in tabs and changed, but not saved.", p.files.len()),
        };
        ui.label(RichText::new(head).small().color(style::dim(ui)));
        if p.needs_confirmation {
            ui.label(RichText::new(lang.t("Der Sprachserver bittet, diese Änderungen zu bestätigen.", "The language server asks you to confirm these changes.")).small().color(u.warning));
        }
        if !p.refused.is_empty() {
            ui.label(RichText::new(lang.t("Abgelehnt – darum lässt sich nichts anwenden:", "Refused – so nothing can be applied:")).small().strong().color(u.error));
            for (k, uri, why) in p.refused.iter().take(50) {
                let what = match k {
                    PartKind::Text => lang.t("Änderung", "Edit"),
                    PartKind::Create => lang.t("Datei anlegen", "Create file"),
                    PartKind::Rename => lang.t("Datei umbenennen", "Rename file"),
                    PartKind::Delete => lang.t("Datei löschen", "Delete file"),
                };
                ui.label(RichText::new(format!("✖ {what}: {uri} – {why}")).small().color(u.error));
            }
        }
        ui.separator();
        egui::ScrollArea::vertical().auto_shrink([false, true]).max_height(list_h).show(ui, |ui| {
            for (i, f) in p.files.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    if multi {
                        ui.add_enabled(!applying, egui::Checkbox::without_text(&mut f.on));
                    }
                    let name = f.path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| f.uri.clone());
                    ui.label(RichText::new(name).strong()).on_hover_text(f.path.display().to_string());
                    ui.label(RichText::new(format!("+{}", f.summary.0)).small().color(u.success));
                    ui.label(RichText::new(format!("−{}", f.summary.1)).small().color(u.error));
                    if f.closed() {
                        ui.label(RichText::new(lang.t("geschlossen – wird geöffnet", "closed – will be opened")).small().color(style::dim(ui)));
                    }
                    if let Some(Err(e)) = &f.lines {
                        ui.label(RichText::new(e.as_str()).small().color(u.error));
                    }
                });
                match &f.lines {
                    None => {
                        ui.spinner();
                    }
                    Some(Err(_)) => {}
                    Some(Ok(lines)) => {
                        egui::CollapsingHeader::new(RichText::new(f.path.display().to_string()).small().color(style::dim(ui))).id_salt(("ed_preview_file", i)).default_open(!multi || i < 5).show(ui, |ui| {
                            let font = egui::TextStyle::Monospace.resolve(ui.style());
                            let mut last: Option<usize> = None;
                            for l in lines.iter().take(PREVIEW_LINES) {
                                // Lücke zwischen zwei Abschnitten
                                let at = l.new_line.or(l.old_line);
                                if let (Some(a), Some(b)) = (last, at)
                                    && b > a + 1
                                {
                                    ui.label(RichText::new("⋯").small().color(style::dim(ui)));
                                }
                                last = at.or(last);
                                let (mark, ins) = diff_mark(l.kind);
                                let num = at.map(|n| format!("{:>5}", n + 1)).unwrap_or_default();
                                let text: String = l.text.chars().take(300).collect();
                                let rt = RichText::new(format!("{num} {mark} {text}")).font(font.clone());
                                let rt = match ins {
                                    Some(true) => rt.background_color(u.success.gamma_multiply(0.18)),
                                    Some(false) => rt.background_color(u.error.gamma_multiply(0.18)),
                                    None => rt.color(style::dim(ui)),
                                };
                                ui.add(egui::Label::new(rt).extend());
                            }
                            if lines.len() > PREVIEW_LINES {
                                ui.label(RichText::new(format!("… {} {}", lines.len() - PREVIEW_LINES, lang.t("weitere Zeilen", "more lines"))).small().color(style::dim(ui)));
                            }
                        });
                    }
                }
                ui.add_space(4.0);
            }
        });
        ui.separator();
        if let Some(e) = &p.error {
            ui.label(RichText::new(e.as_str()).small().color(u.error));
        }
        ui.horizontal(|ui| {
            let why = if !p.refused.is_empty() {
                Some(lang.t("Abgelehnte Teile – nichts anwendbar.", "Refused parts – nothing can be applied."))
            } else if loading {
                Some(lang.t("Dateien werden gelesen …", "Reading files …"))
            } else if applying {
                Some(lang.t("Wird geprüft …", "Checking …"))
            } else if !can {
                Some(lang.t("Nichts gewählt oder eine Datei ist nicht anwendbar.", "Nothing selected or a file cannot be applied."))
            } else {
                None
            };
            let b = ui.add_enabled(can, egui::Button::new(lang.t("Anwenden", "Apply")));
            let b = match why {
                Some(w) => b.on_disabled_hover_text(w),
                None => b.on_hover_text(lang.t("Ein Rückgängig-Schritt je Datei; nichts wird gespeichert.", "One undo step per file; nothing is saved.")),
            };
            if b.clicked() {
                cmds.push(Cmd::PreviewApply);
            }
            if ui.button(lang.t("Abbrechen", "Cancel")).clicked() {
                cmds.push(Cmd::PreviewCancel);
            }
            if applying || loading {
                ui.spinner();
            }
        });
    });
    if !open {
        cmds.push(Cmd::PreviewCancel);
    }
}

#[cfg(test)]
mod tests {
    use super::preview_list_height;

    /// Klicktest 3.5.0: Die Knöpfe lagen halb unter dem Fensterrand. Die Liste lässt Platz für Kopf und Knöpfe.
    #[test]
    fn the_list_leaves_room_for_the_buttons() {
        assert_eq!(preview_list_height(820.0, 0), 560.0, "großes Fenster: Obergrenze");
        assert_eq!(preview_list_height(600.0, 0), 370.0);
        assert!(preview_list_height(600.0, 0) + 230.0 <= 600.0);
        assert_eq!(preview_list_height(600.0, 5), 280.0, "abgelehnte Zeilen stehen darüber");
        assert_eq!(preview_list_height(200.0, 0), 80.0, "winziges Fenster: Mindesthöhe");
    }
}
