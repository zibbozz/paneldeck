//! Selbst-Update des Sprachpakets (#368): Ist neben `paneldeck.exe` ein Sprachpaket installiert, wird das ZIP mit
//! Sprachpaket (aus `paneldeck-<v>-windows-x64-full.zip`, dem ZIP mit allem; nur sein Teil `langpack/` wird ausgepackt) zusätzlich zur Programmdatei geladen – aber nur, wenn sein
//! Inhalts-Hash (Zeile `# paneldeck-langpack-content-sha256 <hex>` in `SHA256SUMS.txt`, nur über die Dateien des Pakets, unabhängig
//! von ZIP-Zeitstempeln) von dem des zuletzt installierten Pakets abweicht (`langpack\.content-sha256`; ein Paket aus dem Full-Installer,
//! von Hand oder aus 3.5.0-Vorversionen hat diese Datei nicht und wird beim ersten Update einmal ersetzt). Geladen wird
//! wie die Programmdatei (Prüfsummen-Datei, Name, eigene Größengrenze [`MAX_PACK_ZIP`], SHA-256 des ZIPs), ausgepackt wird nur
//! `paneldeck-<v>/langpack/` (ZIP64, Grenzen, sichere Pfade) direkt aus der Datei in einen Nachbarordner, der dann den
//! alten ersetzt (zurück bei einem Fehler). Ein gescheitertes Paket-Update bricht das Programm-Update nie ab: das alte
//! Paket bleibt, die Oberfläche meldet es.
//!
//! Tausch (W1/G4): laufende Sprachserver werden vorher beendet, und während des Tauschs startet keiner
//! (`lsp::langpack::SwapGuard`); das Umbenennen wird einige Sekunden lang wiederholt (ein eben beendeter Prozess gibt seine
//! Dateien nicht sofort frei). Bricht Paneldeck mitten im Tausch ab, stellt [`recover`] beim nächsten Start den alten Ordner
//! wieder her und räumt `langpack.new`/`langpack.old` weg. Dieselben Bausteine nutzt die llama.cpp-Komponente
//! (`super::llama`, #404).

use super::release::{expected_hash, Asset, Release};
use super::version::Version;
use std::path::{Path, PathBuf};

/// Höchstens so viel ausgepackt bzw. so viele Einträge (Paket ≈ 0,3–1,5 GB, mit Reserve).
pub const MAX_UNPACKED: u64 = 4 * 1024 * 1024 * 1024;
pub const MAX_ENTRIES: u64 = 200_000;
/// Höchstgröße des Full-ZIPs (Paneldeck + llama.cpp + Sprachpaket; eigene Grenze, `release::MAX_ASSET` gilt für Installer und ZIP).
pub const MAX_PACK_ZIP: u64 = super::release::MAX_FULL;
/// Datei im Paketordner mit dem Inhalts-Hash des installierten Pakets (ersetzt `.source-sha256` aus Vorversionen, die ignoriert wird:
/// einmal neu laden).
pub const CONTENT_FILE: &str = ".content-sha256";

/// Erwartete Hashes eines Pakets: des geladenen ZIPs und des ausgepackten Inhalts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Want {
    pub zip: [u8; 32],
    pub content: [u8; 32],
}

/// Inhalts-Hash eines Paketordners: SHA-256 über die Zeilen `<sha256 der Datei>  <relativer Pfad mit />\n` aller Dateien (Bytes der
/// Pfade aufsteigend sortiert; ohne `.content-sha256`/`.source-sha256`; Ordner zählen nicht). `tools/langpack.py content-hash`
/// rechnet genauso.
pub fn content_hash(dir: &Path) -> std::io::Result<[u8; 32]> {
    content_hash_filtered(dir, &|rel| rel == CONTENT_FILE || rel == ".source-sha256")
}

