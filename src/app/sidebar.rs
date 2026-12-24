//! Seitenleiste: Sitzungsliste und Ordnerbaum.

use super::*;

impl App {
    pub(super) fn sidebar(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let lang = self.settings.language;
        let panel_fill = ctx.style().visuals.panel_fill;
        let panel = sidebar_panel(ctx, self.settings.sidebar_width, panel_fill, |ui| {
            // Fußzeile: Gesamtverbrauch und Version (Einstellungen und MCP-Status stehen in der Fensterleiste, #240)
            let footer = egui::TopBottomPanel::bottom("sidebar_footer").frame(egui::Frame::NONE).show_separator_line(false).show_inside(ui, |ui| {
                ui.add_space(S1);
                // Nach einem Update: dezenter Hinweis auf die Tour „Was ist neu“ (#143).
                if let Some(hint) = self.tut_hint() {
                    ui.horizontal(|ui| {
                        let r = ui.add(egui::Label::new(RichText::new(hint).small().color(style::ui().link)).sense(Sense::click()).truncate());
                        if r.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                        if r.clicked() {
                            actions.push(Action::Tutorial(tutorial::Cmd::WhatsNew));
                        }
                        if style::icon_btn_small(ui, SIcon::Close, lang.t("Hinweis ausblenden", "Hide this hint")).clicked() {
                            actions.push(Action::Tutorial(tutorial::Cmd::DismissHint));
                        }
                    });
                }
                let (mut tok, mut cost) = (0u64, 0.0f64);
                if self.settings.claude_mode {
                    for id in self.entries.keys().copied().collect::<Vec<_>>() {
                        if let Some(u) = self.usage.get(id) {
                            tok += u.total.input + u.total.output + u.total.cache_read + u.total.cache_write;
                            cost += u.cost();
                        }
                    }
                }
                // Gesamtverbrauch in einer eigenen Zeile über den Knöpfen (#187): genug Platz für den vollen Text.
                if tok > 0 {
                    let full = format!("Σ {} {} · ≈ ${:.2}", fmt_tokens(tok), lang.t("Token", "tokens"), cost);
                    let medium = format!("Σ {} · ≈ ${:.2}", fmt_tokens(tok), cost);
                    ui.horizontal(|ui| {
                        if cost_summary(ui, &[&full, &medium, &format!("≈ ${cost:.2}")], lang).is_some_and(|r| r.clicked()) {
                            actions.push(Action::OpenCosts);
                        }
                    });
                    ui.add_space(2.0);
                }
                if tok == 0 {
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.add(egui::Label::new(RichText::new(format!("Paneldeck {}", env!("CARGO_PKG_VERSION"))).small().color(style::dim(ui))).truncate());
                        });
                    });
                }
            });
            footer.response.spot(Spot::SidebarFooter);
            // Vorlagen-Bibliothek (#244): einklappbar über der Fußzeile.
            self.templates_section(ui, actions);
            // Prozessliste (#243): über den Vorlagen, nur im Hauptfenster (ihre Ausgabe erscheint dort).
            if self.wins.cur == 0 {
                self.procs_section(ui);
            }

            // Limits des Kontos (5 Stunden, 7 Tage) aus den Statuszeilen von Claude Code (#457)
            self.limits_header(ui);

            // Werkzeugleiste
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(2.0, 2.0);
                if style::icon_btn(ui, SIcon::Plus, &format!("{} ({})", lang.t("Neue Sitzung …", "New session …"), self.binding_text("new")), false).spot(Spot::SidebarNew).clicked() {
                    actions.push(Action::NewDialog(false));
                }
                if self.settings.claude_mode && style::icon_btn(ui, SIcon::Spark, lang.t("Neue Claude-Sitzung …", "New Claude session …"), false).spot(Spot::SidebarClaude).clicked() {
                    actions.push(Action::NewDialog(true));
                }
                if style::icon_btn(ui, SIcon::Chat, lang.t("Neuer Chat (lokales Modell)", "New chat (local model)"), false).spot(Spot::SidebarChat).clicked() {
                    actions.push(Action::NewChat);
                }
                // Die Wissensdatenbank (#458) steht seit 3.9.0 im Reiter „Local AI“ → Wissen (#482 Entscheidung 15).
                if style::icon_btn(ui, SIcon::Queue, &format!("{} ({})", lang.t("Prompt-Composer", "Prompt composer"), self.binding_text("composer")), self.composer_open).spot(Spot::SidebarComposer).clicked() {
                    actions.push(Action::ToggleComposer);
                }
                if style::icon_btn(ui, SIcon::Search, &format!("{} ({})", lang.t("Befehle", "Commands"), self.binding_text("palette")), false).spot(Spot::SidebarPalette).clicked() {
                    actions.push(Action::OpenPalette);
                }
                if style::icon_btn(ui, SIcon::Prompt, lang.t("Prompt-Bibliothek", "Prompt library"), self.prompts_open).spot(Spot::SidebarPrompts).clicked() {
                    actions.push(Action::OpenPrompts);
                }
                if style::icon_btn(ui, SIcon::Folder, &format!("{} ({})", lang.t("Dateibaum", "File tree"), self.binding_text("files")), self.files_open).spot(Spot::SidebarFiles).clicked() {
                    actions.push(Action::ToggleFiles);
                }
                if style::icon_btn(ui, SIcon::Diff, &format!("{} ({})", lang.t("Änderungen (Diff, Stage, Commit)", "Changes (diff, stage, commit)"), self.binding_text("diff")), self.diff_open).spot(Spot::SidebarDiff).clicked() {
                    actions.push(Action::ToggleDiff);
                }
                if self.settings.claude_mode && style::icon_btn(ui, SIcon::Doc, &format!("{} ({})", lang.t("CLAUDE.md / Claude-Dateien", "CLAUDE.md / Claude files"), self.binding_text("editor")), self.editor.is_some()).clicked() {
                    actions.push(Action::OpenEditor);
                }
                if self.settings.claude_mode && style::icon_btn(ui, SIcon::Clock, lang.t("Claude-Verlauf", "Claude history"), self.history_open).spot(Spot::SidebarHistory).clicked() {
                    actions.push(Action::OpenHistory);
                }
                if style::icon_btn(ui, SIcon::Template, lang.t("Sitzungs-Vorlagen", "Session templates"), self.templates_open).clicked() {
                    actions.push(Action::OpenTemplates);
                }
                if style::icon_btn(ui, SIcon::Broadcast, &format!("{} ({})", lang.t("Broadcast an alle sichtbaren Bereiche", "Broadcast to all visible panes"), self.binding_text("broadcast")), self.broadcast).clicked() {
                    actions.push(Action::ToggleBroadcast);
                }
            });
            ui.add_space(S2);
            self.project_bar(ui, actions);
            ui.add_space(S1);
            self.inbox_ui(ui, actions);

            // Filter
            self.sync_folders();
            self.folder_rects.clear();
            self.tree_geo = TreeGeo::default();
            let tree_on = self.projects.iter().find(|p| p.id == self.active_project).is_some_and(|p| p.tree_view);
            egui::Frame::new().fill(ui.visuals().extreme_bg_color).corner_radius(CornerRadius::same(style::RADIUS)).inner_margin(Margin::symmetric(8, 3)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                    style::paint_icon(ui.painter(), SIcon::Search, r.center(), style::dim(ui));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.filter)
                            .frame(false)
                            .hint_text(lang.t("Filtern: Name oder #Tag", "Filter: name or #tag"))
                            .desired_width((ui.available_width() - 100.0).max(40.0)),
                    );
                    ui.spacing_mut().item_spacing.x = 0.0;
                    if tree_on && style::icon_btn(ui, SIcon::FolderPlus, lang.t("Neuer Ordner", "New folder"), false).clicked() {
                        actions.push(Action::FolderNew(String::new()));
                    }
                    let (icon, tip) = if tree_on {
                        (SIcon::List, lang.t("Als Liste anzeigen", "Show as list"))
                    } else {
                        (SIcon::Tree, lang.t("Als Ordnerbaum anzeigen", "Show as folder tree"))
                    };
                    if style::icon_btn(ui, icon, tip, tree_on).clicked() {
                        actions.push(Action::ToggleTree);
                    }
                    // Alle Sitzungen schließen (#156): ganz rechts, etwas abgesetzt; Rückfrage mit Liste und Wartezeit.
                    ui.add_space(6.0);
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::hover());
                    let key = self.binding_text("close_all");
                    let base = lang.t("Alle Sitzungen schließen … (alle Projekte und Fenster)", "Close all sessions … (all projects and windows)");
                    let tip = if key.is_empty() { base.to_string() } else { format!("{base} ({key})") };
                    if style::danger_icon_at(ui, r, Id::new("sidebar_close_all"), &tip, !self.entries.is_empty()).clicked() {
                        actions.push(Action::CloseAll(closing::CloseScope::All));
                    }
                });
            });
            ui.add_space(S2);

            let mut groups: Vec<String> = self.entries.values().filter(|e| self.sidebar_match(e)).map(|e| e.meta.group.clone()).collect();
            groups.sort();
            groups.dedup();
            groups.sort_by_key(|g| !g.is_empty()); // ohne Gruppe zuerst
            let empty = groups.is_empty();

            // Fläche der Sitzungsliste: Ablageziel für Vorlagen in der Listenansicht (#244).
            self.tpl.list_rect = Some(ui.available_rect_before_wrap());
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                if empty && !(tree_on && self.filter.trim().is_empty()) {
                    ui.add_space(S3);
                    ui.label(RichText::new(if self.filter.trim().is_empty() {
                        lang.t("Noch keine Sitzungen in diesem Projekt.", "No sessions in this project yet.")
                    } else {
                        lang.t("Keine Treffer.", "No matches.")
                    }).color(style::dim(ui)));
                }
                if tree_on && self.filter.trim().is_empty() {
                    self.folder_rects.push((String::new(), ui.clip_rect()));
                    self.tree_ui(ui, actions);
                    return;
                }
                for g in groups {
                    let ids: Vec<u64> = self
                        .entries
                        .iter()
                        .filter(|(_, e)| e.meta.group == g && self.sidebar_match(e))
                        .map(|(i, _)| *i)
                        .collect();
                    if g.is_empty() {
                        for id in ids {
                            self.session_row(ui, id, actions);
                        }
                    } else {
                        let title = RichText::new(format!("{}  {}", g.to_uppercase(), ids.len())).small().color(style::dim(ui));
                        // Wird eine Sitzung darin umbenannt, die Gruppe aufklappen (sonst wäre das Eingabefeld unsichtbar, #259).
                        let renaming = self.rename.as_ref().is_some_and(|(rid, _)| ids.contains(rid));
                        egui::CollapsingHeader::new(title).id_salt(("grp", &g)).default_open(true).open(renaming.then_some(true)).show(ui, |ui| {
                            for id in ids {
                                self.session_row(ui, id, actions);
                            }
                        });
                    }
                }
            });
        });
        self.settings.sidebar_width = panel.response.rect.width();
        panel.response.clone().spot(Spot::Sidebar);
        if panel.response.hovered() && ctx.input(|i| i.key_pressed(Key::F2)) {
            actions.push(Action::StartRename(self.focused));
        }
    }

    pub(super) fn tree_ui(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let folders: Vec<state::Folder> = self.projects.iter().find(|p| p.id == self.active_project).map(|p| p.folders.clone()).unwrap_or_default();
        if folders.is_empty() && !self.entries.values().any(|e| e.meta.project == self.active_project && self.in_win(e)) {
            ui.add_space(S3);
            ui.label(RichText::new(self.settings.language.t("Noch keine Sitzungen in diesem Projekt.", "No sessions in this project yet.")).color(style::dim(ui)));
            return;
        }
        let top = ui.cursor().min.y;
        self.tree_geo.right = ui.available_rect_before_wrap().max.x;
        self.tree_level(ui, &folders, "", actions);
        let bottom = ui.cursor().min.y;
        let (x0, x1) = (ui.max_rect().min.x, ui.max_rect().max.x);
        self.tree_geo.full.insert(String::new(), Rect::from_min_max(Pos2::new(x0, top), Pos2::new(x1, bottom)));
        self.tree_geo.head.insert(String::new(), Rect::from_min_max(Pos2::new(x0, top), Pos2::new(x1, top)));
        ui.add_space(40.0);
    }

    pub(super) fn tree_level(&mut self, ui: &mut Ui, folders: &[state::Folder], parent: &str, actions: &mut Vec<Action>) {
        let mut kids: Vec<&state::Folder> = folders.iter().filter(|f| state::folder_parent(&f.path) == parent).collect();
        kids.sort_by_key(|f| state::folder_leaf(&f.path).to_lowercase());
        self.tree_geo.x.insert(parent.to_string(), ui.cursor().min.x);
        for f in kids {
            let top = ui.cursor().min.y;
            self.folder_row(ui, f, actions);
            if !f.collapsed {
                ui.scope(|ui| {
                    ui.style_mut().visuals.indent_has_left_vline = false;
                    ui.style_mut().spacing.indent = 12.0;
                    ui.indent(("fold", &f.path), |ui| {
                        self.tree_level(ui, folders, &f.path, actions);
                    });
                });
            }
            let bottom = ui.cursor().min.y;
            let r = ui.max_rect();
            let full = Rect::from_min_max(Pos2::new(r.min.x, top), Pos2::new(r.max.x, bottom));
            self.folder_rects.push((f.path.clone(), full));
            self.tree_geo.full.insert(f.path.clone(), full);
        }
        let mut ids: Vec<u64> = self.entries.iter().filter(|(_, e)| e.meta.project == self.active_project && self.in_win(e) && e.meta.group == parent).map(|(i, _)| *i).collect();
        ids.sort();
        for id in ids {
            self.session_row(ui, id, actions);
        }
    }

    pub(super) fn folder_row(&mut self, ui: &mut Ui, f: &state::Folder, actions: &mut Vec<Action>) {
        let lang = self.settings.language;
        let ids = self.folder_sessions(&f.path);
        let all_folders: Vec<state::Folder> = self.projects.iter().find(|p| p.id == self.active_project).map(|p| p.folders.clone()).unwrap_or_default();
        let t = ui.input(|i| i.time);
        // Sammelstatus: wartet etwas auf dich > arbeitet etwas
        let mut agg: Option<Color32> = None;
        for id in &ids {
            if let Some(e) = self.entries.get(id) {
                if e.needs_you() {
                    agg = Some(e.status_color(t));
                    break;
                }
                if e.status == ClaudeStatus::Working && !e.exited() {
                    agg = Some(e.status_color(t));
                }
            }
        }
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 28.0), Sense::click_and_drag());
        // Nur mit der linken Taste ziehen (ein Mittelklick mit etwas Bewegung ist kein Ziehen).
        if resp.drag_started_by(egui::PointerButton::Primary) {
            self.dragging_folder = Some(f.path.clone());
        }
        self.folder_rects.push((f.path.clone(), rect));
        self.tree_geo.head.insert(f.path.clone(), rect);
        let (text_c, strong_c, weak_c, hover_bg) = {
            let v = ui.visuals();
            (v.text_color(), v.strong_text_color(), v.weak_text_color(), v.widgets.hovered.bg_fill)
        };
        let p = ui.painter().clone();
        let hv = style::anim(ui.ctx(), resp.id.with("h"), resp.hovered(), style::D_FAST);
        p.rect_filled(rect, 6.0, hover_bg.gamma_multiply(hv));
        let cy = rect.center().y;
        let cx = rect.min.x + 10.0;
        let pts = if f.collapsed {
            vec![Pos2::new(cx - 2.5, cy - 4.0), Pos2::new(cx - 2.5, cy + 4.0), Pos2::new(cx + 3.0, cy)]
        } else {
            vec![Pos2::new(cx - 4.0, cy - 2.5), Pos2::new(cx + 4.0, cy - 2.5), Pos2::new(cx, cy + 3.0)]
        };
        p.add(egui::Shape::convex_polygon(pts, weak_c, Stroke::NONE));
        let fcol = f.color.map(|c| Color32::from_rgb(c[0], c[1], c[2])).unwrap_or(weak_c);
        style::paint_icon(&p, SIcon::Folder, Pos2::new(rect.min.x + 28.0, cy), fcol);
        let mut right = rect.max.x - 8.0;
        // Papierkorb beim Überfahren: alle Sitzungen des Ordners schließen (#156) und den Ordner samt Unterordnern löschen
        // (#276); ein Ordner ohne Sitzungen verschwindet sofort.
        let trash = (self.dragging.is_none() && self.dragging_folder.is_none() && ui.rect_contains_pointer(rect)).then(|| closing::folder_button_rect(rect));
        if let Some(b) = trash {
            right = b.min.x - 4.0;
        }
        let count = p.layout_no_wrap(ids.len().to_string(), FontId::proportional(11.5), weak_c);
        right -= count.size().x;
        p.galley(Pos2::new(right, cy - count.size().y / 2.0), count, weak_c);
        if let Some(c) = agg {
            right -= 12.0;
            p.circle_filled(Pos2::new(right + 3.0, cy), 3.6, c);
        }
        let mut job = egui::text::LayoutJob::simple_singleline(state::folder_leaf(&f.path).to_string(), FontId::proportional(13.0), if resp.hovered() { strong_c } else { text_c });
        job.wrap = egui::text::TextWrapping { max_width: (right - rect.min.x - 48.0).max(20.0), max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
        let g = p.layout_job(job);
        let name_cut = g.elided;
        p.galley(Pos2::new(rect.min.x + 42.0, cy - g.size().y / 2.0), g, text_c);
        if let Some(b) = trash {
            // Leer = keine Sitzungen in irgendeinem Fenster und keine Unterordner: nur dann ohne Rückfrage (#276).
            let tip = if closing::empty_folder(self.folder_content(self.active_project, &f.path)) {
                lang.t("Leeren Ordner löschen", "Delete empty folder")
            } else if ids.is_empty() {
                lang.t("Ordner löschen … (mit Unterordnern; Sitzungen anderer Fenster rücken hoch)", "Delete folder … (with its subfolders; sessions in other windows move up)")
            } else {
                lang.t(
                    "Ordner löschen und alle Sitzungen darin schließen … (auch Unterordner, minimierte Sitzungen und Chats)",
                    "Delete the folder and close all sessions in it … (including subfolders, minimized sessions and chats)",
                )
            };
            if style::danger_icon_at(ui, b, resp.id.with("closeall"), tip, true).clicked() {
                actions.push(Action::CloseAll(closing::CloseScope::DeleteFolder(self.active_project, f.path.clone())));
            }
        }
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if resp.clicked() {
            actions.push(Action::FolderToggle(f.path.clone()));
        }
        let path = f.path.clone();
        let folder_tip = format!("{}\n{}", f.path, if f.cwd.is_empty() { String::new() } else { format!("{}: {}", lang.t("Arbeitsordner", "Working folder"), f.cwd) });
        let resp = resp.full_tip(name_cut, state::folder_leaf(&f.path), &folder_tip); // gekürzter Name: voll oben (#423)
        resp.context_menu(|ui| {
            if ui.button(lang.t("Neue Sitzung hier …", "New session here …")).clicked() {
                actions.push(Action::FolderNewSession(path.clone(), false));
                ui.close();
            }
            if self.settings.claude_mode && ui.button(lang.t("Neue Claude-Sitzung hier …", "New Claude session here …")).clicked() {
                actions.push(Action::FolderNewSession(path.clone(), true));
                ui.close();
            }
            if ui.button(lang.t("Neuer Chat hier", "New chat here")).clicked() {
                actions.push(Action::FolderNewChat(path.clone()));
                ui.close();
            }
            if ui.button(lang.t("Neuer Unterordner …", "New subfolder …")).clicked() {
                actions.push(Action::FolderNew(path.clone()));
                ui.close();
            }
            if ui.button(lang.t("Umbenennen …", "Rename …")).clicked() {
                actions.push(Action::FolderRename(path.clone()));
                ui.close();
            }
            ui.menu_button(lang.t("Verschieben nach", "Move to"), |ui| {
                if !state::folder_parent(&path).is_empty() && ui.button(lang.t("Oberste Ebene", "Top level")).clicked() {
                    actions.push(Action::MoveFolder(path.clone(), String::new()));
                    ui.close();
                }
                let mut targets: Vec<&state::Folder> = all_folders.iter().filter(|g| !state::folder_within(&g.path, &path) && g.path != state::folder_parent(&path)).collect();
                targets.sort_by_key(|g| g.path.to_lowercase());
                egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                    for g in targets {
                        let depth = g.path.matches('/').count();
                        if ui.button(format!("{}{}", "    ".repeat(depth), state::folder_leaf(&g.path))).on_hover_text(&g.path).clicked() {
                            actions.push(Action::MoveFolder(path.clone(), g.path.clone()));
                            ui.close();
                        }
                    }
                });
            });
            if ui.button(lang.t("Als Vorlage speichern …", "Save as template …")).clicked() {
                actions.push(Action::FolderTemplate(path.clone()));
                ui.close();
            }
            // Vorlage in diesem Ordner starten (#244).
            if !self.templates.is_empty() {
                ui.menu_button(lang.t("Vorlage hier starten", "Start template here"), |ui| {
                    egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                        for (i, t) in self.templates.iter().enumerate() {
                            let label = if t.is_terminal() { t.name.clone() } else { format!("{} ({})", t.name, t.items.len()) };
                            if ui.button(label).clicked() {
                                actions.push(Action::TemplateStartAt(i, tpl_lib::TplAt::Folder(path.clone())));
                                ui.close();
                            }
                        }
                    });
                });
            }
            ui.separator();
            palette_ui::color_menu(ui, lang.t("Farbe", "Color"), |ui| {
                if ui.button(lang.t("Keine", "None")).clicked() {
                    actions.push(Action::FolderColor(path.clone(), None));
                    ui.close();
                }
                let cur = f.color.map(crate::palette::hex_of);
                if let Some(h) = palette_ui::pick(ui, ("folder_color", &path), crate::palette::Area::Hub, cur.as_deref(), palette_ui::PickOpts::HUB, lang) {
                    actions.push(Action::FolderColor(path.clone(), Some(crate::palette::rgb(&h))));
                    ui.close();
                }
            });
            ui.menu_button(lang.t("Vorgaben für neue Sitzungen", "Defaults for new sessions"), |ui| {
                let cwd_label = if f.cwd.is_empty() { lang.t("Arbeitsordner wählen …", "Choose working folder …").to_string() } else { format!("{}: {}", lang.t("Arbeitsordner", "Working folder"), f.cwd) };
                if ui.button(cwd_label).clicked() {
                    actions.push(Action::FolderCwd(path.clone(), false));
                    ui.close();
                }
                if !f.cwd.is_empty() && ui.button(lang.t("Arbeitsordner entfernen", "Remove working folder")).clicked() {
                    actions.push(Action::FolderCwd(path.clone(), true));
                    ui.close();
                }
                ui.menu_button(lang.t("Profil", "Profile"), |ui| {
                    if ui.selectable_label(f.profile == 0, lang.t("Erben / keins", "Inherit / none")).clicked() {
                        actions.push(Action::FolderProfile(path.clone(), 0));
                        ui.close();
                    }
                    for pr in &self.settings.profiles {
                        if ui.selectable_label(f.profile == pr.id, &pr.name).clicked() {
                            actions.push(Action::FolderProfile(path.clone(), pr.id));
                            ui.close();
                        }
                    }
                });
            });
            ui.separator();
            if !ids.is_empty() {
                if ui.button(lang.t("Als Raster öffnen", "Open as grid")).clicked() {
                    actions.push(Action::FolderLayout(path.clone()));
                    ui.close();
                }
                if ui.button(lang.t("Beendete Sitzungen neu starten", "Restart ended sessions")).clicked() {
                    actions.push(Action::FolderRestartAll(path.clone()));
                    ui.close();
                }
                if ui.button(lang.t("Prompt an alle senden …", "Send prompt to all …")).clicked() {
                    actions.push(Action::FolderBroadcast(path.clone()));
                    ui.close();
                }
                // Rückfrage mit Liste und 3-Sekunden-Wartezeit (`closing`), wie der Papierkorb an der Zeile.
                if ui.button(lang.t("Alle Sitzungen schließen …", "Close all sessions …")).clicked() {
                    actions.push(Action::CloseAll(closing::CloseScope::Folder(path.clone())));
                    ui.close();
                }
            }
            // Löschen mit Rückfrage und Wartezeit wie „Alle schließen“ (#276) statt „zweimal klicken“.
            if ui.button(lang.t("Ordner löschen (Inhalt bleibt) …", "Delete folder (content stays) …")).clicked() {
                actions.push(Action::FolderDeleteAsk(path.clone()));
                ui.close();
            }
            if !ids.is_empty() && ui.button(lang.t("Ordner mit seinen Sitzungen löschen …", "Delete folder with its sessions …")).clicked() {
                actions.push(Action::CloseAll(closing::CloseScope::DeleteFolder(self.active_project, path.clone())));
                ui.close();
            }
        });
    }

    pub(super) fn session_row(&mut self, ui: &mut Ui, id: u64, actions: &mut Vec<Action>) {
        let lang = self.settings.language;
        // Local AI (#482): Chats haben kein Layout – gewählt ist der Chat dieses Fensters, keiner wird abgeblendet.
        let ai = self.mode == titlebar::Mode::LocalAi;
        let visible = ai || self.layout.as_ref().is_some_and(|l| l.contains(id)) || self.detached.contains(&id);
        let Some(e) = self.entries.get(&id) else { return };
        let name = e.display_name();
        let color = e.color();
        let exited = e.exited();
        let is_chat = e.is_chat();
        // Agenten-Chats tragen die Marke „Agent“ (#482, wie im Entwurf: 18 hoch, Akzent 18 %).
        let agent_tag = ai && e.chat.as_ref().is_some_and(|c| c.agent_on());
        // Administrator (#533): Abzeichen „Admin“ und Eintrag im Kontextmenü.
        let admin = e.meta.runs_as_admin(self.profile(e.meta.profile));
        let admin_menu = super::admin_menu_item(&e.meta, &self.settings.profiles, crate::platform::process::ELEVATED);
        let claude = e.is_claude() && self.settings.claude_mode;
        let focused = if ai { self.local_ai.chat == Some(id) } else { self.focused == id };
        let attention = e.attention || e.needs_you();
        // Nicht im Layout (minimiert oder weggewechselt): abgeblendet; minimiert zusätzlich mit Strich-Marke.
        let minimized = e.meta.minimized && !visible;

        let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 46.0), Sense::click_and_drag());
        self.tree_geo.sess.insert(id, rect);
        if focused {
            if !ai {
                tutorial::spot_rect(ui, Spot::SessionRow, rect);
            }
        }
        // Nur mit der linken Taste ziehen: ein Mittelklick (schließt) mit etwas Bewegung startet kein Ziehen.
        if !ai && resp.drag_started_by(egui::PointerButton::Primary) {
            self.dragging = Some(id);
        }
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let (text_c, strong_c, weak_c, hover_bg) = {
            let v = ui.visuals();
            (v.text_color(), v.strong_text_color(), v.weak_text_color(), v.widgets.hovered.bg_fill)
        };
        let p = ui.painter().clone();
        let hv = style::anim(ui.ctx(), resp.id.with("h"), resp.hovered(), style::D_FAST);
        let fo = style::anim(ui.ctx(), resp.id.with("f"), focused, style::D_BASE);
        p.rect_filled(rect, 8.0, hover_bg.gamma_multiply(hv * (1.0 - fo)));
        p.rect_filled(rect, 8.0, crate::style::ui().sidebar_active.gamma_multiply(fo));
        // Farbmarke der Sitzung
        p.rect_filled(Rect::from_min_size(Pos2::new(rect.min.x + 3.0, rect.min.y + 9.0), Vec2::new(3.0, rect.height() - 18.0)), 1.5, color);

        // Statuspunkt (mit Ring, wenn etwas auf dich wartet)
        let t = ui.input(|i| i.time);
        let dot_col = e.status_color(t);
        let dot_pos = Pos2::new(rect.min.x + 20.0, rect.min.y + 17.0);
        p.circle_filled(dot_pos, 4.0, dot_col);
        let ring = style::anim(ui.ctx(), resp.id.with("ring"), attention, style::D_BASE);
        if ring > 0.0 {
            p.circle_stroke(dot_pos, 4.0 + 3.0 * ring, Stroke::new(1.5_f32, dot_col.gamma_multiply(ring)));
        }
        let text_x = rect.min.x + 34.0;
        let right_x = rect.max.x - 10.0;
        let name_y = rect.min.y + 17.0;
        let sub_y = rect.min.y + 33.0;
        // Fortschritt laut Programm (OSC 9;4, #183): dünner Balken am unteren Rand der Zeile.
        if let Some(pg) = e.progress.filter(|_| self.settings.progress_indicator) {
            let bar = Rect::from_min_max(Pos2::new(text_x, rect.max.y - 5.0), Pos2::new(right_x, rect.max.y - 3.0));
            // Unbestimmt: langsam animiert (8 Bilder/s), nur mit Animationen und im Fenster im Vordergrund – sonst still.
            let animate = self.settings.animations && ui.input(|i| i.focused);
            if paint_progress(&p, bar, pg, if animate { Some(t) } else { None }, weak_c) {
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(125));
            }
        }

        // Zeile 2: Status · Ordner/Git · Kosten
        let status_label = e.status_label(lang);
        let mut segs: Vec<(String, Color32)> = Vec::new();
        if !status_label.is_empty() {
            segs.push((status_label.to_string(), dot_col));
        }
        if is_chat {
            // Chat: Modellname statt Git/Ordner.
            segs.push((e.chat_model().to_string(), weak_c));
        } else if let Some(g) = self.git.get(id) {
            segs.push((git_line(&g).replacen("git: ", "", 1), weak_c));
        } else {
            let folder = std::path::Path::new(&e.cwd_now()).file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default();
            if !folder.is_empty() {
                segs.push((folder, weak_c));
            }
        }
        if claude {
            if let Some(u) = self.usage.get(id) {
                segs.push((format!("${:.2}", u.cost()), weak_c));
            }
            if !e.meta.queue.is_empty() {
                segs.push((format!("Queue {}{}", e.meta.queue.len(), if e.meta.queue_paused { " ⏸" } else { "" }), style::brand()));
            }
        }
        // Kontext und Modell laut Statuszeile (#457); der Kontext lässt sich per Klick zwischen Prozent und Token umschalten.
        let live = if claude { self.statusboard.sessions.get(&id).cloned() } else { None };
        let mut ctx_idx: Option<usize> = None;
        if let Some(st) = &live {
            if let Some(c) = statusline::context_label(&st.info, self.settings.claude_context_tokens) {
                ctx_idx = Some(segs.len());
                let col = st.info.ctx_percent.map(statusline::level_color).filter(|_| st.info.ctx_percent.is_some_and(|p| p >= 70.0)).unwrap_or(weak_c);
                segs.push((format!("ctx {c}"), col));
            }
            if let Some(m) = &st.info.model {
                segs.push((m.clone(), weak_c));
            }
        }
        if status_label.is_empty() {
            if let Some(code) = e.live.as_ref().and_then(|s| s.shell_state.lock().unwrap_or_else(|x| x.into_inner()).last_exit) {
                if code != 0 {
                    segs.push((format!("Exit {code}"), crate::style::ui().error));
                }
            }
            // Verschachtelte Shell (ssh, tmux, Unter-Shell) ohne unsere Marken (#57): run_command nur ungefähr.
            if !claude && !is_chat && e.live.as_ref().is_some_and(|s| {
                let alt = s.alt_screen();
                s.shell_state.lock().unwrap_or_else(|x| x.into_inner()).nested(alt)
            }) {
                segs.push((lang.t("ohne Shell-Integration", "without shell integration").to_string(), weak_c));
            }
        }
        let has_notes = !e.meta.notes.trim().is_empty() || !e.meta.agent_notes.trim().is_empty();
        let mut status_tip = String::new();
        if let Some(st) = &live {
            status_tip += &live_tip(&st.info, st.updated, lang);
            status_tip.push('\n');
        } else if claude && self.statusline_on {
            // Z. B. ein Projekt mit eigener `statusLine` in `.claude/settings.json`: Paneldeck fasst Projektdateien nie an (#457).
            status_tip += lang.t(
                "Statuszeile: keine Daten (Claude meldet nichts, z. B. bei eigener statusLine im Projekt).",
                "Status line: no data (Claude reports nothing, e.g. a project with its own statusLine).",
            );
            status_tip.push('\n');
            if e.eff_shell().starts_with("wsl") {
                status_tip += lang.t(
                    "WSL: Nach dem Einschalten der Nutzungsanzeige muss die Sitzung neu gestartet werden (Neu laden).",
                    "WSL: after switching the usage display on, the session has to be restarted (Reload).",
                );
                status_tip.push('\n');
            }
        }
        // Die Sicherung gehört zur Windows-`settings.json`; WSL-Sitzungen führen sie nie aus.
        if claude && self.statusline_blocked && !e.eff_shell().starts_with("wsl") {
            // Die Sicherung des früheren Statuszeilen-Befehls wurde außerhalb von Paneldeck geändert (#457 Review L4).
            status_tip += lang.t(
                "Statuszeile: Die Sicherung des früheren Befehls (paneldeck-statusline-backup.json) wurde außerhalb von Paneldeck geändert und wird nicht ausgeführt – Claude zeigt Paneldecks eigene Zeile. Prüfe die Datei; Ausschalten stellt ihren Eintrag in der settings.json wieder her.",
                "Status line: the backup of the previous command (paneldeck-statusline-backup.json) was changed outside Paneldeck and is not run – Claude shows Paneldeck's own line. Check the file; switching the status line off restores its entry in settings.json.",
            );
            status_tip.push('\n');
        }
        let agent_notes = match e.meta.agent_notes.trim() {
            "" => String::new(),
            n => format!("{} {n}", lang.t("Vom Agenten:", "From the agent:")),
        };
        for part in [e.meta.notes.trim().to_string(), agent_notes, e.status_msg.clone()] {
            if !part.is_empty() {
                status_tip += &part;
                status_tip.push('\n');
            }
        }
        if self.settings.claude_mode {
            if let Some(u) = self.usage.get(id) {
                status_tip += &format!(
                    "{}\n{} {} · ctx {}\n{}: {} in (+{} Cache) · {} out",
                    usage_line(&u, lang),
                    lang.t("Modell", "Model"),
                    u.model,
                    fmt_tokens(u.context),
                    lang.t("Token", "Tokens"),
                    fmt_tokens(u.total.input),
                    fmt_tokens(u.total.cache_read + u.total.cache_write),
                    fmt_tokens(u.total.output),
                );
                status_tip.push('\n');
            }
        }
        if claude && !is_chat {
            // Startoptionen der Sitzung (#161), z. B. „Claude: opus · high · plan · Agent reviewer“.
            let o = e.meta.claude_opts_eff().0.summary("Agent");
            if !o.is_empty() {
                status_tip += &format!("{} {o}\n", lang.t("Claude-Optionen:", "Claude options:"));
            }
        }
        if is_chat {
            status_tip += &format!("{}: {}", lang.t("Modell", "Model"), e.chat_model());
        } else if let Some(g) = self.git.get(id) {
            status_tip += &git_line(&g);
        }
        if !e.meta.tags.is_empty() {
            status_tip += &format!("\n#{}", e.meta.tags.join(" #"));
        }
        if !visible {
            status_tip.push('\n');
            status_tip += if minimized {
                lang.t(
                    "Minimiert – läuft weiter. Klicken öffnet die Sitzung allein; die sichtbaren Bereiche werden minimiert.",
                    "Minimized – still running. Click to open it alone; the visible panes are minimized.",
                )
            } else {
                lang.t("Nicht im Layout – klicken zeigt die Sitzung im fokussierten Bereich.", "Not in the layout – click to show it in the focused pane.")
            };
        }
        if admin {
            status_tip.push('\n');
            status_tip += lang.t("Administrator: ", "Administrator: ");
            status_tip += super::session_settings::admin_restart_hint(lang);
        }
        // Markierte Sitzung (#152): woher sie stammt; zurücksetzen über das Kontextmenü.
        if let Some(h) = super::taint::hint(&self.entries, id) {
            status_tip.push('\n');
            status_tip += &h;
        }
        if let Some(pg) = e.progress.filter(|_| self.settings.progress_indicator) {
            status_tip.push('\n');
            status_tip += &progress_label(pg, lang);
        }
        // Sitzungs-ID (#454): dieselbe wie bei den MCP-Werkzeugen, damit sich die Nennung eines Agenten zuordnen lässt.
        status_tip.push('\n');
        status_tip += &format!("{} {id}", lang.t("Sitzungs-ID", "Session ID"));
        // Hands-off und Besitz eines Agenten (#461)
        if let Some(t) = self.agent_mark(id).and_then(|m| m.tip(lang)) {
            status_tip.push('\n');
            status_tip += &t;
        }
        let status_tip = status_tip.trim().to_string();

        // Rechts oben: Markierungen
        let mut mark_x = right_x;
        if let Some(m) = self.agent_mark(id) {
            m.paint(ui, Pos2::new(mark_x - 5.0, name_y), weak_c);
            mark_x -= 18.0;
        }
        if has_notes {
            style::paint_icon(&p, SIcon::Note, Pos2::new(mark_x - 5.0, name_y), weak_c.gamma_multiply(0.9));
            mark_x -= 18.0;
        }
        if visible && !focused {
            p.rect_stroke(Rect::from_center_size(Pos2::new(mark_x - 4.0, name_y), Vec2::new(9.0, 7.0)), 1.5, Stroke::new(1.2_f32, weak_c), StrokeKind::Inside);
            mark_x -= 18.0;
        } else if minimized {
            // Strich unten (wie „minimiert“), gleiche Breite wie die Marke „sichtbar“
            p.line_segment([Pos2::new(mark_x - 8.5, name_y + 3.0), Pos2::new(mark_x + 0.5, name_y + 3.0)], Stroke::new(1.6_f32, weak_c));
            mark_x -= 18.0;
        }
        if admin {
            // Abzeichen „Admin“ (#533) rechts bei den Markierungen.
            let r = style::admin_badge(&p, Pos2::new(mark_x - style::admin_badge_width(&p, lang), name_y), lang);
            mark_x = r.min.x - 6.0;
        }
        if agent_tag {
            let g = p.layout_no_wrap("Agent".to_string(), FontId::proportional(11.5), style::accent());
            let r = Rect::from_min_max(Pos2::new(mark_x - g.size().x - 12.0, name_y - 9.0), Pos2::new(mark_x, name_y + 9.0));
            p.rect_filled(r, 9.0, style::accent().gamma_multiply(0.18));
            p.galley(Pos2::new(r.min.x + 6.0, name_y - g.size().y / 2.0), g, style::accent());
            mark_x = r.min.x - 6.0;
        }
        // Chip der verknüpften Tickets (links neben den Markierungen)
        if !self.rename.as_ref().is_some_and(|(rid, _)| *rid == id) {
            let chip_w = terminal_links::chip_row(ui, resp.id.with("tlchip"), id, self.tlinks.chips_of(id), Pos2::new(mark_x, name_y), (mark_x - text_x - 70.0).max(0.0), lang, actions);
            if chip_w > 0.0 {
                mark_x -= chip_w + 6.0;
            }
        }
        let text_clip = Rect::from_min_max(Pos2::new(text_x, rect.min.y), Pos2::new(mark_x.max(text_x + 20.0), rect.max.y));

        // Abgeschnittener Name bzw. Statuszeile: voller Text im Tooltip (#423)
        let mut clipped_full: Vec<String> = Vec::new();
        if let Some((_, buf)) = self.rename.as_mut().filter(|(rid, _)| *rid == id) {
            let edit_rect = Rect::from_min_max(Pos2::new(text_x - 4.0, rect.min.y + 5.0), Pos2::new(right_x, rect.min.y + 29.0));
            let te = ui.put(edit_rect, egui::TextEdit::singleline(buf));
            if !te.has_focus() && !te.lost_focus() {
                te.request_focus();
            }
            let enter = ui.input(|i| i.key_pressed(Key::Enter));
            let esc = ui.input(|i| i.key_pressed(Key::Escape));
            if esc {
                self.rename = None;
                self.want_focus = Some(self.focused);
            } else if enter || te.lost_focus() {
                let (rid, text) = self.rename.take().unwrap_or_default();
                if let Some(en) = self.entries.get_mut(&rid) {
                    let t = text.trim();
                    if t.is_empty() {
                        en.meta.custom_name = false; // zurück zum automatischen Namen
                    } else {
                        en.meta.name = t.to_string();
                        en.meta.custom_name = true;
                    }
                }
                self.want_focus = Some(self.focused);
            }
        } else {
            let name_col = if exited || (!visible && !attention) { weak_c } else if focused || attention { strong_c } else { text_c };
            let g = p.layout_no_wrap(name, FontId::proportional(13.5), name_col);
            let mut nx = text_x;
            if claude {
                style::paint_icon(&p, SIcon::SparkSmall, Pos2::new(nx + 4.0, name_y), style::brand());
                nx += 14.0;
            } else if is_chat {
                style::paint_icon(&p, SIcon::Chat, Pos2::new(nx + 6.0, name_y), weak_c);
                nx += 18.0;
            }
            if afford::is_clipped(nx + g.size().x, text_clip.right()) {
                clipped_full.push(g.text().to_string());
            }
            p.with_clip_rect(text_clip).galley(Pos2::new(nx, name_y - g.size().y / 2.0), g, name_col);
            let mut sx = text_x;
            let mut ctx_span: Option<(f32, f32)> = None;
            for (i, (txt, col)) in segs.iter().enumerate() {
                if i > 0 {
                    let sep = p.layout_no_wrap("·".to_string(), FontId::proportional(11.5), weak_c);
                    p.with_clip_rect(text_clip).galley(Pos2::new(sx, sub_y - sep.size().y / 2.0), sep.clone(), weak_c);
                    sx += sep.size().x + 5.0;
                }
                let g = p.layout_no_wrap(txt.clone(), FontId::proportional(11.5), *col);
                let w = g.size().x;
                p.with_clip_rect(text_clip).galley(Pos2::new(sx, sub_y - g.size().y / 2.0), g, *col);
                if ctx_idx == Some(i) {
                    ctx_span = Some((sx, (sx + w).min(text_clip.right())));
                }
                sx += w + 5.0;
            }
            // Klick auf den Kontextwert: Prozent <-> Token (#457). Eigene Fläche über der Zeile, damit der Klick nicht die Sitzung wählt.
            if let (Some((x0, x1)), Some(st)) = (ctx_span.filter(|(a, b)| b > a), &live) {
                let hit = Rect::from_min_max(Pos2::new(x0, sub_y - 8.0), Pos2::new(x1, sub_y + 8.0));
                let r = ui.interact(hit, resp.id.with("ctx_toggle"), Sense::click());
                if r.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                let tip = format!("{}\n{}", live_tip(&st.info, st.updated, lang), lang.t("Klick: zwischen Prozent und Token umschalten.", "Click: switch between percent and tokens."));
                if r.on_hover_text(tip).clicked() {
                    self.settings.claude_context_tokens = !self.settings.claude_context_tokens;
                }
            }
            if afford::is_clipped(sx - 5.0, text_clip.right()) {
                clipped_full.push(segs.iter().map(|(t, _)| t.as_str()).collect::<Vec<_>>().join(" · "));
            }
            if let Some(a) = closing::session_row_click(&resp, id) {
                // Local AI (#482): Klick wählt den Chat in diesem Fenster (nicht im Fenster, in dem er angelegt wurde);
                // Strg+Klick öffnet ihn in einem eigenen Fenster (Entscheidung 5).
                actions.push(match a {
                    Action::Activate(id) if ai && resp.ctx.input(|i| super::multiwin::opens_window(i.modifiers)) => Action::LocalAiWindow(id),
                    Action::Activate(id) if ai => Action::LocalAiSelect(id),
                    a => a,
                });
            }
        }

        // Den Hinweis auf den Mittelklick nur an einen vorhandenen Tooltip hängen (Zeilen ohne Tooltip bleiben ohne).
        let existing_tip = if status_tip.is_empty() { String::new() } else { format!("{status_tip}\n{}", lang.t("Mittelklick schließt die Sitzung.", "Middle-click closes the session.")) };
        let resp = resp.full_tip(!clipped_full.is_empty(), &clipped_full.join("\n"), &existing_tip);
        // Nur Ordner des Projekts dieser Sitzung (und Gruppen dieses Fensters) – ein Ordner eines anderen Projekts würde
        // still im Projekt der Sitzung angelegt (#258).
        let own_project = self.entries.get(&id).map(|e| e.meta.project).unwrap_or(self.active_project);
        let existing_groups: Vec<String> = {
            let mut g: Vec<String> = self.entries.values().filter(|e| e.meta.project == own_project && self.in_win(e)).map(|e| e.meta.group.clone()).filter(|g| !g.is_empty()).collect();
            if let Some(p) = self.projects.iter().find(|p| p.id == own_project) {
                g.extend(p.folders.iter().map(|f| f.path.clone()));
            }
            g.sort_by_key(|x| x.to_lowercase());
            g.dedup();
            g
        };
        let cur_color = self.entries.get(&id).map(|e| crate::palette::hex_of(e.meta.color));
        // Auch „von einem Chat abgeleitet“ (#527, höchstens Steuern) hebt „Agenten-Kette zurücksetzen“ auf.
        let tainted = self.entries.get(&id).is_some_and(|e| !e.meta.agent_chain.is_empty() || e.meta.chat_rooted);
        resp.context_menu(|ui| {
            if ui.button(lang.t("Einstellungen …", "Settings …")).clicked() {
                actions.push(Action::OpenSessionSettings(id));
                ui.close();
            }
            if ui.button(lang.t("Umbenennen (F2)", "Rename (F2)")).clicked() {
                actions.push(Action::StartRename(id));
                ui.close();
            }
            if ui.button(format!("{} ({id})", lang.t("ID kopieren", "Copy ID"))).clicked() {
                actions.push(Action::CopyId(id));
                ui.close();
            }
            palette_ui::color_menu(ui, lang.t("Farbe", "Color"), |ui| {
                if let Some(h) = palette_ui::pick(ui, ("session_color", id), crate::palette::Area::Hub, cur_color.as_deref(), palette_ui::PickOpts::HUB, lang) {
                    actions.push(Action::SetColor(id, crate::palette::rgb(&h)));
                    ui.close();
                }
            });
            ui.menu_button(lang.t("In Ordner verschieben", "Move to folder"), |ui| {
                if ui.button(lang.t("Kein Ordner", "No folder")).clicked() {
                    actions.push(Action::SetGroup(id, String::new()));
                    ui.close();
                }
                for g in &existing_groups {
                    if ui.button(g).clicked() {
                        actions.push(Action::SetGroup(id, g.clone()));
                        ui.close();
                    }
                }
                if ui.button(lang.t("Neuer Ordner …", "New folder …")).clicked() {
                    self.group_prompt = Some(Prompt { id, text: String::new() });
                    ui.close();
                }
            });
            if ai {
                // Local AI (#482): ein neues Fenster mit diesem Chat (Entscheidung 5).
                if ui.button(lang.t("In eigenem Fenster öffnen", "Open in own window")).clicked() {
                    actions.push(Action::LocalAiWindow(id));
                    ui.close();
                }
            } else {
                if visible {
                    if ui.button(lang.t("Bereich minimieren", "Minimize pane")).clicked() {
                        actions.push(Action::MinimizePane(id));
                        ui.close();
                    }
                } else if ui.button(lang.t("Im Layout zeigen", "Show in layout")).clicked() {
                    actions.push(Action::Activate(id));
                    ui.close();
                }
                if ui.button(lang.t("In eigenem Fenster öffnen", "Open in own window")).clicked() {
                    actions.push(Action::Detach(id));
                    ui.close();
                }
            }
            if ui.button(lang.t("Tags …", "Tags …")).clicked() {
                actions.push(Action::TagsPrompt(id));
                ui.close();
            }
            if self.settings.claude_mode && !is_chat && ui.button(lang.t("Warteschlange …", "Queue …")).clicked() {
                actions.push(Action::OpenQueue(id));
                ui.close();
            }
            if ui.button(lang.t("Notizen …", "Notes …")).clicked() {
                actions.push(Action::OpenNotes(id));
                ui.close();
            }
            // Umgebungsvariablen (#384): kopieren bleibt in Paneldeck (geheime Werte nie in der Zwischenablage), *Als .env
            // kopieren* lässt geheime Werte leer. Chats haben keine.
            if !is_chat {
                let has = self.entries.get(&id).is_some_and(|e| !e.meta.env.is_empty());
                let clip = self.env_clip.is_some();
                ui.menu_button(lang.t("Umgebungsvariablen", "Environment variables"), |ui| {
                    if ui.button(lang.t("Bearbeiten …", "Edit …")).clicked() {
                        actions.push(Action::EnvEdit(id));
                        ui.close();
                    }
                    if ui.add_enabled(has, egui::Button::new(lang.t("Variablen kopieren", "Copy variables"))).on_hover_text(lang.t("Für „Variablen einfügen“ in einer anderen Sitzung; geheime Werte bleiben in Paneldeck.", "For “Paste variables” in another session; secret values stay inside Paneldeck.")).clicked() {
                        actions.push(Action::EnvCopy(id));
                        ui.close();
                    }
                    if ui.add_enabled(clip, egui::Button::new(lang.t("Variablen einfügen", "Paste variables"))).clicked() {
                        actions.push(Action::EnvPaste(id));
                        ui.close();
                    }
                    if ui.add_enabled(has, egui::Button::new(lang.t("Als .env kopieren", "Copy as .env"))).on_hover_text(lang.t("In die Zwischenablage, geheime Werte leer.", "To the clipboard, secret values empty.")).clicked() {
                        actions.push(Action::EnvCopyDotenv(id));
                        ui.close();
                    }
                });
            }
            // Nur der Nutzer kann die Markierung aufheben (nie über MCP, #152).
            if tainted
                && ui
                    .button(lang.t("Agenten-Kette zurücksetzen", "Reset agent chain"))
                    .on_hover_text(lang.t(
                        "Diese Sitzung stammt aus einer Agenten-Kette: Agenten darin dürfen nicht in die Sitzungen der Kette schreiben; stammt sie von einem Chat, haben sie höchstens die Stufe „Steuern“. Zurücksetzen hebt das auf.",
                        "This session comes from an agent chain: agents in it must not write into the sessions of that chain; if it comes from a chat, they have at most the level “Control”. Resetting lifts this.",
                    ))
                    .clicked()
            {
                actions.push(Action::ResetAgentChain(id));
                ui.close();
            }
            // Besitz (#460): nur der Nutzer nimmt ihn zurück (nie über MCP); danach darf kein Agent die Sitzung schließen.
            if self.session_agent_owned(id)
                && ui
                    .button(lang.t("Besitz zurücknehmen", "Take back ownership"))
                    .on_hover_text(lang.t(
                        "Die Sitzung gehört gerade einem Agenten (er darf sie schließen und verknüpfen). Zurücknehmen: sie gehört wieder dir.",
                        "An agent owns this session (it may close and link it). Take back: it belongs to you again.",
                    ))
                    .clicked()
            {
                actions.push(Action::TakeBackOwnership(id));
                ui.close();
            }
            // Hands-off (#461): nur der Nutzer sperrt und entsperrt.
            let locked = self.entries.get(&id).is_some_and(|e| e.meta.hands_off);
            if ui
                .button(if locked { lang.t("Für Agenten entsperren", "Unlock for agents") } else { lang.t("Für Agenten sperren (Hands-off)", "Lock for agents (hands-off)") })
                .on_hover_text(lang.t(
                    "Gesperrt dürfen Agenten – auch ihr Besitzer – diese Sitzung nur lesen: kein Text, keine Prompts, nicht platzieren, umbenennen, neu starten oder schließen.",
                    "While locked, agents – even its owner – may only read this session: no text, no prompts, no placing, renaming, restarting or closing.",
                ))
                .clicked()
            {
                actions.push(Action::SetHandsOff(id, !locked));
                ui.close();
            }
            if self.tlinks.enabled && ui.button(lang.t("Ticket verknüpfen …", "Link ticket …")).clicked() {
                actions.push(Action::LinkTicket(id));
                ui.close();
            }
            ui.separator();
            if ui.button(lang.t("Verlauf als Datei speichern …", "Save history to file …")).clicked() {
                actions.push(Action::ExportHistory(id));
                ui.close();
            }
            if !is_chat && ui.button(lang.t("Neu laden …", "Reload …")).clicked() {
                actions.push(Action::RequestReload(id));
                ui.close();
            }
            // Administrator (#533): nur der Nutzer startet erhöhte Terminals (nie über MCP).
            if let Some(on) = admin_menu {
                let b = ui.button(super::admin_menu_label(on, lang));
                let b = if on { b.on_hover_text(super::session_settings::admin_restart_hint(lang)) } else { b };
                if b.clicked() {
                    actions.push(Action::RestartAdmin(id, on));
                    ui.close();
                }
            }
            if ui.button(lang.t("Duplizieren", "Duplicate")).clicked() {
                actions.push(Action::Duplicate(id));
                ui.close();
            }
            if !is_chat && ui.button(lang.t("Als Terminal-Vorlage speichern …", "Save as terminal template …")).clicked() {
                actions.push(Action::TemplateFromSession(id));
                ui.close();
            }
            ui.separator();
            if ui.button(lang.t("Schließen (Mittelklick)", "Close (middle-click)")).clicked() {
                actions.push(Action::RequestClose(id));
                ui.close();
            }
        });
    }
}

