//! Tastenkürzel: Standardbelegung, Parsen und Formatieren ("Ctrl+Shift+T").
//!
//! macOS (CLAUDE.md "macOS-Regeln"): `Mod` is the primary modifier of app shortcuts – Cmd on macOS, Ctrl elsewhere.
//! Defaults use `Mod`; settings store what the platform pressed (`Ctrl+…` on Windows/Linux, `Cmd+…` on macOS, a real
//! Ctrl on macOS stays `Ctrl`). Match app commands with [`CMD`] / [`is_cmd`], never with `Modifiers::CTRL` or
//! `modifiers.ctrl` – on macOS Ctrl belongs to the program in the terminal. Show shortcuts with [`pretty`] (`⇧⌘T` on
//! macOS). Every function with platform-dependent output has a `*_for(…, mac)` twin that is tested on every platform.

use eframe::egui::{Event, Key, Modifiers};

/// Running on macOS?
pub const MAC: bool = cfg!(target_os = "macos");

/// The primary modifier of app shortcuts as an egui pattern (for `consume_key`/`matches_exact`): Cmd on macOS, Ctrl
/// elsewhere. Also what tests put into key events for "the user pressed Mod".
pub const CMD: Modifiers = cmd_for(MAC);

/// What egui reports while the user holds the primary modifier (for key events in tests): Cmd on macOS, Ctrl (with
/// `command`) elsewhere.
pub const CMD_PRESSED: Modifiers = if MAC { CMD } else { Modifiers { alt: false, ctrl: true, shift: false, mac_cmd: false, command: true } };

/// [`CMD`] for the given platform.
pub const fn cmd_for(mac: bool) -> Modifiers {
    if mac { Modifiers { alt: false, ctrl: false, shift: false, mac_cmd: true, command: true } } else { Modifiers::CTRL }
}

/// Is the primary modifier held (Cmd on macOS, Ctrl elsewhere)? For clicks and checks outside `consume_key`.
pub fn is_cmd(m: &Modifiers) -> bool {
    is_cmd_for(m, MAC)
}

/// [`is_cmd`] for the given platform.
pub fn is_cmd_for(m: &Modifiers, mac: bool) -> bool {
    if mac { m.mac_cmd } else { m.ctrl }
}

/// How specific a shortcut is (number of modifiers) – more specific ones are matched first.
pub fn weight(m: &Modifiers) -> u8 {
    m.ctrl as u8 + m.shift as u8 + m.alt as u8 + m.mac_cmd as u8
}

/// Defaults that differ on macOS, because the system or the app menu owns the key there: Cmd+Shift+Q logs out, Cmd+1/2
/// switch projects (as in Ame; Cmd+Shift+3/4/5 are screenshots), Cmd+Q quits. Option+arrows (with Shift) move by word in
/// every Mac text field, so back/forward and extend/shrink selection use Ctrl+Cmd+arrows (as in Xcode and VS Code).
pub const MAC_DEFAULTS: &[(&str, &str)] = &[
    ("queue", "Mod+Shift+U"),
    ("mode_terminals_alt", ""),
    ("mode_local_ai_alt", ""),
    ("ed_hover", "F1"),
    ("ed_back", "Mod+Ctrl+Left"),
    ("ed_forward", "Mod+Ctrl+Right"),
    ("ed_extend_selection", "Mod+Ctrl+Shift+Right"),
    ("ed_shrink_selection", "Mod+Ctrl+Shift+Left"),
];

/// Default shortcut of `id` on this platform (empty = none or unknown id).
pub fn default(id: &str) -> &'static str {
    default_for(id, MAC)
}

/// [`default`] for the given platform.
pub fn default_for(id: &str, mac: bool) -> &'static str {
    let over = if mac { MAC_DEFAULTS.iter().find(|(i, _)| *i == id) } else { None };
    over.or_else(|| DEFAULTS.iter().find(|(i, _)| *i == id)).map(|(_, d)| *d).unwrap_or("")
}

/// A UI text that names shortcuts the Windows way ("Strg+Umschalt+P", "Ctrl+click", "Strg+Alt+Pfeile") as shown on
/// this platform: unchanged on Windows/Linux, with Mac symbols on macOS ("⇧⌘P", "⌘-click", "⌥⌘-Pfeile"). Ctrl stays Ctrl
/// (⌃) where it is the same key on a Mac: Ctrl+C (interrupt), Ctrl+Tab, Ctrl+Space, Ctrl+U. Prefer [`pretty`] with the
/// binding for rebindable shortcuts; use this for fixed keys in prose.
pub fn shown(text: &str) -> String {
    shown_for(text, MAC)
}

/// [`shown`] for the given platform.
pub fn shown_for(text: &str, mac: bool) -> String {
    if !mac {
        return text.to_string();
    }
    const MODS: [&str; 5] = ["Strg+", "Ctrl+", "Alt+", "Umschalt+", "Shift+"];
    const END: &[char] = &[')', ',', '.', ';', ':', '!', '?', '“', '”', '„', '"', '»', '«'];
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        // A shortcut starts at a modifier that is not glued to a word before it.
        let start = MODS.iter().filter_map(|m| rest.find(m)).filter(|&i| i == 0 || !rest[..i].chars().next_back().is_some_and(char::is_alphanumeric)).min();
        let Some(i) = start else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..i]);
        let mut s = &rest[i..];
        let (mut ctrl, mut alt, mut shift) = (false, false, false);
        while let Some(m) = MODS.iter().find(|m| s.starts_with(**m)) {
            match *m {
                "Strg+" | "Ctrl+" => ctrl = true,
                "Alt+" => alt = true,
                _ => shift = true,
            }
            s = &s[m.len()..];
        }
        let len = s.find(|c: char| c.is_whitespace()).unwrap_or(s.len());
        let mut key = &s[..len];
        while let Some(c) = key.chars().next_back().filter(|c| END.contains(c) && key.chars().count() > 1) {
            key = &key[..key.len() - c.len_utf8()];
        }
        if key.is_empty() {
            // "Strg+" without a key: keep the text as it is.
            let skipped = rest.len() - s.len();
            out.push_str(&rest[i..skipped]);
            rest = s;
            continue;
        }
        let consumed = key.len();
        let plain_ctrl = ctrl && !alt && !shift;
        // Ctrl is the same key on a Mac here (⌃); every other Ctrl is the primary modifier (⌘).
        let real_ctrl = plain_ctrl && matches!(key, "C" | "Tab" | "Leertaste" | "Space" | "U");
        let cmd = ctrl && !real_ctrl;
        // Ctrl+Shift+1…9 is the project switch: Cmd+1…9 on macOS (`project_switch_mods`).
        let shift = shift && !(ctrl && !alt && key.starts_with(|c: char| c.is_ascii_digit()));
        // Replace is Cmd+Option+F on macOS (Cmd+H hides the app).
        let (alt, key) = if plain_ctrl && key == "H" { (true, "F") } else { (alt, key) };
        let mut sym = String::new();
        for (on, s) in [(real_ctrl, "⌃"), (alt, "⌥"), (shift, "⇧"), (cmd, "⌘")] {
            if on {
                sym.push_str(s);
            }
        }
        let k = match key {
            "Enter" | "Eingabe" => "↩",
            "Tab" => "⇥",
            other => other,
        };
        // Words ("Klick", "click", "Pfeile", "Leertaste") get a hyphen, keys follow the symbols directly.
        let word = k.chars().count() > 1 && k.chars().all(char::is_alphabetic);
        out.push_str(&sym);
        if word {
            out.push('-');
        }
        out.push_str(k);
        rest = &s[consumed..];
    }
    bare_ctrl(&out)
}

