//! Klassisches Explorer-Kontextmenü (#525) als Kaskade unter HKCU – ohne Administratorrechte, rückgängig machbar. Unter
//! Windows 11 steht es unter „Weitere Optionen anzeigen“ (das erste Menü: [`super::win11`]).
//!
//! Aufbau (je Ziel ein Gruppenschlüssel, nur wenn dort mindestens ein Eintrag an ist – sonst keine leere Gruppe):
//!
//! ```text
//! Software\Classes\Directory\shell\Paneldeck              Ordner              (%1)
//! Software\Classes\Directory\Background\shell\Paneldeck   leerer Ordnerbereich (%V)
//! Software\Classes\*\shell\Paneldeck                      Dateien             (%1)
//!   MUIVerb=Paneldeck  Icon="<exe>"  SubCommands=""  PaneldeckCommand="<exe>" <instanz…>  PaneldeckLayout=1
//!   shell\01terminal  MUIVerb=…  command=<exe> <instanz…> --open "%1"     (mit Profil-Untermenü selbst eine Kaskade)
//!   shell\50pdf       MUIVerb=PDF  SubCommands=""  AppliesTo=…  shell\10pdf_merge …
//! ```
//!
//! `PaneldeckCommand` sagt, welche Instanz das Menü geschrieben hat (Status „an“ bzw. „anderes Paneldeck“). Datei-Einträge
//! sind über `AppliesTo` (Endungen) und `MultiSelectModel` gefiltert; Explorer startet bei einer Mehrfachauswahl einen
//! Prozess je Datei – der Hub sammelt sie ([`super::Collector`]).
//!
//! Bis 3.10 gab es flache Einträge (`Directory\…\Paneldeck`, `…\PaneldeckClaude`, `*\shell\PaneldeckEdit`); [`adopt`]
//! übernimmt ihren Zustand beim ersten Start, [`plan`] ersetzt sie.

use super::{Count, Entry, Kinds, ProfileItem, Settings, Sub, Target, ENTRIES, GROUP_TITLE, PDF_TITLE};
use crate::launch;
use crate::platform::registry::{RegOp, Store};
use crate::state::Lang;
use std::path::Path;

pub const FOLDER_KEY: &str = r"Software\Classes\Directory\shell\Paneldeck";
pub const BACKGROUND_KEY: &str = r"Software\Classes\Directory\Background\shell\Paneldeck";
pub const FILES_KEY: &str = r"Software\Classes\*\shell\Paneldeck";

/// Gruppenschlüssel: Schlüssel, Ziel, Platzhalter für den Pfad.
pub const GROUPS: [(&str, Target, &str); 3] = [(FOLDER_KEY, Target::Folder, "%1"), (BACKGROUND_KEY, Target::Folder, "%V"), (FILES_KEY, Target::Files, "%1")];

/// Flache Einträge bis 3.10 (neben den Gruppenschlüsseln, die früher dieselben Namen hatten).
pub const LEGACY_KEYS: [&str; 3] = [r"Software\Classes\Directory\shell\PaneldeckClaude", r"Software\Classes\Directory\Background\shell\PaneldeckClaude", r"Software\Classes\*\shell\PaneldeckEdit"];

/// Wert am Gruppenschlüssel: Befehl der Instanz, die das Menü geschrieben hat (`"<exe>" <instanz…>`).
pub const OWNER_VALUE: &str = "PaneldeckCommand";
/// Wert am Gruppenschlüssel: Aufbau-Version (ändert sich der Aufbau, schreibt der nächste Start neu).
pub const LAYOUT_VALUE: &str = "PaneldeckLayout";
pub const LAYOUT: &str = "1";

/// Alle Schlüssel, die Paneldeck für das klassische Menü anlegen kann (Deinstallation, Aufräumen, Sicherung).
pub fn all_keys() -> Vec<&'static str> {
    GROUPS.iter().map(|g| g.0).chain(LEGACY_KEYS).collect()
}

/// `"<exe>" <instanz…>` – Anfang jedes Befehls und Wert [`OWNER_VALUE`].
pub fn base(exe: &Path, args: &[String]) -> Result<String, String> {
    launch::command_line(exe, args)
}

/// Schlüsselname eines Eintrags: zweistellige Position (Menü-Reihenfolge) + Kennung.
pub fn verb_name(e: &Entry) -> String {
    let pos = ENTRIES.iter().position(|x| x.id == e.id).unwrap_or(0);
    format!("{:02}{}", pos + 1, e.id)
}

