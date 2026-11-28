//! LSP-Schleife über `lsp-server` (stdio): Dokumente, Analyse nach jeder Änderung, Diagnosen (eigene + Adapter),
//! Anfragen an die Sprache bzw. den Kern. Werkzeuge des Adapters laufen in Fäden; ihre Ergebnisse kommen über einen
//! eigenen Kanal zurück.

use crate::adapter::{self, Adapter};
use crate::core::{self, Analysis, Cx, Files, Language, Options};
use crate::i18n::Lang;
use crate::text::{Doc, Encoding};
use crate::uri;
use crossbeam_channel::{select, Receiver, Sender};
use lsp_server::{Connection, ErrorCode, Message, Notification, Request, Response};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;

/// Ereignis aus einem Hilfsfaden.
pub enum Event {
    /// Diagnosen eines Werkzeugs für (Adresse, Version).
    Lint { uri: String, version: i64, tool: String, diags: Vec<core::Diag> },
    /// Fertige Antwort (z. B. Formatieren über ein Werkzeug).
    Reply(Response),
    /// Meldung ins Protokoll des Clients (`window/logMessage`).
    Log(String),
}

struct Open {
    doc: Doc,
    lang_id: String,
    an: Analysis,
}

pub struct Server {
    lang: Box<dyn Language>,
    /// Nur der Adapter (`paneldeck-ls tools`): keine eigene Analyse.
    adapter_only: bool,
    enc: Encoding,
    ui: Lang,
    opts: Options,
    files: Files,
    root: Option<PathBuf>,
    docs: HashMap<String, Open>,
    lint: HashMap<String, HashMap<String, Vec<core::Diag>>>,
    adapter: Adapter,
    tx: Sender<Event>,
}

/// Fähigkeiten für die Antwort auf `initialize`.
pub fn capabilities(lang: &dyn Language, adapter_only: bool, adapter: &Adapter, enc: Encoding) -> Value {
    let mut c = json!({
        "positionEncoding": enc.name(),
        "textDocumentSync": {"openClose": true, "change": 2, "save": {"includeText": false}},
    });
    let fmt = (!adapter_only && lang.supports_format()) || adapter.has_formatter(lang.id());
    if fmt || adapter_only && adapter.any_formatter() {
        c["documentFormattingProvider"] = json!(true);
    }
    if adapter_only {
        return c;
    }
    c["documentSymbolProvider"] = json!(true);
    c["definitionProvider"] = json!(true);
    c["referencesProvider"] = json!(true);
    c["hoverProvider"] = json!(true);
    c["renameProvider"] = json!({"prepareProvider": true});
    c["completionProvider"] = json!({"triggerCharacters": lang.triggers(), "resolveProvider": false});
    if !lang.signature_triggers().is_empty() {
        c["signatureHelpProvider"] = json!({"triggerCharacters": lang.signature_triggers(), "retriggerCharacters": [","]});
    }
    if lang.id() == "makefile" {
        c["codeLensProvider"] = json!({"resolveProvider": false});
    }
    c
}

pub fn run(lang: Box<dyn Language>, adapter_only: bool) -> Result<(), String> {
    let (conn, io) = Connection::stdio();
    let (id, params) = conn.initialize_start().map_err(|e| e.to_string())?;
    let enc = Encoding::negotiate(params.pointer("/capabilities/general/positionEncodings"));
    let init = params.get("initializationOptions").cloned().unwrap_or(Value::Null);
    let ui = init["lang"].as_str().and_then(Lang::parse).or_else(|| params["locale"].as_str().and_then(Lang::parse)).unwrap_or_else(Lang::from_env);
    let root = params["rootUri"].as_str().and_then(uri::uri_to_path).or_else(|| params.pointer("/workspaceFolders/0/uri").and_then(Value::as_str).and_then(uri::uri_to_path));
    let opts = Options::from_value(&init);
    let (tx, rx) = crossbeam_channel::unbounded::<Event>();
    let mut adapter = Adapter::from_options(&init["tools"], root.clone(), ui);
    if let Some(ms) = init["typing_pause_ms"].as_u64() {
        adapter.set_pause(ms);
    }
    let mut allowed: Vec<PathBuf> = root.iter().cloned().collect();
    if lang.id() == "autoit"
        && let Some(d) = crate::lang::autoit::install_dir(&opts)
    {
        allowed.push(d);
    }
    let result = json!({"capabilities": capabilities(lang.as_ref(), adapter_only, &adapter, enc), "serverInfo": {"name": "paneldeck-ls", "version": env!("CARGO_PKG_VERSION")}});
    conn.initialize_finish(id, result).map_err(|e| e.to_string())?;
    let mut s = Server { lang, adapter_only, enc, ui, opts, files: Files::new(allowed), root, docs: HashMap::new(), lint: HashMap::new(), adapter, tx };
    s.main_loop(&conn, &rx)?;
    drop(conn);
    io.join().map_err(|e| e.to_string())
}