/// Breitenbereich der Seitenleiste (Punkte).
pub(super) const SIDEBAR_WIDTHS: std::ops::RangeInclusive<f32> = 210.0..=460.0;

/// Seitenleiste als `SidePanel` zeigen, ohne dass ihr Inhalt sie verbreitern kann (#160).
///
/// egui füllt den Panel-Rahmen nur bis zur eingestellten Breite (Clip-Rechteck), reserviert aber das ganze Rechteck des
/// Inhalts: Ragt eine Zeile über die Breite hinaus, beginnt der Mittelbereich erst dahinter. Der Streifen dazwischen wird
/// von keiner Fläche gefüllt und ist im transparenten Fenster durchsichtig – mit der Trennlinie dahinter wirkt er wie eine
/// Lücke zwischen Seitenleiste und Terminals. Darum läuft der Inhalt in einem Kind-Ui, das seine Größe nicht an das Panel
/// weitergibt; das Panel belegt genau seine Breite (überstehender Inhalt wird abgeschnitten).
pub(super) fn sidebar_panel<R>(ctx: &egui::Context, default_width: f32, fill: Color32, add: impl FnOnce(&mut Ui) -> R) -> egui::InnerResponse<R> {
    egui::SidePanel::left("sidebar")
        .resizable(true)
        .default_width(default_width)
        .width_range(SIDEBAR_WIDTHS)
        .frame(egui::Frame::new().fill(fill).inner_margin(Margin::symmetric(10, 10)))
        .show(ctx, |ui| super::panels::fixed_body(ui, add))
}

