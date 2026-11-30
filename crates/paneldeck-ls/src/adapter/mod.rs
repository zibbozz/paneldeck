//! Adapter für externe Formatierer und Linter (#368): führt Werkzeuge aus (stdin oder Datei, Temp-Datei im selben
//! Ordner für ungespeicherte Änderungen), wertet ihre Ausgabe aus ([`parse`]) und liefert Diagnosen bzw. formatierten
//! Text (der Kern macht daraus minimale Änderungen).
//!
//! Regeln: nur Werkzeuge, die Paneldeck in `initializationOptions.tools` übergibt (Standard: keine – Linter und
//! Stilwerkzeuge sind aus, und Smart läuft nur in vertrauenswürdigen Ordnern); Programme nur mit absolutem Pfad, nie aus
//! dem Projektordner aufgelöst; `.cmd`/`.bat` über `cmd.exe /d /s /c` mit gequotetem Pfad, Argumente mit Sonderzeichen
//! von cmd werden abgelehnt (BatBadBut); jeder Lauf in einem eigenen Job Object (Abbruch beendet den ganzen Baum), ohne
//! Fenster; teure Analysen nur beim Speichern (Zeitgrenze 120 s), schnelle nach einer Tipp-Pause (Zeitgrenze 30 s); ein
//! neuerer Stand bricht den laufenden Lauf ab.

pub mod parse;
pub mod presets;
mod run;

use crate::core::{Diag, Severity};
use crate::i18n::Lang;
use crate::server::Event;
use crate::text::{Doc, Encoding};
use crossbeam_channel::Sender;
use lsp_server::{RequestId, Response};
use parse::Columns;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trigger {
    Open,
    Change,
    Save,
}

/// Ausgabeformat eines Werkzeugs.
#[derive(Clone, Debug, PartialEq)]
pub enum Output {
    Sarif,
    Json(&'static str),
    Checkstyle,
    Rdjson,
    Regex(&'static str),
    /// Eigener regulärer Ausdruck (eigene Werkzeug-Definition).
    OwnRegex(String),
    /// Formatierter Text auf stdout.
    Text,
    /// Werkzeug ändert die Datei: Ergebnis = Inhalt der (Temp-)Datei danach.
    FileText,
}

/// Ein Werkzeug, wie Paneldeck es übergibt (bereits geprüft und eingeschaltet).
#[derive(Clone, Debug)]
pub struct ToolCfg {
    pub name: String,
    pub formatter: bool,
    pub languages: Vec<String>,
    /// Programm (absolut) und Argumente vor denen der Vorgabe (z. B. das Skript für node.exe).
    pub program: PathBuf,
    pub prefix: Vec<String>,
    pub args: Vec<String>,
    pub stdin: bool,
    pub output: Output,
    pub columns: Columns,
    pub on_save: bool,
    pub exit_ok: Vec<i32>,
    pub config: Option<(Option<String>, String)>,
    pub timeout: Duration,
}

pub const TIMEOUT_SAVE: Duration = Duration::from_secs(120);
pub const TIMEOUT_FAST: Duration = Duration::from_secs(30);

fn strings(v: &Value) -> Vec<String> {
    v.as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).take(64).collect()).unwrap_or_default()
}

impl ToolCfg {
    /// Aus einem Eintrag von `tools`: `{name, preset?, program, prefix?, config?, languages?}` für Paket-Werkzeuge bzw.
    /// `{name, kind, program, args, languages, output, regex?, stdin, columns?, on_save?}` für eigene Definitionen.
    pub fn from_value(v: &Value) -> Result<ToolCfg, String> {
        let name = v["name"].as_str().filter(|n| !n.is_empty() && n.len() <= 64).ok_or("tool without name")?.to_string();
        let program = PathBuf::from(v["program"].as_str().ok_or("tool without program")?);
        if !program.is_absolute() {
            return Err(format!("{name}: program must be an absolute path"));
        }
        let prefix = strings(&v["prefix"]);
        let config = v["config"].as_str().map(|c| (None, c.to_string()));
        if let Some(pn) = v["preset"].as_str() {
            let p = presets::get(pn).ok_or_else(|| format!("{name}: unknown preset {pn}"))?;
            let langs = strings(&v["languages"]);
            return Ok(ToolCfg {
                name,
                formatter: p.kind == "formatter",
                languages: if langs.is_empty() { p.languages.iter().map(|s| s.to_string()).collect() } else { langs },
                program,
                prefix,
                args: p.args.iter().map(|s| s.to_string()).collect(),
                stdin: p.stdin,
                output: p.output,
                columns: Columns::parse(p.columns),
                on_save: p.on_save,
                exit_ok: p.exit_ok.to_vec(),
                config: config.map(|(_, c)| (p.config_flag.map(str::to_string), c)),
                timeout: if p.on_save { TIMEOUT_SAVE } else { TIMEOUT_FAST },
            });
        }
        // eigene Definition (öffentliches Format, siehe Doku)
        let formatter = match v["kind"].as_str() {
            Some("formatter") => true,
            Some("linter") => false,
            _ => return Err(format!("{name}: kind must be formatter or linter")),
        };
        let output = match v["output"].as_str().unwrap_or(if formatter { "text" } else { "" }) {
            "sarif" => Output::Sarif,
            "checkstyle" => Output::Checkstyle,
            "rdjson" => Output::Rdjson,
            "text" if formatter => Output::Text,
            "file" if formatter => Output::FileText,
            "regex" => Output::OwnRegex(v["regex"].as_str().ok_or_else(|| format!("{name}: regex missing"))?.to_string()),
            j if j.starts_with("json:") => Output::Json(match &j[5..] {
                "phpstan" => "phpstan",
                "phpcs" => "phpcs",
                "stylelint" => "stylelint",
                "lsp" => "lsp",
                "ruff" => "ruff",
                "shellcheck" => "shellcheck",
                other => return Err(format!("{name}: unknown json format {other}")),
            }),
            other => return Err(format!("{name}: unknown output {other}")),
        };
        if let Output::OwnRegex(r) = &output {
            parse::regex(r, "", Severity::Warning)?;
        }
        let on_save = v["on_save"].as_bool().unwrap_or(false);
        Ok(ToolCfg {
            name,
            formatter,
            languages: strings(&v["languages"]),
            program,
            prefix,
            args: strings(&v["args"]),
            stdin: v["stdin"].as_bool().unwrap_or(false),
            output,
            columns: Columns::parse(v["columns"].as_str().unwrap_or("chars")),
            on_save,
            exit_ok: v["exit_ok"].as_array().map(|a| a.iter().filter_map(|x| x.as_i64()).map(|x| x as i32).collect()).filter(|x: &Vec<i32>| !x.is_empty()).unwrap_or(vec![0, 1]),
            config,
            timeout: v["timeout_secs"].as_u64().map(|s| Duration::from_secs(s.clamp(1, 600))).unwrap_or(if on_save { TIMEOUT_SAVE } else { TIMEOUT_FAST }),
        })
    }

