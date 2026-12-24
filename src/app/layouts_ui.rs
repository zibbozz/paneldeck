//! Benannte Layouts (#462, `crate::layouts`): Abschnitt im Fenster „Sitzungs-Vorlagen“, Befehls-Palette und die Werkzeuge
//! `list_layouts`/`save_layout`/`apply_layout`. Angewendet wird immer im Fenster, dessen Ansicht gerade in den Feldern der
//! App steht (`Action::LayoutApply`; andere Fenster über `route_to`).

use super::*;
use crate::layouts::{self, NamedLayout, Refused};
use serde_json::{json, Value};

type R = Result<Value, (String, String)>;

fn er(code: &str, msg: impl Into<String>) -> (String, String) {
    (code.to_string(), msg.into())
}

/// Layout für einen Agenten finden: Kennung oder genauer Name unter den sichtbaren.
fn find<'a>(visible: &[&'a NamedLayout], v: &Value) -> Result<&'a NamedLayout, (String, String)> {
    let t = |de, en| crate::state::t(de, en);
    let hits: Vec<&NamedLayout> = match v {
        Value::Number(n) => visible.iter().copied().filter(|l| Some(l.id) == n.as_u64()).collect(),
        Value::String(s) => {
            let by_name: Vec<_> = visible.iter().copied().filter(|l| l.name.trim().to_lowercase() == s.trim().to_lowercase()).collect();
            if by_name.is_empty() { visible.iter().copied().filter(|l| s.trim().parse() == Ok(l.id)).collect() } else { by_name }
        }
        _ => return Err(er("bad_args", t("layout: Kennung oder Name (siehe list_layouts)", "layout: id or name (see list_layouts)"))),
    };
    match hits.as_slice() {
        [one] => Ok(one),
        [] => Err(er("not_found", t("Kein Layout mit dieser Kennung oder diesem Namen (siehe list_layouts).", "No layout with this id or name (see list_layouts)."))),
        many => Err(er("bad_args", format!("{} {}", t("Der Name ist nicht eindeutig, gib die Kennung an:", "The name is ambiguous, give the id:"), many.iter().map(|l| l.id.to_string()).collect::<Vec<_>>().join(", ")))),
    }
}

impl App {
    /// Darf die Sitzung in Fenster `window` und Projekt `project` in einem Layout stehen?
    fn layout_present(&self, id: u64, window: u64, project: u64) -> bool {
        self.entries.get(&id).is_some_and(|e| !e.is_chat() && e.meta.window == window && e.meta.project == project) && !self.detached.contains(&id)
    }

    /// Aktuelle Anordnung des gezeigten Projekts unter `name` speichern (Nutzer). Ein leerer Hub hat keine.
    fn layout_save_user(&mut self, name: &str) {
        let lang = self.settings.language;
        let (Some(name), Some(tree)) = (layouts::clean_name(name), self.layout.clone()) else { return };
        let text = match layouts::store(&mut self.layouts, &name, self.active_project, tree, self.focused, "", chrono::Utc::now().timestamp()) {
            Ok((_, replaced)) => {
                layouts::save(&self.dir, &self.layouts);
                if replaced { lang.t("Layout aktualisiert", "Layout updated") } else { lang.t("Layout gespeichert", "Layout saved") }
            }
            Err(_) => lang.t("Zu viele Layouts – lösche zuerst eins.", "Too many layouts – delete one first."),
        };
        self.notify_text(format!("{text}: {name}"));
    }

