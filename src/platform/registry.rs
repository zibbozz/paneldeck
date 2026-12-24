//! Per-user settings store of the system, written without administrator rights: on Windows the registry under HKCU
//! (Unicode API). Used for autostart and the Explorer context menu (`crate::integration`) and for the install location
//! of the NSIS installer (`app::update::install`). Other platforms: nothing is stored, reads find nothing, writes report
//! "not supported" (autostart via XDG `.desktop`/LaunchAgent follows in #149/#150).

/// Ein Schreibschritt unter HKCU.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegOp {
    /// Zeichenkette (`REG_SZ`) setzen; `name = None` ist der Standardwert. Der Schlüssel wird bei Bedarf angelegt.
    SetStr { key: String, name: Option<String>, value: String },
    /// Einen Wert löschen (fehlt er, ist das kein Fehler).
    DeleteValue { key: String, name: String },
    /// Einen Schlüssel samt Unterschlüsseln löschen (fehlt er, ist das kein Fehler).
    DeleteTree { key: String },
}

#[cfg(windows)]
pub use win::{apply, exists, get_str, get_str_machine, install_location, subkeys, values};

/// Lesen und Schreiben unter HKCU hinter einer Schnittstelle (#525): Pläne und Übernahmen werden gegen die echte
/// Registry ([`System`]) oder in den Tests gegen eine Attrappe im Speicher ([`Mem`]) ausgeführt – die Tests fassen die
/// echte Registry nie an.
pub trait Store {
    /// Zeichenkette lesen (`name = None` = Standardwert); `None`, wenn nicht vorhanden.
    fn get(&self, key: &str, name: Option<&str>) -> Option<String>;
    /// Namen der direkten Unterschlüssel (leer, wenn es den Schlüssel nicht gibt).
    fn subkeys(&self, key: &str) -> Vec<String>;
    /// Gibt es den Schlüssel?
    fn exists(&self, key: &str) -> bool;
    /// Zeichenketten-Werte des Schlüssels (Name, Inhalt; der Standardwert hat einen leeren Namen).
    fn values(&self, key: &str) -> Vec<(String, String)>;
    /// Plan ausführen.
    fn apply(&mut self, ops: &[RegOp]) -> Result<(), String>;
}

/// Die echte Registry unter HKCU (außerhalb von Windows: leer, Schreiben „nicht unterstützt“).
pub struct System;

impl Store for System {
    fn get(&self, key: &str, name: Option<&str>) -> Option<String> {
        get_str(key, name)
    }
    fn subkeys(&self, key: &str) -> Vec<String> {
        subkeys(key)
    }
    fn exists(&self, key: &str) -> bool {
        exists(key)
    }
    fn values(&self, key: &str) -> Vec<(String, String)> {
        values(key)
    }
    fn apply(&mut self, ops: &[RegOp]) -> Result<(), String> {
        apply(ops)
    }
}

/// Attrappe im Speicher (Tests): Schlüssel ohne Rücksicht auf Groß-/Kleinschreibung wie die Registry, Werte je
/// Schlüssel (`None` = Standardwert). `RegOp::SetStr` legt fehlende Elternschlüssel an, `DeleteTree` löscht samt
/// Unterschlüsseln.
#[cfg(test)]
#[derive(Default, Debug, Clone)]
pub struct Mem {
    /// Schlüssel (klein geschrieben) → (Schreibweise, Werte).
    pub keys: std::collections::BTreeMap<String, (String, std::collections::BTreeMap<Option<String>, String>)>,
}

#[cfg(test)]
impl Mem {
    fn norm(key: &str) -> String {
        key.trim_matches('\\').to_lowercase()
    }

    fn ensure(&mut self, key: &str) -> &mut std::collections::BTreeMap<Option<String>, String> {
        // Elternschlüssel anlegen (wie RegCreateKeyExW).
        let parts: Vec<&str> = key.trim_matches('\\').split('\\').collect();
        for i in 1..parts.len() {
            let k = parts[..i].join("\\");
            self.keys.entry(Self::norm(&k)).or_insert_with(|| (k.clone(), Default::default()));
        }
        &mut self.keys.entry(Self::norm(key)).or_insert_with(|| (key.trim_matches('\\').to_string(), Default::default())).1
    }