/// Gesamtverbrauch unten in der Seitenleiste: öffnet die Kosten-Übersicht – darum als kleiner Knopf mit Pfeil, Hover,
/// Hand und Tooltip (#187), nicht als stiller Text. `texts`: vom ausführlichsten zum kürzesten; es steht der erste, der
/// in den Platz passt (sehr schmale Seitenleiste). Passt nicht einmal der kürzeste, entfällt der Knopf (`None`) statt
/// über den Rand zu ragen. Der Tooltip nennt immer den ersten.
pub(super) fn cost_summary(ui: &mut Ui, texts: &[&str], lang: Lang) -> Option<egui::Response> {
    let col = style::dim(ui);
    let avail = ui.available_width();
    let text = texts.iter().copied().find(|t| afford::link_button_width(ui, t) <= avail)?;
    let full = texts.first().copied().unwrap_or_default();
    let tip = format!("{full}\n{}", lang.t("Kosten-Übersicht öffnen (Token und Kosten je Sitzung und Tag)", "Open the cost overview (tokens and costs per session and day)"));
    Some(afford::link_button(ui, text, col, &tip))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cost_summary_looks_clickable_hand_and_tooltip() {
        use crate::afford::tests::{cursor_at, rect_of, tooltip_at};
        let txt = "Σ 1.2k tokens · ≈ $0.42";
        let texts = [txt, "Σ 1.2k · ≈ $0.42", "≈ $0.42"];
        let r = rect_of(&mut |ui| cost_summary(ui, &texts, Lang::En).expect("passt").rect);
        assert!(r.width() > 40.0 && r.height() >= 18.0, "Knopffläche: {r:?}");
        let mut f = |ui: &mut Ui| {
            cost_summary(ui, &texts, Lang::En);
        };
        assert_eq!(cursor_at(r.center(), &mut f), egui::CursorIcon::PointingHand, "Hand über der Kostenzeile");
        assert!(tooltip_at(r.center(), &mut f), "Tooltip über der Kostenzeile");
        assert_ne!(cursor_at(r.center() + Vec2::new(0.0, 60.0), &mut f), egui::CursorIcon::PointingHand, "daneben keine Hand");
        // Zu wenig Platz: nur die Kosten, nichts ragt über den Rand
        let narrow = rect_of(&mut |ui| ui.allocate_ui(Vec2::new(90.0, 20.0), |ui| cost_summary(ui, &texts, Lang::En).expect("kurz passt").rect).inner);
        assert!(narrow.width() < r.width() && narrow.width() <= 90.0, "gekürzt: {narrow:?} statt {r:?}");
        // Nicht einmal der kürzeste Text passt: kein Knopf (nichts ragt über den Rand)
        let mut none = false;
        rect_of(&mut |ui| {
            ui.allocate_ui(Vec2::new(30.0, 20.0), |ui| none = cost_summary(ui, &texts, Lang::En).is_none());
            Rect::NOTHING
        });
        assert!(none, "zu schmal: ausgeblendet");
    }

    /// Ein Durchlauf: Seitenleiste mit Inhalt der Breite `content_w`, danach der Mittelbereich.
    /// Liefert (gezeichnete Breite der Seitenleiste = Clip, belegtes Rechteck, Rechteck des Mittelbereichs).
    fn run(ctx: &egui::Context, use_helper: bool, width: f32, content_w: f32) -> (Rect, Rect, Rect) {
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 700.0))), ..Default::default() };
        let (mut clip, mut side, mut central) = (Rect::NOTHING, Rect::NOTHING, Rect::NOTHING);
        let _ = ctx.run(input, |ctx| {
            let content = |ui: &mut Ui| {
                ui.allocate_exact_size(Vec2::new(content_w, 20.0), Sense::hover());
                ui.clip_rect()
            };
            let r = if use_helper {
                sidebar_panel(ctx, width, Color32::DARK_GRAY, content)
            } else {
                egui::SidePanel::left("sidebar_raw")
                    .resizable(true)
                    .default_width(width)
                    .width_range(SIDEBAR_WIDTHS)
                    .frame(egui::Frame::new().fill(Color32::DARK_GRAY).inner_margin(Margin::symmetric(10, 10)))
                    .show(ctx, content)
            };
            clip = r.inner;
            side = r.response.rect;
            central = egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| ui.max_rect()).response.rect;
        });
        (clip, side, central)
    }

    /// Der Rahmen füllt nur das Clip-Rechteck des Panels. Gibt die Lücke in Punkten zurück: so weit beginnt der
    /// Mittelbereich rechts der gefüllten Fläche.
    fn gap(clip: Rect, central: Rect) -> f32 {
        central.min.x - clip.max.x
    }

    #[test]
    fn plain_side_panel_leaves_a_gap_when_content_is_too_wide() {
        // Nachweis der Ursache von #160 mit egui allein: zu breiter Inhalt verschiebt den Mittelbereich hinter die Füllung.
        let ctx = egui::Context::default();
        let (clip, _, central) = run(&ctx, false, 460.0, 600.0);
        assert!(gap(clip, central) > 100.0, "erwartet eine Lücke: clip {clip:?}, central {central:?}");
    }

    #[test]
    fn widgets_in_the_sidebar_still_get_clicks_and_hover() {
        // Der Kind-Ui und die abschließende Belegung der Fläche dürfen Knöpfe (z. B. die Papierkörbe aus #155) nicht verdecken.
        let ctx = egui::Context::default();
        let pos = Pos2::new(24.0, 24.0);
        let mut clicked = false;
        let mut hovered = false;
        let mut btn_rect = Rect::NOTHING;
        for (i, events) in [
            vec![egui::Event::PointerMoved(pos)],
            vec![egui::Event::PointerMoved(pos)],
            vec![egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() }],
            vec![egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() }],
        ]
        .into_iter()
        .enumerate()
        {
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 700.0))), time: Some(i as f64 * 0.05), events, ..Default::default() };
            let _ = ctx.run(input, |ctx| {
                sidebar_panel(ctx, 240.0, Color32::DARK_GRAY, |ui| {
                    let (r, resp) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
                    btn_rect = r;
                    hovered |= resp.hovered();
                    clicked |= resp.clicked();
                });
                egui::CentralPanel::default().show(ctx, |_| {});
            });
        }
        assert!(btn_rect.contains(pos), "Testpunkt liegt nicht auf dem Knopf: {btn_rect:?}");
        assert!(hovered, "Knopf in der Seitenleiste bekommt kein Hover");
        assert!(clicked, "Knopf in der Seitenleiste bekommt keinen Klick");
    }

    #[test]
    fn sidebar_and_central_panel_touch_without_gap() {
        for (width, content_w) in [(240.0, 100.0), (240.0, 220.0), (240.0, 600.0), (396.375, 1000.0), (460.0, 900.0), (210.0, 0.0)] {
            let ctx = egui::Context::default();
            for _ in 0..3 {
                let (clip, side, central) = run(&ctx, true, width, content_w);
                assert!(gap(clip, central).abs() < 0.01, "Lücke bei Breite {width}, Inhalt {content_w}: clip {clip:?}, central {central:?}");
                assert!((side.max.x - central.min.x).abs() < 0.01, "Seitenleiste {side:?} und Mitte {central:?} grenzen nicht aneinander");
                assert!((side.width() - width).abs() < 0.01, "Breite {width} wurde zu {} (Inhalt {content_w})", side.width());
            }
        }
    }
}

