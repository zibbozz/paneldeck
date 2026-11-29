//! KI-Inline-Vervollständigung (#397, 3.5.0): Fill-in-the-Middle-Anfragen an die eingetragenen LLM-Server.
//!
//! Drei Endpunkte, alle ohne Datenstrom (die Antwort ist kurz, Abbruch über `cancel` geht trotzdem jederzeit):
//! - Ollama `POST /api/generate` mit `prompt` (Text vor dem Cursor) und `suffix` (Text danach); das Modell braucht die
//!   Fähigkeit `insert` (`/api/show` → `capabilities`), sonst antwortet Ollama mit 400 „does not support insert“.
//! - OpenAI-kompatibel `POST /v1/completions` mit `prompt` und `suffix` (LM Studio, vLLM, llama.cpp-Server …).
//! - llama.cpp `POST /infill` mit `input_prefix` und `input_suffix` (neben `/v1`).
//!
//! Verbindung, Host-Regel, TLS und Fehlertexte sind die der übrigen LLM-Anbindung (`http`, `net`, `error`): Paneldeck
//! spricht nur mit den Servern, die der Nutzer eingetragen hat. Kein egui – die Oberfläche (`app::editor_ui::ai_inline`)
//! ruft [`complete`] in einem eigenen Faden auf.

use super::http::{self, Method};
use super::{Endpoint, LlmError, ServerKind, Transport};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Größte Antwort, die gelesen wird (ein Vorschlag hat höchstens wenige KB).
pub const MAX_REPLY: usize = 1 << 20;
/// Temperatur der Vorschläge (niedrig: Code soll vorhersagbar sein).
pub const TEMPERATURE: f32 = 0.2;
/// Höchste Wartezeit auf die Antwort; ein Vorschlag, der länger braucht, kommt zu spät.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Welcher Endpunkt gefragt wird.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FimApi {
    /// Ollama `/api/generate` mit `suffix`.
    Ollama,
    /// OpenAI-kompatibel `/v1/completions` mit `suffix`.
    OpenAi,
    /// llama.cpp `/infill`.
    Infill,
}

impl FimApi {
    pub const ALL: [FimApi; 3] = [FimApi::Ollama, FimApi::OpenAi, FimApi::Infill];

    /// Kennung in `settings.json` (`editor.ai.api`).
    pub fn id(self) -> &'static str {
        match self {
            FimApi::Ollama => "ollama",
            FimApi::OpenAi => "openai",
            FimApi::Infill => "infill",
        }
    }

    pub fn from_id(s: &str) -> Option<FimApi> {
        FimApi::ALL.into_iter().find(|a| a.id() == s.trim().to_ascii_lowercase())
    }

    /// Pfad des Endpunkts (bei OpenAI-kompatiblen Servern neben `/v1`).
    pub fn path(self) -> &'static str {
        match self {
            FimApi::Ollama => "/api/generate",
            FimApi::OpenAi => "/v1/completions",
            FimApi::Infill => "/infill",
        }
    }

    /// Anzeige (Pfad in Klammern).
    pub fn label(self) -> &'static str {
        match self {
            FimApi::Ollama => "Ollama (/api/generate)",
            FimApi::OpenAi => "OpenAI (/v1/completions)",
            FimApi::Infill => "llama.cpp (/infill)",
        }
    }

    /// Standard je Server-Typ („Automatisch“): Ollama → `/api/generate`, OpenAI-kompatibel → `/v1/completions`, von
    /// Paneldeck gestartetes llama.cpp (#404) → `/infill` (die KI-Vervollständigung nutzt solche Server noch nicht, siehe
    /// [`managed_unsupported`]).
    pub fn for_kind(kind: ServerKind) -> FimApi {
        match kind {
            ServerKind::Ollama => FimApi::Ollama,
            ServerKind::OpenAi => FimApi::OpenAi,
            ServerKind::LlamaCpp => FimApi::Infill,
        }
    }
}

/// Server, die Paneldeck selbst startet (llama.cpp, #404), haben keine feste Adresse – die vergibt Paneldeck erst beim
/// Laden eines Modells. Die KI-Vervollständigung (#397) startet sie (noch) nicht und lehnt sie mit diesem Text ab.
pub fn managed_unsupported(kind: ServerKind, lang: crate::state::Lang) -> Option<String> {
    (kind == ServerKind::LlamaCpp).then(|| {
        lang.t(
            "Die KI-Vervollständigung nutzt noch keine llama.cpp-Server, die Paneldeck selbst startet – bitte einen Ollama- oder OpenAI-kompatiblen Server wählen.",
            "AI completion does not use llama.cpp servers started by Paneldeck yet – please choose an Ollama or OpenAI-compatible server.",
        )
        .to_string()
    })
}

