//! Bearbeitungen eines Language Servers (#397, 3.5.0): `TextEdit`-Listen (Formatieren) und `WorkspaceEdit`
//! (Umbenennen, Code-Aktionen) werden zu einem geprüften Plan ([`EditPlan`]); angewendet wird nur im Editor-Puffer, je
//! Dokument als ein Rückgängig-Schritt ([`apply`] als reine Funktion, [`apply_to_document`] für den Editor) – nie auf
//! der Platte. Geschlossene Dateien öffnet später die Oberfläche im Editor und ändert sie dort.
//!
//! Sicherheit (Entscheidungen zu #397, wie die Vertrauensregeln aus #367):
//! - nur `file:`-Adressen ohne Rechnernamen, streng prozentkodiert, ohne `?`/`#`;
//! - Pfade werden *nach* dem Dekodieren bereinigt (`.`/`..`, auch als `%2e%2e` oder mit `%5C`) und müssen unter der
//!   Projektwurzel des Servers liegen (die ist vertraut, sonst liefe er nicht);
//! - nie Netzwerk- oder Gerätepfade (`\\server\…`, `\\?\…`, `\\.\…`), keine Datenströme (`x.rs:s`), keine Gerätenamen
//!   (`NUL`, `COM1` …), keine Namen mit Punkt oder Leerzeichen am Ende, keine Steuerzeichen;
//! - WSL-Server: geprüft wird der Linux-Pfad (Groß/Klein zählt) gegen die Linux-Wurzel, erst dann wird daraus
//!   `\\wsl.localhost\<Distribution>\…` (Namen mit `\` oder `"` abgelehnt: WSL bildet sie nicht ab);
//! - Dateien anlegen, umbenennen, löschen lehnt Paneldeck ab; der Plan führt sie als abgelehnt auf;
//! - jede Datei muss im selben Stand sein wie beim Fragen (Version des offenen Dokuments bzw. offen/geschlossen), eine
//!   genannte Version muss zur offenen passen; Bereiche dürfen sich nicht überlappen und nie mitten in einem Zeichen
//!   (z. B. einem UTF-16-Ersatzpaar) liegen;
//! - ein Plan mit abgelehnten Teilen ist nicht anwendbar (alles oder nichts, `failureHandling: abort`).

use super::proto::{Encoding, Pos, Span};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};

/// Höchstzahl Dateien in einer Bearbeitung.
pub const MAX_FILES: usize = 1000;
/// Höchstzahl Änderungen in einer Bearbeitung (alle Dateien zusammen) bzw. einer Formatier-Antwort.
pub const MAX_EDITS: usize = 200_000;

/// Eine Änderung des Servers: Bereich (in der ausgehandelten Kodierung) durch `new_text` ersetzen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextEdit {
    pub range: Span,
    pub new_text: String,
}

impl TextEdit {
    /// `TextEdit` bzw. `AnnotatedTextEdit` (die Anmerkung wird nicht gebraucht).
    pub fn parse(v: &Value) -> Option<TextEdit> {
        Some(TextEdit { range: Span::parse(v.get("range")?)?, new_text: v.get("newText")?.as_str()?.to_string() })
    }
}

/// Warum (ein Teil) einer Bearbeitung abgelehnt wurde. [`Refusal::code`] ist stabil (Protokoll, Oberfläche).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Keine `file:`-Adresse.
    NotFile,
    /// Netzwerk- oder Gerätepfad bzw. Adresse mit Rechnernamen.
    Remote,
    /// Unzulässiger Pfad (relativ, `..` über das Laufwerk hinaus, Steuerzeichen, Datenstrom, Gerätename …).
    BadPath,
    /// Außerhalb der Projektwurzel des Servers.
    OutsideRoot,
    /// Dokument inzwischen geändert bzw. geöffnet/geschlossen: erwarteter und aktueller Stand (`None` = nicht offen).
    VersionMismatch { expected: Option<i64>, current: Option<i64> },
    /// Datei anlegen, umbenennen oder löschen (lehnt Paneldeck in 3.5.0 immer ab).
    ResourceOperation,
    /// Änderungen überlappen sich.
    Overlap,
    /// Bereich ungültig (Ende vor Anfang, mitten in einem Zeichen).
    BadRange,
    /// Dieselbe Datei mehrmals in einer Bearbeitung.
    Duplicate,
    /// Zu viele Dateien oder Änderungen.
    TooLarge,
    /// Keine Projektwurzel bekannt (Bearbeitungen gehen dann nie).
    NoScope,
    /// Antwort passt nicht zum Protokoll.
    Malformed,
}

impl Refusal {
    pub fn code(&self) -> &'static str {
        match self {
            Refusal::NotFile => "not_file",
            Refusal::Remote => "remote",
            Refusal::BadPath => "bad_path",
            Refusal::OutsideRoot => "outside_root",
            Refusal::VersionMismatch { .. } => "version_mismatch",
            Refusal::ResourceOperation => "resource_operation",
            Refusal::Overlap => "overlap",
            Refusal::BadRange => "bad_range",
            Refusal::Duplicate => "duplicate",
            Refusal::TooLarge => "too_large",
            Refusal::NoScope => "no_scope",
            Refusal::Malformed => "malformed",
        }
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::VersionMismatch { expected, current } => write!(f, "version_mismatch (expected {expected:?}, current {current:?})"),
            r => f.write_str(r.code()),
        }
    }
}

/// Liste von `TextEdit` (Formatieren; `null` = keine Änderung). Alles oder nichts: ein kaputter Eintrag lehnt alles ab.
pub fn parse_text_edits(v: &Value) -> Result<Vec<TextEdit>, Refusal> {
    match v {
        Value::Null => Ok(Vec::new()),
        Value::Array(a) => {
            if a.len() > MAX_EDITS {
                return Err(Refusal::TooLarge);
            }
            a.iter().map(|e| TextEdit::parse(e).ok_or(Refusal::Malformed)).collect()
        }
        _ => Err(Refusal::Malformed),
    }
}

