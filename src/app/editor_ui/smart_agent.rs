//! Smart-Modus für Agenten (#397, 3.5.0, MCP): Diagnosen für `get_diagnostics`, Formatieren über den Server für
//! `format_file` (`op` = `format`) und die Korrekturen für `fix_all`. Ohne Oberfläche, ohne Vorschau.
//!
//! Ablauf eines Laufs ([`AgentJob`]): Start im Hauptdurchlauf (Text an den Server, Anfrage), Antworten über
//! [`EditorUi::smart_tick`] (wie die der Oberfläche, `edit_reply` reicht sie hierher), dann wartet der Lauf als *fertig*
//! ([`AgentPoll::Ready`]), bis der MCP-Ausführer ihn anwendet ([`EditorUi::agent_apply`]) – vorher prüft er Stufe,
//! Schalter und Zugriff erneut. Die Frist setzt der Ausführer ([`AGENT_TIMEOUT`]); danach bricht er ab
//! ([`EditorUi::agent_cancel`]) und nichts ändert sich.
//!
//! Regeln (Entscheidungen zu #397 und Teil 1): Angewendet wird nur, wenn das Dokument noch genau auf dem Stand ist, den
//! der Server kannte (Stand im Editor **und** Version beim Server), als **ein** Rückgängig-Schritt, ungespeichert und als
//! „vom Agenten“ markiert. `fix_all` wendet nur Änderungen am Dokument selbst an (Auswahl in [`crate::lsp::fixall`]);
//! `workspace/executeCommand` wird nie gesendet. Es läuft höchstens ein Lauf zugleich, und ein Lauf bricht nie eine
//! Anfrage des Nutzers ab: Läuft eine derselben Art, antwortet er `busy`; bricht der Nutzer seine ab (neue Anfrage
//! derselben Art), endet er mit `busy`. Die Glühbirne fragt nicht, solange ein Lauf fragt.

use super::smart::State;
use super::EditorUi;
use crate::editor_svc::tools::{self, Diag, FixSource, NotSmart, SmartDiags};
use crate::lsp::client::{Feature, Reply};
use crate::lsp::edit::{self, TextEdit};
use crate::lsp::features::{CodeAction, FeatureKind};
use crate::lsp::fixall::{self, Merged, Skip, Step};
use crate::lsp::formatting;
use crate::lsp::proto::{Encoding, Pos, Span};
use crate::lsp::Key;
use std::collections::HashMap;
use std::time::Duration;

/// Frist eines Laufs (die MCP-Brücke wartet 30 s; mehrere Anfragen nacheinander bei `fix_all`).
pub(crate) const AGENT_TIMEOUT: Duration = Duration::from_secs(10);
/// Höchstzahl der Diagnosen im Kontext der Quick-Fix-Anfrage (wie `Client::code_actions`).
const MAX_CONTEXT_DIAGNOSTICS: usize = 100;

type E = (String, String);

fn er(code: &str, msg: impl Into<String>) -> E {
    (code.to_string(), msg.into())
}

fn t(de: &'static str, en: &'static str) -> &'static str {
    crate::state::t(de, en)
}

fn busy_error() -> E {
    er("busy", t("Der Sprachserver beantwortet gerade eine Anfrage derselben Art (Quick-Fixes oder Formatieren des Nutzers bzw. ein anderer Agenten-Aufruf) – bitte gleich noch einmal.", "The language server is answering a request of the same kind right now (the user's quick fixes or formatting, or another agent call) – please try again shortly."))
}

fn conflict_error() -> E {
    er("conflict", t("Das Dokument wurde inzwischen geändert – nichts wurde übernommen. Bitte noch einmal aufrufen.", "The document changed meanwhile – nothing was applied. Please call again."))
}

/// Was ein Lauf tut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AgentKind {
    /// `format_file` mit `op` = `format` über den Server.
    Format,
    /// `fix_all`.
    FixAll,
}

/// Stand eines Laufs.
#[derive(Debug)]
enum Stage {
    /// Formatieren angefragt.
    Format,
    /// `source.fixAll` angefragt.
    FixAll,
    /// Quick-Fixes der Diagnosen angefragt.
    Quick,
    /// Bearbeitungen über `codeAction/resolve` holen, eine nach der anderen (`ticket` gehört der laufenden).
    Resolve { title: String, queue: Vec<CodeAction> },
    /// Fertig zum Anwenden.
    Ready,
    /// Gescheitert (Code, Meldung) – nichts geändert.
    Failed(E),
}