    /// Alle Schlüssel unter `prefix` (einschließlich) in ihrer Schreibweise, sortiert – für Vergleiche in Tests.
    pub fn dump(&self, prefix: &str) -> Vec<(String, Option<String>, String)> {
        let p = Self::norm(prefix);
        let mut out = Vec::new();
        for (k, (orig, vals)) in &self.keys {
            if *k == p || k.starts_with(&format!("{p}\\")) {
                for (n, v) in vals {
                    out.push((orig.clone(), n.clone(), v.clone()));
                }
            }
        }
        out
    }
}

#[cfg(test)]
impl Store for Mem {
    fn get(&self, key: &str, name: Option<&str>) -> Option<String> {
        let vals = &self.keys.get(&Self::norm(key))?.1;
        vals.iter().find(|(n, _)| n.as_deref().map(str::to_lowercase) == name.map(str::to_lowercase)).map(|(_, v)| v.clone())
    }
    fn subkeys(&self, key: &str) -> Vec<String> {
        let p = format!("{}\\", Self::norm(key));
        self.keys.iter().filter(|(k, _)| k.starts_with(&p) && !k[p.len()..].contains('\\')).map(|(_, (orig, _))| orig.rsplit('\\').next().unwrap_or_default().to_string()).collect()
    }
    fn exists(&self, key: &str) -> bool {
        self.keys.contains_key(&Self::norm(key))
    }
    fn values(&self, key: &str) -> Vec<(String, String)> {
        self.keys.get(&Self::norm(key)).map(|(_, v)| v.iter().map(|(n, d)| (n.clone().unwrap_or_default(), d.clone())).collect()).unwrap_or_default()
    }
    fn apply(&mut self, ops: &[RegOp]) -> Result<(), String> {
        for op in ops {
            match op {
                RegOp::SetStr { key, name, value } => {
                    let vals = self.ensure(key);
                    vals.retain(|n, _| n.as_deref().map(str::to_lowercase) != name.as_deref().map(str::to_lowercase));
                    vals.insert(name.clone(), value.clone());
                }
                RegOp::DeleteValue { key, name } => {
                    if let Some((_, vals)) = self.keys.get_mut(&Self::norm(key)) {
                        vals.retain(|n, _| n.as_deref().map(str::to_lowercase) != Some(name.to_lowercase()));
                    }
                }
                RegOp::DeleteTree { key } => {
                    let p = Self::norm(key);
                    self.keys.retain(|k, _| *k != p && !k.starts_with(&format!("{p}\\")));
                }
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
mod win {
    use super::RegOp;
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteKeyValueW, RegDeleteTreeW, RegEnumKeyExW, RegEnumValueW, RegGetValueW, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WRITE,
        REG_EXPAND_SZ, REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_REG_SZ,
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn from_wide(buf: &[u16]) -> String {
        let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end])
    }

    fn err(rc: u32) -> String {
        std::io::Error::from_raw_os_error(rc as i32).to_string()
    }

    /// Zeichenkette unter HKCU lesen (`value = None` = Standardwert); `REG_EXPAND_SZ` kommt erweitert zurück.
    /// `None`, wenn nicht vorhanden. Nur `RRF_RT_REG_SZ`: `RegGetValueW` erweitert `REG_EXPAND_SZ` selbst und meldet
    /// es dann als `REG_SZ`; `RRF_RT_REG_EXPAND_SZ` ohne `RRF_NOEXPAND` wäre `ERROR_INVALID_PARAMETER`.
    pub fn get_str(subkey: &str, value: Option<&str>) -> Option<String> {
        get_str_in(HKEY_CURRENT_USER, subkey, value)
    }

    /// Like [`get_str`], but under HKLM (read only; e.g. the graphics driver version for the llama.cpp crash memory).
    pub fn get_str_machine(subkey: &str, value: Option<&str>) -> Option<String> {
        get_str_in(HKEY_LOCAL_MACHINE, subkey, value)
    }

    fn get_str_in(hive: HKEY, subkey: &str, value: Option<&str>) -> Option<String> {
        let sk = wide(subkey);
        let vn = value.map(wide);
        let vp = vn.as_ref().map_or(std::ptr::null(), |v| v.as_ptr());
        let flags = RRF_RT_REG_SZ;
        for _ in 0..3 {
            let mut size: u32 = 0;
            // SAFETY: gültige, nullterminierte UTF-16-Puffer; dieser Aufruf fragt nur die Größe ab.
            let rc = unsafe { RegGetValueW(hive, sk.as_ptr(), vp, flags, std::ptr::null_mut(), std::ptr::null_mut(), &mut size) };
            if rc != ERROR_SUCCESS {
                return None;
            }
            let mut buf = vec![0u16; (size as usize).div_ceil(2) + 1];
            let mut cb = (buf.len() * 2) as u32;
            // SAFETY: `buf` ist `cb` Bytes groß.
            let rc = unsafe { RegGetValueW(hive, sk.as_ptr(), vp, flags, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut cb) };
            if rc == ERROR_SUCCESS {
                return Some(from_wide(&buf));
            }
            // ERROR_MORE_DATA (Wert dazwischen gewachsen, Erweiterung länger): erneut versuchen
        }
        None
    }

    /// Alle Zeichenketten-Werte eines Schlüssels unter HKCU (Name, Daten; `REG_EXPAND_SZ` unerweitert).
    pub fn values(subkey: &str) -> Vec<(String, String)> {
        let sk = wide(subkey);
        let mut key: HKEY = std::ptr::null_mut();
        // SAFETY: gültiger Schlüsselname; `key` wird nur bei Erfolg benutzt und danach geschlossen.
        if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, sk.as_ptr(), 0, KEY_READ, &mut key) } != ERROR_SUCCESS {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut name = vec![0u16; 16384];
        let mut data = vec![0u16; 32768];
        for i in 0..4096u32 {
            let mut name_len = name.len() as u32;
            let mut data_len = (data.len() * 2) as u32;
            let mut ty: u32 = 0;
            // SAFETY: die Puffergrößen stimmen mit `name_len` (Zeichen) und `data_len` (Bytes) überein.
            let rc = unsafe { RegEnumValueW(key, i, name.as_mut_ptr(), &mut name_len, std::ptr::null(), &mut ty, data.as_mut_ptr().cast(), &mut data_len) };
            if rc == ERROR_NO_MORE_ITEMS {
                break;
            }
            if rc != ERROR_SUCCESS || (ty != REG_SZ && ty != REG_EXPAND_SZ) {
                continue;
            }
            let n = (data_len as usize / 2).min(data.len());
            out.push((String::from_utf16_lossy(&name[..name_len as usize]), from_wide(&data[..n])));
        }
        // SAFETY: `key` wurde oben erfolgreich geöffnet.
        unsafe { RegCloseKey(key) };
        out
    }

    /// Namen der direkten Unterschlüssel eines Schlüssels unter HKCU (leer, wenn es ihn nicht gibt).
    pub fn subkeys(subkey: &str) -> Vec<String> {
        let sk = wide(subkey);
        let mut key: HKEY = std::ptr::null_mut();
        // SAFETY: gültiger Schlüsselname; `key` wird nur bei Erfolg benutzt und danach geschlossen.
        if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, sk.as_ptr(), 0, KEY_READ, &mut key) } != ERROR_SUCCESS {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut name = vec![0u16; 256];
        for i in 0..4096u32 {
            let mut len = name.len() as u32;
            // SAFETY: `name` hat `len` Zeichen; die übrigen Ausgaben werden nicht gebraucht (null).
            let rc = unsafe { RegEnumKeyExW(key, i, name.as_mut_ptr(), &mut len, std::ptr::null(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) };
            if rc == ERROR_NO_MORE_ITEMS {
                break;
            }
            if rc == ERROR_SUCCESS {
                out.push(String::from_utf16_lossy(&name[..len as usize]));
            }
        }
        // SAFETY: `key` wurde oben erfolgreich geöffnet.
        unsafe { RegCloseKey(key) };
        out
    }

    /// Gibt es den Schlüssel unter HKCU?
    pub fn exists(subkey: &str) -> bool {
        let sk = wide(subkey);
        let mut key: HKEY = std::ptr::null_mut();
        // SAFETY: gültiger Schlüsselname; `key` wird nur bei Erfolg benutzt und danach geschlossen.
        if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, sk.as_ptr(), 0, KEY_READ, &mut key) } != ERROR_SUCCESS {
            return false;
        }
        // SAFETY: `key` wurde oben erfolgreich geöffnet.
        unsafe { RegCloseKey(key) };
        true
    }

    fn set_str(subkey: &str, name: Option<&str>, value: &str) -> Result<(), String> {
        let sk = wide(subkey);
        let mut key: HKEY = std::ptr::null_mut();
        // SAFETY: gültiger Schlüsselname; `key` wird nur bei Erfolg benutzt und danach geschlossen.
        let rc = unsafe { RegCreateKeyExW(HKEY_CURRENT_USER, sk.as_ptr(), 0, std::ptr::null(), REG_OPTION_NON_VOLATILE, KEY_WRITE, std::ptr::null(), &mut key, std::ptr::null_mut()) };
        if rc != ERROR_SUCCESS {
            return Err(err(rc));
        }
        let vn = name.map(wide);
        let data = wide(value);
        // SAFETY: `data` ist nullterminiertes UTF-16; die Länge in Bytes schließt die Null ein (wie REG_SZ verlangt).
        let rc = unsafe { RegSetValueExW(key, vn.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()), 0, REG_SZ, data.as_ptr().cast(), (data.len() * 2) as u32) };
        // SAFETY: `key` wurde oben erfolgreich geöffnet.
        unsafe { RegCloseKey(key) };
        if rc == ERROR_SUCCESS { Ok(()) } else { Err(err(rc)) }
    }

    fn ok_or_missing(rc: u32) -> Result<(), String> {
        if rc == ERROR_SUCCESS || rc == ERROR_FILE_NOT_FOUND { Ok(()) } else { Err(err(rc)) }
    }

    pub fn apply(ops: &[RegOp]) -> Result<(), String> {
        for op in ops {
            match op {
                RegOp::SetStr { key, name, value } => set_str(key, name.as_deref(), value)?,
                RegOp::DeleteValue { key, name } => {
                    let (k, n) = (wide(key), wide(name));
                    // SAFETY: gültige, nullterminierte UTF-16-Puffer.
                    ok_or_missing(unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, k.as_ptr(), n.as_ptr()) })?
                }
                RegOp::DeleteTree { key } => {
                    let k = wide(key);
                    // SAFETY: gültiger Schlüsselname; mit Unterschlüssel-Name löscht RegDeleteTreeW auch den Schlüssel selbst.
                    ok_or_missing(unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, k.as_ptr()) })?
                }
            }
        }
        Ok(())
    }

    /// `InstallLocation` aus `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Paneldeck` (vom NSIS-Installer).
    pub fn install_location() -> Option<String> {
        let key: Vec<u16> = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Paneldeck".encode_utf16().chain([0]).collect();
        let val: Vec<u16> = "InstallLocation".encode_utf16().chain([0]).collect();
        let mut buf = vec![0u16; 1024];
        let mut len = (buf.len() * 2) as u32;
        // SAFETY: nullterminierte Namen, Puffer mit `len` Bytes; RRF_RT_REG_SZ liefert eine nullterminierte Zeichenkette.
        let rc = unsafe { RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), val.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), buf.as_mut_ptr() as *mut _, &mut len) };
        if rc != 0 {
            return None;
        }
        let n = (len as usize / 2).min(buf.len());
        let s = String::from_utf16_lossy(&buf[..n]);
        Some(s.trim_end_matches('\0').to_string())
    }
}