/// Wie [`content_hash`], ohne die Dateien, für deren relativen Pfad (mit `/`) `skip` wahr ist (llama.cpp: ohne CUDA-Ordner).
pub fn content_hash_filtered(dir: &Path, skip: &dyn Fn(&str) -> bool) -> std::io::Result<[u8; 32]> {
    fn walk(base: &Path, dir: &Path, skip: &dyn Fn(&str) -> bool, out: &mut Vec<(String, PathBuf)>) -> std::io::Result<()> {
        for e in std::fs::read_dir(dir)? {
            let e = e?;
            let p = e.path();
            let ft = e.file_type()?;
            if ft.is_dir() {
                walk(base, &p, skip, out)?;
            } else if ft.is_file() {
                let rel = p.strip_prefix(base).map_err(std::io::Error::other)?.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/");
                if !skip(&rel) {
                    out.push((rel, p));
                }
            }
        }
        Ok(())
    }
    use std::io::Read;
    let mut files = Vec::new();
    walk(dir, dir, skip, &mut files)?;
    files.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    let mut all = super::sha256::Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    for (rel, p) in files {
        let mut f = std::fs::File::open(&p)?;
        let mut h = super::sha256::Sha256::new();
        loop {
            let n = f.read(&mut buf)?;
            if n == 0 {
                break;
            }
            h.update(&buf[..n]);
        }
        all.update(format!("{}  {rel}\n", super::sha256::hex(&h.finish())).as_bytes());
    }
    Ok(all.finish())
}

pub fn langpack_zip_name(v: &Version) -> String {
    super::release::zip_full_name(v)
}

/// Ordner des Pakets neben der .exe.
pub fn pack_dir(exe: &Path) -> Option<PathBuf> {
    exe.parent().map(|d| d.join(crate::lsp::langpack::PACK_DIR))
}

/// Ist neben der .exe ein Sprachpaket installiert? (Plattenzugriff: nur im Hintergrund.)
pub fn installed(exe: &Path) -> bool {
    pack_dir(exe).is_some_and(|d| d.join("tools").is_dir())
}

/// ZIP mit Sprachpaket im Release (genauer Name, Adresse dieses Repositorys und Tags, höchstens [`MAX_PACK_ZIP`]).
pub fn pack_asset(rel: &Release) -> Option<Asset> {
    rel.asset(&langpack_zip_name(&rel.version)).filter(|a| a.size <= MAX_PACK_ZIP).cloned()
}

/// Muss das Paket ersetzt werden?
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Need {
    /// Kein Paket neben der .exe: nichts laden.
    NotInstalled,
    /// Gleicher Inhalts-Hash wie das installierte: nichts laden.
    Current,
    /// Anders (bzw. unbekannt): laden, mit dem SHA-256 des ZIPs prüfen und den Inhalts-Hash nachrechnen.
    Update(Want),
    /// `SHA256SUMS.txt` nennt das ZIP oder den Inhalts-Hash nicht (oder widersprüchlich): nicht laden, melden.
    NoChecksum,
}

/// Gibt es ein Paket, und ist das neue (Inhalts-Hash `content` aus den Prüfsummen) anders? `name` ist das Full-ZIP.
pub fn needed(exe: &Path, name: &str, sums: &[([u8; 32], String)], content: Option<[u8; 32]>) -> Need {
    let Some(dir) = pack_dir(exe).filter(|d| d.join("tools").is_dir()) else { return Need::NotInstalled };
    let (Some(zip), Some(content)) = (expected_hash(sums, name), content) else { return Need::NoChecksum };
    let have = std::fs::read_to_string(dir.join(CONTENT_FILE)).ok().and_then(|s| super::sha256::parse_hex(s.trim()));
    if have == Some(content) { Need::Current } else { Need::Update(Want { zip, content }) }
}

/// Geladene Datei gesperrt (nur Lesen bleibt anderen erlaubt) öffnen und in Stücken gegen den SHA-256 prüfen.
pub(super) fn open_verified(zip_file: &Path, want: &[u8; 32]) -> Result<std::fs::File, String> {
    use std::io::{Read, Seek};
    let mut o = std::fs::OpenOptions::new();
    o.read(true);
    crate::platform::fs::deny_write_share(&mut o);
    let mut f = o.open(zip_file).map_err(|e| format!("{}: {e}", zip_file.display()))?;
    let mut h = super::sha256::Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    if h.finish() != *want {
        return Err("checksum mismatch".into());
    }
    f.rewind().map_err(|e| e.to_string())?;
    Ok(f)
}

