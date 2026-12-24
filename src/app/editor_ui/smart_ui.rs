//! Oberfläche des Smart-Modus (#367): Hinweisleiste „Ordner vertrauen“, Statusleiste (Server, Fehler/Warnungen),
//! Popup der Vervollständigung mit Dokumentation daneben, Problemliste und das Fenster „Language Server“.

use super::smart::State;
use super::view::Cmd;
use super::EditorUi;
use crate::lsp::proto::Severity;
use crate::state::Lang;
use crate::style;
use eframe::egui::{self, Align2, Pos2, Rect, RichText, Sense, Ui, Vec2};
use std::ops::Range;
use std::path::Path;

/// Hinweisleiste über dem Text: *Vertrauen* · *Übergeordneten Ordner vertrauen …* · *Jetzt nicht*. Bis dahin läuft der
/// Syntax-Modus.
pub(super) fn trust_bar(ui: &mut Ui, r: Rect, root: &Path, lang: Lang, cmds: &mut Vec<Cmd>) {
    let u = style::ui();
    ui.painter().rect_filled(r, 0.0, u.warning.gamma_multiply(0.12));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r.shrink2(Vec2::new(10.0, 2.0))).layout(egui::Layout::right_to_left(egui::Align::Center)));
    if child.small_button(lang.t("Jetzt nicht", "Not now")).clicked() {
        cmds.push(Cmd::TrustNotNow(root.to_path_buf()));
    }
    // UNC/WSL: nur genau dieser Ordner (ein übergeordneter gälte dort nicht).
    let unc = root.to_string_lossy().starts_with("\\\\");
    if !unc && child.small_button(lang.t("Übergeordneten Ordner vertrauen …", "Trust parent folder …")).clicked() {
        cmds.push(Cmd::TrustPick(root.parent().unwrap_or(root).to_path_buf()));
    }
    if child.small_button(lang.t("Vertrauen", "Trust")).on_hover_text(root.display().to_string()).clicked() {
        cmds.push(Cmd::Trust(root.to_path_buf()));
    }
    child.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
        let t = if lang == Lang::De {
            format!("Smart-Modus: Ein Sprachserver liest und startet Dateien dieses Projekts. Ordner „{}“ vertrauen? Bis dahin: Syntax-Modus.", root.display())
        } else {
            format!("Smart mode: a language server reads and runs files of this project. Trust the folder “{}”? Until then: Syntax mode.", root.display())
        };
        // Review 3.5.0: ausführlich im Tooltip – eingeschaltete Werkzeuge laufen nur hier, manche führen Skript-Befehle aus.
        let more = lang.t(
            "Vertrauen heißt: Sprachserver und eingeschaltete Formatierer/Linter laufen für Dateien dieses Ordners und lesen dessen Konfiguration. ISCC (#expr Exec) und makensis (!system, !execute) führen beim Prüfen Befehle aus dem Skript aus – nur Ordnern vertrauen, deren Inhalt du kennst.",
            "Trust means: language servers and switched-on formatters/linters run for files of this folder and read its configuration. ISCC (#expr Exec) and makensis (!system, !execute) run commands from the script while checking – only trust folders whose content you know.",
        );
        ui.add(egui::Label::new(RichText::new(t).small()).truncate()).on_hover_text(more);
    });
}

/// Hinweisleiste „Projektversion verwenden?“ (#397): das Projekt bringt einen eigenen Server mit (`node_modules/.bin`,
/// `.venv`, `vendor/bin`). Zeigt Pfad und Version (aus den Metadaten, nichts ausgeführt). *Verwenden* / *Nicht für
/// diesen Ordner* werden in `trust.json` gemerkt; × schließt nur für diese Sitzung (später wieder fragen).
pub(super) fn project_bar(ui: &mut Ui, r: Rect, root: &Path, found: &crate::lsp::project::Found, lang: Lang, cmds: &mut Vec<Cmd>) {
    let u = style::ui();
    ui.painter().rect_filled(r, 0.0, u.accent.gamma_multiply(0.12));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r.shrink2(Vec2::new(10.0, 2.0))).layout(egui::Layout::right_to_left(egui::Align::Center)));
    if child.small_button("×").on_hover_text(lang.t("Später wieder fragen", "Ask again later")).clicked() {
        cmds.push(Cmd::ProjectServer(root.to_path_buf(), None));
    }
    if child.small_button(lang.t("Nicht für diesen Ordner", "Not for this folder")).on_hover_text(root.display().to_string()).clicked() {
        cmds.push(Cmd::ProjectServer(root.to_path_buf(), Some(false)));
    }
    if child.small_button(lang.t("Verwenden", "Use")).on_hover_text(found.file.display().to_string()).clicked() {
        cmds.push(Cmd::ProjectServer(root.to_path_buf(), Some(true)));
    }
    let version = found.version.clone().unwrap_or_else(|| lang.t("Version unbekannt", "version unknown").to_string());
    child.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
        let t = if lang == Lang::De {
            format!("Das Projekt bringt einen eigenen Sprachserver mit: {} ({version}, {}). Projektversion verwenden? Bis dahin läuft der aus Sprachpaket bzw. PATH.", found.file.display(), found.place.label())
        } else {
            format!("This project brings its own language server: {} ({version}, {}). Use the project version? Until then the one from the language pack or PATH runs.", found.file.display(), found.place.label())
        };
        ui.add(egui::Label::new(RichText::new(t).small()).truncate()).on_hover_text(found.file.display().to_string());
    });
}