#[cfg(not(windows))]
#[cfg_attr(unix, allow(dead_code))] // Linux/macOS: Dateien statt Registry (`platform::desktop`)
pub fn get_str(_subkey: &str, _value: Option<&str>) -> Option<String> {
    None
}

#[cfg(not(windows))]
#[cfg_attr(unix, allow(dead_code))]
pub fn get_str_machine(_subkey: &str, _value: Option<&str>) -> Option<String> {
    None
}

#[cfg(not(windows))]
#[cfg_attr(unix, allow(dead_code))] // Linux/macOS: Dateien statt Registry (`platform::desktop`)
pub fn values(_subkey: &str) -> Vec<(String, String)> {
    Vec::new()
}

#[cfg(not(windows))]
#[cfg_attr(unix, allow(dead_code))] // Linux/macOS: Dateien statt Registry (`platform::desktop`)
pub fn apply(_ops: &[RegOp]) -> Result<(), String> {
    Err(super::unsupported())
}

#[cfg(not(windows))]
#[cfg_attr(unix, allow(dead_code))]
pub fn install_location() -> Option<String> {
    None
}

#[cfg(not(windows))]
#[cfg_attr(unix, allow(dead_code))]
pub fn subkeys(_subkey: &str) -> Vec<String> {
    Vec::new()
}