/// Ein Lauf für einen Agenten.
pub(crate) struct AgentJob {
    pub kind: AgentKind,
    pub doc: u64,
    key: Key,
    uri: String,
    enc: Encoding,
    /// Stand des Dokuments und Version beim Server beim Fragen.
    rev: u64,
    version: i64,
    ticket: u64,
    stage: Stage,
    /// Woher die gewählten Aktionen stammen (`fix_all`).
    source: FixSource,
    merged: Merged,
    /// Änderungen des Formatierens (Positionen in `enc`).
    format_edits: Vec<TextEdit>,
}

/// Alle Läufe (höchstens einer zugleich).
#[derive(Default)]
pub(crate) struct Agent {
    jobs: HashMap<u64, AgentJob>,
    next: u64,
}

/// Stand eines Laufs für den Ausführer.
#[derive(Debug, PartialEq)]
pub(crate) enum AgentPoll {
    Waiting,
    Ready,
    Failed(E),
    /// Kein solcher Lauf (schon angewendet oder abgebrochen).
    Gone,
}

/// Ergebnis nach dem Anwenden.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct AgentApplied {
    pub changed: bool,
    pub source: Option<FixSource>,
    pub applied: Vec<String>,
    pub skipped: Vec<(String, String)>,
}

/// Grund ohne Smart-Modus für die Werkzeuge.
pub(crate) fn not_smart(s: &State) -> Option<NotSmart> {
    Some(match s {
        State::Running(_) => return None,
        State::Off => NotSmart::Off,
        State::NeedsTrust(_) => NotSmart::NeedsTrust,
        State::NotNow(_) => NotSmart::TrustDeclined,
        State::NoServer => NotSmart::NoServer,
        State::TooLarge => NotSmart::TooLarge,
        State::Unsupported => NotSmart::Unsupported,
        State::Resolving => NotSmart::Starting,
        State::CrashedOff(_) => NotSmart::Crashed,
        State::Stopped(_) => NotSmart::Stopped,
    })
}

/// Nennt eine Code-Aktion (`raw.diagnostics`) diese Diagnose (gleiche Meldung, gleiche Anfangszeile)?
fn action_names(a: &CodeAction, message: &str, line: usize) -> bool {
    a.raw.as_ref().and_then(|r| r.get("diagnostics")).and_then(|d| d.as_array()).is_some_and(|list| {
        list.iter().any(|d| d.get("message").and_then(|m| m.as_str()) == Some(message) && d.pointer("/range/start/line").and_then(|l| l.as_u64()) == Some(line as u64))
    })
}

impl EditorUi {
    // ------------------------------------------------------------------------------------------------ Diagnosen

    /// Diagnosen eines Dokuments für `get_diagnostics`: die angezeigten (zum aktuellen Stand), mit Ende, Quelle, Code
    /// und – vorsichtig – ob es Quick-Fixes gibt. Bekannt ist das nur aus den Code-Aktionen, die Paneldeck für die
    /// Cursorzeile des Nutzers schon gefragt hat (Glühbirne, Stand unverändert): `false`, wenn der Server keine
    /// Code-Aktionen kann oder für die Zeile keinen Quick-Fix hatte, `true`, wenn ein Quick-Fix genau diese Diagnose nennt,
    /// sonst unbekannt. Für `get_diagnostics` wird nie eigens gefragt (keine Anfrage je Diagnose).
    pub(crate) fn agent_diagnostics(&self, doc: u64) -> SmartDiags {
        let state = self.smart.state_of(doc);
        if let Some(why) = not_smart(&state) {
            return SmartDiags::NotSmart(why);
        }
        let Some(list) = self.smart.shown.get(&doc) else { return SmartDiags::Pending };
        let Some(d) = self.docs.get(&doc).and_then(|e| e.doc.as_ref()) else { return SmartDiags::Pending };
        let actions = self.smart_doc_info(doc).and_then(|(k, ..)| self.smart.servers.entries.get(&k)).and_then(|e| e.client.as_ref()).map(|c| c.supports(FeatureKind::CodeAction));
        let rev = d.revision();
        let fixes = self.smart.edit.fixes.as_ref().filter(|f| f.doc == doc && f.rev == rev && !f.waiting);
        let out = list
            .iter()
            .map(|s| {
                let end = crate::editor::text::pos_to_linecol(d.rope(), s.range.end.min(d.len_chars()));
                let known = match (actions, fixes) {
                    (Some(false), _) => Some(false),
                    (_, Some(f)) if s.line <= f.line && f.line <= end.line => {
                        let quick: Vec<&CodeAction> = f.actions.iter().filter(|a| fixall::is_quick_fix(a)).collect();
                        if quick.is_empty() {
                            Some(false)
                        } else if quick.iter().any(|a| action_names(a, &s.message, s.line)) {
                            Some(true)
                        } else {
                            None
                        }
                    }
                    _ => None,
                };
                Diag { line: s.line, col: s.col, end_line: end.line, end_col: end.col, severity: s.severity, source: s.source.clone(), code: s.code.clone(), message: s.message.clone(), fixes: known }
            })
            .collect();
        SmartDiags::Ready(out)
    }

