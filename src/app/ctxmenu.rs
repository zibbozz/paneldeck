//! Kontextmenü im Hub (#525): Aufrufe sammeln (`--ctx`, 300 ms je Aktion), Einträge ausführen, Einstellungsseite
//! „Kontextmenü“, Übernahme beim ersten Start mit 3.11.0.
//!
//! Agenten ändern das Kontextmenü nie: Es gibt kein MCP-Werkzeug dafür; geschrieben wird nur von hier (Klick des Nutzers)
//! und beim Start (Übernahme/Nachziehen eines Menüs, das schon dieser Instanz gehört).

use super::settings_items::{self as items, block, note, srow_hint, RowCx};
use super::*;
use super::pdf_tools_ui::ToolKind;
use crate::ctxmenu::{self, Call, Origin, Sub, Target};
use crate::platform::process::PeerChain;
use std::time::Instant;

impl App {
    /// Profile für das Untermenü „Terminal hier öffnen ▸“.
    pub(super) fn ctx_profiles(&self) -> Vec<ctxmenu::ProfileItem> {
        self.settings.profiles.iter().map(|p| (p.id, p.name.clone())).collect()
    }

    /// Beim Start: Zustand des Systems übernehmen (erster Start mit 3.11.0) bzw. ein eigenes Menü nachziehen.
    pub(super) fn ctx_startup(&mut self) {
        let lang = state::persisted_lang(self.settings.language);
        let profiles = self.ctx_profiles();
        match crate::integration::ctx_startup(&mut self.settings.context_menu, &profiles, lang) {
            Ok(true) => state::save_json(&self.dir.join("settings.json"), &self.settings),
            Ok(false) => {}
            Err(e) => self.hooks_msg = e,
        }
    }

    /// Einstellung schreiben und speichern (nur auf Klick des Nutzers).
    fn ctx_write(&mut self) -> Result<(), String> {
        let lang = state::persisted_lang(self.settings.language);
        let profiles = self.ctx_profiles();
        let r = crate::integration::ctx_apply(&self.settings.context_menu, &profiles, lang);
        state::save_json(&self.dir.join("settings.json"), &self.settings);
        self.ctx_status = if r.is_ok() && self.settings.context_menu.any_on() { crate::integration::Status::Mine } else { crate::integration::ctx_status() };
        r
    }

    /// Zurücksetzen (Einstellungen): alle Einträge aus, das Menü wird entfernt.
    pub(super) fn reset_context_menu(&mut self) {
        let keep = ctxmenu::Settings { adopted: true, ..Default::default() };
        let old = std::mem::replace(&mut self.settings.context_menu, keep);
        // Unbekannte Einträge einer neueren Version bleiben erhalten.
        self.settings.context_menu.on = old.on.into_iter().filter(|id| ctxmenu::entry(id).is_none()).collect();
        if let Err(e) = self.ctx_write() {
            self.hooks_msg = e;
        }
    }

    /// Zurücksetzen: Profil-Untermenü aus.
    pub(super) fn reset_ctx_profile_submenu(&mut self) {
        self.settings.context_menu.profile_submenu = false;
        if let Err(e) = self.ctx_write() {
            self.hooks_msg = e;
        }
    }

    /// Zurücksetzen: Windows-11-Menü aus (und das Paket entfernen, falls registriert).
    pub(super) fn reset_ctx_win11(&mut self) {
        self.settings.context_menu.win11 = false;
        if let Err(e) = self.ctx_write() {
            self.hooks_msg = e;
        }
        if matches!(self.ctx_win11, ctxmenu::win11::State::On(_)) {
            self.ctx_win11_start(false);
        }
    }

    /// Windows-11-Paket registrieren bzw. entfernen (#525) – im Hintergrund, weil PowerShell und eine mögliche
    /// UAC-Abfrage dauern. Nur auf Klick des Nutzers.
    fn ctx_win11_start(&mut self, on: bool) {
        if self.ctx_win11_job.is_some() {
            return;
        }
        #[cfg(windows)]
        {
            let (tx, rx) = std::sync::mpsc::channel();
            let (exe, dir) = (self.exe.clone(), self.dir.clone());
            std::thread::spawn(move || {
                let r = if on {
                    ctxmenu::win11_pkg::register(&exe, &dir, true).map(ctxmenu::win11::State::On)
                } else {
                    ctxmenu::win11_pkg::unregister(Some(&dir)).map(|()| ctxmenu::win11::state(&exe))
                };
                let _ = tx.send(r);
            });
            self.ctx_win11_job = Some(rx);
        }
        #[cfg(not(windows))]
        let _ = on;
    }

