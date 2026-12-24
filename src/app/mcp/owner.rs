//! Besitz von Sitzungen für Agenten (#460, Teil 2): wem eine Sitzung gehört, `request_ownership`/`release_ownership`
//! mit der Freigabe-Frage an den Nutzer und die kurzen Namen (`handle`) der Sitzungen.
//!
//! Regeln (Entscheidungen 1–7, 30, 32 im Issue):
//! - Der Besitz ersetzt die Rechte des Anlegers: `close_session` und `link_terminal` (ohne Nachfrage) nur für den
//!   Besitzer. Ohne eigenen Eintrag ist der Anleger der Besitzer (wie bis 3.6), vom Nutzer angelegte Sitzungen gehören
//!   dem Nutzer. Schreiben in fremde Sitzungen bleibt wie bisher; die Agenten-Kette (#152) gilt unverändert – der Besitz
//!   hebt nie eine Sperre der Kette auf (`mcp_target` prüft sie vor allem anderen).
//! - Ein Agent außerhalb von Paneldeck bekommt einen Schlüssel, den der Hub selbst aus dem Brücken-Prozess bildet
//!   (PID + Startzeit, gehasht; nie eine Angabe des Clients). Antworten nennen nur `ext-xxxx`. Endet die Brücke, fällt
//!   ihr Besitz an „alle externen Agenten“ zurück.
//! - `request_ownership` fragt immer den Nutzer (auch bei Sitzungen ohne Besitzer); nur `create_session` macht ohne
//!   Frage zum Besitzer. Nach „Ablehnen“ ist die Frage für diesen Agenten und diese Sitzung 5 Minuten gesperrt.
//! - Der Hinweis nimmt nie den Fokus, keine Taste bestätigt ihn, die Knöpfe reagieren erst nach [`ARM`].

use super::*;
use crate::state::AgentOwner;

/// Sperre nach „Ablehnen“ (je Agent und Sitzung).
pub(in crate::app) const DENY_BLOCK: Duration = Duration::from_secs(300);
/// Standard-Wartezeit von `request_ownership` (Sekunden; höchstens `mcp::MAX_WAIT_SECS`).
const ASK_DEFAULT_SECS: u64 = mcp::OWNER_ASK_DEFAULT_SECS;
/// Höchstens so viele offene Fragen je Agent.
const ASKS_PER_AGENT: usize = 5;
/// Höchstens so viele gleichzeitig wartende `request_ownership` externer Agenten (von `mcp::MAX_ACTIVE` = 8 Plätzen
/// des Hubs); darüber kehrt der Aufruf sofort mit `timeout` zurück, die Frage bleibt offen.
const WAITING_MAX: usize = 4;
/// Länge des angegebenen Grundes im Hinweis (Zeichen).
const REASON_CHARS: usize = 160;
/// Die Knöpfe des Hinweises reagieren erst so lange nach seinem Erscheinen (ein Klick, der etwas anderem galt, trifft
/// sonst den gerade aufgetauchten Knopf).
pub(in crate::app) const ARM: Duration = Duration::from_millis(1000);
/// Takt der Aufräumrunde (beendete Brücken, abgelaufene Sperren).
const SWEEP: Duration = Duration::from_secs(5);
/// So lange bleibt eine Entscheidung für wartende Aufrufe abrufbar.
const DECIDED_KEEP: Duration = Duration::from_secs(15 * 60);
/// Höchstens so viele Hinweise übereinander; der Rest als „+N weitere“.
const SHOWN_MAX: usize = 3;
/// Länge eines Kurznamens ohne Zähler.
const HANDLE_BASE: usize = 24;

/// Eine MCP-Brücke außerhalb von Paneldeck: Schlüssel (16 Hex-Zeichen, [`bridge_key`]) und PID ihres Prozesses.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(in crate::app) struct BridgeRef {
    pub key: String,
    pub pid: u32,
}

/// Wer gerade aufruft – für Besitz und Fragen (#460).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(in crate::app) enum AgentId {
    /// Der Agent in dieser Paneldeck-Sitzung (Terminal oder Chat).
    Session(u64),
    /// Ein Agent außerhalb von Paneldeck, erkannt an seiner Brücke.
    Bridge(BridgeRef),
}

impl AgentId {
    fn owner(&self) -> AgentOwner {
        match self {
            AgentId::Session(s) => AgentOwner::Session(*s),
            AgentId::Bridge(b) => AgentOwner::Bridge { key: b.key.clone(), pid: b.pid },
        }
    }
}

/// Schlüssel einer Brücke: die ersten 16 Hex-Zeichen von SHA-256 über PID und Startzeit ihres Prozesses. Eine neu
/// vergebene PID hat eine andere Startzeit und damit einen anderen Schlüssel.
pub(in crate::app) fn bridge_key(pid: u32, born: u64) -> String {
    use crate::app::update::sha256;
    sha256::hex(&sha256::digest(format!("paneldeck-bridge:{pid}:{born}").as_bytes()))[..16].to_string()
}

/// Kurzname eines externen Agenten in Antworten und im Hinweis: `ext-` und die ersten 4 Zeichen des Schlüssels.
pub(in crate::app) fn ext_label(key: &str) -> String {
    format!("ext-{}", key.get(..4).unwrap_or(key))
}

/// Läuft die Brücke noch (gleiche PID mit gleicher Startzeit)?
fn bridge_alive(key: &str, pid: u32) -> bool {
    crate::platform::process::process_born(pid).is_some_and(|born| keys_equal(&bridge_key(pid, born), key))
}

/// Agent eines externen Aufrufs: die Sitzung, wenn er in einer laufenden Sitzung steckt; sonst seine Brücke (nur mit
/// ermittelter Startzeit). Nicht zuzuordnende (`orphan`) und übrig gebliebene Prozesse geschlossener Sitzungen
/// (`retired`) haben keine Identität – sie bekommen nie Besitz.
pub(in crate::app) fn agent_of(caller: Option<u64>, how: &str, live: bool, peer: &crate::platform::process::PeerChain, born: Option<u64>) -> Option<AgentId> {
    if how == "orphan" || how == "retired" {
        return None;
    }
    match caller {
        Some(c) => live.then_some(AgentId::Session(c)),
        None => {
            let pid = *peer.chain.first()?;
            born.map(|b| AgentId::Bridge(BridgeRef { key: bridge_key(pid, b), pid }))
        }
    }
}

/// Besitzer ohne eigenen Eintrag: der Anleger (`created`), sonst der Nutzer.
pub(super) fn derived(created: Option<&Creator>) -> AgentOwner {
    match created {
        None => AgentOwner::User,
        Some(Creator::External) => AgentOwner::External,
        Some(Creator::Session(s)) => AgentOwner::Session(*s),
        Some(Creator::Closed) => AgentOwner::Nobody,
    }
}