/// The key named on its own in prose ("while Ctrl is held", "Strg-Klick", "Strg/Umschalt + Klick") is Cmd on macOS as
/// well. "Strg+…"/"Ctrl+…" is left alone ([`shown_for`] has already replaced real shortcuts).
fn bare_ctrl(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = ["Strg", "Ctrl"].iter().filter_map(|w| rest.find(w)).min() {
        let (before, after) = (&rest[..i], &rest[i + 4..]);
        let glued = before.chars().next_back().is_some_and(char::is_alphanumeric) || after.chars().next().is_some_and(|c| c.is_alphanumeric() || c == '+');
        out.push_str(before);
        out.push_str(if glued { &rest[i..i + 4] } else { "⌘" });
        rest = after;
    }
    out.push_str(rest);
    out
}

/// Modifiers of the fixed project switch (1–9): Cmd+digit on macOS, Ctrl+Shift+digit elsewhere.
pub fn project_switch_mods() -> Modifiers {
    if MAC { CMD } else { Modifiers::CTRL | Modifiers::SHIFT }
}

/// Text of the project switch shortcut for project `n` (1–9), shown like [`pretty`].
pub fn project_switch_text(n: usize, de: bool) -> String {
    pretty(&format!("{}+{n}", if MAC { "Mod" } else { "Mod+Shift" }), de)
}

/// (Kennung, Standardkürzel); `Mod` = Cmd on macOS, Ctrl elsewhere. Platform differences: [`MAC_DEFAULTS`], read with
/// [`default`].
pub const DEFAULTS: &[(&str, &str)] = &[
    ("new", "Mod+Shift+T"),
    ("split_r", "Mod+Shift+D"),
    ("split_d", "Mod+Shift+E"),
    ("hide", "Mod+Shift+W"),
    ("rename", "Mod+Shift+R"),
    ("palette", "Mod+Shift+P"),
    ("search", "Mod+Shift+F"),
    ("broadcast", "Mod+Shift+B"),
    ("notes", "Mod+Shift+N"),
    ("files", "Mod+Shift+O"),
    ("editor", "Mod+Shift+K"),
    ("diff", "Mod+Shift+H"),
    ("queue", "Mod+Shift+Q"),
    ("composer", "Mod+Shift+M"),
    ("search_all", "Mod+Shift+G"),
    ("prev_cmd", "Mod+Shift+Up"),
    ("next_cmd", "Mod+Shift+Down"),
    ("next", "Ctrl+Tab"),
    ("prev", "Ctrl+Shift+Tab"),
    // Reiterwechsel der Fensterleiste (nicht Strg+Alt+Zahl: das ist AltGr auf deutschen Tastaturen). Die Zahlen folgen der
    // Reihenfolge der Reiter oben (#555): Terminals, Local AI, Todo, Editor, Zeit.
    ("mode_terminals", "Alt+Shift+1"),
    ("mode_local_ai", "Alt+Shift+2"),
    ("mode_tasks", "Alt+Shift+3"),
    ("mode_editor", "Alt+Shift+4"),
    ("mode_time", "Alt+Shift+5"),
    // Zweite Belegung ohne Alt+Shift (Windows schaltet damit die Eingabesprache um); Strg+1/2 verbraucht der Hub; Strg+3…0 gehen ans Terminal (win32-input-mode, #183).
    // Strg+2 öffnet seit #555 Local AI (vorher Todo); Todo, Editor und Zeit haben keine zweite Belegung.
    ("mode_terminals_alt", "Mod+1"),
    ("mode_local_ai_alt", "Mod+2"),
    ("mode_tasks_alt", ""),
    ("mode_editor_alt", ""),
    ("mode_time_alt", ""),
    // Alle Sitzungen schließen (#156): standardmäßig ohne Kürzel (leer = keins)
    ("close_all", ""),
    // Sitzung neu laden (#169): standardmäßig ohne Kürzel
    ("reload", ""),
    // Editor: Formatieren (#381). Nicht Strg+Alt+Buchstabe – das ist AltGr auf vielen Tastaturen (AltGr+M = µ auf
    // deutschen); Alt+Umschalt+F wie „Dokument formatieren“ in VS Code. Schlüssel sortieren ohne Standard.
    ("ed_format", "Alt+Shift+F"),
    ("ed_minify", "Alt+Shift+M"),
    ("ed_validate", "Alt+Shift+V"),
    ("ed_sort_keys", ""),
    // Zweite Belegung (wie bei `mode_*`): Alt+Umschalt schaltet bei mehreren Eingabesprachen die Sprache um. Strg+Umschalt+I
    // wie „Dokument formatieren“ in VS Code unter Linux.
    ("ed_format_alt", "Mod+Shift+I"),
    ("ed_minify_alt", ""),
    ("ed_validate_alt", ""),
    // Editor: Ohne Aktionen speichern (#383): standardmäßig ohne Kürzel
    ("save_no_actions", ""),
    // Editor (#385): nächste/vorige Änderung im Vergleich und bei den Änderungsmarken – nur im Editor-Reiter.
    ("ed_next_change", "F7"),
    ("ed_prev_change", "Shift+F7"),
    // Editor: mehrere Cursor (#394, 3.3.0) – wie Sublime Text; wirken nur mit dem Schalter *Mehrere Cursor*
    // (Einstellungen → Editor, Standard aus). Strg+Umschalt+D teilt im Terminal Hub weiter rechts (`split_r`), im Editor
    // markiert es mit dem Schalter alle Vorkommen.
    ("ed_next_occurrence", "Mod+D"),
    ("ed_all_occurrences", "Mod+Shift+D"),
    ("ed_soft_undo", "Mod+U"),
    // Kommentar umschalten (#394) mit jedem Cursor; auf deutschen Tastaturen liegt „/“ auf Umschalt+7 (zweite Belegung
    // frei, z. B. Strg+#).
    ("ed_toggle_comment", "Mod+Slash"),
    ("ed_toggle_comment_alt", ""),
    // Smart-Modus (#367): Vervollständigen (für IME-Nutzer umbelegbar), Problemliste, nächstes/voriges Problem.
    ("ed_complete", "Ctrl+Space"),
    ("ed_problems", "Mod+Shift+M"),
    ("ed_next_problem", "F8"),
    ("ed_prev_problem", "Shift+F8"),
    // Smart-Modus, Navigation (#397): Gehe zu Definition, Vorschau, Verweise, zurück/vor – je mit leerer zweiter
    // Belegung (Strg+Klick und die Maus-Seitentasten sind fest).
    ("ed_goto_definition", "F12"),
    ("ed_goto_definition_alt", ""),
    ("ed_peek", "Alt+F12"),
    ("ed_peek_alt", ""),
    ("ed_references", "Shift+F12"),
    ("ed_references_alt", ""),
    ("ed_back", "Alt+Left"),
    ("ed_back_alt", ""),
    ("ed_forward", "Alt+Right"),
    ("ed_forward_alt", ""),
    // Hover am Cursor und Signaturhilfe (#397), je mit leerer zweiter Belegung.
    ("ed_hover", "Mod+Q"),
    ("ed_hover_alt", ""),
    ("ed_signature", "Ctrl+Shift+Space"),
    ("ed_signature_alt", ""),
    // Umbenennen und Quick-Fixes (#397), je mit leerer zweiter Belegung.
    ("ed_rename", "F2"),
    ("ed_rename_alt", ""),
    ("ed_quick_fix", "Mod+Period"),
    ("ed_quick_fix_alt", ""),
    // Sprungliste der Gliederung mit Suche (#397), mit leerer zweiter Belegung.
    ("ed_outline", "Mod+R"),
    ("ed_outline_alt", ""),
    // Symbol im Projekt suchen (#433, wie „Gehe zu Symbol im Arbeitsbereich“ in VS Code; Strg+Alt+Umschalt+N aus JetBrains
    // ist auf deutschen Tastaturen AltGr). Auswahl erweitern/verkleinern (#435): Strg+W ist „Reiter schließen“, daher
    // Alt+Umschalt+→/← wie in VS Code (Alt+Umschalt+↑/↓ bleibt frei, #394). Je mit leerer zweiter Belegung.
    ("ed_symbol_search", "Mod+T"),
    ("ed_symbol_search_alt", ""),
    ("ed_extend_selection", "Alt+Shift+Right"),
    ("ed_extend_selection_alt", ""),
    ("ed_shrink_selection", "Alt+Shift+Left"),
    ("ed_shrink_selection_alt", ""),
    // KI-Vervollständigung von Hand anfragen (#397, standardmäßig ohne Belegung).
    ("ed_ai_complete", ""),
];