/// Hinweisleiste nach der Absturz-Regel: Smart ist für die Sprache bis zum Neustart aus – *Erneut versuchen*,
/// *Protokoll zeigen*.
pub(super) fn crash_bar(ui: &mut Ui, r: Rect, language: &str, lang: Lang, cmds: &mut Vec<Cmd>) {
    let u = style::ui();
    ui.painter().rect_filled(r, 0.0, u.error.gamma_multiply(0.12));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r.shrink2(Vec2::new(10.0, 2.0))).layout(egui::Layout::right_to_left(egui::Align::Center)));
    if child.small_button(lang.t("Protokoll zeigen", "Show log")).clicked() {
        cmds.push(Cmd::SmartShowLog(language.to_string()));
    }
    if child.small_button(lang.t("Erneut versuchen", "Retry")).clicked() {
        cmds.push(Cmd::SmartRetry(language.to_string()));
    }
    let name = crate::editor::syntax::language_name(language).unwrap_or(language);
    child.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
        let t = if lang == Lang::De {
            format!("Smart-Modus für {name} ist bis zum Neustart aus: Der Sprachserver ist mehrmals kurz hintereinander abgestürzt. Bis dahin: Syntax-Modus.")
        } else {
            format!("Smart mode for {name} is off until restart: the language server crashed several times in a short time. Until then: Syntax mode.")
        };
        ui.add(egui::Label::new(RichText::new(t).small()).truncate());
    });
}

/// Statusleiste: Zustand des Servers und Zähler der Fehler/Warnungen (Klick: Problemliste), Meldung der Cursorzeile.
pub(super) fn status_chip(ui: &mut Ui, ed: &mut EditorUi, doc: u64, lang: Lang, cmds: &mut Vec<Cmd>) {
    let st = ed.smart.state_of(doc);
    let (txt, tip): (String, String) = match &st {
        State::Off => return,
        State::Running(k) => {
            let s = ed.smart.servers.entries.get(k).map(|e| e.status()).unwrap_or_default();
            (k.0.clone(), format!("{} · {}", k.1.display(), s))
        }
        State::NeedsTrust(_) | State::NotNow(_) => (lang.t("Smart: Ordner nicht vertraut", "Smart: folder not trusted").into(), lang.t("Bis zum Vertrauen läuft der Syntax-Modus.", "Syntax mode runs until you trust the folder.").into()),
        State::NoServer => (lang.t("Smart: kein Server", "Smart: no server").into(), ed.smart.no_server_hint(lang)),
        State::TooLarge => (lang.t("Smart: Datei zu groß", "Smart: file too large").into(), lang.t("Über der Grenze des Smart-Modus läuft der Syntax-Modus.", "Above the smart mode limit Syntax mode runs.").into()),
        State::Unsupported => (lang.t("Smart: nicht für diese Datei", "Smart: not for this file").into(), lang.t("Nur gespeicherte Dateien, keine Netzwerkpfade.", "Only saved files, no network paths.").into()),
        State::Resolving => (lang.t("Smart: sucht Server …", "Smart: looking for a server …").into(), lang.t("Projektwurzel und Server werden in WSL ermittelt.", "Project root and server are being looked up in WSL.").into()),
        State::CrashedOff(_) => (lang.t("Smart: aus (Abstürze)", "Smart: off (crashes)").into(), lang.t("Der Server ist zu oft abgestürzt – Hinweisleiste: Erneut versuchen.", "The server crashed too often – bar: Retry.").into()),
        State::Stopped(w) => (lang.t("Smart: Server aus", "Smart: server off").into(), w.clone()),
    };
    let (e, w) = ed.smart.counts(doc);
    if matches!(st, State::Running(_)) {
        let c = ui.add(egui::Button::new(RichText::new(format!("✖ {e}  ⚠ {w}")).small()).frame(false)).on_hover_text(lang.t("Problemliste (Strg+Umschalt+M)", "Problem list (Ctrl+Shift+M)"));
        if c.clicked() {
            cmds.push(Cmd::ToggleProblems);
        }
    }
    if ui.add(egui::Button::new(RichText::new(txt).small().color(style::dim(ui))).frame(false)).on_hover_text(tip).clicked() {
        cmds.push(Cmd::OpenServers);
    }
    // Meldung der Cursorzeile, klein
    if let Some(list) = ed.smart.shown.get(&doc)
        && let Some((v, d)) = ed.focused_view_and_doc().filter(|(_, d)| d.doc.is_some())
    {
        let (line, _) = v.cursor_linecol(d);
        if let Some(m) = list.iter().find(|s| s.line == line) {
            let short: String = m.message.lines().next().unwrap_or("").chars().take(80).collect();
            ui.label(RichText::new(short).small().color(style::dim(ui)));
        }
    }
}