    // ------------------------------------------------------------------------------------------------ Starten

    /// Läuft gerade ein Lauf, der noch auf den Server wartet (die Glühbirne fragt dann nicht)?
    pub(crate) fn agent_running(&self) -> bool {
        self.smart.agent.jobs.values().any(|j| !matches!(j.stage, Stage::Ready | Stage::Failed(_)))
    }

    /// Gemeinsamer Anfang: Smart-Modus, Text beim Server, kein anderer Lauf. Liefert (Server, Adresse, Kodierung,
    /// Stand, Version).
    fn agent_begin(&mut self, doc: u64) -> Result<(Key, String, Encoding, u64, i64), E> {
        if let Some(why) = not_smart(&self.smart.state_of(doc)) {
            return Err(tools::not_smart_error(why));
        }
        if !self.smart.agent.jobs.is_empty() {
            return Err(busy_error());
        }
        let (key, uri, enc) = self.smart_sync(doc).ok_or_else(|| tools::not_smart_error(NotSmart::Starting))?;
        let rev = self.doc_rev(doc).ok_or_else(|| er("not_found", t("Das Dokument ist nicht mehr offen.", "The document is no longer open.")))?;
        let version = self.smart.servers.entries.get(&key).and_then(|e| e.client.as_ref()).and_then(|c| c.version(&uri)).ok_or_else(|| tools::not_smart_error(NotSmart::Starting))?;
        Ok((key, uri, enc, rev, version))
    }

    fn agent_insert(&mut self, job: AgentJob) -> u64 {
        self.smart.agent.next += 1;
        let id = self.smart.agent.next;
        self.smart.agent.jobs.insert(id, job);
        id
    }

    /// `format_file` mit `op` = `format` über den Server starten (der Aufrufer hat Stufe, Schalter, Dokument und
    /// [`EditorUi::format_engine`] geprüft). Liefert die Kennung des Laufs.
    pub(crate) fn agent_format_start(&mut self, doc: u64) -> Result<u64, E> {
        let (key, uri, enc, rev, version) = self.agent_begin(doc)?;
        let opts = self.docs.get(&doc).and_then(|e| e.doc.as_ref()).map(super::smart_edit::format_options).unwrap_or_default();
        let ticket = self.smart_ticket();
        let c = self.smart.servers.client(&key).ok_or_else(|| tools::not_smart_error(NotSmart::Stopped))?;
        if !formatting::supported(c, false) {
            return Err(er("not_supported", t("Der Sprachserver kann nicht formatieren.", "The language server cannot format.")));
        }
        if c.busy_with(FeatureKind::Formatting) || c.busy_with(FeatureKind::RangeFormatting) {
            return Err(busy_error());
        }
        if !formatting::request(c, &uri, None, &opts, ticket) {
            return Err(er("not_supported", t("Der Sprachserver kann nicht formatieren.", "The language server cannot format.")));
        }
        Ok(self.agent_insert(AgentJob { kind: AgentKind::Format, doc, key, uri, enc, rev, version, ticket, stage: Stage::Format, source: FixSource::None, merged: Merged::default(), format_edits: Vec::new() }))
    }