/// Fest eingebautes Kürzel „Einstellungen öffnen“ (#413): Strg+Alt+S, nicht umbelegbar und nicht belegbar.
pub const SETTINGS_FIXED: &str = "Ctrl+Alt+S";

/// Ist das die feste Kombination Strg+Alt+S (genau diese Modifikatoren)? Für sie gibt es keine eigene Belegung.
pub fn is_reserved(m: Modifiers, k: Key) -> bool {
    k == Key::S && m.ctrl && m.alt && !m.shift && !m.mac_cmd
}

/// Wirksame Belegung eines Kürzels: gespeicherter Text (falls vorhanden und lesbar), sonst Standard. Eine gespeicherte
/// Belegung ohne Strg/Alt (#256) oder auf dem festen Strg+Alt+S (#413) wirkt nicht (`None`), ohne Fehler.
pub fn effective(stored: Option<&str>, id: &str) -> Option<(Modifiers, Key)> {
    match stored.and_then(parse) {
        Some((m, k)) => (usable(m, k) && !is_reserved(m, k)).then_some((m, k)),
        None => parse(default(id)),
    }
}

/// Ergebnis der Tastenaufnahme in den Einstellungen.
#[derive(Debug, PartialEq, Eq)]
pub enum Capture {
    Accept,
    /// Ohne Strg/Alt (#256).
    NeedsCtrlAlt,
    /// Strg+Alt+S ist fest für die Einstellungen (#413).
    Reserved,
}

pub fn capture_verdict(m: Modifiers, k: Key) -> Capture {
    if is_reserved(m, k) {
        Capture::Reserved
    } else if !usable(m, k) {
        Capture::NeedsCtrlAlt
    } else {
        Capture::Accept
    }
}

/// Fest eingebautes Strg+Alt+S (#413) aus den Ereignissen des Bilds nehmen. `Some(wiederholt)`, wenn es ausgelöst hat
/// (das Tastenereignis ist dann entfernt, das Terminal bekommt nichts); `wiederholt` = Taste gehalten, nur verbrauchen.
/// Strg+Alt ist unter Windows AltGr: Liefert die Taste mit der Belegung ein Zeichen (Polnisch AltGr+S = „ś“), kommt es als
/// `Event::Text` direkt nach der Taste – oder (linkes Strg+Alt, kein Text von egui-winit) als Zeichen von `layout_char`.
/// Dann wird getippt statt die Einstellungen zu öffnen, und die Ereignisse bleiben unberührt.
///
/// `swallow_release`: Merker je Fenster. Nach dem Auslösen wird auch das passende Loslassen von S entfernt (egal mit
/// welchen Modifikatoren – Strg/Alt können zuerst losgelassen werden, ggf. erst in einem späteren Bild), sonst bekäme
/// ein Terminal mit Kitty-Ereignistypen ein Loslassen ohne Drücken. `layout_char` bekommt die physische Taste des
/// Ereignisses (Dvorak/Colemak: nicht die US-Position von S), ersatzweise `Key::S`.
pub fn take_settings_hotkey(events: &mut Vec<Event>, swallow_release: &mut bool, layout_char: impl Fn(Key) -> Option<String>) -> Option<bool> {
    let fired = take_press(events, layout_char);
    if fired.is_some() {
        *swallow_release = true;
    }
    // Kam das Loslassen nie an (z. B. im Einstellungsfenster, das danach den Fokus hat), beendet das nächste normale
    // Drücken von S den Merker – sonst verlöre dieser spätere Tastendruck sein Loslassen.
    if *swallow_release && fired.is_none() {
        let press = events.iter().position(|e| matches!(e, Event::Key { key: Key::S, pressed: true, .. }));
        let release = events.iter().position(|e| matches!(e, Event::Key { key: Key::S, pressed: false, .. }));
        if press.is_some_and(|p| release.is_none_or(|r| p < r)) {
            *swallow_release = false;
        }
    }
    if *swallow_release {
        if let Some(r) = events.iter().position(|e| matches!(e, Event::Key { key: Key::S, pressed: false, .. })) {
            events.remove(r);
            *swallow_release = false;
        }
    }
    fired
}

fn take_press(events: &mut Vec<Event>, layout_char: impl Fn(Key) -> Option<String>) -> Option<bool> {
    let pos = events.iter().position(|e| matches!(e, Event::Key { key: Key::S, pressed: true, modifiers, .. } if is_reserved(*modifiers, Key::S)))?;
    let text_follows = events[pos + 1..]
        .iter()
        .take_while(|e| !matches!(e, Event::Key { pressed: true, .. }))
        .any(|e| matches!(e, Event::Text(t) if !t.is_empty() && t.chars().all(|c| !c.is_control())));
    let physical = match &events[pos] {
        Event::Key { physical_key: Some(p), .. } => *p,
        _ => Key::S,
    };
    if text_follows || layout_char(physical).is_some() {
        return None;
    }
    let Event::Key { repeat, .. } = events.remove(pos) else { return None };
    Some(repeat)
}

/// Kürzel, die im Editor eine andere Belegung des Terminal Hub überdecken dürfen (#394: Strg+Umschalt+D markiert im
/// Editor alle Vorkommen, im Terminal Hub teilt es rechts).
pub const EDITOR_OVERRIDES: &[(&str, &str)] = &[("ed_all_occurrences", "split_r"), ("ed_problems", "composer")];

/// Kürzel, die in jedem Bereich gelten (Reiterwechsel) – die übrigen nur im Terminal-Bereich.
pub fn is_global(id: &str) -> bool {
    id.starts_with("mode_")
}

/// Kürzel nur des Editor-Reiters (Formatieren #381, *Ohne Aktionen speichern* #383, …) – dort ausgewertet; der
/// Terminal-Bereich lässt diese Tasten den Terminals.
pub fn is_editor(id: &str) -> bool {
    id.starts_with("ed_") || id == "save_no_actions"
}

