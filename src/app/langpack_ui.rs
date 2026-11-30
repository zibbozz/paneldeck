//! *Einstellungen → Editor → Sprachpaket* (#368): Ordner und Version des Pakets (Warnung bei anderer Version), alle
//! Werkzeuge mit Version, Art, Sprachen, Lizenz, Herkunft (Sprachpaket / eigener Pfad / PATH), Prüfsumme („geändert“
//! ist nur eine Warnung), *Version prüfen*, eigener Pfad je Werkzeug, Formatierer/Linter einschalten (Standard aus),
//! Stilprüfungen von `paneldeck-ls` (Standard aus), Hinweise auf fehlende Laufzeiten (`winget`-Befehl zum Kopieren).
//!
//! Plattenzugriffe und Prozesse laufen nie im UI-Thread: Prüfsummen und *Version prüfen* in Hilfsfäden, Ergebnisse in
//! einem kleinen Speicher dieses Moduls.

use super::*;
use super::settings_items::{block, note, srow, RowCx};
use crate::lsp::langpack::{self, Integrity, Kind, Pack};
use crate::lsp::langtools;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Ergebnisse aus den Hilfsfäden je Werkzeug.
#[derive(Default)]
struct Checks {
    integrity: HashMap<String, Option<Integrity>>,
    version: HashMap<String, Option<Result<String, String>>>,
}

static CHECKS: Mutex<Option<Checks>> = Mutex::new(None);

fn with_checks<R>(f: impl FnOnce(&mut Checks) -> R) -> R {
    let mut g = CHECKS.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(Checks::default))
}

/// Prüfsumme im Hintergrund anstoßen (einmal je Werkzeug und Laden des Pakets).
fn integrity(t: &langpack::Tool, ctx: &egui::Context) -> Option<Integrity> {
    let key = format!("{}|{}", t.dir.display(), t.version);
    if let Some(r) = with_checks(|c| c.integrity.get(&key).cloned()) {
        return r;
    }
    with_checks(|c| c.integrity.insert(key.clone(), None));
    let (t2, ctx2) = (t.clone(), ctx.clone());
    std::thread::spawn(move || {
        let r = langpack::verify(&t2);
        with_checks(|c| c.integrity.insert(key, Some(r)));
        ctx2.request_repaint();
    });
    None
}

fn start_version_check(name: &str, program: std::path::PathBuf, args: Vec<String>, ctx: &egui::Context) {
    with_checks(|c| c.version.insert(name.to_string(), None));
    let (n, ctx2) = (name.to_string(), ctx.clone());
    std::thread::spawn(move || {
        let r = langpack::check_version(&program, &args);
        with_checks(|c| c.version.insert(n, Some(r)));
        ctx2.request_repaint();
    });
}