/// Reicht der freie Platz (`None` = unbekannt: dann ja, das Schreiben scheitert notfalls sauber)?
pub(super) fn enough_space(free: Option<u64>, need: u64) -> bool {
    free.is_none_or(|f| f >= need)
}

/// Vor großen Downloads bzw. dem Auspacken: Platz auf dem Laufwerk von `dir` für `need` Bytes prüfen.
pub(super) fn ensure_space(dir: &Path, need: u64) -> Result<(), String> {
    let free = crate::platform::fs::free_space(dir);
    if enough_space(free, need) {
        Ok(())
    } else {
        Err(format!("not enough disk space ({}: {} MB needed, {} MB free)", dir.display(), need >> 20, free.unwrap_or(0) >> 20))
    }
}


/// Nur ein Tausch zur Zeit (Sprachpaket, llama.cpp, Wiederherstellen beim Start).
pub(super) fn swap_lock() -> std::sync::MutexGuard<'static, ()> {
    static L: std::sync::Mutex<()> = std::sync::Mutex::new(());
    L.lock().unwrap_or_else(|e| e.into_inner())
}

/// So oft bzw. mit dieser Pause wird ein Umbenennen beim Tausch versucht (zusammen etwa 6 s): ein eben beendeter Prozess bzw.
/// ein Virenscanner gibt Dateien im Ordner nicht sofort frei.
const RENAME_TRIES: u32 = 25;
const RENAME_PAUSE: std::time::Duration = std::time::Duration::from_millis(250);

/// `op` bis zu `tries`-mal versuchen (mit `pause` dazwischen); liefert den letzten Fehler. „Nicht gefunden“ wird nicht wiederholt.
pub(super) fn retry<T>(tries: u32, pause: std::time::Duration, mut op: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    let mut n = 0;
    loop {
        match op() {
            Ok(v) => return Ok(v),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(e),
            Err(e) => {
                n += 1;
                if n >= tries.max(1) {
                    return Err(e);
                }
                std::thread::sleep(pause);
            }
        }
    }
}

/// Umbenennen mit Wiederholung ([`RENAME_TRIES`]).
pub(super) fn rename_retry(from: &Path, to: &Path) -> std::io::Result<()> {
    retry(RENAME_TRIES, RENAME_PAUSE, || std::fs::rename(from, to))
}

/// Ausgepackte Ordner (`<ordner>.new`) einsetzen: alt → `<ordner>.old`, neu → `<ordner>`; bei einem Fehler geht alles zurück.
/// `rels` relativ zu `base`; `what` nennt die Komponente in der Fehlermeldung (CUDA-Paket, stable-diffusion.cpp).
pub(super) fn swap_dirs(base: &Path, rels: &[PathBuf], what: &str) -> Result<(), String> {
    let mut done: Vec<(PathBuf, bool)> = Vec::new();
    let undo = |done: &[(PathBuf, bool)]| {
        for (cur, had_old) in done.iter().rev() {
            let _ = rename_retry(cur, &sibling(cur, "new"));
            if *had_old {
                let _ = rename_retry(&sibling(cur, "old"), cur);
            }
        }
    };
    for rel in rels {
        let cur = base.join(rel);
        let (new, old) = (sibling(&cur, "new"), sibling(&cur, "old"));
        let _ = std::fs::remove_dir_all(&old);
        let had_old = std::fs::symlink_metadata(&cur).is_ok();
        if had_old {
            if let Err(e) = rename_retry(&cur, &old) {
                undo(&done);
                return Err(format!("{what} in use? {}: {e}", cur.display()));
            }
        }
        if let Err(e) = rename_retry(&new, &cur) {
            if had_old {
                let _ = rename_retry(&old, &cur);
            }
            undo(&done);
            return Err(format!("{}: {e}", cur.display()));
        }
        done.push((cur, had_old));
    }
    Ok(())
}

