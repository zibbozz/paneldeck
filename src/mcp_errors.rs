//! Strukturierte Fehler der Agenten-Schnittstelle (#460, Detail 13–15): Jeder Fehler eines Werkzeugaufrufs trägt neben
//! `code` und `message` (unverändert) einen stabilen Untercode `reason`, einen Hinweis `hint` (in der Prompt-Sprache,
//! `Settings::mcp_prompt_lang`) und `retryable`.
//!
//! **Die eine Stelle für Gründe ist [`TABLE`]:** je `code` ein Eintrag mit `reason == code` (gilt, wenn eine Fehlerstelle
//! keinen besonderen Grund nennt) und beliebig viele besondere Gründe. Neue Gründe (z. B. `not_owner`, `stale_cursor`):
//! 1. Zeile in [`TABLE`] ergänzen (snake_case, Hinweis Englisch + Deutsch, `retryable`),
//! 2. an der Fehlerstelle `crate::mcp::errors::er("code", "reason", meldung)` statt `(code, meldung)` verwenden,
//! 3. das Paar in der Tabelle „Error reasons“ in `docs/en|de/agent-interface.md` eintragen.
//!
//! Der Test `every_reason_in_the_source_is_in_the_table_and_the_docs` prüft alle drei Stellen.
//!
//! Wie der Grund durch die Schichten kommt: Fehler sind überall `(code, message)` (Hunderte Stellen, Codes werden auch
//! verglichen). Der Grund reist deshalb als Markierung am Anfang der Meldung ([`tag`], unsichtbares Trennzeichen
//! [`MARK`]); wer eine Meldung anzeigt oder protokolliert, nimmt sie mit [`strip`] ab. Die Brücke (`mcp::tool_reply_meta`)
//! macht daraus `structuredContent.error.reason/hint/retryable`. Ein unbekannter oder fehlender Grund ergibt den Eintrag
//! des Codes bzw. einen allgemeinen Hinweis – nie einen Fehler.

use crate::state::Lang;

/// Ein Grund: Code, Untercode, ob ein späterer Versuch ohne Änderung helfen kann, Hinweis (Englisch, Deutsch).
#[derive(Clone, Copy, Debug)]
pub struct Reason {
    pub code: &'static str,
    pub reason: &'static str,
    pub retryable: bool,
    pub hint_en: &'static str,
    pub hint_de: &'static str,
}

const fn r(code: &'static str, reason: &'static str, retryable: bool, hint_en: &'static str, hint_de: &'static str) -> Reason {
    Reason { code, reason, retryable, hint_en, hint_de }
}

