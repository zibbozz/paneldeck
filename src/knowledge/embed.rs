//! Einbettungsmodell der Wissensdatenbank (Entscheidungen 10–12): ein lokaler Server aus *Einstellungen → Modelle* –
//! Ollama, OpenAI-kompatibel (eigenes Netz) oder eine **eigene** Instanz von `llama-server` mit `--embedding` für eine
//! GGUF-Datei, die der Nutzer wählt. Diese Instanz zählt gegen „Höchstens geladen“ ihres llama.cpp-Servers und durch die
//! Speicher-Prüfung (#409) und erscheint als eigener Eintrag in der Prozessliste (`llama.cpp: embedding: <name>`).

use super::settings::EmbeddingCfg;
use crate::llm::config::LlmServer;
use crate::llm::llamacpp::manager::{self as lm, Key, LaunchSpec, Why};
use crate::llm::llamacpp::opts::LlamaOpts;
use crate::llm::{Endpoint, ServerKind};
use crate::state::Lang;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

/// Vorsilbe des Modellnamens der eigenen Instanz (Prozessliste: `llama.cpp: embedding: bge-m3`).
pub const LLAMA_PREFIX: &str = "embedding: ";
/// Kontext und Stapelgröße der Instanz (Abschnitte haben höchstens ~2000 geschätzte Tokens).
pub const LLAMA_CTX: u32 = 8192;
/// Leerlauf der Instanz, danach wird sie entladen.
pub const LLAMA_IDLE: Duration = Duration::from_secs(10 * 60);

/// Wohin die Texte gehen.
#[derive(Clone, Debug)]
pub enum Target {
    Http { endpoint: Endpoint, model: String },
    Llama { spec: LaunchSpec },
}

/// Ist das der Schlüssel einer Einbettungs-Instanz (die App lässt sie beim Abgleich mit den Einstellungen stehen)?
pub fn is_embedding_key(k: &Key) -> bool {
    k.model.starts_with(LLAMA_PREFIX)
}

/// Startangaben der eigenen Instanz.
pub fn llama_spec(server: &LlmServer, file: &str) -> LaunchSpec {
    let stem = std::path::Path::new(file).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "model".into());
    let mut opts = LlamaOpts::with_file(file);
    opts.embedding = true;
    opts.batch = Some(LLAMA_CTX);
    opts.ubatch = Some(LLAMA_CTX);
    let sc = &server.llamacpp;
    LaunchSpec {
        key: Key::new(&server.id, &format!("{LLAMA_PREFIX}{stem}")),
        program: sc.program.clone(),
        opts,
        ctx: LLAMA_CTX,
        api_key: None,
        max_loaded: sc.max_loaded(),
        idle: Some(LLAMA_IDLE),
        fit_margin_mib: sc.fit_margin(),
        fit_preview: sc.fit_preview,
    }
}

/// Ziel aus den Einstellungen. Fehlertext in `lang`.
pub fn resolve(cfg: &EmbeddingCfg, servers: &[LlmServer], lang: Lang) -> Result<Target, String> {
    let Some(s) = servers.iter().find(|s| s.id == cfg.server) else {
        return Err(lang.t("Der Server des Einbettungsmodells ist nicht mehr eingerichtet (Einstellungen → Modelle → Wissensdatenbank).", "The server of the embedding model is no longer set up (Settings → Models → Knowledge base).").into());
    };
    if s.kind == ServerKind::LlamaCpp {
        if cfg.file.is_empty() {
            return Err(lang.t("Für llama.cpp fehlt die GGUF-Datei des Einbettungsmodells.", "The GGUF file of the embedding model is missing for llama.cpp.").into());
        }
        return Ok(Target::Llama { spec: llama_spec(s, &cfg.file) });
    }
    Ok(Target::Http { endpoint: s.endpoint(lang)?.with_receive_timeout(Duration::from_secs(120)), model: cfg.model.clone() })
}

/// Vektoren für `texts` (in Stapeln). Für llama.cpp wird die Instanz bei Bedarf geladen und während der Anfrage als
/// „antwortet“ gehalten.
pub fn embed(target: &Target, texts: &[String], cancel: &Arc<AtomicBool>, lang: Lang) -> Result<Vec<Vec<f32>>, String> {
    let t = crate::llm::system_transport();
    let (ep, model, _guard) = match target {
        Target::Http { endpoint, model } => (endpoint.clone(), model.clone(), None),
        Target::Llama { spec } => {
            let m = lm::manager();
            m.request(spec.clone(), Why::Chat, false);
            let ready = match m.wait_ready(&spec.key, cancel, lang) {
                Ok(r) => r,
                Err(lm::WaitError::Cancelled) => return Err("cancelled".into()),
                Err(lm::WaitError::Failed(e)) => return Err(e),
                Err(lm::WaitError::Memory(n)) => return Err(n.text(lang)),
            };
            let guard = m.begin_use(&spec.key);
            let ep = Endpoint::new(ServerKind::LlamaCpp, &format!("http://127.0.0.1:{}", ready.port)).with_key(ready.api_key.clone()).with_receive_timeout(Duration::from_secs(120));
            (ep, String::new(), Some(guard))
        }
    };
    let mut out = Vec::with_capacity(texts.len());
    for batch in texts.chunks(crate::llm::embed::MAX_BATCH) {
        let v = crate::llm::embed::embed(t.as_ref(), &ep, &model, batch, cancel).map_err(|e| e.text(lang))?;
        out.extend(v);
    }
    Ok(out)
}
