//! Minimaler ZIP-Leser: genau eine Datei aus dem portablen Release-ZIP holen (gespeichert oder Deflate), mit CRC-32-Prüfung;
//! für macOS (#150) den ganzen Ordner `Paneldeck.app/` mit Unix-Rechten ([`extract_tree`]).
//! Kein ZIP64, keine Verschlüsselung – beides kommt in unseren Release-Dateien nicht vor und wird abgelehnt. Ausnahme: das
//! Sprachpaket (#368) mit ZIP64 und direkt aus der Datei ([`extract_tree_from`] mit [`FileSource`]).

fn u16_at(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?))
}

pub fn crc32(data: &[u8]) -> u32 {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let t = TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        for (i, e) in t.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
            }
            *e = c;
        }
        t
    });
    !data.iter().fold(!0u32, |c, &b| t[((c ^ b as u32) & 0xff) as usize] ^ (c >> 8))
}

/// Inhalt der Datei `name` (exakter Pfad im Archiv, mit `/`), höchstens `max` Bytes entpackt.
pub fn extract(zip: &[u8], name: &str, max: usize) -> Result<Vec<u8>, String> {
    // Ende des zentralen Verzeichnisses: Signatur in den letzten 64 KiB + 22 Bytes suchen (Kommentar max. 65535).
    let lo = zip.len().saturating_sub(22 + 0xffff);
    let eocd = (lo..=zip.len().saturating_sub(22)).rev().find(|&i| u32_at(zip, i) == Some(0x0605_4b50)).ok_or("zip: no end of central directory")?;
    let count = u16_at(zip, eocd + 10).ok_or("zip")? as usize;
    let cd_size = u32_at(zip, eocd + 12).ok_or("zip")? as usize;
    let cd_off = u32_at(zip, eocd + 16).ok_or("zip")? as usize;
    if count == 0xffff || cd_off == 0xffff_ffff || cd_off.checked_add(cd_size).is_none_or(|e| e > eocd) {
        return Err("zip: unsupported (zip64) or damaged".into());
    }
    let mut p = cd_off;
    for _ in 0..count {
        if u32_at(zip, p) != Some(0x0201_4b50) {
            return Err("zip: damaged central directory".into());
        }
        let flags = u16_at(zip, p + 8).ok_or("zip")?;
        let method = u16_at(zip, p + 10).ok_or("zip")?;
        let crc = u32_at(zip, p + 16).ok_or("zip")?;
        let csize = u32_at(zip, p + 20).ok_or("zip")? as usize;
        let usize_ = u32_at(zip, p + 24).ok_or("zip")? as usize;
        let nlen = u16_at(zip, p + 28).ok_or("zip")? as usize;
        let xlen = u16_at(zip, p + 30).ok_or("zip")? as usize;
        let clen = u16_at(zip, p + 32).ok_or("zip")? as usize;
        let local = u32_at(zip, p + 42).ok_or("zip")? as usize;
        let entry = zip.get(p + 46..p + 46 + nlen).ok_or("zip")?;
        p += 46 + nlen + xlen + clen;
        if entry != name.as_bytes() {
            continue;
        }
        if flags & 1 != 0 {
            return Err("zip: encrypted".into());
        }
        if usize_ > max || csize == 0xffff_ffff {
            return Err("zip: entry too large".into());
        }
        if u32_at(zip, local) != Some(0x0403_4b50) {
            return Err("zip: damaged local header".into());
        }
        let start = local + 30 + u16_at(zip, local + 26).ok_or("zip")? as usize + u16_at(zip, local + 28).ok_or("zip")? as usize;
        let data = zip.get(start..start.checked_add(csize).ok_or("zip")?).ok_or("zip: truncated")?;
        let out = match method {
            0 => data.to_vec(),
            8 => miniz_oxide::inflate::decompress_to_vec_with_limit(data, max).map_err(|e| format!("zip: deflate {:?}", e.status))?,
            m => return Err(format!("zip: compression method {m}")),
        };
        if out.len() != usize_ || crc32(&out) != crc {
            return Err("zip: checksum mismatch".into());
        }
        return Ok(out);
    }
    Err(format!("zip: {name} not found"))
}

/// Ein Eintrag aus [`extract_tree`]: Pfad unterhalb des Präfixes (mit `/`), Inhalt, Unix-Rechte (nur `0o777`-Bits) bzw.
/// Ordner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub path: String,
    pub data: Vec<u8>,
    pub mode: u32,
    pub dir: bool,
}

/// Ist `rel` ein sicherer relativer Pfad (keine leeren Teile, kein `.`/`..`, kein `\`, kein `:`/NUL/Steuerzeichen)?
pub fn safe_rel(rel: &str) -> bool {
    !rel.is_empty() && !rel.starts_with('/') && rel.split('/').all(|c| !c.is_empty() && c != "." && c != ".." && !c.chars().any(|ch| ch == '\\' || ch == ':' || ch.is_control()))
}

