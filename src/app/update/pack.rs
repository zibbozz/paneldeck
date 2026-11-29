//! Selbst-Update des Sprachpakets (#368): Ist neben `paneldeck.exe` ein Sprachpaket installiert, wird das ZIP mit
//! Sprachpaket (aus `paneldeck-<v>-windows-x64-full.zip`, dem ZIP mit allem; nur sein Teil `langpack/` wird ausgepackt) zusätzlich zur Programmdatei geladen – aber nur, wenn sein
//! Inhalts-Hash (Zeile `# paneldeck-langpack-content-sha256 <hex>` in `SHA256SUMS.txt`, nur über die Dateien des Pakets, unabhängig
//! von ZIP-Zeitstempeln) von dem des zuletzt installierten Pakets abweicht (`langpack\.content-sha256`; ein Paket aus dem Full-Installer,
//! von Hand oder aus 3.5.0-Vorversionen hat diese Datei nicht und wird beim ersten Update einmal ersetzt). Geladen wird
//! wie die Programmdatei (Prüfsummen-Datei, Name, eigene Größengrenze [`MAX_PACK_ZIP`], SHA-256 des ZIPs), ausgepackt wird nur
//! `paneldeck-<v>/langpack/` (ZIP64, Grenzen, sichere Pfade) direkt aus der Datei in einen Nachbarordner, der dann den
//! alten ersetzt (zurück bei einem Fehler). Ein gescheitertes Paket-Update bricht das Programm-Update nie ab: das alte
//! Paket bleibt, die Oberfläche meldet es.

use super::release::{expected_hash, Asset, Release};
use super::version::Version;
use std::path::{Path, PathBuf};

/// Höchstens so viel ausgepackt bzw. so viele Einträge (Paket ≈ 0,3–1,5 GB, mit Reserve).
pub const MAX_UNPACKED: u64 = 4 * 1024 * 1024 * 1024;
pub const MAX_ENTRIES: u64 = 200_000;
/// Höchstgröße des Full-ZIPs (Paneldeck + llama.cpp + Sprachpaket; eigene Grenze, `release::MAX_ASSET` gilt für Installer und ZIP).
pub const MAX_PACK_ZIP: u64 = 3 * 1024 * 1024 * 1024;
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
    fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> std::io::Result<()> {
        for e in std::fs::read_dir(dir)? {
            let e = e?;
            let p = e.path();
            let ft = e.file_type()?;
            if ft.is_dir() {
                walk(base, &p, out)?;
            } else if ft.is_file() {
                let rel = p.strip_prefix(base).map_err(std::io::Error::other)?.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/");
                if rel != CONTENT_FILE && rel != ".source-sha256" {
                    out.push((rel, p));
                }
            }
        }
        Ok(())
    }
    use std::io::Read;
    let mut files = Vec::new();
    walk(dir, dir, &mut files)?;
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
    format!("paneldeck-{v}-windows-x64-full.zip")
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
fn open_verified(zip_file: &Path, want: &[u8; 32]) -> Result<std::fs::File, String> {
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
        return Err("language pack: checksum mismatch".into());
    }
    f.rewind().map_err(|e| e.to_string())?;
    Ok(f)
}

/// Paket aus dem geladenen ZIP installieren (Prüfsumme des ZIPs, Auspacken neben dem alten Paket direkt aus der Datei, Inhalts-Hash
/// des Ausgepackten nachrechnen, Tausch). Liefert die Zahl der Dateien.
pub fn install(exe: &Path, zip_file: &Path, want: &Want, v: &Version) -> Result<usize, String> {
    // Die Sperre hält, bis das Auspacken fertig ist (die Datei steckt in der Quelle).
    let src = super::zip::FileSource::new(open_verified(zip_file, &want.zip)?).map_err(|e| e.to_string())?;
    let dir = pack_dir(exe).ok_or("no program folder")?;
    let new = dir.with_file_name(format!("{}.new", crate::lsp::langpack::PACK_DIR));
    let old = dir.with_file_name(format!("{}.old", crate::lsp::langpack::PACK_DIR));
    let _ = std::fs::remove_dir_all(&new);
    let n = super::zip::extract_tree_from(&src, &format!("paneldeck-{v}/{}/", crate::lsp::langpack::PACK_DIR), &new, MAX_UNPACKED, MAX_ENTRIES).inspect_err(|_| {
        let _ = std::fs::remove_dir_all(&new);
    })?;
    drop(src);
    if !new.join("tools").is_dir() {
        let _ = std::fs::remove_dir_all(&new);
        return Err("language pack: no tools folder in the archive".into());
    }
    if content_hash(&new).ok().as_ref() != Some(&want.content) {
        let _ = std::fs::remove_dir_all(&new);
        return Err("language pack: content checksum mismatch".into());
    }
    std::fs::write(new.join(CONTENT_FILE), want.content.iter().map(|b| format!("{b:02x}")).collect::<String>()).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_dir_all(&old);
    if dir.exists()
        && let Err(e) = std::fs::rename(&dir, &old)
    {
        let _ = std::fs::remove_dir_all(&new);
        return Err(format!("language pack in use? {e}"));
    }
    if let Err(e) = std::fs::rename(&new, &dir) {
        let _ = std::fs::rename(&old, &dir);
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
}