/// Popup der Vervollständigung unter dem Cursor: bis zu 12 Zeilen (Art, Name, Detail), Dokumentation daneben.
pub(super) fn completion_popup(ui: &mut Ui, at: Pos2, ed: &mut EditorUi, lang: Lang, cmds: &mut Vec<Cmd>) {
    let Some(p) = ed.smart.popup.clone() else { return };
    let id = style::salted(egui::Id::new(("ed_completion", p.group)));
    let mut click: Option<usize> = None;
    let area = egui::Area::new(id).order(egui::Order::Foreground).fixed_pos(at).constrain(true).show(ui.ctx(), |ui| {
        ui.horizontal_top(|ui| {
            // Der Rahmen übernimmt die waagerechte Anordnung der Zeile: die Liste selbst ausdrücklich untereinander.
            egui::Frame::popup(ui.style()).show(ui, |ui| ui.vertical(|ui| {
                ui.set_min_width(260.0);
                ui.set_max_width(460.0);
                if p.shown.is_empty() {
                    ui.label(RichText::new(if p.waiting { lang.t("Vorschläge werden geladen …", "Loading suggestions …") } else { lang.t("Keine Vorschläge", "No suggestions") }).small().color(style::dim(ui)));
                    return;
                }
                let first = p.selected.saturating_sub(super::smart::POPUP_ROWS - 1);
                for (row, &i) in p.shown.iter().enumerate().skip(first).take(super::smart::POPUP_ROWS) {
                    let it = &p.items[i];
                    let sel = row == p.selected;
                    let r = ui.horizontal(|ui| {
                        ui.label(RichText::new(it.kind.glyph()).monospace().color(style::accent()));
                        // #432: veraltete Einträge durchgestrichen; `labelDetails` direkt hinter dem Namen bzw. rechts.
                        let mut name = RichText::new(&it.label).monospace().strong();
                        if it.deprecated {
                            name = name.strikethrough().color(style::dim(ui));
                        }
                        ui.label(name);
                        if let Some(d) = &it.label_detail {
                            ui.label(RichText::new(d.chars().take(60).collect::<String>()).monospace().color(style::dim(ui)));
                        }
                        let right = it.label_description.as_ref().or(it.detail.as_ref());
                        if let Some(d) = right {
                            let d: String = d.lines().next().unwrap_or("").chars().take(60).collect();
                            ui.label(RichText::new(d).small().color(style::dim(ui)));
                        }
                    });
                    let resp = ui.interact(r.response.rect, id.with(("row", i)), Sense::click());
                    if sel {
                        ui.painter().rect_filled(r.response.rect.expand(1.0), 2.0, style::ui().selection_bg.gamma_multiply(0.6));
                    }
                    if resp.clicked() {
                        click = Some(row);
                    }
                }
                if p.shown.len() > super::smart::POPUP_ROWS {
                    ui.label(RichText::new(format!("{} / {}", p.selected + 1, p.shown.len())).small().color(style::dim(ui)));
                }
            }));
            // #432: Detail (aufgelöst z. B. die Signatur oder „Import aus …“) und Dokumentation (Markdown wie im Hover).
            let sel = p.shown.get(p.selected).map(|i| &p.items[*i]);
            let doc = sel.and_then(|it| it.documentation.clone()).filter(|d| !d.trim().is_empty());
            let detail = sel.and_then(|it| it.detail.clone()).filter(|d| !d.trim().is_empty() && (doc.is_some() || d.contains('\n') || d.chars().count() > 60 || sel.is_some_and(|it| it.label_description.is_some())));
            if doc.is_some() || detail.is_some() {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_max_width(420.0);
                    egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                        if let Some(d) = &detail {
                            ui.add(egui::Label::new(RichText::new(d.chars().take(1000).collect::<String>()).monospace().small()).wrap());
                        }
                        if let Some(d) = &doc {
                            if detail.is_some() {
                                ui.separator();
                            }
                            if sel.is_some_and(|it| it.doc_markdown) {
                                markdown(ui, d, 40);
                            } else {
                                ui.add(egui::Label::new(RichText::new(d.chars().take(2000).collect::<String>()).small()).wrap());
                            }
                        }
                    });
                });
            }
        });
    });
    // Fläche merken: ein Klick auf einen Eintrag schließt das Popup nicht wegen des Fokus ([`EditorUi::smart_completion_guard`]).
    if let Some(pp) = ed.smart.popup.as_mut() {
        pp.rect = Some(area.response.rect);
    }
    if let Some(row) = click
        && let Some(pp) = ed.smart.popup.as_mut()
    {
        pp.selected = row;
        cmds.push(Cmd::AcceptCompletion);
    }
}

/// Problemliste: alle Diagnosen der offenen Dokumente, Fehler zuerst; Klick springt hin.
pub(super) fn problems_panel(ui: &mut Ui, ed: &mut EditorUi, lang: Lang, cmds: &mut Vec<Cmd>) {
    let list: Vec<(u64, String, usize, usize, Severity, String)> = ed.smart.all_problems().into_iter().map(|(d, s)| (d, ed.docs.get(&d).map(|e| e.title(lang)).unwrap_or_default(), s.line, s.col, s.severity, s.message.clone())).collect();
    ui.horizontal(|ui| {
        ui.label(RichText::new(format!("{} ({})", lang.t("Probleme", "Problems"), list.len() + ed.run.problems.len())).strong());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.small_button("✕").on_hover_text(lang.t("Schließen (Strg+Umschalt+M)", "Close (Ctrl+Shift+M)")).clicked() {
                cmds.push(Cmd::ToggleProblems);
            }
            // Quelle (#369): Smart-Modus, Läufe oder beides.
            super::run_view::problem_filter(ui, ed, lang);
        });
    });
    let (smart, runs) = (ed.run.problem_filter != 2, ed.run.problem_filter != 1);
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        if runs {
            super::run_view::problem_rows(ui, ed, lang, cmds);
        }
        if !smart {
            return;
        }
        if list.is_empty() && ed.run.problems.is_empty() {
            ui.label(RichText::new(lang.t("Keine Probleme in Dateien im Smart-Modus.", "No problems in files in smart mode.")).small().color(style::dim(ui)));
        }
        let u = style::ui();
        for (doc, title, line, col, sev, msg) in list.iter().take(5000) {
            let (icon, c) = match sev {
                Severity::Error => ("✖", u.diag_error),
                Severity::Warning => ("⚠", u.diag_warning),
                Severity::Information => ("ℹ", u.diag_info),
                Severity::Hint => ("·", u.diag_hint),
            };
            let first: String = msg.lines().next().unwrap_or("").chars().take(200).collect();
            let r = ui.horizontal(|ui| {
                ui.label(RichText::new(icon).color(c));
                ui.label(RichText::new(format!("{title}:{}:{}", line + 1, col + 1)).small().color(style::dim(ui)));
                ui.label(RichText::new(first).small());
            });
            if ui.interact(r.response.rect, egui::Id::new(("ed_problem", *doc, *line, *col)), Sense::click()).on_hover_text(msg).clicked() {
                cmds.push(Cmd::OpenAt(*doc, *line));
            }
        }
    });
}

