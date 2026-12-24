//! Aufräumen der Integration außerhalb des Datenordners (#307): Autostart-Werte und Explorer-Kontextmenü (Registry unter
//! HKCU) sowie `paneldeck*`-Einträge in `~/.claude.json` – jeweils nur, was auf **diese** paneldeck.exe zeigt. Vor dem
//! Ändern wird gesichert: Registry-Werte als `.reg`-Datei (Doppelklick stellt sie wieder her), `~/.claude.json` als Kopie,
//! beides im Sicherungsordner (beim Zurücksetzen neben der ZIP-Sicherung, `Ctx::safety_dir` – der Sicherungsordner im
//! Datenordner wird dabei gelöscht).
//!
//! Die Registry liest und schreibt `platform::registry`; außerhalb von Windows meldet sie nichts, dann sind die Einträge
//! leer. Die Gegenstücke unter Linux/macOS (XDG-Autostart `.desktop`, Dateimanager-Aktion, LaunchAgent) kommen hier als
//! weitere Felder von [`State`] dazu, sobald die Plattform-Schicht sie anlegt.

use super::{Ctx, Item, ItemReport};
use crate::ctxmenu::windows as ctxwin;
use crate::integration::RUN_KEY;
use crate::launch;
use crate::platform::registry::{self, RegOp};
use std::path::{Path, PathBuf};

/// Was von dieser .exe außerhalb des Datenordners eingetragen ist.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    /// Run-Werte (Name, Befehl), die auf diese .exe zeigen – Standardinstanz und Profile/Datenordner.
    pub run_values: Vec<(String, String)>,
    /// Kontextmenü zeigt auf diese .exe (Gruppe „Paneldeck ▸“ seit 3.11.0 bzw. die alten Einträge bis 3.10, #525):
    /// gespeicherte Werte (Schlüssel, Wertname, Inhalt) aller Schlüssel für die Sicherung.
    pub context: Option<Vec<(String, Option<String>, String)>>,
    /// Vorhandene Schlüssel des Kontextmenüs (Anzeige, ohne `Software\Classes\`), z. B. `Directory\shell\Paneldeck`.
    pub context_keys: Vec<String>,
    /// Dateiendungen, die für dieses Programm eingetragen sind (#464).
    pub file_types: Vec<String>,
    /// `~/.claude.json` (bzw. `$CLAUDE_CONFIG_DIR/.claude.json`).
    pub claude_json: Option<PathBuf>,
    /// `mcpServers`-Namen darin, die auf diese .exe zeigen.
    pub claude_json_servers: Vec<String>,
}

/// Run-Werte `Paneldeck` / `Paneldeck (…)`, deren Programm diese .exe ist.
pub fn our_run_values(values: &[(String, String)], exe: &Path) -> Vec<(String, String)> {
    let exe = exe.to_string_lossy();
    values
        .iter()
        .filter(|(name, data)| (name == "Paneldeck" || launch::is_instance_run_value(name)) && launch::same_path(launch::program_of(data), &exe))
        .cloned()
        .collect()
}

/// Run-Werte eines Profils (`--profile <name>` im Befehl) dieser .exe.
pub fn profile_run_values(values: &[(String, String)], exe: &Path, profile: &str) -> Vec<(String, String)> {
    our_run_values(values, exe)
        .into_iter()
        .filter(|(_, data)| {
            let args = crate::cli::split_command_line(data);
            launch::Instance::from_args(args.get(1..).unwrap_or_default()).profile.is_some_and(|p| p.eq_ignore_ascii_case(profile))
        })
        .collect()
}