/// Kennung aus einem Schlüsselnamen (`07compare` → `compare`).
pub fn id_of_verb(name: &str) -> Option<&'static str> {
    let rest = name.get(2..)?;
    name.get(..2)?.chars().all(|c| c.is_ascii_digit()).then_some(())?;
    super::entry(rest).map(|e| e.id)
}

const PDF_VERB: &str = "50pdf";

/// `AppliesTo` für Dateiarten (Advanced Query Syntax); `None` = alle Dateien.
pub fn applies_to(kinds: Kinds) -> Option<String> {
    let exts = kinds.exts();
    (!exts.is_empty()).then(|| exts.iter().map(|e| format!("System.FileExtension:=.{e}")).collect::<Vec<_>>().join(" OR "))
}

/// Dateiarten mehrerer Einträge zusammen (für den Gruppenschlüssel); `Any`, sobald einer alle Dateien nimmt.
fn union(kinds: impl Iterator<Item = Kinds>) -> Kinds {
    let (mut pdf, mut img) = (false, false);
    for k in kinds {
        match k {
            Kinds::Any => return Kinds::Any,
            Kinds::Pdf => pdf = true,
            Kinds::Images | Kinds::PdfImages => img = true,
            Kinds::PdfOrImages => (pdf, img) = (true, true),
        }
    }
    match (pdf, img) {
        (true, true) => Kinds::PdfOrImages,
        (true, false) => Kinds::Pdf,
        (false, true) => Kinds::Images,
        (false, false) => Kinds::Any,
    }
}

fn set(key: &str, name: Option<&str>, value: &str) -> RegOp {
    RegOp::SetStr { key: key.into(), name: name.map(Into::into), value: value.into() }
}

/// Befehl eines Eintrags: `"<exe>" <instanz…> <argumente> "<platzhalter>"`.
fn command(base: &str, args: &[String], ph: &str) -> String {
    format!("{base} {} \"{ph}\"", args.join(" "))
}

/// Einen Eintrag (Unterschlüssel `shell\<name>`) schreiben.
fn verb_ops(ops: &mut Vec<RegOp>, parent: &str, e: &Entry, base: &str, ph: &str, profiles: Option<&[ProfileItem]>, lang: Lang) {
    let key = format!(r"{parent}\shell\{}", verb_name(e));
    ops.push(set(&key, Some("MUIVerb"), e.label(lang)));
    if e.target == Target::Files {
        // `Single`: nur bei genau einer markierten Datei sichtbar; sonst auch bei vielen (Explorer: ein Prozess je Datei).
        ops.push(set(&key, Some("MultiSelectModel"), if e.count == Count::One { "Single" } else { "Player" }));
        if let Some(q) = applies_to(e.kinds) {
            ops.push(set(&key, Some("AppliesTo"), &q));
        }
    }
    match profiles.filter(|p| !p.is_empty()) {
        // Profil-Untermenü: Standard + je Profil ein Eintrag.
        Some(profiles) => {
            ops.push(set(&key, Some("SubCommands"), ""));
            let d = format!(r"{key}\shell\00default");
            ops.push(set(&d, Some("MUIVerb"), lang.t("Standardprofil", "Default profile")));
            ops.push(set(&format!(r"{d}\command"), None, &command(base, &e.args(), ph)));
            for (i, (id, name)) in profiles.iter().take(MAX_PROFILES).enumerate() {
                let k = format!(r"{key}\shell\{:02}p{id}", i + 1);
                ops.push(set(&k, Some("MUIVerb"), name));
                ops.push(set(&format!(r"{k}\command"), None, &command(base, &Entry::profile_args(*id), ph)));
            }
        }
        None => ops.push(set(&format!(r"{key}\command"), None, &command(base, &e.args(), ph))),
    }
}

/// Höchstens so viele Profile im Untermenü.
pub const MAX_PROFILES: usize = 30;