/// Nachbarordner `<name>.new` bzw. `<name>.old` eines Ordners.
pub(super) fn sibling(dir: &Path, ext: &str) -> PathBuf {
    let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    dir.with_file_name(format!("{name}.{ext}"))
}

/// Nach einem Abbruch mitten im Tausch (Absturz, Stromausfall; G4), beim Start: fehlt `langpack\`, liegt aber in
/// `langpack.old\` ein Paket, wird es zurückbenannt; `langpack.new\` (halb ausgepackt) und ein übrig gebliebenes
/// `langpack.old\` werden gelöscht. Plattenzugriff: im Hintergrund aufrufen. Liefert, ob das alte Paket zurückgeholt wurde.
pub fn recover(exe: &Path) -> bool {
    let Some(dir) = pack_dir(exe) else { return false };
    let _g = swap_lock();
    let (new, old) = (sibling(&dir, "new"), sibling(&dir, "old"));
    let mut restored = false;
    if !dir.exists() && old.join("tools").is_dir() {
        restored = std::fs::rename(&old, &dir).is_ok();
    }
    let _ = std::fs::remove_dir_all(&new);
    // Die einzige Kopie eines Pakets nie löschen (Zurückbenennen gescheitert); sonst ist `.old` nur noch ein Rest.
    if dir.exists() || !old.join("tools").is_dir() {
        let _ = std::fs::remove_dir_all(&old);
    }
    restored
}

/// Paket aus dem geladenen ZIP installieren (Prüfsumme des ZIPs, Auspacken neben dem alten Paket direkt aus der Datei, Inhalts-Hash
/// des Ausgepackten nachrechnen, Tausch). Liefert die Zahl der Dateien. Laufende Sprachserver beendet der Aufrufer vorher und
/// wartet auf ihr Ende (`lsp::Servers::stop_all`, W1).
pub fn install(exe: &Path, zip_file: &Path, want: &Want, v: &Version) -> Result<usize, String> {
    let _g = swap_lock();
    // Die Sperre hält, bis das Auspacken fertig ist (die Datei steckt in der Quelle).
    let file = open_verified(zip_file, &want.zip).map_err(|e| format!("language pack: {e}"))?;
    install_locked(exe, file, &want.content, v)
}

/// Wie [`install`], aus dem schon geprüften, gesperrten Handle des ZIPs (H23: das Full-ZIP beim Update nicht erneut hashen;
/// `content` = erwarteter Inhalts-Hash).
pub fn install_from(exe: &Path, file: std::fs::File, content: &[u8; 32], v: &Version) -> Result<usize, String> {
    let _g = swap_lock();
    install_locked(exe, file, content, v)
}