    /// Ergebnis der Registrierung abholen; schlägt sie fehl, wird der Schalter wieder ausgeschaltet.
    fn ctx_win11_poll(&mut self) {
        let Some(rx) = &self.ctx_win11_job else { return };
        let r = match rx.try_recv() {
            Ok(r) => r,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Err("abgebrochen / aborted".into()),
        };
        self.ctx_win11_job = None;
        match r {
            Ok(st) => self.ctx_win11 = st,
            Err(e) => {
                if self.settings.context_menu.win11 {
                    self.settings.context_menu.win11 = false;
                    let _ = self.ctx_write();
                }
                self.ctx_win11 = ctxmenu::win11::state(&self.exe);
                let lang = self.settings.language;
                self.hooks_msg = format!("{} {e}", lang.t("Windows-11-Menü:", "Windows 11 menu:"));
            }
        }
    }

    /// Aufruf vom zweiten Start (`--ctx`) bzw. vom Programmstart: sammeln. Die Herkunft wird sofort aufgelöst (Sitzung
    /// des Absenders bzw. nicht zuzuordnen) und gehört zum Schlüssel des Bündels (Security-Review 3.11.0, M1).
    /// `origin = None` nur beim Programmstart (`paneldeck --ctx` ohne laufenden Hub) – dann gibt es keine Sitzung, aus
    /// der der Aufruf stammen könnte; über IPC weist der Hub einen Aufruf ohne Absender ab (`hooks::attach_origin`).
    pub(super) fn ctx_push(&mut self, ctx: &egui::Context, call: Call, paths: Vec<String>, origin: Option<PeerChain>, window: std::time::Duration) {
        let (session, orphan) = self.open_origin(origin.as_ref());
        self.ctx_collect.push(call, paths, Origin { session, orphan }, Instant::now(), window);
        ctx.request_repaint_after(window);
    }