pub fn label(id: &str, de: bool) -> &'static str {
    let (d, e) = match id {
        "new" => ("Neue Sitzung", "New session"),
        "split_r" => ("Bereich rechts teilen", "Split pane right"),
        "split_d" => ("Bereich darunter teilen", "Split pane below"),
        "hide" => ("Bereich minimieren", "Minimize pane"),
        "rename" => ("Sitzung umbenennen", "Rename session"),
        "palette" => ("Befehle (Palette)", "Commands (palette)"),
        "search" => ("Im Verlauf suchen", "Search scrollback"),
        "broadcast" => ("Broadcast an/aus", "Toggle broadcast"),
        "notes" => ("Notizen", "Notes"),
        "files" => ("Dateibaum", "File tree"),
        "editor" => ("CLAUDE.md / Claude-Dateien", "CLAUDE.md / Claude files"),
        "diff" => ("Änderungen (Diff)", "Changes (diff)"),
        "queue" => ("Warteschlange der Sitzung", "Session queue"),
        "composer" => ("Prompt-Composer", "Prompt composer"),
        "search_all" => ("Alle Sitzungen durchsuchen", "Search all sessions"),
        "prev_cmd" => ("Zum vorherigen Befehl springen", "Jump to previous command"),
        "next_cmd" => ("Zum nächsten Befehl springen", "Jump to next command"),
        "next" => ("Nächste Sitzung", "Next session"),
        "prev" => ("Vorherige Sitzung", "Previous session"),
        "mode_terminals" => ("Reiter „Terminal Hub“", "“Terminal Hub” tab"),
        "mode_tasks" => ("Reiter „Todo-Liste“", "“Todo list” tab"),
        "mode_terminals_alt" => ("Reiter „Terminal Hub“ (zweite Belegung)", "“Terminal Hub” tab (alternative)"),
        "mode_tasks_alt" => ("Reiter „Todo-Liste“ (zweite Belegung)", "“Todo list” tab (alternative)"),
        "mode_editor" => ("Reiter „Editor“", "“Editor” tab"),
        "mode_editor_alt" => ("Reiter „Editor“ (zweite Belegung)", "“Editor” tab (alternative)"),
        "mode_time" => ("Reiter „Zeit“", "“Time” tab"),
        "mode_time_alt" => ("Reiter „Zeit“ (zweite Belegung)", "“Time” tab (alternative)"),
        "mode_local_ai" => ("Reiter „Local AI“", "“Local AI” tab"),
        "mode_local_ai_alt" => ("Reiter „Local AI“ (zweite Belegung)", "“Local AI” tab (alternative)"),
        "close_all" => ("Alle Sitzungen schließen", "Close all sessions"),
        "reload" => ("Sitzung neu laden", "Reload session"),
        "ed_format" => ("Editor: JSON/XML formatieren", "Editor: format JSON/XML"),
        "ed_minify" => ("Editor: JSON/XML minifizieren", "Editor: minify JSON/XML"),
        "ed_validate" => ("Editor: JSON/XML prüfen", "Editor: validate JSON/XML"),
        "ed_sort_keys" => ("Editor: JSON-Schlüssel sortieren", "Editor: sort JSON keys"),
        "ed_format_alt" => ("Editor: JSON/XML formatieren (zweite Belegung)", "Editor: format JSON/XML (alternative)"),
        "ed_minify_alt" => ("Editor: JSON/XML minifizieren (zweite Belegung)", "Editor: minify JSON/XML (alternative)"),
        "ed_validate_alt" => ("Editor: JSON/XML prüfen (zweite Belegung)", "Editor: validate JSON/XML (alternative)"),
        "save_no_actions" => ("Editor: Ohne Aktionen speichern", "Editor: Save without actions"),
        "ed_next_change" => ("Editor: nächste Änderung", "Editor: next change"),
        "ed_prev_change" => ("Editor: vorige Änderung", "Editor: previous change"),
        "ed_next_occurrence" => ("Editor: nächstes Vorkommen dazu (mehrere Cursor)", "Editor: add next occurrence (multiple cursors)"),
        "ed_all_occurrences" => ("Editor: alle Vorkommen markieren (mehrere Cursor)", "Editor: select all occurrences (multiple cursors)"),
        "ed_soft_undo" => ("Editor: Cursor/Auswahl zurücknehmen", "Editor: undo cursor/selection change"),
        "ed_toggle_comment" => ("Editor: Kommentar umschalten", "Editor: toggle comment"),
        "ed_toggle_comment_alt" => ("Editor: Kommentar umschalten (zweite Belegung)", "Editor: toggle comment (alternative)"),
        "ed_complete" => ("Editor: Vervollständigen (Smart-Modus)", "Editor: complete (smart mode)"),
        "ed_problems" => ("Editor: Problemliste ein/aus", "Editor: toggle problem list"),
        "ed_next_problem" => ("Editor: nächstes Problem", "Editor: next problem"),
        "ed_prev_problem" => ("Editor: voriges Problem", "Editor: previous problem"),
        "ed_goto_definition" => ("Editor: Gehe zu Definition (Smart-Modus)", "Editor: go to definition (smart mode)"),
        "ed_goto_definition_alt" => ("Editor: Gehe zu Definition (zweite Belegung)", "Editor: go to definition (alternative)"),
        "ed_peek" => ("Editor: Definition als Vorschau (Smart-Modus)", "Editor: peek definition (smart mode)"),
        "ed_peek_alt" => ("Editor: Definition als Vorschau (zweite Belegung)", "Editor: peek definition (alternative)"),
        "ed_references" => ("Editor: alle Verweise (Smart-Modus)", "Editor: find all references (smart mode)"),
        "ed_references_alt" => ("Editor: alle Verweise (zweite Belegung)", "Editor: find all references (alternative)"),
        "ed_back" => ("Editor: zurück (Navigation)", "Editor: go back (navigation)"),
        "ed_back_alt" => ("Editor: zurück (zweite Belegung)", "Editor: go back (alternative)"),
        "ed_forward" => ("Editor: vor (Navigation)", "Editor: go forward (navigation)"),
        "ed_forward_alt" => ("Editor: vor (zweite Belegung)", "Editor: go forward (alternative)"),
        "ed_hover" => ("Editor: Information am Cursor (Hover, Smart-Modus)", "Editor: information at the cursor (hover, smart mode)"),
        "ed_hover_alt" => ("Editor: Information am Cursor (zweite Belegung)", "Editor: information at the cursor (alternative)"),
        "ed_signature" => ("Editor: Signaturhilfe (Smart-Modus)", "Editor: signature help (smart mode)"),
        "ed_signature_alt" => ("Editor: Signaturhilfe (zweite Belegung)", "Editor: signature help (alternative)"),
        "ed_rename" => ("Editor: Symbol umbenennen (Smart-Modus)", "Editor: rename symbol (smart mode)"),
        "ed_rename_alt" => ("Editor: Symbol umbenennen (zweite Belegung)", "Editor: rename symbol (alternative)"),
        "ed_quick_fix" => ("Editor: Quick-Fix (Smart-Modus)", "Editor: quick fix (smart mode)"),
        "ed_quick_fix_alt" => ("Editor: Quick-Fix (zweite Belegung)", "Editor: quick fix (alternative)"),
        "ed_outline" => ("Editor: Gehe zu Symbol (Gliederung, Smart-Modus)", "Editor: go to symbol (outline, smart mode)"),
        "ed_outline_alt" => ("Editor: Gehe zu Symbol (zweite Belegung)", "Editor: go to symbol (alternative)"),
        "ed_symbol_search" => ("Editor: Symbol im Projekt suchen (Smart-Modus)", "Editor: go to symbol in project (smart mode)"),
        "ed_symbol_search_alt" => ("Editor: Symbol im Projekt suchen (zweite Belegung)", "Editor: go to symbol in project (alternative)"),
        "ed_extend_selection" => ("Editor: Auswahl erweitern (Smart-Modus)", "Editor: extend selection (smart mode)"),
        "ed_extend_selection_alt" => ("Editor: Auswahl erweitern (zweite Belegung)", "Editor: extend selection (alternative)"),
        "ed_shrink_selection" => ("Editor: Auswahl verkleinern (Smart-Modus)", "Editor: shrink selection (smart mode)"),
        "ed_shrink_selection_alt" => ("Editor: Auswahl verkleinern (zweite Belegung)", "Editor: shrink selection (alternative)"),
        "ed_ai_complete" => ("Editor: KI-Vorschlag anfragen", "Editor: request AI suggestion"),
        _ => ("?", "?"),
    };
    if de { d } else { e }
}

pub fn parse(s: &str) -> Option<(Modifiers, Key)> {
    parse_for(s, MAC)
}

/// [`parse`] for the given platform. `Mod`/`Cmd` is [`cmd_for`] (so on Windows/Linux the same as `Ctrl`, and a setting
/// written on a Mac works there too); `Ctrl` is always the real Ctrl key.
pub fn parse_for(s: &str, mac: bool) -> Option<(Modifiers, Key)> {
    let mut m = Modifiers::NONE;
    let mut key = None;
    for part in s.split('+').map(|p| p.trim()) {
        match part.to_lowercase().as_str() {
            "ctrl" | "strg" | "control" | "⌃" => m.ctrl = true,
            "mod" | "cmd" | "command" | "⌘" => m = m | cmd_for(mac),
            "shift" | "umschalt" | "⇧" => m.shift = true,
            "alt" | "option" | "opt" | "⌥" => m.alt = true,
            "" => {}
            _ => key = Key::from_name(part),
        }
    }
    key.map(|k| (m, k))
}