/// Auspacken und Tausch; der Aufrufer hält [`swap_lock`], `file` ist geprüft und gegen Schreiben gesperrt.
fn install_locked(exe: &Path, file: std::fs::File, content: &[u8; 32], v: &Version) -> Result<usize, String> {
    let src = super::zip::FileSource::new(file).map_err(|e| e.to_string())?;
    let dir = pack_dir(exe).ok_or("no program folder")?;
    let prefix = format!("paneldeck-{v}/{}/", crate::lsp::langpack::PACK_DIR);
    // Platz nach dem, was wirklich ausgepackt wird (W7), plus Reserve
    let (_, size) = super::zip::tree_size(&src, &prefix, &|_| false).map_err(|e| format!("language pack: {e}"))?;
    if let Some(p) = exe.parent() {
        ensure_space(p, size.min(MAX_UNPACKED).saturating_add(64 << 20)).map_err(|e| format!("language pack: {e}"))?;
    }
    let (new, old) = (sibling(&dir, "new"), sibling(&dir, "old"));
    let _ = std::fs::remove_dir_all(&new);
    let n = super::zip::extract_tree_from(&src, &prefix, &new, MAX_UNPACKED, MAX_ENTRIES).inspect_err(|_| {
        let _ = std::fs::remove_dir_all(&new);
    })?;
    drop(src);
    if !new.join("tools").is_dir() {
        let _ = std::fs::remove_dir_all(&new);
        return Err("language pack: no tools folder in the archive".into());
    }
    if content_hash(&new).ok().as_ref() != Some(content) {
        let _ = std::fs::remove_dir_all(&new);
        return Err("language pack: content checksum mismatch".into());
    }
    // H22: scheitert der Marker (volle Platte), das ausgepackte Paket (≈ 1,3 GB) nicht liegen lassen
    if let Err(e) = std::fs::write(new.join(CONTENT_FILE), super::sha256::hex(content)) {
        let _ = std::fs::remove_dir_all(&new);
        return Err(format!("language pack: {e}"));
    }
    let _ = std::fs::remove_dir_all(&old);
    if dir.exists()
        && let Err(e) = rename_retry(&dir, &old)
    {
        let _ = std::fs::remove_dir_all(&new);
        return Err(format!("language pack in use? {e}"));
    }
    if let Err(e) = rename_retry(&new, &dir) {
        let _ = rename_retry(&old, &dir);
        let _ = std::fs::remove_dir_all(&new);
        return Err(e.to_string());
    }
    // laufende Server können Dateien im alten Ordner noch offen haben: Aufräumen darf scheitern
    let _ = std::fs::remove_dir_all(&old);
    Ok(n)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// ZIP mit Sprachpaket für Version `v` (Programmdatei, ein Werkzeug, `pack.json`).
    pub(in crate::app::update) fn pack_zip(v: &Version, tool: &[u8]) -> Vec<u8> {
        let (a, b, c) = (format!("paneldeck-{v}/paneldeck.exe"), format!("paneldeck-{v}/langpack/tools/x/tool.json"), format!("paneldeck-{v}/langpack/pack.json"));
        super::super::zip::tests::make_zip(&[(a.as_str(), b"MZ", false), (b.as_str(), tool, true), (c.as_str(), b"{}", true)])
    }

    /// Inhalts-Hash des Pakets, das `pack_zip(v, tool)` enthält (Werkzeugdatei plus `pack.json` mit `{}`).
    pub(in crate::app::update) fn content_hash_of(tool: &[u8]) -> [u8; 32] {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let d = std::env::temp_dir().join(format!("paneldeck-test-chash-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("tools").join("x")).unwrap();
        std::fs::write(d.join("tools").join("x").join("tool.json"), tool).unwrap();
        std::fs::write(d.join("pack.json"), b"{}").unwrap();
        let h = content_hash(&d).unwrap();
        let _ = std::fs::remove_dir_all(&d);
        h
    }

    #[test]
    fn content_hash_is_independent_of_order_and_markers() {
        let d = std::env::temp_dir().join(format!("paneldeck-test-chash2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("b")).unwrap();
        std::fs::write(d.join("b").join("2.txt"), b"two").unwrap();
        std::fs::write(d.join("a.txt"), b"one").unwrap();
        let h = content_hash(&d).unwrap();
        // Marker-Dateien und leere Ordner zählen nicht
        std::fs::write(d.join(CONTENT_FILE), b"x").unwrap();
        std::fs::write(d.join(".source-sha256"), b"y").unwrap();
        std::fs::create_dir_all(d.join("leer")).unwrap();
        assert_eq!(content_hash(&d).unwrap(), h);
        // Erwartung von Hand: SHA-256 über die sortierten Zeilen `<hash>  <pfad>` (wie tools/langpack.py content-hash)
        let line = |data: &[u8], rel: &str| format!("{}  {rel}\n", super::super::sha256::hex(&super::super::sha256::digest(data)));
        let text = format!("{}{}", line(b"one", "a.txt"), line(b"two", "b/2.txt"));
        assert_eq!(h, super::super::sha256::digest(text.as_bytes()));
        // Inhalt oder Name ändern -> anderer Hash
        std::fs::write(d.join("a.txt"), b"ONE").unwrap();
        assert_ne!(content_hash(&d).unwrap(), h);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn old_readers_skip_the_content_hash_line() {
        use super::super::release::{parse_pack_hash, parse_sums, PACK_HASH_KEY};
        let z = "a".repeat(64);
        let c = "b".repeat(64);
        let text = format!("{z}  paneldeck-9.1.0-windows-x64-full.zip\n# {PACK_HASH_KEY} {c}\n");
        // Parser wie in 3.4.0/3.5.0 (parse_sums): nur die Datei, die Kommentarzeile wird übersprungen
        let list = parse_sums(&text);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].1, "paneldeck-9.1.0-windows-x64-full.zip");
        // neuer Leser: Inhalts-Hash gefunden; fehlt/kaputt/widersprüchlich -> None
        assert_eq!(parse_pack_hash(&text), super::super::sha256::parse_hex(&c));
        assert_eq!(parse_pack_hash(&format!("{z}  x.zip\n")), None);
        assert_eq!(parse_pack_hash(&format!("# {PACK_HASH_KEY} xyz\n")), None);
        assert_eq!(parse_pack_hash(&format!("# {PACK_HASH_KEY} {c}\r\n# {PACK_HASH_KEY} {z}\n")), None, "widersprüchlich");
        assert_eq!(parse_pack_hash(&format!("\u{feff}# {PACK_HASH_KEY} {c}\n")), super::super::sha256::parse_hex(&c), "mit BOM");
        assert_eq!(parse_pack_hash(&format!("# {PACK_HASH_KEY} {c}\n# {PACK_HASH_KEY} {c}\n")), super::super::sha256::parse_hex(&c));
    }

    #[test]
    fn pack_is_replaced_only_when_the_content_differs() {
        let d = std::env::temp_dir().join(format!("paneldeck-test-packupd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("app")).unwrap();
        let exe = d.join("app").join("paneldeck.exe");
        std::fs::write(&exe, b"MZ").unwrap();
        let v = Version::new(9, 1, 0);
        let zip = pack_zip(&v, b"{}");
        let h = super::super::sha256::digest(&zip);
        let content = content_hash_of(b"{}");
        let want = Want { zip: h, content };
        let name = langpack_zip_name(&v);
        let rel = Release { tag: "v9.1.0".into(), version: v.clone(), assets: vec![Asset { name: name.clone(), url: format!("{}v9.1.0/{name}", super::super::release::DOWNLOAD_PREFIX), size: zip.len() as u64 }] };
        assert_eq!(pack_asset(&rel).map(|a| a.name), Some(name.clone()));
        let sums = vec![(h, name.clone())];
        assert_eq!(needed(&exe, &name, &sums, Some(content)), Need::NotInstalled, "ohne installiertes Paket nichts laden");
        assert!(!installed(&exe));
        std::fs::create_dir_all(d.join("app").join("langpack").join("tools").join("alt")).unwrap();
        assert!(installed(&exe));
        assert_eq!(needed(&exe, &name, &sums, Some(content)), Need::Update(want));
        assert_eq!(needed(&exe, &name, &[], Some(content)), Need::NoChecksum, "ZIP nicht in SHA256SUMS.txt");
        assert_eq!(needed(&exe, &name, &sums, None), Need::NoChecksum, "keine Zeile mit dem Inhalts-Hash");
        let zf = d.join("pack.zip");
        std::fs::write(&zf, &zip).unwrap();
        assert!(install(&exe, &zf, &Want { zip: [0u8; 32], content }, &v).is_err(), "falsche Prüfsumme des ZIPs");
        assert!(d.join("app").join("langpack").join("tools").join("alt").is_dir(), "altes Paket bleibt");
        // manipuliertes Paket: ZIP-Hash stimmt, aber der Inhalt passt nicht zum erwarteten Inhalts-Hash -> abgelehnt, nichts liegen gelassen
        assert!(install(&exe, &zf, &Want { zip: h, content: [7u8; 32] }, &v).unwrap_err().contains("content checksum"));
        assert!(d.join("app").join("langpack").join("tools").join("alt").is_dir(), "altes Paket bleibt");
        assert!(!d.join("app").join("langpack.new").exists());
        assert_eq!(install(&exe, &zf, &want, &v).unwrap(), 2);
        assert!(d.join("app").join("langpack").join("tools").join("x").join("tool.json").is_file());
        assert!(!d.join("app").join("langpack").join("tools").join("alt").exists(), "altes Paket ersetzt");
        assert_eq!(needed(&exe, &name, &sums, Some(content)), Need::Current, "gleicher Inhalt: übersprungen");
        // neues ZIP (anderer ZIP-Hash, z. B. neue Programmdatei) mit gleichem Inhalt: kein Download
        let sums2 = vec![([5u8; 32], name.clone())];
        assert_eq!(needed(&exe, &name, &sums2, Some(content)), Need::Current);
        // Paket aus einer Vorversion mit nur `.source-sha256`: wird einmal ersetzt
        std::fs::remove_file(d.join("app").join("langpack").join(CONTENT_FILE)).unwrap();
        std::fs::write(d.join("app").join("langpack").join(".source-sha256"), "0".repeat(64)).unwrap();
        assert_eq!(needed(&exe, &name, &sums, Some(content)), Need::Update(want));
        // Archiv ohne Paket für diese Version: altes Paket bleibt, nichts liegen gelassen
        let other = pack_zip(&Version::new(9, 2, 0), b"{}");
        let ho = super::super::sha256::digest(&other);
        std::fs::write(&zf, &other).unwrap();
        assert!(install(&exe, &zf, &Want { zip: ho, content }, &v).is_err());
        assert!(d.join("app").join("langpack").join("tools").join("x").join("tool.json").is_file());
        assert!(!d.join("app").join("langpack.new").exists());
        // zu groß: nicht angeboten
        let mut big = rel.clone();
        big.assets[0].size = MAX_PACK_ZIP + 1;
        assert!(pack_asset(&big).is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// H22: Scheitert das Schreiben des Markers (hier: im Archiv steht an seiner Stelle ein Ordner; in echt meist eine volle
    /// Platte), bleibt `langpack.new` nicht liegen und das alte Paket unverändert.
    #[test]
    fn failed_marker_leaves_no_unpacked_copy_behind() {
        let d = std::env::temp_dir().join(format!("paneldeck-test-packmark-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("app").join("langpack").join("tools").join("alt")).unwrap();
        let exe = d.join("app").join("paneldeck.exe");
        let v = Version::new(9, 1, 0);
        let (a, b, c) = (format!("paneldeck-{v}/langpack/tools/x/tool.json"), format!("paneldeck-{v}/langpack/pack.json"), format!("paneldeck-{v}/langpack/{CONTENT_FILE}/"));
        let zip = super::super::zip::tests::make_zip(&[(a.as_str(), b"{}", true), (b.as_str(), b"{}", true), (c.as_str(), b"", false)]);
        let zf = d.join("pack.zip");
        std::fs::write(&zf, &zip).unwrap();
        let want = Want { zip: super::super::sha256::digest(&zip), content: content_hash_of(b"{}") };
        let e = install(&exe, &zf, &want, &v).unwrap_err();
        assert!(e.starts_with("language pack:"), "{e}");
        assert!(!d.join("app").join("langpack.new").exists(), "ausgepacktes Paket aufgeräumt");
        assert!(d.join("app").join("langpack").join("tools").join("alt").is_dir(), "altes Paket bleibt");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn disk_space_check() {
        assert!(enough_space(None, u64::MAX), "unbekannt: weiter");
        assert!(enough_space(Some(100), 100));
        assert!(!enough_space(Some(99), 100));
        assert!(ensure_space(&std::env::temp_dir(), 1).is_ok());
        if cfg!(windows) {
            assert!(crate::platform::fs::free_space(&std::env::temp_dir()).is_some_and(|f| f > 0));
            assert!(ensure_space(&std::env::temp_dir(), u64::MAX).unwrap_err().contains("not enough disk space"));
        }
    }

    #[test]
    fn retry_repeats_until_success_but_not_on_not_found() {
        let mut n = 0;
        let r = retry(5, std::time::Duration::ZERO, || {
            n += 1;
            if n < 3 { Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied)) } else { Ok(n) }
        });
        assert_eq!(r.unwrap(), 3);
        let mut m = 0;
        assert!(retry(4, std::time::Duration::ZERO, || -> std::io::Result<()> {
            m += 1;
            Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
        })
        .is_err());
        assert_eq!(m, 4, "höchstens so oft");
        let mut k = 0;
        assert!(retry(4, std::time::Duration::ZERO, || -> std::io::Result<()> {
            k += 1;
            Err(std::io::Error::from(std::io::ErrorKind::NotFound))
        })
        .is_err());
        assert_eq!(k, 1, "fehlende Datei: nicht wiederholen");
    }

    /// W1: Eine Datei im Paket ist noch gesperrt (ein Sprachserver endet gerade) und wird erst kurz nach dem Start des Tauschs
    /// frei: das Umbenennen wird wiederholt, statt sofort mit „language pack in use?“ aufzugeben.
    #[cfg(windows)]
    #[test]
    fn swap_waits_for_a_server_that_is_still_ending() {
        use std::os::windows::fs::OpenOptionsExt;
        let d = std::env::temp_dir().join(format!("paneldeck-test-packbusy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("app").join("langpack").join("tools").join("alt")).unwrap();
        let exe = d.join("app").join("paneldeck.exe");
        std::fs::write(&exe, b"MZ").unwrap();
        let busy = d.join("app").join("langpack").join("tools").join("alt").join("server.exe");
        std::fs::write(&busy, b"MZ").unwrap();
        // ohne Freigabe zum Löschen/Umbenennen geöffnet – wie ein laufendes Programm
        let f = std::fs::OpenOptions::new().read(true).share_mode(0).open(&busy).unwrap();
        let v = Version::new(9, 1, 0);
        let zip = pack_zip(&v, b"{}");
        let want = Want { zip: super::super::sha256::digest(&zip), content: content_hash_of(b"{}") };
        let zf = d.join("pack.zip");
        std::fs::write(&zf, &zip).unwrap();
        let t = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(900));
            drop(f);
        });
        assert_eq!(install(&exe, &zf, &want, &v).unwrap(), 2);
        t.join().unwrap();
        assert!(d.join("app").join("langpack").join("tools").join("x").join("tool.json").is_file());
        assert!(!d.join("app").join("langpack.new").exists() && !d.join("app").join("langpack.old").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// G4: Abbruch zwischen den beiden Umbenennungen – beim Start kommt das alte Paket zurück, Reste verschwinden.
    #[test]
    fn recover_restores_an_interrupted_swap() {
        let d = std::env::temp_dir().join(format!("paneldeck-test-packrec-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let app = d.join("app");
        std::fs::create_dir_all(app.join("langpack.old").join("tools").join("alt")).unwrap();
        std::fs::create_dir_all(app.join("langpack.new").join("tools")).unwrap();
        let exe = app.join("paneldeck.exe");
        assert!(recover(&exe));
        assert!(app.join("langpack").join("tools").join("alt").is_dir());
        assert!(!app.join("langpack.old").exists() && !app.join("langpack.new").exists());
        // Tausch fertig, nur das Aufräumen scheiterte: das neue Paket bleibt, die Reste gehen
        std::fs::create_dir_all(app.join("langpack.old").join("tools").join("older")).unwrap();
        assert!(!recover(&exe));
        assert!(app.join("langpack").join("tools").join("alt").is_dir() && !app.join("langpack.old").exists());
        // ohne Paket und ohne Reste: nichts
        let _ = std::fs::remove_dir_all(app.join("langpack"));
        assert!(!recover(&exe));
        assert!(!app.join("langpack").exists());
        // ein Rest ohne Paket (kein tools\) wird nicht zum Paket, nur weggeräumt
        std::fs::create_dir_all(app.join("langpack.old").join("x")).unwrap();
        assert!(!recover(&exe));
        assert!(!app.join("langpack").exists() && !app.join("langpack.old").exists());
        let _ = std::fs::remove_dir_all(&d);
    }
}