/// Eine Anfrage: Text vor und nach dem Cursor (schon gekürzt), Höchstzahl Tokens der Antwort.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct FimRequest {
    pub model: String,
    pub prefix: String,
    pub suffix: String,
    pub max_tokens: u32,
    /// Kontextlänge (nur Ollama: `options.num_ctx`, sonst schneidet Ollama still den Anfang ab).
    pub num_ctx: Option<u32>,
    /// Stopp-Folgen (z. B. `"\n\n"` für „endet an einer Leerzeile“).
    pub stop: Vec<String>,
}

/// Antwort des Servers: der rohe Vorschlag und – falls genannt – die Zahl der erzeugten Tokens.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct FimReply {
    pub text: String,
    pub tokens: Option<u32>,
}

/// JSON der Anfrage je Endpunkt.
pub fn request_json(api: FimApi, r: &FimRequest) -> Value {
    // Ollama setzt die FIM-Vorlage des Modells nur mit nicht leerem `suffix` ein (sonst die Chat-Vorlage): am Dateiende
    // geht ein Zeilenumbruch mit.
    let suffix = if api == FimApi::Ollama && r.suffix.is_empty() { "\n" } else { r.suffix.as_str() };
    let mut body = match api {
        FimApi::Ollama => {
            let mut opts = json!({ "num_predict": r.max_tokens, "temperature": TEMPERATURE });
            if let Some(n) = r.num_ctx {
                opts["num_ctx"] = json!(n);
            }
            if !r.stop.is_empty() {
                opts["stop"] = json!(r.stop);
            }
            return json!({ "model": r.model, "prompt": r.prefix, "suffix": suffix, "stream": false, "options": opts });
        }
        FimApi::OpenAi => json!({ "model": r.model, "prompt": r.prefix, "suffix": suffix, "max_tokens": r.max_tokens, "temperature": TEMPERATURE, "stream": false }),
        FimApi::Infill => json!({ "input_prefix": r.prefix, "input_suffix": suffix, "n_predict": r.max_tokens, "temperature": TEMPERATURE, "stream": false, "cache_prompt": true }),
    };
    if !r.stop.is_empty() {
        body["stop"] = json!(r.stop);
    }
    body
}

/// Antwort lesen: Ollama `{"response": …, "eval_count": n}`, OpenAI `{"choices": [{"text": …}], "usage": {…}}`,
/// llama.cpp `{"content": …, "tokens_predicted": n}`. `{"error": …}` wird zu `Server`.
pub fn parse_response(api: FimApi, body: &[u8]) -> Result<FimReply, LlmError> {
    let v: Value = serde_json::from_slice(body).map_err(|e| LlmError::BadResponse(format!("{}: {e}", api.path())))?;
    // llama.cpp antwortet bei mehreren Eingaben mit einer Liste: die erste zählt.
    let v = match v {
        Value::Array(mut a) if !a.is_empty() => a.swap_remove(0),
        v => v,
    };
    if let Some(e) = v.get("error") {
        let msg = e.get("message").and_then(Value::as_str).or_else(|| e.as_str()).map(str::to_string).unwrap_or_else(|| e.to_string());
        return Err(LlmError::Server(msg));
    }
    let tokens = |x: Option<&Value>| super::as_u32(x);
    let (text, tok) = match api {
        FimApi::Ollama => (v.get("response").and_then(Value::as_str), tokens(v.get("eval_count"))),
        FimApi::OpenAi => {
            let c0 = v.get("choices").and_then(Value::as_array).and_then(|c| c.first());
            (c0.and_then(|c| c.get("text")).and_then(Value::as_str), tokens(v.get("usage").and_then(|u| u.get("completion_tokens"))))
        }
        FimApi::Infill => (v.get("content").and_then(Value::as_str), tokens(v.get("tokens_predicted"))),
    };
    let text = text.ok_or_else(|| {
        let want = match api {
            FimApi::Ollama => "response",
            FimApi::OpenAi => "choices[0].text",
            FimApi::Infill => "content",
        };
        LlmError::BadResponse(format!("{}: no \"{want}\"", api.path()))
    })?;
    Ok(FimReply { text: text.to_string(), tokens: tok })
}

