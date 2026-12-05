//! Speicher-Vorschau eines llama.cpp-Modells in den Einstellungen (#409): eine Zeile mit Urteil (passt / knapp / passt
//! nicht), je Gerät eine Tabelle, „Neu berechnen“, „Empfehlung übernehmen“, „Mit GPU“, die Knöpfe „Kontext auf 64K“ und
//! „N Plätze einrichten“ (sie setzen nur `-c` und `-np`; kein automatischer Neustart). Gerechnet wird im Hintergrund
//! (`fit_service`), 700 ms nach der letzten Änderung, beim Aufklappen und auf „Neu berechnen“.

use crate::llm::config::{self, LlmServer};
use crate::llm::llamacpp::fit::{self, Verdict, BIG_CTX, MIB};
use crate::llm::llamacpp::fit_service::{self, Request};
use crate::llm::llamacpp::opts::{GpuLayers, LlamaOpts};
use crate::llm::llamacpp::{self as lc, manager as lm, memory};
use crate::state::Lang;
use crate::style::{self, S1};
use eframe::egui::{self, Color32, RichText, Ui};
use std::time::{Duration, Instant};

/// Wartezeit nach der letzten Änderung, bevor gerechnet wird.
pub const DEBOUNCE: Duration = Duration::from_millis(700);
/// Höchstens so viele Plätze plant die Platz-Planung.
const PLAN_SLOTS: u32 = 4;