/// Plan: alle Gruppen- und Altschlüssel entfernen, dann die Gruppen mit eingeschalteten Einträgen neu schreiben. Ist
/// nichts an, bleibt es beim Entfernen. Beschriftungen in `lang` (der gespeicherten Sprache).
pub fn plan(s: &Settings, profiles: &[ProfileItem], exe: &Path, args: &[String], lang: Lang) -> Result<Vec<RegOp>, String> {
    let base = base(exe, args)?;
    let mut ops: Vec<RegOp> = all_keys().into_iter().map(|k| RegOp::DeleteTree { key: k.into() }).collect();
    let icon = format!("\"{}\"", exe.to_string_lossy());
    for (key, target, ph) in GROUPS {
        let entries: Vec<&Entry> = s.enabled().into_iter().filter(|e| e.target == target).collect();
        if entries.is_empty() {
            continue;
        }
        ops.push(set(key, Some("MUIVerb"), GROUP_TITLE));
        ops.push(set(key, Some("Icon"), &icon));
        ops.push(set(key, Some("SubCommands"), ""));
        ops.push(set(key, Some(OWNER_VALUE), &base));
        ops.push(set(key, Some(LAYOUT_VALUE), LAYOUT));
        if target == Target::Files {
            ops.push(set(key, Some("MultiSelectModel"), "Player"));
            if let Some(q) = applies_to(union(entries.iter().map(|e| e.kinds))) {
                ops.push(set(key, Some("AppliesTo"), &q));
            }
        }
        for e in entries.iter().filter(|e| e.sub == Sub::Main) {
            let p = (e.id == "terminal" && s.profile_submenu).then_some(profiles);
            verb_ops(&mut ops, key, e, &base, ph, p, lang);
        }
        let pdf: Vec<&&Entry> = entries.iter().filter(|e| e.sub == Sub::Pdf).collect();
        if !pdf.is_empty() {
            let k = format!(r"{key}\shell\{PDF_VERB}");
            ops.push(set(&k, Some("MUIVerb"), PDF_TITLE));
            ops.push(set(&k, Some("SubCommands"), ""));
            ops.push(set(&k, Some("MultiSelectModel"), "Player"));
            if let Some(q) = applies_to(union(pdf.iter().map(|e| e.kinds))) {
                ops.push(set(&k, Some("AppliesTo"), &q));
            }
            for e in pdf {
                verb_ops(&mut ops, &k, e, &base, ph, None, lang);
            }
        }
    }
    Ok(ops)
}

/// Plan zum Entfernen von allem (Ausschalten, Deinstallation).
pub fn remove_plan() -> Vec<RegOp> {
    all_keys().into_iter().map(|k| RegOp::DeleteTree { key: k.into() }).collect()
}