impl App {
    pub(super) fn editor_langpack_page(&mut self, ui: &mut Ui, cx: &RowCx) {
        let lang = cx.lang;
        let ctx = ui.ctx().clone();
        let top = ui.cursor().top();
        let pack: Option<Arc<Pack>> = self.ed.smart.pack_now(std::time::Instant::now());
        note(ui, cx, lang.t(
            "Das Sprachpaket bringt Sprachserver, Formatierer und Linter mit (auch Node.js und PHP für einige davon). Es kommt mit dem Voll-Installer (Komponente „Sprachpaket“) oder aus dem portablen ZIP mit Sprachpaket in den Ordner unten – Paneldeck lädt nie etwas herunter. Jedes Werkzeug lässt sich durch einen eigenen Pfad ersetzen.",
            "The language pack brings language servers, formatters and linters (and Node.js and PHP for some of them). It comes with the full installer (component “Language pack”) or from the portable ZIP with the language pack into the folder below – Paneldeck never downloads anything. Every tool can be replaced by an own path.",
        ));
        let Some(pack) = pack else {
            ui.spinner();
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        };
        block(ui, cx, "pack_folder", false, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(lang.t("Ordner:", "Folder:")).strong());
                ui.label(RichText::new(pack.dir.display().to_string()).monospace().small());
                if ui.small_button(lang.t("Pfad kopieren", "Copy path")).clicked() {
                    ui.ctx().copy_text(pack.dir.display().to_string());
                }
            });
            if !pack.present {
                ui.label(RichText::new(lang.t(
                    "Kein Sprachpaket installiert. Smart-Modus geht dann nur mit einem eigenen Pfad je Sprache oder einem Server im PATH; Sprachen ohne beides sind im Modus-Menü ausgegraut.",
                    "No language pack installed. Smart mode then only works with an own path per language or a server in PATH; languages without either are greyed out in the mode menu.",
                )).color(style::ui().warning));
                return;
            }
            let ver = pack.manifest.as_ref().map(|m| m.version.clone()).unwrap_or_default();
            ui.label(format!("{} {}", lang.t("Kennung des Pakets:", "Pack ID:"), if ver.is_empty() { "?".into() } else { ver }));
            if let Some(size) = pack.manifest.as_ref().and_then(|m| m.size_bytes) {
                ui.label(format!("{} ≈ {} MB", lang.t("Größe", "Size"), size / (1024 * 1024)));
            }
            // Nur das Format von pack.json zählt (die Kennung des Pakets ist unabhängig von der Programmversion, W4).
            if pack.format_mismatch().is_some() {
                ui.label(RichText::new(lang.t(
                    "Warnung: Das Paket hat ein Format, das diese Paneldeck-Version nicht kennt (oder pack.json fehlt). Die Werkzeuge werden trotzdem geladen; ein passendes Paket kommt mit dem Voll-Installer bzw. dem Selbst-Update.",
                    "Warning: the pack has a format this Paneldeck version does not know (or pack.json is missing). The tools are still loaded; a matching pack comes with the full installer or the self-update.",
                )).color(style::ui().warning));
            }
            for (folder, why) in &pack.problems {
                ui.label(RichText::new(format!("{folder}: {why}")).small().color(style::ui().warning));
            }
        });
        let s = &mut self.settings.editor.smart;
        srow(ui, cx, "pack_style", |ui| {
            style::toggle(ui, &mut s.langpack.style);
        });
        let mut kinds: Vec<Kind> = pack.tools.iter().map(|t| t.kind).collect();
        kinds.sort();
        kinds.dedup();
        block(ui, cx, "pack_tools", false, |ui| {
            for kind in kinds {
                let title = match kind {
                    Kind::Server => lang.t("Sprachserver", "Language servers"),
                    Kind::Formatter => lang.t("Formatierer (Standard aus)", "Formatters (off by default)"),
                    Kind::Linter => lang.t("Linter (Standard aus)", "Linters (off by default)"),
                    Kind::Runtime => lang.t("Laufzeiten", "Runtimes"),
                };
                egui::CollapsingHeader::new(title).id_salt(("pack_kind", kind.id())).default_open(kind == Kind::Server).show(ui, |ui| {
                    egui::Grid::new(("pack_grid", kind.id())).num_columns(3).spacing([12.0, 4.0]).striped(true).show(ui, |ui| {
                        for t in pack.tools.iter().filter(|t| t.kind == kind) {
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    if matches!(kind, Kind::Formatter | Kind::Linter) {
                                        let mut on = s.langpack.enabled.contains(&t.name);
                                        if ui.checkbox(&mut on, "").on_hover_text(lang.t("Einschalten (läuft nur in vertrauenswürdigen Ordnern)", "Switch on (runs only in trusted folders)")).changed() {
                                            if on {
                                                s.langpack.enabled.insert(t.name.clone());
                                            } else {
                                                s.langpack.enabled.remove(&t.name);
                                            }
                                        }
                                    }
                                    ui.label(RichText::new(&t.name).strong());
                                    ui.label(RichText::new(&t.version).small());
                                });
                                ui.label(RichText::new(format!("{} · {}", t.license, t.languages.join(", "))).small().color(style::dim(ui)));
                            });
                            ui.vertical(|ui| {
                                let own = s.langpack.tool_paths.get(&t.name).cloned();
                                let origin = if own.is_some() { crate::lsp::servers::Origin::OwnTool } else { crate::lsp::servers::Origin::Pack };
                                if t.bundled && own.is_none() {
                                    // paneldeck-ls liegt seit 3.5.0 neben paneldeck.exe (Grundpaket), nicht im Sprachpaket
                                    ui.label(RichText::new(lang.t("Programmordner", "program folder")).small());
                                } else {
                                    ui.label(RichText::new(origin.label(lang)).small());
                                }
                                match integrity(t, &ctx) {
                                    Some(Integrity::Modified) => {
                                        ui.label(RichText::new(lang.t("geändert", "modified")).small().color(style::ui().warning)).on_hover_text(lang.t("Die Datei weicht vom Paket ab (anderer SHA-256). Das Werkzeug wird trotzdem geladen.", "The file differs from the pack (other SHA-256). The tool is still loaded."));
                                    }
                                    Some(Integrity::Missing) => {
                                        ui.label(RichText::new(lang.t("Datei fehlt", "file missing")).small().color(style::ui().warning));
                                    }
                                    _ => {}
                                }
                                if let Some((what, cmd)) = langpack::toolchain_hint(&t.name) {
                                    ui.horizontal(|ui| {
                                        ui.label(RichText::new(format!("{} {what}:", lang.t("braucht", "needs"))).small().color(style::dim(ui)));
                                        ui.label(RichText::new(cmd).monospace().small());
                                        if ui.small_button("⧉").on_hover_text(lang.t("Befehl kopieren", "Copy command")).clicked() {
                                            ui.ctx().copy_text(cmd.to_string());
                                        }
                                    });
                                }
                            });
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    let running = with_checks(|c| c.version.get(&t.name).is_some_and(|r| r.is_none()));
                                    if ui.add_enabled(!running && !t.version_args.is_empty(), egui::Button::new(lang.t("Version prüfen", "Check version")).small()).clicked()
                                        && let Some((prog, mut args)) = pack.command(t, t.languages.first().map(String::as_str).unwrap_or(""), s.langpack.tool_paths.get(&t.name).map(|p| p.as_path()), &s.langpack.tool_paths)
                                    {
                                        // statt der Server-Argumente die Versions-Argumente
                                        args.truncate(args.len() - t.args.len());
                                        args.extend(t.version_args.iter().cloned());
                                        start_version_check(&t.name, prog, args, &ctx);
                                    }
                                    match with_checks(|c| c.version.get(&t.name).cloned()) {
                                        Some(None) => {
                                            ui.spinner();
                                        }
                                        Some(Some(Ok(v))) => {
                                            ui.label(RichText::new(&v).small());
                                            if !t.version.is_empty() && !v.contains(&t.version) {
                                                ui.label(RichText::new(lang.t("andere Version als im Paket", "other version than in the pack")).small().color(style::ui().warning));
                                            }
                                        }
                                        Some(Some(Err(e))) => {
                                            ui.label(RichText::new(e).small().color(style::ui().warning));
                                        }
                                        None => {}
                                    }
                                });
                                let shown = s.langpack.tool_paths.get(&t.name).map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
                                if let Some(txt) = super::editor_services::buffered_edit(ui, ("pack_tool_path", t.name.as_str()), shown, lang.t("eigener Pfad …", "own path …")) {
                                    let p = std::path::PathBuf::from(txt.trim());
                                    if txt.trim().is_empty() {
                                        s.langpack.tool_paths.remove(&t.name);
                                    } else if p.is_absolute() {
                                        s.langpack.tool_paths.insert(t.name.clone(), p);
                                    }
                                }
                            });
                            ui.end_row();
                        }
                    });
                });
            }
        });
        // Installierte Programme außerhalb des Pakets (Compiler-Ausgaben als Diagnosen, Tidy)
        let found = self.ed.smart.system_tools_found();
        block(ui, cx, "pack_system_tools", false, |ui| {
            egui::CollapsingHeader::new(lang.t("Installierte Programme (nicht im Paket)", "Installed programs (not in the pack)")).id_salt("pack_system").show(ui, |ui| {
                egui::Grid::new("pack_system_grid").num_columns(3).spacing([12.0, 4.0]).striped(true).show(ui, |ui| {
                    for (name, _, de, en) in langtools::SYSTEM_TOOLS {
                        let mut on = s.langpack.enabled.contains(*name);
                        if ui.checkbox(&mut on, *name).changed() {
                            if on {
                                s.langpack.enabled.insert(name.to_string());
                            } else {
                                s.langpack.enabled.remove(*name);
                            }
                        }
                        ui.vertical(|ui| {
                            ui.label(RichText::new(lang.t(de, en)).small());
                            match s.langpack.tool_paths.get(*name).or(found.get(*name)) {
                                Some(p) => ui.label(RichText::new(p.display().to_string()).small().color(style::dim(ui))),
                                None => ui.label(RichText::new(lang.t("nicht gefunden – eigener Pfad nötig", "not found – own path needed")).small().color(style::ui().warning)),
                            };
                        });
                        let shown = s.langpack.tool_paths.get(*name).map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
                        if let Some(txt) = super::editor_services::buffered_edit(ui, ("pack_sys_path", name), shown, lang.t("eigener Pfad …", "own path …")) {
                            let p = std::path::PathBuf::from(txt.trim());
                            if txt.trim().is_empty() {
                                s.langpack.tool_paths.remove(*name);
                            } else if p.is_absolute() {
                                s.langpack.tool_paths.insert(name.to_string(), p);
                            }
                        }
                        ui.end_row();
                    }
                });
            });
        });
        let dir = self.dir.clone();
        let errs = self.ed.smart.tooldef_errors();
        block(ui, cx, "pack_own_tools", false, |ui| own_tools_ui(ui, &dir, &errs, lang));
        let trusted: Vec<std::path::PathBuf> = self.ed.smart.trust(&dir).folders().to_vec();
        block(ui, cx, "pack_rules", false, |ui| rule_browser_ui(ui, &dir, &trusted, &pack, &self.settings.editor.smart.langpack.tool_paths, lang));
        if ui.button(lang.t("Paket neu lesen", "Reload pack")).clicked() {
            self.ed.smart.reload_pack();
            with_checks(|c| *c = Checks::default());
        }
        super::tutorial::spot_since(ui, super::tutorial::Spot::EditorLangpack, top);
    }
}

