//! Natives llama.cpp (#404): Paneldeck startet und überwacht `llama-server` selbst (ein Prozess je geladenem Modell),
//! findet GGUF-Modelle in den Ordnern des Nutzers und bietet alle wichtigen Optionen als feste Felder an.
//!
//! * `gguf` – begrenzter Leser für den Dateikopf (kein eigenes Crate),
//! * `scan` – Suche in den Modellordnern des Nutzers (Vorschläge),
//! * `opts` – Einstellungen je Server und Modell, Befehlszeile, Umgebung, Standards,
//! * `program` – wo `llama-server` liegt (eigener Pfad > Komponente > PATH), `--help`, `--list-devices`,
//! * `memory` – grobe Speicher-Schätzung (warnen, nie verhindern),
//! * `fit` / `fit_service` – exakte Speicher-Vorschau mit `llama-fit-params` (#409): Argumente, Ausgabe, Urteil,
//!   Empfehlung; Hintergrundfaden, Zwischenspeicher, Absturz-Erinnerung,
//! * `manager` – laufende Prozesse (Laden, Bereitschaft, Leerlauf, Wechsel, Absturz, Ausgabe).
//!
//! Kein egui. Die Chats sprechen mit dem laufenden Server über das OpenAI-kompatible Protokoll (`llm::openai`) auf
//! `127.0.0.1:<port>`.

pub mod fit;
pub mod fit_service;
pub mod gguf;
pub mod manager;
pub mod memory;
pub mod opts;
pub mod program;
pub mod scan;

use super::config::LlmServer;
use crate::state::Lang;
use manager::{Key, LaunchSpec};
use opts::LlamaOpts;
use std::time::Duration;

/// Startangaben eines eingerichteten Modells aus den Einstellungen (Schlüssel wird entschlüsselt).
pub fn spec_for(server: &LlmServer, model: &str, lang: Lang) -> Result<LaunchSpec, String> {
    let cfg = server.model_cfg(model);
    let Some(mut o) = cfg.llamacpp.clone().filter(|o| !o.file.is_empty()) else {
        return Err(match lang {
            Lang::De => format!("Für das Modell „{model}“ ist keine GGUF-Datei eingetragen (Einstellungen → Modelle → Server & Modelle)."),
            Lang::En => format!("No GGUF file is set for the model “{model}” (Settings → Models → Servers & models)."),
        });
    };
    let api_key = if o.api_key.is_empty() {
        None
    } else {
        Some(super::secret::unprotect(&o.api_key).map_err(|e| format!("{} ({})", lang.t("Der API-Schlüssel des llama.cpp-Servers ließ sich nicht entschlüsseln – bitte neu eingeben.", "The API key of the llama.cpp server could not be decrypted – please enter it again."), e.text(lang)))?)
    };
    let sc = &server.llamacpp;
    // #482: Variante „wie der Server“ = Build-Wahl des Servers (Standard CPU); der Start bekommt die wirksame Variante.
    o.backend = o.backend.effective(sc.build);
    Ok(LaunchSpec {
        key: Key::new(&server.id, model),
        program: sc.program.clone(),
        ctx: start_ctx(server, model),
        idle: idle_of(server, &o),
        opts: o,
        api_key,
        max_loaded: sc.max_loaded(),
        fit_margin_mib: sc.fit_margin(),
        fit_preview: sc.fit_preview,
    })
}

/// Wirksamer Leerlauf eines Modells: eigener Wert, sonst der des Servers; 0 = nie (`None`).
pub fn idle_of(server: &LlmServer, o: &opts::LlamaOpts) -> Option<Duration> {
    let idle = o.idle_minutes.unwrap_or_else(|| server.llamacpp.idle_minutes());
    (idle > 0).then(|| Duration::from_secs(u64::from(idle) * 60))
}

/// Sagt die Fehlermeldung des Servers, dass die Chat-Vorlage des Modells Jinja braucht? llama-server ohne `--jinja`
/// meldet bei Vorlagen, die er nur mit der Jinja-Engine auswerten kann (z. B. Gemma 4), HTTP 500 „this custom template
/// is not supported, try using --jinja“. Erkannt wird `--jinja` oder „jinja“ zusammen mit „template“ (Groß- und
/// Kleinschreibung egal), damit auch abgewandelte Meldungen späterer Versionen passen.
pub fn error_needs_jinja(err: &str) -> bool {
    let e = err.to_lowercase();
    e.contains("--jinja") || (e.contains("jinja") && e.contains("template"))
}

/// Kontext, mit dem das Modell startet (`-c`): eigene Angabe, sonst 32K – höchstens so viel, wie das Modell kann.
pub fn start_ctx(server: &LlmServer, model: &str) -> u32 {
    opts::start_ctx(server.user_context(model), model_max_ctx(server, model))
}