/// Verfolgt je Modell, was zuletzt angefragt wurde (Entprellen).
#[derive(Default)]
pub(super) struct Track {
    /// Gesehene Anfragen (Text) je Rolle (0 = Vorschau, 1 = 64K, 2 = Plätze) mit Zeitpunkt der letzten Änderung.
    seen: [Option<(String, Instant)>; 3],
    /// Zuletzt abgeschickt.
    sent: [Option<String>; 3],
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

/// Anfrage beobachten und nach der Wartezeit abschicken (oder sofort mit `force`).
fn drive(ui: &Ui, tr: &mut Track, role: usize, req: &Request, force: bool) {
    let text = format!("{req:?}");
    let now = Instant::now();
    let since = match &tr.seen[role] {
        Some((t, at)) if *t == text => *at,
        _ => {
            tr.seen[role] = Some((text.clone(), now));
            now
        }
    };
    let svc = fit_service::service();
    if force {
        tr.sent[role] = Some(text);
        svc.submit(req.clone(), true);
        ui.ctx().request_repaint_after(Duration::from_millis(200));
        return;
    }
    let waited = now.saturating_duration_since(since);
    if waited < DEBOUNCE {
        ui.ctx().request_repaint_after(DEBOUNCE - waited + Duration::from_millis(20));
        return;
    }
    let again = match svc.peek(req) {
        fit_service::Peek::None => true,
        fit_service::Peek::Pending => false,
        fit_service::Peek::Ready { stale, .. } => stale,
    };
    if again {
        tr.sent[role] = Some(text);
        svc.submit(req.clone(), false);
    }
    if matches!(svc.peek(req), fit_service::Peek::Pending) {
        ui.ctx().request_repaint_after(Duration::from_millis(250));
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
    if s.llamacpp.fit_preview {
        drive(ui, &mut track, 0, &req, force);
    }
    let own = lc::own_share(s, name);
    let state = lc::fit_state(s, o, &req, &info, ctx, own);
    let active = lm::manager().status(&lm::Key::new(&s.id, name)).is_some_and(|x| x.phase.active());
    let mut recalc = false;
    let mut try_again = false;
    ui.add_space(S1);
    ui.horizontal_wrapped(|ui| {
        match &state {
            lc::FitState::Exact { res, verdict, stale, .. } => {
                let now = fit_service::free_now(own);
                let mut line = format!("{} {ctx}): ", lang.t("Speicher (exakt, Kontext", "Memory (exact, context"));
                line.push_str(&fit::memory_line(Some(res), res.need_mib(res.uses_gpu), &now, gpu_free_mib(res), lang));
                ui.label(RichText::new(line).small().color(verdict_col(ui, *verdict)));
                if let Some(v) = verdict {
                    ui.label(RichText::new(v.label(lang)).small().strong().color(verdict_col(ui, Some(*v))));
                }
                if *stale {
                    ui.label(RichText::new(lang.t("(wird aktualisiert)", "(refreshing)")).small().color(style::dim(ui)));
                }
            }
            lc::FitState::Pending => {
                ui.spinner();
                ui.label(RichText::new(lang.t("Speicher: wird genau berechnet …", "Memory: calculating exactly …")).small().color(style::dim(ui)));
            }
            lc::FitState::Approx { approx, why } => {
                let text = match lang {
                    Lang::De => format!("Speicher (≈ Schätzung, Kontext {}): Arbeitsspeicher {}{} · frei {}", approx.ctx, memory::gb(approx.need.ram, lang), if approx.need.vram > 0 { format!(", Grafikspeicher {}", memory::gb(approx.need.vram, lang)) } else { String::new() }, approx.free.ram.map(|r| memory::gb(r, lang)).unwrap_or_else(|| "?".into())),
                    Lang::En => format!("Memory (≈ estimate, context {}): RAM {}{} · free {}", approx.ctx, memory::gb(approx.need.ram, lang), if approx.need.vram > 0 { format!(", VRAM {}", memory::gb(approx.need.vram, lang)) } else { String::new() }, approx.free.ram.map(|r| memory::gb(r, lang)).unwrap_or_else(|| "?".into())),
                };
                ui.label(RichText::new(text).small().color(verdict_col(ui, Some(approx.verdict))));
                ui.label(RichText::new(approx.verdict.label(lang)).small().strong().color(verdict_col(ui, Some(approx.verdict))));
                if let Some(u) = why {
                    ui.label(RichText::new(u.text(lang)).small().color(warn_col()));
                    if matches!(u, fit::Unavailable::Crashed { remembered: true, .. }) && ui.small_button(lang.t("Erneut versuchen", "Try again")).clicked() {
                        try_again = true;
                    }
                }
            }
        }
        if s.llamacpp.fit_preview && !matches!(state, lc::FitState::Pending) && ui.small_button(lang.t("Neu berechnen", "Recalculate")).on_hover_text(lang.t("Rechnet mit llama-fit-params neu (freier Speicher ändert sich).", "Recalculates with llama-fit-params (free memory changes).")).clicked() {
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
    if let lc::FitState::Exact { res, rec, .. } = &state {
        table(ui, lang, res, s, name);
        recommendation(ui, lang, o, rec, res, &req);
        slot_buttons(ui, lang, s, name, o, ctx_len, ctx, &req, &mut track, active, res);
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

fn recommendation(ui: &mut Ui, lang: Lang, o: &mut LlamaOpts, rec: &fit::Recommendation, res: &fit::FitResult, req: &Request) {
    let _ = req;
    if rec.applicable() {
        let mut test = o.clone();
        rec.apply(&mut test);
        let differs = test != *o;
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(format!("{} {}", lang.t("Empfehlung von llama.cpp:", "llama.cpp recommends:"), describe(rec, lang))).small().color(style::dim(ui)));
            if ui.add_enabled(differs, egui::Button::new(lang.t("Empfehlung übernehmen", "Apply recommendation")).small()).clicked() {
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
                    if ui.small_button(lang.t("Mit GPU einstellen", "Use GPU")).clicked() {
                        o.gpu_layers = GpuLayers::N(n);
                    }
                });
            }
        }
    }
}

/// Knöpfe „Kontext auf 64K“ und „N Plätze einrichten“: setzen nur `-c` und `-np`, zeigen den genauen Bedarf, kein
/// automatischer Neustart.
#[allow(clippy::too_many_arguments)]
fn slot_buttons(ui: &mut Ui, lang: Lang, s: &LlmServer, name: &str, o: &mut LlamaOpts, ctx_len: &mut Option<u32>, ctx: u32, req: &Request, track: &mut Track, active: bool, _main: &fit::FitResult) {
    let np = o.parallel.unwrap_or(1).max(1);
    let max = lc::model_max_ctx(s, name).unwrap_or(u64::MAX);
    let sc = &s.llamacpp;
    let mut note = false;
    // 64K je Platz
    let want = BIG_CTX.saturating_mul(np);
    if ctx < want && u64::from(want) <= max && want <= config::MAX_CONTEXT {
        let r64 = with_role(Request { input: req.input.clone().with_ctx(want), gpu_suggestion: false, ..req.clone() }, "64k");
        drive(ui, track, 1, &r64, false);
        ui.horizontal_wrapped(|ui| {
            if ui.small_button(lang.t("Kontext auf 64K", "Set context to 64K")).on_hover_text(lang.t("Setzt nur die Kontextlänge (64K je Platz); gilt nach einem Neustart des Modells.", "Only sets the context length (64K per slot); applies after the model is restarted.")).clicked() {
                *ctx_len = Some(want);
                note = true;
            }
            match fit_service::service().peek(&r64) {
                fit_service::Peek::Ready { res, .. } if res.exact() => {
                    let v = fit::verdict(&res, &fit_service::free_now(lc::own_share(s, name)), u64::from(sc.fit_margin()));
                    ui.label(RichText::new(format!("{} {}", lang.t("braucht", "needs"), need_text(&res, lang))).small().color(verdict_col(ui, v)));
                    if let Some(v) = v {
                        ui.label(RichText::new(v.label(lang)).small().strong().color(verdict_col(ui, Some(v))));
                    }
                }
                fit_service::Peek::Ready { res, .. } => {
                    if let Some(u) = res.unavailable() {
                        ui.label(RichText::new(u.text(lang)).small().color(warn_col()));
                    }
                }
                _ => {
                    ui.spinner();
                }
            }
        });
    }
    // Plätze zu je 64K: wie viele passen?
    let planned = PLAN_SLOTS.max(np);
    if u64::from(BIG_CTX) <= max {
        let rs = with_role(Request { input: req.input.clone().for_slots(planned), gpu_suggestion: false, ..req.clone() }, "slots");
        drive(ui, track, 2, &rs, false);
        if let fit_service::Peek::Ready { res, .. } = fit_service::service().peek(&rs) {
            if let Some(n) = fit::slots_possible(&res, planned) {
                if n >= 2 && n != np {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(match lang {
                            Lang::De => format!("Bis zu {n} Plätze zu je 64K passen."),
                            Lang::En => format!("Up to {n} slots of 64K fit."),
                        }).small().color(style::dim(ui)));
                        if ui.small_button(match lang {
                            Lang::De => format!("{n} Plätze einrichten"),
                            Lang::En => format!("Set up {n} slots"),
                        }).on_hover_text(lang.t("Setzt nur -np und den Kontext (64K je Platz); gilt nach einem Neustart des Modells.", "Only sets -np and the context (64K per slot); applies after the model is restarted.")).clicked() {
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

    /// Die Vorschau rechnet erst nach der Wartezeit (nicht bei jedem Bild) und zeigt ohne Programm die Schätzung mit Grund.
    #[test]
    fn the_panel_waits_for_the_debounce_then_asks_the_service_and_falls_back_to_the_estimate() {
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
        frame(&ctx, &s, &mut o, &mut c, &mut st);
        assert_eq!(fit_service::service().peek(&req), fit_service::Peek::None, "innerhalb der Wartezeit wird nicht gerechnet");
        std::thread::sleep(DEBOUNCE + Duration::from_millis(100));
        frame(&ctx, &s, &mut o, &mut c, &mut st);
        let t = Instant::now();
        let res = loop {
            if let fit_service::Peek::Ready { res, .. } = fit_service::service().peek(&req) {
                break res;
            }
            assert!(t.elapsed() < Duration::from_secs(20), "keine Antwort");
            std::thread::sleep(Duration::from_millis(30));
        };
        assert_eq!(res.unavailable(), Some(&fit::Unavailable::NoProgram), "{res:?}");
        let info = lc::file_info_now(&s, "m").unwrap();
        match lc::fit_state(&s, &o, &req, &info, lc::start_ctx(&s, "m"), None) {
            lc::FitState::Approx { why: Some(fit::Unavailable::NoProgram), .. } => {}
            other => panic!("{other:?}"),
        }
        frame(&ctx, &s, &mut o, &mut c, &mut st);
    }

    #[test]
    fn the_recommendation_text_names_only_what_can_be_applied() {
        let rec = fit::Recommendation { gpu_layers: Some(30), n_cpu_moe: Some(MoeCpu::N(12)), context: None, tensor_split: Some("8,4".into()), override_hint: None };
        let t = describe(&rec, Lang::En);
        assert!(t.contains("-ngl 30") && t.contains("-ncmoe 12") && t.contains("-ts 8,4 (hint only)"), "{t}");
        assert_eq!(describe(&fit::Recommendation { n_cpu_moe: Some(MoeCpu::All), ..Default::default() }, Lang::De), "-cmoe");
    }
}