/// Zustand des Formulars für eigene Werkzeug-Definitionen und des Regel-Browsers (nur Oberfläche).
#[derive(Default)]
struct Forms {
    /// Bearbeitete Definition (Index in der Datei oder neu) und ihre Felder.
    edit: Option<(Option<usize>, OwnForm)>,
    error: Option<String>,
    rules_root: Option<std::path::PathBuf>,
    rules_tool: String,
    rules: Option<langtools::ProjectRules>,
    search: String,
    /// Liste aus dem Werkzeug (`--list-rules`) je Werkzeug: `None` = läuft.
    listed: HashMap<String, Option<Result<Vec<(String, String)>, String>>>,
}

#[derive(Clone, Default)]
struct OwnForm {
    name: String,
    formatter: bool,
    command: String,
    args: String,
    languages: String,
    output: String,
    regex: String,
    stdin: bool,
    on_save: bool,
    enabled: bool,
}

impl OwnForm {
    fn from_value(v: &Value) -> OwnForm {
        let list = |k: &str| v[k].as_array().map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>()).unwrap_or_default();
        OwnForm {
            name: v["name"].as_str().unwrap_or("").into(),
            formatter: v["kind"] == "formatter",
            command: v["command"].as_str().unwrap_or("").into(),
            args: list("args").iter().map(|a| if a.contains(' ') { format!("\"{a}\"") } else { a.to_string() }).collect::<Vec<_>>().join(" "),
            languages: list("languages").join(", "),
            output: v["output"].as_str().unwrap_or("sarif").into(),
            regex: v["regex"].as_str().unwrap_or("").into(),
            stdin: v["stdin"].as_bool().unwrap_or(false),
            on_save: v["on_save"].as_bool().unwrap_or(false),
            enabled: v["enabled"].as_bool() != Some(false),
        }
    }

    /// Felder zurück in JSON; unbekannte Felder der alten Fassung bleiben erhalten.
    fn to_value(&self, old: Option<&Value>) -> Value {
        let mut v = old.cloned().filter(Value::is_object).unwrap_or_else(|| serde_json::json!({}));
        v["name"] = self.name.trim().into();
        v["kind"] = if self.formatter { "formatter" } else { "linter" }.into();
        v["command"] = self.command.trim().into();
        v["args"] = super::editor_services::split_args(&self.args).into();
        v["languages"] = self.languages.split([',', ' ']).map(str::trim).filter(|s| !s.is_empty()).collect::<Vec<_>>().into();
        v["output"] = self.output.clone().into();
        if self.output == "regex" {
            v["regex"] = self.regex.clone().into();
        } else if let Some(o) = v.as_object_mut() {
            o.remove("regex");
        }
        v["stdin"] = self.stdin.into();
        v["on_save"] = self.on_save.into();
        v["enabled"] = self.enabled.into();
        v
    }
}