/// Endpunkt für Vorschläge: Wartezeit höchstens [`REQUEST_TIMEOUT`] (die des Servers, wenn kürzer).
pub fn endpoint_for_completion(ep: &Endpoint) -> Endpoint {
    let t = ep.receive_timeout.min(REQUEST_TIMEOUT);
    ep.clone().with_receive_timeout(t)
}

/// Eine Anfrage (blockiert bis zur Antwort; `cancel` bricht jederzeit ab, dann `Cancelled`).
pub fn complete(t: &dyn Transport, ep: &Endpoint, api: FimApi, r: &FimRequest, cancel: &Arc<AtomicBool>) -> Result<FimReply, LlmError> {
    let url = ep.api_url(api.path())?;
    let body = request_json(api, r).to_string().into_bytes();
    let res = (|| {
        let mut resp = http::send_ok(t, &ep.request(Method::Post, &url, Some(&body), "application/json"), cancel)?;
        let bytes = http::read_all(resp.as_mut(), MAX_REPLY, cancel)?;
        parse_response(api, &bytes)
    })();
    if res.is_err() && cancel.load(Ordering::Relaxed) {
        return Err(LlmError::Cancelled);
    }
    res
}

/// Kleiner Prüftext für *Testen*: eine Python-Funktion mit Lücke.
pub const TEST_PREFIX: &str = "def add(a, b):\n    return ";
pub const TEST_SUFFIX: &str = "\n\n\nprint(add(1, 2))\n";

/// *Testen*: eine kurze FIM-Anfrage. `Ok` = der Server hat einen Vorschlag geliefert (auch einen leeren).
pub fn test(t: &dyn Transport, ep: &Endpoint, api: FimApi, model: &str, cancel: &Arc<AtomicBool>) -> Result<FimReply, LlmError> {
    let r = FimRequest { model: model.to_string(), prefix: TEST_PREFIX.into(), suffix: TEST_SUFFIX.into(), max_tokens: 16, num_ctx: None, stop: vec!["\n\n".into()] };
    complete(t, &endpoint_for_completion(ep), api, &r, cancel)
}

/// Kann ein Modell FIM? `Yes`/`No` sagt der Server (Ollama: Fähigkeit `insert`), `Likely` = am Namen erkannt
/// (OpenAI-kompatible Server verraten es nicht), `Unknown` = weder noch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FimMark {
    Yes,
    Likely,
    No,
    Unknown,
}

impl FimMark {
    /// Gilt als FIM-fähig (ohne Warnung wählbar)?
    pub fn capable(self) -> bool {
        matches!(self, FimMark::Yes | FimMark::Likely)
    }
}

/// Ein Modell mit FIM-Angabe des Servers (`None` = unbekannt).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FimModel {
    pub name: String,
    pub fim: Option<bool>,
}

impl FimModel {
    pub fn mark(&self) -> FimMark {
        mark(self.fim, &self.name)
    }
}

/// Markierung aus Angabe des Servers und Name.
pub fn mark(server_says: Option<bool>, name: &str) -> FimMark {
    match server_says {
        Some(true) => FimMark::Yes,
        Some(false) => FimMark::No,
        None if name_suggests_fim(name) => FimMark::Likely,
        None => FimMark::Unknown,
    }
}

/// Bekannte Code-Modelle mit FIM-Training (StarCoder, Code Llama, DeepSeek-Coder, Qwen-Coder, Codestral, CodeGemma …).
pub fn name_suggests_fim(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    ["coder", "starcoder", "codellama", "code-llama", "codegemma", "codestral", "granite-code", "stable-code", "codeqwen", "santacoder", "refact", "replit-code", "fim"].iter().any(|k| n.contains(k))
}