/// Gehört eine Sitzung mit Besitzer `o` dem Aufrufer? `External` = jeder Agent außerhalb von Paneldeck (wie bis 3.6).
pub(in crate::app) fn owns(o: &AgentOwner, caller: Option<u64>, agent: Option<&AgentId>) -> bool {
    match o {
        AgentOwner::Session(s) => caller == Some(*s),
        AgentOwner::Bridge { key, .. } => caller.is_none() && matches!(agent, Some(AgentId::Bridge(b)) if keys_equal(&b.key, key)),
        AgentOwner::External => caller.is_none(),
        AgentOwner::User | AgentOwner::Nobody => false,
    }
}

/// Ist genau dieser Agent der Besitzer (nicht nur „alle externen“)? Dann braucht `request_ownership` keine Frage.
fn is_exactly(o: &AgentOwner, agent: &AgentId) -> bool {
    match (o, agent) {
        (AgentOwner::Session(s), AgentId::Session(a)) => s == a,
        (AgentOwner::Bridge { key, .. }, AgentId::Bridge(b)) => keys_equal(key, &b.key),
        _ => false,
    }
}

/// Gehört die Sitzung einem Agenten (für den Eintrag „Besitz zurücknehmen“ im Kontextmenü)?
pub(in crate::app) fn agent_owned(o: &AgentOwner) -> bool {
    matches!(o, AgentOwner::Session(_) | AgentOwner::Bridge { .. } | AgentOwner::External)
}

/// Kurzname aus einem Sitzungsnamen (#460): Kleinbuchstaben `a-z`, Ziffern und `-` (alles andere wird `-`, Umlaute
/// werden umschrieben), ohne `-` am Rand, höchstens [`HANDLE_BASE`] Zeichen; beginnt immer mit einem Buchstaben.
pub(in crate::app) fn slug(name: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in name.chars() {
        let lower: String = c.to_lowercase().collect();
        let part = match lower.as_str() {
            "ä" => "ae",
            "ö" => "oe",
            "ü" => "ue",
            "ß" => "ss",
            l if l.len() == 1 && l.as_bytes()[0].is_ascii_alphanumeric() => l,
            _ => {
                dash = true;
                continue;
            }
        };
        if dash && !out.is_empty() {
            out.push('-');
        }
        dash = false;
        out.push_str(part);
    }
    let mut s = if out.starts_with(|c: char| c.is_ascii_digit()) { format!("s-{out}") } else { out };
    if s.is_empty() {
        s = "session".into();
    }
    cut_handle(&s, HANDLE_BASE)
}

fn cut_handle(s: &str, max: usize) -> String {
    let cut: String = s.chars().take(max).collect();
    cut.trim_end_matches('-').to_string()
}

/// Eindeutiger Kurzname: `base`, sonst `base-2`, `base-3` …
pub(in crate::app) fn unique_handle(base: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(base) {
        return base.to_string();
    }
    (2u32..)
        .map(|n| {
            let suffix = format!("-{n}");
            format!("{}{suffix}", cut_handle(base, 32 - suffix.len()))
        })
        .find(|h| !taken(h))
        .unwrap_or_else(|| base.to_string())
}

/// Offene Frage eines Agenten nach dem Besitz einer Sitzung.
pub(in crate::app) struct Ask {
    pub token: u64,
    pub agent: AgentId,
    pub session: u64,
    /// Angegebener Grund, entschärft und gekürzt (Angabe des Agenten, nicht vertrauenswürdig).
    pub reason: String,
    pub opened: Instant,
}

/// Besitz, Kurznamen und offene Fragen (in `McpState`).
#[derive(Default)]
pub(in crate::app) struct Owners {
    /// Besitzer, die vom Anleger abweichen (Zusage, Zurückgeben, Zurücknehmen, Anlegen über eine Brücke).
    over: HashMap<u64, AgentOwner>,
    /// Kurzname je Sitzung (fest für ihre Lebensdauer).
    handles: HashMap<u64, String>,
    /// Kurznamen geschlossener Sitzungen dieses Laufs: werden nicht neu vergeben.
    retired: HashSet<String>,
    pub(in crate::app) asks: Vec<Ask>,
    /// Entscheidungen je Frage (zugesagt?) für wartende Aufrufe.
    decided: HashMap<u64, (bool, Instant)>,
    /// Sperre nach „Ablehnen“ bis zu diesem Zeitpunkt.
    blocks: HashMap<(AgentId, u64), Instant>,
    /// Agent des gerade ausgeführten Aufrufs (`poll_mcp`, `mcp_call_chat`); sonst `None`.
    pub(in crate::app) cur_agent: Option<AgentId>,
    next: u64,
    swept: Option<Instant>,
}

impl Owners {
    pub(super) fn owner_of(&self, id: u64, created: &HashMap<u64, Creator>) -> AgentOwner {
        self.over.get(&id).cloned().unwrap_or_else(|| derived(created.get(&id)))
    }

    pub(in crate::app) fn handle(&self, id: u64) -> Option<&str> {
        self.handles.get(&id).map(String::as_str)
    }

    /// Sitzung zu einem Kurznamen – nur genau gleich, nie ein Anfang oder Ähnliches.
    pub(in crate::app) fn resolve(&self, handle: &str) -> Option<u64> {
        self.handles.iter().find(|(_, h)| h.as_str() == handle).map(|(id, _)| *id)
    }

    /// Fehlende Kurznamen vergeben, in der Reihenfolge der Kennungen (`names`: Kennung → Sitzungsname).
    pub(in crate::app) fn ensure_handles(&mut self, names: impl Iterator<Item = (u64, String)>) {
        for (id, name) in names {
            if self.handles.contains_key(&id) {
                continue;
            }
            let h = unique_handle(&slug(&name), |c| self.retired.contains(c) || self.handles.values().any(|v| v == c));
            self.handles.insert(id, h);
        }
    }

    /// Eine Sitzung wurde geschlossen: ihr Besitz und ihre Fragen fallen weg, ihr Kurzname wird nicht neu vergeben, und
    /// was ihr gehörte, gehört keinem Agenten mehr (nie „alle externen“, wie bei den Kindern, #218).
    pub(in crate::app) fn closed(&mut self, id: u64) {
        self.over.remove(&id);
        for o in self.over.values_mut() {
            if *o == AgentOwner::Session(id) {
                *o = AgentOwner::Nobody;
            }
        }
        if let Some(h) = self.handles.remove(&id) {
            self.retired.insert(h);
        }
        self.asks.retain(|a| a.session != id && a.agent != AgentId::Session(id));
        self.blocks.retain(|(a, s), _| *s != id && *a != AgentId::Session(id));
    }