/// Bereiche in sich gültig (Anfang ≤ Ende) und ohne Überlappung – nach den Positionen, ohne Text. Gleicher Anfang geht
/// nur für Einfügungen (vor höchstens einer Ersetzung dort); mehrere Einfügungen an einer Stelle bleiben in ihrer
/// Reihenfolge. Liefert die Reihenfolge zum Anwenden (Indizes in `edits`).
pub fn check_edits(edits: &[TextEdit]) -> Result<Vec<usize>, Refusal> {
    if edits.iter().any(|e| e.range.start > e.range.end) {
        return Err(Refusal::BadRange);
    }
    let mut order: Vec<usize> = (0..edits.len()).collect();
    order.sort_by_key(|&i| (edits[i].range.start, edits[i].range.end, i));
    if order.windows(2).any(|w| edits[w[1]].range.start < edits[w[0]].range.end) {
        return Err(Refusal::Overlap);
    }
    Ok(order)
}

// ------------------------------------------------------------------------------------------------ Pfade

/// Schreibweise der Pfade eines Servers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathStyle {
    /// `C:\…`, ohne Groß/Klein.
    Windows,
    /// `/…`, Groß/Klein zählt (Unix bzw. Linux-Pfade eines WSL-Servers).
    Unix,
}

impl PathStyle {
    /// Schreibweise dieses Rechners.
    pub fn host() -> PathStyle {
        if cfg!(windows) { PathStyle::Windows } else { PathStyle::Unix }
    }
}

/// Bereinigter absoluter Pfad: Laufwerk (Windows) und Abschnitte.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Norm {
    drive: Option<char>,
    parts: Vec<String>,
}

impl Norm {
    fn text(&self, style: PathStyle) -> String {
        match style {
            PathStyle::Windows => format!("{}:\\{}", self.drive.unwrap_or('C'), self.parts.join("\\")),
            PathStyle::Unix => format!("/{}", self.parts.join("/")),
        }
    }

    fn key(&self, style: PathStyle) -> String {
        match style {
            PathStyle::Windows => self.text(style).to_lowercase(),
            PathStyle::Unix => self.text(style),
        }
    }

    /// Echt unterhalb von `root` (die Wurzel selbst zählt nicht: sie ist ein Ordner).
    fn below(&self, root: &Norm, style: PathStyle) -> bool {
        if self.parts.len() <= root.parts.len() || self.drive != root.drive {
            return false;
        }
        match style {
            PathStyle::Windows => root.parts.iter().zip(&self.parts).all(|(a, b)| a.to_lowercase() == b.to_lowercase()),
            PathStyle::Unix => root.parts.iter().zip(&self.parts).all(|(a, b)| a == b),
        }
    }
}

/// Gerätenamen von Windows (auch mit Endung, `NUL.txt`, und mit Leerzeichen vor dem Punkt).
fn reserved_name(c: &str) -> bool {
    let stem = c.split('.').next().unwrap_or("").trim_end_matches(' ').to_uppercase();
    if ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&stem.as_str()) {
        return true;
    }
    let ch: Vec<char> = stem.chars().collect();
    ch.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && "0123456789¹²³".contains(ch[3])
}

/// Teil eines Windows-Pfads, der nicht als gewöhnlicher Name taugt (Steuer- und Sonderzeichen, Punkt/Leerzeichen am Ende,
/// Gerätename); auch für das Auspacken von Sprachpaket und llama.cpp (`app::update::zip::safe_rel_windows`).
pub(crate) fn bad_windows_part(c: &str) -> bool {
    c.chars().any(|ch| ch < ' ' || "<>:\"|?*".contains(ch)) || c.ends_with('.') || c.ends_with(' ') || reserved_name(c)
}

/// Pfad bereinigen und prüfen (siehe Modul).
fn normalize(p: &str, style: PathStyle) -> Result<Norm, Refusal> {
    if p.contains('\0') {
        return Err(Refusal::BadPath);
    }
    let mut parts: Vec<String> = Vec::new();
    match style {
        PathStyle::Windows => {
            let s = p.replace('/', "\\");
            if s.starts_with("\\\\") {
                return Err(Refusal::Remote);
            }
            let b = s.as_bytes();
            if !(b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b.len() == 2 || b[2] == b'\\')) {
                return Err(Refusal::BadPath);
            }
            for c in s[2..].split('\\') {
                match c {
                    "" | "." => {}
                    ".." => {
                        parts.pop().ok_or(Refusal::BadPath)?;
                    }
                    c if bad_windows_part(c) => return Err(Refusal::BadPath),
                    c => parts.push(c.to_string()),
                }
            }
            Ok(Norm { drive: Some((b[0] as char).to_ascii_uppercase()), parts })
        }
        PathStyle::Unix => {
            if !p.starts_with('/') {
                return Err(Refusal::BadPath);
            }
            for c in p.split('/') {
                match c {
                    "" | "." => {}
                    ".." => {
                        parts.pop().ok_or(Refusal::BadPath)?;
                    }
                    c if c.chars().any(char::is_control) => return Err(Refusal::BadPath),
                    c => parts.push(c.to_string()),
                }
            }
            Ok(Norm { drive: None, parts })
        }
    }
}

/// Strenges Prozent-Dekodieren (`%` braucht zwei Hex-Ziffern).
fn percent_decode(s: &str) -> Option<Vec<u8>> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let h = b.get(i + 1..i + 3)?;
            if !h.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            out.push(u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    Some(out)
}

/// `file:`-Adresse → Pfad in der Schreibweise `style` (noch nicht bereinigt).
fn decode_uri(uri: &str, style: PathStyle) -> Result<String, Refusal> {
    let rest = match uri.get(..7) {
        Some(s) if s.eq_ignore_ascii_case("file://") => &uri[7..],
        _ => return Err(Refusal::NotFile),
    };
    if rest.contains(['?', '#']) {
        return Err(Refusal::BadPath);
    }
    match rest.find('/') {
        Some(0) => {}
        Some(_) => return Err(Refusal::Remote),
        None => return Err(Refusal::BadPath),
    }
    let path = String::from_utf8(percent_decode(rest).ok_or(Refusal::Malformed)?).map_err(|_| Refusal::Malformed)?;
    Ok(match style {
        PathStyle::Windows => {
            let t = path.strip_prefix('/').unwrap_or(&path);
            let b = t.as_bytes();
            if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' { t.to_string() } else { path }
        }
        PathStyle::Unix => path,
    })
}