impl Server {
    fn cx(&self, uri_s: &str) -> Cx<'_> {
        Cx { lang: self.ui, path: uri::uri_to_path(uri_s), root: self.root.clone(), opts: &self.opts, files: &self.files }
    }

    fn main_loop(&mut self, conn: &Connection, rx: &Receiver<Event>) -> Result<(), String> {
        loop {
            select! {
                recv(conn.receiver) -> m => {
                    let Ok(m) = m else { return Ok(()) };
                    match m {
                        Message::Request(r) => {
                            if conn.handle_shutdown(&r).map_err(|e| e.to_string())? {
                                return Ok(());
                            }
                            if let Some(resp) = self.request(r) {
                                let _ = conn.sender.send(Message::Response(resp));
                            }
                        }
                        Message::Notification(n) => {
                            if n.method == "exit" {
                                return Ok(());
                            }
                            for out in self.notification(n) {
                                let _ = conn.sender.send(out);
                            }
                        }
                        Message::Response(_) => {}
                    }
                }
                recv(rx) -> e => {
                    let Ok(e) = e else { continue };
                    match e {
                        Event::Reply(r) => { let _ = conn.sender.send(Message::Response(r)); }
                        Event::Log(t) => { let _ = conn.sender.send(Message::Notification(Notification::new("window/logMessage".into(), json!({"type": 4, "message": t})))); }
                        Event::Lint { uri, version, tool, diags } => {
                            if self.docs.get(&uri).is_some_and(|o| o.doc.version == version) {
                                self.lint.entry(uri.clone()).or_default().insert(tool, diags);
                                if let Some(m) = self.publish(&uri) { let _ = conn.sender.send(m); }
                            }
                        }
                    }
                }
            }
        }
    }

    fn analyze(&mut self, uri_s: &str) {
        if self.adapter_only {
            return;
        }
        let an = {
            let Some(o) = self.docs.get(uri_s) else { return };
            self.lang.analyze(&o.doc, &self.cx(uri_s))
        };
        if let Some(o) = self.docs.get_mut(uri_s) {
            o.an = an;
        }
    }

    fn publish(&self, uri_s: &str) -> Option<Message> {
        let o = self.docs.get(uri_s)?;
        let mut d = core::diags_json(&o.doc, &o.an.diags, &self.opts, self.enc);
        if let (Some(arr), Some(extra)) = (d.as_array_mut(), self.lint.get(uri_s)) {
            for list in extra.values() {
                let all = Options { style: true, checks: true, ..Options::default() };
                if let Value::Array(x) = core::diags_json(&o.doc, list, &all, self.enc) {
                    arr.extend(x);
                }
            }
        }
        Some(Message::Notification(Notification::new("textDocument/publishDiagnostics".into(), json!({"uri": uri_s, "version": o.doc.version, "diagnostics": d}))))
    }

    fn notification(&mut self, n: Notification) -> Vec<Message> {
        let p = &n.params;
        let uri_s = p.pointer("/textDocument/uri").and_then(Value::as_str).unwrap_or("").to_string();
        match n.method.as_str() {
            "textDocument/didOpen" => {
                let text = p["textDocument"]["text"].as_str().unwrap_or("").to_string();
                let version = p["textDocument"]["version"].as_i64().unwrap_or(0);
                let lang_id = p["textDocument"]["languageId"].as_str().unwrap_or("").to_string();
                self.docs.insert(uri_s.clone(), Open { doc: Doc::new(&uri_s, version, text), lang_id, an: Analysis::default() });
                self.analyze(&uri_s);
                self.run_tools(&uri_s, adapter::Trigger::Open);
            }
            "textDocument/didChange" => {
                let Some(o) = self.docs.get_mut(&uri_s) else { return vec![] };
                o.doc.version = p["textDocument"]["version"].as_i64().unwrap_or(o.doc.version + 1);
                for ch in p["contentChanges"].as_array().into_iter().flatten() {
                    let new = ch["text"].as_str().unwrap_or("");
                    if ch.get("range").is_some_and(|r| !r.is_null()) {
                        let s = o.doc.offset_of(&ch["range"]["start"], self.enc);
                        let e = o.doc.offset_of(&ch["range"]["end"], self.enc).max(s);
                        let mut t = std::mem::take(&mut o.doc.text);
                        t.replace_range(s..e, new);
                        o.doc.set(t);
                    } else {
                        o.doc.set(new.to_string());
                    }
                }
                self.lint.remove(&uri_s);
                self.analyze(&uri_s);
                self.run_tools(&uri_s, adapter::Trigger::Change);
            }
            "textDocument/didSave" => {
                self.run_tools(&uri_s, adapter::Trigger::Save);
                return vec![];
            }
            "textDocument/didClose" => {
                self.docs.remove(&uri_s);
                self.lint.remove(&uri_s);
                self.adapter.cancel(&uri_s);
                return vec![Message::Notification(Notification::new("textDocument/publishDiagnostics".into(), json!({"uri": uri_s, "diagnostics": []})))];
            }
            _ => return vec![],
        }
        self.publish(&uri_s).into_iter().collect()
    }

    fn run_tools(&mut self, uri_s: &str, trigger: adapter::Trigger) {
        let Some(o) = self.docs.get(uri_s) else { return };
        let Some(path) = uri::uri_to_path(uri_s) else { return };
        let lang = if self.adapter_only { o.lang_id.clone() } else { self.lang.id().to_string() };
        self.adapter.lint(&o.doc, &path, &lang, trigger, &self.tx);
    }

    fn request(&mut self, r: Request) -> Option<Response> {
        let id = r.id.clone();
        let p = &r.params;
        let uri_s = p.pointer("/textDocument/uri").and_then(Value::as_str).unwrap_or("").to_string();
        let Some(o) = self.docs.get(&uri_s) else {
            return Some(match r.method.as_str() {
                "textDocument/completion" | "textDocument/documentSymbol" | "textDocument/codeLens" | "textDocument/references" => Response::new_ok(id, json!([])),
                m if m.starts_with("textDocument/") => Response::new_ok(id, Value::Null),
                _ => Response::new_err(id, ErrorCode::MethodNotFound as i32, format!("unknown method {}", r.method)),
            });
        };
        let cx = self.cx(&uri_s);
        let enc = self.enc;
        let off = p.get("position").map(|pos| o.doc.offset_of(pos, enc)).unwrap_or(0);
        let lang = self.lang.as_ref();
        let res = match r.method.as_str() {
            "textDocument/formatting" => {
                let path = uri::uri_to_path(&uri_s);
                let lid = if self.adapter_only { o.lang_id.clone() } else { lang.id().to_string() };
                if let Some(p) = path.filter(|_| self.adapter.has_formatter(&lid)) {
                    // Werkzeug im Hilfsfaden; die Antwort kommt später.
                    self.adapter.format(id, &o.doc, &p, &lid, enc, &self.tx);
                    return None;
                }
                if self.adapter_only {
                    Value::Null
                } else {
                    match lang.format(&o.doc, &cx) {
                        Some(new) => core::text_edits(&o.doc, &new, enc),
                        None => Value::Null,
                    }
                }
            }
            _ if self.adapter_only => return Some(Response::new_err(id, ErrorCode::MethodNotFound as i32, "adapter only".into())),
            "textDocument/documentSymbol" => core::symbols_json(&o.doc, &o.an.symbols, enc),
            "textDocument/definition" => core::definition(lang, &o.doc, &o.an, off, &cx, enc),
            "textDocument/references" => core::references(lang, &o.doc, &o.an, off, p.pointer("/context/includeDeclaration").and_then(Value::as_bool).unwrap_or(true), &cx, enc),
            "textDocument/prepareRename" => core::prepare_rename(&o.doc, &o.an, off, enc),
            "textDocument/rename" => match core::rename(lang, &o.doc, &o.an, off, p["newName"].as_str().unwrap_or(""), enc) {
                Ok(v) => v,
                Err(e) => return Some(Response::new_err(id, ErrorCode::InvalidParams as i32, e)),
            },
            "textDocument/completion" => json!({"isIncomplete": false, "items": core::items_json(&core::completion(lang, &o.doc, &o.an, off, &cx))}),
            "textDocument/hover" => match lang.hover(&o.doc, off, &o.an, &cx).or_else(|| o.an.occ_at(off).and_then(|oc| o.an.def_detail.get(&oc.key).cloned())) {
                Some(md) => json!({"contents": {"kind": "markdown", "value": md}}),
                None => Value::Null,
            },
            "textDocument/signatureHelp" => lang.signature(&o.doc, off, &cx).unwrap_or(Value::Null),
            "textDocument/codeLens" => Value::Array(lang.lenses(&o.doc, &o.an, &cx).into_iter().map(|(sp, title, cmd, args)| json!({"range": o.doc.range_json(sp, enc), "command": {"title": title, "command": cmd, "arguments": args}})).collect()),
            _ => return Some(Response::new_err(id, ErrorCode::MethodNotFound as i32, format!("unknown method {}", r.method))),
        };
        Some(Response::new_ok(id, res))
    }
}