    /// Pro Frame: fällige Aufrufe ausführen.
    pub(super) fn ctx_poll(&mut self, ctx: &egui::Context) {
        if self.ctx_win11_job.is_some() {
            self.ctx_win11_poll();
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
        if self.ctx_collect.is_empty() {
            return;
        }
        let now = Instant::now();
        for (call, paths, origin) in self.ctx_collect.take_due(now) {
            self.ctx_run(ctx, call, paths, origin);
        }
        if let Some(d) = self.ctx_collect.next_due(now) {
            ctx.request_repaint_after(d);
        }
    }

    /// Einträge, die etwas im Editor zeigen: Welches Fenster dafür nach vorn kommt, entscheidet sich erst beim Ausführen
    /// (#574); alle anderen gehören ins Hauptfenster.
    pub(super) fn ctx_shows_editor(id: &str) -> bool {
        matches!(id, "open" | "editor_folder" | "compare")
    }

    fn ctx_run(&mut self, ctx: &egui::Context, call: Call, paths: Vec<String>, origin: Origin) {
        let outside = crate::links::ClickFrom { window: 0, front: true };
        let lang = self.settings.language;
        let from = origin.session;
        // Linux-Pfade (#392) in der Sitzung des Aufrufs bzw. der WSL-Standard-Distribution.
        let paths: Vec<String> = paths.into_iter().map(|p| self.cli_path(&p, from).unwrap_or(p)).collect();
        let e = call.entry();
        // WSL-Pfade nicht prüfen (kann die WSL-VM starten): sie gelten als das, was der Eintrag erwartet.
        let is_dir = |p: &str| if crate::wsl::is_wsl_unc(p) { e.target == Target::Folder } else { std::path::Path::new(p).is_dir() };
        if let Err(msg) = ctxmenu::check(&call, &paths, &is_dir, lang) {
            if Self::ctx_shows_editor(e.id) {
                self.from_tray(ctx); // sonst sieht niemand, warum nichts passiert
            }
            self.notify_text(format!("{} {}", e.label(lang), msg));
            return;
        }
        let first = paths[0].clone();
        match e.id {
            "terminal" | "claude" => {
                let claude = e.id == "claude";
                // Losgelöst + Claude, oder Agenten-Herkunft + Admin-/eigenes Profil (Security-Review 3.11.0, M1).
                if self.launch_refused(origin, claude, call.profile, e.label(lang), &first) {
                    return;
                }
                let id = self.open_folder(ctx, &first, claude, from, call.profile);
                if from.is_some() && taint::on_create(&mut self.entries, from, id) {
                    self.save_state();
                }
            }
            "open" => {
                for p in paths {
                    self.editor_open_from_ipc(p);
                }
            }
            "chat" => {
                self.set_mode(titlebar::Mode::LocalAi);
                self.new_chat = Some(models_ui::NewChatDlg::new(&self.settings, Some(first), None));
            }
            "to_chat" => {
                let home = std::path::Path::new(&first).parent().map(|d| d.to_string_lossy().to_string());
                let mut d = models_ui::NewChatDlg::new(&self.settings, home, None);
                let list: String = paths.iter().map(|p| format!("- {p}\n")).collect();
                d.draft = Some(format!("{}\n{list}", lang.t("Dateien:", "Files:")));
                self.set_mode(titlebar::Mode::LocalAi);
                self.new_chat = Some(d);
            }
            "editor_folder" => {
                self.show_editor_user(ctx, outside);
                self.editor_ctx_root(ctx, first.into());
            }
            "compare" => {
                self.show_editor_user(ctx, outside);
                self.editor_ctx_compare(ctx, first.into(), paths[1].clone().into());
            }
            "project" => {
                let name = std::path::Path::new(&first).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                self.text_prompt = Some(TextPrompt { kind: PromptKind::NewProject, id: 0, tags_for: None, text: name, folder: first, picker: None });
            }
            "img2img" => {
                self.set_mode(titlebar::Mode::LocalAi);
                self.img_set_input(std::path::Path::new(&first));
            }
            id => match pdf_tool(id, &paths) {
                // PDF ▸ (#524 Teil 1): Fenster „PDF-Werkzeuge“ mit Werkzeug und Dateien vorbelegt; gestartet wird dort per
                // Klick (Ausgabe, Optionen und Überschreiben sieht der Nutzer vorher).
                Some(tool) => {
                    self.want_focus = None;
                    self.pdf_tools_open_ctx(tool, paths.iter().map(std::path::PathBuf::from).collect());
                }
                None => {
                    self.notify_text(format!("{}: {}", e.label(lang), lang.t("Dafür gibt es in dieser Version noch kein PDF-Werkzeug.", "There is no PDF tool for this in this version yet.")));
                }
            },
        }
    }

    /// Start einer Sitzung über `paneldeck --open` bzw. das Kontextmenü (Terminal/Claude) prüfen ([`launch_refusal`]);
    /// abgelehnt = Hinweis an den Nutzer (`what` = Eintrag bzw. `--open`) und `true`. Das Profil ist dasselbe wie in
    /// `open_folder`/`new_session`: `profile` (`terminal:<id>`) bzw. das Standardprofil des Projekts, in dem die Sitzung
    /// entsteht. macOS (#415): Statt den nicht zuzuordnenden Start von Claude abzulehnen, fragt Paneldeck den Nutzer
    /// (`claude_ask`, `path` = Ordner); auch dann `true` – gestartet wird erst nach seinem Klick.
    pub(super) fn launch_refused(&mut self, origin: Origin, claude: bool, profile: Option<u64>, what: &str, path: &str) -> bool {
        let home = origin.session.map(|o| mcp::access_gate::open_home(self.entries.get(&o).map(|e| (e.meta.window, e.meta.project)), self.active_project));
        let (_, project) = self.session_home(home.map(|h| h.0), home.map(|h| h.1));
        let project_profile = self.projects.iter().find(|p| p.id == project).map(|p| p.profile).unwrap_or(0);
        let pid = profile.unwrap_or(project_profile);
        let lang = self.settings.language;
        let agent_session = |s: u64| self.mcp_agent_session(s);
        match launch_refusal(&self.entries, origin, &agent_session, claude, self.profile(pid), pid == project_profile) {
            None => false,
            Some(LaunchRefusal::Orphan) => {
                if super::claude_ask::ask_instead(cfg!(target_os = "macos"), self.settings.claude_mode, self.claude_ask.is_some()) && profile.is_none() {
                    if let Some(folder) = super::claude_ask::ask_folder(path) {
                        self.claude_ask = Some(super::claude_ask::ClaudeAsk::new(folder));
                        return true;
                    }
                }
                self.notify_text(crate::mcp::errors::strip(&taint::orphan_error().1).to_string());
                true
            }
            Some(LaunchRefusal::Profile) => {
                self.notify_text(format!(
                    "{what} {}",
                    lang.t(
                        "– abgelehnt: Der Aufruf kam aus einer Agenten-Sitzung (oder einem nicht zuzuordnenden Prozess). Ein Profil, das als Administrator startet oder ein eigenes Programm, eigene Argumente oder einen Startbefehl hat, öffnet sich so nicht – öffne es selbst.",
                        "– refused: the call came from an agent session (or a process that cannot be attributed). A profile that starts as administrator or has its own program, arguments or startup command does not open this way – open it yourself.",
                    )
                ));
                true
            }
        }
    }

    /// Einstellungsseite „Kontextmenü“.
    pub(super) fn page_context_menu(&mut self, ui: &mut Ui, cx: &RowCx) {
        let lang = cx.lang;
        if !self.ctx_probed {
            self.ctx_status = crate::integration::ctx_status();
            self.ctx_win11 = ctxmenu::win11::state(&self.exe);
            self.ctx_probed = true;
        }
        if cx.plain() {
            let where_ = if cfg!(windows) {
                lang.t(
                    "Rechtsklick auf Ordner und Dateien im Explorer: eine Gruppe „Paneldeck ▸“ (Windows 11: unter „Weitere Optionen anzeigen“). Nur für dich, ohne Administratorrechte. Einträge erscheinen nur, wenn sie zur Auswahl passen.",
                    "Right-click folders and files in Explorer: one group “Paneldeck ▸” (Windows 11: under “Show more options”). Current user only, no admin rights. Entries only appear when they fit the selection.",
                )
            } else if cfg!(target_os = "macos") {
                lang.t(
                    "Finder-Schnellaktionen in ~/Library/Services (Rechtsklick → Dienste; unter Schnellaktionen erst nach dem Einschalten mit „Anpassen …“).",
                    "Finder Quick Actions in ~/Library/Services (right-click → Services; under Quick Actions once switched on there with “Customize …”).",
                )
            } else {
                lang.t(
                    "Dolphin, Nemo, Nautilus (Skripte bzw. nautilus-python) und Thunar: Dateien im Benutzerordner. Ausschalten entfernt sie wieder.",
                    "Dolphin, Nemo, Nautilus (scripts or nautilus-python) and Thunar: files in your home folder. Turning entries off removes them again.",
                )
            };
            note(ui, cx, where_);
            if let Some(cmd) = self.ctx_status.other() {
                let t = match lang {
                    state::Lang::De => format!("Das Kontextmenü zeigt auf ein anderes Paneldeck:\n{cmd}\nEinschalten eines Eintrags übernimmt es für diese Instanz."),
                    state::Lang::En => format!("The context menu points to another Paneldeck:\n{cmd}\nTurning an entry on takes it over for this instance."),
                };
                ui.horizontal_wrapped(|ui| {
                    ui.add_space(items::GUTTER);
                    ui.label(RichText::new(t).small().color(crate::style::ui().warning));
                });
            }
            ui.add_space(S1);
        }
        let mut changed = false;
        block(ui, cx, "context_menu", true, |ui| {
            for (title, pick) in [
                (lang.t("Ordner", "Folders"), (|e: &ctxmenu::Entry| e.target == Target::Folder) as fn(&ctxmenu::Entry) -> bool),
                (lang.t("Dateien", "Files"), |e: &ctxmenu::Entry| e.target == Target::Files && e.sub == Sub::Main),
                (lang.t("PDF ▸", "PDF ▸"), |e: &ctxmenu::Entry| e.sub == Sub::Pdf),
            ] {
                ui.label(RichText::new(title).strong());
                for e in ctxmenu::ENTRIES.iter().filter(|e| pick(e)) {
                    ui.horizontal(|ui| {
                        let mut v = self.settings.context_menu.is_on(e.id);
                        let ok = ctxmenu::available(e);
                        let r = ui.add_enabled_ui(ok, |ui| style::toggle(ui, &mut v)).inner;
                        if r.changed() {
                            self.settings.context_menu.set(e.id, v);
                            changed = true;
                        }
                        ui.label(e.label(lang));
                        let hint = if ok {
                            e.hint(lang)
                        } else if !ctxmenu::PDF_TOOLS_READY {
                            lang.t("Kommt mit den PDF-Werkzeugen.", "Comes with the PDF tools.")
                        } else {
                            lang.t("Kommt später – das Werkzeug dafür gibt es noch nicht.", "Comes later – there is no tool for it yet.")
                        };
                        ui.label(RichText::new(hint).small().color(style::dim(ui)));
                    });
                }
                ui.add_space(S1);
            }
        });
        srow_hint(ui, cx, "ctx_profile_submenu", None, |ui| {
            if style::toggle(ui, &mut self.settings.context_menu.profile_submenu).changed() {
                changed = true;
            }
        });
        let mut win11_to: Option<bool> = None;
        if cfg!(windows) {
            let busy = self.ctx_win11_job.is_some();
            let on_text;
            let (hint, ok) = match &self.ctx_win11 {
                ctxmenu::win11::State::Unsupported => (lang.t("Nur unter Windows 11.", "Windows 11 only."), false),
                ctxmenu::win11::State::Missing => (lang.t("Das Paket für das Windows-11-Menü fehlt im Programmordner (portable Version ohne Paket oder eigener Build); es gilt das klassische Menü.", "The package for the Windows 11 menu is missing from the program folder (portable version without the package or own build); the classic menu applies."), false),
                _ if busy => (lang.t("Wird eingerichtet … (Windows fragt eventuell nach Administratorrechten)", "Setting up … (Windows may ask for administrator rights)"), false),
                ctxmenu::win11::State::On(v) => {
                    on_text = match lang {
                        state::Lang::De => format!("Paket {v} registriert. Ausschalten entfernt es wieder."),
                        state::Lang::En => format!("Package {v} registered. Turning this off removes it again."),
                    };
                    (on_text.as_str(), true)
                }
                ctxmenu::win11::State::Off => (
                    lang.t(
                        "Einschalten signiert das Paket auf diesem Rechner mit einem eigenen Zertifikat (privater Schlüssel wird sofort gelöscht) und registriert es nur für dich. Experimentell.",
                        "Turning this on signs the package on this computer with its own certificate (the private key is deleted right away) and registers it for you only. Experimental.",
                    ),
                    true,
                ),
            };
            srow_hint(ui, cx, "ctx_win11", Some(hint).filter(|h| !h.is_empty()), |ui| {
                let r = ui.add_enabled_ui(ok, |ui| style::toggle(ui, &mut self.settings.context_menu.win11)).inner;
                if r.changed() {
                    changed = true;
                    win11_to = Some(self.settings.context_menu.win11);
                }
            });
        }
        if changed {
            if let Err(e) = self.ctx_write() {
                self.hooks_msg = e;
            } else if win11_to.is_some() {
                self.hooks_msg.clear();
            }
            if let Some(on) = win11_to {
                self.ctx_win11_start(on);
            }
        }
        if !self.hooks_msg.is_empty() && cx.plain() {
            ui.colored_label(Color32::LIGHT_RED, &self.hooks_msg);
        }
    }
}

/// Stammt ein Aufruf des Kontextmenüs möglicherweise von einem Agenten (#152, Security-Review 3.11.0, M1)? Ein nicht
/// zuzuordnender Absender, eine Sitzung mit Agenten-Kette, ein Agent selbst (Claude-Sitzung, Chat) oder eine Sitzung,
/// die es nicht mehr gibt (übrig gebliebener Prozess). Dazu eine Sitzung, die ein Agent angelegt hat oder die einem
/// Agenten gehört (`agent_session`, aus `McpState`): Ein Agent außerhalb von Paneldeck hat keine Kette, kann in sein
/// per `create_session` angelegtes Terminal aber `paneldeck --ctx …`/`--open` tippen (Klicktest 3.11.0). Ein vom
/// Nutzer gestartetes Terminal und Aufrufe von außen (Explorer, Dateimanager) nicht.
fn agent_origin(entries: &std::collections::BTreeMap<u64, Entry>, o: Origin, agent_session: &dyn Fn(u64) -> bool) -> bool {
    if o.orphan {
        return true;
    }
    let Some(s) = o.session else { return false };
    if agent_session(s) || !taint::ancestors(entries, Some(s)).is_empty() {
        return true;
    }
    entries.get(&s).is_none_or(|e| e.is_chat() || e.is_claude() || e.meta.claude || e.hook_seen)
}

/// Profil, das ein Aufruf aus einer Agenten-Herkunft nicht öffnen darf – dieselben Regeln wie `create_session` über MCP:
/// nie als Administrator; ein anderes als das Standardprofil des Projekts nie mit eigenem Programm, eigenen Argumenten
/// oder Startbefehl, das Standardprofil nie mit `dangerously`/`bypassPermissions` (`templates::agent_profile_issue`).
/// `None` (kein Profil, Standard-Shell) ist erlaubt.
fn profile_refused_for_agent(p: Option<&crate::state::Profile>, is_project_default: bool) -> bool {
    p.is_some_and(|p| p.admin || crate::templates::agent_profile_issue(&p.program, &p.args, &p.startup, is_project_default).is_some())
}

/// Warum ein Start über `--open` bzw. das Kontextmenü abgelehnt wird.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum LaunchRefusal {
    /// Nicht zuzuordnender Absender will eine Claude-Sitzung starten (#152, #218).
    Orphan,
    /// Agenten-Herkunft und ein Profil, das Agenten nie starten ([`profile_refused_for_agent`]).
    Profile,
}