/// Wie [`safe_rel`] und zusätzlich unter Windows unbrauchbar bzw. mehrdeutig (Sprachpaket, llama.cpp; H6): Gerätenamen wie
/// `CON`, `NUL`, `COM1` (auch mit Endung), Punkt oder Leerzeichen am Ende eines Teils, `<>:"|?*`.
pub fn safe_rel_windows(rel: &str) -> bool {
    safe_rel(rel) && !rel.split('/').any(crate::lsp::edit::bad_windows_part)
}

/// macOS (#150): alle Einträge unter `prefix` (z. B. `Paneldeck.app/`) mit CRC-Prüfung, höchstens `max_total` Bytes
/// entpackt und höchstens 4096 Einträge. Abgelehnt werden: Symlinks und andere Sonderdateien, unsichere Pfade
/// ([`safe_rel`]), doppelte Pfade, Verschlüsselung, ZIP64. `__MACOSX/` (Ressourcen von `ditto`) wird übergangen, alles
/// andere außerhalb von `prefix` ebenso. Rechte: aus den Unix-Attributen (Ersteller-System 3), sonst 0o644 bzw. 0o755
/// für Ordner und `Contents/MacOS/*`.
pub fn extract_tree(zip: &[u8], prefix: &str, max_total: usize) -> Result<Vec<Entry>, String> {
    let lo = zip.len().saturating_sub(22 + 0xffff);
    let eocd = (lo..=zip.len().saturating_sub(22)).rev().find(|&i| u32_at(zip, i) == Some(0x0605_4b50)).ok_or("zip: no end of central directory")?;
    let count = u16_at(zip, eocd + 10).ok_or("zip")? as usize;
    let cd_size = u32_at(zip, eocd + 12).ok_or("zip")? as usize;
    let cd_off = u32_at(zip, eocd + 16).ok_or("zip")? as usize;
    if count == 0xffff || cd_off == 0xffff_ffff || cd_off.checked_add(cd_size).is_none_or(|e| e > eocd) {
        return Err("zip: unsupported (zip64) or damaged".into());
    }
    if count > 4096 {
        return Err("zip: too many entries".into());
    }
    let mut out: Vec<Entry> = Vec::new();
    let mut total = 0usize;
    let mut p = cd_off;
    for _ in 0..count {
        if u32_at(zip, p) != Some(0x0201_4b50) {
            return Err("zip: damaged central directory".into());
        }
        let made_by = u16_at(zip, p + 4).ok_or("zip")?;
        let flags = u16_at(zip, p + 8).ok_or("zip")?;
        let method = u16_at(zip, p + 10).ok_or("zip")?;
        let crc = u32_at(zip, p + 16).ok_or("zip")?;
        let csize = u32_at(zip, p + 20).ok_or("zip")? as usize;
        let usize_ = u32_at(zip, p + 24).ok_or("zip")? as usize;
        let nlen = u16_at(zip, p + 28).ok_or("zip")? as usize;
        let xlen = u16_at(zip, p + 30).ok_or("zip")? as usize;
        let clen = u16_at(zip, p + 32).ok_or("zip")? as usize;
        let ext = u32_at(zip, p + 38).ok_or("zip")?;
        let local = u32_at(zip, p + 42).ok_or("zip")? as usize;
        let raw = zip.get(p + 46..p + 46 + nlen).ok_or("zip")?;
        p += 46 + nlen + xlen + clen;
        let name = std::str::from_utf8(raw).map_err(|_| "zip: name is not UTF-8")?;
        if name.starts_with("__MACOSX/") {
            continue;
        }
        let Some(rel) = name.strip_prefix(prefix) else { continue };
        if rel.is_empty() {
            continue; // der Präfix-Ordner selbst
        }
        let dir = rel.ends_with('/');
        let rel = rel.trim_end_matches('/');
        if !safe_rel(rel) {
            return Err(format!("zip: unsafe path {name:?}"));
        }
        let unix = made_by >> 8 == 3;
        let kind = if unix { (ext >> 16) & 0o170000 } else { 0 };
        if unix && kind != 0 && kind != 0o100000 && kind != 0o040000 {
            return Err(format!("zip: {name}: symlink or special file"));
        }
        let dir = dir || kind == 0o040000;
        let mode = if unix && (ext >> 16) & 0o777 != 0 {
            (ext >> 16) & 0o777
        } else if dir || rel.starts_with("Contents/MacOS/") {
            0o755
        } else {
            0o644
        };
        if out.iter().any(|e| e.path == rel) {
            return Err(format!("zip: duplicate {name}"));
        }
        if flags & 1 != 0 {
            return Err("zip: encrypted".into());
        }
        if dir {
            out.push(Entry { path: rel.to_string(), data: Vec::new(), mode, dir: true });
            continue;
        }
        if csize == 0xffff_ffff || usize_ > max_total.saturating_sub(total) {
            return Err("zip: content too large".into());
        }
        if u32_at(zip, local) != Some(0x0403_4b50) {
            return Err("zip: damaged local header".into());
        }
        let start = local + 30 + u16_at(zip, local + 26).ok_or("zip")? as usize + u16_at(zip, local + 28).ok_or("zip")? as usize;
        let data = zip.get(start..start.checked_add(csize).ok_or("zip")?).ok_or("zip: truncated")?;
        let bytes = match method {
            0 => data.to_vec(),
            8 => miniz_oxide::inflate::decompress_to_vec_with_limit(data, usize_.max(1)).map_err(|e| format!("zip: deflate {:?}", e.status))?,
            m => return Err(format!("zip: compression method {m}")),
        };
        if bytes.len() != usize_ || crc32(&bytes) != crc {
            return Err("zip: checksum mismatch".into());
        }
        total += bytes.len();
        out.push(Entry { path: rel.to_string(), data: bytes, mode, dir: false });
    }
    if out.is_empty() {
        return Err(format!("zip: {prefix} not found"));
    }
    Ok(out)
}

