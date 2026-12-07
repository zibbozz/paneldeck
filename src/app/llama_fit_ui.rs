//! Speicher-Vorschau eines llama.cpp-Modells in den Einstellungen (#409): eine Zeile mit Urteil (passt / knapp / passt
//! nicht), je Gerät eine Tabelle, „Neu berechnen“, „Empfehlung übernehmen“, „Mit GPU“, die Knöpfe „Kontext auf 64K“ und
//! „N Plätze einrichten“ (sie setzen nur `-c` und `-np`; kein automatischer Neustart). Gerechnet wird im Hintergrund
//! (`fit_service`): beim ersten Aufklappen (solange noch nichts da ist) und auf „Neu berechnen“; mit dem Schalter
//! „Automatisch neu berechnen“ (#515, Standard aus) zusätzlich 3 s nach der letzten Änderung und nie, solange ein Wert
//! gezogen wird. Nach einer Änderung bleibt das alte Ergebnis stehen, als veraltet markiert (das Layout springt nicht).

use crate::llm::config::{self, LlmServer};
use crate::llm::llamacpp::fit::{self, Verdict, BIG_CTX, MIB};
use crate::llm::llamacpp::fit_service::{self, Request};
use crate::llm::llamacpp::opts::{GpuLayers, LlamaOpts};
use crate::llm::llamacpp::{self as lc, manager as lm, memory};
use crate::state::Lang;
use crate::style::{self, S1};
use eframe::egui::{self, Color32, RichText, Ui};
use std::time::{Duration, Instant};

/// Ruhezeit nach der letzten Änderung, bevor im Automatik-Modus gerechnet wird (#515).
pub const AUTO_PAUSE: Duration = Duration::from_secs(3);
/// So oft wird nachgesehen, solange gezogen wird.
const POLL: Duration = Duration::from_millis(250);
/// Höchstens so viele Plätze plant die Platz-Planung.
const PLAN_SLOTS: u32 = 4;

/// Verfolgt je Modell, was zuletzt angefragt und gezeigt wurde.
#[derive(Default)]
pub(super) struct Track {
    /// Gesehene Anfragen (Text) je Rolle (0 = Vorschau, 1 = 64K, 2 = Plätze) mit Zeitpunkt der letzten Änderung.
    seen: [Option<(String, Instant)>; 3],
    /// Zuletzt abgeschickt.
    sent: [Option<String>; 3],
    /// Zuletzt gezeigter Stand der Vorschau mit seinem Kontext (bleibt als „veraltet“ stehen, bis ein neuer da ist).
    last: Option<(lc::FitState, u32)>,
    /// Zuletzt gezeigte Ergebnisse der Rollen 1 und 2 (64K, Plätze).
    last_res: [Option<fit::FitResult>; 3],
}

/// Was der Zwischenspeicher zur aktuellen Anfrage hat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cached {
    None,
    Pending,
    Ready,
    /// Liegt vor, ist aber alt (freier Speicher hat sich geändert).
    Stale,
}

/// Entscheidung, ob jetzt gerechnet wird.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Idle,
    Send,
    /// Später nachsehen.
    Wait(Duration),
}

/// Eingaben der Entscheidung (rein, damit sie sich testen lässt).
#[derive(Clone, Copy, Debug)]
pub struct Inputs {
    /// „Neu berechnen“ wurde gedrückt.
    pub force: bool,
    /// Schalter „Automatisch neu berechnen“.
    pub auto: bool,
    /// Es gibt noch nichts Gezeigtes (erstes Aufklappen).
    pub nothing_shown: bool,
    /// So lange ist die Anfrage unverändert.
    pub since_change: Duration,
    /// Ein Wert wird gerade gezogen oder die Maustaste ist gedrückt.
    pub interacting: bool,
    pub cached: Cached,
}

/// Standard: nur auf „Neu berechnen“ und beim ersten Aufklappen. Automatik: erst nach `AUTO_PAUSE` ohne Änderung und
/// nie, solange noch gezogen wird.
pub fn decide(i: &Inputs) -> Action {
    if i.force {
        return Action::Send;
    }
    if i.cached == Cached::Pending {
        return Action::Idle;
    }
    let needed = i.cached == Cached::None || (i.auto && i.cached == Cached::Stale);
    if !needed {
        return Action::Idle;
    }
    if i.nothing_shown {
        return Action::Send;
    }
    if !i.auto {
        return Action::Idle;
    }
    if i.interacting {
        return Action::Wait(POLL);
    }
    if i.since_change < AUTO_PAUSE {
        return Action::Wait(AUTO_PAUSE - i.since_change + Duration::from_millis(20));
    }
    Action::Send
}

