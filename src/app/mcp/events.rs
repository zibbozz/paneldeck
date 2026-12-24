//! `get_events` (#461, 3.14.0): Ringpuffer mit Ereignissen für Agenten statt wiederholter Listen.
//!
//! Die Ereignisse entstehen an einer Stelle: `events_tick` vergleicht je Bild den Zustand der Sitzungen und Prozesse mit
//! dem des vorigen Bilds. Nur was sich so nicht zeigt (Antwort auf `ask_user`), schreibt sein Modul selbst (`push`).
//!
//! * **Nur Kennungen, nie Inhalte** – keine Namen, Texte, Befehle oder Pfade.
//! * Gefiltert wird je Agent beim Abholen: Stufe und Projekt gelten so, wie sie jetzt sind. Eine geschlossene Sitzung
//!   zählt zu dem Projekt, in dem sie zuletzt lag.
//! * Der Cursor gilt nur in diesem Start (`stale_cursor`) und verrät nicht, wie viele Ereignisse dazwischenlagen
//!   (verschlüsselte Nummer) – sonst sähe ein Agent, dass sich in gesperrten Projekten etwas tut.

use super::*;
use crate::state::AgentOwner;

/// Höchstens so viele Ereignisse im Speicher …
const KEEP: usize = 1000;
/// … und höchstens so alt.
const KEEP_FOR: Duration = Duration::from_secs(15 * 60);
/// Höchstens so viele Ereignisse je Antwort (`more: true`, wenn es weitergeht).
const PAGE: usize = 200;
/// Längste Wartezeit (Sekunden).
pub(super) const WAIT_MAX: u64 = 60;
/// Höchstens so viele gleichzeitig auf den Nutzer oder auf Ereignisse wartende Aufrufe externer Agenten
/// (`get_events`, `ask_user`, `request_ownership`) – von `mcp::MAX_ACTIVE` Plätzen des Hubs.
pub(super) const LONG_WAITS_MAX: usize = 4;

use crate::mcp::wave2::EVENT_TYPES as TYPES;

/// Hinweis, wenn wegen [`LONG_WAITS_MAX`] nicht gewartet wurde.
pub(super) fn too_many_waits() -> &'static str {
    tr("Es warten schon mehrere Aufrufe – ohne Warten beantwortet, später erneut aufrufen.", "Several calls are already waiting – answered without waiting, call again later.")
}

/// Wem ein Ereignis gehört (für den Filter beim Abholen).
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Scope {
    Session { id: u64, project: u64 },
    Process { id: u64, project: u64 },
    /// Nur für diesen Agenten (Antwort auf seine Frage).
    Agent(owner::AgentId),
}

/// Ein Ereignis. `extra` enthält nur Kennungen, Zustände und Zahlen.
#[derive(Clone, Debug)]
pub(super) struct Event {
    seq: u64,
    at: Instant,
    at_ms: u64,
    kind: &'static str,
    scope: Scope,
    extra: Value,
    /// Besitzer nach dem Wechsel (`session_owner`): beim Abholen wird daraus `you_own`.
    owner: Option<AgentOwner>,
    /// Aufrufer, der den gesendeten Prompt eingereiht hat (`prompt_sent` → `by_you`).
    by: Option<queue::QueueBy>,
}

/// Zustand einer Sitzung im vorigen Bild.
#[derive(Clone, Debug, PartialEq)]
struct SessSnap {
    project: u64,
    name: String,
    status: &'static str,
    owner: AgentOwner,
    hands_off: bool,
    /// Lauf der Shell (`Session::started_ms`, 0 = läuft nicht).
    run: u64,
    /// Zuletzt gesendeter Eintrag der Warteschlange.
    sent: u64,
}

/// Zustand eines Prozesses im vorigen Bild.
#[derive(Clone, Debug, PartialEq)]
struct ProcSnap {
    project: u64,
    status: &'static str,
    started: Option<u64>,
    ready: bool,
}

#[derive(Default)]
pub(in crate::app) struct Events {
    ring: VecDeque<Event>,
    /// Nummer des letzten Ereignisses (0 = noch keins).
    last: u64,
    /// Bis zu dieser Nummer sind Ereignisse herausgefallen.
    dropped: u64,
    sess: HashMap<u64, SessSnap>,
    procs: HashMap<u64, ProcSnap>,
    /// Erster Vergleich gemacht: vorher entstehen keine Ereignisse (der Start selbst steht in `restore_report`).
    primed: bool,
}

