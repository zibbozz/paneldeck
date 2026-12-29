//! Unterreiter „Weltuhren“: Stadt/Zeitzone, Uhrzeit, Datum, Abstand zur lokalen Zeit; analog oder digital.
//! Seit 3.5.0 (#412) mit Zeitzonen-Kürzel („14:05 PST“, abschaltbar in den Optionen) und Kürzel-Suche in der Zonensuche.

use super::{row_ext, rows, Env, Sub, TimeUi};
use crate::state::Lang;
use crate::style;
use crate::time::settings::TimeSettings;
use crate::time::tzabbr;
use crate::time::worldclock::{self, ClockView, WorldClock};
use crate::time::store;
use eframe::egui::{self, Align2, Color32, FontId, Id, Rect, RichText, Sense, Stroke, Ui, Vec2};
use std::f32::consts::{FRAC_PI_2, TAU};

impl TimeUi {
    pub(super) fn clock_list(&mut self, ui: &mut Ui, env: &Env, settings: &TimeSettings) {
        let lang = env.lang;
        let now = env.now_ms;
        // der Filter links findet auch das gerade gültige Kürzel einer Uhr („pst“)
        let idx: Vec<usize> = (0..self.data.clocks.len())
            .filter(|&i| {
                let c = &self.data.clocks[i];
                let abbr = c.tz().and_then(|z| tzabbr::abbreviation(z, now)).unwrap_or_default();
                self.matches(4, &format!("{} {} {abbr}", c.label, c.zone))
            })
            .collect();
        if self.list_head(ui, 4, lang.t("Neue Weltuhr", "New clock"), self.data.clocks.len(), lang)
            && let Some(conn) = env.conn {
                let mut c = WorldClock::new("", "UTC");
                if self.db_result(store::save_clock(conn, &mut c)).is_some() {
                    self.sel_clock = Some(c.id);
                    self.zone_query.clear();
                    self.data.clocks.push(c);
                }
            }
        // lokale Zeit als feste erste Zeile
        let local = chrono::Local::now().naive_local();
        let abbr_on = settings.clock_abbreviations;
        // Kürzel der Systemzone („Hier: 14:05 CET“); entfällt, wenn die Zone unbekannt ist oder keins hat
        let here = if abbr_on { crate::time::system_tz().and_then(|z| tzabbr::abbreviation(z, now)).map(|a| format!(" {a}")).unwrap_or_default() } else { String::new() };
        ui.label(RichText::new(format!("{} {}{here}  {}", lang.t("Hier:", "Here:"), local.format(if settings.clock_seconds { "%H:%M:%S" } else { "%H:%M" }), local.format("%Y-%m-%d"))).color(style::dim(ui)));
        if self.data.clocks.is_empty() {
            ui.add_space(20.0);
            ui.label(RichText::new(lang.t("Noch keine Weltuhren.", "No world clocks yet.")).color(style::dim(ui)));
            return;
        }
        let secs = settings.clock_seconds;
        let index = abbr_on.then(|| tzabbr::index_for(now));
        rows(ui, "time_clock_rows", idx.len(), |ui, i| {
            let c = &self.data.clocks[idx[i]];
            let id = c.id;
            let v = c.tz().and_then(|z| worldclock::view(z, now, &chrono::Local));
            let (value, sub) = match &v {
                Some(v) => (v.local.format(if secs { "%H:%M:%S" } else { "%H:%M" }).to_string(), clock_sub(c, v, lang)),
                None => ("--:--".into(), lang.t("Unbekannte Zeitzone", "Unknown time zone").into()),
            };
            // klein und gedimmt direkt hinter der Uhrzeit, mit Erklärung als Tooltip
            let abbr = v.as_ref().and_then(|v| v.abbrev.clone()).filter(|_| abbr_on);
            let tip = abbr.as_ref().and_then(|_| index.as_ref().zip(c.tz()).and_then(|(ix, z)| ix.describe(z, now, lang)));
            let suffix = abbr.as_deref().map(|a| (a, tip.as_deref()));
            if row_ext(ui, self.sel_clock == Some(id), &c.title(), &sub, &value, None, suffix, 0.0, |_| {}) {
                self.sel_clock = Some(id);
                self.zone_query.clear();
                self.confirm_delete = None;
            }
        });
    }