/// Fenster „Language Server“: Sprache, Ordner, Zustand, PID, *Neu starten*/*Anhalten*; Protokoll des gewählten Servers
/// (nur im Speicher).
pub(super) fn servers_window(ctx: &egui::Context, ed: &mut EditorUi, lang: Lang) {
    let mut open = true;
    let mut action: Option<(crate::lsp::Key, bool)> = None;
    egui::Window::new(lang.t("Language Server", "Language servers")).id(style::salted(egui::Id::new("ed_lsp_window"))).open(&mut open).default_size(Vec2::new(640.0, 420.0)).show(ctx, |ui| {
        if ed.smart.servers.entries.is_empty() {
            ui.label(RichText::new(lang.t("Noch kein Server gestartet. Smart-Modus in der Statusleiste wählen.", "No server started yet. Choose Smart mode in the status bar.")).color(style::dim(ui)));
        }
        egui::Grid::new("ed_lsp_grid").num_columns(6).striped(true).spacing([10.0, 4.0]).show(ui, |ui| {
            for h in [lang.t("Server", "Server"), lang.t("Ordner", "Folder"), lang.t("Zustand", "Status"), "PID", lang.t("Speicher", "Memory"), ""] {
                ui.label(RichText::new(h).small().strong());
            }
            ui.end_row();
            let keys: Vec<crate::lsp::Key> = ed.smart.servers.entries.keys().cloned().collect();
            for k in keys {
                let Some(e) = ed.smart.servers.entries.get(&k) else { continue };
                let sel = ed.smart.window_sel.as_ref() == Some(&k);
                if ui.selectable_label(sel, format!("{} ({})", e.server, e.language)).clicked() {
                    ed.smart.window_sel = Some(k.clone());
                }
                ui.label(RichText::new(e.root.display().to_string()).small());
                // Lange Gründe (z. B. die Meldung eines gescheiterten `initialize`) nicht in voller Länge: sonst wird das
                // Fenster breiter als der Bildschirm. Ganz steht er im Tooltip und im Protokoll darunter.
                let st = e.status();
                let short: String = st.chars().take(60).collect();
                let shown = if st.chars().count() > 60 { format!("{short} …") } else { st.clone() };
                ui.label(RichText::new(shown).small()).on_hover_text(st);
                ui.label(RichText::new(e.client.as_ref().and_then(|c| c.pid).map(|p| p.to_string()).unwrap_or_else(|| "–".into())).small());
                // Unter WSL zählt der Prozess in der Distribution, nicht `wsl.exe`: dort „–“.
                let mem = if e.launch.lsp_root.is_some() { None } else { e.client.as_ref().and_then(|c| c.memory()) };
                ui.label(RichText::new(mem.map(|m| format!("{:.0} MB", m as f64 / (1024.0 * 1024.0))).unwrap_or_else(|| "–".into())).small());
                ui.horizontal(|ui| {
                    if ui.small_button(lang.t("Neu starten", "Restart")).clicked() {
                        action = Some((k.clone(), true));
                    }
                    if ui.small_button(lang.t("Anhalten", "Stop")).clicked() {
                        action = Some((k.clone(), false));
                    }
                });
                ui.end_row();
            }
        });
        ui.separator();
        ui.label(RichText::new(lang.t("Protokoll (nur im Speicher, höchstens 1 MB je Server; Mitschnitt der Nachrichten: Einstellungen → Editor → Smart-Modus)", "Log (in memory only, at most 1 MB per server; message trace: Settings → Editor → Smart mode)")).small().color(style::dim(ui)));
        if ed.smart.servers.entries.values().any(|e| e.client.as_ref().is_some_and(|c| c.traced())) {
            ui.label(RichText::new(lang.t("Mitschnitt an: Das Protokoll kann Dateiinhalte zeigen – und ist auf Bildschirmfotos zu sehen, auch auf denen von Agenten (MCP screenshot), solange dieses Fenster offen ist.", "Trace on: the log can show file contents – and is visible in screenshots, also those taken by agents (MCP screenshot), while this window is open.")).small().color(style::ui().warning));
        }
        // Zusammengesetzten Text nur bei neuem Stand bauen (bis zu 1 MB, nicht jedes Bild).
        let sel = ed.smart.window_sel.clone();
        let cur = sel.as_ref().and_then(|k| ed.smart.servers.entries.get(k)).and_then(|e| e.client.as_ref()).map(|c| c.log.rev);
        let stale = match (&ed.smart.log_cache, &sel, cur) {
            (Some((k, r, _)), Some(s), Some(c)) => k != s || *r != c,
            (_, Some(_), Some(_)) => true,
            _ => false,
        };
        if stale && let (Some(k), Some(c)) = (sel.clone(), cur) {
            let text = ed.smart.servers.entries.get(&k).and_then(|e| e.client.as_ref()).map(|c| c.log.text()).unwrap_or_default();
            ed.smart.log_cache = Some((k, c, text));
        }
        let log = match (&ed.smart.log_cache, &sel) {
            (Some((k, _, t)), Some(s)) if k == s => t.as_str(),
            _ => "",
        };
        egui::ScrollArea::vertical().stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| {
            ui.add(egui::Label::new(RichText::new(log).monospace().small()).wrap());
        });
    });
    if let Some((k, restart)) = action {
        if restart {
            ed.smart.servers.restart(&k);
        } else {
            ed.smart.servers.stop(&k);
        }
    }
    if !open {
        ed.smart.window_open = false;
    }
    let _ = Align2::LEFT_TOP;
}