    /// `fix_all` starten (der Aufrufer hat Stufe, Schalter und Dokument geprüft): erst `source.fixAll`, wenn der Server
    /// die Art haben kann, sonst gleich die Quick-Fixes.
    pub(crate) fn agent_fix_all_start(&mut self, doc: u64) -> Result<u64, E> {
        let (key, uri, enc, rev, version) = self.agent_begin(doc)?;
        let c = self.smart.servers.entries.get(&key).and_then(|e| e.client.as_ref()).ok_or_else(|| tools::not_smart_error(NotSmart::Stopped))?;
        if !c.supports(FeatureKind::CodeAction) {
            return Err(er("not_supported", t("Der Sprachserver hat keine Code-Aktionen.", "The language server has no code actions.")));
        }
        if c.busy_with(FeatureKind::CodeAction) || c.busy_with(FeatureKind::CodeActionResolve) {
            return Err(busy_error());
        }
        let ask_fix_all = fixall::may_fix_all(&c.caps.code_action_kinds);
        let id = self.agent_insert(AgentJob { kind: AgentKind::FixAll, doc, key, uri, enc, rev, version, ticket: 0, stage: Stage::Quick, source: FixSource::None, merged: Merged::default(), format_edits: Vec::new() });
        self.agent_ask_actions(id, ask_fix_all);
        // Gleich gescheitert (z. B. noch keine Diagnosen): dem Aufrufer sofort sagen und den Lauf entfernen.
        if let Some(Stage::Failed(e)) = self.smart.agent.jobs.get(&id).map(|j| &j.stage) {
            let e = e.clone();
            self.smart.agent.jobs.remove(&id);
            return Err(e);
        }
        Ok(id)
    }

    /// Code-Aktionen für das ganze Dokument fragen: `fix_all` = nur `source.fixAll`, sonst die Quick-Fixes der aktuellen
    /// Diagnosen. Setzt den Stand des Laufs (auch „fertig“, wenn es nichts zu fragen gibt, oder „gescheitert“).
    fn agent_ask_actions(&mut self, id: u64, fix_all: bool) {
        let (stage, ticket) = self.agent_ask_inner(id, fix_all);
        if let Some(j) = self.smart.agent.jobs.get_mut(&id) {
            j.ticket = ticket;
            j.stage = stage;
        }
    }

    fn agent_ask_inner(&mut self, id: u64, fix_all: bool) -> (Stage, u64) {
        let Some(j) = self.smart.agent.jobs.get(&id) else { return (Stage::Failed(er("internal", "job gone")), 0) };
        let (doc, key, uri, rev) = (j.doc, j.key.clone(), j.uri.clone(), j.rev);
        if !self.in_sync(doc, rev) {
            return (Stage::Failed(conflict_error()), 0);
        }
        let len = self.docs.get(&doc).and_then(|e| e.doc.as_ref()).map(|d| d.len_chars()).unwrap_or(0);
        let Some((_, _, end)) = self.smart_lsp_pos(doc, len) else { return (Stage::Failed(tools::not_smart_error(NotSmart::Stopped)), 0) };
        let range = Span { start: Pos { line: 0, character: 0 }, end };
        let diags: Vec<crate::lsp::proto::Diagnostic> = {
            let Some(c) = self.smart.servers.entries.get(&key).and_then(|e| e.client.as_ref()) else { return (Stage::Failed(tools::not_smart_error(NotSmart::Stopped)), 0) };
            // Diagnosen zum aktuellen Stand (Server erkennen ihre Diagnosen am Kontext wieder).
            let current = c.diagnostics.get(&uri).filter(|fd| fd.version.is_none_or(|v| Some(v) == c.version(&uri))).cloned();
            if !fix_all {
                match &current {
                    // Noch nichts zum jetzigen Text gemeldet: nicht raten.
                    None => return (Stage::Failed(er("busy", t("Der Sprachserver hat für den aktuellen Text noch keine Diagnosen gemeldet – bitte gleich noch einmal.", "The language server has not reported diagnostics for the current text yet – please try again shortly."))), 0),
                    Some(fd) if fd.items.is_empty() => return (Stage::Ready, 0),
                    Some(_) => {}
                }
            }
            if c.busy_with(FeatureKind::CodeAction) {
                return (Stage::Failed(busy_error()), 0);
            }
            current.map(|fd| fd.items.into_iter().take(MAX_CONTEXT_DIAGNOSTICS).collect()).unwrap_or_default()
        };
        let only = [if fix_all { fixall::FIX_ALL_KIND } else { "quickfix" }.to_string()];
        let ticket = self.smart_ticket();
        let Some(c) = self.smart.servers.client(&key) else { return (Stage::Failed(tools::not_smart_error(NotSmart::Stopped)), 0) };
        if !c.code_actions(&uri, range, &diags, &only, false, ticket) {
            return (Stage::Failed(er("not_supported", t("Der Sprachserver hat keine Code-Aktionen.", "The language server has no code actions."))), 0);
        }
        (if fix_all { Stage::FixAll } else { Stage::Quick }, ticket)
    }