    /// Nach dem Laden (#460): Besitzer und Kurznamen aus `state.json`. Eine Sitzung als Besitzer, die es nicht (mehr)
    /// gibt oder die sich selbst gehören soll, wird „kein Agent“ (nie eine andere Sitzung, nie „alle externen“).
    /// Doppelte oder ungültige Kurznamen fallen weg und werden neu vergeben.
    pub(in crate::app) fn restore(&mut self, saved: &[(u64, Option<AgentOwner>, Option<String>)]) {
        let ids: HashSet<u64> = saved.iter().map(|(id, ..)| *id).collect();
        self.over.clear();
        self.handles.clear();
        for (id, o, h) in saved {
            if let Some(o) = o {
                let o = match o {
                    AgentOwner::Session(s) if *s == *id || !ids.contains(s) => AgentOwner::Nobody,
                    other => other.clone(),
                };
                self.over.insert(*id, o);
            }
            if let Some(h) = h.as_ref().filter(|h| crate::state::valid_handle(h)) {
                if !self.handles.values().any(|v| v == h) {
                    self.handles.insert(*id, h.clone());
                }
            }
        }
    }

    /// Für `state.json`: eigener Besitzer-Eintrag und Kurzname.
    pub(in crate::app) fn saved(&self, id: u64) -> (Option<AgentOwner>, Option<String>) {
        (self.over.get(&id).cloned(), self.handles.get(&id).cloned())
    }

    fn set(&mut self, id: u64, o: AgentOwner) {
        self.over.insert(id, o);
    }

    /// Restzeit der Sperre nach „Ablehnen“.
    fn blocked(&self, agent: &AgentId, session: u64, now: Instant) -> Option<Duration> {
        self.blocks.get(&(agent.clone(), session)).and_then(|until| until.checked_duration_since(now)).filter(|d| !d.is_zero())
    }

    /// Frage öffnen – oder die offene desselben Agenten für dieselbe Sitzung wiederverwenden (höchstens eine).
    /// `None`: der Agent hat schon [`ASKS_PER_AGENT`] offene Fragen.
    fn open(&mut self, agent: &AgentId, session: u64, reason: String, now: Instant) -> Option<u64> {
        if let Some(a) = self.asks.iter_mut().find(|a| a.agent == *agent && a.session == session) {
            if !reason.is_empty() {
                a.reason = reason;
            }
            return Some(a.token);
        }
        if self.asks.iter().filter(|a| a.agent == *agent).count() >= ASKS_PER_AGENT {
            return None;
        }
        self.next += 1;
        self.asks.push(Ask { token: self.next, agent: agent.clone(), session, reason, opened: now });
        Some(self.next)
    }

    /// Der Nutzer hat entschieden: zugesagt → der Agent wird Besitzer; abgelehnt → Sperre für [`DENY_BLOCK`].
    pub(in crate::app) fn decide(&mut self, token: u64, allow: bool, now: Instant) -> Option<u64> {
        let pos = self.asks.iter().position(|a| a.token == token)?;
        let a = self.asks.remove(pos);
        self.decided.insert(token, (allow, now));
        if allow {
            self.set(a.session, a.agent.owner());
        } else {
            self.blocks.insert((a.agent, a.session), now + DENY_BLOCK);
        }
        Some(a.session)
    }

    /// Offene Frage des Agenten für diese Sitzung zurückziehen.
    fn withdraw(&mut self, agent: &AgentId, session: u64) -> bool {
        let n = self.asks.len();
        self.asks.retain(|a| !(a.agent == *agent && a.session == session));
        self.asks.len() != n
    }

    /// Aufräumen: Besitz beendeter Brücken fällt an „alle externen“ (D3), Fragen verschwundener Agenten oder Sitzungen
    /// fallen weg, abgelaufene Sperren und alte Entscheidungen auch. `true`, wenn sich ein Besitzer geändert hat.
    fn sweep(&mut self, now: Instant, session_alive: impl Fn(u64) -> bool, bridge_alive: impl Fn(&str, u32) -> bool) -> bool {
        let mut changed = false;
        for o in self.over.values_mut() {
            if let AgentOwner::Bridge { key, pid } = o {
                if !bridge_alive(key, *pid) {
                    *o = AgentOwner::External;
                    changed = true;
                }
            }
        }
        self.asks.retain(|a| {
            session_alive(a.session)
                && match &a.agent {
                    AgentId::Session(s) => session_alive(*s),
                    AgentId::Bridge(b) => bridge_alive(&b.key, b.pid),
                }
        });
        self.blocks.retain(|_, until| *until > now);
        self.decided.retain(|_, (_, at)| now.duration_since(*at) < DECIDED_KEEP);
        changed
    }
}

/// Grund des Agenten für den Hinweis: entschärft, eine Zeile, gekürzt.
fn clean_reason(args: &Value) -> String {
    let r = args.get("reason").and_then(|r| r.as_str()).unwrap_or("");
    crate::hooks::compact_text(&crate::hooks::untrusted_text(r, REASON_CHARS))
}

/// `forbidden` mit Grund `not_owner` (`mcp::errors`, #460).
pub(super) fn not_owner() -> (String, String) {
    mcp::errors::er(
        "forbidden",
        "not_owner",
        tr(
            "Diese Sitzung gehört dir nicht: Ein Agent darf nur Sitzungen schließen oder verknüpfen, die ihm gehören (selbst angelegt oder vom Nutzer zugesagt, siehe request_ownership; Einstellungen → Agenten → Zugriff → „Fremde Sitzungen schließen“ erlaubt mehr).",
            "You do not own this session: an agent may only close or link sessions it owns (created by it or granted by the user, see request_ownership; Settings → Agents → Access → “Close other sessions” allows more).",
        ),
    )
}

fn no_identity() -> (String, String) {
    mcp::errors::er(
        "forbidden",
        "unattributable",
        tr(
            "Paneldeck kann diesem Aufruf keinen Agenten zuordnen (losgelöster Prozess oder Brücke ohne erkennbaren Prozess) – Besitz gibt es nur für erkennbare Agenten.",
            "Paneldeck cannot attribute this call to an agent (detached process or a bridge whose process cannot be identified) – ownership is only possible for identifiable agents.",
        ),
    )
}

impl App {
    /// Besitzer einer Sitzung.
    pub(in crate::app) fn mcp_owner(&self, id: u64) -> AgentOwner {
        self.mcp.own.owner_of(id, &self.mcp.created)
    }