pub fn format(m: Modifiers, k: Key) -> String {
    format_for(m, k, MAC)
}

/// [`format`] for the given platform: `Ctrl`, `Alt`, `Shift` and, on macOS, `Cmd`.
pub fn format_for(m: Modifiers, k: Key, mac: bool) -> String {
    let mut v = Vec::new();
    if m.ctrl {
        v.push("Ctrl");
    }
    if m.alt {
        v.push("Alt");
    }
    if m.shift {
        v.push("Shift");
    }
    if mac && m.mac_cmd {
        v.push("Cmd");
    }
    v.push(k.name());
    v.join("+")
}

/// Taugt die Kombination als Kürzel? Nur mit Strg oder Alt – oder eine F-Taste (auch allein). Eine einfache Taste
/// (`A`, Umschalt+A, Enter …) finge sonst jede solche Eingabe in allen Terminals ab (#256).
pub fn usable(m: Modifiers, k: Key) -> bool {
    m.ctrl || m.alt || m.command || is_f_key(k)
}

/// Zeichen-Taste ohne Umschalt, die viele Belegungen nur mit Umschalt liefern (`!`, `?`, `:`, `|`, `{`, `}`, `+` auf
/// US-Tastaturen)? Bis 2.3.1 löste ein Kürzel auch mit zusätzlichem Umschalt aus, seit #254 nur mit genau diesen
/// Modifikatoren – eine von Hand eingetragene Belegung wie `Ctrl+?` wirkt dann nur, wenn die Tastatur das Zeichen ohne
/// Umschalt liefert (Hinweis in den Einstellungen).
pub fn may_need_shift(m: Modifiers, k: Key) -> bool {
    !m.shift && matches!(k, Key::Exclamationmark | Key::Questionmark | Key::Colon | Key::Pipe | Key::OpenCurlyBracket | Key::CloseCurlyBracket | Key::Plus)
}

fn is_f_key(k: Key) -> bool {
    let n = k.name();
    n.len() >= 2 && n.starts_with('F') && n[1..].chars().all(|c| c.is_ascii_digit())
}

/// Anzeige im Menü/Tooltip (deutsch: Strg/Umschalt); Satzzeichen-Tasten als Zeichen („Strg+/“ statt „Strg+Slash“).
pub fn pretty(s: &str, de: bool) -> String {
    pretty_for(s, de, MAC)
}