/// Trainierte Kontextlänge des Modells (aus dem GGUF bzw. dem beim Hinzufügen gemerkten Wert).
pub fn model_max_ctx(server: &LlmServer, model: &str) -> Option<u64> {
    server.info(model).and_then(|i| i.context_length).map(u64::from).or_else(|| file_info(server, model).and_then(|i| i.context_length))
}

/// GGUF-Kopf der Datei eines Modells (zwischengespeichert).
pub fn file_info(server: &LlmServer, model: &str) -> Option<gguf::GgufInfo> {
    let f = server.model_cfg(model).llamacpp.map(|o| o.file).filter(|f| !f.is_empty())?;
    scan::header(std::path::Path::new(&f)).ok()
}

/// Wie [`file_info`], ohne auf die Platte zu warten (Oberfläche, MCP): `None`, solange der Kopf im Hintergrund gelesen
/// wird.
pub fn file_info_now(server: &LlmServer, model: &str) -> Option<gguf::GgufInfo> {
    let f = server.model_cfg(model).llamacpp.map(|o| o.file).filter(|f| !f.is_empty())?;
    scan::header_now(std::path::Path::new(&f)).and_then(Result::ok)
}

/// Anfrage für die genaue Speicher-Vorschau eines Modells (`None` ohne Datei).
pub fn fit_request(server: &LlmServer, model: &str) -> Option<fit_service::Request> {
    let o = server.model_cfg(model).llamacpp.filter(|o| !o.file.is_empty())?;
    Some(fit_request_for(server, model, &o, start_ctx(server, model)))
}

/// Wie [`fit_request`] mit Feldern, die noch nicht gespeichert sind (Einstellungsseite) und gegebenem Kontext.
pub fn fit_request_for(server: &LlmServer, model: &str, o: &LlamaOpts, ctx: u32) -> fit_service::Request {
    let sc = &server.llamacpp;
    // #482: wie beim Start (`spec_for`) mit der wirksamen Variante – „wie der Server“ folgt der Build-Wahl.
    let mut o = o.clone();
    o.backend = o.backend.effective(sc.build);
    let o = &o;
    fit_service::Request {
        key: Key::new(&server.id, model),
        program: sc.program.clone(),
        backend: o.backend,
        force_cpu: false,
        input: fit::FitInput::from_opts(o, ctx, sc.fit_margin(), false),
        gpu_suggestion: true,
    }
}

/// Grobe Schätzung (≈) für ein Modell mit seinen Startfeldern: Bedarf, freier Speicher und Urteil mit denselben
/// Schwellen wie die genaue Vorschau.
#[derive(Clone, Copy, Debug)]
pub struct Approx {
    pub need: memory::Need,
    pub free: memory::Free,
    pub verdict: fit::Verdict,
    pub ctx: u32,
}

pub fn approx_for(server: &LlmServer, model: &str, ctx: Option<u32>) -> Option<Approx> {
    let o = server.model_cfg(model).llamacpp.filter(|o| !o.file.is_empty())?;
    let info = file_info_now(server, model)?;
    Some(approx_with(server, &o, &info, ctx.unwrap_or_else(|| start_ctx(server, model))))
}

/// Grobe Schätzung für gegebene Felder und Kontext.
pub fn approx_with(server: &LlmServer, o: &LlamaOpts, info: &gguf::GgufInfo, ctx: u32) -> Approx {
    let size = manager::model_bytes(o);
    let (off, kv_gpu) = manager::offload_of(o, info, o.backend == opts::Backend::Cpu);
    let need = memory::estimate(size, memory::kv_bytes(info, ctx, o.cache_type_k.as_deref(), o.cache_type_v.as_deref()), off, kv_gpu);
    let free = memory::Free { ram: memory::free_ram(), vram: None };
    let verdict = fit::verdict_approx(&memory::Need { ram: need.ram, vram: 0 }, &free, memory::total_ram(), u64::from(server.llamacpp.fit_margin()));
    Approx { need, free, verdict, ctx }
}

/// Was die Vorschau zeigt (ohne etwas anzustoßen).
#[derive(Clone, Debug)]
pub enum FitState {
    /// Genaue Berechnung ausgeschaltet oder nicht möglich: grobe Schätzung (≈); `why` nennt den Grund.
    Approx { approx: Approx, why: Option<fit::Unavailable> },
    Pending,
    Exact { res: Box<fit::FitResult>, verdict: Option<fit::Verdict>, rec: fit::Recommendation, age: Duration, stale: bool },
}