    /// Hat ein Agent die Sitzung angelegt (auch wenn der Anleger inzwischen geschlossen ist) oder gehört sie gerade einem
    /// Agenten? Für die Herkunft von `paneldeck --open`/`--ctx` aus einem Terminal (Security-Review 3.11.0, M1;
    /// Klicktest): Ein Agent außerhalb von Paneldeck hat keine Agenten-Kette, kann in ein solches Terminal aber tippen.
    /// Ein vom Agenten angelegtes Terminal bleibt es auch, wenn der Nutzer den Besitz zurücknimmt.
    pub(in crate::app) fn mcp_agent_session(&self, id: u64) -> bool {
        self.mcp.created.contains_key(&id) || !matches!(self.mcp_owner(id), AgentOwner::User | AgentOwner::Nobody)
    }

    /// Gehört `id` dem gerade aufrufenden Agenten (`caller` + `McpState::own.cur_agent`)?
    pub(super) fn mcp_owns(&self, id: u64, caller: Option<u64>) -> bool {
        owns(&self.mcp_owner(id), caller, self.mcp.own.cur_agent.as_ref())
    }

    /// Feld `owner` in Antworten: `"user"`, `"none"`, `"external"` (alle Agenten außerhalb von Paneldeck),
    /// `"session:<id>"`, `"ext-xxxx"` (eine bestimmte Brücke) oder `"agent"` (eine Sitzung, die der Aufrufer nicht sehen
    /// darf, #386).
    pub(super) fn owner_label(&self, id: u64, visible: &HashSet<u64>) -> String {
        match self.mcp_owner(id) {
            AgentOwner::User => "user".into(),
            AgentOwner::Nobody => "none".into(),
            AgentOwner::External => "external".into(),
            AgentOwner::Session(s) if visible.contains(&s) => format!("session:{s}"),
            AgentOwner::Session(_) => "agent".into(),
            AgentOwner::Bridge { key, .. } => ext_label(&key),
        }
    }

    /// Sitzungen, die dem Aufrufer gehören (`owned` in `whoami`), nur sichtbare.
    pub(super) fn owned_sessions(&self, caller: Option<u64>, visible: &HashSet<u64>) -> Vec<u64> {
        self.entries.keys().copied().filter(|id| visible.contains(id) && self.mcp_owns(*id, caller)).collect()
    }

    /// Kurznamen für alle Sitzungen vergeben (vor jedem Aufruf; nur Fehlende).
    pub(super) fn mcp_ensure_handles(&mut self) {
        if self.mcp.own.handles.len() == self.entries.len() && self.entries.keys().all(|id| self.mcp.own.handles.contains_key(id)) {
            return;
        }
        let names: Vec<(u64, String)> = self.entries.iter().map(|(id, e)| (*id, e.display_name())).collect();
        self.mcp.own.ensure_handles(names.into_iter());
    }

    /// `session` und die Einträge von `sessions` als Kurzname (Text) → Kennung (#460, nur exakt). Unbekannt → `not_found`
    /// (`unknown_handle`). Zahlen bleiben, wie sie sind.
    pub(super) fn mcp_resolve_handle(&mut self, args: &mut Value) -> Result<(), (String, String)> {
        let has_text = args.get("session").is_some_and(|s| s.is_string()) || args.get("sessions").and_then(|s| s.as_array()).is_some_and(|a| a.iter().any(|s| s.is_string()));
        if !has_text {
            return Ok(());
        }
        self.mcp_ensure_handles();
        resolve_handle_args(&self.mcp.own, args).map_err(|h| {
            mcp::errors::er(
                "not_found",
                "unknown_handle",
                &if de() { format!("Keine Sitzung mit dem Kurznamen „{}“ (genau wie in list_sessions angeben)", mcp::short(&h, 40)) } else { format!("No session with the handle “{}” (give it exactly as in list_sessions)", mcp::short(&h, 40)) },
            )
        })
    }

    /// Nach `create_session`: Ein externer Agent mit erkannter Brücke wird Besitzer genau dieser Brücke (statt „alle
    /// externen“); dazu der Kurzname. Agenten in Sitzungen besitzen über den Anleger (`created`).
    pub(super) fn mcp_owner_on_create(&mut self, id: u64, caller: Option<u64>) {
        if caller.is_none() {
            if let Some(AgentId::Bridge(b)) = self.mcp.own.cur_agent.clone() {
                self.mcp.own.set(id, AgentOwner::Bridge { key: b.key, pid: b.pid });
            }
        }
        self.mcp_ensure_handles();
    }

    /// `handle` und `owner` in die Antwort von `create_session`.
    pub(super) fn mcp_owner_fields(&self, v: &mut Value, caller: Option<u64>, how: &str) {
        let Some(id) = v.get("id").and_then(|i| i.as_u64()) else { return };
        let visible = self.visible_sessions(caller, how);
        v["handle"] = json!(self.mcp.own.handle(id));
        v["owner"] = json!(self.owner_label(id, &visible));
    }

    /// Antwort von `request_ownership`.
    fn owner_result(&self, result: &str, id: u64, started: Instant, caller: Option<u64>, how: &str) -> Value {
        let visible = self.visible_sessions(caller, how);
        json!({
            "result": result,
            "session": id,
            "handle": self.mcp.own.handle(id),
            "owner": self.owner_label(id, &visible),
            "waited_ms": started.elapsed().as_millis() as u64,
        })
    }

