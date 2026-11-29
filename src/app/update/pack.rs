//! Selbst-Update des Sprachpakets (#368): Ist neben `paneldeck.exe` ein Sprachpaket installiert, wird das ZIP mit
//! Sprachpaket (aus `paneldeck-<v>-windows-x64-full.zip`, dem ZIP mit allem; nur sein Teil `langpack/` wird ausgepackt) zusätzlich zur Programmdatei geladen – aber nur, wenn sein
//! SHA-256 in `SHA256SUMS.txt` von dem des zuletzt installierten Pakets abweicht (`langpack\.source-sha256`, der Hash des Full-ZIPs – er ändert sich
//! mit jeder Version; ein Paket aus dem Full-Installer oder von Hand hat diese Datei nicht und wird beim ersten Update einmal ersetzt). Geladen wird
//! wie die Programmdatei (Prüfsummen-Datei, Name, eigene Größengrenze [`MAX_PACK_ZIP`], SHA-256), ausgepackt wird nur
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
/// Datei im Paketordner mit dem SHA-256 des ZIPs, aus dem es kam.
pub const SOURCE_FILE: &str = ".source-sha256";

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
    /// Gleicher SHA-256 wie das installierte: nichts laden.
    Current,
    /// Anders (bzw. unbekannt): laden und mit diesem SHA-256 prüfen.
    Update([u8; 32]),
    /// `SHA256SUMS.txt` nennt das Paket nicht (oder widersprüchlich): nicht laden, melden.
    NoChecksum,
}

/// Gibt es ein Paket, und ist das neue (`name` in den Prüfsummen) anders?
pub fn needed(exe: &Path, name: &str, sums: &[([u8; 32], String)]) -> Need {
    let Some(dir) = pack_dir(exe).filter(|d| d.join("tools").is_dir()) else { return Need::NotInstalled };
    let Some(want) = expected_hash(sums, name) else { return Need::NoChecksum };
    let have = std::fs::read_to_string(dir.join(SOURCE_FILE)).ok().and_then(|s| super::sha256::parse_hex(s.trim()));
    if have == Some(want) { Need::Current } else { Need::Update(want) }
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

/// Paket aus dem geladenen ZIP installieren (Prüfsumme, Auspacken neben dem alten Paket direkt aus der Datei, Tausch).
/// Liefert die Zahl der Dateien.
pub fn install(exe: &Path, zip_file: &Path, want: &[u8; 32], v: &Version) -> Result<usize, String> {
    // Die Sperre hält, bis das Auspacken fertig ist (die Datei steckt in der Quelle).
    let src = super::zip::FileSource::new(open_verified(zip_file, want)?).map_err(|e| e.to_string())?;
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
    std::fs::write(new.join(SOURCE_FILE), want.iter().map(|b| format!("{b:02x}")).collect::<String>()).map_err(|e| e.to_string())?;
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

    #[test]
    fn pack_is_replaced_only_when_the_hash_differs() {
        let d = std::env::temp_dir().join(format!("paneldeck-test-packupd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("app")).unwrap();
        let exe = d.join("app").join("paneldeck.exe");
        std::fs::write(&exe, b"MZ").unwrap();
        let v = Version::new(9, 1, 0);
        let zip = pack_zip(&v, b"{}");
        let h = super::super::sha256::digest(&zip);
        let name = langpack_zip_name(&v);
        let rel = Release { tag: "v9.1.0".into(), version: v.clone(), assets: vec![Asset { name: name.clone(), url: format!("{}v9.1.0/{name}", super::super::release::DOWNLOAD_PREFIX), size: zip.len() as u64 }] };
        assert_eq!(pack_asset(&rel).map(|a| a.name), Some(name.clone()));
        let sums = vec![(h, name.clone())];
        assert_eq!(needed(&exe, &name, &sums), Need::NotInstalled, "ohne installiertes Paket nichts laden");
        assert!(!installed(&exe));
        std::fs::create_dir_all(d.join("app").join("langpack").join("tools").join("alt")).unwrap();
        assert!(installed(&exe));
        assert_eq!(needed(&exe, &name, &sums), Need::Update(h));
        assert_eq!(needed(&exe, &name, &[]), Need::NoChecksum, "nicht in SHA256SUMS.txt");
        let zf = d.join("pack.zip");
        std::fs::write(&zf, &zip).unwrap();
        assert!(install(&exe, &zf, &[0u8; 32], &v).is_err(), "falsche Prüfsumme");
        assert!(d.join("app").join("langpack").join("tools").join("alt").is_dir(), "altes Paket bleibt");
        assert_eq!(install(&exe, &zf, &h, &v).unwrap(), 2);
        assert!(d.join("app").join("langpack").join("tools").join("x").join("tool.json").is_file());
        assert!(!d.join("app").join("langpack").join("tools").join("alt").exists(), "altes Paket ersetzt");
        assert_eq!(needed(&exe, &name, &sums), Need::Current, "gleicher Hash: übersprungen");
        // Archiv ohne Paket für diese Version: altes Paket bleibt, nichts liegen gelassen
        let other = pack_zip(&Version::new(9, 2, 0), b"{}");
        let ho = super::super::sha256::digest(&other);
        std::fs::write(&zf, &other).unwrap();
        assert!(install(&exe, &zf, &ho, &v).is_err());
        assert!(d.join("app").join("langpack").join("tools").join("x").join("tool.json").is_file());
        assert!(!d.join("app").join("langpack.new").exists());
        // zu groß: nicht angeboten
        let mut big = rel.clone();
        big.assets[0].size = MAX_PACK_ZIP + 1;
        assert!(pack_asset(&big).is_none());
        let _ = std::fs::remove_dir_all(&d);
    }
}
