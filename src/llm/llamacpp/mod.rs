//! Natives llama.cpp (#404): Paneldeck startet und überwacht `llama-server` selbst (ein Prozess je geladenem Modell),
//! findet GGUF-Modelle in den Ordnern des Nutzers und bietet alle wichtigen Optionen als feste Felder an.
//!
//! * `gguf` – begrenzter Leser für den Dateikopf (kein eigenes Crate),
//! * `scan` – Suche in den Modellordnern des Nutzers (Vorschläge),
//! * `opts` – Einstellungen je Server und Modell, Befehlszeile, Umgebung, Standards,
//! * `program` – wo `llama-server` liegt (eigener Pfad > Komponente > PATH), `--help`, `--list-devices`,
//! * `memory` – grobe Speicher-Schätzung (warnen, nie verhindern),
//! * `manager` – laufende Prozesse (Laden, Bereitschaft, Leerlauf, Wechsel, Absturz, Ausgabe).
//!
//! Kein egui. Die Chats sprechen mit dem laufenden Server über das OpenAI-kompatible Protokoll (`llm::openai`) auf
//! `127.0.0.1:<port>`.

pub mod gguf;
pub mod manager;
pub mod memory;
pub mod opts;
pub mod program;
pub mod scan;

use super::config::LlmServer;
use crate::state::Lang;
use manager::{Key, LaunchSpec};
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