/// Projektwurzel eines Servers: Grenze für Bearbeitungen und Umrechnung seiner Adressen in Pfade für den Editor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditScope {
    /// Wurzel in der Form des Editors (WSL: `\\wsl.localhost\<D>\…`).
    pub root: PathBuf,
    /// WSL-Server: (Distribution, Wurzel als Linux-Pfad); seine Adressen sind Linux-Pfade.
    pub wsl: Option<(String, String)>,
    style: PathStyle,
    /// Bereinigte Wurzel (`None` = unbrauchbar: jede Bearbeitung abgelehnt).
    norm: Option<Norm>,
}

impl EditScope {
    /// Server auf diesem Rechner.
    pub fn local(root: &Path) -> EditScope {
        Self::with_style(root, PathStyle::host())
    }

    /// Mit fester Schreibweise (Tests auf allen Systemen).
    pub(crate) fn with_style(root: &Path, style: PathStyle) -> EditScope {
        EditScope { root: root.to_path_buf(), wsl: None, style, norm: normalize(&root.to_string_lossy(), style).ok() }
    }

    /// Server in einer WSL-Distribution mit der Wurzel `root_linux`.
    pub fn wsl(distro: &str, root_linux: &str) -> EditScope {
        EditScope { root: PathBuf::from(crate::wsl::linux_to_unc(distro, root_linux)), wsl: Some((distro.to_string(), root_linux.to_string())), style: PathStyle::Unix, norm: normalize(root_linux, PathStyle::Unix).ok() }
    }

    /// Bereich des Servers aus der Wurzel der Verwaltung und dem Start (`lsp_root` = WSL).
    pub fn for_server(root: &Path, launch: &super::servers::Launch) -> EditScope {
        if let Some(linux) = &launch.lsp_root
            && let Some((distro, _)) = crate::wsl::unc_to_linux(&root.to_string_lossy())
        {
            let mut s = Self::wsl(&distro, linux);
            s.root = root.to_path_buf();
            return s;
        }
        Self::local(root)
    }

    fn resolve(&self, uri: &str) -> Result<(Norm, PathBuf, bool), Refusal> {
        let n = normalize(&decode_uri(uri, self.style)?, self.style)?;
        // WSL bildet `\` und `"` nicht auf Ersatzzeichen ab: als UNC-Pfad wären es Trenner bzw. ungültig (andere Datei).
        if self.wsl.is_some() && n.parts.iter().any(|p| p.contains(['\\', '"'])) {
            return Err(Refusal::BadPath);
        }
        let inside = self.norm.as_ref().is_some_and(|r| n.below(r, self.style));
        let path = match &self.wsl {
            Some((d, _)) => PathBuf::from(crate::wsl::linux_to_unc(d, &n.text(PathStyle::Unix))),
            None => PathBuf::from(n.text(self.style)),
        };
        Ok((n, path, inside))
    }

    /// Adresse → Pfad für den Editor zum Lesen/Navigieren (keine Grenze, aber nie Netzwerk/Geräte); `bool` = unter
    /// der Wurzel.
    pub fn path_of(&self, uri: &str) -> Result<(PathBuf, bool), Refusal> {
        self.resolve(uri).map(|(_, p, i)| (p, i))
    }

    /// Adresse → Pfad für eine Bearbeitung: muss unter der Wurzel liegen.
    pub fn edit_path(&self, uri: &str) -> Result<PathBuf, Refusal> {
        if self.norm.is_none() {
            return Err(Refusal::NoScope);
        }
        match self.resolve(uri)? {
            (_, p, true) => Ok(p),
            _ => Err(Refusal::OutsideRoot),
        }
    }

    /// Vergleichsform einer Adresse: gleiche Datei = gleicher Schlüssel (`%3A`, `..`, Groß/Klein unter Windows).
    pub fn key(&self, uri: &str) -> Option<String> {
        self.resolve(uri).ok().map(|(n, _, _)| n.key(self.style))
    }

    /// Offene Dokumente (Adresse → Version) nach Schlüssel: Schlüssel → (Adresse, Version).
    pub(crate) fn keyed(&self, docs: &HashMap<String, i64>) -> HashMap<String, (String, i64)> {
        docs.iter().filter_map(|(u, v)| Some((self.key(u)?, (u.clone(), *v)))).collect()
    }
}

/// Ziel einer Adresse für die Navigation: Pfad (falls erlaubt) und ob er unter der Wurzel liegt. Ohne Bereich nach
/// der Schreibweise dieses Rechners, nie unter einer Wurzel.
pub fn locate(scope: Option<&EditScope>, uri: &str) -> (Option<PathBuf>, bool) {
    match scope {
        Some(s) => s.path_of(uri).map_or((None, false), |(p, i)| (Some(p), i)),
        None => {
            let st = PathStyle::host();
            (decode_uri(uri, st).and_then(|p| normalize(&p, st)).ok().map(|n| PathBuf::from(n.text(st))), false)
        }
    }
}

// ------------------------------------------------------------------------------------------------ Plan

/// Zustand einer Datei, gegen den der Server die Änderungen berechnet hat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// Im Server offen: `uri` = Adresse, unter der Paneldeck sie geöffnet hat, mit dieser Version.
    Open { uri: String, version: i64 },
    /// Nicht offen: die Änderungen gelten für den Inhalt auf der Platte (die Oberfläche öffnet die Datei im Editor und
    /// wendet sie nur an, wenn der Puffer der Platte entspricht).
    Closed,
}

/// Änderungen an einer Datei (in der Reihenfolge zum Anwenden).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileEdit {
    /// Adresse, wie der Server sie nannte.
    pub uri: String,
    /// Pfad für den Editor (unter der Wurzel).
    pub path: PathBuf,
    pub target: Target,
    pub edits: Vec<TextEdit>,
    key: String,
}

/// Art eines Teils einer Bearbeitung.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PartKind {
    Text,
    Create,
    Rename,
    Delete,
}