/// Wird gerade ein Wert gezogen (Maustaste gedrückt oder Widget wird gezogen)?
fn interacting(ui: &Ui) -> bool {
    ui.input(|i| i.pointer.any_down()) || ui.ctx().dragged_id().is_some()
}

fn warn_col() -> Color32 {
    style::ui().warning
}

fn err_col() -> Color32 {
    style::ui().error
}

fn verdict_col(ui: &Ui, v: Option<Verdict>) -> Color32 {
    match v {
        Some(Verdict::No) => err_col(),
        Some(Verdict::Tight) => warn_col(),
        _ => style::dim(ui),
    }
}

/// Anfrage mit eigenem Schlüssel je Rolle (der Dienst ersetzt Aufträge mit gleichem Schlüssel).
fn with_role(mut r: Request, role: &str) -> Request {
    if !role.is_empty() {
        r.key = lm::Key::new(&r.key.server, &format!("{}\u{1}{role}", r.key.model));
    }
    r
}

/// Anfrage beobachten und je nach Einstellung abschicken (`decide`). `nothing_shown`: für diese Rolle liegt noch nichts vor.
fn drive(ui: &Ui, tr: &mut Track, role: usize, req: &Request, auto: bool, force: bool, nothing_shown: bool) {
    let text = format!("{req:?}");
    let now = Instant::now();
    let busy = interacting(ui);
    let since = match &mut tr.seen[role] {
        Some((t, at)) if *t == text => {
            if busy {
                *at = now;
            }
            *at
        }
        slot => {
            *slot = Some((text.clone(), now));
            now
        }
    };
    let svc = fit_service::service();
    let cached = match svc.peek(req) {
        fit_service::Peek::None => Cached::None,
        fit_service::Peek::Pending => Cached::Pending,
        fit_service::Peek::Ready { stale: false, .. } => Cached::Ready,
        fit_service::Peek::Ready { stale: true, .. } => Cached::Stale,
    };
    let act = decide(&Inputs { force, auto, nothing_shown, since_change: now.saturating_duration_since(since), interacting: busy, cached });
    match act {
        Action::Send => {
            tr.sent[role] = Some(text);
            svc.submit(req.clone(), force);
            ui.ctx().request_repaint_after(Duration::from_millis(200));
        }
        Action::Wait(d) => ui.ctx().request_repaint_after(d),
        Action::Idle => {
            if cached == Cached::Pending {
                ui.ctx().request_repaint_after(Duration::from_millis(250));
            }
        }
    }
}

fn gb_mib(mib: u64, lang: Lang) -> String {
    memory::gb(mib * MIB, lang)
}

fn gpu_free_mib(res: &fit::FitResult) -> Option<u64> {
    let v: Vec<u64> = res.rows().iter().filter(|r| !r.is_host()).filter_map(|r| r.free).collect();
    (!v.is_empty()).then(|| v.iter().sum())
}

fn need_text(res: &fit::FitResult, lang: Lang) -> String {
    let (g, r) = res.need_mib(res.uses_gpu);
    let mut parts = Vec::new();
    if g > 0 {
        parts.push(format!("GPU {}", gb_mib(g, lang)));
    }
    parts.push(format!("{} {}", lang.t("Arbeitsspeicher", "RAM"), gb_mib(r, lang)));
    parts.join(" · ")
}