    /// `request_ownership {session, reason?, timeout_secs?}`: fragt den Nutzer (nicht modaler Hinweis) und wartet bis
    /// zur Entscheidung oder bis `timeout_secs` (Standard 60, höchstens 600). Ergebnis `granted`, `denied` oder
    /// `timeout` – nach `timeout` bleibt die Frage offen, eine spätere Zusage gilt trotzdem.
    pub(super) fn mcp_request_ownership(&mut self, ctx: &egui::Context, args: &Value, caller: Option<u64>, how: &'static str, reply: &SyncSender<R>, tool: &str) -> Out {
        // Nicht die eigene Sitzung, keine der Agenten-Kette (wie jedes schreibende Werkzeug).
        let id = match self.mcp_target(args, caller, true) {
            Ok(id) => id,
            Err(e) => return Out::Now(Err(e)),
        };
        let Some(agent) = self.mcp.own.cur_agent.clone() else { return Out::Now(Err(no_identity())) };
        let now = Instant::now();
        if is_exactly(&self.mcp_owner(id), &agent) {
            let mut v = self.owner_result("granted", id, now, caller, how);
            v["already"] = json!(true);
            return Out::Now(Ok(v));
        }
        if let Some(left) = self.mcp.own.blocked(&agent, id, now) {
            let ms = left.as_millis() as u64;
            let msg = tr(
                "Der Nutzer hat den Besitz dieser Sitzung abgelehnt – vor Ablauf der Sperre nicht erneut fragen (details.retry_after_ms).",
                "The user denied ownership of this session – do not ask again before the block ends (details.retry_after_ms).",
            );
            return Out::Now(Err(mcp::errors::er("ownership_denied", "ownership_denied", mcp::with_details(msg, &json!({"retry_after_ms": ms})))));
        }
        let timeout = args.get("timeout_secs").and_then(|t| t.as_u64()).unwrap_or(ASK_DEFAULT_SECS).clamp(1, mcp::MAX_WAIT_SECS);
        let Some(token) = self.mcp.own.open(&agent, id, clean_reason(args), now) else {
            return Out::Now(Err(mcp::errors::er(
                "busy",
                "too_many_questions",
                tr("Zu viele offene Fragen dieses Agenten – erst auf die Entscheidung des Nutzers warten.", "Too many open questions of this agent – wait for the user's decision first."),
            )));
        };
        ctx.request_repaint();
        // Plätze des Hubs (mcp::MAX_ACTIVE) nicht mit Wartenden füllen: dann sofort zurück, die Frage bleibt offen.
        let waiting = self.mcp.pending.iter().filter(|p| matches!(p.kind, Pend::Owner { .. }) && p.how != "chat").count();
        if how != "chat" && waiting >= WAITING_MAX {
            let mut v = self.owner_result("timeout", id, now, caller, how);
            v["question_open"] = json!(true);
            v["note"] = json!(tr("Es warten schon andere Besitz-Fragen; diese bleibt offen – später erneut aufrufen.", "Other ownership questions are already waiting; this one stays open – call again later."));
            return Out::Now(Ok(v));
        }
        self.mcp.pending.push(PendingMcp {
            reply: reply.clone(),
            tool: tool.to_string(),
            args: args.clone(),
            caller,
            how,
            session: id,
            deadline: now + Duration::from_secs(timeout),
            req: self.mcp.cur_req.clone(),
            cancel: self.mcp.cur_cancel.clone(),
            kind: Pend::Owner { token, agent, started: now },
        });
        ctx.request_repaint_after(Duration::from_millis(100));
        Out::Later
    }

    /// Wartendes `request_ownership`: entschieden → `granted`/`denied`; Frist um → `timeout` (die Frage bleibt offen).
    pub(super) fn owner_check(&self, p: &PendingMcp, token: u64, agent: &AgentId, started: Instant) -> Option<R> {
        if let Some((allow, _)) = self.mcp.own.decided.get(&token) {
            let mut v = self.owner_result(if *allow { "granted" } else { "denied" }, p.session, started, p.caller, p.how);
            if !*allow {
                let left = self.mcp.own.blocked(agent, p.session, Instant::now()).unwrap_or_default();
                v["retry_after_ms"] = json!(left.as_millis() as u64);
            }
            return Some(Ok(v));
        }
        if Instant::now() >= p.deadline {
            let open = self.mcp.own.asks.iter().any(|a| a.token == token);
            let mut v = self.owner_result("timeout", p.session, started, p.caller, p.how);
            v["question_open"] = json!(open);
            if open {
                v["note"] = json!(tr("Der Nutzer hat noch nicht entschieden; die Frage bleibt offen, eine spätere Zusage gilt (erneut aufrufen, um nachzusehen).", "The user has not decided yet; the question stays open and a later approval still applies (call again to check)."));
            }
            return Some(Ok(v));
        }
        None
    }

    /// `release_ownership {session}`: Besitz zurückgeben (danach gehört die Sitzung keinem Agenten) oder die eigene
    /// offene Frage zurückziehen.
    pub(super) fn mcp_release_ownership(&mut self, args: &Value, caller: Option<u64>, how: &str) -> R {
        let id = self.mcp_target(args, caller, false)?;
        let Some(agent) = self.mcp.own.cur_agent.clone() else { return Err(no_identity()) };
        let visible = self.visible_sessions(caller, how);
        if self.mcp_owns(id, caller) {
            self.mcp.own.set(id, AgentOwner::Nobody);
            self.mcp.own.withdraw(&agent, id);
            self.save_state();
            return Ok(json!({"released": true, "withdrawn": false, "session": id, "handle": self.mcp.own.handle(id), "owner": self.owner_label(id, &visible)}));
        }
        if self.mcp.own.withdraw(&agent, id) {
            return Ok(json!({"released": false, "withdrawn": true, "session": id, "handle": self.mcp.own.handle(id), "owner": self.owner_label(id, &visible)}));
        }
        Err(not_owner())
    }

    /// Aufräumrunde (alle [`SWEEP`]): beendete Brücken, verschwundene Fragen, abgelaufene Sperren.
    pub(super) fn mcp_owner_sweep(&mut self) {
        let now = Instant::now();
        if self.mcp.own.swept.is_some_and(|t| now.duration_since(t) < SWEEP) {
            return;
        }
        self.mcp.own.swept = Some(now);
        let ids: HashSet<u64> = self.entries.keys().copied().collect();
        if self.mcp.own.sweep(now, |s| ids.contains(&s), bridge_alive) {
            self.save_state();
        }
    }

    /// Kontextmenü „Besitz zurücknehmen“ (#460): die Sitzung gehört wieder dem Nutzer.
    pub(in crate::app) fn take_back_ownership(&mut self, id: u64) {
        if self.entries.contains_key(&id) {
            self.mcp.own.set(id, AgentOwner::User);
            self.save_state();
        }
    }

    /// Gehört die Sitzung gerade einem Agenten (Eintrag im Kontextmenü)?
    pub(in crate::app) fn session_agent_owned(&self, id: u64) -> bool {
        agent_owned(&self.mcp_owner(id))
    }

    /// Nach dem Laden: Besitzer und Kurznamen aus `state.json` übernehmen.
    pub(in crate::app) fn restore_owners(&mut self, saved: &[(u64, Option<AgentOwner>, Option<String>)]) {
        self.mcp.own.restore(saved);
    }

    /// Für `state.json`.
    pub(in crate::app) fn owner_saved(&self, id: u64) -> (Option<AgentOwner>, Option<String>) {
        self.mcp.own.saved(id)
    }