fn u64_at(b: &[u8], i: usize) -> Option<u64> {
    b.get(i..i + 8).map(|s| u64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]))
}

/// Woraus ein ZIP gelesen wird: ein Puffer oder eine Datei (Sprachpaket, #368: bis über 1 GB, nie ganz im Speicher).
pub trait Source {
    fn len(&self) -> u64;
    /// `n` Bytes ab `off` (Fehler, wenn das Archiv dort zu Ende ist).
    fn read_at(&self, off: u64, n: usize) -> Result<Vec<u8>, String>;
}

impl Source for &[u8] {
    fn len(&self) -> u64 {
        <[u8]>::len(self) as u64
    }
    fn read_at(&self, off: u64, n: usize) -> Result<Vec<u8>, String> {
        let start = usize::try_from(off).map_err(|_| "zip: truncated")?;
        self.get(start..start.checked_add(n).ok_or("zip: truncated")?).map(<[u8]>::to_vec).ok_or_else(|| "zip: truncated".into())
    }
}

/// ZIP in einer Datei: liest nur, was gebraucht wird (Verzeichnis, dann eine Datei zur Zeit).
pub struct FileSource {
    file: std::cell::RefCell<std::fs::File>,
    len: u64,
}

impl FileSource {
    pub fn new(file: std::fs::File) -> std::io::Result<FileSource> {
        let len = file.metadata()?.len();
        Ok(FileSource { file: std::cell::RefCell::new(file), len })
    }
}

impl Source for FileSource {
    fn len(&self) -> u64 {
        self.len
    }
    fn read_at(&self, off: u64, n: usize) -> Result<Vec<u8>, String> {
        use std::io::{Read, Seek, SeekFrom};
        if off.checked_add(n as u64).is_none_or(|e| e > self.len) {
            return Err("zip: truncated".into());
        }
        let mut f = self.file.borrow_mut();
        f.seek(SeekFrom::Start(off)).map_err(|e| format!("zip: {e}"))?;
        let mut v = vec![0u8; n];
        f.read_exact(&mut v).map_err(|e| format!("zip: {e}"))?;
        Ok(v)
    }
}

/// Größtes zentrales Verzeichnis, das gelesen wird (200 000 Einträge brauchen etwa 20 MB).
const MAX_DIRECTORY: u64 = 64 << 20;

/// Zentrales Verzeichnis (Anzahl, Inhalt) – mit ZIP64 (Sprachpaket, #368: große Archive mit vielen Dateien).
fn directory64(src: &dyn Source) -> Result<(u64, Vec<u8>), String> {
    let len = src.len();
    let tail_len = len.min(22 + 0xffff);
    let tail_off = len - tail_len;
    let tail = src.read_at(tail_off, tail_len as usize)?;
    let rel = (0..=tail.len().saturating_sub(22)).rev().find(|&i| u32_at(&tail, i) == Some(0x0605_4b50)).ok_or("zip: no end of central directory")?;
    let eocd = tail_off + rel as u64;
    let mut count = u16_at(&tail, rel + 10).ok_or("zip")? as u64;
    let mut cd_size = u32_at(&tail, rel + 12).ok_or("zip")? as u64;
    let mut cd_off = u32_at(&tail, rel + 16).ok_or("zip")? as u64;
    // ZIP64: Locator direkt vor dem EOCD, dann der ZIP64-EOCD-Datensatz
    if (count == 0xffff || cd_off == 0xffff_ffff || cd_size == 0xffff_ffff) && eocd >= 20 {
        let loc = src.read_at(eocd - 20, 20)?;
        if u32_at(&loc, 0) == Some(0x0706_4b50) {
            let rec_off = u64_at(&loc, 8).ok_or("zip")?;
            let rec = src.read_at(rec_off, 56).map_err(|_| "zip: damaged zip64 end of central directory")?;
            if u32_at(&rec, 0) != Some(0x0606_4b50) {
                return Err("zip: damaged zip64 end of central directory".into());
            }
            count = u64_at(&rec, 32).ok_or("zip")?;
            cd_size = u64_at(&rec, 40).ok_or("zip")?;
            cd_off = u64_at(&rec, 48).ok_or("zip")?;
        }
    }
    if cd_off.checked_add(cd_size).is_none_or(|e| e > eocd) {
        return Err("zip: damaged central directory".into());
    }
    if cd_size > MAX_DIRECTORY {
        return Err("zip: central directory too large".into());
    }
    Ok((count, src.read_at(cd_off, cd_size as usize)?))
}

