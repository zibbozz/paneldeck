//! Einbettungen (#458): Vektoren für Texte von einem lokalen Server – Ollama (`/api/embed`) oder OpenAI-kompatibel
//! (`/v1/embeddings`, auch `llama-server --embedding`). Gleiche Transportregeln wie die Chats (nur erlaubte Hosts, kein
//! Proxy, Größengrenzen).

use super::{http, Endpoint, LlmError, ServerKind, Transport};
use serde_json::{json, Value};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

/// Größte Antwort (Vektoren als JSON-Zahlen).
const MAX_ANSWER: usize = 64 << 20;
/// Höchstens so viele Texte je Anfrage.
pub const MAX_BATCH: usize = 32;

/// Rumpf der Anfrage.
pub fn request_json(kind: ServerKind, model: &str, inputs: &[String]) -> Value {
    match kind {
        ServerKind::Ollama => json!({"model": model, "input": inputs, "truncate": true}),
        ServerKind::OpenAi | ServerKind::LlamaCpp => {
            if model.is_empty() {
                json!({"input": inputs, "encoding_format": "float"})
            } else {
                json!({"model": model, "input": inputs, "encoding_format": "float"})
            }
        }
    }
}

/// Vektoren aus der Antwort (in der Reihenfolge der Eingaben). Prüft Anzahl, gleiche Länge und endliche Werte.
pub fn parse_answer(kind: ServerKind, v: &Value, expect: usize) -> Result<Vec<Vec<f32>>, LlmError> {
    let bad = |m: &str| LlmError::BadResponse(m.to_string());
    let to_vec = |a: &Value| -> Option<Vec<f32>> { a.as_array()?.iter().map(|x| x.as_f64().map(|f| f as f32).filter(|f| f.is_finite())).collect() };
    let mut out: Vec<Vec<f32>> = match kind {
        ServerKind::Ollama => v.get("embeddings").and_then(Value::as_array).ok_or_else(|| bad("no embeddings in the answer"))?.iter().map(to_vec).collect::<Option<_>>().ok_or_else(|| bad("unreadable embedding"))?,
        ServerKind::OpenAi | ServerKind::LlamaCpp => {
            let data = v.get("data").and_then(Value::as_array).ok_or_else(|| bad("no data in the answer"))?;
            let mut items: Vec<(usize, Vec<f32>)> = Vec::with_capacity(data.len());
            for (i, d) in data.iter().enumerate() {
                let idx = d.get("index").and_then(Value::as_u64).map(|n| n as usize).unwrap_or(i);
                // llama-server ohne Pooling liefert je Token einen Vektor (Liste von Listen) – dann den Mittelwert.
                let e = d.get("embedding").ok_or_else(|| bad("no embedding"))?;
                let vecs = match e.as_array().and_then(|a| a.first()) {
                    Some(Value::Array(_)) => {
                        let rows: Vec<Vec<f32>> = e.as_array().unwrap_or(&Vec::new()).iter().map(to_vec).collect::<Option<_>>().ok_or_else(|| bad("unreadable embedding"))?;
                        mean(&rows).ok_or_else(|| bad("empty embedding"))?
                    }
                    _ => to_vec(e).ok_or_else(|| bad("unreadable embedding"))?,
                };
                items.push((idx, vecs));
            }
            items.sort_by_key(|(i, _)| *i);
            items.into_iter().map(|(_, v)| v).collect()
        }
    };
    if out.len() != expect {
        return Err(bad("wrong number of embeddings"));
    }
    let dims = out.first().map(Vec::len).unwrap_or(0);
    if dims == 0 || out.iter().any(|v| v.len() != dims) {
        return Err(bad("embeddings of different length"));
    }
    out.shrink_to_fit();
    Ok(out)
}

fn mean(rows: &[Vec<f32>]) -> Option<Vec<f32>> {
    let n = rows.first()?.len();
    if n == 0 || rows.iter().any(|r| r.len() != n) {
        return None;
    }
    let mut m = vec![0f32; n];
    for r in rows {
        for (a, b) in m.iter_mut().zip(r) {
            *a += b;
        }
    }
    let k = rows.len() as f32;
    m.iter_mut().for_each(|x| *x /= k);
    Some(m)
}

/// Vektoren für `inputs` (höchstens [`MAX_BATCH`] je Aufruf).
pub fn embed(t: &dyn Transport, ep: &Endpoint, model: &str, inputs: &[String], cancel: &Arc<AtomicBool>) -> Result<Vec<Vec<f32>>, LlmError> {
    if inputs.is_empty() {
        return Ok(Vec::new());
    }
    let path = match ep.kind {
        ServerKind::Ollama => "/api/embed",
        ServerKind::OpenAi | ServerKind::LlamaCpp => "/v1/embeddings",
    };
    let url = ep.api_url(path)?;
    let body = request_json(ep.kind, model, inputs).to_string().into_bytes();
    let mut r = http::send_ok(t, &ep.request(http::Method::Post, &url, Some(&body), "application/json"), cancel)?;
    let bytes = http::read_all(r.as_mut(), MAX_ANSWER, cancel)?;
    let v: Value = serde_json::from_slice(&bytes).map_err(|e| LlmError::BadResponse(format!("embeddings: {e}")))?;
    parse_answer(ep.kind, &v, inputs.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_follow_the_protocol() {
        let i = vec!["a".to_string(), "b".to_string()];
        assert_eq!(request_json(ServerKind::Ollama, "bge-m3", &i), json!({"model": "bge-m3", "input": ["a", "b"], "truncate": true}));
        assert_eq!(request_json(ServerKind::LlamaCpp, "", &i), json!({"input": ["a", "b"], "encoding_format": "float"}));
        assert_eq!(request_json(ServerKind::OpenAi, "m", &i)["model"], "m");
    }

    #[test]
    fn answers_are_checked_and_ordered() {
        let o = json!({"embeddings": [[1.0, 0.0], [0.0, 1.0]]});
        assert_eq!(parse_answer(ServerKind::Ollama, &o, 2).unwrap(), vec![vec![1.0, 0.0], vec![0.0, 1.0]]);
        assert!(parse_answer(ServerKind::Ollama, &o, 3).is_err());
        let a = json!({"data": [{"index": 1, "embedding": [0.0, 2.0]}, {"index": 0, "embedding": [3.0, 0.0]}]});
        assert_eq!(parse_answer(ServerKind::OpenAi, &a, 2).unwrap(), vec![vec![3.0, 0.0], vec![0.0, 2.0]]);
        // Je Token ein Vektor (llama-server ohne Pooling): Mittelwert.
        let t = json!({"data": [{"embedding": [[1.0, 1.0], [3.0, 3.0]]}]});
        assert_eq!(parse_answer(ServerKind::LlamaCpp, &t, 1).unwrap(), vec![vec![2.0, 2.0]]);
        assert!(parse_answer(ServerKind::OpenAi, &json!({"data": [{"embedding": [1.0]}, {"embedding": [1.0, 2.0]}]}), 2).is_err());
        assert!(parse_answer(ServerKind::OpenAi, &json!({"data": [{"embedding": ["x"]}]}), 1).is_err());
    }
}