    pub(super) fn clock_detail(&mut self, ui: &mut Ui, env: &Env, settings: &TimeSettings) {
        let lang = env.lang;
        let Some(c) = self.sel_clock.and_then(|id| self.data.clock(id)).cloned() else {
            ui.label(RichText::new(lang.t("Wähle links eine Weltuhr.", "Select a clock on the left.")).color(style::dim(ui)));
            return;
        };
        let id = c.id;
        ui.heading(c.title());
        let now = env.now_ms;
        let v = c.tz().and_then(|z| worldclock::view(z, now, &chrono::Local));
        if let Some(v) = &v {
            let abbr = v.abbrev.clone().filter(|_| settings.clock_abbreviations);
            let tip = abbr.as_ref().and_then(|_| c.tz()).and_then(|z| tzabbr::index_for(now).describe(z, now, lang));
            if c.analog {
                if let (Some(r), Some(t)) = (analog(ui, v, 150.0, settings.clock_seconds, abbr.as_deref()), &tip) {
                    ui.interact(r, Id::new("time_clock_abbr_analog"), Sense::hover()).on_hover_text(t);
                }
            } else {
                ui.horizontal(|ui| {
                    super::big_time(ui, &v.local.format(if settings.clock_seconds { "%H:%M:%S" } else { "%H:%M" }).to_string(), None);
                    if let Some(a) = &abbr {
                        let r = ui.label(RichText::new(a).font(FontId::monospace(15.0)).color(style::dim(ui)));
                        if let Some(t) = &tip {
                            r.on_hover_text(t);
                        }
                    }
                });
            }
            let abbr_part = abbr.as_ref().map(|a| format!(" · {a}")).unwrap_or_default();
            ui.label(RichText::new(format!("{}{abbr_part} · {} · {}", day_line(v, lang), worldclock::fmt_utc(v.utc_offset_min), worldclock::fmt_offset(v.offset_to_local_min, lang))).color(style::dim(ui)));
            // die Erklärung des Tooltips auch als Text (ohne Maus erreichbar)
            if let Some(t) = &tip {
                ui.label(RichText::new(t).small().color(style::dim(ui)));
            }
        }
        ui.add_space(8.0);
        let mut e = c.clone();
        egui::Grid::new("time_clock_grid").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label(lang.t("Beschriftung", "Label"));
            ui.add(egui::TextEdit::singleline(&mut e.label).hint_text(worldclock::city_of(&e.zone)).char_limit(worldclock::MAX_LABEL_CHARS).desired_width(220.0));
            ui.end_row();
            ui.label(lang.t("Analog", "Analog"));
            style::toggle(ui, &mut e.analog);
            ui.end_row();
            ui.label(lang.t("Zeitzone", "Time zone"));
            ui.label(RichText::new(&e.zone).monospace());
            ui.end_row();
        });
        ui.add(egui::TextEdit::singleline(&mut self.zone_query).hint_text(lang.t("Zone oder Kürzel suchen, z. B. Tokyo, PST", "Search a zone or abbreviation, e.g. Tokyo, PST")).desired_width(260.0));
        if !self.zone_query.trim().is_empty() {
            let hits = worldclock::search_zones(&self.zone_query, 50);
            // Abschnitt „Kürzel“ oben (#412): je Bedeutung eine Zeile mit vertretender Stadt, „▸ weitere Städte“ klappt die
            // übrigen Zonen dieser Bedeutung auf; die Namenstreffer darunter wie bisher
            let index = tzabbr::index_for(now);
            let ahits = index.search(&self.zone_query);
            let mut pick: Option<String> = None;
            let more = &mut self.zone_more;
            egui::ScrollArea::vertical().id_salt("time_zone_hits").max_height(260.0).show(ui, |ui| {
                if hits.is_empty() && ahits.is_empty() {
                    ui.label(RichText::new(lang.t("Keine Zone gefunden.", "No zone found.")).color(style::dim(ui)));
                }
                if !ahits.is_empty() {
                    ui.label(RichText::new(lang.t("Kürzel", "Abbreviations")).small().strong().color(style::dim(ui)));
                    for h in &ahits {
                        let m = h.meaning;
                        let rep = m.rep();
                        ui.horizontal(|ui| {
                            let mut r = ui.selectable_label(rep.name() == e.zone, m.line(lang));
                            if let Some(t) = index.describe(rep, now, lang) {
                                r = r.on_hover_text(t);
                            }
                            if r.clicked() {
                                pick = Some(rep.name().to_string());
                            }
                            if let Some(cur) = m.currently(now, lang) {
                                ui.label(RichText::new(cur).small().color(style::dim(ui)));
                            }
                        });
                        if m.zones.len() > 1 {
                            let key = m.key();
                            let open = more.as_deref() == Some(key.as_str());
                            let label = if open { format!("▾ {}", lang.t("weniger Städte", "fewer cities")) } else { format!("▸ {} ({})", lang.t("weitere Städte", "more cities"), m.zones.len() - 1) };
                            ui.indent(("time_zone_more", key.as_str()), |ui| {
                                if ui.add(egui::Button::new(RichText::new(label).small()).frame(false)).clicked() {
                                    *more = if open { None } else { Some(key.clone()) };
                                }
                                if open {
                                    for z in &m.zones[1..] {
                                        if ui.selectable_label(z.name() == e.zone, z.name()).clicked() {
                                            pick = Some(z.name().to_string());
                                        }
                                    }
                                }
                            });
                        }
                    }
                    if !hits.is_empty() {
                        ui.separator();
                    }
                }
                for z in hits {
                    if ui.selectable_label(z.name() == e.zone, z.name()).clicked() {
                        pick = Some(z.name().to_string());
                    }
                }
            });
            if let Some(z) = pick {
                e.zone = z;
                self.zone_query.clear();
                self.zone_more = None;
            }
        }
        if e != c {
            e.label = worldclock::clean_label(&e.label);
            if let Some(conn) = env.conn
                && self.db_result(store::save_clock(conn, &mut e)).is_some()
                    && let Some(x) = self.data.clocks.iter_mut().find(|x| x.id == id) {
                        *x = e;
                    }
        }
        if self.delete_button(ui, Sub::Clocks, id, lang)
            && let Some(conn) = env.conn
                && self.db_result(store::delete(conn, store::Table::Clocks, id)).is_some() {
                    self.data.clocks.retain(|x| x.id != id);
                    self.sel_clock = None;
                }
    }
}