/// Sprachpaket (#368): alle Einträge unter `prefix` nach `dest` schreiben (eine Datei zur Zeit im Speicher), mit ZIP64,
/// CRC-Prüfung, Grenzen (`max_total` Bytes, `max_entries` Einträge) und denselben Regeln wie [`extract_tree`]: sichere
/// relative Pfade, keine Symlinks/Sonderdateien, keine Verschlüsselung, keine Doppelten. Liefert die Zahl der Dateien.
/// (Die App liest das Paket mit [`extract_tree_from`] direkt aus der Datei; diese Form aus dem Puffer für die Tests.)
#[cfg(test)]
pub fn extract_tree_to(zip: &[u8], prefix: &str, dest: &std::path::Path, max_total: u64, max_entries: u64) -> Result<usize, String> {
    extract_tree_from(&zip, prefix, dest, max_total, max_entries)
}

/// Wie [`extract_tree_to`], aus einer beliebigen Quelle (z. B. [`FileSource`]: das Archiv bleibt auf der Platte).
pub fn extract_tree_from(src: &dyn Source, prefix: &str, dest: &std::path::Path, max_total: u64, max_entries: u64) -> Result<usize, String> {
    extract_tree_filtered(src, prefix, dest, max_total, max_entries, &|_| false)
}

/// Höchstens so viele Einträge im ganzen Archiv (das Full-ZIP hat mit Sprachpaket gut 30 000; das zentrale Verzeichnis ist
/// ohnehin auf [`MAX_DIRECTORY`] begrenzt). Die Grenze der Aufrufer (`max_entries`) gilt nur für die Einträge unter `prefix` (W7).
const MAX_ARCHIVE_ENTRIES: u64 = 1_000_000;

/// Ein Eintrag des zentralen Verzeichnisses (Werte schon aus dem ZIP64-Zusatzfeld ergänzt).
struct CdEntry {
    name: String,
    made_by: u16,
    flags: u16,
    method: u16,
    crc: u32,
    csize: u64,
    usize_: u64,
    ext: u32,
    local: u64,
}

/// Zentrales Verzeichnis lesen (mit ZIP64) und auf Aufbau und Größe prüfen.
fn central_entries(src: &dyn Source) -> Result<Vec<CdEntry>, String> {
    let (count, cd) = directory64(src)?;
    // jeder Eintrag braucht mindestens 46 Bytes: eine größere Zahl ist ein kaputtes Archiv (und wird nie reserviert)
    if count > cd.len() as u64 / 46 {
        return Err("zip: damaged central directory".into());
    }
    if count > MAX_ARCHIVE_ENTRIES {
        return Err("zip: too many entries".into());
    }
    let mut out = Vec::with_capacity(count as usize);
    let mut p = 0usize;
    for _ in 0..count {
        if u32_at(&cd, p) != Some(0x0201_4b50) {
            return Err("zip: damaged central directory".into());
        }
        let made_by = u16_at(&cd, p + 4).ok_or("zip")?;
        let flags = u16_at(&cd, p + 8).ok_or("zip")?;
        let method = u16_at(&cd, p + 10).ok_or("zip")?;
        let crc = u32_at(&cd, p + 16).ok_or("zip")?;
        let mut csize = u32_at(&cd, p + 20).ok_or("zip")? as u64;
        let mut usize_ = u32_at(&cd, p + 24).ok_or("zip")? as u64;
        let nlen = u16_at(&cd, p + 28).ok_or("zip")? as usize;
        let xlen = u16_at(&cd, p + 30).ok_or("zip")? as usize;
        let clen = u16_at(&cd, p + 32).ok_or("zip")? as usize;
        let ext = u32_at(&cd, p + 38).ok_or("zip")?;
        let mut local = u32_at(&cd, p + 42).ok_or("zip")? as u64;
        let raw = cd.get(p + 46..p + 46 + nlen).ok_or("zip")?;
        // ZIP64-Zusatzfeld (0x0001): nur die Werte, die im festen Teil 0xFFFFFFFF sind, in dieser Reihenfolge
        let mut x = p + 46 + nlen;
        let xend = x + xlen;
        while x + 4 <= xend {
            let (id, len) = (u16_at(&cd, x).ok_or("zip")?, u16_at(&cd, x + 2).ok_or("zip")? as usize);
            if id == 1 {
                let mut q = x + 4;
                if usize_ == 0xffff_ffff {
                    usize_ = u64_at(&cd, q).ok_or("zip")?;
                    q += 8;
                }
                if csize == 0xffff_ffff {
                    csize = u64_at(&cd, q).ok_or("zip")?;
                    q += 8;
                }
                if local == 0xffff_ffff {
                    local = u64_at(&cd, q).ok_or("zip")?;
                }
            }
            x += 4 + len;
        }
        p += 46 + nlen + xlen + clen;
        let name = std::str::from_utf8(raw).map_err(|_| "zip: name is not UTF-8")?.to_string();
        out.push(CdEntry { name, made_by, flags, method, crc, csize, usize_, ext, local });
    }
    Ok(out)
}