    // ------------------------------------------------------------------------------------------------ Antworten

    /// Antwort einsortieren (aus `edit_reply`); `false` = gehört keinem Lauf.
    pub(super) fn agent_reply(&mut self, ticket: u64, r: &Reply) -> bool {
        let Some(id) = self.smart.agent.jobs.iter().find(|(_, j)| j.ticket == ticket && !matches!(j.stage, Stage::Ready | Stage::Failed(_))).map(|(id, _)| *id) else { return false };
        let Some(j) = self.smart.agent.jobs.get_mut(&id) else { return true };
        let stage = std::mem::replace(&mut j.stage, Stage::Ready);
        let (uri, version) = (j.uri.clone(), j.version);
        match stage {
            Stage::Format => match formatting::result_of(r) {
                Ok(edits) => {
                    j.format_edits = edits;
                    j.stage = Stage::Ready;
                }
                Err(e) => j.stage = Stage::Failed(tools::server_format_error(&e)),
            },
            Stage::FixAll => {
                let list = match r {
                    Reply::Feature { result: Feature::CodeActions(a), .. } => fixall::candidates(a, true),
                    // Fehler oder Zeitgrenze bei `source.fixAll`: wie „keine“ – weiter mit den Quick-Fixes.
                    _ => Vec::new(),
                };
                if list.is_empty() {
                    self.agent_ask_actions(id, false);
                } else {
                    j.source = FixSource::FixAll;
                    self.agent_take(id, list);
                }
            }
            Stage::Quick => match r {
                Reply::Feature { result: Feature::CodeActions(a), .. } => {
                    j.source = FixSource::QuickFixes;
                    let list = fixall::candidates(a, false);
                    self.agent_take(id, list);
                }
                Reply::Failed { message, .. } if message == "timeout" => j.stage = Stage::Failed(er("timeout", t("Der Sprachserver hat nicht rechtzeitig geantwortet – nichts wurde geändert.", "The language server did not answer in time – nothing was changed."))),
                _ => {
                    let m: String = match r {
                        Reply::Failed { message, .. } => message.chars().take(300).collect(),
                        _ => String::new(),
                    };
                    j.stage = Stage::Failed(er("server_error", format!("{} {m}", t("Der Sprachserver meldet einen Fehler (nicht vertrauenswürdig):", "The language server reports an error (untrusted):")).trim_end().to_string()));
                }
            },
            Stage::Resolve { title, queue } => {
                match r {
                    Reply::Feature { result: Feature::CodeActionResolved(Some(a)), .. } => match fixall::classify(a, &uri, version) {
                        Step::Apply(e) => j.merged.add(&title, e),
                        Step::Resolve => j.merged.skip(&title, Skip::ResolveFailed),
                        Step::Skip(s) => j.merged.skip(&title, s),
                    },
                    _ => j.merged.skip(&title, Skip::ResolveFailed),
                }
                self.agent_resolve_next(id, queue);
            }
            s @ (Stage::Ready | Stage::Failed(_)) => j.stage = s,
        }
        true
    }

    /// Kandidaten einer Stufe einordnen: anwendbare dazunehmen, träge über `codeAction/resolve` holen, die übrigen mit
    /// Grund überspringen.
    fn agent_take(&mut self, id: u64, list: Vec<CodeAction>) {
        let Some(j) = self.smart.agent.jobs.get_mut(&id) else { return };
        let mut queue = Vec::new();
        for a in list {
            match fixall::classify(&a, &j.uri, j.version) {
                Step::Apply(e) => j.merged.add(&a.title, e),
                Step::Resolve => queue.push(a),
                Step::Skip(s) => j.merged.skip(&a.title, s),
            }
        }
        queue.reverse();
        self.agent_resolve_next(id, queue);
    }