/// Alle Codes und Gründe, die die Agenten-Schnittstelle kennt (Reihenfolge = Reihenfolge der Doku). Je Code zuerst der
/// Eintrag mit `reason == code`.
pub const TABLE: &[Reason] = &[
    // ---- Zugang und Verbindung
    r("mcp_disabled", "mcp_disabled", false, "The agent interface is off. Tell the user; only they can switch it on (Settings → Agents → Access).", "Die Agenten-Schnittstelle ist aus. Sag es dem Nutzer; nur er kann sie einschalten (Einstellungen → Agenten → Zugriff)."),
    r("mcp_disabled", "interface_off", false, "The user switched the agent interface off (Settings → Agents → Access). Tell the user and stop; retrying does not help until they switch it on.", "Der Nutzer hat die Agenten-Schnittstelle ausgeschaltet (Einstellungen → Agenten → Zugriff). Sag es ihm und hör auf; erneut versuchen hilft erst, wenn er sie einschaltet."),
    r("hub_not_running", "hub_not_running", true, "Paneldeck is not running, or the bridge uses another data folder. Ask the user to start Paneldeck (or to fix --data-dir/--profile), then call again.", "Paneldeck läuft nicht, oder die Brücke nutzt einen anderen Datenordner. Bitte den Nutzer, Paneldeck zu starten (oder --data-dir/--profile zu korrigieren), dann erneut aufrufen."),
    r("unauthorized", "unauthorized", false, "The bridge could not authenticate with Paneldeck (outdated connection data). Reconnect the MCP server (e.g. /mcp in Claude Code) or ask the user to restart Paneldeck.", "Die Brücke konnte sich bei Paneldeck nicht ausweisen (veraltete Verbindungsdaten). Verbinde den MCP-Server neu (z. B. /mcp in Claude Code) oder bitte den Nutzer, Paneldeck neu zu starten."),
    r("io", "io", true, "The connection to Paneldeck broke during the call; it may or may not have run. Check the state, then try once more.", "Die Verbindung zu Paneldeck brach während des Aufrufs ab; er ist vielleicht gelaufen. Prüfe den Zustand, dann versuche es noch einmal."),
    r("cancelled", "cancelled", false, "The client cancelled the call (notifications/cancelled); its result was dropped. Only in the call log.", "Der Client hat den Aufruf abgebrochen (notifications/cancelled); das Ergebnis wurde verworfen. Nur im Aufrufprotokoll."),
    r("restarted", "restarted", false, "Paneldeck was restarted since the boot_id you passed; nothing was done. Call ack_restart, check the state, then use the new boot_id.", "Paneldeck wurde seit der übergebenen boot_id neu gestartet; nichts wurde ausgeführt. Rufe ack_restart auf, prüfe den Stand und nimm dann die neue boot_id."),
    // ---- Rechte
    r("forbidden", "forbidden", false, "Not allowed for you. Read the message; do not repeat the same call – tell the user what you could not do.", "Für dich nicht erlaubt. Lies die Meldung; wiederhole den Aufruf nicht – sag dem Nutzer, was du nicht tun konntest."),
    r("forbidden", "level", false, "The tool needs a higher level (Control). Only the user can raise it (Settings → Agents → Access); tell the user.", "Das Werkzeug braucht eine höhere Stufe (Steuern). Nur der Nutzer kann sie erhöhen (Einstellungen → Agenten → Zugriff); sag es ihm."),
    r("forbidden", "project_level", false, "The level of this project is too low for this call. Only the user can change it (Settings → Agents → Access → Access per project).", "Die Stufe dieses Projekts reicht für diesen Aufruf nicht. Nur der Nutzer kann sie ändern (Einstellungen → Agenten → Zugriff → Zugriff je Projekt)."),
    r("forbidden", "manage_level", false, "This changes structure and needs the level Manage, globally and in the target project (General for link types). Only the user sets it; tell the user, do not retry.", "Das ändert Struktur und braucht die Stufe Verwalten, global und im Zielprojekt (bei Verknüpfungstypen „Allgemein“). Nur der Nutzer setzt sie; sag es ihm, nicht erneut versuchen."),
    r("forbidden", "never_for_agents", false, "No level allows this for agents (own rights, permanent deletion, safety features, secrets, app settings, quick actions that start sessions). Only the user can do it; never try another way.", "Keine Stufe erlaubt das Agenten (eigene Rechte, endgültiges Löschen, Sicherheitsfunktionen, Geheimnisse, App-Einstellungen, Quick Actions, die Sitzungen starten). Nur der Nutzer kann das; versuch nie einen anderen Weg."),
    r("forbidden", "switch_off", false, "A switch only the user controls is off for this action (the message names it). Tell the user; do not retry.", "Ein Schalter, den nur der Nutzer stellt, ist für diese Aktion aus (die Meldung nennt ihn). Sag es dem Nutzer; nicht erneut versuchen."),
    r("forbidden", "not_own_entry", false, "The queue entry belongs to the user or another agent. You can only cancel your own entries; leave it or ask the user.", "Der Eintrag gehört dem Nutzer oder einem anderen Agenten. Du kannst nur eigene Einträge zurücknehmen; lass ihn oder frag den Nutzer."),
    r("forbidden", "own_session", false, "You must never write into or close your own session. Use another session.", "Du darfst nie in deine eigene Sitzung schreiben oder sie schließen. Nimm eine andere Sitzung."),
    r("forbidden", "agent_chain", false, "The target belongs to your agent chain (it created you or wrote into you). Never write there; tell the user if you need it.", "Das Ziel gehört zu deiner Agenten-Kette (es hat dich angelegt oder in dich geschrieben). Schreibe nie dorthin; sag es dem Nutzer, wenn du es brauchst."),
    r("forbidden", "hands_off", false, "The user locked this session for agents (hands-off): you may read it, nothing else. Only the user unlocks it; tell the user what you wanted to do there.", "Der Nutzer hat diese Sitzung für Agenten gesperrt (Hands-off): du darfst sie lesen, sonst nichts. Nur der Nutzer entsperrt sie; sag ihm, was du dort tun wolltest."),
    r("forbidden", "detached_process", false, "Your process cannot be attributed to a session (it was started detached from its shell), so this is refused. Call from the session's own process tree or ask the user.", "Dein Prozess lässt sich keiner Sitzung zuordnen (losgelöst von seiner Shell gestartet), deshalb wird das abgelehnt. Rufe aus dem Prozessbaum der Sitzung auf oder frag den Nutzer."),
    r("forbidden", "not_owner", false, "You do not own this session (close_session, link_terminal, restart_session, set_session_meta, read_claude_transcript). Ask the user with request_ownership, or leave it alone.", "Diese Sitzung gehört dir nicht (close_session, link_terminal, restart_session, set_session_meta, read_claude_transcript). Frag den Nutzer mit request_ownership oder lass sie in Ruhe."),
    r("forbidden", "unattributable", false, "Paneldeck cannot tell which agent you are (detached process or unidentifiable bridge), so ownership is not possible. Call from a normal bridge or from your session's process tree.", "Paneldeck kann nicht erkennen, welcher Agent du bist (losgelöster Prozess oder nicht erkennbare Brücke), deshalb gibt es keinen Besitz. Rufe über eine normale Brücke oder aus dem Prozessbaum deiner Sitzung auf."),
    r("forbidden", "unidentified_caller", true, "Paneldeck could not identify the calling process (it may have exited or closed the connection). Call again from a running process.", "Paneldeck konnte den aufrufenden Prozess nicht bestimmen (beendet oder Verbindung weg). Rufe aus einem laufenden Prozess erneut auf."),
    r("project_locked", "project_locked", false, "The user switched this project (or General) off for agents. Never try to get around it; ask the user to release it.", "Der Nutzer hat dieses Projekt (oder „Allgemein“) für Agenten abgeschaltet. Umgehe das nie; bitte den Nutzer, es freizugeben."),
    r("wrong_mode", "wrong_mode", false, "The tool belongs to the other to-do mode. Use the tools of the current mode; reload tools/list after the user switches.", "Das Werkzeug gehört zum anderen Todo-Modus. Nutze die Werkzeuge des aktuellen Modus; lade tools/list neu, wenn der Nutzer umschaltet."),
    r("wrong_mode", "expert_mode_off", false, "Expert mode is off: use list_todos, add_todo and set_todo_done. Only the user can switch expert mode on.", "Der Expertenmodus ist aus: nutze list_todos, add_todo und set_todo_done. Nur der Nutzer kann den Expertenmodus einschalten."),
    r("wrong_mode", "expert_mode_on", false, "Expert mode is on: use the ticket tools (create_ticket …); the to-do list is read-only. Only the user can switch it off.", "Der Expertenmodus ist an: nutze die Ticket-Werkzeuge (create_ticket …); die Todo-Liste ist nur lesbar. Nur der Nutzer kann ihn ausschalten."),
    r("ownership_denied", "ownership_denied", true, "The user denied your ownership request for this session. Do not ask again before details.retry_after_ms; work without it or tell the user why you need it.", "Der Nutzer hat deine Besitz-Frage für diese Sitzung abgelehnt. Frag nicht vor details.retry_after_ms erneut; arbeite ohne oder sag dem Nutzer, wozu du sie brauchst."),
    // ---- Aufruf und Argumente
    r("not_found", "not_found", false, "The id or name does not exist or is not visible to you. Look it up with the matching list tool instead of guessing.", "Die Kennung oder der Name existiert nicht oder ist für dich nicht sichtbar. Schlag ihn mit dem passenden Listen-Werkzeug nach, statt zu raten."),
    r("not_found", "unknown_tool", false, "There is no tool with that name. Search the tools with find_tool (keywords) or reload tools/list.", "Ein Werkzeug mit diesem Namen gibt es nicht. Such mit find_tool (Stichwörter) oder lade tools/list neu."),
    r("not_found", "unknown_command", false, "There is no app command with that id. List them with list_app_commands (query, area, level).", "Einen App-Befehl mit dieser Kennung gibt es nicht. Liste sie mit list_app_commands auf (query, area, level)."),
    r("not_found", "unknown_handle", false, "No session has this handle. Handles match exactly (case, no prefixes); look them up with list_sessions or use the numeric id.", "Keine Sitzung hat diesen Kurznamen. Kurznamen gelten nur exakt (Groß-/Kleinschreibung, kein Anfang); schlag sie mit list_sessions nach oder nimm die Nummer."),
    r("not_found", "unknown_queue_id", false, "No waiting queue entry with this queue_id (the user removed it, or it was never given). Check the queue with get_session or list_sessions.", "Kein wartender Eintrag mit dieser queue_id (der Nutzer hat ihn entfernt, oder sie wurde nie vergeben). Prüfe die Warteschlange mit get_session oder list_sessions."),
    r("not_found", "already_sent", false, "The queue entry was already sent to the session; it cannot be taken back. Wait for the result or tell the user.", "Der Eintrag ist schon an die Sitzung gegangen und lässt sich nicht zurücknehmen. Warte auf das Ergebnis oder sag es dem Nutzer."),
    r("not_found", "unknown_topic", false, "There is no such topic. Call get_instructions without a topic for the list.", "Dieses Thema gibt es nicht. Rufe get_instructions ohne topic auf, dann kommt die Liste."),
    r("not_found", "no_transcript", false, "Paneldeck knows no readable Claude transcript for this session (no Claude, hooks off, or nothing written yet). Use read_terminal.", "Paneldeck kennt für diese Sitzung kein lesbares Claude-Transkript (kein Claude, Hooks aus oder noch nichts geschrieben). Nutze read_terminal."),
    r("bad_args", "bad_args", false, "The arguments are wrong. Fix exactly what the message names and call again; help with {\"tool\": \"<name>\"} shows the schema.", "Die Argumente sind falsch. Korrigiere genau, was die Meldung nennt, und rufe erneut auf; help mit {\"tool\": \"<name>\"} zeigt das Schema."),
    r("bad_args", "arguments_not_object", false, "`arguments` must be a JSON object, e.g. {} or {\"session\": 3}. Fix the call and send it again.", "`arguments` muss ein JSON-Objekt sein, z. B. {} oder {\"session\": 3}. Korrigiere den Aufruf und sende ihn erneut."),
    r("bad_args", "prompt_and_initial_prompt", false, "prompt and initial_prompt mean the same. Send only one of them.", "prompt und initial_prompt bedeuten dasselbe. Sende nur eins davon."),
    r("bad_args", "missing_tool", false, "The request names no tool. Send tools/call with the name of a tool.", "Die Anfrage nennt kein Werkzeug. Sende tools/call mit dem Namen eines Werkzeugs."),
    r("bad_args", "stale_cursor", false, "The cursor comes from an earlier start of Paneldeck (another boot_id). Read again without cursor and use the new next_cursor.", "Der Cursor stammt aus einem früheren Start von Paneldeck (andere boot_id). Lies ohne cursor neu und nimm das neue next_cursor."),
    r("bad_args", "bad_cursor", false, "This is not a cursor Paneldeck gave out. Pass next_cursor of an earlier answer unchanged, or read without cursor.", "Das ist kein Cursor von Paneldeck. Gib next_cursor einer früheren Antwort unverändert weiter oder lies ohne cursor."),
    r("bad_args", "cursor_mismatch", false, "The cursor belongs to another session, process or chat. Use the cursor that the same target returned.", "Der Cursor gehört zu einer anderen Sitzung, einem anderen Prozess oder Chat. Nimm den Cursor, den dasselbe Ziel geliefert hat."),
    r("bad_args", "bad_pattern", false, "The pattern of wait_for_output is empty, too long (over 1000 characters), not a valid regex or too large to compile. Fix or simplify it.", "Das Muster von wait_for_output ist leer, zu lang (über 1000 Zeichen), keine gültige Regex oder zu groß. Korrigiere oder vereinfache es."),
    r("too_large", "too_large", false, "The request or text is too large. Shorten it or ask for less (fewer lines, a smaller limit).", "Die Anfrage oder der Text ist zu groß. Kürze ihn oder frag weniger ab (weniger Zeilen, kleineres limit)."),
    r("timeout", "timeout", true, "It took too long. Try again later, or narrow the request (shorter wait, fewer items).", "Es dauerte zu lange. Versuche es später erneut oder schränke die Anfrage ein (kürzer warten, weniger Einträge)."),
    r("timeout", "hub_timeout", true, "Paneldeck's window did not answer in time (busy or hanging). Wait a moment and try once more; if it repeats, tell the user.", "Das Paneldeck-Fenster hat nicht rechtzeitig geantwortet (beschäftigt oder hängt). Warte kurz und versuche es noch einmal; wiederholt es sich, sag es dem Nutzer."),
    r("busy", "busy", true, "The target is busy. Wait (details.retry_after_ms when given), then try once more.", "Das Ziel ist beschäftigt. Warte (details.retry_after_ms, wenn angegeben), dann versuche es noch einmal."),
    r("busy", "too_many_questions", true, "You already have too many open ownership questions. Wait for the user's decisions (call request_ownership again later) or withdraw one with release_ownership.", "Du hast schon zu viele offene Besitz-Fragen. Warte auf die Entscheidungen des Nutzers (request_ownership später erneut) oder zieh eine mit release_ownership zurück."),
    r("busy", "question_open", true, "Your earlier question is still open (one per agent), or too many questions wait. Wait with ask_user and ask_id, or withdraw it.", "Deine frühere Frage ist noch offen (eine je Agent), oder es warten zu viele Fragen. Warte mit ask_user und ask_id oder zieh sie zurück."),
    r("not_found", "unknown_ask", false, "This ask_id is unknown: withdrawn, older than 30 minutes, from an earlier start of Paneldeck, or another agent's. Ask again if you still need it.", "Diese ask_id ist unbekannt: zurückgezogen, älter als 30 Minuten, aus einem früheren Start von Paneldeck oder von einem anderen Agenten. Frag erneut, wenn du es noch brauchst."),
    r("busy", "session_busy", true, "Something runs in the session, or Paneldeck cannot tell. Wait until it is ready, or pass force: true if ending it is right.", "In der Sitzung läuft etwas, oder Paneldeck kann es nicht erkennen. Warte, bis sie bereit ist, oder gib force: true an, wenn Beenden richtig ist."),
    r("busy", "too_many_requests", true, "Too many calls run at the same time (at most 8). Wait until running calls finish or cancel them, then try again.", "Zu viele Aufrufe laufen gleichzeitig (höchstens 8). Warte, bis laufende Aufrufe fertig sind, oder brich sie ab, dann versuche es erneut."),
    r("internal", "internal", false, "An internal error in Paneldeck. Do not loop; tell the user.", "Ein interner Fehler in Paneldeck. Nicht in einer Schleife wiederholen; sag es dem Nutzer."),
    r("internal", "hub_not_ready", true, "Paneldeck is starting or closing. Wait a few seconds and try again.", "Paneldeck startet gerade oder wird beendet. Warte ein paar Sekunden und versuche es erneut."),
    // ---- Sitzungen
    r("permission_pending", "permission_pending", true, "The session waits for the user's approval decision. Never answer it yourself; wait (wait_for_status) or tell the user.", "Die Sitzung wartet auf die Freigabe-Entscheidung des Nutzers. Beantworte sie nie selbst; warte (wait_for_status) oder sag es dem Nutzer."),
    r("input_not_empty", "input_not_empty", true, "The user has unsent text in the input line. Use queue_prompt (it waits until the line is empty) or ask the user.", "Der Nutzer hat ungesendeten Text in der Eingabezeile. Nutze queue_prompt (wartet, bis die Zeile leer ist) oder frag den Nutzer."),
    r("input_not_empty", "queue_if_input_empty", true, "You asked queue_prompt to queue only while the input line is empty (if_input_empty), and the user has unsent text there; nothing was queued. Try again later, or call without if_input_empty to let it wait.", "Du wolltest mit queue_prompt nur bei leerer Eingabezeile einreihen (if_input_empty), und der Nutzer hat dort ungesendeten Text; nichts wurde eingereiht. Versuche es später erneut oder rufe ohne if_input_empty auf, dann wartet der Prompt."),
    r("input_not_empty", "not_own_draft", false, "The text in the input line is not (only) yours; you never delete text of the user or of another agent. Ask the user.", "Der Text in der Eingabezeile ist nicht (nur) von dir; du löschst nie Text des Nutzers oder eines anderen Agenten. Frag den Nutzer."),
    r("admin_profile", "admin_profile", false, "Administrator profiles and sessions running as administrator cannot be used by agents. Pick another shell, profile or session.", "Administrator-Profile und Sitzungen, die als Administrator laufen, sind für Agenten nicht nutzbar. Wähle eine andere Shell, ein anderes Profil oder eine andere Sitzung."),
    r("spawn_failed", "spawn_failed", false, "The session or model could not be started (e.g. shell or folder missing). Tell the user the message.", "Die Sitzung oder das Modell ließ sich nicht starten (z. B. Shell oder Ordner fehlt). Nenne dem Nutzer die Meldung."),
    r("session_not_running", "session_not_running", false, "The session is not running. Choose a running session (list_sessions).", "Die Sitzung läuft nicht. Wähle eine laufende Sitzung (list_sessions)."),
    r("session_exited", "session_exited", false, "The process of this session has ended. Use another session or create one.", "Der Prozess dieser Sitzung ist beendet. Nimm eine andere Sitzung oder lege eine an."),
    r("session_closed", "session_closed", false, "The session was closed while the call ran.", "Die Sitzung wurde geschlossen, während der Aufruf lief."),
    r("not_claude", "not_claude", false, "This needs a Claude session or a chat; the session is neither.", "Dafür braucht es eine Claude-Sitzung oder einen Chat; die Sitzung ist keins von beiden."),
    r("not_a_terminal", "not_a_terminal", false, "The session is a chat, not a terminal. Use read_chat or send_chat_message.", "Die Sitzung ist ein Chat, kein Terminal. Nutze read_chat oder send_chat_message."),
    r("not_a_chat", "not_a_chat", false, "The session is a terminal, not a chat. Use the terminal tools.", "Die Sitzung ist ein Terminal, kein Chat. Nutze die Terminal-Werkzeuge."),
    r("claude_session", "claude_session", false, "Claude sessions have no command line for run_command. Use queue_prompt or send_text.", "Claude-Sitzungen haben keine Befehlszeile für run_command. Nutze queue_prompt oder send_text."),
    r("claude_mode_off", "claude_mode_off", false, "Paneldeck's Claude mode is switched off. Tell the user.", "Der Claude-Modus von Paneldeck ist aus. Sag es dem Nutzer."),
    r("status_unavailable", "status_unavailable", false, "No status is available (Claude mode or its hooks are off). Read the terminal instead.", "Es gibt keinen Status (Claude-Modus oder seine Hooks sind aus). Lies stattdessen das Terminal."),
    r("no_shell_integration", "no_shell_integration", false, "Shell integration is off, so run_command cannot see where a command ends. Use send_text and read_terminal.", "Die Shell-Integration ist aus, run_command erkennt das Ende eines Befehls nicht. Nutze send_text und read_terminal."),
    r("fullscreen_program", "fullscreen_program", false, "A full-screen program runs in the session. Use read_terminal with screen = true and send_keys.", "In der Sitzung läuft ein Vollbildprogramm. Nutze read_terminal mit screen = true und send_keys."),
    r("no_model", "no_model", false, "No LLM server or model is set up for chats (Settings → Models). Tell the user.", "Für Chats ist kein LLM-Server oder Modell eingerichtet (Einstellungen → Modelle). Sag es dem Nutzer."),
    // ---- Fenster (#574)
    r("window_not_found", "window_not_found", false, "No open Paneldeck window has this window_id; nothing was created or opened. Look the numbers up with list_windows, or leave window_id out to use your own window.", "Kein offenes Paneldeck-Fenster hat diese window_id; es wurde nichts angelegt oder geöffnet. Sieh die Nummern mit list_windows nach oder lass window_id weg, dann gilt dein eigenes Fenster."),
    // ---- Screenshots
    r("window_hidden", "window_hidden", true, "The Paneldeck window is minimized or in the tray. Ask the user to show it, then try again.", "Das Paneldeck-Fenster ist minimiert oder im Tray. Bitte den Nutzer, es anzuzeigen, dann erneut versuchen."),
    r("not_visible", "not_visible", true, "The session is not shown (or something covers it). Call focus_session first, then try again.", "Die Sitzung ist nicht zu sehen (oder etwas liegt darüber). Rufe zuerst focus_session auf, dann erneut versuchen."),
    r("screenshot_timeout", "screenshot_timeout", true, "No image came from the window. Try again.", "Vom Fenster kam kein Bild. Versuche es erneut."),
    r("empty_image", "empty_image", true, "The screenshot was empty. Make sure the window is visible and try again.", "Der Screenshot war leer. Sorge dafür, dass das Fenster sichtbar ist, und versuche es erneut."),
];