static FORMS: Mutex<Option<Forms>> = Mutex::new(None);

fn with_forms<R>(f: impl FnOnce(&mut Forms) -> R) -> R {
    let mut g = FORMS.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(Forms::default))
}

fn read_defs(dir: &std::path::Path) -> Vec<Value> {
    std::fs::read(dir.join(langtools::DEFS_FILE)).ok().and_then(|b| String::from_utf8(b).ok()).and_then(|s| serde_json::from_str::<Value>(crate::state::strip_bom(&s)).ok()).and_then(|v| v["tools"].as_array().cloned()).unwrap_or_default()
}

/// Eigene Werkzeug-Definitionen (öffentliches Format `tool-definitions.json`): Liste, Formular, Fehler.
fn own_tools_ui(ui: &mut Ui, dir: &std::path::Path, errs: &[String], lang: Lang) {
    egui::CollapsingHeader::new(lang.t("Eigene Werkzeuge", "Own tools")).id_salt("pack_own").show(ui, |ui| {
        ui.label(RichText::new(lang.t(
            "Eigene Formatierer und Linter (gespeichert in tool-definitions.json im Datenordner; das Format ist öffentlich und dokumentiert). Sie laufen nur in vertrauenswürdigen Ordnern.",
            "Own formatters and linters (stored in tool-definitions.json in the data folder; the format is public and documented). They run only in trusted folders.",
        )).small().color(style::dim(ui)));
        for e in errs {
            ui.label(RichText::new(e).small().color(style::ui().warning));
        }
        let defs = read_defs(dir);
        let mut remove = None;
        for (i, d) in defs.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.label(RichText::new(d["name"].as_str().unwrap_or("?")).strong());
                ui.label(RichText::new(format!("{} · {}", d["kind"].as_str().unwrap_or(""), d["output"].as_str().unwrap_or(""))).small());
                if d["enabled"].as_bool() == Some(false) {
                    ui.label(RichText::new(lang.t("aus", "off")).small().color(style::dim(ui)));
                }
                if ui.small_button(lang.t("Bearbeiten", "Edit")).clicked() {
                    with_forms(|f| f.edit = Some((Some(i), OwnForm::from_value(d))));
                }
                if ui.small_button("✕").on_hover_text(lang.t("Entfernen", "Remove")).clicked() {
                    remove = Some(i);
                }
            });
        }
        if let Some(i) = remove {
            let mut v = defs.clone();
            v.remove(i);
            let r = langtools::save_own(dir, &v);
            with_forms(|f| f.error = r.err().map(|e| e.to_string()));
        }
        if with_forms(|f| f.edit.is_none()) && ui.button(lang.t("+ Werkzeug", "+ Tool")).clicked() {
            with_forms(|f| f.edit = Some((None, OwnForm { output: "sarif".into(), enabled: true, ..OwnForm::default() })));
        }
        let mut save: Option<(Option<usize>, OwnForm)> = None;
        let mut cancel = false;
        with_forms(|f| {
            let Some((idx, form)) = f.edit.as_mut() else { return };
            egui::Grid::new("own_tool_form").num_columns(2).spacing([8.0, 4.0]).show(ui, |ui| {
                ui.label(lang.t("Name", "Name"));
                ui.text_edit_singleline(&mut form.name);
                ui.end_row();
                ui.label(lang.t("Art", "Kind"));
                ui.horizontal(|ui| {
                    ui.radio_value(&mut form.formatter, false, lang.t("Linter", "Linter"));
                    ui.radio_value(&mut form.formatter, true, lang.t("Formatierer", "Formatter"));
                });
                ui.end_row();
                ui.label(lang.t("Programm (absolut)", "Program (absolute)"));
                ui.add(egui::TextEdit::singleline(&mut form.command).desired_width(320.0));
                ui.end_row();
                ui.label(lang.t("Argumente", "Arguments"));
                ui.add(egui::TextEdit::singleline(&mut form.args).desired_width(320.0).hint_text("--format json ${file}"));
                ui.end_row();
                ui.label(lang.t("Sprachen", "Languages"));
                ui.add(egui::TextEdit::singleline(&mut form.languages).hint_text("lua, python"));
                ui.end_row();
                ui.label(lang.t("Ausgabe", "Output"));
                egui::ComboBox::from_id_salt("own_tool_output").selected_text(form.output.clone()).show_ui(ui, |ui| {
                    for o in ["sarif", "checkstyle", "rdjson", "regex", "json:phpstan", "json:phpcs", "json:stylelint", "json:lsp", "text", "file"] {
                        ui.selectable_value(&mut form.output, o.to_string(), o);
                    }
                });
                ui.end_row();
                if form.output == "regex" {
                    ui.label(lang.t("Regulärer Ausdruck", "Regular expression"));
                    ui.add(egui::TextEdit::singleline(&mut form.regex).desired_width(320.0).hint_text("^(?P<line>\\d+):(?P<col>\\d+): (?P<message>.*)$"));
                    ui.end_row();
                }
                ui.label("");
                ui.horizontal(|ui| {
                    ui.checkbox(&mut form.stdin, lang.t("Text über stdin", "Text via stdin"));
                    ui.checkbox(&mut form.on_save, lang.t("nur beim Speichern", "only on save"));
                    ui.checkbox(&mut form.enabled, lang.t("an", "on"));
                });
                ui.end_row();
            });
            ui.horizontal(|ui| {
                if ui.button(lang.t("Speichern", "Save")).clicked() {
                    save = Some((*idx, form.clone()));
                }
                if ui.button(lang.t("Abbrechen", "Cancel")).clicked() {
                    cancel = true;
                }
            });
            if let Some(e) = &f.error {
                ui.label(RichText::new(e).small().color(style::ui().warning));
            }
        });
        if cancel {
            with_forms(|f| {
                f.edit = None;
                f.error = None;
            });
        }
        if let Some((idx, form)) = save {
            let mut v = defs.clone();
            let new = form.to_value(idx.and_then(|i| v.get(i)));
            let r = langtools::check_own(&new).and_then(|_| {
                match idx {
                    Some(i) if i < v.len() => v[i] = new,
                    _ => v.push(new),
                }
                langtools::save_own(dir, &v).map_err(|e| e.to_string())
            });
            with_forms(|f| match r {
                Ok(()) => {
                    f.edit = None;
                    f.error = None;
                }
                Err(e) => f.error = Some(e),
            });
        }
    });
}