/// Ein abgelehnter Teil (für die Anzeige).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused {
    pub kind: PartKind,
    pub uri: String,
    /// Umbenennen: neue Adresse.
    pub new_uri: Option<String>,
    pub reason: Refusal,
}

/// Geprüfte Bearbeitung eines Servers (aus einem `WorkspaceEdit`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EditPlan {
    pub files: Vec<FileEdit>,
    pub refused: Vec<Refused>,
    /// Eine Änderungsanmerkung verlangt eine Bestätigung (`needsConfirmation`).
    pub needs_confirmation: bool,
}

impl EditPlan {
    /// Anwendbar: nichts abgelehnt und mindestens eine Änderung.
    pub fn applicable(&self) -> bool {
        self.refused.is_empty() && self.files.iter().any(|f| !f.edits.is_empty())
    }

    pub fn edit_count(&self) -> usize {
        self.files.iter().map(|f| f.edits.len()).sum()
    }

    /// Vor dem Anwenden erneut: sind die offenen Dokumente (`now`: Adresse → Version) noch im Stand des Plans?
    pub fn still_current(&self, scope: &EditScope, now: &HashMap<String, i64>) -> Result<(), Refusal> {
        let now_k = scope.keyed(now);
        for f in &self.files {
            let cur = now_k.get(&f.key).map(|(_, v)| *v);
            let want = match &f.target {
                Target::Open { version, .. } => Some(*version),
                Target::Closed => None,
            };
            if cur != want {
                return Err(Refusal::VersionMismatch { expected: want, current: cur });
            }
        }
        Ok(())
    }
}

/// Einen `WorkspaceEdit` prüfen. `now` = offene Dokumente jetzt, `asked` = beim Fragen (Adresse → Version); jede
/// berührte Datei muss in beiden gleich sein (sonst rechnete der Server mit einem alten Stand). `documentChanges` geht
/// vor `changes` (wie in LSP). `Err` nur für eine unbrauchbare Antwort als Ganzes.
pub fn plan(edit: &Value, scope: Option<&EditScope>, now: &HashMap<String, i64>, asked: Option<&HashMap<String, i64>>) -> Result<EditPlan, Refusal> {
    let Some(scope) = scope else { return Err(Refusal::NoScope) };
    if edit.is_null() {
        return Ok(EditPlan::default());
    }
    let o = edit.as_object().ok_or(Refusal::Malformed)?;
    let mut plan = EditPlan { needs_confirmation: o.get("changeAnnotations").and_then(Value::as_object).is_some_and(|m| m.values().any(|a| a.get("needsConfirmation").and_then(Value::as_bool) == Some(true))), ..Default::default() };
    // (Adresse, genannte Version, Änderungen)
    let mut parts: Vec<(String, Option<i64>, &Value)> = Vec::new();
    if let Some(dc) = o.get("documentChanges").filter(|v| !v.is_null()) {
        let a = dc.as_array().ok_or(Refusal::Malformed)?;
        if a.len() > MAX_FILES {
            return Err(Refusal::TooLarge);
        }
        for d in a {
            if let Some(k) = d.get("kind").and_then(Value::as_str) {
                let kind = match k {
                    "create" => PartKind::Create,
                    "rename" => PartKind::Rename,
                    "delete" => PartKind::Delete,
                    _ => return Err(Refusal::Malformed),
                };
                let s = |f: &str| d.get(f).and_then(Value::as_str).map(str::to_string);
                let uri = s(if kind == PartKind::Rename { "oldUri" } else { "uri" }).unwrap_or_default();
                let new_uri = if kind == PartKind::Rename { s("newUri") } else { None };
                plan.refused.push(Refused { kind, uri, new_uri, reason: Refusal::ResourceOperation });
                continue;
            }
            let td = d.get("textDocument").ok_or(Refusal::Malformed)?;
            let uri = td.get("uri").and_then(Value::as_str).ok_or(Refusal::Malformed)?;
            parts.push((uri.to_string(), td.get("version").and_then(Value::as_i64), d.get("edits").unwrap_or(&Value::Null)));
        }
    } else if let Some(ch) = o.get("changes").filter(|v| !v.is_null()) {
        let m = ch.as_object().ok_or(Refusal::Malformed)?;
        if m.len() > MAX_FILES {
            return Err(Refusal::TooLarge);
        }
        parts.extend(m.iter().map(|(u, e)| (u.clone(), None, e)));
    }
    let now_k = scope.keyed(now);
    let asked_k = asked.map(|a| scope.keyed(a));
    let mut seen = HashSet::new();
    let mut total = 0usize;
    for (uri, version, edits) in parts {
        match file_edit(scope, &uri, version, edits, &now_k, asked_k.as_ref(), &mut seen, &mut total) {
            Ok(f) => plan.files.push(f),
            Err(Refusal::TooLarge) => return Err(Refusal::TooLarge),
            Err(reason) => plan.refused.push(Refused { kind: PartKind::Text, uri, new_uri: None, reason }),
        }
    }
    Ok(plan)
}

#[allow(clippy::too_many_arguments)]
fn file_edit(scope: &EditScope, uri: &str, version: Option<i64>, edits: &Value, now: &HashMap<String, (String, i64)>, asked: Option<&HashMap<String, (String, i64)>>, seen: &mut HashSet<String>, total: &mut usize) -> Result<FileEdit, Refusal> {
    let path = scope.edit_path(uri)?;
    let key = scope.key(uri).ok_or(Refusal::BadPath)?;
    if !seen.insert(key.clone()) {
        return Err(Refusal::Duplicate);
    }
    let list = parse_text_edits(edits)?;
    *total += list.len();
    if *total > MAX_EDITS {
        return Err(Refusal::TooLarge);
    }
    let order = check_edits(&list)?;
    let cur = now.get(&key);
    let cur_v = cur.map(|(_, v)| *v);
    if let Some(a) = asked {
        let was = a.get(&key).map(|(_, v)| *v);
        if was != cur_v {
            return Err(Refusal::VersionMismatch { expected: was, current: cur_v });
        }
    }
    if let Some(v) = version
        && cur_v != Some(v)
    {
        return Err(Refusal::VersionMismatch { expected: Some(v), current: cur_v });
    }
    let target = match cur {
        Some((u, v)) => Target::Open { uri: u.clone(), version: *v },
        None => Target::Closed,
    };
    Ok(FileEdit { uri: uri.to_string(), path, target, edits: order.into_iter().map(|i| list[i].clone()).collect(), key })
}