/// Hinweis für Codes ohne eigenen Eintrag (Ticket-, Editor-, Zeit-Codes …): die Meldung nennt den Grund.
const GENERIC_EN: &str = "Read the message: fix the call if it names a field or value, otherwise tell the user. Do not repeat the same call unchanged.";
const GENERIC_DE: &str = "Lies die Meldung: korrigiere den Aufruf, wenn sie ein Feld oder einen Wert nennt, sonst sag es dem Nutzer. Wiederhole den Aufruf nicht unverändert.";

/// Trennzeichen der Markierung am Anfang einer Meldung (ASCII „Unit Separator“, kommt in Meldungen sonst nicht vor).
pub const MARK: char = '\u{1f}';

/// Fehler mit Grund: `(code, Meldung mit Markierung)`. Der Grund muss in [`TABLE`] stehen (Test).
pub fn er(code: &str, reason: &str, msg: impl Into<String>) -> (String, String) {
    (code.to_string(), tag(reason, msg))
}

/// Meldung mit vorangestellter Markierung des Grundes. Eine schon markierte Meldung behält ihren ersten Grund.
pub fn tag(reason: &str, msg: impl Into<String>) -> String {
    let msg = msg.into();
    if split(&msg).0.is_some() || !valid_reason(reason) {
        return msg;
    }
    format!("{MARK}{reason}{MARK}{msg}")
}