#[cfg(not(windows))]
#[cfg_attr(unix, allow(dead_code))]
pub fn exists(_subkey: &str) -> bool {
    false
}

#[cfg(test)]
mod tests {
    /// Nur lesend: `HKCU\Environment\TEMP` ist üblicherweise `REG_EXPAND_SZ` – `get_str` muss ihn (erweitert) liefern,
    /// wenn er existiert.
    #[cfg(windows)]
    #[test]
    fn reads_expand_sz() {
        let listed = super::values("Environment").into_iter().find(|(n, _)| n.eq_ignore_ascii_case("TEMP"));
        let got = super::get_str("Environment", Some("TEMP"));
        assert_eq!(listed.is_some(), got.is_some(), "{listed:?} / {got:?}");
        if let Some(g) = got {
            assert!(!g.contains("%USERPROFILE%"), "{g}");
        }
    }

    #[test]
    fn mem_store_behaves_like_the_registry() {
        use super::{Mem, RegOp, Store};
        let mut m = Mem::default();
        m.apply(&[RegOp::SetStr { key: r"Software\Classes\Directory\shell\Paneldeck\command".into(), name: None, value: "x".into() }]).unwrap();
        assert!(m.exists(r"software\classes\directory\shell\paneldeck"), "Elternschlüssel angelegt, Schreibweise egal");
        assert_eq!(m.get(r"Software\Classes\Directory\shell\PANELDECK\command", None).as_deref(), Some("x"));
        assert_eq!(m.subkeys(r"Software\Classes\Directory\shell"), vec!["Paneldeck".to_string()]);
        m.apply(&[RegOp::SetStr { key: r"Software\Classes\Directory\shell\Paneldeck".into(), name: Some("Icon".into()), value: "i".into() }]).unwrap();
        m.apply(&[RegOp::DeleteValue { key: r"Software\Classes\Directory\shell\Paneldeck".into(), name: "icon".into() }]).unwrap();
        assert_eq!(m.get(r"Software\Classes\Directory\shell\Paneldeck", Some("Icon")), None);
        m.apply(&[RegOp::DeleteTree { key: r"Software\Classes\Directory\shell\Paneldeck".into() }]).unwrap();
        assert!(!m.exists(r"Software\Classes\Directory\shell\Paneldeck\command"));
        assert!(m.exists(r"Software\Classes\Directory\shell"), "nur der Baum selbst geht");
    }

    #[test]
    fn nothing_is_read_without_a_store() {
        // Ein Schlüssel, den es nirgends gibt: keine Werte, keine Zeichenkette (auf jedem System).
        assert!(super::values(r"Software\Paneldeck-Test-Does-Not-Exist-7f3a").is_empty());
        assert_eq!(super::get_str(r"Software\Paneldeck-Test-Does-Not-Exist-7f3a", None), None);
    }
}