    /// Wer fragt – so, wie Paneldeck ihn ermittelt hat (nie eine Angabe des Agenten).
    pub(super) fn ask_who(&self, agent: &AgentId, lang: Lang) -> String {
        match agent {
            AgentId::Session(s) => {
                let name = self.entries.get(s).map(|e| access_gate::toast_name(&e.display_name())).unwrap_or_default();
                let chat = self.entries.get(s).is_some_and(|e| e.is_chat());
                match (chat, lang) {
                    (true, Lang::De) => format!("Chat „{name}“ (#{s})"),
                    (true, _) => format!("Chat “{name}” (#{s})"),
                    (false, Lang::De) => format!("Agent in Sitzung „{name}“ (#{s})"),
                    (false, _) => format!("Agent in session “{name}” (#{s})"),
                }
            }
            AgentId::Bridge(b) => match lang {
                Lang::De => format!("Externer Agent {} (Brücke, PID {})", ext_label(&b.key), b.pid),
                _ => format!("External agent {} (bridge, PID {})", ext_label(&b.key), b.pid),
            },
        }
    }

    /// Bisheriger Besitzer für den Hinweis.
    fn owner_text(&self, id: u64, lang: Lang) -> String {
        match self.mcp_owner(id) {
            AgentOwner::User => lang.t("du", "you").into(),
            AgentOwner::Nobody => lang.t("kein Agent", "no agent").into(),
            AgentOwner::External => lang.t("alle externen Agenten", "all external agents").into(),
            AgentOwner::Session(s) => self.ask_who(&AgentId::Session(s), lang),
            AgentOwner::Bridge { key, pid } => self.ask_who(&AgentId::Bridge(BridgeRef { key, pid }), lang),
        }
    }

    /// Hinweise „Agent möchte Besitz“ oben rechts im Fenster mit den Hinweisen (#460, D6): nicht modal, nimmt nie den Fokus (die
    /// Knöpfe sind nicht fokussierbar, keine Taste löst sie aus), reagiert erst nach [`ARM`]; höchstens [`SHOWN_MAX`]
    /// übereinander.
    pub(in crate::app) fn ownership_ui(&mut self, ctx: &egui::Context) {
        self.mcp.w3.env.cards_y = super::super::titlebar::BAR_HEIGHT + 10.0;
        if self.mcp.own.asks.is_empty() {
            return;
        }
        let lang = self.settings.language;
        let now = Instant::now();
        struct Row {
            token: u64,
            who: String,
            target: String,
            current: String,
            reason: String,
            armed: bool,
        }
        let rows: Vec<Row> = self
            .mcp
            .own
            .asks
            .iter()
            .take(SHOWN_MAX)
            .map(|a| {
                let name = self.entries.get(&a.session).map(|e| access_gate::toast_name(&e.display_name())).unwrap_or_default();
                Row {
                    token: a.token,
                    who: self.ask_who(&a.agent, lang),
                    target: format!("{name} (#{})", a.session),
                    current: self.owner_text(a.session, lang),
                    reason: a.reason.clone(),
                    armed: now.duration_since(a.opened) >= ARM,
                }
            })
            .collect();
        let more = self.mcp.own.asks.len().saturating_sub(SHOWN_MAX);
        let mut decision: Option<(u64, bool)> = None;
        let mut y = super::super::titlebar::BAR_HEIGHT + 10.0;
        for row in &rows {
            let area = egui::Area::new(Id::new(("own-ask", row.token)))
                .anchor(Align2::RIGHT_TOP, Vec2::new(-12.0, y))
                .order(egui::Order::Foreground)
                .interactable(true);
            let out = area.show(ctx, |ui| {
                let vis = ui.visuals().clone();
                let frame = egui::Frame::new()
                    .fill(vis.window_fill)
                    .stroke(Stroke::new(1.0_f32, style::ui().warning))
                    .corner_radius(CornerRadius::same(8))
                    .shadow(vis.popup_shadow)
                    .inner_margin(Margin::same(12));
                frame.show(ui, |ui| {
                    ui.set_max_width(340.0);
                    ui.set_min_width(300.0);
                    ui.label(RichText::new(lang.t("Ein Agent möchte eine Sitzung besitzen", "An agent wants to own a session")).strong());
                    ui.add_space(4.0);
                    ui.add(egui::Label::new(format!("{} {}", lang.t("Wer (von Paneldeck ermittelt):", "Who (determined by Paneldeck):"), row.who)).wrap());
                    ui.add(egui::Label::new(format!("{} {}", lang.t("Sitzung:", "Session:"), row.target)).wrap());
                    ui.add(egui::Label::new(RichText::new(format!("{} {}", lang.t("Gehört bisher:", "Currently owned by:"), row.current)).small()).wrap());
                    if !row.reason.is_empty() {
                        let label = lang.t("Grund (Angabe des Agenten):", "Reason (stated by the agent):");
                        ui.add(egui::Label::new(RichText::new(format!("{label} {}", row.reason)).small().italics().color(vis.weak_text_color())).wrap());
                    }
                    ui.add_space(4.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(lang.t(
                                "Zulassen: Der Agent darf die Sitzung schließen und mit Tickets verknüpfen. Die Regeln fürs Schreiben bleiben gleich.",
                                "Allow: the agent may close the session and link it to tickets. The rules for writing stay the same.",
                            ))
                            .small()
                            .color(vis.weak_text_color()),
                        )
                        .wrap(),
                    );
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        // Nicht fokussierbar (`Sense::CLICK` ohne FOCUSABLE): keine Taste löst sie aus, kein Fokus.
                        let allow = ui.add_enabled(row.armed, egui::Button::new(lang.t("Zulassen", "Allow")).sense(Sense::CLICK));
                        let deny = ui.add_enabled(row.armed, egui::Button::new(lang.t("Ablehnen", "Deny")).sense(Sense::CLICK));
                        if row.armed && allow.clicked_by(egui::PointerButton::Primary) {
                            decision = Some((row.token, true));
                        } else if row.armed && deny.clicked_by(egui::PointerButton::Primary) {
                            decision = Some((row.token, false));
                        }
                    });
                })
                .response
                .rect
            });
            y += out.inner.height() + 8.0;
        }
        if more > 0 {
            egui::Area::new(Id::new("own-ask-more"))
                .anchor(Align2::RIGHT_TOP, Vec2::new(-12.0, y))
                .order(egui::Order::Foreground)
                .interactable(false)
                .show(ctx, |ui| {
                    let text = if lang == Lang::De { format!("+{more} weitere Besitz-Fragen") } else { format!("+{more} more ownership questions") };
                    ui.label(RichText::new(text).small());
                });
        }
        self.mcp.w3.env.cards_y = y + if more > 0 { 20.0 } else { 0.0 };
        // Bis die Knöpfe scharf sind, regelmäßig neu zeichnen (sonst erst bei der nächsten Mausbewegung).
        if rows.iter().any(|r| !r.armed) {
            ctx.request_repaint_after(ARM / 4);
        }
        if let Some((token, allow)) = decision {
            if self.mcp.own.decide(token, allow, Instant::now()).is_some() {
                if allow {
                    self.save_state();
                }
                ctx.request_repaint();
            }
        }
    }
}