/// Verweisliste (#397, Umschalt+F12): unten wie die Problemliste; Klick springt hin (Datei bei Bedarf geöffnet).
pub(super) fn references_panel(ui: &mut Ui, ed: &mut EditorUi, lang: Lang, cmds: &mut Vec<Cmd>) {
    let scroll_sel = ed.smart.nav.refs.as_mut().is_some_and(|l| std::mem::take(&mut l.scroll));
    let Some(l) = ed.smart.nav.refs.as_ref() else { return };
    ui.horizontal(|ui| {
        let head = if l.title.is_empty() { lang.t("Verweise", "References").to_string() } else { format!("{} „{}“", if l.kbd { lang.t("Verwendungen von", "Usages of") } else { lang.t("Verweise auf", "References to") }, l.title) };
        ui.label(RichText::new(format!("{head} ({})", l.items.len())).strong());
        if l.kbd {
            ui.label(RichText::new(lang.t("↑↓ wählen · Eingabe öffnet · Esc schließt", "↑↓ select · Enter opens · Esc closes")).small().color(style::dim(ui)));
        }
        if l.waiting {
            ui.spinner();
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.small_button("✕").on_hover_text(lang.t("Schließen", "Close")).clicked() {
                cmds.push(Cmd::ToggleReferences);
            }
        });
    });
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        if l.items.is_empty() && !l.waiting {
            ui.label(RichText::new(lang.t("Keine Verweise gefunden.", "No references found.")).small().color(style::dim(ui)));
        }
        for (i, it) in l.items.iter().enumerate().take(5000) {
            let r = ui.horizontal(|ui| {
                let place = format!("{}:{}", it.title, it.loc.range.start.line + 1);
                ui.label(RichText::new(place).small().color(if it.loc.path.is_some() { style::accent() } else { style::dim(ui) }));
                if !it.loc.inside_root {
                    ui.label(RichText::new(lang.t("außerhalb des Projekts", "outside the project")).small().color(style::dim(ui)));
                }
                ui.label(RichText::new(it.preview.as_deref().unwrap_or("…")).small().monospace());
            });
            // Verwendungsliste (#429): gewählter Eintrag für die Tastatur.
            if l.kbd && l.sel == i {
                ui.painter().rect_filled(r.response.rect.expand2(Vec2::new(2.0, 0.0)), 2.0, style::accent().gamma_multiply(0.22));
                if scroll_sel {
                    ui.scroll_to_rect(r.response.rect, None);
                }
            }
            let hover = match &it.loc.path {
                Some(p) => super::smart_nav::short_path(Some(p)),
                None => format!("{} {}", lang.t("Nicht zu öffnen:", "Cannot be opened:"), it.loc.uri),
            };
            if ui.interact(r.response.rect, egui::Id::new(("ed_reference", i)), Sense::click()).on_hover_text(hover).clicked() && it.loc.path.is_some() {
                cmds.push(Cmd::ReferenceOpen(i));
            }
        }
    });
}

/// Vorschau einer Definition (#397, Alt+F12) unter der Cursorzeile: Ausschnitt der Datei, Zielzeile markiert;
/// *Öffnen* springt hin, Esc bzw. ✕ schließt.
pub(super) fn peek_popup(ui: &mut Ui, at: Pos2, width: f32, ed: &mut EditorUi, lang: Lang, cmds: &mut Vec<Cmd>) {
    let Some(p) = ed.smart.nav.peek.as_ref() else { return };
    let id = style::salted(egui::Id::new(("ed_peek", p.group)));
    let mark = super::smart_nav::peek_mark(p);
    egui::Area::new(id).order(egui::Order::Foreground).fixed_pos(at + Vec2::new(0.0, 2.0)).constrain(true).show(ui.ctx(), |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            ui.set_width(width.max(320.0));
            ui.horizontal(|ui| {
                let name = p.loc.path.as_ref().and_then(|x| x.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                ui.label(RichText::new(format!("{name}:{}", p.loc.selection.start.line + 1)).strong()).on_hover_text(super::smart_nav::short_path(p.loc.path.as_deref()));
                if !p.loc.inside_root {
                    ui.label(RichText::new(lang.t("außerhalb des Projekts", "outside the project")).small().color(style::dim(ui)));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("✕").on_hover_text(lang.t("Schließen (Esc)", "Close (Esc)")).clicked() {
                        cmds.push(Cmd::PeekClose);
                    }
                    if ui.small_button(lang.t("Öffnen", "Open")).clicked() {
                        cmds.push(Cmd::PeekOpen);
                    }
                });
            });
            ui.separator();
            match &p.lines {
                None => {
                    ui.spinner();
                }
                Some(Err(e)) => {
                    ui.label(RichText::new(format!("{} {e}", lang.t("Nicht lesbar:", "Cannot read:"))).small().color(style::dim(ui)));
                }
                Some(Ok((first, lines))) => {
                    for (i, l) in lines.iter().enumerate() {
                        let text = RichText::new(format!("{:>5}  {l}", first + i + 1)).monospace().small();
                        if Some(i) == mark {
                            ui.label(text.background_color(style::ui().selection_bg.gamma_multiply(0.6)));
                        } else {
                            ui.label(text);
                        }
                    }
                }
            }
        });
    });
}