/// Die Vorschau eines Modells. `ctx_len` = eigene Kontextlänge des Modells; Knöpfe ändern `o` und `ctx_len`.
pub(super) fn panel(ui: &mut Ui, lang: Lang, s: &LlmServer, name: &str, o: &mut LlamaOpts, ctx_len: &mut Option<u32>, st: &mut super::llama_settings_ui::LlamaSettingsUi) {
    let Some(info) = lc::file_info_now(s, name) else { return };
    let ctx = lc::opts::start_ctx(ctx_len.filter(|c| *c > 0), lc::model_max_ctx(s, name));
    let req = lc::fit_request_for(s, name, o, ctx);
    let tkey = (s.id.clone(), name.to_string());
    let mut track = st.fit_tracks.remove(&tkey).unwrap_or_default();
    let force = st.fit_force.remove(&tkey);
    let auto = s.llamacpp.fit_auto;
    if s.llamacpp.fit_preview {
        let nothing = track.last.is_none();
        drive(ui, &mut track, 0, &req, auto, force, nothing);
    }
    let own = lc::own_share(s, name);
    let state = lc::fit_state(s, o, &req, &info, ctx, own);
    let active = lm::manager().status(&lm::Key::new(&s.id, name)).is_some_and(|x| x.phase.active());
    // Gezeigt wird immer das letzte Ergebnis; ist es nicht (mehr) zur aktuellen Eingabe passend, gilt es als veraltet,
    // und das Layout bleibt stehen, bis das neue da ist (#515).
    let running = matches!(fit_service::service().peek(&req), fit_service::Peek::Pending);
    let (shown, outdated): (Option<(lc::FitState, u32)>, bool) = match state {
        lc::FitState::Pending => (track.last.clone(), true),
        other => {
            let stale_manual = !auto && matches!(&other, lc::FitState::Exact { stale: true, .. });
            if s.llamacpp.fit_preview {
                track.last = Some((other.clone(), ctx));
            }
            (Some((other, ctx)), stale_manual)
        }
    };
    let mut recalc = false;
    let mut try_again = false;
    ui.add_space(S1);
    ui.horizontal_wrapped(|ui| {
        match &shown {
            Some((lc::FitState::Exact { res, verdict, stale, .. }, sctx)) => {
                let now = fit_service::free_now(own);
                let mut line = format!("{} {sctx}): ", lang.t("Speicher (exakt, Kontext", "Memory (exact, context"));
                line.push_str(&fit::memory_line(Some(res), res.need_mib(res.uses_gpu), &now, gpu_free_mib(res), lang));
                let col = if outdated { style::dim(ui) } else { verdict_col(ui, *verdict) };
                ui.label(RichText::new(line).small().color(col));
                if let Some(v) = verdict {
                    ui.label(RichText::new(v.label(lang)).small().strong().color(if outdated { style::dim(ui) } else { verdict_col(ui, Some(*v)) }));
                }
                if *stale && auto {
                    ui.label(RichText::new(lang.t("(wird aktualisiert)", "(refreshing)")).small().color(style::dim(ui)));
                }
            }
            Some((lc::FitState::Approx { approx, why }, _)) => {
                let text = match lang {
                    Lang::De => format!("Speicher (≈ Schätzung, Kontext {}): Arbeitsspeicher {}{} · frei {}", approx.ctx, memory::gb(approx.need.ram, lang), if approx.need.vram > 0 { format!(", Grafikspeicher {}", memory::gb(approx.need.vram, lang)) } else { String::new() }, approx.free.ram.map(|r| memory::gb(r, lang)).unwrap_or_else(|| "?".into())),
                    Lang::En => format!("Memory (≈ estimate, context {}): RAM {}{} · free {}", approx.ctx, memory::gb(approx.need.ram, lang), if approx.need.vram > 0 { format!(", VRAM {}", memory::gb(approx.need.vram, lang)) } else { String::new() }, approx.free.ram.map(|r| memory::gb(r, lang)).unwrap_or_else(|| "?".into())),
                };
                let col = if outdated { style::dim(ui) } else { verdict_col(ui, Some(approx.verdict)) };
                ui.label(RichText::new(text).small().color(col));
                ui.label(RichText::new(approx.verdict.label(lang)).small().strong().color(col));
                if let Some(u) = why {
                    ui.label(RichText::new(u.text(lang)).small().color(warn_col()));
                    if !outdated && matches!(u, fit::Unavailable::Crashed { remembered: true, .. }) && ui.small_button(lang.t("Erneut versuchen", "Try again")).clicked() {
                        try_again = true;
                    }
                }
            }
            // Noch nie etwas gezeigt (erstes Aufklappen): Platzhalter.
            Some((lc::FitState::Pending, _)) | None => {
                ui.spinner();
                ui.label(RichText::new(lang.t("Speicher: wird genau berechnet …", "Memory: calculating exactly …")).small().color(style::dim(ui)));
            }
        }
        if outdated && shown.is_some() {
            if running {
                ui.add(egui::Spinner::new().size(10.0));
                ui.label(RichText::new(lang.t("(veraltet – wird berechnet …)", "(outdated – calculating …)")).small().color(warn_col()));
            } else {
                ui.label(RichText::new(lang.t("(veraltet – „Neu berechnen“ drücken)", "(outdated – press “Recalculate”)")).small().color(warn_col())).on_hover_text(lang.t(
                    "Die Werte gehören zu den Einstellungen vor deiner Änderung. „Neu berechnen“ rechnet mit den jetzigen Einstellungen.",
                    "The values belong to the settings before your change. “Recalculate” calculates with the current settings.",
                ));
            }
        }
        if s.llamacpp.fit_preview && ui.add_enabled(!running, egui::Button::new(lang.t("Neu berechnen", "Recalculate")).small()).on_hover_text(lang.t("Rechnet mit llama-fit-params neu (freier Speicher ändert sich).", "Recalculates with llama-fit-params (free memory changes).")).clicked() {
            recalc = true;
        }
    });
    let (n_other, other_bytes) = lc::others_loaded(s, name);
    if n_other > 0 {
        ui.label(RichText::new(match lang {
            Lang::De => format!("{n_other} weitere geladen, belegen {}", memory::gb(other_bytes, lang)),
            Lang::En => format!("{n_other} more loaded, using {}", memory::gb(other_bytes, lang)),
        }).small().color(style::dim(ui)));
    }
    if try_again {
        fit_service::service().forget_crash(&req);
        recalc = true;
    }
    if recalc {
        st.fit_force.insert(tkey.clone());
        ui.ctx().request_repaint();
    }
    if let Some((lc::FitState::Exact { res, rec, .. }, _)) = &shown {
        table(ui, lang, res, s, name);
        recommendation(ui, lang, o, rec, res, outdated);
        slot_buttons(ui, lang, s, name, o, ctx_len, ctx, &req, &mut track, active, (auto, force, outdated));
    }
    st.fit_tracks.insert(tkey, track);
}