    /// `Action::LayoutApply`: Layout `id` in diesem Fenster anwenden. `agent` = für einen Agenten (Projekt nicht wechseln,
    /// Fokus nicht nehmen); die Regeln dafür prüft [`App::mcp_apply_layout`] vorher.
    pub(super) fn layout_apply(&mut self, id: u64, agent: bool) {
        let Some(l) = self.layouts.iter().find(|l| l.id == id).cloned() else { return };
        let Some(want) = l.layout else { return };
        let lang = self.settings.language;
        if !self.projects.iter().any(|p| p.id == l.project) {
            return;
        }
        let window = self.wins.cur;
        if l.project != self.active_project {
            if agent {
                let current = self.projects.iter().find(|p| p.id == l.project).and_then(|p| p.layout.clone());
                let plan = layouts::plan(&want, current.as_ref(), |s| self.layout_present(s, window, l.project));
                let Some(tree) = plan.tree else { return };
                mark_minimized(&mut self.entries, &plan.displaced);
                unminimize_shown(Some(&tree), &mut self.entries);
                if let Some(p) = self.projects.iter_mut().find(|p| p.id == l.project) {
                    p.focused = keep_focus(Some(&tree), p.focused, tree.leaf_ids().first().copied().unwrap_or(0));
                    p.layout = Some(tree);
                }
                return;
            }
            self.switch_project(l.project);
        }
        let plan = layouts::plan(&want, self.layout.as_ref(), |s| self.layout_present(s, window, l.project));
        let Some(tree) = plan.tree else {
            self.notify_text(lang.t("Von diesem Layout ist keine Sitzung mehr in diesem Fenster.", "None of this layout's sessions is in this window any more.").to_string());
            return;
        };
        let n = mark_minimized(&mut self.entries, &plan.displaced);
        unminimize_shown(Some(&tree), &mut self.entries);
        let first = tree.leaf_ids().first().copied().unwrap_or(0);
        let focus = if agent || !tree.contains(l.focused) { keep_focus(Some(&tree), self.focused, first) } else { l.focused };
        self.layout = Some(tree);
        if focus != self.focused || !agent {
            self.focused = focus;
            self.want_focus = Some(focus);
        }
        if n > 0 || !plan.missing.is_empty() {
            let mut parts = Vec::new();
            if n > 0 {
                parts.push(minimized_hint(n, lang));
            }
            if !plan.missing.is_empty() {
                parts.push(format!("{} {}", plan.missing.len(), lang.t("Sitzungen des Layouts fehlen", "sessions of the layout are missing")));
            }
            self.notify_text(parts.join(" · "));
        }
    }