    /// Argumente mit eingesetzten Platzhaltern (`${file}`, `${config}`; ohne Konfiguration fallen Schalter und Wert weg).
    pub fn argv(&self, file: &Path) -> Vec<String> {
        let mut out = self.prefix.clone();
        if let Some((Some(flag), c)) = &self.config
            && !self.args.iter().any(|a| a.contains("${config}"))
        {
            out.push(flag.clone());
            out.push(c.clone());
        }
        for a in &self.args {
            if a.contains("${config}") {
                match &self.config {
                    Some((_, c)) => out.push(a.replace("${config}", c)),
                    None => {
                        if out.last().is_some_and(|l| l.starts_with('-')) {
                            out.pop();
                        }
                    }
                }
                continue;
            }
            out.push(a.replace("${file}", &file.to_string_lossy()));
        }
        out
    }
}

pub struct Adapter {
    tools: Vec<ToolCfg>,
    root: Option<PathBuf>,
    ui: Lang,
    /// Stand je (Adresse, Werkzeug): ein neuerer Lauf macht ältere ungültig (und bricht sie ab).
    gens: HashMap<(String, String), Arc<AtomicU64>>,
    pause: Duration,
}

impl Default for Adapter {
    fn default() -> Self {
        Adapter { tools: Vec::new(), root: None, ui: Lang::En, gens: HashMap::new(), pause: Duration::from_millis(500) }
    }
}

impl Adapter {
    pub fn from_options(v: &Value, root: Option<PathBuf>, ui: Lang) -> Adapter {
        let mut a = Adapter { root, ui, ..Adapter::default() };
        for t in v.as_array().into_iter().flatten().take(64) {
            if let Ok(c) = ToolCfg::from_value(t) {
                a.tools.push(c);
            }
        }
        a
    }

    pub fn set_pause(&mut self, ms: u64) {
        self.pause = Duration::from_millis(ms.clamp(50, 10_000));
    }

    pub fn has_formatter(&self, lang: &str) -> bool {
        self.tools.iter().any(|t| t.formatter && t.languages.iter().any(|l| l == lang))
    }

    pub fn any_formatter(&self) -> bool {
        self.tools.iter().any(|t| t.formatter)
    }

    fn next_gen(&mut self, uri: &str, tool: &str) -> (Arc<AtomicU64>, u64) {
        let g = self.gens.entry((uri.to_string(), tool.to_string())).or_default().clone();
        let n = g.fetch_add(1, Ordering::SeqCst) + 1;
        (g, n)
    }