fn claude_json_path() -> Option<PathBuf> {
    crate::mcp::claude_json_path(std::env::var_os("CLAUDE_CONFIG_DIR"), std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")))
}

/// Namen unserer Server in einer `.claude.json` (leer, wenn es sie nicht gibt oder sie unlesbar ist).
pub fn servers_in(path: &Path, exe: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(path) else { return Vec::new() };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(crate::state::strip_bom(&text)) else { return Vec::new() };
    let mut n = crate::mcp::our_servers(&v, &exe.to_string_lossy());
    n.sort();
    n
}

impl State {
    /// Vom System lesen (nur lesend).
    pub fn read(exe: &Path, _data_dir: &Path) -> State {
        let run_values = our_run_values(&registry::values(RUN_KEY), exe);
        let ours = ctxwin::points_to(&registry::System, exe);
        let context = ours.then(context_values);
        let context_keys = if ours { ctxwin::all_keys().into_iter().filter(|k| registry::exists(k)).map(|k| k.trim_start_matches(r"Software\Classes\").to_string()).collect() } else { Vec::new() };
        let claude_json = claude_json_path().filter(|p| p.is_file());
        let claude_json_servers = claude_json.as_deref().map(|p| servers_in(p, exe)).unwrap_or_default();
        let file_types = crate::filetypes::sys::owned(exe);
        State { run_values, context, context_keys, file_types, claude_json, claude_json_servers }
    }

    /// Einträge des Fenster-Eintrags „Explorer-Kontextmenü“: die vorhandenen Schlüssel (Gruppen und alte Einträge).
    pub fn context_entries(&self) -> Vec<String> {
        if self.context.is_some() { self.context_keys.clone() } else { Vec::new() }
    }

    fn current(ctx: &Ctx) -> State {
        match &ctx.integ_override {
            Some(s) => s.clone(),
            None if ctx.system_integration => State::read(&ctx.exe, &ctx.data_dir),
            None => State::default(),
        }
    }
}

/// Gespeicherte Werte aller Kontextmenü-Schlüssel (mit Unterschlüsseln: Einträge, PDF-Gruppe, Profile) und der Einträge
/// für das Windows-11-Menü.
fn context_values() -> Vec<(String, Option<String>, String)> {
    let mut v = Vec::new();
    for key in ctxwin::all_keys().into_iter().chain([crate::ctxmenu::win11::SPEC_KEY]) {
        tree_values(key, &mut v, 0);
    }
    v
}

fn tree_values(key: &str, out: &mut Vec<(String, Option<String>, String)>, depth: usize) {
    for (name, val) in registry::values(key) {
        out.push((key.to_string(), Some(name).filter(|n| !n.is_empty()), val));
    }
    if depth < 6 {
        for sub in registry::subkeys(key) {
            tree_values(&format!("{key}\\{sub}"), out, depth + 1);
        }
    }
}

fn reg_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// `.reg`-Text (Version 5) für Werte unter HKCU, nach Schlüssel gruppiert in der gegebenen Reihenfolge.
pub fn reg_export(values: &[(String, Option<String>, String)]) -> String {
    let mut out = String::from("Windows Registry Editor Version 5.00\r\n");
    let mut last: Option<&str> = None;
    for (key, name, val) in values {
        if last != Some(key.as_str()) {
            out.push_str(&format!("\r\n[HKEY_CURRENT_USER\\{key}]\r\n"));
            last = Some(key);
        }
        let n = match name {
            Some(n) => format!("\"{}\"", reg_escape(n)),
            None => "@".to_string(),
        };
        out.push_str(&format!("{n}=\"{}\"\r\n", reg_escape(val)));
    }
    out
}

/// `.reg`-Datei (UTF-16 LE mit BOM, wie sie regedit schreibt) in den Sicherungsordner.
fn write_reg_backup(dir: &Path, stem: &str, values: &[(String, Option<String>, String)]) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let path = super::free_name(dir, stem, ".reg");
    let mut bytes = vec![0xff, 0xfe];
    for u in reg_export(values).encode_utf16() {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    std::fs::write(&path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path)
}

fn delete_run_values(ctx: &Ctx, vals: &[(String, String)], stem: &str, r: &mut ItemReport) {
    if vals.is_empty() || !ctx.system_integration {
        return;
    }
    let backup: Vec<(String, Option<String>, String)> = vals.iter().map(|(n, d)| (RUN_KEY.to_string(), Some(n.clone()), d.clone())).collect();
    match write_reg_backup(ctx.safety_dir(), stem, &backup) {
        Ok(p) => {
            let p = p.display().to_string();
            r.notes.push((format!("Gesichert: {p}"), format!("Saved: {p}")));
        }
        Err(e) => {
            r.errors.push(e);
            return; // ohne Sicherung nichts ändern
        }
    }
    for (name, _) in vals {
        match registry::apply(&[RegOp::DeleteValue { key: RUN_KEY.into(), name: name.clone() }]) {
            Ok(()) => r.entries += 1,
            Err(e) => r.errors.push(format!("{name}: {e}")),
        }
    }
}

/// Gespeicherte Registry-Werte (Schlüssel, Wertname, Inhalt).

/// Einen Integrations-Eintrag entfernen (nur im laufenden Betrieb).
pub fn remove(ctx: &Ctx, item: Item, r: &mut ItemReport) {
    let st = State::current(ctx);
    match item {
        Item::Autostart => delete_run_values(ctx, &st.run_values, "autostart", r),
        Item::ContextMenu => {
            if !ctx.system_integration {
                return;
            }
            // Alle Schlüssel (Gruppen, alte Einträge, Windows-11-Einträge): erst sichern, dann entfernen.
            let Some(vals) = st.context else { return };
            match write_reg_backup(ctx.safety_dir(), "context-menu", &vals) {
                Ok(p) => {
                    let p = p.display().to_string();
                    r.notes.push((format!("Gesichert: {p}"), format!("Saved: {p}")));
                }
                Err(e) => {
                    r.errors.push(e);
                    return; // ohne Sicherung nichts ändern
                }
            }
            let mut ops = ctxwin::remove_plan();
            ops.push(RegOp::DeleteTree { key: crate::ctxmenu::win11::SPEC_KEY.into() });
            match registry::apply(&ops) {
                Ok(()) => r.entries += st.context_keys.len().max(1) as u64,
                Err(e) => r.errors.push(e),
            }
        }
        Item::FileTypes => {
            if ctx.system_integration && !st.file_types.is_empty() {
                remove_file_types(&ctx.exe, ctx.safety_dir(), st.file_types.len() as u64, r);
            }
        }
        Item::ClaudeJson => {
            let Some(path) = st.claude_json.filter(|_| !st.claude_json_servers.is_empty()) else { return };
            remove_claude_json(&path, &ctx.exe, ctx.safety_dir(), r);
        }
        _ => {}
    }
}

/// Dateitypen (#464): erst sichern (Windows `.reg`, Linux Kopien der Dateien), dann die Einträge dieses Programms
/// entfernen.
fn remove_file_types(exe: &Path, dir: &Path, count: u64, r: &mut ItemReport) {
    if let Err(e) = std::fs::create_dir_all(dir) {
        r.errors.push(format!("{}: {e}", dir.display()));
        return;
    }
    for (name, bytes) in crate::filetypes::sys::backup(exe) {
        let (stem, ext) = name.rsplit_once('.').map(|(s, e)| (s.to_string(), format!(".{e}"))).unwrap_or((name.clone(), String::new()));
        let path = super::free_name(dir, &stem, &ext);
        if let Err(e) = std::fs::write(&path, bytes) {
            r.errors.push(format!("{}: {e}", path.display()));
            return; // ohne Sicherung nichts ändern
        }
        let p = path.display().to_string();
        r.notes.push((format!("Gesichert: {p}"), format!("Saved: {p}")));
    }
    match crate::filetypes::sys::remove_owned(exe) {
        Ok(()) => r.entries += count,
        Err(e) => r.errors.push(e),
    }
}

/// Unsere Einträge aus einer `.claude.json` entfernen; die Datei wird vorher in `backup_dir` kopiert. Ohne Sicherung
/// bleibt die Datei unverändert. `claude` selbst wird nie aufgerufen.
pub fn remove_claude_json(path: &Path, exe: &Path, backup_dir: &Path, r: &mut ItemReport) {
    if let Err(e) = std::fs::create_dir_all(backup_dir) {
        r.errors.push(format!("{}: {e}", backup_dir.display()));
        return;
    }
    let bak = super::free_name(backup_dir, "claude.json", ".bak");
    if let Err(e) = std::fs::copy(path, &bak) {
        r.errors.push(format!("{}: {e}", bak.display()));
        return;
    }
    let b = bak.display().to_string();
    r.notes.push((format!("Gesichert: {b}"), format!("Saved: {b}")));
    match crate::mcp::remove_our_servers_from(path, &exe.to_string_lossy()) {
        Ok(names) => r.entries += names.len() as u64,
        Err(e) => r.errors.push(e),
    }
}

/// Beim Löschen eines Profils: dessen Autostart-Wert (dieser .exe) mit entfernen.
pub fn remove_profile_autostart(ctx: &Ctx, profile: &str, r: &mut ItemReport) {
    if !ctx.system_integration {
        return;
    }
    let vals = profile_run_values(&registry::values(RUN_KEY), &ctx.exe, profile);
    delete_run_values(ctx, &vals, "autostart", r);
}