/// Markdown eines Servers, schlicht: Überschriften fett, Codeblöcke (```sprache) abgesetzt auf der Farbe der Codeblöcke
/// und – bei bekannter Sprache – mit den Syntaxfarben des Editors ([`super::smart_md`]), `Code` im Text monospace,
/// Absätze umbrochen. Kein HTML, keine Bilder, Links nur als Text.
pub(super) fn markdown(ui: &mut Ui, text: &str, max_lines: usize) {
    let u = style::ui();
    let mut in_code = false;
    let mut info = String::new();
    let mut code = String::new();
    let mut para = String::new();
    let mut shown = 0usize;
    let flush_para = |ui: &mut Ui, para: &mut String| {
        let t = strip_images(&std::mem::take(para));
        let t = t.trim();
        if t.is_empty() {
            return;
        }
        let mut job = egui::text::LayoutJob::default();
        let font = egui::TextStyle::Body.resolve(ui.style());
        let mono = egui::TextStyle::Monospace.resolve(ui.style());
        let color = ui.visuals().text_color();
        for (i, part) in t.split('`').enumerate() {
            if i % 2 == 1 {
                job.append(part, 0.0, egui::TextFormat { font_id: mono.clone(), color, background: u.code_bg, ..Default::default() });
            } else {
                job.append(&md_plain(part), 0.0, egui::TextFormat { font_id: font.clone(), color, ..Default::default() });
            }
        }
        ui.add(egui::Label::new(job).wrap());
    };
    for line in text.lines() {
        if shown >= max_lines {
            ui.label(RichText::new("…").color(style::dim(ui)));
            return;
        }
        if line.trim_start().starts_with("```") {
            if in_code {
                super::smart_md::code_block(ui, &info, &code);
                code.clear();
            } else {
                flush_para(ui, &mut para);
                info = line.trim_start().trim_start_matches('`').trim().to_string();
            }
            in_code = !in_code;
            continue;
        }
        shown += 1;
        if in_code {
            code.push_str(line);
            code.push('\n');
        } else if let Some(h) = line.trim_start().strip_prefix('#') {
            flush_para(ui, &mut para);
            ui.label(RichText::new(md_plain(h.trim_start_matches('#').trim())).strong());
        } else if line.trim().is_empty() || line.trim() == "---" {
            flush_para(ui, &mut para);
        } else {
            if !para.is_empty() {
                para.push(' ');
            }
            para.push_str(line.trim());
        }
    }
    if in_code && !code.is_empty() {
        super::smart_md::code_block(ui, &info, &code);
    }
    flush_para(ui, &mut para);
}

/// Text außerhalb von `Code` (#432): Fett-Marken weg, Escapes (`\\-`, `\\.`, `\\_` … wie die CSS-/HTML-Server sie
/// schicken) aufgelöst, die häufigen HTML-Entitäten (`&lt;` …) als Zeichen, Links `[Text](Ziel)` als Text (nie geöffnet).
pub(super) fn md_plain(s: &str) -> String {
    let s = s.replace("**", "");
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\\'
            && let Some(&n) = it.peek()
            && n.is_ascii_punctuation()
        {
            out.push(n);
            it.next();
        } else {
            out.push(c);
        }
    }
    // Links: `[Text](Ziel)` → `Text` (Bilder sind schon weg, [`strip_images`]).
    let mut res = String::with_capacity(out.len());
    let mut rest = out.as_str();
    while let Some(i) = rest.find('[') {
        let tail = &rest[i + 1..];
        match tail.find("](").and_then(|a| tail[a + 2..].find(')').map(|b| (a, a + 2 + b))).filter(|(a, _)| !tail[..*a].contains('[')) {
            Some((a, end)) => {
                res.push_str(&rest[..i]);
                res.push_str(&tail[..a]);
                rest = &tail[end + 1..];
            }
            None => {
                res.push_str(&rest[..=i]);
                rest = tail;
            }
        }
    }
    res.push_str(rest);
    res.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&nbsp;", " ").replace("&amp;", "&")
}

#[cfg(test)]
#[test]
fn markdown_text_resolves_escapes_entities_and_links() {
    assert_eq!(md_plain("@counter\\-style descriptor\\. Syntax: \\[ &lt;integer&gt; \\]\\#"), "@counter-style descriptor. Syntax: [ <integer> ]#");
    assert_eq!(md_plain("The **`x`** [MDN Reference](https://developer.mozilla.org/x) end"), "The `x` MDN Reference end");
    assert_eq!(md_plain("a \\_b\\_ \\* c\\d [no link"), "a _b_ * c\\d [no link");
    assert_eq!(md_plain("&amp;lt;"), "&lt;", "nur einmal dekodiert");
}