/// Modelle des Servers mit FIM-Angabe: Ollama über `/api/tags` und `/api/show` (`capabilities` enthält `insert`),
/// OpenAI-kompatibel nur die Namen (`/v1/models`).
pub fn models(t: &dyn Transport, ep: &Endpoint, cancel: &Arc<AtomicBool>) -> Result<Vec<FimModel>, LlmError> {
    match ep.kind {
        ServerKind::OpenAi => Ok(super::list_models(t, ep, cancel)?.into_iter().map(|m| FimModel { name: m.name, fim: None }).collect()),
        // Ohne feste Adresse (#404); die Einstellungsseite bietet solche Server gar nicht an.
        ServerKind::LlamaCpp => Ok(Vec::new()),
        ServerKind::Ollama => {
            let get = |m: Method, path: &str, body: Option<Value>| -> Result<Value, LlmError> {
                let url = ep.api_url(path)?;
                let b = body.map(|b| b.to_string().into_bytes());
                let mut r = http::send_ok(t, &ep.request(m, &url, b.as_deref(), "application/json"), cancel)?;
                let bytes = http::read_all(r.as_mut(), http::MAX_BODY, cancel)?;
                serde_json::from_slice(&bytes).map_err(|e| LlmError::BadResponse(format!("{path}: {e}")))
            };
            let tags = get(Method::Get, "/api/tags", None)?;
            let list = tags.get("models").and_then(Value::as_array).ok_or_else(|| LlmError::BadResponse("/api/tags: no \"models\"".into()))?;
            let mut out = Vec::new();
            for m in list.iter().take(super::config::MAX_LAST_MODELS) {
                let Some(name) = m.get("name").or_else(|| m.get("model")).and_then(Value::as_str) else { continue };
                if cancel.load(Ordering::Relaxed) {
                    return Err(LlmError::Cancelled);
                }
                let fim = match get(Method::Post, "/api/show", Some(json!({ "model": name }))) {
                    Ok(s) => show_insert(&s),
                    Err(LlmError::Cancelled) => return Err(LlmError::Cancelled),
                    Err(_) => None,
                };
                out.push(FimModel { name: name.to_string(), fim });
            }
            Ok(out)
        }
    }
}

/// Aus `/api/show`: `capabilities` enthält „insert“ (FIM); ohne `capabilities` (ältere Ollama-Versionen) unbekannt.
pub fn show_insert(s: &Value) -> Option<bool> {
    s.get("capabilities").and_then(Value::as_array).map(|c| c.iter().any(|x| x.as_str() == Some("insert")))
}

/// Läuft der Server auf diesem Rechner (`localhost`, 127.0.0.0/8, ::1)? Sonst zeigt der Editor einmal je Server den
/// Hinweis „Dateiinhalt geht an <Host>“. Eine unlesbare Adresse gilt als entfernt.
pub fn is_local(url: &str) -> bool {
    match super::net::parse(url) {
        Ok(u) => match u.host {
            super::net::Host::Localhost => true,
            super::net::Host::Ip(ip) => ip.is_loopback() || ip.to_canonical().is_loopback(),
            super::net::Host::Name(_) => false,
        },
        Err(_) => false,
    }
}

/// Schlüssel eines Servers für den einmaligen Hinweis: Schema, Host und Port (`http://192.168.1.5:11434`); ändert sich
/// die Adresse, kommt der Hinweis wieder. `None` bei unlesbarer Adresse.
pub fn origin(url: &str) -> Option<String> {
    super::net::parse(url).ok().map(|u| u.origin())
}