/// Text zum Fortschritt eines Programms (Tooltip der Sitzungszeile).
fn progress_label(pg: crate::vtnotify::Progress, lang: Lang) -> String {
    use crate::vtnotify::ProgressState::*;
    match pg.state {
        Normal => format!("{} {} %", lang.t("Fortschritt:", "Progress:"), pg.percent),
        Error => format!("{} {} % ({})", lang.t("Fortschritt:", "Progress:"), pg.percent, lang.t("Fehler", "error")),
        Paused => format!("{} {} % ({})", lang.t("Fortschritt:", "Progress:"), pg.percent, lang.t("angehalten", "paused")),
        Indeterminate => format!("{} {}", lang.t("Fortschritt:", "Progress:"), lang.t("läuft", "running")),
    }
}

/// Fortschrittsbalken (OSC 9;4) zeichnen; `t` = Zeit für die Animation des unbestimmten Zustands (`None` = still).
/// Gibt `true` zurück, wenn er animiert ist und neu gezeichnet werden muss.
fn paint_progress(p: &egui::Painter, bar: Rect, pg: crate::vtnotify::Progress, t: Option<f64>, track: Color32) -> bool {
    use crate::vtnotify::ProgressState::*;
    p.rect_filled(bar, 1.0, track.gamma_multiply(0.25));
    let col = match pg.state {
        Normal | Indeterminate => crate::style::ui().progress,
        Error => crate::style::ui().error,
        Paused => crate::style::ui().warning,
    };
    if pg.state == Indeterminate {
        // Ein Drittel der Breite wandert hin und her.
        let w = bar.width() / 3.0;
        let f = t.map(|t| ((t * 0.8).sin() * 0.5 + 0.5) as f32).unwrap_or(0.5);
        let x = bar.min.x + (bar.width() - w) * f;
        p.rect_filled(Rect::from_min_size(Pos2::new(x, bar.min.y), Vec2::new(w, bar.height())), 1.0, col);
        return t.is_some();
    }
    let w = bar.width() * pg.percent.min(100) as f32 / 100.0;
    if w > 0.0 {
        p.rect_filled(Rect::from_min_size(bar.min, Vec2::new(w, bar.height())), 1.0, col);
    }
    false
}