    /// Nächste Aktion der Warteschlange über `codeAction/resolve` holen (eine nach der anderen: eine neue Anfrage
    /// derselben Art bräche die vorige ab); leer → Stufe fertig.
    fn agent_resolve_next(&mut self, id: u64, mut queue: Vec<CodeAction>) {
        loop {
            let Some(j) = self.smart.agent.jobs.get(&id) else { return };
            let (key, uri) = (j.key.clone(), j.uri.clone());
            let Some(a) = queue.pop() else { return self.agent_stage_done(id) };
            let ticket = self.smart_ticket();
            let sent = match self.smart.servers.client(&key) {
                Some(c) if c.busy_with(FeatureKind::CodeActionResolve) => None,
                Some(c) => Some(c.resolve_code_action(&uri, &a, ticket)),
                None => Some(false),
            };
            let Some(j) = self.smart.agent.jobs.get_mut(&id) else { return };
            match sent {
                None => {
                    j.stage = Stage::Failed(busy_error());
                    return;
                }
                Some(true) => {
                    j.ticket = ticket;
                    j.stage = Stage::Resolve { title: a.title.clone(), queue };
                    return;
                }
                Some(false) => j.merged.skip(&a.title, Skip::ResolveFailed),
            }
        }
    }

    /// Eine Stufe ist durch: `source.fixAll` ohne anwendbare Aktion → weiter mit den Quick-Fixes, sonst fertig.
    fn agent_stage_done(&mut self, id: u64) {
        let Some(j) = self.smart.agent.jobs.get_mut(&id) else { return };
        if j.source == FixSource::FixAll && j.merged.applied.is_empty() {
            j.source = FixSource::None;
            j.stage = Stage::Quick;
            self.agent_ask_actions(id, false);
        } else {
            j.stage = Stage::Ready;
        }
    }

    /// Je Bild nach dem Einsortieren der Antworten (aus `smart_tick`): Läufe, deren Anfrage nicht mehr kommt (vom Nutzer
    /// mit einer Anfrage derselben Art abgebrochen, Server beendet), enden mit `busy`. Liefert „bald neu zeichnen“.
    pub(super) fn agent_tick(&mut self) -> bool {
        let mut busy = false;
        let ids: Vec<u64> = self.smart.agent.jobs.keys().copied().collect();
        for id in ids {
            let Some(j) = self.smart.agent.jobs.get(&id) else { continue };
            if matches!(j.stage, Stage::Ready | Stage::Failed(_)) {
                continue;
            }
            let alive = self.smart.servers.entries.get(&j.key).and_then(|e| e.client.as_ref()).is_some_and(|c| c.expects(j.ticket));
            if alive {
                busy = true;
            } else if let Some(j) = self.smart.agent.jobs.get_mut(&id) {
                j.stage = Stage::Failed(busy_error());
            }
        }
        busy
    }

    // ------------------------------------------------------------------------------------------------ Ergebnis

    /// Sprach-Id eines Dokuments (Antwort von `format_file` über den Server).
    pub(crate) fn agent_language(&self, doc: u64) -> Option<String> {
        self.docs.get(&doc).and_then(|e| e.language_cached())
    }

    pub(crate) fn agent_poll(&self, id: u64) -> AgentPoll {
        match self.smart.agent.jobs.get(&id).map(|j| &j.stage) {
            None => AgentPoll::Gone,
            Some(Stage::Ready) => AgentPoll::Ready,
            Some(Stage::Failed(e)) => AgentPoll::Failed(e.clone()),
            Some(_) => AgentPoll::Waiting,
        }
    }

    /// Lauf abbrechen (Frist um, Aufrufer weg, Zugriff entzogen): offene Anfrage beim Server abbrechen, nichts ändern.
    pub(crate) fn agent_cancel(&mut self, id: u64) {
        if let Some(j) = self.smart.agent.jobs.remove(&id)
            && let Some(c) = self.smart.servers.client(&j.key)
        {
            c.cancel_ticket(j.ticket);
        }
    }

    /// Fertigen Lauf anwenden: nur, wenn Dokument und Server noch genau auf dem Stand beim Fragen sind; alle Änderungen
    /// als **ein** Rückgängig-Schritt, ungespeichert, als „vom Agenten“ markiert, ohne Tastatur. Entfernt den Lauf.
    pub(crate) fn agent_apply(&mut self, id: u64) -> Result<AgentApplied, E> {
        self.agent_finish(id, false).map(|(r, _)| r)
    }