/// Host für die Anzeige im Hinweis.
pub fn host_display(url: &str) -> String {
    super::net::parse(url).map(|u| u.host_display()).unwrap_or_else(|_| url.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::super::http::fake::{Canned, Fake};
    use super::*;

    fn req() -> FimRequest {
        FimRequest { model: "qwen2.5-coder:1.5b".into(), prefix: "fn main() {\n    let x = ".into(), suffix: ";\n}\n".into(), max_tokens: 128, num_ctx: Some(4096), stop: vec!["\n\n".into()] }
    }

    fn no_cancel() -> Arc<AtomicBool> {
        Arc::new(AtomicBool::new(false))
    }

    #[test]
    fn api_ids_paths_and_defaults() {
        for a in FimApi::ALL {
            assert_eq!(FimApi::from_id(a.id()), Some(a));
            assert!(a.path().starts_with('/'));
        }
        assert_eq!(FimApi::from_id(" OpenAI "), Some(FimApi::OpenAi));
        assert_eq!(FimApi::from_id("auto"), None);
        assert_eq!(FimApi::for_kind(ServerKind::Ollama), FimApi::Ollama);
        assert_eq!(FimApi::for_kind(ServerKind::OpenAi), FimApi::OpenAi);
    }

    #[test]
    fn request_bodies_per_endpoint() {
        let r = req();
        let o = request_json(FimApi::Ollama, &r);
        assert_eq!(o["model"], "qwen2.5-coder:1.5b");
        assert_eq!(o["prompt"], "fn main() {\n    let x = ");
        assert_eq!(o["suffix"], ";\n}\n");
        assert_eq!(o["stream"], false);
        assert_eq!(o["options"]["num_predict"], 128);
        assert_eq!(o["options"]["num_ctx"], 4096);
        assert_eq!(o["options"]["stop"], json!(["\n\n"]));
        assert!(o.get("stop").is_none() && o.get("raw").is_none(), "Ollama: Stopp in options, FIM-Vorlage des Modells");
        let a = request_json(FimApi::OpenAi, &r);
        assert_eq!((a["prompt"].as_str(), a["suffix"].as_str(), a["max_tokens"].as_u64(), a["stream"].as_bool()), (Some("fn main() {\n    let x = "), Some(";\n}\n"), Some(128), Some(false)));
        assert_eq!(a["stop"], json!(["\n\n"]));
        assert!(a.get("num_ctx").is_none() && a.get("options").is_none());
        let i = request_json(FimApi::Infill, &r);
        assert_eq!((i["input_prefix"].as_str(), i["input_suffix"].as_str(), i["n_predict"].as_u64()), (Some("fn main() {\n    let x = "), Some(";\n}\n"), Some(128)));
        assert!(i.get("prompt").is_none() && i.get("model").is_none(), "llama.cpp: ein Modell je Server");
        // Ohne Stopp-Folgen fehlt das Feld; Ollama bekommt am Dateiende einen Zeilenumbruch als Suffix.
        let r2 = FimRequest { stop: vec![], suffix: String::new(), num_ctx: None, ..req() };
        let o = request_json(FimApi::Ollama, &r2);
        assert!(o["options"].get("stop").is_none() && o["options"].get("num_ctx").is_none());
        assert_eq!(o["suffix"], "\n");
        assert_eq!(request_json(FimApi::OpenAi, &r2)["suffix"], "", "nur Ollama braucht ein nicht leeres Suffix");
        assert!(request_json(FimApi::Infill, &r2).get("stop").is_none());
    }

    #[test]
    fn responses_are_parsed_per_endpoint() {
        let o = parse_response(FimApi::Ollama, br#"{"model":"m","response":"42","done":true,"eval_count":3}"#).unwrap();
        assert_eq!(o, FimReply { text: "42".into(), tokens: Some(3) });
        let a = parse_response(FimApi::OpenAi, br#"{"choices":[{"text":"a + b","index":0,"finish_reason":"stop"}],"usage":{"completion_tokens":4}}"#).unwrap();
        assert_eq!(a, FimReply { text: "a + b".into(), tokens: Some(4) });
        let i = parse_response(FimApi::Infill, br#"{"content":"x","tokens_predicted":1,"stop":true}"#).unwrap();
        assert_eq!(i, FimReply { text: "x".into(), tokens: Some(1) });
        let list = parse_response(FimApi::Infill, br#"[{"content":"first"},{"content":"second"}]"#).unwrap();
        assert_eq!(list.text, "first");
        assert_eq!(parse_response(FimApi::Ollama, br#"{"response":"","done":true}"#).unwrap(), FimReply::default(), "leer ist eine Antwort");
        // Fehler
        assert_eq!(parse_response(FimApi::Ollama, br#"{"error":"m does not support insert"}"#), Err(LlmError::Server("m does not support insert".into())));
        assert_eq!(parse_response(FimApi::OpenAi, br#"{"error":{"message":"no suffix"}}"#), Err(LlmError::Server("no suffix".into())));
        assert!(matches!(parse_response(FimApi::OpenAi, br#"{"choices":[]}"#), Err(LlmError::BadResponse(_))));
        assert!(matches!(parse_response(FimApi::Ollama, b"not json"), Err(LlmError::BadResponse(_))));
        assert!(matches!(parse_response(FimApi::Infill, br#"{"response":"wrong server"}"#), Err(LlmError::BadResponse(_))));
    }

    #[test]
    fn complete_uses_the_existing_client_and_paths() {
        let t = Fake::default()
            .with(Method::Post, "http://localhost:11434/api/generate", Canned::ok(r#"{"response":"1","done":true,"eval_count":1}"#))
            .with(Method::Post, "http://10.0.0.2:1234/v1/completions", Canned::ok(r#"{"choices":[{"text":"2"}]}"#))
            .with(Method::Post, "http://10.0.0.2:1234/infill", Canned::ok(r#"{"content":"3"}"#));
        let ol = Endpoint::new(ServerKind::Ollama, "http://localhost:11434");
        let oa = Endpoint::new(ServerKind::OpenAi, "http://10.0.0.2:1234/v1").with_key(Some("sk-1".into()));
        assert_eq!(complete(&t, &ol, FimApi::Ollama, &req(), &no_cancel()).unwrap().text, "1");
        assert_eq!(complete(&t, &oa, FimApi::OpenAi, &req(), &no_cancel()).unwrap().text, "2");
        assert_eq!(complete(&t, &oa, FimApi::Infill, &req(), &no_cancel()).unwrap().text, "3", "/infill neben /v1");
        let log = t.log();
        assert_eq!(log.len(), 3);
        assert_eq!(log[1].bearer.as_deref(), Some("sk-1"), "API-Schlüssel wie bei den Chats");
        assert_eq!(log[0].body.as_ref().unwrap()["suffix"], ";\n}\n");
        // HTTP-Fehler mit dem Text des Servers, unerlaubte Adressen gar nicht erst.
        let t = Fake::default().with(Method::Post, "http://localhost:11434/api/generate", Canned::status(400, r#"{"error":"llama3 does not support insert"}"#));
        match complete(&t, &ol, FimApi::Ollama, &req(), &no_cancel()) {
            Err(LlmError::Status { code: 400, body }) => assert!(body.contains("does not support insert")),
            r => panic!("{r:?}"),
        }
        // Eine unlesbare Adresse geht nicht hinaus.
        let bad = Endpoint::new(ServerKind::Ollama, "ftp://localhost");
        let t = Fake::default();
        assert!(matches!(complete(&t, &bad, FimApi::Ollama, &req(), &no_cancel()), Err(LlmError::BadUrl(_))));
        assert!(t.log().is_empty());
    }

    #[test]
    fn cancel_is_reported_as_cancelled() {
        let mut c = Canned::ok(r#"{"response":"long answer","done":true}"#);
        c.cancel_after = Some(1);
        let t = Fake::default().with(Method::Post, "http://localhost:11434/api/generate", c);
        let ol = Endpoint::new(ServerKind::Ollama, "http://localhost:11434");
        assert_eq!(complete(&t, &ol, FimApi::Ollama, &req(), &no_cancel()), Err(LlmError::Cancelled));
        let set = Arc::new(AtomicBool::new(true));
        let t = Fake::default().with(Method::Post, "http://localhost:11434/api/generate", Canned::ok("{}"));
        assert_eq!(complete(&t, &ol, FimApi::Ollama, &req(), &set), Err(LlmError::Cancelled));
        assert!(t.log().is_empty(), "abgebrochen vor dem Senden: nichts geht hinaus");
    }

    #[test]
    fn fim_marks_from_server_and_name() {
        assert_eq!(show_insert(&json!({"capabilities":["completion","insert"]})), Some(true));
        assert_eq!(show_insert(&json!({"capabilities":["completion","tools"]})), Some(false));
        assert_eq!(show_insert(&json!({})), None);
        assert_eq!(mark(Some(true), "x"), FimMark::Yes);
        assert_eq!(mark(Some(false), "qwen2.5-coder"), FimMark::No, "der Server geht vor dem Namen");
        assert_eq!(mark(None, "Qwen2.5-Coder-7B"), FimMark::Likely);
        assert_eq!(mark(None, "starcoder2:3b"), FimMark::Likely);
        assert_eq!(mark(None, "llama3.1:8b"), FimMark::Unknown);
        assert!(FimMark::Yes.capable() && FimMark::Likely.capable() && !FimMark::No.capable() && !FimMark::Unknown.capable());
    }

    #[test]
    fn ollama_models_with_insert_capability() {
        let t = Fake::default()
            .with(Method::Get, "http://localhost:11434/api/tags", Canned::ok(r#"{"models":[{"name":"qwen2.5-coder:1.5b"},{"name":"llama3.1:8b"},{"name":"old"}]}"#))
            .with(Method::Post, "http://localhost:11434/api/show", Canned::ok(r#"{"capabilities":["completion","insert"]}"#));
        let ol = Endpoint::new(ServerKind::Ollama, "http://localhost:11434");
        let m = models(&t, &ol, &no_cancel()).unwrap();
        assert_eq!(m.len(), 3);
        assert!(m.iter().all(|x| x.fim == Some(true)), "Attrappe antwortet für alle gleich");
        let t = Fake::default().with(Method::Get, "http://localhost:1234/v1/models", Canned::ok(r#"{"data":[{"id":"deepseek-coder-v2"},{"id":"phi-4"}]}"#));
        let oa = Endpoint::new(ServerKind::OpenAi, "http://localhost:1234/v1");
        let m = models(&t, &oa, &no_cancel()).unwrap();
        assert_eq!(m.iter().map(|x| x.mark()).collect::<Vec<_>>(), [FimMark::Likely, FimMark::Unknown]);
    }

    #[test]
    fn local_hosts_and_origins() {
        for u in ["http://localhost:11434", "http://127.0.0.1:8080/v1", "http://[::1]:1234", "https://127.0.0.2"] {
            assert!(is_local(u), "{u}");
        }
        for u in ["http://192.168.1.5:11434", "http://my-box.lan:11434", "http://10.0.0.2", "kaputt", ""] {
            assert!(!is_local(u), "{u}");
        }
        assert_eq!(origin("http://192.168.1.5:11434/v1").as_deref(), Some("http://192.168.1.5:11434"));
        assert_eq!(origin("https://box.lan/").as_deref(), Some("https://box.lan"));
        assert_eq!(origin("nope"), None);
        assert_eq!(host_display("http://[fe80::1]:11434"), "[fe80::1]");
        assert_eq!(host_display("http://gpu-box.lan:11434/v1"), "gpu-box.lan");
    }

    #[test]
    fn completion_timeout_is_short() {
        let ep = Endpoint::new(ServerKind::Ollama, "http://localhost:11434");
        assert_eq!(endpoint_for_completion(&ep).receive_timeout, REQUEST_TIMEOUT);
        let short = ep.clone().with_receive_timeout(Duration::from_secs(10));
        assert_eq!(endpoint_for_completion(&short).receive_timeout, Duration::from_secs(10));
    }

    /// Ende-zu-Ende über die echte Verbindung (WinHTTP) gegen einen FIM-Server auf 127.0.0.1, ohne Netz.
    #[cfg(windows)]
    #[test]
    fn real_transport_against_a_fake_fim_server() {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let h = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for answer in [r#"{"response":"a + b","done":true,"eval_count":3}"#, r#"{"content":"a + b","tokens_predicted":3}"#] {
                let (mut s, _) = l.accept().unwrap();
                s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                let head_end = loop {
                    let n = s.read(&mut tmp).unwrap();
                    assert!(n > 0, "client closed early");
                    buf.extend_from_slice(&tmp[..n]);
                    if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break i + 4;
                    }
                };
                let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                let len = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap())).unwrap_or(0);
                while buf.len() < head_end + len {
                    let n = s.read(&mut tmp).unwrap();
                    buf.extend_from_slice(&tmp[..n]);
                }
                let body = String::from_utf8_lossy(&buf[head_end..head_end + len]).to_string();
                s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}", answer.len()).as_bytes()).unwrap();
                seen.push((head, body));
            }
            seen
        });
        let t = super::super::system_transport();
        let ep = Endpoint::new(ServerKind::Ollama, &base);
        let r = test(t.as_ref(), &ep, FimApi::Ollama, "coder", &no_cancel()).unwrap();
        assert_eq!(r, FimReply { text: "a + b".into(), tokens: Some(3) });
        let r = complete(t.as_ref(), &ep, FimApi::Infill, &req(), &no_cancel()).unwrap();
        assert_eq!(r.text, "a + b");
        let seen = h.join().unwrap();
        assert!(seen[0].0.starts_with("POST /api/generate HTTP/1.1\r\n"), "{}", seen[0].0);
        assert!(seen[1].0.starts_with("POST /infill HTTP/1.1\r\n"), "{}", seen[1].0);
        let b: Value = serde_json::from_str(&seen[0].1).unwrap();
        assert_eq!((b["prompt"].as_str(), b["suffix"].as_str()), (Some(TEST_PREFIX), Some(TEST_SUFFIX)));
    }
}