fn table(ui: &mut Ui, lang: Lang, res: &fit::FitResult, s: &LlmServer, name: &str) {
    egui::CollapsingHeader::new(RichText::new(lang.t("Speicher je Gerät", "Memory per device")).small()).id_salt(("fit_table", s.id.as_str(), name)).show(ui, |ui| {
        egui::Grid::new(("fit_grid", s.id.as_str(), name)).num_columns(6).spacing([12.0, 2.0]).show(ui, |ui| {
            for h in [lang.t("Gerät", "Device"), lang.t("Modell", "Model"), "Kontext", lang.t("Rechnen", "Compute"), lang.t("Gesamt", "Total"), lang.t("Frei", "Free")] {
                ui.label(RichText::new(h).small().strong());
            }
            ui.end_row();
            for r in res.rows() {
                let n = if r.name.is_empty() { r.kind.clone() } else { r.name.clone() };
                ui.label(RichText::new(if r.is_host() { lang.t("Arbeitsspeicher", "RAM").to_string() } else { n }).small());
                for v in [Some(r.model), Some(r.context), Some(r.compute), r.total, r.free] {
                    ui.label(RichText::new(v.map(|m| gb_mib(m, lang)).unwrap_or_else(|| "–".into())).small().monospace());
                }
                ui.end_row();
            }
        });
        if res.projector_mib > 0 {
            ui.label(RichText::new(match lang {
                Lang::De => format!("Dazu Bild-Projektor: {}", gb_mib(res.projector_mib, lang)),
                Lang::En => format!("Plus image projector: {}", gb_mib(res.projector_mib, lang)),
            }).small().color(style::dim(ui)));
        }
    });
}

fn describe(rec: &fit::Recommendation, lang: Lang) -> String {
    let mut p: Vec<String> = Vec::new();
    if let Some(n) = rec.gpu_layers {
        p.push(format!("-ngl {n}"));
    }
    match rec.n_cpu_moe {
        Some(lc::opts::MoeCpu::N(n)) => p.push(format!("-ncmoe {n}")),
        Some(lc::opts::MoeCpu::All) => p.push("-cmoe".into()),
        None => {}
    }
    if let Some(ts) = &rec.tensor_split {
        p.push(format!("-ts {ts} ({})", lang.t("nur Hinweis", "hint only")));
    }
    if let Some(ot) = &rec.override_hint {
        p.push(format!("-ot … ({})", lang.t("nur Hinweis, nicht übernehmbar", "hint only, cannot be applied")));
        let _ = ot;
    }
    p.join(" ")
}