/// [`pretty`] for the given platform. macOS: symbols in Apple's order `⌃⌥⇧⌘` without separators (`⇧⌘T`, the same in
/// both languages); elsewhere `Ctrl+Shift+T` / `Strg+Umschalt+T` (`Mod` and `Cmd` shown as Ctrl).
pub fn pretty_for(s: &str, de: bool, mac: bool) -> String {
    let punct = |t: &str| -> Option<&'static str> {
        Some(match t {
            "Slash" => "/",
            "Backslash" => "\\",
            "Minus" => "-",
            "Equals" => "=",
            "Comma" => ",",
            "Period" => ".",
            "Semicolon" => ";",
            _ => return None,
        })
    };
    if s.is_empty() {
        return String::new();
    }
    let mut mods = [false; 4]; // ctrl, alt, shift, cmd
    let mut key: Option<&str> = None;
    for t in s.split('+') {
        match t.to_lowercase().as_str() {
            "ctrl" | "strg" | "control" | "⌃" => mods[0] = true,
            "alt" | "option" | "opt" | "⌥" => mods[1] = true,
            "shift" | "umschalt" | "⇧" => mods[2] = true,
            // Mod/Cmd outside macOS is Ctrl (see `cmd_for`).
            "mod" | "cmd" | "command" | "⌘" => mods[if mac { 3 } else { 0 }] = true,
            _ => key = Some(t),
        }
    }
    let key = key.unwrap_or("");
    if mac {
        let k = punct(key).unwrap_or(match key {
            "Up" | "ArrowUp" => "↑",
            "Down" | "ArrowDown" => "↓",
            "Left" | "ArrowLeft" => "←",
            "Right" | "ArrowRight" => "→",
            "Enter" => "↩",
            "Tab" => "⇥",
            "Backspace" => "⌫",
            "Delete" => "⌦",
            "Escape" => "⎋",
            "PageUp" => "⇞",
            "PageDown" => "⇟",
            "Home" => "↖",
            "End" => "↘",
            other => other,
        });
        let mut out: String = ["⌃", "⌥", "⇧", "⌘"].iter().zip(mods).filter(|(_, on)| *on).map(|(s, _)| *s).collect();
        out.push_str(k);
        return out;
    }
    let names: [&str; 3] = if de { ["Strg", "Alt", "Umschalt"] } else { ["Ctrl", "Alt", "Shift"] };
    let mut v: Vec<&str> = names.iter().zip(mods).filter(|(_, on)| *on).map(|(s, _)| *s).collect();
    v.push(punct(key).unwrap_or(key));
    v.join("+")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// *Ohne Aktionen speichern* gilt nur im Editor-Reiter (im Terminal-Bereich gehören die Tasten dem Terminal).
    #[test]
    fn editor_only_shortcuts() {
        assert!(is_editor("save_no_actions") && !is_global("save_no_actions"));
        assert!(!is_editor("new") && label("save_no_actions", false) != "?");
    }

    /// Menü und Tastenkürzel-Seite zeigen „Strg+/“, nicht den egui-Namen „Slash“ (Klicktest 3.3.0).
    #[test]
    fn pretty_shows_punctuation_keys_as_characters() {
        let pretty = |s: &str, de: bool| pretty_for(s, de, false);
        assert_eq!(pretty("Ctrl+Slash", true), "Strg+/");
        assert_eq!(pretty("Ctrl+Shift+Minus", false), "Ctrl+Shift+-");
        assert_eq!(pretty("Alt+Up", true), "Alt+Up");
        assert_eq!(pretty("Ctrl+Shift+D", true), "Strg+Umschalt+D");
        assert_eq!(pretty("", true), "");
    }

    #[test]
    fn roundtrip() {
        for mac in [false, true] {
            for (_, d) in DEFAULTS.iter().chain(MAC_DEFAULTS).filter(|(_, d)| !d.is_empty()) {
                let (m, k) = parse_for(d, mac).unwrap_or_else(|| panic!("parse {d}"));
                assert_eq!(parse_for(&format_for(m, k, mac), mac), Some((m, k)), "{d} (mac: {mac})");
            }
        }
        assert!(parse("Ctrl+Shift+").is_none());
        // Reihenfolge der Modifikatoren beim Parsen egal, beim Formatieren Ctrl, Alt, Shift
        let (m, k) = parse("Shift+Alt+1").unwrap();
        assert!(m.alt && m.shift && !m.ctrl);
        assert_eq!(format(m, k), "Alt+Shift+1");
        assert_eq!(parse("Alt+Shift+1"), parse("Shift+Alt+1"));
    }

    #[test]
    fn defaults_are_unique_and_labelled() {
        let mut seen = std::collections::HashSet::new();
        for (id, d) in DEFAULTS {
            // Erlaubte Überdeckung im Editor (#394): Strg+Umschalt+D.
            if EDITOR_OVERRIDES.iter().any(|(e, _)| e == id) {
                continue;
            }
            assert!(d.is_empty() || seen.insert(*d), "Kürzel {d} doppelt");
            assert_ne!(label(id, true), "?", "{id} ohne Beschriftung");
            assert_ne!(label(id, true), label(id, false), "{id}: Texte gleich in beiden Sprachen");
        }
        assert!(is_global("mode_tasks") && is_global("mode_terminals") && !is_global("new"));
        assert!(is_editor("ed_format") && !is_editor("editor") && !is_global("ed_format"));
    }

    /// #381: Die Editor-Kürzel kollidieren nicht mit festen Kürzeln des Editors und nicht mit AltGr (Strg+Alt).
    #[test]
    fn editor_format_keys_avoid_altgr_and_fixed_editor_keys() {
        // Strg+D und Strg+Umschalt+L sind seit #394 keine festen Kürzel mehr (Strg+D ist `ed_next_occurrence`).
        let fixed = ["Mod+N", "Mod+O", "Mod+Shift+O", "Mod+S", "Mod+Shift+S", "Mod+W", "Mod+F4", "Mod+B", "Alt+Z", "Mod+F", "Mod+H", "Mod+G", "Mod+Shift+F", "Mod+Z", "Mod+Y", "Mod+A", "Mod+L", "Mod+Shift+K", "Alt+Up", "Alt+Down"];
        for (id, d) in DEFAULTS.iter().filter(|(id, d)| is_editor(id) && !d.is_empty()) {
            let (m, _) = parse(d).unwrap();
            assert!(!(m.ctrl && m.alt), "{id}: Strg+Alt ist AltGr");
            assert!(!fixed.contains(d), "{id}: {d} gehört schon dem Editor");
        }
        assert_eq!(DEFAULTS.iter().find(|(id, _)| *id == "ed_format").map(|(_, d)| *d), Some("Alt+Shift+F"));
        // Zweite Belegung ohne Alt+Umschalt (Umschalten der Eingabesprache, Review #381).
        let alt = DEFAULTS.iter().find(|(id, _)| *id == "ed_format_alt").map(|(_, d)| *d).unwrap();
        let (m, _) = parse(alt).unwrap();
        assert!(!(m.alt && m.shift) && is_editor("ed_format_alt"));
    }

    /// #555: Die Kürzel folgen der Reihenfolge der Reiter (Terminals, Local AI, Todo, Editor, Zeit); Strg+2 = Local AI.
    #[test]
    fn mode_shortcuts_follow_the_tab_order() {
        let get = |id: &str| DEFAULTS.iter().find(|(i, _)| *i == id).map(|(_, d)| *d).unwrap();
        let order = ["mode_terminals", "mode_local_ai", "mode_tasks", "mode_editor", "mode_time"];
        for (n, id) in order.iter().enumerate() {
            assert_eq!(get(id), format!("Alt+Shift+{}", n + 1), "{id}");
        }
        assert_eq!(get("mode_terminals_alt"), "Mod+1");
        assert_eq!(get("mode_local_ai_alt"), "Mod+2");
        for id in ["mode_tasks_alt", "mode_editor_alt", "mode_time_alt"] {
            assert_eq!(get(id), "", "{id}: Strg+3… gehört dem Terminal (#183)");
        }
        // Keine Doppelbelegung unter den Reiterkürzeln.
        let mut seen = std::collections::HashSet::new();
        for id in order.iter().copied().chain(["mode_terminals_alt", "mode_local_ai_alt"]) {
            assert!(seen.insert(get(id)), "{id} doppelt");
        }
    }

    /// #555: Nur die Standards ändern sich. Wer ein Kürzel selbst belegt hat, behält es; alle anderen bekommen den neuen
    /// Standard. Steht noch die alte Belegung gespeichert (z. B. Todo = Alt+Shift+2), kollidiert sie mit dem neuen
    /// Standard von Local AI – die Einstellungen melden das als „Doppelt belegt“, beide Belegungen bleiben aber erhalten.
    #[test]
    fn mode_shortcut_defaults_change_but_saved_bindings_stay() {
        // Nichts gespeichert: neue Standards.
        assert_eq!(effective(None, "mode_local_ai"), parse("Alt+Shift+2"));
        assert_eq!(effective(None, "mode_tasks"), parse("Alt+Shift+3"));
        assert_eq!(effective(None, "mode_local_ai_alt"), if MAC { None } else { parse("Ctrl+2") });
        assert_eq!(effective(None, "mode_tasks_alt"), None);
        // Gespeichert: bleibt, auch wenn es dem alten Standard entspricht.
        assert_eq!(effective(Some("Alt+Shift+2"), "mode_tasks"), parse("Alt+Shift+2"));
        assert_eq!(effective(Some("Ctrl+2"), "mode_tasks_alt"), parse("Ctrl+2"));
        assert_eq!(effective(Some("Alt+Shift+5"), "mode_local_ai"), parse("Alt+Shift+5"));
        // Teilweise gespeichert (nur Todo auf dem alten Alt+Shift+2): beide wirksamen Belegungen gleich = Kollision, die
        // die Einstellungen anzeigen; nichts wird still umgeschrieben.
        let todo = effective(Some("Alt+Shift+2"), "mode_tasks");
        let ai = effective(None, "mode_local_ai");
        assert_eq!(todo, ai);
    }

    #[test]
    fn plain_keys_are_not_usable_as_shortcuts() {
        for s in ["A", "Shift+A", "Enter", "Shift+Enter", "Space", "1", "Shift+1", "Escape", "Tab"] {
            let (m, k) = parse(s).unwrap_or_else(|| panic!("parse {s}"));
            assert!(!usable(m, k), "{s} darf kein Kürzel sein");
        }
        for s in ["Ctrl+A", "Alt+A", "Ctrl+Shift+T", "F2", "Shift+F5", "F12", "Ctrl+F1", "Alt+Shift+1"] {
            let (m, k) = parse(s).unwrap_or_else(|| panic!("parse {s}"));
            assert!(usable(m, k), "{s} ist ein gültiges Kürzel");
        }
        for (_, d) in DEFAULTS.iter().filter(|(_, d)| !d.is_empty()) {
            let (m, k) = parse(d).unwrap();
            assert!(usable(m, k), "Standard {d} muss gültig sein");
        }
    }

    /// Review zu #254: von Hand eingetragene Zeichen-Kürzel, die nur mit dem alten zusätzlichen Umschalt auslösten.
    #[test]
    fn symbol_keys_without_shift_get_a_hint() {
        for s in ["Ctrl+?", "Ctrl+Questionmark", "Alt+!", "Ctrl+Plus", "Ctrl+:", "Ctrl+|"] {
            let (m, k) = parse(s).unwrap_or_else(|| panic!("parse {s}"));
            assert!(may_need_shift(m, k), "{s}");
        }
        for s in ["Ctrl+Shift+?", "Ctrl+Shift+Plus", "Ctrl+Minus", "Ctrl+A", "Ctrl+Shift+T", "Alt+1"] {
            let (m, k) = parse(s).unwrap_or_else(|| panic!("parse {s}"));
            assert!(!may_need_shift(m, k), "{s}");
        }
        for (_, d) in DEFAULTS.iter().filter(|(_, d)| !d.is_empty()) {
            let (m, k) = parse(d).unwrap();
            assert!(!may_need_shift(m, k), "Standard {d} ohne Hinweis");
        }
    }

    /// #394: die Kürzel der mehreren Cursor sind belegbar, Strg+Umschalt+D überdeckt im Editor nur `split_r`.
    #[test]
    fn multi_cursor_keys_are_rebindable_editor_keys() {
        for id in ["ed_next_occurrence", "ed_all_occurrences", "ed_soft_undo", "ed_toggle_comment", "ed_toggle_comment_alt"] {
            assert!(is_editor(id) && DEFAULTS.iter().any(|(i, _)| *i == id), "{id}");
        }
        let get = |id: &str| DEFAULTS.iter().find(|(i, _)| *i == id).map(|(_, d)| *d).unwrap();
        assert_eq!(get("ed_all_occurrences"), get("split_r"));
        assert_eq!(parse(get("ed_toggle_comment")), Some((CMD, Key::Slash)));
        assert!(DEFAULTS.iter().all(|(_, d)| !d.contains("Alt+Shift+Up") && !d.contains("Alt+Shift+Down")), "kein Cursor darüber/darunter");
    }

    #[test]
    fn close_all_has_no_default_shortcut() {
        assert_eq!(DEFAULTS.iter().find(|(id, _)| *id == "close_all").map(|(_, d)| *d), Some(""));
        assert!(parse("").is_none(), "leeres Kürzel löst nie aus");
        assert!(!is_global("close_all"));
    }

    /// macOS: `Mod` is Cmd, a real Ctrl stays Ctrl; elsewhere `Mod`, `Cmd` and `Ctrl` are the same (old settings load).
    #[test]
    fn mod_is_cmd_on_macos_and_ctrl_elsewhere() {
        let cmd = Modifiers { mac_cmd: true, command: true, ..Modifiers::NONE };
        assert_eq!(parse_for("Mod+Shift+T", true), Some((cmd | Modifiers::SHIFT, Key::T)));
        assert_eq!(parse_for("Ctrl+Shift+T", true), Some((Modifiers::CTRL | Modifiers::SHIFT, Key::T)));
        assert_eq!(parse_for("Mod+Shift+T", false), parse_for("Ctrl+Shift+T", false));
        assert_eq!(parse_for("Cmd+K", false), Some((Modifiers::CTRL, Key::K)), "a setting from a Mac works on Windows");
        assert_eq!(format_for(cmd | Modifiers::SHIFT, Key::T, true), "Shift+Cmd+T");
        assert_eq!(format_for(Modifiers::CTRL | Modifiers::SHIFT, Key::T, false), "Ctrl+Shift+T", "Windows settings unchanged");
        // A pressed Cmd (egui on macOS) matches the Mod pattern, a pressed Ctrl does not – and the other way round.
        assert!(cmd.matches_exact(cmd_for(true)) && !Modifiers::CTRL.matches_exact(cmd_for(true)));
        let win_ctrl = Modifiers { ctrl: true, command: true, ..Modifiers::NONE }; // egui on Windows/Linux
        assert!(win_ctrl.matches_exact(cmd_for(false)));
        assert!(is_cmd_for(&cmd, true) && !is_cmd_for(&Modifiers::CTRL, true) && is_cmd_for(&win_ctrl, false));
        assert!(usable(cmd, Key::T));
    }

    /// Fixed shortcuts in prose (CLAUDE.md "macOS-Regeln" 2): unchanged on Windows/Linux, Mac symbols on macOS.
    #[test]
    fn shown_rewrites_shortcut_texts_on_macos() {
        let s = |t: &str| shown_for(t, true);
        assert_eq!(s("Speichern (Strg+S)"), "Speichern (⌘S)");
        assert_eq!(s("Ctrl+Shift+P opens the command palette."), "⇧⌘P opens the command palette.");
        assert_eq!(s("Strg+Klick: in neuem Fenster öffnen"), "⌘-Klick: in neuem Fenster öffnen");
        assert_eq!(s("Ctrl+click opens the link"), "⌘-click opens the link");
        assert_eq!(s("Strg+Alt+Pfeile Bereich"), "⌥⌘-Pfeile Bereich");
        assert_eq!(s("Senden (Strg+Enter)"), "Senden (⌘↩)");
        assert_eq!(s("Undo (Ctrl+Z), redo (Ctrl+Y)."), "Undo (⌘Z), redo (⌘Y).");
        assert_eq!(s("Stop (Ctrl+C, after 5 s)"), "Stop (⌃C, after 5 s)", "Ctrl+C is the interrupt on a Mac too");
        assert_eq!(s("Ctrl+Tab next page · Strg+Leertaste"), "⌃⇥ next page · ⌃-Leertaste");
        assert_eq!(s("Strg+F zum Suchen oder Strg+H zum Ersetzen"), "⌘F zum Suchen oder ⌥⌘F zum Ersetzen");
        assert_eq!(s("„Ordner öffnen …“ (Strg+Umschalt+O) zeigt"), "„Ordner öffnen …“ (⇧⌘O) zeigt");
        assert_eq!(s("Alt+Shift+F formats"), "⌥⇧F formats");
        assert_eq!(s("Fest: Strg+Umschalt+1…9 Projekt · Alt+1…9 Sitzung"), "Fest: ⌘1…9 Projekt · ⌥1…9 Sitzung", "project switch");
        assert_eq!(s("no shortcut here, Strg+ alone"), "no shortcut here, Strg+ alone");
        assert_eq!(s("Gefahr: AltStrg+X"), "Gefahr: AltStrg+X", "only at a word start");
        assert_eq!(s("Erzeugen (Strg+Umschalt+Eingabe)"), "Erzeugen (⇧⌘↩)");
        assert_eq!(s("Vergrößern (Strg++) · Strg+. geht immer"), "Vergrößern (⌘+) · ⌘. geht immer");
        assert_eq!(s("While Ctrl is held; bei gedrückter Strg-Taste"), "While ⌘ is held; bei gedrückter ⌘-Taste");
        assert_eq!(s("Strg/Umschalt + Klick"), "⌘/Umschalt + Klick");
        assert_eq!(s("Tab übernimmt alles, Strg+→ Wort für Wort"), "Tab übernimmt alles, ⌘→ Wort für Wort");
        assert_eq!(s(""), "");
        assert_eq!(shown_for("Speichern (Strg+S)", false), "Speichern (Strg+S)");
    }

    #[test]
    fn pretty_uses_mac_symbols_on_macos() {
        assert_eq!(pretty_for("Mod+Shift+T", false, true), "⇧⌘T");
        assert_eq!(pretty_for("Mod+Shift+T", true, true), "⇧⌘T", "symbols in both languages");
        assert_eq!(pretty_for("Shift+Cmd+Ctrl+Alt+Up", false, true), "⌃⌥⇧⌘↑", "Apple's order");
        assert_eq!(pretty_for("Mod+Slash", false, true), "⌘/");
        assert_eq!(pretty_for("Ctrl+Tab", true, true), "⌃⇥");
        assert_eq!(pretty_for("F7", false, true), "F7");
        assert_eq!(pretty_for("Mod+Shift+T", true, false), "Strg+Umschalt+T");
        assert_eq!(pretty_for("Mod+Shift+T", false, false), "Ctrl+Shift+T");
        assert_eq!(pretty_for("", false, true), "");
    }

    /// The system or the app menu owns these keys on macOS – no default may use them (CLAUDE.md "macOS-Regeln" 1).
    #[test]
    fn mac_defaults_avoid_keys_macos_owns() {
        let reserved = ["Mod+Q", "Mod+H", "Mod+M", "Mod+Tab", "Mod+Space", "Mod+Shift+Q", "Mod+Shift+3", "Mod+Shift+4", "Mod+Shift+5", "Mod+Alt+H", "Mod+Alt+Escape"];
        let mut seen = std::collections::HashSet::new();
        for (id, _) in DEFAULTS {
            let d = default_for(id, true);
            if d.is_empty() {
                continue;
            }
            assert!(!reserved.iter().any(|r| parse_for(r, true) == parse_for(d, true)), "{id}: {d} belongs to macOS");
            // Option+arrows belong to the text (word by word).
            assert!(!["Alt+Left", "Alt+Right", "Alt+Shift+Left", "Alt+Shift+Right"].contains(&d), "{id}: {d} moves by word on a Mac");
            assert!(!d.starts_with("Ctrl+") || d.contains("Tab") || d.contains("Space"), "{id}: {d} – app shortcuts use Mod (Cmd)");
            if !EDITOR_OVERRIDES.iter().any(|(e, _)| e == id) {
                assert!(seen.insert(parse_for(d, true)), "{id}: {d} twice on macOS");
            }
        }
        assert!(MAC_DEFAULTS.iter().all(|(id, _)| DEFAULTS.iter().any(|(i, _)| i == id)), "override of an unknown id");
        assert_eq!(default_for("queue", false), "Mod+Shift+Q");
        assert_eq!(default_for("queue", true), "Mod+Shift+U");
        assert_eq!(default_for("nope", true), "");
    }

    fn ks(repeat: bool, m: Modifiers) -> Event {
        Event::Key { key: Key::S, physical_key: Some(Key::S), pressed: true, repeat, modifiers: m }
    }
    const CA: Modifiers = Modifiers { ctrl: true, command: true, alt: true, shift: false, mac_cmd: false };
    fn none(_: Key) -> Option<String> {
        None
    }

    /// #413: Strg+Alt+S ist fest; genau diese Modifikatoren, keine Standardbelegung nutzt es.
    #[test]
    fn settings_shortcut_is_reserved_and_unused() {
        assert!(is_reserved(CA, Key::S));
        assert!(!is_reserved(CA | Modifiers::SHIFT, Key::S) && !is_reserved(Modifiers::CTRL, Key::S) && !is_reserved(CA, Key::D));
        assert_eq!(parse(SETTINGS_FIXED).map(|(m, k)| is_reserved(m, k)), Some(true));
        for (id, d) in DEFAULTS {
            assert!(parse(d).is_none_or(|(m, k)| !is_reserved(m, k)), "{id} nutzt Strg+Alt+S");
        }
    }

    /// #413: Eine gespeicherte Belegung auf Strg+Alt+S wirkt nicht (ohne Absturz); andere und Standards bleiben.
    #[test]
    fn saved_binding_on_reserved_key_is_ignored() {
        assert_eq!(effective(Some("Ctrl+Alt+S"), "new"), None);
        assert_eq!(effective(Some("strg+alt+s"), "new"), None);
        assert_eq!(effective(Some("Ctrl+Alt+Shift+S"), "new").map(|(_, k)| k), Some(Key::S));
        assert_eq!(effective(None, "new"), parse(default("new")));
        assert_eq!(effective(Some("Ctrl+Alt+N"), "new"), parse("Ctrl+Alt+N"));
        assert_eq!(effective(Some("müll"), "new"), parse(default("new")));
    }

    /// #413: Die Aufnahme in den Einstellungen lehnt Strg+Alt+S mit eigener Meldung ab.
    #[test]
    fn capture_refuses_reserved_key() {
        assert_eq!(capture_verdict(CA, Key::S), Capture::Reserved);
        assert_eq!(capture_verdict(Modifiers::NONE, Key::A), Capture::NeedsCtrlAlt);
        assert_eq!(capture_verdict(CA, Key::T), Capture::Accept);
        assert_eq!(capture_verdict(CA | Modifiers::SHIFT, Key::S), Capture::Accept);
    }

    /// #413: Auf deutscher/US-Belegung (AltGr+S ergibt nichts) löst Strg+Alt+S aus und das Ereignis ist weg.
    #[test]
    fn settings_hotkey_fires_and_swallows_the_key() {
        let mut ev = vec![Event::PointerGone, ks(false, CA)];
        assert_eq!(take_settings_hotkey(&mut ev, &mut false, none), Some(false));
        assert!(!ev.iter().any(|e| matches!(e, Event::Key { .. })), "Terminal bekommt keine Taste");
        let mut ev = vec![ks(true, CA)];
        assert_eq!(take_settings_hotkey(&mut ev, &mut false, none), Some(true), "gehalten: nur verbrauchen");
        assert!(ev.is_empty());
    }

    /// #413: Ergibt AltGr+S ein Zeichen (Polnisch "ś"), wird getippt: kein Auslösen, Ereignisse unberührt.
    #[test]
    fn settings_hotkey_yields_to_altgr_text() {
        let mut ev = vec![ks(false, CA), Event::Text("ś".into())];
        assert_eq!(take_settings_hotkey(&mut ev, &mut false, none), None);
        assert_eq!(ev.len(), 2);
        // Linkes Strg+Alt: egui liefert keinen Text, die Belegung aber ein Zeichen.
        let mut ev = vec![ks(false, CA)];
        assert_eq!(take_settings_hotkey(&mut ev, &mut false, |_| Some("ś".into())), None);
        assert_eq!(ev.len(), 1);
        // Text einer späteren Taste im selben Bild zählt nicht.
        let mut ev = vec![ks(false, CA), Event::Key { key: Key::A, physical_key: Some(Key::A), pressed: true, repeat: false, modifiers: Modifiers::NONE }, Event::Text("a".into())];
        assert_eq!(take_settings_hotkey(&mut ev, &mut false, none), Some(false));
        assert_eq!(ev.len(), 2);
    }

    fn rel(m: Modifiers) -> Event {
        Event::Key { key: Key::S, physical_key: Some(Key::S), pressed: false, repeat: false, modifiers: m }
    }

    /// #413: Das Loslassen von S wird mit verschluckt, auch in einem späteren Bild und mit anderen Modifikatoren.
    #[test]
    fn settings_hotkey_swallows_the_release() {
        let mut sw = false;
        let mut ev = vec![ks(false, CA), rel(CA)];
        assert_eq!(take_settings_hotkey(&mut ev, &mut sw, none), Some(false));
        assert!(ev.is_empty() && !sw, "gleiches Bild");
        let mut ev = vec![ks(false, CA)];
        assert_eq!(take_settings_hotkey(&mut ev, &mut sw, none), Some(false));
        assert!(sw);
        let mut ev = vec![Event::PointerGone];
        take_settings_hotkey(&mut ev, &mut sw, none);
        assert!(sw && ev.len() == 1, "noch nicht losgelassen");
        let mut ev = vec![rel(Modifiers::NONE)];
        assert_eq!(take_settings_hotkey(&mut ev, &mut sw, none), None);
        assert!(ev.is_empty() && !sw, "Loslassen spaeter, ohne Modifikatoren");
        // Ohne Ausloesen bleibt ein Loslassen unberuehrt.
        let mut ev = vec![rel(CA)];
        take_settings_hotkey(&mut ev, &mut sw, none);
        assert_eq!(ev.len(), 1);
        // Loslassen kam nie an (Fokus im Einstellungsfenster): das naechste normale S behaelt Druecken und Loslassen.
        let mut ev = vec![ks(false, CA)];
        take_settings_hotkey(&mut ev, &mut sw, none);
        assert!(sw);
        let s = Event::Key { key: Key::S, physical_key: Some(Key::S), pressed: true, repeat: false, modifiers: Modifiers::NONE };
        let mut ev = vec![s.clone(), rel(Modifiers::NONE)];
        assert_eq!(take_settings_hotkey(&mut ev, &mut sw, none), None);
        assert!(ev.len() == 2 && !sw, "normales S unberuehrt");
        let mut ev = vec![ks(false, CA)];
        take_settings_hotkey(&mut ev, &mut sw, none);
        let mut ev = vec![s];
        take_settings_hotkey(&mut ev, &mut sw, none);
        assert!(ev.len() == 1 && !sw, "Druecken allein beendet den Merker");
    }

    /// #413: Die Belegung wird für die physische Taste des Ereignisses gefragt (Dvorak: S liegt woanders).
    #[test]
    fn settings_hotkey_uses_physical_key() {
        let ev = Event::Key { key: Key::S, physical_key: Some(Key::O), pressed: true, repeat: false, modifiers: CA };
        let mut v = vec![ev];
        assert_eq!(take_settings_hotkey(&mut v, &mut false, |k| (k == Key::O).then(|| "ø".to_string())), None);
        let mut v = vec![ks(false, CA)];
        assert_eq!(take_settings_hotkey(&mut v, &mut false, |k| (k == Key::S).then(|| "ś".to_string())), None);
    }

    /// #413: Andere Modifikatoren, Loslassen und andere Tasten lösen nicht aus.
    #[test]
    fn settings_hotkey_needs_exact_press() {
        for m in [Modifiers::CTRL, Modifiers::ALT, CA | Modifiers::SHIFT, Modifiers::CTRL | Modifiers::SHIFT] {
            assert_eq!(take_settings_hotkey(&mut vec![ks(false, m)], &mut false, none), None, "{m:?}");
        }
        let release = Event::Key { key: Key::S, physical_key: Some(Key::S), pressed: false, repeat: false, modifiers: CA };
        assert_eq!(take_settings_hotkey(&mut vec![release], &mut false, none), None);
    }
}