fn clock_sub(c: &WorldClock, v: &ClockView, lang: Lang) -> String {
    let zone = if c.label.trim().is_empty() { c.zone.clone() } else { format!("{} · {}", worldclock::city_of(&c.zone), c.zone) };
    format!("{zone} · {} · {}", v.local.format("%Y-%m-%d"), worldclock::fmt_offset(v.offset_to_local_min, lang))
}

/// Wochentag und Datum der Uhr in der Sprache der Oberfläche („Samstag, 2026-11-28“; chronos `%A` ist immer englisch).
fn day_line(v: &ClockView, lang: Lang) -> String {
    use chrono::Datelike;
    format!("{}, {}", crate::calendar::builder::weekday_name(v.local.weekday().num_days_from_sunday() as u8, lang), v.local.format("%Y-%m-%d"))
}

#[cfg(test)]
mod day_line_tests {
    use super::*;

    #[test]
    fn the_weekday_follows_the_language() {
        // 2026-11-28 ist ein Samstag
        let local = chrono::NaiveDate::from_ymd_opt(2026, 11, 28).unwrap().and_hms_opt(9, 0, 0).unwrap();
        let v = ClockView { local, utc_offset_min: 540, offset_to_local_min: 480, abbrev: Some("JST".into()) };
        assert_eq!(day_line(&v, Lang::De), "Samstag, 2026-11-28");
        assert_eq!(day_line(&v, Lang::En), "Saturday, 2026-11-28");
    }
}

/// Analoges Zifferblatt; `abbr` klein und gedimmt in der unteren Hälfte (#412). Liefert die Fläche des Kürzels (Tooltip).
pub(super) fn analog(ui: &mut Ui, v: &ClockView, size: f32, seconds: bool, abbr: Option<&str>) -> Option<Rect> {
    use chrono::Timelike;
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let p = ui.painter();
    let c = rect.center();
    let r = size / 2.0 - 4.0;
    let fg = ui.visuals().text_color();
    p.circle_stroke(c, r, Stroke::new(2.0_f32, fg.gamma_multiply(0.7)));
    for i in 0..12 {
        let a = i as f32 / 12.0 * TAU - FRAC_PI_2;
        let (inner, w) = if i % 3 == 0 { (r * 0.82, 2.5_f32) } else { (r * 0.9, 1.5_f32) };
        p.line_segment([c + Vec2::angled(a) * inner, c + Vec2::angled(a) * (r - 2.0)], Stroke::new(w, fg.gamma_multiply(0.8)));
    }
    // vor den Zeigern gezeichnet: die Zeiger laufen darüber, statt vom Kürzel verdeckt zu werden
    let abbr_rect = abbr.map(|a| p.text(c + Vec2::new(0.0, r * 0.45), Align2::CENTER_CENTER, a, FontId::proportional((size * 0.08).clamp(10.0, 14.0)), style::dim(ui)));
    let t = v.local.time();
    let (h, m, s) = (t.hour() as f32, t.minute() as f32, t.second() as f32);
    let hand = |frac: f32, len: f32, w: f32, col: Color32| {
        let a = frac * TAU - FRAC_PI_2;
        p.line_segment([c, c + Vec2::angled(a) * len], Stroke::new(w, col));
    };
    hand(((h % 12.0) + m / 60.0) / 12.0, r * 0.5, 4.0, fg);
    hand((m + s / 60.0) / 60.0, r * 0.75, 2.5, fg);
    if seconds {
        hand(s / 60.0, r * 0.85, 1.2, style::accent());
    }
    p.circle_filled(c, 3.5, style::accent());
    abbr_rect
}