/// Kurzname, sonst die Kennung als Text ("3", #462). Ein gleichnamiger Kurzname geht vor.
fn handle_or_id(own: &Owners, h: &str) -> Option<u64> {
    own.resolve(h).or_else(|| h.trim().parse().ok())
}

/// Kurznamen in `session` und `sessions` durch Kennungen ersetzen (rein). `Err` = der erste unbekannte Kurzname.
pub(in crate::app) fn resolve_handle_args(own: &Owners, args: &mut Value) -> Result<(), String> {
    if let Some(h) = args.get("session").and_then(|s| s.as_str()).map(str::to_string) {
        let id = handle_or_id(own, &h).ok_or(h)?;
        args["session"] = json!(id);
    }
    if let Some(list) = args.get_mut("sessions").and_then(|s| s.as_array_mut()) {
        for e in list.iter_mut() {
            if let Some(h) = e.as_str().map(str::to_string) {
                *e = json!(handle_or_id(own, &h).ok_or(h)?);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bridge(key: &str, pid: u32) -> AgentId {
        AgentId::Bridge(BridgeRef { key: key.into(), pid })
    }

    #[test]
    fn bridge_keys_are_stable_short_and_depend_on_pid_and_start_time() {
        let k = bridge_key(4242, 133_000_000_000);
        assert_eq!(k, bridge_key(4242, 133_000_000_000));
        assert!(crate::state::valid_bridge_key(&k), "{k}");
        assert_ne!(k, bridge_key(4242, 133_000_000_001), "PID neu vergeben = andere Startzeit");
        assert_ne!(k, bridge_key(4243, 133_000_000_000));
        assert_eq!(ext_label(&k), format!("ext-{}", &k[..4]));
        assert_eq!(ext_label(&k).len(), 8, "Antworten nennen nur den Kurznamen, nie den Schlüssel");
    }

    #[test]
    fn the_agent_comes_from_the_hub_never_from_the_client() {
        use crate::platform::process::PeerChain;
        let peer = PeerChain { chain: vec![77, 10, 1], orphan: false, job: None };
        assert_eq!(agent_of(Some(3), "process", true, &peer, Some(9)), Some(AgentId::Session(3)));
        assert_eq!(agent_of(Some(3), "retired", false, &peer, Some(9)), None, "übrig gebliebener Prozess: keine Identität");
        assert_eq!(agent_of(Some(3), "job", false, &peer, Some(9)), None, "Sitzung läuft nicht");
        assert_eq!(agent_of(None, "orphan", false, &peer, Some(9)), None);
        assert_eq!(agent_of(None, "none", false, &peer, None), None, "ohne Startzeit kein Schlüssel");
        assert_eq!(agent_of(None, "none", false, &peer, Some(9)), Some(AgentId::Bridge(BridgeRef { key: bridge_key(77, 9), pid: 77 })), "chain[0] = Brücke");
        let empty = PeerChain { chain: vec![], orphan: false, job: None };
        assert_eq!(agent_of(None, "none", false, &empty, Some(9)), None);
    }

    #[test]
    fn owner_rights_follow_the_owner_and_external_all_is_not_exact() {
        let (a, b) = (bridge("aaaaaaaaaaaaaaaa", 5), bridge("bbbbbbbbbbbbbbbb", 6));
        let ob = AgentOwner::Bridge { key: "aaaaaaaaaaaaaaaa".into(), pid: 5 };
        assert!(owns(&ob, None, Some(&a)) && !owns(&ob, None, Some(&b)) && !owns(&ob, None, None) && !owns(&ob, Some(5), Some(&a)));
        assert!(owns(&AgentOwner::External, None, Some(&b)) && !owns(&AgentOwner::External, Some(2), None));
        assert!(owns(&AgentOwner::Session(2), Some(2), None) && !owns(&AgentOwner::Session(2), Some(3), None) && !owns(&AgentOwner::Session(2), None, None));
        for o in [AgentOwner::User, AgentOwner::Nobody] {
            assert!(!owns(&o, None, Some(&a)) && !owns(&o, Some(1), None), "{o:?}");
            assert!(!agent_owned(&o));
        }
        assert!(is_exactly(&ob, &a) && !is_exactly(&ob, &b));
        assert!(!is_exactly(&AgentOwner::External, &a), "„alle externen“ braucht trotzdem eine Zusage (D7)");
        assert!(is_exactly(&AgentOwner::Session(4), &AgentId::Session(4)) && !is_exactly(&AgentOwner::Session(4), &AgentId::Session(5)));
        // Ohne eigenen Eintrag: der Anleger
        assert_eq!(derived(None), AgentOwner::User);
        assert_eq!(derived(Some(&Creator::External)), AgentOwner::External);
        assert_eq!(derived(Some(&Creator::Session(3))), AgentOwner::Session(3));
        assert_eq!(derived(Some(&Creator::Closed)), AgentOwner::Nobody);
    }

    #[test]
    fn handles_in_session_and_sessions_list() {
        let mut o = Owners::default();
        o.ensure_handles([(1, "api".to_string()), (7, "web".to_string())].into_iter());
        let mut a = json!({"session": "web"});
        assert!(resolve_handle_args(&o, &mut a).is_ok());
        assert_eq!(a["session"], 7);
        let mut a = json!({"sessions": ["web", 1, "api"], "mode": "all"});
        assert!(resolve_handle_args(&o, &mut a).is_ok());
        assert_eq!(a["sessions"], json!([7, 1, 1]));
        assert_eq!(a["mode"], "all");
        let mut a = json!({"sessions": [1, "nope", "web"]});
        assert_eq!(resolve_handle_args(&o, &mut a), Err("nope".to_string()));
        let mut a = json!({"sessions": "web"});
        assert!(resolve_handle_args(&o, &mut a).is_ok());
        assert_eq!(a["sessions"], "web");
        let mut a = json!({"status": ["ready"]});
        assert!(resolve_handle_args(&o, &mut a).is_ok());
    }

    #[test]
    fn handles_are_short_unique_and_exact() {
        assert_eq!(slug("API Server"), "api-server");
        assert_eq!(slug("  --Größe ändern!! "), "groesse-aendern");
        assert_eq!(slug("2024 build"), "s-2024-build");
        assert_eq!(slug("✓✓✓"), "session");
        assert_eq!(slug(""), "session");
        assert!(slug("a very long session name that goes on and on").len() <= 24);
        for n in ["API Server", "2024", "✓", "Ünïcödé näme", "x--y", "a very long session name that goes on and on"] {
            assert!(crate::state::valid_handle(&slug(n)), "{n}: {}", slug(n));
        }
        let mut o = Owners::default();
        o.ensure_handles([(1, "api".to_string()), (2, "API".to_string()), (3, "api".to_string())].into_iter());
        assert_eq!((o.handle(1), o.handle(2), o.handle(3)), (Some("api"), Some("api-2"), Some("api-3")));
        // fest: Umbenennen ändert nichts
        o.ensure_handles([(1, "renamed".to_string())].into_iter());
        assert_eq!(o.handle(1), Some("api"));
        // nur exakt
        assert_eq!(o.resolve("api-2"), Some(2));
        for miss in ["ap", "API", "api-", " api", "api-4"] {
            assert_eq!(o.resolve(miss), None, "{miss}");
        }
        // Geschlossen: der Name wird in diesem Lauf nicht neu vergeben.
        o.closed(2);
        o.ensure_handles([(4, "api".to_string())].into_iter());
        assert_eq!(o.handle(4), Some("api-4"));
        assert_eq!(o.resolve("api-2"), None);
        let long = "a".repeat(32);
        let u = unique_handle(&long, |c| c == long);
        assert!(crate::state::valid_handle(&u) && u.ends_with("-2"), "{u}");
    }

    #[test]
    fn asks_are_reused_capped_decided_and_blocked() {
        let now = Instant::now();
        let a = bridge("aaaaaaaaaaaaaaaa", 5);
        let mut o = Owners::default();
        let t = o.open(&a, 7, "why".into(), now).unwrap();
        assert_eq!(o.open(&a, 7, String::new(), now), Some(t), "höchstens eine Frage je Agent und Sitzung");
        assert_eq!(o.asks.len(), 1);
        assert_eq!(o.asks[0].reason, "why");
        for s in 8..12 {
            assert!(o.open(&a, s, String::new(), now).is_some());
        }
        assert_eq!(o.open(&a, 99, String::new(), now), None, "Obergrenze je Agent");
        assert!(o.open(&AgentId::Session(3), 99, String::new(), now).is_some(), "andere Agenten nicht betroffen");
        // Ablehnen: Sperre für genau diesen Agenten und diese Sitzung
        assert_eq!(o.decide(t, false, now), Some(7));
        assert_eq!(o.decided.get(&t).map(|d| d.0), Some(false));
        let left = o.blocked(&a, 7, now).unwrap();
        assert!(left <= DENY_BLOCK && left > DENY_BLOCK - Duration::from_secs(1));
        assert!(o.blocked(&a, 8, now).is_none() && o.blocked(&AgentId::Session(3), 7, now).is_none());
        assert!(o.blocked(&a, 7, now + DENY_BLOCK).is_none(), "nach 5 Minuten frei");
        // Zulassen: der Agent wird Besitzer
        let t8 = o.asks.iter().find(|x| x.session == 8).unwrap().token;
        assert_eq!(o.decide(t8, true, now), Some(8));
        assert_eq!(o.owner_of(8, &HashMap::new()), AgentOwner::Bridge { key: "aaaaaaaaaaaaaaaa".into(), pid: 5 });
        assert_eq!(o.decide(t8, true, now), None, "schon entschieden");
        assert!(o.withdraw(&a, 9) && !o.withdraw(&a, 9));
    }

    #[test]
    fn ended_bridges_fall_back_to_external_and_closed_sessions_to_nobody() {
        let now = Instant::now();
        let mut o = Owners::default();
        o.set(1, AgentOwner::Bridge { key: "aaaaaaaaaaaaaaaa".into(), pid: 5 });
        o.set(2, AgentOwner::Bridge { key: "bbbbbbbbbbbbbbbb".into(), pid: 6 });
        o.set(3, AgentOwner::Session(9));
        let a = bridge("aaaaaaaaaaaaaaaa", 5);
        o.open(&a, 3, String::new(), now);
        o.open(&AgentId::Session(9), 1, String::new(), now);
        let alive = |k: &str, _: u32| k == "bbbbbbbbbbbbbbbb";
        assert!(o.sweep(now, |_| true, alive));
        assert_eq!(o.owner_of(1, &HashMap::new()), AgentOwner::External, "D3");
        assert_eq!(o.owner_of(2, &HashMap::new()), AgentOwner::Bridge { key: "bbbbbbbbbbbbbbbb".into(), pid: 6 });
        assert_eq!(o.asks.len(), 1, "Frage der beendeten Brücke fällt weg");
        assert!(!o.sweep(now, |_| true, alive), "nichts mehr zu ändern");
        o.closed(9);
        assert_eq!(o.owner_of(3, &HashMap::new()), AgentOwner::Nobody, "nie „alle externen“");
        assert!(o.asks.is_empty(), "Fragen der geschlossenen Sitzung fallen weg");
    }

    #[test]
    fn ownership_survives_a_restart_without_inheritance() {
        let mut o = Owners::default();
        o.set(5, AgentOwner::Session(2));
        o.set(6, AgentOwner::User);
        o.set(7, AgentOwner::Bridge { key: "aaaaaaaaaaaaaaaa".into(), pid: 5 });
        o.ensure_handles([(2, "x".to_string()), (5, "api".to_string()), (6, "api".to_string()), (7, "db".to_string())].into_iter());
        let saved: Vec<_> = [2u64, 5, 6, 7].iter().map(|id| {
            let (ow, h) = o.saved(*id);
            (*id, ow, h)
        }).collect();
        let mut back = Owners::default();
        back.restore(&saved);
        for id in [2, 5, 6, 7] {
            assert_eq!(back.owner_of(id, &HashMap::new()), o.owner_of(id, &HashMap::new()), "{id}");
            assert_eq!(back.handle(id), o.handle(id), "{id}");
        }
        // Besitzer-Sitzung fehlt nach dem Laden oder ist die Sitzung selbst → kein Agent; doppelte Kurznamen fallen weg.
        let mut b2 = Owners::default();
        b2.restore(&[(5, Some(AgentOwner::Session(2)), Some("api".into())), (6, Some(AgentOwner::Session(6)), Some("api".into())), (8, None, Some("BAD".into()))]);
        assert_eq!(b2.owner_of(5, &HashMap::new()), AgentOwner::Nobody);
        assert_eq!(b2.owner_of(6, &HashMap::new()), AgentOwner::Nobody);
        assert_eq!((b2.handle(5), b2.handle(6), b2.handle(8)), (Some("api"), None, None));
    }
}