/// (Grund, Meldung ohne Markierung).
pub fn split(message: &str) -> (Option<&str>, &str) {
    if let Some(rest) = message.strip_prefix(MARK) {
        if let Some((reason, msg)) = rest.split_once(MARK) {
            if valid_reason(reason) {
                return (Some(reason), msg);
            }
        }
    }
    (None, message)
}

/// Meldung ohne Markierung (für Anzeige, Protokoll und Chats).
pub fn strip(message: &str) -> &str {
    split(message).1
}

/// snake_case, 1–40 Zeichen.
fn valid_reason(r: &str) -> bool {
    !r.is_empty() && r.len() <= 40 && r.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Eintrag für Code und Grund.
pub fn lookup(code: &str, reason: &str) -> Option<&'static Reason> {
    TABLE.iter().find(|r| r.code == code && r.reason == reason)
}

/// Was die Antwort über einen Fehler sagt (außer Code und Meldung).
#[derive(Clone, Debug, PartialEq)]
pub struct Fields {
    pub reason: String,
    pub hint: String,
    pub retryable: bool,
}

/// `reason`, `hint` (in `lang`) und `retryable` eines Fehlers: der markierte Grund, sonst `reason == code`; Hinweis und
/// `retryable` aus [`TABLE`] (besonderer Grund, sonst der Eintrag des Codes, sonst allgemein).
pub fn fields(code: &str, message: &str, lang: Lang) -> Fields {
    let reason = split(message).0.unwrap_or(code);
    let def = lookup(code, reason).or_else(|| lookup(code, code));
    let hint = match (def, lang) {
        (Some(d), Lang::De) => d.hint_de,
        (Some(d), Lang::En) => d.hint_en,
        (None, Lang::De) => GENERIC_DE,
        (None, Lang::En) => GENERIC_EN,
    };
    Fields { reason: reason.to_string(), hint: hint.to_string(), retryable: def.is_some_and(|d| d.retryable) }
}