    /// Linter für eine Datei anstoßen. Ergebnisse kommen als [`Event::Lint`] (immer, auch leer – das löscht alte Funde).
    pub fn lint(&mut self, doc: &Doc, path: &Path, lang: &str, trigger: Trigger, tx: &Sender<Event>) {
        let tools: Vec<ToolCfg> = self.tools.iter().filter(|t| !t.formatter && t.languages.iter().any(|l| l == lang)).cloned().collect();
        for t in tools {
            // teure Analysen nur beim Speichern; schnelle beim Öffnen, Speichern und nach der Tipp-Pause
            if t.on_save && trigger != Trigger::Save {
                continue;
            }
            let (g, mine) = self.next_gen(&doc.uri, &t.name);
            let (doc, path, tx, root, ui) = (doc.clone(), path.to_path_buf(), tx.clone(), self.root.clone(), self.ui);
            let pause = if trigger == Trigger::Change { self.pause } else { Duration::ZERO };
            std::thread::spawn(move || {
                std::thread::sleep(pause);
                if g.load(Ordering::SeqCst) != mine {
                    return;
                }
                let r = run::lint(&t, &doc, &path, trigger == Trigger::Save, root.as_deref(), &|| g.load(Ordering::SeqCst) != mine);
                if g.load(Ordering::SeqCst) != mine {
                    return;
                }
                let diags = match r {
                    Ok(Some(d)) => d,
                    // ohne stdin und ungespeichert: übersprungen, die bisherigen Funde bleiben
                    Ok(None) => return,
                    Err(e) => {
                        let _ = tx.send(Event::Log(format!("{}: {e}", t.name)));
                        let e = run::explain(&e, ui);
                        vec![Diag { span: crate::text::Span::new(0, 0), severity: Severity::Information, code: "tool-failed", message: format!("{} {}: {e}", t.name, ui.t("lief nicht", "did not run")), group: crate::core::Group::Check, source: t.name.clone() }]
                    }
                };
                let _ = tx.send(Event::Lint { uri: doc.uri.clone(), version: doc.version, tool: t.name.clone(), diags });
            });
        }
    }

    /// Formatieren im Hilfsfaden; die Antwort kommt als [`Event::Reply`].
    pub fn format(&mut self, id: RequestId, doc: &Doc, path: &Path, lang: &str, enc: Encoding, tx: &Sender<Event>) {
        let Some(t) = self.tools.iter().find(|t| t.formatter && t.languages.iter().any(|l| l == lang)).cloned() else {
            let _ = tx.send(Event::Reply(Response::new_ok(id, Value::Null)));
            return;
        };
        let (g, mine) = self.next_gen(&doc.uri, &format!("fmt:{}", t.name));
        let (doc, path, tx, root, ui) = (doc.clone(), path.to_path_buf(), tx.clone(), self.root.clone(), self.ui);
        std::thread::spawn(move || {
            let r = run::format(&t, &doc, &path, root.as_deref(), &|| g.load(Ordering::SeqCst) != mine);
            let resp = match r {
                Ok(new) => Response::new_ok(id, crate::core::text_edits(&doc, &new, enc)),
                Err(e) => Response::new_err(id, lsp_server::ErrorCode::RequestFailed as i32, format!("{}: {}", t.name, run::explain(&e, ui))),
            };
            let _ = tx.send(Event::Reply(resp));
        });
    }

    /// Dokument geschlossen: laufende Läufe abbrechen.
    pub fn cancel(&mut self, uri: &str) {
        for ((u, _), g) in self.gens.iter() {
            if u == uri {
                g.fetch_add(1, Ordering::SeqCst);
            }
        }
        self.gens.retain(|(u, _), _| u != uri);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tool_entries_from_paneldeck() {
        let abs = if cfg!(windows) { "C:\\pack\\node\\node.exe" } else { "/pack/node" };
        let t = ToolCfg::from_value(&json!({"name": "prettier", "preset": "prettier", "program": abs, "prefix": ["prettier.cjs"]})).unwrap();
        assert!(t.formatter && t.stdin && t.languages.contains(&"typescript".to_string()));
        assert_eq!(t.argv(Path::new("a.ts")), vec!["prettier.cjs", "--stdin-filepath", "a.ts"]);
        let t = ToolCfg::from_value(&json!({"name": "phpstan", "preset": "phpstan", "program": abs, "config": "C:\\data\\phpstan.neon"})).unwrap();
        assert_eq!(t.timeout, TIMEOUT_SAVE);
        let argv = t.argv(Path::new("x.php"));
        assert_eq!(&argv[..2], &["--configuration", "C:\\data\\phpstan.neon"]);
        assert!(ToolCfg::from_value(&json!({"name": "x", "preset": "nope", "program": abs})).is_err());
        assert!(ToolCfg::from_value(&json!({"name": "x", "preset": "prettier", "program": "node.exe"})).is_err(), "nur absolute Programme");
        // eigene Definition
        let t = ToolCfg::from_value(&json!({"name": "mylint", "kind": "linter", "program": abs, "args": ["--check", "${file}"], "languages": ["lua"], "output": "regex", "regex": "^(?P<line>\\d+): (?P<message>.*)$", "on_save": true})).unwrap();
        assert!(!t.formatter && t.on_save && t.exit_ok == vec![0, 1]);
        assert!(ToolCfg::from_value(&json!({"name": "b", "kind": "linter", "program": abs, "output": "regex", "regex": "(?P<x>.)"})).is_err());
        assert!(ToolCfg::from_value(&json!({"name": "b", "kind": "deleter", "program": abs})).is_err());
        let a = Adapter::from_options(&json!([{"name": "prettier", "preset": "prettier", "program": abs}, {"name": "bad"}]), None, Lang::En);
        assert!(a.has_formatter("css") && !a.has_formatter("php"));
        assert_eq!(a.tools.len(), 1);
    }
}