// ------------------------------------------------------------------------------------------------ Anwenden

fn units(c: char, enc: Encoding) -> u64 {
    match enc {
        Encoding::Utf16 => c.len_utf16() as u64,
        Encoding::Utf8 => c.len_utf8() as u64,
        Encoding::Utf32 => 1,
    }
}

/// Byte-Bereiche der Änderungen in `text` (in der Reihenfolge zum Anwenden) mit dem Index der Änderung. Zeilenenden
/// wie LSP: `\n`, `\r\n`, `\r`. Spalte hinter dem Zeilenende = Zeilenende (LSP), Zeile hinter dem Text = Textende (wie
/// VS Code); mitten in einem Zeichen (z. B. zwischen den Hälften eines UTF-16-Ersatzpaars) = abgelehnt. Jede Zeile
/// wird höchstens einmal durchlaufen (auch bei vielen Änderungen in einer langen Zeile).
fn byte_ranges(text: &str, edits: &[TextEdit], enc: Encoding) -> Result<Vec<(Range<usize>, usize)>, Refusal> {
    let order = check_edits(edits)?;
    let b = text.as_bytes();
    let (mut starts, mut ends) = (vec![0usize], Vec::new());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'\n' => {
                ends.push(i);
                i += 1;
                starts.push(i);
            }
            b'\r' => {
                ends.push(i);
                i += if b.get(i + 1) == Some(&b'\n') { 2 } else { 1 };
                starts.push(i);
            }
            _ => i += 1,
        }
    }
    ends.push(b.len());
    let mut pos: Vec<(Pos, usize)> = edits.iter().enumerate().flat_map(|(k, e)| [(e.range.start, 2 * k), (e.range.end, 2 * k + 1)]).collect();
    pos.sort();
    let mut off = vec![0usize; edits.len() * 2];
    let (mut line_at, mut byte, mut unit) = (usize::MAX, 0usize, 0u64);
    for (p, slot) in pos {
        let line = p.line as usize;
        if line >= starts.len() {
            off[slot] = b.len();
            continue;
        }
        if line != line_at {
            (line_at, byte, unit) = (line, starts[line], 0);
        }
        let want = p.character as u64;
        loop {
            if unit == want || byte >= ends[line] {
                off[slot] = byte;
                break;
            }
            let c = text[byte..].chars().next().ok_or(Refusal::BadRange)?;
            let w = units(c, enc);
            if unit + w > want {
                return Err(Refusal::BadRange);
            }
            unit += w;
            byte += c.len_utf8();
        }
    }
    let mut out = Vec::with_capacity(edits.len());
    let mut last = 0usize;
    for k in order {
        let (s, e) = (off[2 * k], off[2 * k + 1]);
        if s > e {
            return Err(Refusal::BadRange);
        }
        if s < last {
            return Err(Refusal::Overlap);
        }
        last = e;
        out.push((s..e, k));
    }
    Ok(out)
}

/// Änderungen auf einen Text anwenden (alle oder keine), reine Funktion. Positionen in `enc`.
pub fn apply(text: &str, edits: &[TextEdit], enc: Encoding) -> Result<String, Refusal> {
    let ranges = byte_ranges(text, edits, enc)?;
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (r, k) in ranges {
        out.push_str(&text[at..r.start]);
        out.push_str(&edits[k].new_text);
        at = r.end;
    }
    out.push_str(&text[at..]);
    Ok(out)
}

/// Änderungen als Zeichenbereiche in `text` (für [`crate::editor::Document::apply_edits`]).
pub fn char_edits(text: &str, edits: &[TextEdit], enc: Encoding) -> Result<Vec<(Range<usize>, String)>, Refusal> {
    let ranges = byte_ranges(text, edits, enc)?;
    // Die Grenzen steigen (Anfang ≤ Ende ≤ nächster Anfang): einmal durchzählen.
    let (mut cb, mut cc) = (0usize, 0usize);
    let mut to_char = |b: usize| {
        cc += text[cb..b].chars().count();
        cb = b;
        cc
    };
    Ok(ranges.into_iter().map(|(r, k)| (to_char(r.start)..to_char(r.end), edits[k].new_text.clone())).collect())
}