/// Stand der Vorschau für die Felder `o` und den Kontext `ctx` (liest nur den Zwischenspeicher).
pub fn fit_state(server: &LlmServer, o: &LlamaOpts, req: &fit_service::Request, info: &gguf::GgufInfo, ctx: u32, own: Option<memory::Need>) -> FitState {
    let approx = |why: Option<fit::Unavailable>| FitState::Approx { approx: approx_with(server, o, info, ctx), why };
    if !server.llamacpp.fit_preview {
        return approx(None);
    }
    match fit_service::service().peek(req) {
        fit_service::Peek::None | fit_service::Peek::Pending => FitState::Pending,
        fit_service::Peek::Ready { res, age, stale } => match res.unavailable().cloned() {
            Some(u) => approx(Some(u)),
            None => {
                let v = fit::verdict(&res, &fit_service::free_now(own), u64::from(server.llamacpp.fit_margin()));
                let rec = fit::recommend(&req.input, &res, Some(info));
                FitState::Exact { res: Box::new(res), verdict: v, rec, age, stale }
            }
        },
    }
}

/// Der eigene Anteil eines geladenen Modells am belegten Speicher (aus seiner genauen Berechnung beim Start).
pub fn own_share(server: &LlmServer, model: &str) -> Option<memory::Need> {
    manager::manager().status(&Key::new(&server.id, model)).filter(|s| s.phase.active()).and_then(|s| s.fit_need)
}

/// Andere geladene Modelle von Paneldeck (Anzahl, belegter Speicher in Bytes soweit bekannt) für die Zeile der Vorschau.
pub fn others_loaded(server: &LlmServer, model: &str) -> (usize, u64) {
    let me = Key::new(&server.id, model);
    let list: Vec<manager::Status> = manager::manager().snapshot().into_iter().filter(|s| s.key != me && matches!(s.phase, manager::Phase::Ready | manager::Phase::Loading)).collect();
    (list.len(), list.iter().filter_map(|s| s.fit_need).map(|n| n.total()).sum())
}

/// `list_models.fit` und die Vorschau (ohne zu warten): genaue Berechnung, wenn eine vorliegt, sonst grob (≈).
/// Stößt die Berechnung im Hintergrund an, wenn noch keine da ist.
pub fn fit_summary(server: &LlmServer, model: &str) -> fit::Summary {
    let Some(req) = fit_request(server, model) else { return fit::Summary::unavailable() };
    let path = std::path::Path::new(&req.input.file);
    // Datei fehlt: nichts zu rechnen; Kopf wird noch gelesen: gleich fertig. Ist der Kopf unlesbar, rechnet
    // llama-fit-params trotzdem (und meldet den Fehler selbst); nur die grobe Schätzung und die Empfehlung brauchen ihn.
    let head = scan::header_now(path);
    if head.is_none() {
        return if path.is_file() { fit::Summary::pending() } else { fit::Summary::unavailable() };
    }
    let info = head.and_then(Result::ok);
    let margin = u64::from(server.llamacpp.fit_margin());
    let approx = |reason: Option<&'static str>| match (&info, server.model_cfg(model).llamacpp) {
        (Some(i), Some(o)) => {
            let a = approx_with(server, &o, i, start_ctx(server, model));
            fit::Summary::approx(Some(a.verdict), &a.need, reason)
        }
        _ => fit::Summary { reason, ..fit::Summary::unavailable() },
    };
    if !server.llamacpp.fit_preview {
        return approx(Some("disabled"));
    }
    let svc = fit_service::service();
    match svc.peek(&req) {
        fit_service::Peek::Ready { res, stale, .. } => {
            if stale {
                svc.submit(req.clone(), false);
            }
            match res.unavailable() {
                Some(u) => approx(Some(u.code())),
                None => {
                    let v = fit::verdict(&res, &fit_service::free_now(own_share(server, model)), margin);
                    fit::Summary::exact(&res, v, fit::recommend(&req.input, &res, info.as_ref()))
                }
            }
        }
        fit_service::Peek::Pending => fit::Summary::pending(),
        fit_service::Peek::None => {
            svc.submit(req, false);
            fit::Summary::pending()
        }
    }
}

/// Kurze Zeile eines Modells: „8B · Q4_K_M · 4,9 GB · max. 128K · Bilder“.
pub fn short_line(info: Option<&gguf::GgufInfo>, file: &str, size: u64, mmproj: bool, lang: Lang) -> String {
    let name = std::path::Path::new(file).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let mut parts: Vec<String> = Vec::new();
    if let Some(s) = info.and_then(|i| i.size_label.clone()).or_else(|| gguf::size_from_name(&name)) {
        parts.push(s);
    }
    if let Some(q) = info.and_then(|i| i.quant().map(str::to_string)).or_else(|| gguf::quant_from_name(&name)) {
        parts.push(q);
    }
    if size > 0 {
        parts.push(memory::gb(size, lang));
    }
    if let Some(c) = info.and_then(|i| i.context_length) {
        let c = u32::try_from(c).unwrap_or(u32::MAX);
        let short = super::config::context_short(c).unwrap_or_else(|| c.to_string());
        parts.push(format!("{} {short}", lang.t("max.", "max.")));
    }
    if mmproj {
        parts.push(lang.t("Bilder", "images").into());
    }
    parts.join(" · ")
}

#[cfg(test)]
pub(crate) mod tests;