fn recommendation(ui: &mut Ui, lang: Lang, o: &mut LlamaOpts, rec: &fit::Recommendation, res: &fit::FitResult, outdated: bool) {
    if rec.applicable() {
        let mut test = o.clone();
        rec.apply(&mut test);
        let differs = test != *o;
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(format!("{} {}", lang.t("Empfehlung von llama.cpp:", "llama.cpp recommends:"), describe(rec, lang))).small().color(style::dim(ui)));
            if ui.add_enabled(differs && !outdated, egui::Button::new(lang.t("Empfehlung übernehmen", "Apply recommendation")).small()).clicked() {
                rec.apply(o);
            }
        });
    } else if rec.tensor_split.is_some() || rec.override_hint.is_some() {
        ui.label(RichText::new(format!("{} {}", lang.t("Hinweis von llama.cpp:", "llama.cpp hint:"), describe(rec, lang))).small().color(style::dim(ui)));
    }
    // Läuft das Modell mit 0 Schichten und gibt es eine Grafikkarte: Vorschlag „Mit GPU“.
    if let Some(g) = &res.gpu {
        if let Some(n) = g.layers.filter(|n| *n > 0) {
            if !matches!(o.gpu_layers, GpuLayers::N(x) if x == n) {
                let rows = if g.report.after.is_empty() { &g.report.before } else { &g.report.after };
                let gpu: u64 = rows.iter().filter(|r| !r.is_host()).map(|r| r.used).sum();
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(match lang {
                        Lang::De => format!("Mit GPU: {n} Schichten, Grafikspeicher {}", gb_mib(gpu, lang)),
                        Lang::En => format!("With GPU: {n} layers, VRAM {}", gb_mib(gpu, lang)),
                    }).small().color(style::dim(ui)));
                    if ui.add_enabled(!outdated, egui::Button::new(lang.t("Mit GPU einstellen", "Use GPU")).small()).clicked() {
                        o.gpu_layers = GpuLayers::N(n);
                    }
                });
            }
        }
    }
}

/// Ergebnis einer Zusatz-Rolle: das aktuelle, sonst das zuletzt gezeigte (`true` = veraltet).
fn shown_res(tr: &mut Track, role: usize, req: &Request) -> Option<(fit::FitResult, bool)> {
    if let fit_service::Peek::Ready { res, .. } = fit_service::service().peek(req) {
        tr.last_res[role] = Some(res.clone());
        return Some((res, false));
    }
    tr.last_res[role].clone().map(|r| (r, true))
}

/// Knöpfe „Kontext auf 64K“ und „N Plätze einrichten“: setzen nur `-c` und `-np`, zeigen den genauen Bedarf, kein
/// automatischer Neustart.
#[allow(clippy::too_many_arguments)]
fn slot_buttons(ui: &mut Ui, lang: Lang, s: &LlmServer, name: &str, o: &mut LlamaOpts, ctx_len: &mut Option<u32>, ctx: u32, req: &Request, track: &mut Track, active: bool, (auto, force, outdated): (bool, bool, bool)) {
    let np = o.parallel.unwrap_or(1).max(1);
    let max = lc::model_max_ctx(s, name).unwrap_or(u64::MAX);
    let sc = &s.llamacpp;
    let mut note = false;
    // 64K je Platz
    let want = BIG_CTX.saturating_mul(np);
    if ctx < want && u64::from(want) <= max && want <= config::MAX_CONTEXT {
        let r64 = with_role(Request { input: req.input.clone().with_ctx(want), gpu_suggestion: false, ..req.clone() }, "64k");
        let nothing = track.last_res[1].is_none();
        drive(ui, track, 1, &r64, auto, force, nothing);
        let r64_res = shown_res(track, 1, &r64);
        ui.horizontal_wrapped(|ui| {
            if ui.small_button(lang.t("Kontext auf 64K", "Set context to 64K")).on_hover_text(lang.t("Setzt nur die Kontextlänge (64K je Platz); gilt nach einem Neustart des Modells.", "Only sets the context length (64K per slot); applies after the model is restarted.")).clicked() {
                *ctx_len = Some(want);
                note = true;
            }
            match r64_res {
                Some((res, old)) if res.exact() => {
                    let v = fit::verdict(&res, &fit_service::free_now(lc::own_share(s, name)), u64::from(sc.fit_margin()));
                    let col = if old { style::dim(ui) } else { verdict_col(ui, v) };
                    ui.label(RichText::new(format!("{} {}", lang.t("braucht", "needs"), need_text(&res, lang))).small().color(col));
                    if let Some(v) = v {
                        ui.label(RichText::new(v.label(lang)).small().strong().color(col));
                    }
                }
                Some((res, _)) => {
                    if let Some(u) = res.unavailable() {
                        ui.label(RichText::new(u.text(lang)).small().color(warn_col()));
                    }
                }
                None => {
                    if matches!(fit_service::service().peek(&r64), fit_service::Peek::Pending) {
                        ui.add(egui::Spinner::new().size(10.0));
                    }
                }
            }
        });
    }
    // Plätze zu je 64K: wie viele passen?
    let planned = PLAN_SLOTS.max(np);
    if u64::from(BIG_CTX) <= max {
        let rs = with_role(Request { input: req.input.clone().for_slots(planned), gpu_suggestion: false, ..req.clone() }, "slots");
        let nothing = track.last_res[2].is_none();
        drive(ui, track, 2, &rs, auto, force, nothing);
        if let Some((res, old)) = shown_res(track, 2, &rs) {
            if let Some(n) = fit::slots_possible(&res, planned) {
                if n >= 2 && n != np {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(match lang {
                            Lang::De => format!("Bis zu {n} Plätze zu je 64K passen."),
                            Lang::En => format!("Up to {n} slots of 64K fit."),
                        }).small().color(style::dim(ui)));
                        if ui.add_enabled(!outdated && !old, egui::Button::new(match lang {
                            Lang::De => format!("{n} Plätze einrichten"),
                            Lang::En => format!("Set up {n} slots"),
                        }).small()).on_hover_text(lang.t("Setzt nur -np und den Kontext (64K je Platz); gilt nach einem Neustart des Modells.", "Only sets -np and the context (64K per slot); applies after the model is restarted.")).clicked() {
                            o.parallel = (n != 1).then_some(n);
                            *ctx_len = Some(BIG_CTX.saturating_mul(n).min(config::MAX_CONTEXT));
                            note = true;
                        }
                    });
                }
            }
        }
    }
    if note || (active && (ctx != lc::start_ctx(s, name))) {
        ui.label(RichText::new(lang.t("Gilt nach „Neu starten“ des Modells.", "Applies after the model is restarted (“Restart”).")).small().color(warn_col()));
    }
}

