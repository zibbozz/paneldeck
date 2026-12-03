//! `file:`-Adressen ↔ Pfade (streng: nur `file:` ohne Host, Prozent-Kodierung genau geprüft) und Bereinigen von Pfaden.

use std::path::{Component, Path, PathBuf};

/// Pfad → `file:///C:/a%20b`.
pub fn path_to_uri(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    let mut out = String::from("file://");
    if !s.starts_with('/') {
        out.push('/');
    }
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => out.push(b as char),
            b':' if out.len() <= 10 => out.push(':'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// `file:`-Adresse → Pfad; `None` bei anderen Schemata, Host, `?`/`#` oder kaputter Kodierung.
pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    if !rest.starts_with('/') || rest.contains(['?', '#']) {
        return None;
    }
    let mut bytes = Vec::new();
    let b = rest.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let h = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            bytes.push(u8::from_str_radix(h, 16).ok()?);
            i += 3;
        } else {
            bytes.push(b[i]);
            i += 1;
        }
    }
    let s = String::from_utf8(bytes).ok()?;
    if s.contains('\0') {
        return None;
    }
    // `/C:/x` → `C:\x` unter Windows.
    let bs = s.as_bytes();
    if bs.len() >= 3 && bs[0] == b'/' && bs[1].is_ascii_alphabetic() && bs[2] == b':' {
        return Some(PathBuf::from(s[1..].replace('/', "\\")));
    }
    if cfg!(windows) {
        return None;
    }
    Some(PathBuf::from(s))
}

/// `.` und `..` lexikalisch auflösen (nie über die Wurzel hinaus).
pub fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if !matches!(out.components().next_back(), Some(Component::RootDir | Component::Prefix(_)) | None) {
                    out.pop();
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_strict_decoding() {
        let p = PathBuf::from(r"C:\Pro jekt\ä.bat");
        let u = path_to_uri(&p);
        assert_eq!(u, "file:///C:/Pro%20jekt/%C3%A4.bat");
        assert_eq!(uri_to_path(&u), Some(p));
        assert_eq!(uri_to_path("file://host/C:/x"), None);
        assert_eq!(uri_to_path("http:///C:/x"), None);
        assert_eq!(uri_to_path("file:///C:/x%2"), None);
        assert_eq!(uri_to_path("file:///C:/x?y"), None);
        assert_eq!(uri_to_path("file:///C:/x%00"), None);
    }
}