/// Die Tabelle als Markdown-Liste für `get_instructions` (Thema `errors`).
pub fn table_text(lang: Lang) -> String {
    let mut out = String::new();
    for r in TABLE {
        let hint = if lang == Lang::De { r.hint_de } else { r.hint_en };
        let retry = match (r.retryable, lang) {
            (true, Lang::De) => "wiederholbar",
            (true, Lang::En) => "retryable",
            (false, _) => "",
        };
        let name = if r.reason == r.code { format!("`{}`", r.code) } else { format!("`{}` / `{}`", r.code, r.reason) };
        if retry.is_empty() {
            out.push_str(&format!("- {name}: {hint}\n"));
        } else {
            out.push_str(&format!("- {name} ({retry}): {hint}\n"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_travel_in_the_message_and_come_off_again() {
        let (code, msg) = er("forbidden", "level", "nope");
        assert_eq!(code, "forbidden");
        assert_eq!(split(&msg), (Some("level"), "nope"));
        assert_eq!(strip(&msg), "nope");
        // ohne Markierung bleibt alles, wie es ist
        assert_eq!(split("plain"), (None, "plain"));
        assert_eq!(strip("plain"), "plain");
        // der erste Grund gewinnt, ungültige Gründe werden nicht gesetzt
        assert_eq!(split(&tag("own_session", msg.clone())).0, Some("level"));
        assert_eq!(tag("Not Valid", "x"), "x");
        // eine kaputte Markierung bleibt Text
        let broken = format!("{MARK}ohne Ende");
        assert_eq!(split(&broken), (None, broken.as_str()));
        // Einzelheiten (`mcp::with_details`) bleiben hinter der Meldung
        let d = crate::mcp::with_details("x", &serde_json::json!({"a": 1}));
        assert!(strip(&tag("level", d.clone())) == d);
    }

    #[test]
    fn fields_fall_back_to_the_code_and_then_to_a_generic_hint() {
        let f = fields("forbidden", &tag("level", "m"), Lang::En);
        assert_eq!((f.reason.as_str(), f.retryable), ("level", false));
        assert!(f.hint.contains("Control"));
        // ohne Grund: reason = code
        let f = fields("busy", "m", Lang::En);
        assert_eq!((f.reason.as_str(), f.retryable), ("busy", true));
        // Grund, den die Tabelle für diesen Code nicht kennt: Hinweis des Codes
        let f = fields("timeout", &tag("whatever", "m"), Lang::De);
        assert_eq!(f.reason, "whatever");
        assert_eq!(f.hint, lookup("timeout", "timeout").unwrap().hint_de);
        // unbekannter Code: allgemein, nicht wiederholbar
        let f = fields("transition_not_allowed", "m", Lang::En);
        assert_eq!((f.reason.as_str(), f.retryable, f.hint.as_str()), ("transition_not_allowed", false, GENERIC_EN));
        assert_eq!(fields("x", "m", Lang::De).hint, GENERIC_DE);
    }

    #[test]
    fn the_table_is_well_formed() {
        let mut seen = std::collections::HashSet::new();
        for r in TABLE {
            assert!(seen.insert((r.code, r.reason)), "doppelt: {} / {}", r.code, r.reason);
            assert!(valid_reason(r.code) && valid_reason(r.reason), "{} / {}", r.code, r.reason);
            assert!(!r.hint_en.trim().is_empty() && !r.hint_de.trim().is_empty() && r.hint_en != r.hint_de, "{} / {}", r.code, r.reason);
            assert!(!r.hint_en.chars().any(|c| "äöüÄÖÜß„“".contains(c)), "Englisch enthält Deutsch: {} / {}", r.code, r.reason);
            // je Code gibt es den Eintrag ohne besonderen Grund, und er steht vor den besonderen
            let first = TABLE.iter().position(|x| x.code == r.code).unwrap();
            assert_eq!(TABLE[first].reason, r.code, "{}: zuerst der Eintrag reason == code", r.code);
        }
        let t = table_text(Lang::En);
        assert!(t.contains("- `forbidden` / `level`: ") && t.contains("- `busy` (retryable): "));
        assert!(table_text(Lang::De).contains("(wiederholbar)"));
    }

    /// Jedes Paar `errors::er("code", "reason", …)` im Quelltext steht in [`TABLE`], und jeder Eintrag der Tabelle steht in
    /// der Doku (EN und DE, Tabelle „Error reasons“/„Fehlergründe“: eine Zeile mit `code` und `reason`).
    #[test]
    fn every_reason_in_the_source_is_in_the_table_and_the_docs() {
        let sources: &[(&str, &str)] = &[
            ("mcp.rs", include_str!("mcp.rs")),
            ("mcp_guide.rs", include_str!("mcp_guide.rs")),
            ("hooks.rs", include_str!("hooks.rs")),
            ("access.rs", include_str!("access.rs")),
            ("app/mcp.rs", include_str!("app/mcp.rs")),
            ("app/mcp/access.rs", include_str!("app/mcp/access.rs")),
            ("app/mcp/agent.rs", include_str!("app/mcp/agent.rs")),
            ("app/mcp/bg.rs", include_str!("app/mcp/bg.rs")),
            ("app/mcp/owner.rs", include_str!("app/mcp/owner.rs")),
            ("app/mcp/selfinfo.rs", include_str!("app/mcp/selfinfo.rs")),
            ("app/mcp/sessinfo.rs", include_str!("app/mcp/sessinfo.rs")),
            ("app/mcp/convenience.rs", include_str!("app/mcp/convenience.rs")),
            ("app/mcp/handsoff.rs", include_str!("app/mcp/handsoff.rs")),
            ("app/mcp/ask_user.rs", include_str!("app/mcp/ask_user.rs")),
            ("app/mcp/events.rs", include_str!("app/mcp/events.rs")),
            ("app/mcp/procs.rs", include_str!("app/mcp/procs.rs")),
            ("app/mcp/restart.rs", include_str!("app/mcp/restart.rs")),
            ("app/mcp/session_tools.rs", include_str!("app/mcp/session_tools.rs")),
            ("app/mcp/wave2.rs", include_str!("app/mcp/wave2.rs")),
            ("mcp_wave2.rs", include_str!("mcp_wave2.rs")),
            ("app/taint.rs", include_str!("app/taint.rs")),
            ("commands/mod.rs", include_str!("commands/mod.rs")),
        ];
        let lit = |s: &str| -> Option<(String, usize)> {
            let s0 = s.trim_start();
            let skip = s.len() - s0.len();
            let rest = s0.strip_prefix('"')?;
            let end = rest.find('"')?;
            Some((rest[..end].to_string(), skip + end + 2))
        };
        // Aufrufe mit (Code, Grund) als Literale: `errors::er(`, `mcp_err_r(` (Hub) und `e(` (`mcp::check_access`).
        let pats = ["errors::er(", "mcp_err_r(", "e("];
        let mut used = Vec::new();
        for (file, src) in sources {
            // Testcode zählt nicht.
            let src = src.split("#[cfg(test)]").next().unwrap_or(src);
            for pat in pats {
                let mut rest = src;
                while let Some(i) = rest.find(pat) {
                    let before = rest[..i].chars().last();
                    rest = &rest[i + pat.len()..];
                    if pat == "e(" && before.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == ':') {
                        continue;
                    }
                    // Nur Aufrufe mit zwei Text-Literalen (Definitionen und Weiterreichen mit Variablen zählen nicht).
                    let Some((code, n)) = lit(rest) else { continue };
                    let Some(after) = rest[n..].trim_start().strip_prefix(',') else { continue };
                    let Some((reason, _)) = lit(after) else { continue };
                    if !valid_reason(&code) || !valid_reason(&reason) {
                        continue;
                    }
                    used.push((file.to_string(), code, reason));
                }
            }
        }
        assert!(used.len() >= 10, "zu wenige Fundstellen – Muster kaputt? {used:?}");
        for (file, code, reason) in &used {
            assert!(lookup(code, reason).is_some(), "{file}: {code} / {reason} fehlt in mcp::errors::TABLE");
        }
        for (lang, doc) in [("en", include_str!("../docs/en/agent-interface.md")), ("de", include_str!("../docs/de/agent-interface.md"))] {
            for r in TABLE {
                let (c, rs) = (format!("`{}`", r.code), format!("`{}`", r.reason));
                assert!(doc.lines().any(|l| l.starts_with('|') && l.contains(&c) && l.contains(&rs)), "docs/{lang}/agent-interface.md: Zeile für {} / {} fehlt", r.code, r.reason);
            }
        }
    }
}