    /// Abschnitt „Layouts“ im Fenster „Sitzungs-Vorlagen“.
    pub(super) fn layouts_section(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let lang = self.settings.language;
        ui.separator();
        ui.label(RichText::new("Layouts").strong());
        ui.label(RichText::new(lang.t("Ein Layout merkt sich, welche Bereiche dieses Fenster zeigt und wie sie geteilt sind. Anwenden ordnet nur Sitzungen um, die es noch gibt; die übrigen laufen minimiert weiter.", "A layout remembers which panes this window shows and how they are split. Applying it only rearranges sessions that still exist; the others keep running, minimized.")).small().color(style::dim(ui)));
        let gone_key = Id::new("layouts_deleted");
        let mut changed = false;
        let rows: Vec<(u64, String, String)> = self
            .layouts
            .iter()
            .filter(|l| l.project == self.active_project)
            .map(|l| {
                let n = l.sessions().len();
                let mut sub = format!("{n} {}", if n == 1 { lang.t("Bereich", "pane") } else { lang.t("Bereiche", "panes") });
                if l.by_agent() {
                    sub.push_str(lang.t(" · von einem Agenten gespeichert", " · saved by an agent"));
                }
                (l.id, l.name.clone(), sub)
            })
            .collect();
        egui::ScrollArea::vertical().id_salt("layout_list").max_height(140.0).show(ui, |ui| {
            for (id, name, sub) in &rows {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new(name).strong());
                        ui.label(RichText::new(sub).small().color(style::dim(ui)));
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(lang.t("Anwenden", "Apply")).clicked() {
                            actions.push(Action::LayoutApply(*id, false));
                        }
                        if ui.button("🗑").on_hover_text(lang.t("Layout löschen", "Delete layout")).clicked()
                            && let Some(i) = self.layouts.iter().position(|l| l.id == *id)
                        {
                            let old = self.layouts.remove(i);
                            ui.ctx().data_mut(|d| d.insert_temp(gone_key, Some(old)));
                            changed = true;
                        }
                        if ui.add_enabled(self.layout.is_some(), egui::Button::new(lang.t("Überschreiben", "Overwrite"))).on_hover_text(lang.t("Durch die jetzige Anordnung ersetzen", "Replace with the current arrangement")).clicked() {
                            actions.push(Action::LayoutSave(name.clone()));
                        }
                    });
                });
            }
        });
        // Gelöscht wird sofort; bis zum nächsten Löschen lässt es sich hier zurückholen.
        if let Some(old) = ui.ctx().data(|d| d.get_temp::<Option<NamedLayout>>(gone_key)).flatten() {
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("„{}“ {}", old.name, lang.t("gelöscht.", "deleted."))).small().color(style::dim(ui)));
                if ui.small_button(lang.t("Rückgängig", "Undo")).clicked() {
                    if !self.layouts.iter().any(|l| l.id == old.id || (l.project == old.project && l.name == old.name)) {
                        self.layouts.push(old);
                        self.layouts.sort_by_key(|l| l.id);
                        changed = true;
                    }
                    ui.ctx().data_mut(|d| d.insert_temp::<Option<NamedLayout>>(gone_key, None));
                }
            });
        }
        let key = Id::new(("layout_name", self.wins.cur));
        let mut name = ui.ctx().data(|d| d.get_temp::<String>(key)).unwrap_or_default();
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut name).hint_text(lang.t("Name des Layouts", "Layout name")).char_limit(layouts::MAX_NAME).desired_width(240.0));
            let ok = self.layout.is_some() && layouts::clean_name(&name).is_some();
            if ui.add_enabled(ok, egui::Button::new(lang.t("Jetzige Anordnung speichern", "Save current arrangement"))).clicked() {
                actions.push(Action::LayoutSave(std::mem::take(&mut name)));
            }
        });
        ui.ctx().data_mut(|d| d.insert_temp(key, name));
        if changed {
            layouts::save(&self.dir, &self.layouts);
        }
    }

    pub(super) fn layout_action_save(&mut self, name: &str) {
        self.layout_save_user(name);
    }

    // -------------------------------------------------------------- Werkzeuge

    /// Schlüssel des Aufrufers für `NamedLayout::agent` (vom Hub bestimmt, nie vom Agenten).
    fn layout_agent_key(&self, caller: Option<u64>) -> String {
        use super::mcp::owner::AgentId;
        match (&self.mcp.own.cur_agent, &caller) {
            (Some(AgentId::Session(s)), _) | (None, Some(s)) => format!("session:{s}"),
            (Some(AgentId::Bridge(b)), _) => format!("bridge:{}", b.key),
            (None, None) => "external".to_string(),
        }
    }

    fn layouts_visible(&self, caller: Option<u64>, how: &str) -> Vec<&NamedLayout> {
        let (m, who) = self.access_for(caller, how);
        self.layouts.iter().filter(|l| self.projects.iter().any(|p| p.id == l.project) && m.sidebar(who, l.project) >= crate::mcp::McpLevel::Read).collect()
    }

    pub(super) fn mcp_list_layouts(&self, caller: Option<u64>, how: &str) -> R {
        let key = self.layout_agent_key(caller);
        let visible = self.visible_sessions(caller, how);
        let list: Vec<Value> = self
            .layouts_visible(caller, how)
            .iter()
            .map(|l| {
                let all = l.sessions();
                let here: Vec<u64> = all.iter().copied().filter(|s| visible.contains(s) && self.entries.get(s).is_some_and(|e| e.meta.project == l.project)).collect();
                json!({
                    "id": l.id, "name": l.name, "project_id": l.project, "missing": all.len() - here.len(), "sessions": here,
                    "by": if l.by_agent() { "agent" } else { "user" }, "yours": l.by_agent() && l.agent == key, "saved_at": l.saved_at,
                })
            })
            .collect();
        Ok(json!({"layouts": list}))
    }

    pub(super) fn mcp_save_layout(&mut self, args: &Value, caller: Option<u64>, how: &str) -> R {
        let t = |de, en| crate::state::t(de, en);
        let name = args.get("name").and_then(Value::as_str).and_then(layouts::clean_name).ok_or_else(|| er("bad_args", t("name fehlt", "name is missing")))?;
        let window = self.mcp_window(args, caller)?;
        let Some((project, tree, focused)) = self.window_layout(window) else { return Err(er("internal", "window")) };
        let (m, who) = self.access_for(caller, how);
        crate::access::gate(m.sidebar(who, project), crate::mcp::McpLevel::Control)?;
        let Some(tree) = tree else { return Err(er("bad_args", t("Das Fenster zeigt gerade keine Sitzung.", "The window shows no session right now."))) };
        let key = self.layout_agent_key(caller);
        match layouts::store(&mut self.layouts, &name, project, tree, focused, &key, chrono::Utc::now().timestamp()) {
            Ok((id, replaced)) => {
                layouts::save(&self.dir, &self.layouts);
                Ok(json!({"layout": id, "name": name, "project_id": project, "replaced": replaced}))
            }
            Err(Refused::NotYours) => Err(er("forbidden", t("Ein Layout mit diesem Namen gehört dem Nutzer oder einem anderen Agenten – nimm einen anderen Namen.", "A layout with this name belongs to the user or another agent – use another name."))),
            Err(Refused::Full) => Err(er("too_large", t("Zu viele Layouts. Der Nutzer kann alte löschen.", "Too many layouts. The user can delete old ones."))),
        }
    }

    pub(super) fn mcp_apply_layout(&mut self, ctx: &egui::Context, args: &Value, caller: Option<u64>, how: &str) -> R {
        let t = |de, en| crate::state::t(de, en);
        let l = find(&self.layouts_visible(caller, how), args.get("layout").unwrap_or(&Value::Null))?.clone();
        let window = self.mcp_window(args, caller)?;
        let (m, who) = self.access_for(caller, how);
        crate::access::gate(m.sidebar(who, l.project), crate::mcp::McpLevel::Control)?;
        let want = l.layout.as_ref().ok_or_else(|| er("not_found", t("Dieses Layout ist nicht lesbar.", "This layout is unreadable.")))?;
        let Some((active, _, _)) = self.window_layout(window) else { return Err(er("internal", "window")) };
        let current = self.window_project_layout(window, l.project);
        let plan = layouts::plan(want, current.as_ref(), |s| self.layout_present(s, window, l.project));
        let visible = self.visible_sessions(caller, how);
        let Some(tree) = plan.tree else {
            return Err(er("not_found", t("Keine Sitzung dieses Layouts ist in diesem Fenster.", "None of this layout's sessions is in this window.")));
        };
        // Offene Freigabe-Fragen und die eigene Agenten-Kette nie vom Bildschirm nehmen (wie bei `placement`).
        let protected = self.place_protected(caller);
        if plan.displaced.iter().any(|d| protected.contains(d)) {
            return Err(er("busy", t("Ein Bereich mit offener Freigabe-Frage (oder deiner eigenen Agenten-Kette) würde verschwinden. Nichts wurde geändert.", "A pane with an open approval question (or of your own agent chain) would disappear. Nothing was changed.")));
        }
        if window == self.wins.cur {
            self.layout_apply(l.id, true);
        } else {
            self.route_to(ctx, window, Action::LayoutApply(l.id, true));
        }
        ctx.request_repaint();
        let shown: Vec<u64> = tree.leaf_ids().into_iter().filter(|s| visible.contains(s)).collect();
        let minimized: Vec<u64> = plan.displaced.into_iter().filter(|s| visible.contains(s)).collect();
        Ok(json!({"applied": l.id, "name": l.name, "sessions": shown, "missing": want.leaf_count() - tree.leaf_count(), "minimized": minimized, "shown": active == l.project}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts_are_found_by_id_or_exact_name_among_the_visible() {
        let l = |id, name: &str, project| NamedLayout { id, name: name.into(), project, ..Default::default() };
        let (a, b, c) = (l(1, "Work", 1), l(2, "work", 2), l(3, "7", 1));
        let all = [&a, &b, &c];
        assert_eq!(find(&all, &json!(2)).unwrap().id, 2);
        assert_eq!(find(&all, &json!("7")).unwrap().id, 3, "Name vor Kennung");
        assert_eq!(find(&all, &json!("1")).unwrap().id, 1);
        let e = find(&all, &json!("WORK")).unwrap_err();
        assert!(e.0 == "bad_args" && e.1.contains("1, 2"), "{e:?}");
        // Unsichtbare machen einen Namen nicht mehrdeutig und werden nicht genannt
        assert_eq!(find(&[&a], &json!("work")).unwrap().id, 1);
        assert_eq!(find(&[&a], &json!(2)).unwrap_err().0, "not_found");
        assert_eq!(find(&all, &Value::Null).unwrap_err().0, "bad_args");
    }
}