/// Steht der Plan schon so in der Registry? (Werte gleich, keine zusätzlichen Einträge, keine entfernten Schlüssel.)
pub fn in_sync(store: &dyn Store, ops: &[RegOp]) -> bool {
    let written: Vec<&str> = ops.iter().filter_map(|o| if let RegOp::SetStr { key, .. } = o { Some(key.as_str()) } else { None }).collect();
    for o in ops {
        match o {
            RegOp::SetStr { key, name, value } => {
                if store.get(key, name.as_deref()).as_deref() != Some(value.as_str()) {
                    return false;
                }
            }
            // Ein Schlüssel, der gelöscht und nicht wieder geschrieben wird, darf nicht da sein.
            RegOp::DeleteTree { key } if !written.iter().any(|w| w.eq_ignore_ascii_case(key) || w.to_lowercase().starts_with(&format!("{}\\", key.to_lowercase()))) => {
                if store.exists(key) {
                    return false;
                }
            }
            _ => {}
        }
    }
    // Keine fremden bzw. veralteten Unterschlüssel unter den geschriebenen `shell`-Schlüsseln innerhalb der eigenen Gruppen
    // (das `shell` darüber, z. B. `*\shell`, gehört allen Programmen).
    let ours = |sh: &str| GROUPS.iter().any(|(g, _, _)| sh.to_lowercase().starts_with(&format!("{}\\", g.to_lowercase())));
    let mut shells: Vec<String> = written.iter().filter_map(|k| k.rfind(r"\shell\").map(|i| k[..i + 6].to_string())).filter(|sh| ours(sh)).collect();
    shells.sort();
    shells.dedup();
    for sh in shells {
        let mut want: Vec<String> = written.iter().filter_map(|k| k.strip_prefix(&format!(r"{sh}\"))).map(|r| r.split('\\').next().unwrap_or_default().to_lowercase()).collect();
        want.sort();
        want.dedup();
        let mut have: Vec<String> = store.subkeys(&sh).into_iter().map(|k| k.to_lowercase()).collect();
        have.sort();
        if have != want {
            return false;
        }
    }
    true
}

/// Wem gehört das klassische Menü?
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Owner {
    /// Nichts von Paneldeck eingetragen.
    None,
    /// Neuer Aufbau (3.11.0): Befehl der schreibenden Instanz.
    Group(String),
    /// Flache Einträge bis 3.10: gespeicherter Befehl des ersten gefundenen.
    Legacy(String),
}

/// Besitzer aus den Gruppenschlüsseln bzw. den alten flachen Einträgen.
pub fn owner(store: &dyn Store) -> Owner {
    for (key, ..) in GROUPS {
        if let Some(o) = store.get(key, Some(OWNER_VALUE)) {
            return Owner::Group(o);
        }
    }
    let legacy = [format!(r"{FOLDER_KEY}\command"), format!(r"{}\command", LEGACY_KEYS[0]), format!(r"{}\command", LEGACY_KEYS[2])];
    legacy.iter().find_map(|k| store.get(k, None)).map(Owner::Legacy).unwrap_or(Owner::None)
}

/// Zustand für die Einstellungen: aus, von dieser Instanz, von einer anderen (deren Befehl).
pub fn status(store: &dyn Store, exe: &Path, args: &[String]) -> crate::integration::Status {
    use crate::integration::Status;
    let me = base(exe, args).unwrap_or_default();
    match owner(store) {
        Owner::None => Status::Off,
        Owner::Group(o) if launch::same_command(&o, &me) => Status::Mine,
        Owner::Group(o) => Status::Other(o),
        Owner::Legacy(c) => {
            // flach: „mein“, wenn der Befehl mit dem Anfang dieser Instanz beginnt und danach nur noch Optionen folgen
            let rest = c.trim().to_lowercase();
            let me = me.to_lowercase();
            if rest.strip_prefix(&me).is_some_and(|r| r.trim_start().starts_with("--claude") || r.trim_start().starts_with("--open") || r.trim_start().starts_with("--edit")) {
                Status::Mine
            } else {
                Status::Other(c)
            }
        }
    }
}

/// Ergebnis der Übernahme beim ersten Start mit 3.11.0.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Adopted {
    /// Eingeschaltete Einträge.
    pub on: Vec<String>,
    pub profile_submenu: bool,
    /// Es gab Einträge dieser Instanz (dann wird neu geschrieben und Altes entfernt).
    pub found: bool,
}

/// Zustand des Systems übernehmen: Einträge, die auf diese Instanz zeigen, bleiben an (alte flache in die Gruppe
/// verschoben), alles andere aus. Einträge einer anderen Instanz bleiben unberührt.
pub fn adopt(store: &dyn Store, exe: &Path, args: &[String]) -> Adopted {
    let mut a = Adopted::default();
    let Ok(me) = base(exe, args) else { return a };
    // neuer Aufbau (z. B. vom Installer geschrieben)
    for (key, ..) in GROUPS {
        if !store.get(key, Some(OWNER_VALUE)).is_some_and(|o| launch::same_command(&o, &me)) {
            continue;
        }
        a.found = true;
        let shell = format!(r"{key}\shell");
        for v in store.subkeys(&shell) {
            if v.eq_ignore_ascii_case(PDF_VERB) {
                for p in store.subkeys(&format!(r"{shell}\{v}\shell")) {
                    if let Some(id) = id_of_verb(&p) {
                        a.on.push(id.into());
                    }
                }
            } else if let Some(id) = id_of_verb(&v) {
                if id == "terminal" && store.get(&format!(r"{shell}\{v}"), Some("SubCommands")).is_some() {
                    a.profile_submenu = true;
                }
                a.on.push(id.into());
            }
        }
    }
    // flache Einträge bis 3.10
    let legacy = [
        (format!(r"{FOLDER_KEY}\command"), launch::context_command(exe, args, false, "%1"), "terminal"),
        (format!(r"{}\command", LEGACY_KEYS[0]), launch::context_command(exe, args, true, "%1"), "claude"),
        (format!(r"{}\command", LEGACY_KEYS[2]), crate::integration::edit_context_command(exe, args), "open"),
    ];
    for (key, want, id) in legacy {
        if let (Some(have), Ok(want)) = (store.get(&key, None), want)
            && launch::same_command(&have, &want)
        {
            a.found = true;
            a.on.push(id.into());
        }
    }
    let mut s = Settings::default();
    for id in &a.on {
        s.set(id, true);
    }
    a.on = s.on;
    a
}

/// Zeigt irgendein Eintrag auf diese .exe (gleich welche Instanz)? Dann darf die Deinstallation alles entfernen.
pub fn points_to(store: &dyn Store, exe: &Path) -> bool {
    let exe = exe.to_string_lossy();
    let mut cmds: Vec<String> = GROUPS.iter().filter_map(|(k, ..)| store.get(k, Some(OWNER_VALUE))).collect();
    cmds.extend([format!(r"{FOLDER_KEY}\command"), format!(r"{}\command", LEGACY_KEYS[0]), format!(r"{}\command", LEGACY_KEYS[2])].iter().filter_map(|k| store.get(k, None)));
    cmds.iter().any(|c| launch::same_path(launch::program_of(c), &exe))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::registry::Mem;
    use std::path::PathBuf;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    fn exe() -> PathBuf {
        PathBuf::from(r"C:\Program Files\Paneldeck\paneldeck.exe")
    }

    const E: &str = r#""C:\Program Files\Paneldeck\paneldeck.exe""#;

    fn on(ids: &[&str]) -> Settings {
        let mut st = Settings { adopted: true, ..Default::default() };
        for id in ids {
            st.set(id, true);
        }
        st
    }

    /// Bisheriges Menü (wie 3.10 bzw. der alte Installer es schrieb) in die Attrappe.
    fn legacy(m: &mut Mem, exe: &Path, args: &[String], edit: bool) {
        let ops = [
            (FOLDER_KEY, false, "%1"),
            (BACKGROUND_KEY, false, "%V"),
            (LEGACY_KEYS[0], true, "%1"),
            (LEGACY_KEYS[1], true, "%V"),
        ];
        for (k, claude, ph) in ops {
            m.apply(&[set(k, None, "Open"), set(&format!(r"{k}\command"), None, &launch::context_command(exe, args, claude, ph).unwrap())]).unwrap();
        }
        if edit {
            m.apply(&[set(&format!(r"{}\command", LEGACY_KEYS[2]), None, &crate::integration::edit_context_command(exe, args).unwrap())]).unwrap();
        }
    }

    #[test]
    fn plan_writes_only_groups_with_entries() {
        let ops = plan(&on(&["terminal", "claude"]), &[], &exe(), &[], Lang::En).unwrap();
        let mut m = Mem::default();
        m.apply(&ops).unwrap();
        assert!(m.exists(FOLDER_KEY) && m.exists(BACKGROUND_KEY));
        assert!(!m.exists(FILES_KEY), "keine leere Datei-Gruppe");
        assert_eq!(m.get(FOLDER_KEY, Some("MUIVerb")).as_deref(), Some("Paneldeck"));
        assert_eq!(m.get(FOLDER_KEY, Some("SubCommands")).as_deref(), Some(""));
        assert_eq!(m.get(FOLDER_KEY, Some(OWNER_VALUE)).as_deref(), Some(E));
        assert_eq!(m.get(&format!(r"{FOLDER_KEY}\shell\01terminal\command"), None).unwrap(), format!(r#"{E} --open "%1""#));
        assert_eq!(m.get(&format!(r"{BACKGROUND_KEY}\shell\02claude\command"), None).unwrap(), format!(r#"{E} --claude --open "%V""#));
        assert_eq!(m.get(&format!(r"{FOLDER_KEY}\shell\01terminal"), Some("MUIVerb")).as_deref(), Some("Open terminal here"));
        assert_eq!(m.subkeys(&format!(r"{FOLDER_KEY}\shell")), ["01terminal", "02claude"]);
        assert!(in_sync(&m, &ops));
        // nichts an: nur Entfernen
        let off = plan(&on(&[]), &[], &exe(), &[], Lang::En).unwrap();
        assert!(off.iter().all(|o| matches!(o, RegOp::DeleteTree { .. })));
        m.apply(&off).unwrap();
        assert!(m.keys.values().all(|(k, _)| !k.contains("Paneldeck")));
    }

    #[test]
    fn files_group_filters_by_type_and_count() {
        let mut st = on(&["open", "compare", "img2img"]);
        st.on.push("pdf_compress".into()); // PDF-Einträge: eigene Untergruppe
        st.on.push("pdf_merge".into()); // nur bei mindestens zwei PDFs (#524)
        let ops = plan(&st, &[], &exe(), &s(&["--profile", "work"]), Lang::De).unwrap();
        let mut m = Mem::default();
        m.apply(&ops).unwrap();
        assert!(!m.exists(FOLDER_KEY) && !m.exists(BACKGROUND_KEY));
        assert_eq!(m.get(FILES_KEY, Some("MultiSelectModel")).as_deref(), Some("Player"));
        assert_eq!(m.get(FILES_KEY, Some("AppliesTo")), None, "„Öffnen“ gilt für alle Dateien");
        let c = format!(r"{FILES_KEY}\shell\07compare");
        assert_eq!(m.get(&format!(r"{c}\command"), None).unwrap(), format!(r#"{E} --profile work --ctx compare "%1""#));
        assert_eq!(m.get(&c, Some("MUIVerb")).as_deref(), Some("Zwei Dateien vergleichen"));
        let i = format!(r"{FILES_KEY}\shell\08img2img");
        assert_eq!(m.get(&i, Some("MultiSelectModel")).as_deref(), Some("Single"));
        assert!(m.get(&i, Some("AppliesTo")).unwrap().starts_with("System.FileExtension:=.png OR System.FileExtension:=.jpg"));
        assert_eq!(m.get(&format!(r"{FILES_KEY}\shell\06open\command"), None).unwrap(), format!(r#"{E} --profile work --edit "%1""#));
        let pdf = format!(r"{FILES_KEY}\shell\50pdf");
        assert_eq!(m.exists(&pdf), super::super::PDF_TOOLS_READY);
        assert_eq!(m.subkeys(&format!(r"{pdf}\shell")), ["10pdf_merge", "11pdf_compress"], "„Zusammenfügen“ hat sein Werkzeug (#524)");
        assert_eq!(m.get(&format!(r"{pdf}\shell\10pdf_merge"), Some("MultiSelectModel")).as_deref(), Some("Player"));
        assert_eq!(m.get(&format!(r"{pdf}\shell\11pdf_compress\command"), None).unwrap(), format!(r#"{E} --profile work --ctx pdf_compress "%1""#));
        assert_eq!(m.get(&pdf, Some("AppliesTo")).as_deref(), Some("System.FileExtension:=.pdf"));
        // nur PDF-/Bild-Einträge: die Gruppe erscheint nur für passende Dateien
        let ops = plan(&on(&["img2img"]), &[], &exe(), &[], Lang::En).unwrap();
        let mut m = Mem::default();
        m.apply(&ops).unwrap();
        assert!(m.get(FILES_KEY, Some("AppliesTo")).unwrap().contains(".webp"));
        assert_eq!(applies_to(Kinds::Pdf).as_deref(), Some("System.FileExtension:=.pdf"));
        assert_eq!(union([Kinds::Pdf, Kinds::Images].into_iter()), Kinds::PdfOrImages);
    }

    #[test]
    fn profile_submenu() {
        let mut st = on(&["terminal"]);
        st.profile_submenu = true;
        let profiles = vec![(3, "PowerShell 7".to_string()), (9, "Git Bash".to_string())];
        let ops = plan(&st, &profiles, &exe(), &[], Lang::En).unwrap();
        let mut m = Mem::default();
        m.apply(&ops).unwrap();
        let t = format!(r"{FOLDER_KEY}\shell\01terminal");
        assert_eq!(m.get(&t, Some("SubCommands")).as_deref(), Some(""));
        assert_eq!(m.get(&format!(r"{t}\shell\00default\command"), None).unwrap(), format!(r#"{E} --open "%1""#));
        assert_eq!(m.get(&format!(r"{t}\shell\02p9"), Some("MUIVerb")).as_deref(), Some("Git Bash"));
        assert_eq!(m.get(&format!(r"{t}\shell\01p3\command"), None).unwrap(), format!(r#"{E} --ctx terminal:3 "%1""#));
        assert!(!m.exists(&format!(r"{t}\command")));
        // ohne Profile: einfacher Eintrag
        let ops = plan(&st, &[], &exe(), &[], Lang::En).unwrap();
        assert!(ops.iter().any(|o| matches!(o, RegOp::SetStr { key, .. } if key.ends_with(r"01terminal\command"))));
        // Übernahme erkennt das Untermenü wieder
        let a = adopt(&m, &exe(), &[]);
        assert!(a.found && a.profile_submenu && a.on == ["terminal"]);
    }

    #[test]
    fn update_takes_over_legacy_entries() {
        // 3.10: Ordner-Menü und Editor-Eintrag an → nach dem Update: terminal, claude, open an; alles andere aus.
        let mut m = Mem::default();
        legacy(&mut m, &exe(), &[], true);
        m.apply(&[set(r"Software\Classes\*\shell\Other\command", None, "foreign")]).unwrap();
        assert_eq!(status(&m, &exe(), &[]), crate::integration::Status::Mine);
        let a = adopt(&m, &exe(), &[]);
        assert_eq!(a, Adopted { on: s(&["terminal", "claude", "open"]), profile_submenu: false, found: true });
        let st = Settings { adopted: true, on: a.on, ..Default::default() };
        let ops = plan(&st, &[], &exe(), &[], Lang::En).unwrap();
        assert!(!in_sync(&m, &ops));
        m.apply(&ops).unwrap();
        assert!(in_sync(&m, &ops));
        for k in LEGACY_KEYS {
            assert!(!m.exists(k), "{k} entfernt");
        }
        assert!(!m.exists(&format!(r"{FOLDER_KEY}\command")), "alter flacher Befehl am Gruppenschlüssel entfernt");
        assert_eq!(m.get(r"Software\Classes\*\shell\Other\command", None).as_deref(), Some("foreign"), "fremde Einträge bleiben");
        // nur das Ordner-Menü (ohne Editor-Eintrag)
        let mut m = Mem::default();
        legacy(&mut m, &exe(), &[], false);
        assert_eq!(adopt(&m, &exe(), &[]).on, ["terminal", "claude"]);
        // nichts eingetragen: nichts an, nichts zu tun
        assert_eq!(adopt(&Mem::default(), &exe(), &[]), Adopted::default());
        assert_eq!(status(&Mem::default(), &exe(), &[]), crate::integration::Status::Off);
    }

    #[test]
    fn other_instance_is_left_alone() {
        let mut m = Mem::default();
        legacy(&mut m, &exe(), &s(&["--profile", "work"]), true);
        let a = adopt(&m, &exe(), &[]);
        assert!(!a.found && a.on.is_empty(), "zeigt auf die Instanz „work“");
        assert!(status(&m, &exe(), &[]).other().is_some());
        assert!(status(&m, &exe(), &s(&["--profile", "work"])).is_mine());
        assert!(points_to(&m, &exe()), "Deinstallation: dieselbe .exe, egal welche Instanz");
        assert!(!points_to(&m, Path::new(r"D:\other\paneldeck.exe")));
        // neuer Aufbau einer anderen .exe
        let mut m = Mem::default();
        m.apply(&plan(&on(&["claude"]), &[], Path::new(r"D:\p\paneldeck.exe"), &[], Lang::En).unwrap()).unwrap();
        assert!(!adopt(&m, &exe(), &[]).found);
        assert_eq!(status(&m, &exe(), &[]).other(), Some(r#""D:\p\paneldeck.exe""#));
    }

    #[test]
    fn in_sync_sees_changes() {
        let st = on(&["terminal", "open"]);
        let ops = plan(&st, &[], &exe(), &[], Lang::En).unwrap();
        let mut m = Mem::default();
        m.apply(&ops).unwrap();
        assert!(in_sync(&m, &ops));
        // andere Sprache → andere Beschriftung
        assert!(!in_sync(&m, &plan(&st, &[], &exe(), &[], Lang::De).unwrap()));
        // ein zusätzlicher (veralteter) Eintrag
        m.apply(&[set(&format!(r"{FOLDER_KEY}\shell\99old\command"), None, "x")]).unwrap();
        assert!(!in_sync(&m, &ops));
        m.apply(&ops).unwrap();
        assert!(in_sync(&m, &ops));
        // ein übrig gebliebener alter Schlüssel
        m.apply(&[set(LEGACY_KEYS[2], None, "x")]).unwrap();
        assert!(!in_sync(&m, &ops));
        assert_eq!(id_of_verb("07compare"), Some("compare"));
        assert_eq!(id_of_verb("x7compare"), None);
        assert_eq!(id_of_verb("07nope"), None);
        assert_eq!(remove_plan().len(), 6);
    }
}