/// Einträge unter `prefix` (ohne den Ordner selbst) und die Summe ihrer entpackten Größen ohne die, für die `skip` wahr ist –
/// für Grenzen und den Platzbedarf vor dem Auspacken (W7: nur der Teil, der wirklich ausgepackt wird, nicht das ganze Archiv).
pub fn tree_size(src: &dyn Source, prefix: &str, skip: &dyn Fn(&str) -> bool) -> Result<(u64, u64), String> {
    let (mut n, mut bytes) = (0u64, 0u64);
    for e in central_entries(src)? {
        let Some(rel) = e.name.strip_prefix(prefix).filter(|r| !r.is_empty()) else { continue };
        n += 1;
        if !rel.ends_with('/') && !skip(rel.trim_end_matches('/')) {
            bytes = bytes.saturating_add(e.usize_);
        }
    }
    Ok((n, bytes))
}

/// Wie [`extract_tree_from`]; Einträge, für deren Pfad unter `prefix` `skip` wahr ist, werden übergangen (llama.cpp, #404: die
/// CUDA-Ordner gehören dem Nutzer). Geprüft (sichere Pfade, Doppelte, Sonderdateien) werden auch sie. `max_entries` gilt für die
/// Einträge unter `prefix` (W7: das Full-ZIP hat außerhalb davon zehntausende Dateien des Sprachpakets).
pub fn extract_tree_filtered(src: &dyn Source, prefix: &str, dest: &std::path::Path, max_total: u64, max_entries: u64, skip: &dyn Fn(&str) -> bool) -> Result<usize, String> {
    let entries = central_entries(src)?;
    if entries.iter().filter(|e| e.name.strip_prefix(prefix).is_some_and(|r| !r.is_empty())).count() as u64 > max_entries {
        return Err("zip: too many entries".into());
    }
    let mut seen = std::collections::HashSet::new();
    let (mut total, mut files) = (0u64, 0usize);
    for CdEntry { name, made_by, flags, method, crc, csize, usize_, ext, local } in entries {
        let name = name.as_str();
        let Some(rel) = name.strip_prefix(prefix) else { continue };
        if rel.is_empty() {
            continue;
        }
        let dir = rel.ends_with('/');
        let rel = rel.trim_end_matches('/');
        if !safe_rel_windows(rel) {
            return Err(format!("zip: unsafe path {name:?}"));
        }
        let unix = made_by >> 8 == 3;
        let kind = if unix { (ext >> 16) & 0o170000 } else { 0 };
        if unix && kind != 0 && kind != 0o100000 && kind != 0o040000 {
            return Err(format!("zip: {name}: symlink or special file"));
        }
        // Windows unterscheidet Groß-/Kleinschreibung nicht (auch nicht außerhalb von ASCII)
        if !seen.insert(rel.to_lowercase()) {
            return Err(format!("zip: duplicate {name}"));
        }
        if flags & 1 != 0 {
            return Err("zip: encrypted".into());
        }
        if skip(rel) {
            continue;
        }
        let target = dest.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        if dir || kind == 0o040000 {
            std::fs::create_dir_all(&target).map_err(|e| e.to_string())?;
            continue;
        }
        if usize_ > max_total.saturating_sub(total) {
            return Err("zip: content too large".into());
        }
        // Gepackt kann Deflate etwas größer sein als entpackt, aber nie viel (Schutz vor riesigen Leseaufträgen).
        if csize > usize_ + usize_ / 8 + (64 << 10) {
            return Err("zip: damaged entry size".into());
        }
        let head = src.read_at(local, 30).map_err(|_| "zip: damaged local header")?;
        if u32_at(&head, 0) != Some(0x0403_4b50) {
            return Err("zip: damaged local header".into());
        }
        let start = local + 30 + u16_at(&head, 26).ok_or("zip")? as u64 + u16_at(&head, 28).ok_or("zip")? as u64;
        let data = src.read_at(start, csize as usize)?;
        let bytes = match method {
            0 => data,
            8 => miniz_oxide::inflate::decompress_to_vec_with_limit(&data, (usize_ as usize).max(1)).map_err(|e| format!("zip: deflate {:?}", e.status))?,
            m => return Err(format!("zip: compression method {m}")),
        };
        if bytes.len() as u64 != usize_ || crc32(&bytes) != crc {
            return Err("zip: checksum mismatch".into());
        }
        total += usize_;
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&target, &bytes).map_err(|e| format!("{}: {e}", target.display()))?;
        files += 1;
    }
    Ok(files)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// ZIP64 von Pythons `zipfile` (`force_zip64`) bzw. ein gewöhnliches ZIP: Baum nach Platte, Grenzen und Pfadregeln.
    #[test]
    fn extracts_zip64_trees_to_disk() {
        let d = std::env::temp_dir().join(format!("paneldeck-test-zip64-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let z = make_zip(&[("p-1/langpack/tools/a/tool.json", b"{}", true), ("p-1/langpack/tools/a/a.exe", &[7u8; 5000], true), ("p-1/paneldeck.exe", b"MZ", false)]);
        let out = d.join("out");
        assert_eq!(extract_tree_to(&z, "p-1/langpack/", &out, 1 << 20, 100).unwrap(), 2);
        assert_eq!(std::fs::read(out.join("tools").join("a").join("a.exe")).unwrap().len(), 5000);
        assert!(!out.join("paneldeck.exe").exists());
        assert!(extract_tree_to(&z, "p-1/langpack/", &d.join("o2"), 100, 100).is_err(), "Grenze");
        assert!(extract_tree_to(&z, "p-1/langpack/", &d.join("o3"), 1 << 20, 1).is_err(), "zu viele Einträge");
        let bad = make_zip(&[("p-1/langpack/../evil.exe", b"x", false)]);
        assert!(extract_tree_to(&bad, "p-1/langpack/", &d.join("o4"), 1 << 20, 100).is_err());
        let script = "import zipfile,sys\nz=zipfile.ZipFile(sys.argv[1],'w',zipfile.ZIP_DEFLATED)\nfor i in range(3):\n    with z.open(f'x/langpack/tools/t{i}/f.bin','w',force_zip64=True) as f: f.write(bytes([i])*70000)\nz.close()\n";
        let zp = d.join("z64.zip");
        if std::process::Command::new("python").args(["-I", "-c", script]).arg(&zp).output().map(|o| o.status.success()).unwrap_or(false) {
            let z = std::fs::read(&zp).unwrap();
            assert_eq!(extract_tree_to(&z, "x/langpack/", &d.join("o5"), 1 << 30, 100).unwrap(), 3);
            assert_eq!(std::fs::read(d.join("o5").join("tools").join("t2").join("f.bin")).unwrap(), vec![2u8; 70000]);
            // direkt aus der Datei (das Archiv bleibt auf der Platte)
            let fs = FileSource::new(std::fs::File::open(&zp).unwrap()).unwrap();
            assert_eq!(extract_tree_from(&fs, "x/langpack/", &d.join("o6"), 1 << 30, 100).unwrap(), 3);
            assert_eq!(std::fs::read(d.join("o6").join("tools").join("t0").join("f.bin")).unwrap(), vec![0u8; 70000]);
        }
        // Aus der Datei wie aus dem Puffer, auch mit abgeschnittenem Archiv
        let zf = d.join("plain.zip");
        std::fs::write(&zf, &z).unwrap();
        let fs = FileSource::new(std::fs::File::open(&zf).unwrap()).unwrap();
        assert_eq!(extract_tree_from(&fs, "p-1/langpack/", &d.join("o7"), 1 << 20, 100).unwrap(), 2);
        std::fs::write(&zf, &z[..z.len() / 2]).unwrap();
        let fs = FileSource::new(std::fs::File::open(&zf).unwrap()).unwrap();
        assert!(extract_tree_from(&fs, "p-1/langpack/", &d.join("o8"), 1 << 20, 100).is_err());
        assert!(fs.read_at(fs.len() - 1, 2).is_err(), "über das Ende hinaus");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// H6: Namen, die unter Windows Geräte meinen oder mehrdeutig sind, lehnt das Auspacken ab (das ganze Archiv, nichts halb).
    #[test]
    fn tree_extraction_rejects_windows_unsafe_names() {
        let d = std::env::temp_dir().join(format!("paneldeck-test-zipwin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        for (i, bad) in ["CON", "nul.txt", "tools/aux.json", "Com1", "lpt9.log", "conin$", "x/a.", "x/a ", "b:c", "x/q?.txt", "x/<a>", "x/a\\b", "..", "x//y", "x/\u{1}"].iter().enumerate() {
            let name = format!("p-1/llamacpp/{bad}");
            let z = make_zip(&[("p-1/llamacpp/ok.txt", b"ok", false), (name.as_str(), b"x", false)]);
            assert!(extract_tree_to(&z, "p-1/llamacpp/", &d.join(format!("o{i}")), 1 << 20, 100).is_err(), "{bad:?}");
            assert!(!safe_rel_windows(bad), "{bad:?}");
        }
        for ok in ["cpu/llama-server.exe", "con2", "aux_x/console.txt", "COM10", "x/.hidden", "LICENSES.txt"] {
            assert!(safe_rel_windows(ok), "{ok:?}");
        }
        // Doppelte nur in der Groß-/Kleinschreibung (auch außerhalb von ASCII) gibt es unter Windows nicht
        let z = make_zip(&[("p-1/llamacpp/Ä.txt", b"1", false), ("p-1/llamacpp/ä.txt", b"2", false)]);
        assert!(extract_tree_to(&z, "p-1/llamacpp/", &d.join("dup"), 1 << 20, 100).unwrap_err().contains("duplicate"));
        // Filter: übergangene Einträge werden geprüft, aber nicht geschrieben
        let z = make_zip(&[("p-1/llamacpp/cpu/a.exe", b"MZ", false), ("p-1/llamacpp/cuda12/", b"", false), ("p-1/llamacpp/cuda12/cudart.dll", b"u", false)]);
        let fs: &[u8] = &z;
        assert_eq!(extract_tree_filtered(&fs, "p-1/llamacpp/", &d.join("f"), 1 << 20, 100, &|r| r.starts_with("cuda")).unwrap(), 1);
        assert!(d.join("f").join("cpu").join("a.exe").is_file() && !d.join("f").join("cuda12").exists());
        let bad = make_zip(&[("p-1/llamacpp/cuda12/../../x.dll", b"u", false)]);
        let fs: &[u8] = &bad;
        assert!(extract_tree_filtered(&fs, "p-1/llamacpp/", &d.join("f2"), 1 << 20, 100, &|r| r.starts_with("cuda")).is_err(), "auch übergangene Pfade werden geprüft");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Kleiner ZIP-Schreiber für Tests (gespeichert oder Deflate).
    pub fn make_zip(files: &[(&str, &[u8], bool)]) -> Vec<u8> {
        let v: Vec<(&str, &[u8], bool, Option<u32>)> = files.iter().map(|(n, d, z)| (*n, *d, *z, None)).collect();
        make_zip_unix(&v)
    }

    /// Wie [`make_zip`], mit Unix-Modus (`st_mode`, z. B. `0o100755`) je Eintrag wie von `ditto`/`zip` unter macOS.
    pub fn make_zip_unix(files: &[(&str, &[u8], bool, Option<u32>)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cd = Vec::new();
        for (name, data, deflate, unix_mode) in files {
            let comp = if *deflate { miniz_oxide::deflate::compress_to_vec(data, 6) } else { data.to_vec() };
            let off = out.len() as u32;
            let crc = crc32(data);
            let method: u16 = if *deflate { 8 } else { 0 };
            let mut h = Vec::new();
            h.extend(0x0403_4b50u32.to_le_bytes());
            h.extend(20u16.to_le_bytes());
            h.extend(0u16.to_le_bytes());
            h.extend(method.to_le_bytes());
            h.extend([0u8; 4]);
            h.extend(crc.to_le_bytes());
            h.extend((comp.len() as u32).to_le_bytes());
            h.extend((data.len() as u32).to_le_bytes());
            h.extend((name.len() as u16).to_le_bytes());
            h.extend(3u16.to_le_bytes());
            h.extend(name.as_bytes());
            h.extend([1, 2, 3]); // Extra-Feld
            out.extend(&h);
            out.extend(&comp);
            cd.extend(0x0201_4b50u32.to_le_bytes());
            cd.extend((if unix_mode.is_some() { 0x0314u16 } else { 20u16 }).to_le_bytes());
            cd.extend(20u16.to_le_bytes());
            cd.extend(0u16.to_le_bytes());
            cd.extend(method.to_le_bytes());
            cd.extend([0u8; 4]);
            cd.extend(crc.to_le_bytes());
            cd.extend((comp.len() as u32).to_le_bytes());
            cd.extend((data.len() as u32).to_le_bytes());
            cd.extend((name.len() as u16).to_le_bytes());
            cd.extend(0u16.to_le_bytes());
            cd.extend(0u16.to_le_bytes());
            cd.extend([0u8; 4]);
            cd.extend((unix_mode.unwrap_or(0) << 16).to_le_bytes());
            cd.extend(off.to_le_bytes());
            cd.extend(name.as_bytes());
        }
        let cd_off = out.len() as u32;
        out.extend(&cd);
        out.extend(0x0605_4b50u32.to_le_bytes());
        out.extend([0u8; 4]);
        out.extend((files.len() as u16).to_le_bytes());
        out.extend((files.len() as u16).to_le_bytes());
        out.extend((cd.len() as u32).to_le_bytes());
        out.extend(cd_off.to_le_bytes());
        out.extend(4u16.to_le_bytes());
        out.extend(b"note");
        out
    }

    #[test]
    fn crc_vector() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
        assert_eq!(crc32(b""), 0);
    }

    #[test]
    fn extracts_stored_and_deflate() {
        let exe: Vec<u8> = b"MZ".iter().copied().chain((0..50_000u32).map(|i| (i % 251) as u8)).collect();
        let z = make_zip(&[("paneldeck-2.1.0/LICENSE", b"MIT", false), ("paneldeck-2.1.0/paneldeck.exe", &exe, true), ("paneldeck-2.1.0/README.md", b"readme", false)]);
        assert_eq!(extract(&z, "paneldeck-2.1.0/paneldeck.exe", 1 << 20).unwrap(), exe);
        assert_eq!(extract(&z, "paneldeck-2.1.0/LICENSE", 100).unwrap(), b"MIT");
        assert!(extract(&z, "paneldeck.exe", 1 << 20).is_err(), "nur der exakte Pfad");
        assert!(extract(&z, "paneldeck-2.1.0/paneldeck.exe", 1000).is_err(), "Größenlimit");
    }

    #[test]
    fn extracts_app_bundle_tree() {
        let bin: Vec<u8> = (0..40_000u32).map(|i| (i % 253) as u8).collect();
        let z = make_zip_unix(&[
            ("Paneldeck.app/", b"", false, Some(0o040755)),
            ("Paneldeck.app/Contents/", b"", false, Some(0o040755)),
            ("Paneldeck.app/Contents/Info.plist", b"<plist/>", true, Some(0o100644)),
            ("Paneldeck.app/Contents/MacOS/paneldeck", &bin, true, Some(0o100755)),
            ("__MACOSX/Paneldeck.app/._Info.plist", b"rsrc", false, Some(0o100644)),
            ("Other/readme.txt", b"x", false, None),
        ]);
        let t = extract_tree(&z, "Paneldeck.app/", 1 << 20).unwrap();
        let paths: Vec<&str> = t.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, ["Contents", "Contents/Info.plist", "Contents/MacOS/paneldeck"]);
        assert!(t[0].dir && t[0].mode == 0o755);
        assert_eq!((t[2].mode, t[2].data.len()), (0o755, bin.len()));
        assert_eq!(t[1].mode, 0o644);
        assert!(extract_tree(&z, "Paneldeck.app/", 1000).is_err(), "size limit");
        // without Unix attributes: default modes
        let plain = make_zip(&[("Paneldeck.app/Contents/MacOS/paneldeck", b"bin", false), ("Paneldeck.app/Contents/Info.plist", b"p", false)]);
        let t = extract_tree(&plain, "Paneldeck.app/", 100).unwrap();
        assert_eq!((t[0].mode, t[1].mode), (0o755, 0o644));
        // refused: symlinks, path tricks, duplicates, nothing found
        let link = make_zip_unix(&[("Paneldeck.app/Contents/x", b"/etc/passwd", false, Some(0o120777))]);
        assert!(extract_tree(&link, "Paneldeck.app/", 100).unwrap_err().contains("symlink"));
        for bad in ["Paneldeck.app/../evil", "Paneldeck.app/Contents//x", "Paneldeck.app/a\\b", "Paneldeck.app/./x"] {
            assert!(extract_tree(&make_zip(&[(bad, b"x", false)]), "Paneldeck.app/", 100).is_err(), "{bad}");
        }
        assert!(extract_tree(&make_zip(&[("Paneldeck.app/a", b"x", false), ("Paneldeck.app/a", b"y", false)]), "Paneldeck.app/", 100).is_err());
        assert!(extract_tree(&make_zip(&[("x/a", b"x", false)]), "Paneldeck.app/", 100).is_err());
        assert!(safe_rel("Contents/MacOS/paneldeck") && !safe_rel("/abs") && !safe_rel("a/../b") && !safe_rel(""));
    }

    #[test]
    fn rejects_damage() {
        let z = make_zip(&[("a/paneldeck.exe", b"MZ hello hello hello", false)]);
        let mut bad = z.clone();
        let i = bad.windows(5).position(|w| w == b"MZ he").unwrap();
        bad[i + 3] ^= 0xff; // Datenbyte kippen → CRC passt nicht
        assert_eq!(extract(&bad, "a/paneldeck.exe", 100).unwrap_err(), "zip: checksum mismatch");
        assert!(extract(&z[..z.len() / 2], "a/paneldeck.exe", 100).is_err());
        assert!(extract(b"", "a", 10).is_err());
        assert!(extract(b"PK\x05\x06garbage", "a", 10).is_err());
    }

    /// Ein echtes ZIP von Pythons `zipfile` (wie `tools/package.sh`), wenn verfügbar – sonst übersprungen.
    #[test]
    fn reads_python_zipfile_if_available() {
        let d = std::env::temp_dir().join(format!("paneldeck-test-pyzip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let script = "import zipfile,sys\nz=zipfile.ZipFile(sys.argv[1],'w',zipfile.ZIP_DEFLATED,compresslevel=9)\nz.writestr('paneldeck-1.2.3/paneldeck.exe', b'MZ'+bytes(range(256))*400)\nz.writestr('paneldeck-1.2.3/LICENSE','MIT')\nz.close()\n";
        let zp = d.join("t.zip");
        let ok = std::process::Command::new("python").args(["-I", "-c", script]).arg(&zp).output().map(|o| o.status.success()).unwrap_or(false);
        if ok {
            let z = std::fs::read(&zp).unwrap();
            let exe = extract(&z, "paneldeck-1.2.3/paneldeck.exe", 1 << 20).unwrap();
            assert_eq!(exe.len(), 2 + 256 * 400);
            assert_eq!(&exe[..2], b"MZ");
        }
        let _ = std::fs::remove_dir_all(&d);
    }
}