/// Tooltip einer Claude-Sitzung mit den Angaben der Statuszeile (#457): Modell, Kontext (beide Darstellungen), Ordner, Alter.
fn live_tip(i: &statusline::Info, updated: u64, lang: Lang) -> String {
    let sep = if lang == Lang::De { '.' } else { ',' };
    let mut lines: Vec<String> = Vec::new();
    if let Some(m) = &i.model {
        lines.push(format!("{}: {m}", lang.t("Modell", "Model")));
    }
    let tokens = statusline::context_text(i, true, sep);
    let pct = statusline::context_text(i, false, sep);
    match (tokens, pct) {
        (Some(t), Some(p)) => lines.push(format!("{}: {t} ({p})", lang.t("Kontext", "Context"))),
        (Some(t), None) => lines.push(format!("{}: {t}", lang.t("Kontext", "Context"))),
        (None, Some(p)) => lines.push(format!("{}: {p}", lang.t("Kontext", "Context"))),
        (None, None) => {}
    }
    if let Some(c) = &i.cwd {
        lines.push(format!("{}: {c}", lang.t("Ordner", "Folder")));
    }
    lines.push(format!("{} {}", lang.t("Statuszeile, Stand vor", "Status line, updated"), statusline::age_text(statusline::now_secs().saturating_sub(updated), lang)));
    lines.join("\n")
}