/// Gemeinsame Regel für `paneldeck --open` (IPC `Open`) und die Einträge Terminal/Claude des Kontextmenüs (Security-Review
/// 3.11.0, M1): ein losgelöster Absender startet nie Claude; aus einer Agenten-Herkunft ([`agent_origin`]) nie ein
/// Administrator-Profil (auch nicht das Standardprofil des Projekts) und nie ein Profil mit eigenem Programm, eigenen
/// Argumenten oder Startbefehl – dieselben Regeln wie `create_session` über MCP. `profile` = Profil der neuen Sitzung,
/// `is_project_default` = es ist das Standardprofil ihres Projekts; `agent_session` siehe [`agent_origin`].
pub(super) fn launch_refusal(
    entries: &std::collections::BTreeMap<u64, Entry>,
    origin: Origin,
    agent_session: &dyn Fn(u64) -> bool,
    claude: bool,
    profile: Option<&crate::state::Profile>,
    is_project_default: bool,
) -> Option<LaunchRefusal> {
    if origin.orphan && claude {
        return Some(LaunchRefusal::Orphan);
    }
    (agent_origin(entries, origin, agent_session) && profile_refused_for_agent(profile, is_project_default)).then_some(LaunchRefusal::Profile)
}

/// Werkzeug des Fensters „PDF-Werkzeuge“ für einen Eintrag der Untergruppe „PDF ▸“ (`None` = kein Werkzeug in diesem
/// Stand). „Weitere PDF-Werkzeuge …“ wählt bei reinen Bildern, die *Bilder → PDF* lesen kann
/// (JPG, JPEG, PNG, BMP, WebP), dieses Werkzeug, sonst bleibt die
/// Auswahl des Fensters (Standard *Komprimieren*) – die Dateien sind in beiden Fällen vorbelegt.
fn pdf_tool(id: &str, paths: &[String]) -> Option<Option<ToolKind>> {
    let only_images = !paths.is_empty() && paths.iter().all(|p| ctxmenu::Kinds::PdfImages.matches(p));
    match id {
        "pdf_compress" => Some(Some(ToolKind::Compress)),
        // Reihenfolge = Reihenfolge der Auswahl, wie Explorer/Dateimanager sie übergeben (im Fenster änderbar)
        "pdf_merge" => Some(Some(ToolKind::Merge)),
        "images_to_pdf" => Some(Some(ToolKind::ImagesToPdf)),
        "pdf_to_images" => Some(Some(ToolKind::PdfToImages)),
        "pdf_tools" => Some(only_images.then_some(ToolKind::ImagesToPdf)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    /// Security-Review 3.11.0, M1: Herkunft aus einer Agenten-Kette, einem Agenten oder einem losgelösten Prozess.
    #[test]
    fn agent_origins_are_recognized() {
        use crate::state::{SessionKind, SessionMeta};
        let mut entries = std::collections::BTreeMap::new();
        let term = |id: u64| SessionMeta { id, kind: SessionKind::Terminal, ..SessionMeta::default() };
        entries.insert(1, Entry::new(term(1)));
        entries.insert(2, Entry::new(SessionMeta { agent_chain: vec![1], ..term(2) }));
        entries.insert(3, Entry::new(SessionMeta { claude: true, ..term(3) }));
        let o = |session: Option<u64>, orphan: bool| Origin { session, orphan };
        let none = |_: u64| false;
        assert!(!agent_origin(&entries, o(None, false), &none), "Explorer/Dateimanager");
        assert!(!agent_origin(&entries, o(Some(1), false), &none), "vom Nutzer gestartetes Terminal");
        assert!(agent_origin(&entries, o(None, true), &none), "nicht zuzuordnen");
        assert!(agent_origin(&entries, o(Some(2), false), &none), "Glied einer Agenten-Kette");
        assert!(agent_origin(&entries, o(Some(3), false), &none), "Claude-Sitzung");
        assert!(agent_origin(&entries, o(Some(99), false), &none), "geschlossene Sitzung");
        // Klicktest 3.11.0: Terminal, das ein Agent außerhalb von Paneldeck angelegt hat (keine Kette) bzw. das einem
        // Agenten gehört.
        assert!(agent_origin(&entries, o(Some(1), false), &|s| s == 1), "von einem Agenten angelegt / ihm gehörend");
        assert!(!agent_origin(&entries, o(None, false), &|_| true), "ohne Sitzung zählt nur orphan");
    }

    /// Security-Review 3.11.0, M1: Profile, die ein Aufruf aus Agenten-Herkunft nicht öffnen darf (wie MCP).
    #[test]
    fn agent_origin_profile_rules() {
        use crate::state::Profile;
        let plain = Profile { id: 1, name: "a".into(), ..Profile::default() };
        let admin = Profile { id: 2, admin: true, ..plain.clone() };
        let start = Profile { id: 3, startup: "npm run dev".into(), ..plain.clone() };
        let prog = Profile { id: 4, program: "C:\\x\\evil.exe".into(), ..plain.clone() };
        let danger = Profile { id: 5, startup: "claude --dangerously-skip-permissions".into(), ..plain.clone() };
        assert!(!profile_refused_for_agent(None, true), "Standard-Shell");
        assert!(!profile_refused_for_agent(Some(&plain), false));
        for default in [false, true] {
            assert!(profile_refused_for_agent(Some(&admin), default), "Administrator, nie");
            assert!(profile_refused_for_agent(Some(&danger), default), "dangerously, nie");
        }
        assert!(profile_refused_for_agent(Some(&start), false) && profile_refused_for_agent(Some(&prog), false), "terminal:<id> mit Startbefehl/Programm");
        assert!(!profile_refused_for_agent(Some(&start), true), "Standardprofil des Projekts wie bei create_session");
    }

    /// Security-Review 3.11.0, M1 (auch `--open`): gemeinsame Regel für `--open` und das Kontextmenü.
    #[test]
    fn launch_refusal_for_open_and_context_menu() {
        use crate::state::{Profile, SessionKind, SessionMeta};
        let mut entries = std::collections::BTreeMap::new();
        let term = |id: u64| SessionMeta { id, kind: SessionKind::Terminal, ..SessionMeta::default() };
        entries.insert(1, Entry::new(term(1)));
        entries.insert(2, Entry::new(SessionMeta { agent_chain: vec![1], ..term(2) }));
        entries.insert(3, Entry::new(SessionMeta { claude: true, ..term(3) }));
        let admin = Profile { id: 2, admin: true, ..Profile::default() };
        let start = Profile { id: 3, startup: "npm run dev".into(), ..Profile::default() };
        let o = |session: Option<u64>, orphan: bool| Origin { session, orphan };
        let none = |_: u64| false;
        // `--open` aus einer Agenten-Herkunft in ein Projekt mit Admin-Standardprofil → abgelehnt
        for agent in [o(Some(2), false), o(Some(3), false), o(Some(99), false), o(None, true)] {
            for claude in [false, true] {
                let want = if agent.orphan && claude { LaunchRefusal::Orphan } else { LaunchRefusal::Profile };
                assert_eq!(launch_refusal(&entries, agent, &none, claude, Some(&admin), true), Some(want), "{agent:?} claude={claude}");
            }
            assert_eq!(launch_refusal(&entries, agent, &none, false, Some(&start), false), Some(LaunchRefusal::Profile), "terminal:<id> mit Startbefehl");
            assert_eq!(launch_refusal(&entries, agent, &none, false, Some(&start), true), None, "Standardprofil mit Startbefehl wie create_session");
            assert_eq!(launch_refusal(&entries, agent, &none, false, None, true), None, "Standard-Shell");
        }
        // Nutzer: Explorer bzw. vom Nutzer gestartetes Terminal – alles erlaubt
        for user in [o(None, false), o(Some(1), false)] {
            for claude in [false, true] {
                assert_eq!(launch_refusal(&entries, user, &none, claude, Some(&admin), true), None);
                assert_eq!(launch_refusal(&entries, user, &none, claude, Some(&start), false), None);
            }
        }
        // Klicktest 3.11.0: vom Nutzer gestartetes Terminal (1), das aber ein externer Agent angelegt hat bzw. besitzt
        let ext = |s: u64| s == 1;
        assert_eq!(launch_refusal(&entries, o(Some(1), false), &ext, false, Some(&admin), true), Some(LaunchRefusal::Profile), "terminal:<admin>");
        assert_eq!(launch_refusal(&entries, o(Some(1), false), &ext, false, Some(&start), false), Some(LaunchRefusal::Profile), "terminal:<id> mit Startbefehl");
        assert_eq!(launch_refusal(&entries, o(Some(1), false), &ext, false, None, true), None, "Standard-Shell bleibt erlaubt");
    }

    #[test]
    fn pdf_entries_open_the_pdf_tools() {
        assert_eq!(pdf_tool("pdf_compress", &s(&["a.pdf", "b.PDF"])), Some(Some(ToolKind::Compress)));
        assert_eq!(pdf_tool("images_to_pdf", &s(&["a.png", "b.jpg"])), Some(Some(ToolKind::ImagesToPdf)));
        assert_eq!(pdf_tool("pdf_to_images", &s(&["a.pdf"])), Some(Some(ToolKind::PdfToImages)));
        assert_eq!(pdf_tool("pdf_tools", &s(&["a.png", "B.JPEG"])), Some(Some(ToolKind::ImagesToPdf)), "nur Bilder");
        assert_eq!(pdf_tool("pdf_tools", &s(&["a.pdf", "b.png"])), Some(None), "gemischt: Auswahl des Fensters bleibt");
        assert_eq!(pdf_tool("pdf_tools", &s(&["a.png", "b.gif"])), Some(None), "GIF kann Bilder → PDF nicht lesen");
        assert_eq!(pdf_tool("pdf_tools", &s(&["a.pdf"])), Some(None));
        // „Zusammenfügen“ (#524): Werkzeug Zusammenfügen, Dateien in der übergebenen Reihenfolge
        assert_eq!(pdf_tool("pdf_merge", &s(&["b.pdf", "a.pdf"])), Some(Some(ToolKind::Merge)));
        // Jeder einschaltbare PDF-Eintrag führt zu den PDF-Werkzeugen, jeder gesperrte nicht.
        for e in ctxmenu::ENTRIES.iter().filter(|e| e.sub == Sub::Pdf) {
            assert_eq!(pdf_tool(e.id, &s(&["x.pdf"])).is_some(), ctxmenu::available(e), "{}", e.id);
        }
        // Einträge außerhalb von „PDF ▸“ gehen nie hierher.
        for e in ctxmenu::ENTRIES.iter().filter(|e| e.sub == Sub::Main) {
            assert_eq!(pdf_tool(e.id, &s(&["x.pdf"])), None, "{}", e.id);
        }
    }
}