/// Schlüssel dieses Starts für die Cursor (nie ausgegeben).
fn cursor_key() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    static KEY: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *KEY.get_or_init(|| std::collections::hash_map::RandomState::new().build_hasher().finish())
}

/// Eine Runde: 32 Bit mischen.
fn mix(x: u32, round: u32) -> u32 {
    let mut h = (cursor_key() ^ ((round as u64) << 32 | x as u64)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    h ^= h >> 29;
    h = h.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    (h >> 32) as u32
}

/// Nummer → undurchsichtige Zahl (umkehrbar, Feistel mit vier Runden).
fn seal(n: u64) -> u64 {
    let (mut l, mut r) = ((n >> 32) as u32, n as u32);
    for i in 0..4 {
        (l, r) = (r, l ^ mix(r, i));
    }
    (l as u64) << 32 | r as u64
}

fn unseal(n: u64) -> u64 {
    let (mut l, mut r) = ((n >> 32) as u32, n as u32);
    for i in (0..4).rev() {
        (l, r) = (r ^ mix(l, i), l);
    }
    (l as u64) << 32 | r as u64
}

fn encode(seq: u64, boot: &str) -> String {
    format!("pe1.{boot}.{:016x}", seal(seq))
}

/// Cursor lesen: aus einem früheren Start `stale_cursor`, sonst Unbrauchbares `bad_cursor`. `last` = letzte Nummer.
fn decode(s: &str, boot: &str, last: u64) -> Result<u64, (String, String)> {
    let bad = || mcp::errors::er("bad_args", "bad_cursor", tr("Das ist kein gültiger Cursor – nimm next_cursor einer Antwort unverändert.", "This is not a valid cursor – pass next_cursor of an answer unchanged."));
    let p: Vec<&str> = s.trim().split('.').collect();
    let [tag, b, n] = p.as_slice() else { return Err(bad()) };
    if *tag != "pe1" || b.len() != 8 || !b.bytes().all(|c| c.is_ascii_hexdigit()) || n.len() != 16 {
        return Err(bad());
    }
    if *b != boot {
        return Err(mcp::errors::er(
            "bad_args",
            "stale_cursor",
            tr("Der Cursor stammt aus einem früheren Start von Paneldeck – restore_report aufrufen, dann get_events ohne cursor.", "The cursor comes from an earlier start of Paneldeck – call restore_report, then get_events without cursor."),
        ));
    }
    u64::from_str_radix(n, 16).ok().map(unseal).filter(|q| *q <= last).ok_or_else(bad)
}

impl Events {
    /// Ereignis anhängen; Altes fällt heraus.
    fn add(&mut self, kind: &'static str, scope: Scope, extra: Value, owner: Option<AgentOwner>, by: Option<queue::QueueBy>) {
        self.last += 1;
        self.ring.push_back(Event { seq: self.last, at: Instant::now(), at_ms: crate::gitinfo::now_ms().max(0) as u64, kind, scope, extra, owner, by });
        while self.ring.len() > KEEP {
            self.drop_front();
        }
    }

    pub(super) fn push(&mut self, kind: &'static str, scope: Scope, extra: Value) {
        self.add(kind, scope, extra, None, None);
    }

    fn drop_front(&mut self) {
        if let Some(e) = self.ring.pop_front() {
            self.dropped = e.seq;
        }
    }

    fn expire(&mut self, now: Instant) {
        while self.ring.front().is_some_and(|e| now.saturating_duration_since(e.at) > KEEP_FOR) {
            self.drop_front();
        }
    }

    /// Sitzungen mit dem vorigen Bild vergleichen.
    fn diff_sessions(&mut self, now: HashMap<u64, (SessSnap, &'static str, Option<queue::QueueBy>)>) {
        let mut ids: Vec<u64> = now.keys().chain(self.sess.keys()).copied().collect();
        ids.sort_unstable();
        ids.dedup();
        for id in ids {
            let old = self.sess.get(&id).cloned();
            let Some((new, source, by)) = now.get(&id) else {
                if let Some(o) = old {
                    self.sess.remove(&id);
                    self.push("session_closed", Scope::Session { id, project: o.project }, json!({}));
                }
                continue;
            };
            let sc = Scope::Session { id, project: new.project };
            match &old {
                None => {
                    if self.primed {
                        self.push("session_created", sc.clone(), json!({}));
                        self.push("session_status", sc, json!({"status": new.status, "status_source": source}));
                    }
                }
                Some(o) if o == new => continue,
                Some(o) => {
                    if o.name != new.name {
                        self.push("session_renamed", sc.clone(), json!({}));
                    }
                    if o.run != new.run && o.run != 0 && new.run != 0 {
                        self.push("session_restarted", sc.clone(), json!({}));
                    }
                    if o.owner != new.owner {
                        self.add("session_owner", sc.clone(), json!({"owner": owner_kind(&new.owner)}), Some(new.owner.clone()), None);
                    }
                    if o.hands_off != new.hands_off {
                        self.push("session_hands_off", sc.clone(), json!({"hands_off": new.hands_off}));
                    }
                    if new.sent != o.sent && new.sent != 0 {
                        self.add("prompt_sent", sc.clone(), json!({"queue_id": new.sent}), None, *by);
                    }
                    if o.status != new.status {
                        if o.status == "approval" {
                            self.push("approval_closed", sc.clone(), json!({}));
                        }
                        self.push("session_status", sc.clone(), json!({"status": new.status, "status_source": source}));
                        if new.status == "approval" {
                            self.push("approval_opened", sc, json!({}));
                        }
                    }
                }
            }
            self.sess.insert(id, new.clone());
        }
    }

    /// Prozesse mit dem vorigen Bild vergleichen. Dritter Wert: Exit-Code.
    fn diff_procs(&mut self, now: HashMap<u64, (ProcSnap, Option<i64>)>) {
        let mut ids: Vec<u64> = now.keys().chain(self.procs.keys()).copied().collect();
        ids.sort_unstable();
        ids.dedup();
        for id in ids {
            let old = self.procs.get(&id).cloned();
            let Some((new, code)) = now.get(&id) else {
                if let Some(o) = old {
                    self.procs.remove(&id);
                    self.push("process_removed", Scope::Process { id, project: o.project }, json!({}));
                }
                continue;
            };
            if old.as_ref() == Some(new) {
                continue;
            }
            let sc = Scope::Process { id, project: new.project };
            if old.is_none() && self.primed {
                self.push("process_created", sc.clone(), json!({}));
            }
            // Vor dem ersten Vergleich nichts melden (Autostart gehört zum Start).
            let o = old.unwrap_or(ProcSnap { project: new.project, status: "stopped", started: None, ready: false });
            if self.primed {
                let active = |s: &str| matches!(s, "running" | "stopping");
                let new_run = active(new.status) && (!active(o.status) || o.started != new.started);
                if new_run {
                    self.push("process_started", sc.clone(), json!({}));
                }
                if new.ready && (!o.ready || new_run) {
                    self.push("process_ready", sc.clone(), json!({}));
                }
                if o.status != new.status && !active(new.status) {
                    self.push("process_ended", sc, json!({"status": new.status, "exit_code": code}));
                }
            }
            self.procs.insert(id, new.clone());
        }
    }

    /// Ereignisse nach `from`, die `visible` (liefert die Felder für den Aufrufer) durchlässt und deren Art in `types`
    /// steht (leer = alle): (Ereignisse, letzte gelesene Nummer, geht es weiter, Lücke).
    fn read(&self, from: u64, types: &[String], visible: &dyn Fn(&Event) -> Option<Value>) -> (Vec<Value>, u64, bool, bool) {
        let mut out = Vec::new();
        let mut next = from;
        for e in self.ring.iter().filter(|e| e.seq > from) {
            if out.len() >= PAGE {
                return (out, next, true, from < self.dropped);
            }
            next = e.seq;
            if types.is_empty() || types.iter().any(|t| t == e.kind) {
                if let Some(v) = visible(e) {
                    out.push(v);
                }
            }
        }
        (out, next.max(self.dropped), false, from < self.dropped)
    }
}

/// Wem eine Sitzung nach einem Wechsel gehört – ohne zu verraten, welchem Agenten.
fn owner_kind(o: &AgentOwner) -> &'static str {
    match o {
        AgentOwner::User => "user",
        AgentOwner::Nobody => "none",
        _ => "agent",
    }
}

impl App {
    /// Je Bild (`poll_mcp`): Änderungen seit dem vorigen Bild als Ereignisse festhalten.
    pub(super) fn events_tick(&mut self) {
        self.mcp_sync_queue_tags();
        let sess: HashMap<u64, (SessSnap, &'static str, Option<queue::QueueBy>)> = self
            .entries
            .iter()
            .map(|(id, e)| {
                let sent = e.queue_tags.last_sent();
                let snap = SessSnap {
                    project: e.meta.project,
                    name: e.display_name(),
                    status: status_str(e),
                    owner: self.mcp_owner(*id),
                    hands_off: e.meta.hands_off,
                    run: e.live.as_ref().filter(|s| !s.has_exited()).map(|s| s.started_ms).unwrap_or(0),
                    sent: sent.map(|(q, _)| q).unwrap_or(0),
                };
                (*id, (snap, sessinfo::status_source(e), sent.map(|(_, by)| by)))
            })
            .collect();
        let procs = self
            .procs
            .defs
            .iter()
            .map(|d| {
                let (status, started, code) = self.procs.run_state(d.id);
                (d.id, (ProcSnap { project: d.project, status, started, ready: self.procs.ready_at(d.id).is_some() }, code))
            })
            .collect();
        let ev = &mut self.mcp.events;
        ev.expire(Instant::now());
        ev.diff_sessions(sess);
        ev.diff_procs(procs);
        ev.primed = true;
    }

    /// Wartende Aufrufe externer Agenten auf Ereignisse oder den Nutzer (Plätze des Hubs, [`LONG_WAITS_MAX`]).
    pub(super) fn long_waits(&self) -> usize {
        self.mcp.pending.iter().filter(|p| p.how != "chat" && matches!(p.kind, Pend::Owner { .. } | Pend::Events { .. } | Pend::ProcReady { .. } | Pend::AskUser { .. })).count()
    }

    /// Ereignisse ab `from` für diesen Aufrufer; Stufe und Projekt gelten so, wie sie jetzt sind.
    fn events_for(&self, from: u64, types: &[String], caller: Option<u64>, how: &str, agent: Option<&owner::AgentId>) -> (Vec<Value>, u64, bool, bool) {
        let (m, who) = self.access_for(caller, how);
        self.mcp.events.read(from, types, &|e| {
            let mut v = json!({"type": e.kind, "at": crate::gitinfo::iso_local(e.at_ms as i64)});
            match &e.scope {
                Scope::Session { id, project } => {
                    if m.sidebar(who, *project) < McpLevel::Read {
                        return None;
                    }
                    v["session"] = json!(id);
                }
                Scope::Process { id, project } => {
                    if self.process_level(&m, who, *project) < McpLevel::Read {
                        return None;
                    }
                    v["process"] = json!(id);
                }
                Scope::Agent(a) => {
                    if agent != Some(a) {
                        return None;
                    }
                }
            }
            if let Some(o) = e.extra.as_object() {
                for (k, x) in o {
                    v[k.as_str()] = x.clone();
                }
            }
            if let Some(o) = &e.owner {
                v["you_own"] = json!(agent.is_some_and(|a| a.owner() == *o));
            }
            if e.kind == "prompt_sent" {
                v["by_you"] = json!(e.by == Some(queue::QueueBy::Agent(caller)));
            }
            Some(v)
        })
    }

    fn events_reply(&self, r: (Vec<Value>, u64, bool, bool), started: Instant) -> Value {
        let boot = mcp::hub_boot();
        json!({
            "events": r.0,
            "next_cursor": encode(r.1, &boot.id),
            "more": r.2,
            "gap": r.3,
            "boot_id": boot.id,
            "waited_ms": started.elapsed().as_millis() as u64,
        })
    }

    /// `get_events`: neue Ereignisse seit `cursor`; ohne `cursor` nur der Startpunkt (ab jetzt). `wait_secs` wartet auf das
    /// erste passende Ereignis.
    pub(super) fn mcp_get_events(&mut self, args: &Value, reply: &SyncSender<R>, tool: &str, caller: Option<u64>, how: &'static str) -> Out {
        let started = Instant::now();
        let parsed = (|| -> Result<(u64, Vec<String>, u64), (String, String)> {
            let from = match args.get("cursor") {
                None | Some(Value::Null) => self.mcp.events.last,
                Some(Value::String(s)) => decode(s, &mcp::hub_boot().id, self.mcp.events.last)?,
                Some(_) => return Err(er("bad_args", tr("cursor muss ein Text sein (next_cursor einer früheren Antwort)", "cursor must be a string (next_cursor of an earlier answer)"))),
            };
            let types: Vec<String> = match args.get("types") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::Array(a)) => a.iter().map(|t| t.as_str().unwrap_or("").trim().to_string()).collect(),
                Some(_) => return Err(er("bad_args", tr("types muss eine Liste sein", "types must be a list"))),
            };
            if let Some(t) = types.iter().find(|t| !TYPES.contains(&t.as_str())) {
                return Err(er("bad_args", format!("{} {} ({})", tr("Unbekannte Ereignisart", "Unknown event type"), mcp::short(t, 40), TYPES.join(", "))));
            }
            let wait = args.get("wait_secs").and_then(Value::as_u64).unwrap_or(0).min(WAIT_MAX);
            Ok((from, types, wait))
        })();
        let (from, types, wait) = match parsed {
            Ok(p) => p,
            Err(e) => return Out::Now(Err(e)),
        };
        let agent = self.mcp.own.cur_agent.clone();
        let r = self.events_for(from, &types, caller, how, agent.as_ref());
        if wait == 0 || !r.0.is_empty() || r.3 {
            return Out::Now(Ok(self.events_reply(r, started)));
        }
        if how != "chat" && self.long_waits() >= LONG_WAITS_MAX {
            let mut v = self.events_reply(r, started);
            v["note"] = json!(too_many_waits());
            return Out::Now(Ok(v));
        }
        self.mcp.pending.push(PendingMcp {
            reply: reply.clone(),
            tool: tool.to_string(),
            args: args.clone(),
            caller,
            how,
            session: 0,
            deadline: started + Duration::from_secs(wait),
            req: self.mcp.cur_req.clone(),
            cancel: self.mcp.cur_cancel.clone(),
            kind: Pend::Events { from, types, agent, started },
        });
        Out::Later
    }

    /// Wartendes `get_events`: `Some`, wenn etwas da ist oder die Frist um ist.
    pub(super) fn events_check(&self, p: &PendingMcp, from: u64, types: &[String], agent: Option<&owner::AgentId>, started: Instant) -> Option<R> {
        let r = self.events_for(from, types, p.caller, p.how, agent);
        if r.0.is_empty() && !r.3 && Instant::now() < p.deadline {
            return None;
        }
        Some(Ok(self.events_reply(r, started)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(status: &'static str) -> SessSnap {
        SessSnap { project: 1, name: "secret name".into(), status, owner: AgentOwner::User, hands_off: false, run: 5, sent: 0 }
    }

    fn one(id: u64, s: SessSnap) -> HashMap<u64, (SessSnap, &'static str, Option<queue::QueueBy>)> {
        HashMap::from([(id, (s, "hooks", Some(queue::QueueBy::Agent(None))))])
    }

    fn kinds(ev: &Events, from: u64) -> Vec<String> {
        ev.read(from, &[], &|e| Some(json!(e.kind))).0.iter().map(|v| v.as_str().unwrap().to_string()).collect()
    }

    fn primed() -> Events {
        let mut ev = Events::default();
        ev.diff_sessions(one(1, snap("ready")));
        ev.primed = true;
        ev
    }

    #[test]
    fn the_start_itself_creates_no_events() {
        assert_eq!(kinds(&primed(), 0), Vec::<String>::new());
    }

    #[test]
    fn changes_become_events_without_any_content() {
        let mut ev = primed();
        ev.diff_sessions(one(1, snap("ready")));
        assert!(kinds(&ev, 0).is_empty(), "nichts geändert");
        ev.diff_sessions(one(1, SessSnap { name: "other".into(), ..snap("approval") }));
        assert_eq!(kinds(&ev, 0), ["session_renamed", "session_status", "approval_opened"]);
        let at = ev.last;
        ev.diff_sessions(one(1, SessSnap { name: "other".into(), sent: 7, hands_off: true, owner: AgentOwner::External, run: 6, ..snap("working") }));
        assert_eq!(kinds(&ev, at), ["session_restarted", "session_owner", "session_hands_off", "prompt_sent", "approval_closed", "session_status"]);
        let at = ev.last;
        ev.diff_sessions(HashMap::new());
        assert_eq!(kinds(&ev, at), ["session_closed"]);
        // Nie Namen oder Texte: weder in den Feldern noch sonst im Ereignis.
        assert!(!format!("{:?}", ev.ring).contains("secret name"));
        for e in &ev.ring {
            assert!(TYPES.contains(&e.kind), "{}", e.kind);
        }
    }

    #[test]
    fn process_events_cover_a_run() {
        let p = |status, started, ready| HashMap::from([(3u64, (ProcSnap { project: 0, status, started, ready }, Some(1i64)))]);
        let mut ev = Events { primed: true, ..Default::default() };
        ev.diff_procs(p("running", Some(10), false));
        assert_eq!(kinds(&ev, 0), ["process_created", "process_started"]);
        let at = ev.last;
        ev.diff_procs(p("running", Some(10), true));
        assert_eq!(kinds(&ev, at), ["process_ready"]);
        let at = ev.last;
        ev.diff_procs(p("crashed", None, false));
        assert_eq!(kinds(&ev, at), ["process_ended"]);
        let at = ev.last;
        ev.diff_procs(HashMap::new());
        assert_eq!(kinds(&ev, at), ["process_removed"]);
    }

    #[test]
    fn filters_pages_and_reports_gaps() {
        let mut ev = Events::default();
        for i in 0..(KEEP as u64 + 10) {
            ev.push(if i % 2 == 0 { "session_status" } else { "session_renamed" }, Scope::Session { id: i, project: i % 3 }, json!({}));
        }
        assert_eq!((ev.ring.len(), ev.dropped), (KEEP, 10));
        let all = |e: &Event| Some(json!(e.seq));
        let (page, next, more, gap) = ev.read(0, &[], &all);
        assert_eq!((page.len(), more, gap), (PAGE, true, true), "zu alter Startpunkt: Lücke");
        let (page2, _, _, gap2) = ev.read(next, &[], &all);
        assert_eq!((page2[0].as_u64(), gap2), (Some(next + 1), false), "schließt nahtlos an");
        let only = ev.read(ev.last - 10, &["session_renamed".into()], &all);
        assert_eq!(only.0.len(), 5);
        assert_eq!(only.1, ev.last, "Übergangenes zählt als gelesen");
        // Unsichtbares fehlt, ohne Hinweis darauf.
        let none = ev.read(ev.last - 10, &[], &|_| None);
        assert!(none.0.is_empty() && !none.3 && !none.2);
        // Alter
        ev.expire(Instant::now() + KEEP_FOR + Duration::from_secs(1));
        assert!(ev.ring.is_empty() && ev.dropped == ev.last);
        assert!(!ev.read(ev.last, &[], &all).3);
    }

    #[test]
    fn cursors_belong_to_one_start_and_hide_the_number() {
        let c = encode(42, "0123abcd");
        assert_eq!(decode(&c, "0123abcd", 50), Ok(42));
        for n in [0, 1, 2, 1 << 40, u64::MAX] {
            assert_eq!(unseal(seal(n)), n);
        }
        assert!(!c.ends_with("000000000000002a"), "Nummer nicht im Klartext");
        let reason = |r: Result<u64, (String, String)>| {
            let (code, msg) = r.unwrap_err();
            (code, mcp::errors::split(&msg).0.unwrap_or("").to_string())
        };
        assert_eq!(reason(decode(&c, "ffffffff", 50)), ("bad_args".to_string(), "stale_cursor".to_string()));
        for bad in ["", "x", "pe1.0123abcd", "pd1.0123abcd.t.1.0.0.0", "pe1.0123abcd.zz"] {
            assert_eq!(reason(decode(bad, "0123abcd", 50)).1, "bad_cursor", "{bad}");
        }
        assert_eq!(reason(decode(&encode(99, "0123abcd"), "0123abcd", 50)).1, "bad_cursor", "aus der Zukunft");
    }

    #[test]
    fn owners_are_named_by_kind_only() {
        assert_eq!(owner_kind(&AgentOwner::User), "user");
        assert_eq!(owner_kind(&AgentOwner::Nobody), "none");
        assert_eq!(owner_kind(&AgentOwner::Session(4)), "agent");
        assert_eq!(owner_kind(&AgentOwner::External), "agent");
    }
}