/// Server-Felder der Vorschau (Sicherheitsabstand, Schalter).
pub(super) fn server_fields(ui: &mut Ui, lang: Lang, s: &mut LlmServer, st: &mut super::llama_settings_ui::LlamaSettingsUi) {
    let sid = s.id.clone();
    super::llama_settings_ui::row(ui, st, &format!("{sid}:fitprev"), lang.t("Genaue Berechnung", "Exact calculation"), lang.t(
        "Rechnet den Speicherbedarf eines Modells mit llama-fit-params (liegt neben llama-server) genau aus, statt zu schätzen – im Hintergrund, ohne das Modell zu laden. Aus: nur die grobe Schätzung (≈). Ohne llama-fit-params oder bei einem Fehler zeigt Paneldeck die Schätzung und nennt den Grund.",
        "Calculates a model's memory need exactly with llama-fit-params (next to llama-server) instead of estimating – in the background, without loading the model. Off: only the rough estimate (≈). Without llama-fit-params or on an error Paneldeck shows the estimate and says why.",
    ), |ui| {
        ui.checkbox(&mut s.llamacpp.fit_preview, lang.t("mit llama-fit-params", "with llama-fit-params"));
    });
    super::llama_settings_ui::row(ui, st, &format!("{sid}:fitauto"), lang.t("Automatisch neu berechnen", "Recalculate automatically"), lang.t(
        "Aus (Standard): die Speicher-Vorschau rechnet nur beim ersten Aufklappen und auf „Neu berechnen“; nach einer Änderung bleiben die alten Werte stehen und sind als veraltet markiert. An: Paneldeck rechnet 3 Sekunden nach der letzten Änderung von selbst neu – nie, solange noch ein Wert gezogen wird.",
        "Off (default): the memory preview calculates only when first opened and on “Recalculate”; after a change the old values stay and are marked as outdated. On: Paneldeck recalculates by itself 3 seconds after the last change – never while a value is still being dragged.",
    ), |ui| {
        ui.add_enabled(s.llamacpp.fit_preview, egui::Checkbox::new(&mut s.llamacpp.fit_auto, lang.t("3 s nach der letzten Änderung", "3 s after the last change")));
    });
    super::llama_settings_ui::row(ui, st, &format!("{sid}:fitmargin"), lang.t("Sicherheitsabstand", "Safety margin"), lang.t(
        "So viel Speicher je Gerät soll nach dem Laden frei bleiben (Standard 1024 MiB, 256 bis 16384). Er geht als -fitt an llama-fit-params und in das Urteil „passt / knapp / passt nicht“ ein.",
        "This much memory per device should stay free after loading (default 1024 MiB, 256 to 16384). It goes to llama-fit-params as -fitt and into the verdict “fits / tight / does not fit”.",
    ), |ui| {
        let mut m = s.llamacpp.fit_margin();
        if ui.add(egui::DragValue::new(&mut m).range(lc::opts::MIN_FIT_MARGIN_MIB..=lc::opts::MAX_FIT_MARGIN_MIB).speed(64.0).suffix(" MiB")).changed() {
            s.llamacpp.fit_margin_mib = (m != lc::opts::DEFAULT_FIT_MARGIN_MIB).then_some(m);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::config::LlmModel;
    use crate::llm::llamacpp::opts::MoeCpu;
    use crate::llm::ServerKind;

    fn frame(ctx: &egui::Context, s: &LlmServer, o: &mut LlamaOpts, c: &mut Option<u32>, st: &mut super::super::llama_settings_ui::LlamaSettingsUi) {
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| panel(ui, Lang::En, s, "m", o, c, st));
        });
    }

    /// Die Vorschau rechnet beim ersten Aufklappen, danach nur auf „Neu berechnen“ (nicht nach einer Änderung) und zeigt
    /// ohne Programm die Schätzung mit Grund.
    #[test]
    fn the_panel_calculates_on_first_open_then_only_on_recalculate_and_falls_back_to_the_estimate() {
        let file = lc::tests::model_file("fitui", "Llama-3.1-8B-Instruct-Q4_K_M.gguf");
        let mut s = LlmServer { id: format!("srv-fitui-{}", std::process::id()), kind: ServerKind::LlamaCpp, ..Default::default() };
        s.llamacpp.program = std::env::temp_dir().join("paneldeck-test-no-such-llama-server").display().to_string();
        let mut o = LlamaOpts::with_file(&file.display().to_string());
        s.set_model_cfg(LlmModel { llamacpp: Some(o.clone()), ..LlmModel::named("m") });
        let (mut c, mut st) = (None, super::super::llama_settings_ui::LlamaSettingsUi::default());
        let ctx = egui::Context::default();
        let t = Instant::now();
        while lc::file_info_now(&s, "m").is_none() {
            assert!(t.elapsed() < Duration::from_secs(10), "Dateikopf");
            std::thread::sleep(Duration::from_millis(20));
        }
        let req = lc::fit_request_for(&s, "m", &o, lc::start_ctx(&s, "m"));
        frame(&ctx, &s, &mut o, &mut c, &mut st);
        let wait_ready = |req: &Request| {
            let t = Instant::now();
            loop {
                if let fit_service::Peek::Ready { res, .. } = fit_service::service().peek(req) {
                    break res;
                }
                assert!(t.elapsed() < Duration::from_secs(20), "keine Antwort");
                std::thread::sleep(Duration::from_millis(30));
            }
        };
        let res = wait_ready(&req);
        assert_eq!(res.unavailable(), Some(&fit::Unavailable::NoProgram), "{res:?}");
        let info = lc::file_info_now(&s, "m").unwrap();
        match lc::fit_state(&s, &o, &req, &info, lc::start_ctx(&s, "m"), None) {
            lc::FitState::Approx { why: Some(fit::Unavailable::NoProgram), .. } => {}
            other => panic!("{other:?}"),
        }
        frame(&ctx, &s, &mut o, &mut c, &mut st);
        // Eine Änderung rechnet nicht von selbst (Standard: nur auf Knopfdruck) und das alte Ergebnis bleibt gemerkt.
        o.parallel = Some(3);
        let req2 = lc::fit_request_for(&s, "m", &o, lc::start_ctx(&s, "m"));
        assert_ne!(format!("{req:?}"), format!("{req2:?}"));
        for _ in 0..3 {
            frame(&ctx, &s, &mut o, &mut c, &mut st);
            std::thread::sleep(Duration::from_millis(60));
        }
        assert_eq!(fit_service::service().peek(&req2), fit_service::Peek::None, "ohne Knopfdruck wird nicht gerechnet");
        assert!(st.fit_tracks.values().all(|t| t.last.is_some()), "das alte Ergebnis bleibt stehen");
        // „Neu berechnen“ rechnet mit den jetzigen Werten.
        st.fit_force.insert((s.id.clone(), "m".to_string()));
        frame(&ctx, &s, &mut o, &mut c, &mut st);
        assert_eq!(wait_ready(&req2).unavailable(), Some(&fit::Unavailable::NoProgram));
    }

    fn inp(auto: bool) -> Inputs {
        Inputs { force: false, auto, nothing_shown: false, since_change: Duration::ZERO, interacting: false, cached: Cached::None }
    }

    #[test]
    fn the_default_calculates_only_on_the_first_open_and_on_the_button() {
        // erstes Aufklappen, nichts da: sofort
        assert_eq!(decide(&Inputs { nothing_shown: true, ..inp(false) }), Action::Send);
        // nach einer Änderung (alte Anzeige da): nie von selbst, auch nicht nach langer Zeit
        assert_eq!(decide(&Inputs { since_change: Duration::from_secs(600), ..inp(false) }), Action::Idle);
        // Knopf: immer
        assert_eq!(decide(&Inputs { force: true, ..inp(false) }), Action::Send);
        assert_eq!(decide(&Inputs { force: true, cached: Cached::Pending, ..inp(false) }), Action::Send);
        // läuft schon / liegt vor: nichts
        assert_eq!(decide(&Inputs { nothing_shown: true, cached: Cached::Pending, ..inp(false) }), Action::Idle);
        assert_eq!(decide(&Inputs { cached: Cached::Ready, ..inp(false) }), Action::Idle);
        // alt gewordenes Ergebnis wird im Standard nicht von selbst erneuert
        assert_eq!(decide(&Inputs { cached: Cached::Stale, since_change: Duration::from_secs(600), ..inp(false) }), Action::Idle);
    }

    #[test]
    fn auto_mode_waits_three_seconds_and_never_calculates_while_dragging() {
        assert_eq!(AUTO_PAUSE, Duration::from_secs(3));
        // 1 s nach der Änderung: warten, Rest der Pause
        match decide(&Inputs { since_change: Duration::from_secs(1), ..inp(true) }) {
            Action::Wait(d) => assert!(d >= Duration::from_secs(2) && d < Duration::from_millis(2100), "{d:?}"),
            other => panic!("{other:?}"),
        }
        // knapp unter 3 s: noch nicht
        assert!(matches!(decide(&Inputs { since_change: Duration::from_millis(2999), ..inp(true) }), Action::Wait(_)));
        // 3 s: rechnen
        assert_eq!(decide(&Inputs { since_change: AUTO_PAUSE, ..inp(true) }), Action::Send);
        // beim Ziehen oder Tippen nie, auch nach langer Zeit
        assert_eq!(decide(&Inputs { since_change: Duration::from_secs(60), interacting: true, ..inp(true) }), Action::Wait(POLL));
        // läuft schon: nichts doppelt
        assert_eq!(decide(&Inputs { since_change: Duration::from_secs(60), cached: Cached::Pending, ..inp(true) }), Action::Idle);
        // alt gewordenes Ergebnis wird in der Automatik nach der Pause erneuert
        assert_eq!(decide(&Inputs { since_change: AUTO_PAUSE, cached: Cached::Stale, ..inp(true) }), Action::Send);
        // Ergebnis liegt vor: nichts
        assert_eq!(decide(&Inputs { since_change: Duration::from_secs(60), cached: Cached::Ready, ..inp(true) }), Action::Idle);
    }

    #[test]
    fn the_auto_switch_is_additive_in_settings() {
        let c: lc::opts::LlamaServerCfg = serde_json::from_str("{}").unwrap();
        assert!(!c.fit_auto && c.is_default());
        assert_eq!(serde_json::to_string(&c).unwrap(), "{}", "Standard wird nicht geschrieben");
        let c: lc::opts::LlamaServerCfg = serde_json::from_str(r#"{"fit_auto":true,"fit_preview":true}"#).unwrap();
        assert!(c.fit_auto);
        let back: lc::opts::LlamaServerCfg = serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
        assert!(back.fit_auto);
    }

    #[test]
    fn the_recommendation_text_names_only_what_can_be_applied() {
        let rec = fit::Recommendation { gpu_layers: Some(30), n_cpu_moe: Some(MoeCpu::N(12)), context: None, tensor_split: Some("8,4".into()), override_hint: None };
        let t = describe(&rec, Lang::En);
        assert!(t.contains("-ngl 30") && t.contains("-ncmoe 12") && t.contains("-ts 8,4 (hint only)"), "{t}");
        assert_eq!(describe(&fit::Recommendation { n_cpu_moe: Some(MoeCpu::All), ..Default::default() }, Lang::De), "-cmoe");
    }
}
