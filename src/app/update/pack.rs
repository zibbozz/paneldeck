//! Selbst-Update des Sprachpakets (#368): Ist neben `paneldeck.exe` ein Sprachpaket installiert, wird das ZIP mit
//! Sprachpaket (`paneldeck-<v>-windows-x64-langpack.zip`) nur geladen, wenn sein SHA-256 in `SHA256SUMS.txt` von dem
//! des zuletzt installierten Pakets abweicht (`langpack\.source-sha256`). Ausgepackt wird nur `paneldeck-<v>/langpack/`
//! (ZIP64, Grenzen, sichere Pfade) in einen Nachbarordner, der dann den alten ersetzt (zurück bei einem Fehler).

use super::release::{expected_hash, Asset, Release};
use super::version::Version;
use std::path::{Path, PathBuf};

/// Höchstens so viel ausgepackt bzw. so viele Einträge (Paket ≈ 300 MB, mit Reserve).
pub const MAX_UNPACKED: u64 = 4 * 1024 * 1024 * 1024;
pub const MAX_ENTRIES: u64 = 200_000;
/// Datei im Paketordner mit dem SHA-256 des ZIPs, aus dem es kam.
pub const SOURCE_FILE: &str = ".source-sha256";

pub fn langpack_zip_name(v: &Version) -> String {
    format!("paneldeck-{v}-windows-x64-langpack.zip")
}

/// Ordner des Pakets neben der .exe.
pub fn pack_dir(exe: &Path) -> Option<PathBuf> {
    exe.parent().map(|d| d.join(crate::lsp::langpack::PACK_DIR))
}

/// Gibt es ein Paket, und ist das neue anders? Dann (Asset, erwarteter SHA-256, Größe für die Anzeige).
pub fn needed(exe: &Path, rel: &Release, sums: &[([u8; 32], String)]) -> Option<(Asset, [u8; 32])> {
    let dir = pack_dir(exe)?;
    if !dir.join("tools").is_dir() {
        return None;
    }
    let name = langpack_zip_name(&rel.version);
    let want = expected_hash(sums, &name)?;
    let have = std::fs::read_to_string(dir.join(SOURCE_FILE)).ok().and_then(|s| super::sha256::parse_hex(s.trim()));
    if have == Some(want) {
        return None;
    }
    rel.asset(&name).cloned().map(|a| (a, want))
}

/// Paket aus dem geladenen ZIP installieren (Prüfsumme, Auspacken neben dem alten Paket, Tausch).
pub fn install(exe: &Path, zip_file: &Path, want: &[u8; 32], v: &Version) -> Result<usize, String> {
    let data = std::fs::read(zip_file).map_err(|e| e.to_string())?;
    if super::sha256::digest(&data) != *want {
        return Err("language pack: checksum mismatch".into());
    }
    let dir = pack_dir(exe).ok_or("no program folder")?;
    let new = dir.with_file_name(format!("{}.new", crate::lsp::langpack::PACK_DIR));
    let old = dir.with_file_name(format!("{}.old", crate::lsp::langpack::PACK_DIR));
    let _ = std::fs::remove_dir_all(&new);
    let n = super::zip::extract_tree_to(&data, &format!("paneldeck-{v}/{}/", crate::lsp::langpack::PACK_DIR), &new, MAX_UNPACKED, MAX_ENTRIES).inspect_err(|_| {
        let _ = std::fs::remove_dir_all(&new);
    })?;
    if !new.join("tools").is_dir() {
        let _ = std::fs::remove_dir_all(&new);
        return Err("language pack: no tools folder in the archive".into());
    }
    std::fs::write(new.join(SOURCE_FILE), want.iter().map(|b| format!("{b:02x}")).collect::<String>()).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_dir_all(&old);
    if dir.exists() {
        std::fs::rename(&dir, &old).map_err(|e| format!("language pack in use? {e}"))?;
    }
    if let Err(e) = std::fs::rename(&new, &dir) {
        let _ = std::fs::rename(&old, &dir);
        return Err(e.to_string());
    }
    // laufende Server können Dateien im alten Ordner noch offen haben: Aufräumen darf scheitern
    let _ = std::fs::remove_dir_all(&old);
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_is_replaced_only_when_the_hash_differs() {
        let d = std::env::temp_dir().join(format!("paneldeck-test-packupd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("app")).unwrap();
        let exe = d.join("app").join("paneldeck.exe");
        std::fs::write(&exe, b"MZ").unwrap();
        let v = Version::new(9, 1, 0);
        let zip = super::super::zip::tests::make_zip(&[("paneldeck-9.1.0/paneldeck.exe", b"MZ", false), ("paneldeck-9.1.0/langpack/tools/x/tool.json", b"{}", true), ("paneldeck-9.1.0/langpack/pack.json", b"{}", true)]);
        let h = super::super::sha256::digest(&zip);
        let name = langpack_zip_name(&v);
        let rel = Release { tag: "v9.1.0".into(), version: v.clone(), assets: vec![Asset { name: name.clone(), url: format!("{}v9.1.0/{name}", super::super::release::DOWNLOAD_PREFIX), size: zip.len() as u64 }] };
        let sums = vec![(h, name)];
        assert!(needed(&exe, &rel, &sums).is_none(), "ohne installiertes Paket nichts laden");
        std::fs::create_dir_all(d.join("app").join("langpack").join("tools").join("alt")).unwrap();
        assert!(needed(&exe, &rel, &sums).is_some());
        let zf = d.join("pack.zip");
        std::fs::write(&zf, &zip).unwrap();
        assert!(install(&exe, &zf, &[0u8; 32], &v).is_err(), "falsche Prüfsumme");
        assert_eq!(install(&exe, &zf, &h, &v).unwrap(), 2);
        assert!(d.join("app").join("langpack").join("tools").join("x").join("tool.json").is_file());
        assert!(!d.join("app").join("langpack").join("tools").join("alt").exists(), "altes Paket ersetzt");
        assert!(needed(&exe, &rel, &sums).is_none(), "gleicher Hash: übersprungen");
        let _ = std::fs::remove_dir_all(&d);
    }
}