/// Bilder in Markdown (`![alt](ziel)`, z. B. `data:`-Bilder von texlab) werden nie geladen: nur der Alternativtext bleibt.
pub(super) fn strip_images(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find("![") {
        out.push_str(&rest[..i]);
        let tail = &rest[i + 2..];
        match tail.find("](").and_then(|a| tail[a + 2..].find(')').map(|b| (a, a + 2 + b))) {
            Some((a, end)) => {
                out.push_str(&tail[..a]);
                rest = &tail[end + 1..];
            }
            None => {
                out.push_str("![");
                rest = tail;
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
#[test]
fn markdown_images_keep_only_their_alt_text() {
    assert_eq!(strip_images("a ![sec](data:image/png;base64,iVBOR) b"), "a sec b");
    assert_eq!(strip_images("![x](y)![z](w)"), "xz");
    assert_eq!(strip_images("no ![broken"), "no ![broken");
    assert_eq!(strip_images("plain [link](u)"), "plain [link](u)");
}

/// Hover-Popup (#397): Diagnosen oben, darunter die Dokumentation des Servers. Seit 3.5.1 (#427) mit der Maus am
/// rechten und unteren Rand sowie an der Ecke größenveränderbar (`size` = gespeicherte Breite und Höhe); Doppelklick auf
/// die Ecke setzt die Standardgröße. Der Inhalt scrollt senkrecht. Mit der Standardgröße schrumpft das Popup wie früher auf
/// den Inhalt, eine eigene Größe gilt fest.
pub(super) fn hover_popup(ui: &mut Ui, ed: &mut EditorUi, lang: Lang, size: (u32, u32)) {
    use crate::lsp::features::Content;
    let Some(h) = ed.smart.info.hover.as_mut() else { return };
    // Die gezogene Größe gilt, bis die Einstellung sie übernommen hat.
    if h.live.is_some_and(|(w, hh)| !h.dragging && (w.round() as u32, hh.round() as u32) == size) {
        h.live = None;
    }
    let screen = ui.ctx().content_rect().size();
    let (w, hgt) = super::smart_info::clamp_hover_size(h.live.map_or(size.0 as f32, |l| l.0), h.live.map_or(size.1 as f32, |l| l.1), screen);
    let fixed = h.live.is_some() || super::smart_info::is_custom_size(size);
    let h = &*h;
    let id = style::salted(egui::Id::new(("ed_hover", h.group)));
    let u = style::ui();
    // Ergebnis der Ränder: neue Größe, Ziehen, Ende des Ziehens, Doppelklick.
    let mut grip: Option<((f32, f32), bool, bool, bool)> = None;
    let mut held_grip = false;
    let r = egui::Area::new(id).order(egui::Order::Tooltip).fixed_pos(h.at + Vec2::new(0.0, 14.0)).constrain(true).show(ui.ctx(), |ui| {
        let fr = egui::Frame::popup(ui.style()).show(ui, |ui| {
            if fixed {
                ui.set_width(w);
            } else {
                ui.set_max_width(w);
            }
            // Mindesthöhe = Zielhöhe: Die Fläche (Area) gibt nur die Größe des Vorbilds frei; ohne sie bliebe der
            // Scrollbereich bei egui's 64 Punkten hängen. Mit der Standardgröße schrumpft er trotzdem auf kurzen Inhalt.
            let sa = egui::ScrollArea::vertical().id_salt("hover_scroll").max_height(hgt).min_scrolled_height(hgt).auto_shrink([!fixed, !fixed]);
            sa.show(ui, |ui| {
                for (sev, msg) in &h.diags {
                    let (icon, c) = match sev {
                        Severity::Error => ("✖", u.diag_error),
                        Severity::Warning => ("⚠", u.diag_warning),
                        Severity::Information => ("ℹ", u.diag_info),
                        Severity::Hint => ("·", u.diag_hint),
                    };
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(icon).color(c));
                        let m: String = msg.chars().take(2000).collect();
                        ui.add(egui::Label::new(m).wrap());
                    });
                }
                if !h.diags.is_empty() && (h.hover.is_some() || h.waiting) {
                    ui.separator();
                }
                if h.waiting && h.hover.is_none() {
                    ui.label(RichText::new(lang.t("Lädt …", "Loading …")).small().color(style::dim(ui)));
                }
                if let Some(x) = &h.hover {
                    for c in &x.contents {
                        match c {
                            Content::Markdown(s) => markdown(ui, s, 200),
                            Content::Plain(s) => {
                                ui.add(egui::Label::new(s.chars().take(8000).collect::<String>()).wrap());
                            }
                            Content::Code { language, value } => super::smart_md::code_block(ui, language, value),
                        }
                    }
                }
            });
            // Sichtbare Größe des Inhalts: Ausgang beim Ziehen, wenn das Popup auf den Inhalt geschrumpft ist.
            ui.min_rect().size()
        });
        // Griffe (#427): rechter Rand, unterer Rand, Ecke – im Popup, über dem Inhalt.
        let shown = fr.inner;
        let rc = fr.response.rect;
        let t = 6.0;
        let zones = [
            ("r", Rect::from_min_max(Pos2::new(rc.right() - t, rc.top() + t), Pos2::new(rc.right(), rc.bottom() - 14.0)), egui::CursorIcon::ResizeHorizontal, (1.0, 0.0)),
            ("b", Rect::from_min_max(Pos2::new(rc.left() + t, rc.bottom() - t), Pos2::new(rc.right() - 14.0, rc.bottom())), egui::CursorIcon::ResizeVertical, (0.0, 1.0)),
            ("c", Rect::from_min_max(rc.right_bottom() - Vec2::splat(14.0), rc.right_bottom()), egui::CursorIcon::ResizeNwSe, (1.0, 1.0)),
        ];
        let (mut dx, mut dy, mut dragging, mut stopped, mut double, mut held) = (0.0, 0.0, false, false, false, false);
        for (name, zone, cursor, (mx, my)) in zones {
            let resp = ui.interact(zone, id.with(name), Sense::click_and_drag()).on_hover_cursor(cursor);
            if resp.double_clicked() {
                double = true;
            }
            // Schon das Drücken zählt: Zieht man schnell nach außen, verlässt der Zeiger das Popup, bevor egui das
            // Ziehen erkennt – ohne das schlösse es sich.
            if resp.is_pointer_button_down_on() {
                held = true;
            }
            if resp.dragged() {
                dragging = true;
                let d = resp.drag_delta();
                dx += d.x * mx;
                dy += d.y * my;
            }
            stopped |= resp.drag_stopped();
        }
        let col = style::dim(ui);
        let c = rc.right_bottom() - Vec2::splat(3.0);
        for k in [4.0_f32, 8.0] {
            ui.painter().line_segment([c + Vec2::new(-k, 0.0), c + Vec2::new(0.0, -k)], egui::Stroke::new(1.0, col));
        }
        if dragging || stopped || double {
            // Ohne eigene Größe ab der sichtbaren Größe ziehen (sonst spränge das Popup auf die volle Standardgröße).
            let (bw, bh) = if fixed { (w, hgt) } else { (shown.x.min(w), shown.y.min(hgt)) };
            grip = Some(((bw + dx, bh + dy), dragging, stopped, double));
        }
        held_grip = held;
    });
    let at_rect = r.response.rect;
    let mut save = None;
    if let Some(h) = ed.smart.info.hover.as_mut() {
        h.rect = Some(at_rect);
        // Gedrückt auf einem Griff gilt schon als Ziehen (offen halten), ohne die Größe zu ändern.
        h.dragging = held_grip;
        if let Some((want, dragging, stopped, double)) = grip {
            if double {
                h.live = None;
                save = Some((crate::lsp::HOVER_WIDTH_DEFAULT, crate::lsp::HOVER_HEIGHT_DEFAULT));
            } else {
                let (nw, nh) = super::smart_info::clamp_hover_size(want.0, want.1, screen);
                h.live = Some((nw, nh));
                h.dragging = dragging || held_grip;
                if stopped {
                    save = Some((nw.round() as u32, nh.round() as u32));
                }
            }
            ui.ctx().request_repaint();
        }
    }
    if save.is_some() {
        ed.smart.info.size_save = save;
    }
}

/// Signaturhilfe (#397) über der Cursorzeile (`top` = Oberkante des Cursors): aktiver Parameter hervorgehoben,
/// darunter seine Dokumentation.
pub(super) fn signature_popup(ui: &mut Ui, top: Pos2, ed: &mut EditorUi, lang: Lang) {
    let Some(help) = ed.smart.info.sig.as_ref().and_then(|s| s.help.clone()) else { return };
    let group = ed.smart.info.sig.as_ref().map(|s| s.group).unwrap_or(0);
    let Some(sig) = help.signatures.get(help.active_signature) else { return };
    let id = style::salted(egui::Id::new(("ed_signature", group)));
    let active = help.active_parameter.and_then(|i| sig.parameters.get(i));
    egui::Area::new(id).order(egui::Order::Foreground).pivot(Align2::LEFT_BOTTOM).fixed_pos(top - Vec2::new(0.0, 2.0)).constrain(true).show(ui.ctx(), |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            ui.set_max_width(620.0);
            let mono = egui::TextStyle::Monospace.resolve(ui.style());
            let color = ui.visuals().text_color();
            let mut job = egui::text::LayoutJob::default();
            let chars: Vec<char> = sig.label.chars().collect();
            let hl = active.and_then(|p| p.range.clone()).filter(|r| r.end <= chars.len());
            let parts: Vec<(Range<usize>, bool)> = match &hl {
                Some(r) => vec![(0..r.start, false), (r.clone(), true), (r.end..chars.len(), false)],
                None => vec![(0..chars.len(), false)],
            };
            for (r, on) in parts {
                let s: String = chars[r].iter().collect();
                let fmt = if on { egui::TextFormat { font_id: mono.clone(), color: style::accent(), underline: egui::Stroke::new(1.0_f32, style::accent()), ..Default::default() } } else { egui::TextFormat { font_id: mono.clone(), color, ..Default::default() } };
                job.append(&s, 0.0, fmt);
            }
            ui.horizontal(|ui| {
                if help.signatures.len() > 1 {
                    ui.label(RichText::new(format!("{}/{}", help.active_signature + 1, help.signatures.len())).small().color(style::dim(ui)));
                }
                ui.add(egui::Label::new(job).wrap());
            });
            let doc = active.map(|p| &p.documentation).filter(|d| !d.is_empty()).or(Some(&sig.documentation)).filter(|d| !d.is_empty());
            if let Some(d) = doc {
                ui.separator();
                for c in d.iter().take(3) {
                    use crate::lsp::features::Content;
                    match c {
                        Content::Markdown(s) => markdown(ui, s, 12),
                        Content::Plain(s) | Content::Code { value: s, .. } => {
                            ui.label(RichText::new(s.chars().take(600).collect::<String>()).small());
                        }
                    }
                }
            }
            let _ = lang;
        });
    });
}