/// Änderungen im Editor anwenden: ein Rückgängig-Schritt, Auswahlen folgen dem Text, Zeilenenden des neuen Texts wie
/// im Dokument (`\n`). Liefert, ob sich etwas geändert hat. Prüft die Bereiche gegen den aktuellen Text wie [`apply`];
/// den Stand (Version) prüft der Aufrufer vorher ([`EditPlan::still_current`] bzw. die Version beim Fragen).
pub fn apply_to_document(doc: &mut crate::editor::Document, sels: &mut crate::editor::Selections, edits: &[TextEdit], enc: Encoding, origin: crate::editor::EditOrigin) -> Result<bool, Refusal> {
    let list = char_edits(&doc.text(), edits, enc)?;
    doc.break_undo_group();
    let r = doc.apply_edits(sels, list.into_iter().map(|(r, t)| crate::editor::TextEdit::new(r, t)).collect(), origin);
    doc.break_undo_group();
    r.map_err(|_| Refusal::BadRange)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn te(l0: u32, c0: u32, l1: u32, c1: u32, t: &str) -> TextEdit {
        TextEdit { range: Span { start: Pos { line: l0, character: c0 }, end: Pos { line: l1, character: c1 } }, new_text: t.to_string() }
    }

    fn win() -> EditScope {
        EditScope::with_style(Path::new(r"C:\Work\Proj"), PathStyle::Windows)
    }

    #[test]
    fn paths_must_stay_inside_the_root_after_decoding_and_normalizing() {
        let s = win();
        let ok = |u: &str| s.edit_path(u).map(|p| p.to_string_lossy().to_string());
        assert_eq!(ok("file:///c:/work/proj/src/a.rs").as_deref(), Ok(r"C:\work\proj\src\a.rs"));
        assert_eq!(ok("file:///C%3A/Work/Proj/a%20b.rs").as_deref(), Ok(r"C:\Work\Proj\a b.rs"), "vscode-uri-Form");
        assert_eq!(ok("FILE:///c:/work/proj/x.rs").as_deref(), Ok(r"C:\work\proj\x.rs"), "Schema ohne Groß/Klein");
        assert_eq!(ok("file:///c:/work/proj/src/../b.rs").as_deref(), Ok(r"C:\work\proj\b.rs"));
        // `..` hinaus – auch kodiert und mit kodiertem Backslash
        for u in ["file:///c:/work/proj/../other/x.rs", "file:///c:/work/proj/%2e%2e/other/x.rs", "file:///c:/work/proj/src%5C..%5C..%5Cother%5Cx.rs", "file:///c:/work/projx/a.rs", "file:///d:/work/proj/a.rs", "file:///c:/work/proj"] {
            assert_eq!(s.edit_path(u), Err(Refusal::OutsideRoot), "{u}");
        }
        assert_eq!(s.edit_path("file:///c:/../../x"), Err(Refusal::BadPath), "über das Laufwerk hinaus");
        // UNC, Rechnername, Geräte
        for u in ["file://server/share/proj/a.rs", "file:////server/share/a.rs", "file:///%5C%5Cserver/share/a.rs", "file:///%5C%5C%3F%5Cc:/work/proj/a.rs", "file:///%5C%5C.%5Cpipe%5Cx"] {
            assert_eq!(s.edit_path(u), Err(Refusal::Remote), "{u}");
        }
        for u in ["file:///c:/work/proj/a.rs:stream", "file:///c:/work/proj/NUL", "file:///c:/work/proj/com1.txt", "file:///c:/work/proj/a.rs.", "file:///c:/work/proj/a%00.rs", "file:///c:/work/proj/a%0A.rs", "file:///work/proj/a.rs", "file:///c:/work/proj/a.rs?x", "file:///c:/work/proj/a#b"] {
            assert!(matches!(s.edit_path(u), Err(Refusal::BadPath)), "{u}: {:?}", s.edit_path(u));
        }
        assert_eq!(s.edit_path("https://x/y"), Err(Refusal::NotFile));
        assert_eq!(s.edit_path("untitled:Untitled-1"), Err(Refusal::NotFile));
        assert_eq!(s.edit_path("file:///c:/work/proj/%zz"), Err(Refusal::Malformed));
        assert_eq!(s.edit_path("file:///c:/work/proj/%+f"), Err(Refusal::Malformed), "kein Vorzeichen als Hex");
        // Navigation: außerhalb erlaubt (nur Lesen), Netzwerk nie
        assert_eq!(s.path_of("file:///c:/rust/lib.rs").map(|(p, i)| (p.to_string_lossy().to_string(), i)), Ok((r"C:\rust\lib.rs".to_string(), false)));
        assert_eq!(s.path_of("file://evil/share/x.rs"), Err(Refusal::Remote));
        // Review 3.13.0 (25): kein Netzpfad als Ziel, in keiner Schreibweise – auch ohne bekannte Wurzel.
        for u in ["file://evil/share/x.rs", "file:////evil/share/x.rs", "file://///evil/share/x.rs", "file:///%2Fevil/share/x.rs", "file:///%2F%2Fevil/share/x.rs", "file:///%5C%5Cevil%5Cshare%5Cx.rs", "file:///%5C/evil/share/x.rs", "file:///%5C%5C%3F%5CUNC%5Cevil%5Cshare%5Cx.rs"] {
            assert_eq!(locate(Some(&s), u), (None, false), "{u}");
            if cfg!(windows) {
                assert_eq!(locate(None, u), (None, false), "{u}");
            }
        }
        assert_eq!(s.key("file:///C%3A/WORK/proj/./a.rs"), s.key("file:///c:/work/proj/a.rs"));
        // Unbrauchbare Wurzel: nichts geht
        let bad = EditScope::with_style(Path::new("relative"), PathStyle::Windows);
        assert_eq!(bad.edit_path("file:///c:/x/a.rs"), Err(Refusal::NoScope));
    }

    #[test]
    fn wsl_paths_are_checked_as_linux_paths_and_mapped_back() {
        let s = EditScope::wsl("Ubuntu", "/home/u/proj");
        let p = s.edit_path("file:///home/u/proj/src/main.rs").unwrap();
        assert_eq!(p.to_string_lossy(), r"\\wsl.localhost\Ubuntu\home\u\proj\src\main.rs");
        assert_eq!(s.edit_path("file:///home/u/Proj/a.rs"), Err(Refusal::OutsideRoot), "Groß/Klein zählt unter Linux");
        assert_eq!(s.edit_path("file:///home/u/proj/../.ssh/authorized_keys"), Err(Refusal::OutsideRoot));
        assert_eq!(s.edit_path("file:///mnt/c/Users/u/a.rs"), Err(Refusal::OutsideRoot), "Laufwerke von Windows");
        assert_eq!(s.edit_path("file://host/home/u/proj/a.rs"), Err(Refusal::Remote));
        // `\` ist unter Linux ein Zeichen; WSL bildet es nicht ab – als UNC-Pfad wäre es eine andere Datei (`a/b.rs`)
        assert_eq!(s.edit_path("file:///home/u/proj/a%5Cb.rs"), Err(Refusal::BadPath));
        assert_eq!(s.edit_path("file:///home/u/proj/a\"b.rs"), Err(Refusal::BadPath));
        let (nav, inside) = s.path_of("file:///usr/lib/x.h").unwrap();
        assert_eq!((nav.to_string_lossy().to_string(), inside), (r"\\wsl.localhost\Ubuntu\usr\lib\x.h".to_string(), false));
        // Aus dem Start: WSL über `lsp_root`, die Wurzel bleibt die der Verwaltung
        let l = super::super::servers::Launch { program: PathBuf::from("wsl.exe"), args: vec![], found: PathBuf::from("x"), rustup_proxy: false, lsp_root: Some("/home/u/proj".into()), raw_tail: None, invalid: None };
        let f = EditScope::for_server(Path::new(r"\\wsl$\Ubuntu\home\u\proj"), &l);
        assert_eq!(f.wsl, Some(("Ubuntu".to_string(), "/home/u/proj".to_string())));
        assert_eq!(f.root, PathBuf::from(r"\\wsl$\Ubuntu\home\u\proj"));
        assert!(f.edit_path("file:///home/u/proj/a.rs").is_ok());
    }

    #[test]
    fn workspace_edits_become_validated_plans() {
        let s = win();
        let a = "file:///c:/work/proj/a.rs";
        let now: HashMap<String, i64> = [(a.to_string(), 7)].into();
        // `changes` (ohne Version): offene Datei mit Stand wie beim Fragen, geschlossene Datei
        let e = json!({"changes": {"file:///c%3A/Work/Proj/a.rs": [{"range": {"start": {"line": 0, "character": 4}, "end": {"line": 0, "character": 5}}, "newText": "y"}, {"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}}, "newText": "z"}], "file:///c:/work/proj/b.rs": [{"range": {"start": {"line": 1, "character": 0}, "end": {"line": 1, "character": 0}}, "newText": "// b\n"}]}});
        let p = plan(&e, Some(&s), &now, Some(&now)).unwrap();
        assert!(p.applicable() && p.refused.is_empty(), "{p:?}");
        assert_eq!(p.edit_count(), 3);
        let fa = p.files.iter().find(|f| f.path.to_string_lossy().ends_with("a.rs")).unwrap();
        assert_eq!(fa.target, Target::Open { uri: a.to_string(), version: 7 }, "Adresse von Paneldeck, nicht die des Servers");
        assert_eq!(fa.edits[0].new_text, "z", "in der Reihenfolge zum Anwenden");
        assert!(p.files.iter().any(|f| f.target == Target::Closed));
        assert_eq!(p.still_current(&s, &now), Ok(()));
        let typed: HashMap<String, i64> = [(a.to_string(), 8)].into();
        assert!(matches!(p.still_current(&s, &typed), Err(Refusal::VersionMismatch { expected: Some(7), current: Some(8) })), "inzwischen getippt");
        let opened: HashMap<String, i64> = [(a.to_string(), 7), ("file:///c:/work/proj/b.rs".to_string(), 1)].into();
        assert!(matches!(p.still_current(&s, &opened), Err(Refusal::VersionMismatch { expected: None, current: Some(1) })), "inzwischen geöffnet");
        // Seit dem Fragen geändert: abgelehnt, Plan nicht anwendbar
        let asked: HashMap<String, i64> = [(a.to_string(), 6)].into();
        let p2 = plan(&e, Some(&s), &now, Some(&asked)).unwrap();
        assert!(!p2.applicable());
        assert!(p2.refused.iter().any(|r| r.reason == Refusal::VersionMismatch { expected: Some(6), current: Some(7) }));
        // documentChanges: Version muss passen; Datei-Operationen abgelehnt, aber aufgeführt; außerhalb/UNC abgelehnt
        let dc = json!({"documentChanges": [
            {"textDocument": {"uri": a, "version": 7}, "edits": [{"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}}, "newText": "q"}]},
            {"kind": "rename", "oldUri": "file:///c:/work/proj/old.rs", "newUri": "file:///c:/work/proj/new.rs"},
            {"kind": "create", "uri": "file:///c:/work/proj/c.rs"},
            {"kind": "delete", "uri": "file:///c:/work/proj/d.rs"},
            {"textDocument": {"uri": "file:///c:/work/other/x.rs", "version": null}, "edits": []},
            {"textDocument": {"uri": "file://srv/share/x.rs", "version": null}, "edits": []}
        ], "changes": {"file:///c:/work/proj/ignored.rs": []}});
        let p3 = plan(&dc, Some(&s), &now, Some(&now)).unwrap();
        assert_eq!(p3.files.len(), 1, "documentChanges geht vor changes");
        assert!(!p3.applicable());
        let kinds: Vec<(PartKind, &str)> = p3.refused.iter().map(|r| (r.kind, r.reason.code())).collect();
        assert_eq!(kinds, vec![(PartKind::Rename, "resource_operation"), (PartKind::Create, "resource_operation"), (PartKind::Delete, "resource_operation"), (PartKind::Text, "outside_root"), (PartKind::Text, "remote")]);
        assert_eq!(p3.refused[0].new_uri.as_deref(), Some("file:///c:/work/proj/new.rs"));
        let wrong = json!({"documentChanges": [{"textDocument": {"uri": a, "version": 5}, "edits": []}, {"textDocument": {"uri": "file:///c:/work/proj/z.rs", "version": 1}, "edits": []}]});
        let p4 = plan(&wrong, Some(&s), &now, None).unwrap();
        assert_eq!(p4.refused.iter().map(|r| r.reason.clone()).collect::<Vec<_>>(), vec![Refusal::VersionMismatch { expected: Some(5), current: Some(7) }, Refusal::VersionMismatch { expected: Some(1), current: None }], "Version für eine nicht offene Datei");
        // Überlappung, zweimal dieselbe Datei, kaputte Einträge
        let ov = json!({"changes": {a: [{"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 5}}, "newText": "x"}, {"range": {"start": {"line": 0, "character": 3}, "end": {"line": 0, "character": 3}}, "newText": "y"}]}});
        assert_eq!(plan(&ov, Some(&s), &now, None).unwrap().refused[0].reason, Refusal::Overlap);
        let dup = json!({"documentChanges": [{"textDocument": {"uri": a, "version": 7}, "edits": []}, {"textDocument": {"uri": "file:///C:/Work/Proj/./a.rs", "version": 7}, "edits": []}]});
        assert_eq!(plan(&dup, Some(&s), &now, None).unwrap().refused[0].reason, Refusal::Duplicate);
        assert_eq!(plan(&json!({"changes": {a: [{"newText": "x"}]}}), Some(&s), &now, None).unwrap().refused[0].reason, Refusal::Malformed);
        assert_eq!(plan(&json!([1]), Some(&s), &now, None), Err(Refusal::Malformed));
        assert_eq!(plan(&json!({"documentChanges": [{"kind": "chmod"}]}), Some(&s), &now, None), Err(Refusal::Malformed));
        assert_eq!(plan(&json!({"changes": {}}), None, &now, None), Err(Refusal::NoScope));
        assert_eq!(plan(&Value::Null, Some(&s), &now, None), Ok(EditPlan::default()));
        assert!(plan(&json!({"changes": {}, "changeAnnotations": {"x": {"label": "l", "needsConfirmation": true}}}), Some(&s), &now, None).unwrap().needs_confirmation);
        let many: serde_json::Map<String, Value> = (0..MAX_FILES + 1).map(|i| (format!("file:///c:/work/proj/{i}.rs"), json!([]))).collect();
        assert_eq!(plan(&json!({"changes": many}), Some(&s), &now, None), Err(Refusal::TooLarge));
    }

    #[test]
    fn edits_apply_with_utf16_surrogates_crlf_and_clamping() {
        let u16 = Encoding::Utf16;
        // 😀 = zwei UTF-16-Einheiten: Spalte 3 liegt hinter ihm, Spalte 2 mitten darin
        assert_eq!(apply("a😀b", &[te(0, 3, 0, 4, "c")], u16), Ok("a😀c".to_string()));
        assert_eq!(apply("a😀b", &[te(0, 2, 0, 3, "x")], u16), Err(Refusal::BadRange), "mitten im Ersatzpaar");
        assert_eq!(apply("a😀b", &[te(0, 1, 0, 3, "")], Encoding::Utf32), Ok("a".to_string()), "UTF-32 zählt Zeichen");
        assert_eq!(apply("ä€x", &[te(0, 5, 0, 6, "y")], Encoding::Utf8), Ok("ä€y".to_string()));
        assert_eq!(apply("ä€x", &[te(0, 1, 0, 2, "y")], Encoding::Utf8), Err(Refusal::BadRange), "mitten in einem UTF-8-Zeichen");
        // CRLF und CR sind je ein Zeilenende; Spalte hinter dem Zeilenende bleibt vor `\r\n`
        let t = "ab\r\ncd\ref\n";
        assert_eq!(apply(t, &[te(1, 0, 1, 2, "XY"), te(2, 1, 2, 1, "!")], u16), Ok("ab\r\nXY\re!f\n".to_string()));
        assert_eq!(apply(t, &[te(0, 99, 0, 99, ";")], u16), Ok("ab;\r\ncd\ref\n".to_string()));
        // Zeile hinter dem Text = Textende (ganzes Dokument ersetzen, wie viele Formatierer)
        assert_eq!(apply("x\ny", &[te(0, 0, 99, 0, "new")], u16), Ok("new".to_string()));
        assert_eq!(apply("x\n", &[te(1, 0, 1, 0, "y")], u16), Ok("x\ny".to_string()));
        // Mehrere Einfügungen an einer Stelle in ihrer Reihenfolge, Einfügung vor einer Ersetzung, Ende an Anfang
        assert_eq!(apply("abc", &[te(0, 1, 0, 1, "1"), te(0, 1, 0, 1, "2"), te(0, 1, 0, 2, "X"), te(0, 2, 0, 3, "Y")], u16), Ok("a12XY".to_string()));
        assert_eq!(apply("abc", &[te(0, 0, 0, 2, "x"), te(0, 1, 0, 3, "y")], u16), Err(Refusal::Overlap));
        assert_eq!(apply("abc", &[te(0, 2, 0, 1, "x")], u16), Err(Refusal::BadRange), "Ende vor Anfang");
        assert_eq!(apply("abc", &[], u16), Ok("abc".to_string()));
        // Zeichenbereiche für den Editor
        assert_eq!(char_edits("ä😀\nüx", &[te(1, 1, 1, 2, "y"), te(0, 1, 0, 3, "")], u16), Ok(vec![(1..2, String::new()), (4..5, "y".to_string())]));
        // Viele Änderungen in einer langen Zeile: jede Zeile nur einmal durchlaufen
        let long = "a".repeat(200_000);
        let many: Vec<TextEdit> = (0..20_000).map(|i| te(0, i * 10, 0, i * 10 + 1, "b")).collect();
        let t0 = std::time::Instant::now();
        let out = apply(&long, &many, u16).unwrap();
        assert_eq!(out.matches('b').count(), 20_000);
        assert!(t0.elapsed() < std::time::Duration::from_secs(5));
        assert_eq!(parse_text_edits(&json!([{"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 0}}, "newText": "x"}])).map(|v| v.len()), Ok(1));
        assert_eq!(parse_text_edits(&json!([{"range": {}, "newText": "x"}])), Err(Refusal::Malformed));
        assert_eq!(parse_text_edits(&Value::Null), Ok(vec![]));
    }

    #[test]
    fn edits_apply_to_a_document_as_one_undo_step() {
        let mut doc = crate::editor::Document::from_text("fn a() {}\r\nfn b() {}\r\n");
        assert_eq!(doc.text(), "fn a() {}\nfn b() {}\n", "das Dokument hält `\\n`");
        let mut sels = doc.new_selections(0);
        let edits = [te(0, 3, 0, 4, "alpha"), te(1, 3, 1, 4, "beta"), te(2, 0, 2, 0, "// end\r\n")];
        assert_eq!(apply_to_document(&mut doc, &mut sels, &edits, Encoding::Utf16, crate::editor::EditOrigin::User), Ok(true));
        assert_eq!(doc.text(), "fn alpha() {}\nfn beta() {}\n// end\n", "neuer Text mit `\\n`");
        assert!(doc.undo(&mut sels));
        assert_eq!(doc.text(), "fn a() {}\nfn b() {}\n", "ein Rückgängig-Schritt");
        assert_eq!(apply_to_document(&mut doc, &mut sels, &[te(0, 0, 0, 5, "x"), te(0, 2, 0, 3, "y")], Encoding::Utf16, crate::editor::EditOrigin::User), Err(Refusal::Overlap));
        assert_eq!(doc.text(), "fn a() {}\nfn b() {}\n", "abgelehnt = unverändert");
    }
}