    /// Wie [`Self::agent_apply`]; mit `dry` (#462, `dry_run`) ändert sich nichts, dafür kommt der Text zurück, der entstünde.
    pub(crate) fn agent_finish(&mut self, id: u64, dry: bool) -> Result<(AgentApplied, Option<String>), E> {
        let Some(j) = self.smart.agent.jobs.remove(&id) else { return Err(er("internal", "job gone")) };
        match j.stage {
            Stage::Ready => {}
            Stage::Failed(e) => return Err(e),
            _ => return Err(er("internal", "job not ready")),
        }
        if !self.docs.contains_key(&j.doc) {
            return Err(er("not_found", t("Das Dokument ist nicht mehr offen.", "The document is no longer open.")));
        }
        let version_now = self.smart.servers.entries.get(&j.key).and_then(|e| e.client.as_ref()).and_then(|c| c.version(&j.uri));
        if !self.in_sync(j.doc, j.rev) || version_now != Some(j.version) {
            return Err(conflict_error());
        }
        let edits = match j.kind {
            AgentKind::Format => j.format_edits.clone(),
            AgentKind::FixAll => j.merged.edits.clone(),
        };
        let skipped = j.merged.skipped.iter().map(|(t, s)| (t.clone(), s.code().to_string())).collect();
        let source = (j.kind == AgentKind::FixAll).then_some(if j.merged.applied.is_empty() { FixSource::None } else { j.source });
        let mut out = AgentApplied { changed: false, source, applied: j.merged.applied.clone(), skipped };
        let text = self.docs.get(&j.doc).and_then(|e| e.text()).unwrap_or_default();
        if edits.is_empty() {
            return Ok((out, dry.then_some(text)));
        }
        let chars = edit::char_edits(&text, &edits, j.enc).map_err(|r| er("server_error", format!("{} ({})", t("Antwort des Sprachservers abgelehnt – nichts wurde geändert.", "The language server's answer was refused – nothing was changed."), r.code())))?;
        if dry {
            return Ok((out, Some(crate::editor_svc::find_replace::apply_chars(&text, &chars))));
        }
        let before = self.doc_rev(j.doc);
        let mark = self.begin_agent();
        let lang = crate::state::lang();
        let r = self.docs.get_mut(&j.doc).ok_or_else(|| er("not_found", "gone")).and_then(|e| e.apply_agent_edit(chars, lang).map_err(|m| er("internal", m)));
        self.end_agent(mark);
        r?;
        out.changed = self.doc_rev(j.doc) != before;
        Ok((out, None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn every_smart_state_has_a_reason() {
        let p = std::path::PathBuf::from("x");
        let cases = [
            (State::Off, "off"),
            (State::NeedsTrust(p.clone()), "needs_trust"),
            (State::NotNow(p), "trust_declined"),
            (State::NoServer, "no_server"),
            (State::TooLarge, "too_large"),
            (State::Unsupported, "unsupported"),
            (State::Resolving, "starting"),
            (State::CrashedOff("rust".into()), "crashed"),
            (State::Stopped("x".into()), "stopped"),
        ];
        for (s, code) in cases {
            assert_eq!(not_smart(&s).map(NotSmart::code), Some(code), "{s:?}");
        }
        assert_eq!(not_smart(&State::Running(("rust".to_string(), std::path::PathBuf::from("x")))), None);
    }

    #[test]
    fn quick_fixes_name_their_diagnostics_through_the_raw_action() {
        let mut p = |_: &serde_json::Value| Ok(crate::lsp::edit::EditPlan::default());
        let a = crate::lsp::features::parse_code_action(&json!({"title": "Fix", "kind": "quickfix", "diagnostics": [{"message": "bad", "range": {"start": {"line": 3, "character": 0}, "end": {"line": 3, "character": 1}}}], "edit": {"changes": {}}}), &mut p, false).unwrap();
        assert!(action_names(&a, "bad", 3));
        assert!(!action_names(&a, "bad", 4) && !action_names(&a, "other", 3));
        let b = crate::lsp::features::parse_code_action(&json!({"title": "Fix", "kind": "quickfix"}), &mut p, false).unwrap();
        assert!(!action_names(&b, "bad", 3));
    }
}
