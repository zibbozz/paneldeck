//! Übernimmt einzelne Bausteine aus großen Dateien der App (`src/mcp.rs`, `src/hooks.rs`, `src/state.rs`, `src/time/store.rs`,
//! `src/calendar/store.rs`) unverändert in den gemeinsamen Kern. Die Dateien selbst hängen an der Oberfläche und lassen sich
//! nicht einbinden; kopierte Bausteine würden auseinanderlaufen. Gesucht wird die Anfangszeile eines Bausteins auf oberster
//! Ebene; er reicht samt Attributen und Doku-Kommentar bis zur schließenden Klammer in Spalte 0 (Konstanten: bis `";`).

use std::path::{Path, PathBuf};

fn main() {
    let src = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../src");
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    println!("cargo:rerun-if-changed=build.rs");

    let mcp = read(&src, "mcp.rs");
    write(&out, "mcp_items.rs", &[
        item(&mcp, "mcp.rs", "pub enum McpLevel {"),
        item(&mcp, "mcp.rs", "impl<'de> Deserialize<'de> for McpLevel {"),
        item(&mcp, "mcp.rs", "impl McpLevel {"),
        item(&mcp, "mcp.rs", "pub fn short("),
        tool_levels(&mcp),
    ]);
    let hooks = read(&src, "hooks.rs");
    write(&out, "hooks_items.rs", &[item(&hooks, "hooks.rs", "pub(crate) fn deceptive("), item(&hooks, "hooks.rs", "pub fn untrusted_text(")]);
    let state = read(&src, "state.rs");
    write(&out, "state_items.rs", &[item(&state, "state.rs", "pub enum Lang {"), items(&state, "impl Lang {").join("\n")]);
    let time = read(&src, "time/store.rs");
    write(&out, "time_migrations.rs", &consts(&time, "time/store.rs"));
    let cal = read(&src, "calendar/store.rs");
    write(&out, "calendar_migrations.rs", &consts(&cal, "calendar/store.rs"));
}

fn read(src: &Path, name: &str) -> Vec<String> {
    let p = src.join(name);
    println!("cargo:rerun-if-changed={}", p.display());
    let text = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    text.lines().map(|l| l.trim_end_matches('\r').to_string()).collect()
}

fn write(out: &Path, name: &str, parts: &[String]) {
    std::fs::write(out.join(name), parts.join("\n")).unwrap();
}

/// Erste Zeile eines Bausteins samt der Attribute und Doku-Zeilen direkt darüber.
fn with_head(lines: &[String], at: usize) -> usize {
    let mut from = at;
    while from > 0 && (lines[from - 1].starts_with("#[") || lines[from - 1].starts_with("///")) {
        from -= 1;
    }
    from
}

fn items(lines: &[String], start: &str) -> Vec<String> {
    let mut found = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        if l.starts_with(start) {
            let end = lines[i..].iter().position(|l| l == "}").map(|n| i + n).unwrap_or_else(|| panic!("kein Ende: {start}"));
            found.push(lines[with_head(lines, i)..=end].join("\n"));
        }
    }
    found
}

fn item(lines: &[String], file: &str, start: &str) -> String {
    let mut v = items(lines, start);
    assert!(v.len() == 1, "src/{file}: „{start}“ {}-mal gefunden, genau einmal erwartet (crates/ticket-core/build.rs anpassen)", v.len());
    v.remove(0)
}

/// Alle Migrationen (`pub const MIGRATION…: &str = "…";`) einer Datei, auch später hinzugekommene.
fn consts(lines: &[String], file: &str) -> Vec<String> {
    let mut found = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        if l.starts_with("pub const MIGRATION") {
            let end = lines[i..].iter().position(|l| l.ends_with("\";")).map(|n| i + n).unwrap_or_else(|| panic!("src/{file}: kein Ende: {l}"));
            found.push(lines[with_head(lines, i)..=end].join("\n"));
        }
    }
    assert!(!found.is_empty(), "src/{file}: keine Migration gefunden (crates/ticket-core/build.rs anpassen)");
    found
}

/// `mcp::tool_level` aus der Werkzeugliste der App: je `ToolDef` die Zeilen `name: "…",` und `level: …,`.
fn tool_levels(lines: &[String]) -> String {
    let mut arms = String::new();
    let mut n = 0;
    for w in lines.windows(2) {
        let name = w[0].trim().strip_prefix("name: \"").and_then(|r| r.strip_suffix("\","));
        let level = w[1].trim().strip_prefix("level: ").and_then(|r| r.strip_suffix(','));
        if let (Some(name), Some(level)) = (name, level) {
            let level = level.rsplit("::").next().unwrap();
            assert!(["Off", "Read", "Control", "Manage"].contains(&level), "Stufe von {name}: {level}");
            arms.push_str(&format!("        \"{name}\" => Some(McpLevel::{level}),\n"));
            n += 1;
        }
    }
    assert!(n > 50, "Werkzeugliste in src/mcp.rs nicht erkannt ({n} Einträge, crates/ticket-core/build.rs anpassen)");
    format!("/// Mindeststufe eines Werkzeugs (aus `src/mcp.rs` erzeugt).\npub fn tool_level(name: &str) -> Option<McpLevel> {{\n    match name {{\n{arms}        _ => None,\n    }}\n}}\n")
}