impl App {
    /// Zwei Balken oben in der Seitenleiste: 5-Stunden- und 7-Tage-Limit des Kontos (#457). Der neueste Wert irgendeiner
    /// Instanz gilt für alle; ist die Reset-Zeit vorbei, ist der Wert abgeblendet und als veraltet gekennzeichnet.
    pub(super) fn limits_header(&mut self, ui: &mut Ui) {
        if !self.settings.claude_mode || !self.statusboard.has_limits() {
            return;
        }
        let lang = self.settings.language;
        let now = statusline::now_secs();
        let rows = [("5 h", lang.t("5-Stunden-Limit", "5-hour limit"), self.statusboard.five_hour), ("7 d", lang.t("7-Tage-Limit", "7-day limit"), self.statusboard.seven_day)];
        let (text_c, weak_c, track) = {
            let v = ui.visuals();
            (v.text_color(), v.weak_text_color(), v.extreme_bg_color)
        };
        ui.spacing_mut().item_spacing.y = 2.0;
        for (short, name, lim) in rows {
            let Some(l) = lim else { continue };
            let stale = l.stale(now);
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 18.0), Sense::hover());
            let p = ui.painter().clone();
            p.rect_filled(rect, 4.0, track);
            let frac = (l.win.percent / 100.0).clamp(0.0, 1.0) as f32;
            if frac > 0.0 {
                let fill = if stale { weak_c.gamma_multiply(0.35) } else { statusline::level_color(l.win.percent).gamma_multiply(0.55) };
                p.rect_filled(Rect::from_min_size(rect.min, Vec2::new((rect.width() * frac).max(4.0), rect.height())), 4.0, fill);
            }
            let col = if stale { weak_c } else { text_c };
            let clip = p.with_clip_rect(rect);
            clip.text(Pos2::new(rect.min.x + 6.0, rect.center().y), egui::Align2::LEFT_CENTER, short, FontId::proportional(11.0), weak_c);
            clip.text(Pos2::new(rect.max.x - 6.0, rect.center().y), egui::Align2::RIGHT_CENTER, statusline::limit_text(&l, now, lang), FontId::proportional(11.0), col);
            resp.on_hover_text(statusline::limit_tip(name, &l, now, lang));
        }
        ui.add_space(S1);
        // Der Zustand „veraltet“ hängt an der Uhr: ab und zu neu zeichnen, auch ohne Eingaben.
        ui.ctx().request_repaint_after(Duration::from_secs(30));
    }
}