/// Regel-Browser je Projekt (vertrauenswürdige Ordner) und Werkzeug: Suche, Stufe je Regel, Zurücksetzen; mit eigener
/// Konfiguration im Projekt nur lesend.
fn rule_browser_ui(ui: &mut Ui, dir: &std::path::Path, trusted: &[std::path::PathBuf], pack: &Pack, tool_paths: &std::collections::BTreeMap<String, std::path::PathBuf>, lang: Lang) {
    egui::CollapsingHeader::new(lang.t("Regel-Browser", "Rule browser")).id_salt("pack_rules").show(ui, |ui| {
        ui.label(RichText::new(lang.t(
            "Einstellungen je Projekt stehen nur im Datenordner. Paneldeck erzeugt daraus eine Konfiguration und übergibt sie dem Werkzeug – nur, wenn das Projekt keine eigene hat.",
            "Settings per project live only in the data folder. Paneldeck generates a configuration from them and passes it to the tool – only when the project has none of its own.",
        )).small().color(style::dim(ui)));
        if trusted.is_empty() {
            ui.label(RichText::new(lang.t("Noch kein vertrauenswürdiger Ordner.", "No trusted folder yet.")).small());
            return;
        }
        with_forms(|f| {
            if f.rules_tool.is_empty() {
                f.rules_tool = langtools::RULE_TOOLS[0].0.to_string();
            }
            let root = f.rules_root.clone().filter(|r| trusted.contains(r)).unwrap_or_else(|| trusted[0].clone());
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("rules_root").selected_text(root.display().to_string()).show_ui(ui, |ui| {
                    for t in trusted {
                        if ui.selectable_label(*t == root, t.display().to_string()).clicked() {
                            f.rules_root = Some(t.clone());
                            f.rules = None;
                        }
                    }
                });
                egui::ComboBox::from_id_salt("rules_tool").selected_text(f.rules_tool.clone()).show_ui(ui, |ui| {
                    for (t, _) in langtools::RULE_TOOLS {
                        ui.selectable_value(&mut f.rules_tool, t.to_string(), *t);
                    }
                });
            });
            if f.rules.as_ref().is_none_or(|r| r.root != root) {
                f.rules = Some(langtools::ProjectRules::load(dir, &root));
            }
            let tool = f.rules_tool.clone();
            // eigene Konfiguration des Projekts: nur lesend
            if let Some(cfg) = langtools::project_config(&root, &tool) {
                ui.label(RichText::new(format!("{} {}", lang.t("Das Projekt hat eine eigene Konfiguration (nur lesend):", "The project has its own configuration (read-only):"), cfg.display())).color(style::ui().warning));
                let text = std::fs::read_to_string(&cfg).unwrap_or_default();
                for (r, _) in langtools::read_project_rules(&tool, &text).iter().take(500) {
                    ui.label(RichText::new(r).monospace().small());
                }
                return;
            }
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut f.search).hint_text(lang.t("Regel suchen …", "Search rule …")).desired_width(200.0));
                let can_list = langtools::list_rules_command(&tool).is_some() && pack.tool(&tool).is_some();
                if ui.add_enabled(can_list && !matches!(f.listed.get(&tool), Some(None)), egui::Button::new(lang.t("Regeln vom Werkzeug holen", "Get rules from the tool")).small()).clicked()
                    && let Some(t) = pack.tool(&tool)
                    && let Some((prog, mut args)) = pack.command(t, "", tool_paths.get(&tool).map(|p| p.as_path()), tool_paths)
                {
                    args.truncate(args.len() - t.args.len());
                    args.extend(langtools::list_rules_command(&tool).unwrap().iter().map(|s| s.to_string()));
                    f.listed.insert(tool.clone(), None);
                    let (t2, ctx) = (tool.clone(), ui.ctx().clone());
                    std::thread::spawn(move || {
                        let r = list_rules(&prog, &args).map(|out| langtools::parse_rule_list(&t2, &out));
                        with_forms(|f| f.listed.insert(t2, Some(r)));
                        ctx.request_repaint();
                    });
                }
            });
            let listed: Vec<(String, String)> = match f.listed.get(&tool) {
                Some(Some(Ok(v))) if !v.is_empty() => v.clone(),
                other => {
                    if let Some(Some(Err(e))) = other {
                        ui.label(RichText::new(format!("{} ({e})", lang.t("Liste vom Werkzeug nicht verfügbar – Kurzliste aus der Doku", "List from the tool not available – short list from the docs"))).small().color(style::ui().warning));
                    }
                    langtools::bundled_rules(&tool).iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
                }
            };
            let rules = f.rules.as_mut().unwrap();
            let tr = rules.tools.entry(tool.clone()).or_default();
            if tool == "phpstan" {
                let mut lvl = tr.level.unwrap_or(1) as u32;
                ui.horizontal(|ui| {
                    ui.label(lang.t("PHPStan-Stufe", "PHPStan level"));
                    if ui.add(egui::Slider::new(&mut lvl, 0..=10)).changed() {
                        tr.level = Some(lvl as u8);
                    }
                });
            }
            let q = f.search.to_lowercase();
            let level_name = |l: Option<langtools::Level>| match l {
                None => lang.t("Vorgabe des Werkzeugs", "Tool default"),
                Some(langtools::Level::Error) => lang.t("Fehler", "Error"),
                Some(langtools::Level::Warning) => lang.t("Warnung", "Warning"),
                Some(langtools::Level::Hint) => lang.t("Hinweis", "Hint"),
                Some(langtools::Level::Off) => lang.t("aus", "off"),
            };
            egui::ScrollArea::vertical().max_height(260.0).id_salt("rules_scroll").show(ui, |ui| {
                for (id, desc) in listed.iter().filter(|(a, b)| q.is_empty() || a.to_lowercase().contains(&q) || b.to_lowercase().contains(&q)).take(400) {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(id).monospace());
                        ui.label(RichText::new(desc).small().color(style::dim(ui)));
                        let cur = tr.rules.get(id).copied();
                        let mut sel = cur;
                        egui::ComboBox::from_id_salt(("rule_level", id.as_str())).width(140.0).selected_text(level_name(cur)).show_ui(ui, |ui| {
                            ui.selectable_value(&mut sel, None, level_name(None));
                            for l in langtools::Level::ALL {
                                ui.selectable_value(&mut sel, Some(l), level_name(Some(l)));
                            }
                        });
                        if sel != cur {
                            match sel {
                                Some(l) => tr.rules.insert(id.clone(), l),
                                None => tr.rules.remove(id),
                            };
                        }
                    });
                }
            });
            let mut do_save = false;
            ui.horizontal(|ui| {
                if ui.button(lang.t("Alle zurücksetzen", "Reset all")).clicked() {
                    tr.rules.clear();
                    tr.level = None;
                }
                do_save = ui.button(lang.t("Speichern", "Save")).clicked();
            });
            if do_save {
                let r = rules.save(dir);
                f.error = r.err().map(|e| e.to_string());
            }
            if let Some(e) = &f.error {
                ui.label(RichText::new(e).small().color(style::ui().warning));
            }
        });
    });
}

/// Regel-Liste vom Werkzeug holen (Hilfsthread, ohne Fenster, Zeitgrenze 20 s, im Temp-Ordner – nie im Projekt).
fn list_rules(program: &std::path::Path, args: &[String]) -> Result<String, String> {
    let mut cmd = std::process::Command::new(program);
    cmd.args(args).current_dir(std::env::temp_dir()).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let start = std::time::Instant::now();
    while child.try_wait().map_err(|e| e.to_string())?.is_none() {
        if start.elapsed() > std::time::Duration::from_secs(20) {
            let _ = child.kill();
            return Err("timeout".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}
