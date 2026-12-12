//! Registrierung des Sparse-Pakets für das erste Windows-11-Menü (#525, nur Windows, nur auf Klick des Nutzers).
//!
//! Ablauf ([`register`]), alles ohne Kosten und ohne Download:
//! 1. Das unsignierte Paket `paneldeck-shell.msix` aus dem Programmordner in den Datenordner (`shell\`) kopieren.
//! 2. Einen RSA-Schlüssel **auf diesem Rechner** erzeugen (CNG, Benutzer), damit ein selbst ausgestelltes Zertifikat
//!    `CN=Paneldeck Local Shell` (nur Codesignatur) anlegen und das Paket signieren (`SignerSignEx2`, AppX-SIP).
//! 3. Den privaten Schlüssel **sofort löschen** (auch bei Fehlern, [`Key`]); danach kann niemand mehr etwas mit diesem
//!    Zertifikat signieren.
//! 4. Nur das öffentliche Zertifikat unter `CurrentUser\TrustedPeople` eintragen (ältere eigene ersetzen) und als `.cer`
//!    neben das Paket legen.
//! 5. `Add-AppxPackage -Path … -ExternalLocation <Programmordner>` (PowerShell, nur für diesen Benutzer).
//!    Lehnt Windows das Zertifikat ab (`0x800B01xx`), wird es nach einer Rückfrage von Windows (UAC) mit
//!    `certutil -addstore TrustedPeople` unter `LocalMachine` eingetragen und die Registrierung wiederholt
//!    (`certutil.exe` absolut aus System32, die `.cer` direkt davor neu geschrieben, geprüft und gesperrt, danach wird
//!    geprüft, dass genau dieses Zertifikat eingetragen ist).
//!
//! Nicht in den Tests ausgeführt (würde das System verändern); die reinen Teile (Befehle, DER, Fehlerklassen) stehen
//! in [`super::win11`] und sind dort getestet.

use super::win11::{self, CERT_CN, PACKAGE_FILE};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use windows_sys::Win32::Foundation::{GetLastError, SYSTEMTIME};
use windows_sys::Win32::Security::Cryptography::*;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn hr(code: i32) -> String {
    format!("0x{:08X}", code as u32)
}

/// Privater Schlüssel (CNG, Benutzer): wird beim Verlassen des Gültigkeitsbereichs gelöscht – auch bei Fehlern.
struct Key {
    prov: NCRYPT_PROV_HANDLE,
    key: NCRYPT_KEY_HANDLE,
    name: Vec<u16>,
}

impl Key {
    fn create() -> Result<Key, String> {
        let mut rnd = [0u8; 8];
        getrandom::fill(&mut rnd).map_err(|e| e.to_string())?;
        let name = wide(&format!("Paneldeck-Shell-{}", rnd.iter().map(|b| format!("{b:02x}")).collect::<String>()));
        let mut k = Key { prov: 0, key: 0, name };
        // SAFETY: Ausgabezeiger auf eigene Felder; Zeichenketten nullterminiert und bis zum Ende des Aufrufs gültig.
        unsafe {
            let r = NCryptOpenStorageProvider(&mut k.prov, MS_KEY_STORAGE_PROVIDER, 0);
            if r != 0 {
                return Err(format!("NCryptOpenStorageProvider {}", hr(r)));
            }
            let r = NCryptCreatePersistedKey(k.prov, &mut k.key, BCRYPT_RSA_ALGORITHM, k.name.as_ptr(), 0, 0);
            if r != 0 {
                k.key = 0;
                return Err(format!("NCryptCreatePersistedKey {}", hr(r)));
            }
            let bits: u32 = 2048;
            let r = NCryptSetProperty(k.key, NCRYPT_LENGTH_PROPERTY, (&bits as *const u32).cast(), 4, 0);
            if r != 0 {
                return Err(format!("NCryptSetProperty {}", hr(r)));
            }
            let r = NCryptFinalizeKey(k.key, NCRYPT_SILENT_FLAG);
            if r != 0 {
                return Err(format!("NCryptFinalizeKey {}", hr(r)));
            }
        }
        Ok(k)
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: Griffe stammen aus `create`; NCryptDeleteKey gibt den Schlüsselgriff mit frei.
        unsafe {
            if self.key != 0 {
                let _ = NCryptDeleteKey(self.key, NCRYPT_SILENT_FLAG);
            }
            if self.prov != 0 {
                let _ = NCryptFreeObject(self.prov);
            }
        }
    }
}

/// Zertifikatskontext (wird freigegeben).
struct Cert(*const CERT_CONTEXT);

impl Drop for Cert {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Kontext aus CertCreateSelfSignCertificate/CertCreateCertificateContext.
            unsafe {
                CertFreeCertificateContext(self.0);
            }
        }
    }
}

impl Cert {
    fn der(&self) -> Vec<u8> {
        // SAFETY: gültiger Kontext; pbCertEncoded hat cbCertEncoded Bytes.
        unsafe {
            let c = &*self.0;
            std::slice::from_raw_parts(c.pbCertEncoded, c.cbCertEncoded as usize).to_vec()
        }
    }
}

fn year_shifted(t: &SYSTEMTIME, years: i32) -> SYSTEMTIME {
    let mut out = *t;
    out.wYear = (t.wYear as i32 + years) as u16;
    if out.wMonth == 2 && out.wDay == 29 {
        out.wDay = 28;
    }
    out
}

/// Selbst ausgestelltes Codesignatur-Zertifikat für `key` (gültig ab gestern, 20 Jahre).
fn self_signed(key: &Key) -> Result<Cert, String> {
    let mut subject = win11::subject_der();
    let mut eku = win11::eku_code_signing_der();
    let mut usage = win11::key_usage_der();
    let mut basic = win11::basic_constraints_der();
    let ext = |oid: &'static [u8], critical: bool, v: &mut Vec<u8>| CERT_EXTENSION {
        pszObjId: oid.as_ptr() as *mut u8,
        fCritical: critical as i32,
        Value: CRYPT_INTEGER_BLOB { cbData: v.len() as u32, pbData: v.as_mut_ptr() },
    };
    let mut exts = [ext(b"2.5.29.37\0", false, &mut eku), ext(b"2.5.29.15\0", true, &mut usage), ext(b"2.5.29.19\0", true, &mut basic)];
    let extensions = CERT_EXTENSIONS { cExtension: exts.len() as u32, rgExtension: exts.as_mut_ptr() };
    let blob = CRYPT_INTEGER_BLOB { cbData: subject.len() as u32, pbData: subject.as_mut_ptr() };
    let alg = CRYPT_ALGORITHM_IDENTIFIER { pszObjId: b"1.2.840.113549.1.1.11\0".as_ptr() as *mut u8, Parameters: CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() } };
    let mut name = key.name.clone();
    let mut prov_name = wide("Microsoft Software Key Storage Provider");
    let prov = CRYPT_KEY_PROV_INFO {
        pwszContainerName: name.as_mut_ptr(),
        pwszProvName: prov_name.as_mut_ptr(),
        dwProvType: 0,
        dwFlags: 0,
        cProvParam: 0,
        rgProvParam: std::ptr::null_mut(),
        dwKeySpec: 0,
    };
    // SAFETY: alle Zeiger zeigen auf lokale Daten, die den Aufruf überleben.
    unsafe {
        let mut now: SYSTEMTIME = std::mem::zeroed();
        windows_sys::Win32::System::SystemInformation::GetSystemTime(&mut now);
        let start = year_shifted(&now, -1);
        let end = year_shifted(&now, 20);
        let c = CertCreateSelfSignCertificate(key.key, &blob, 0, &prov, &alg, &start, &end, &extensions);
        if c.is_null() {
            return Err(format!("CertCreateSelfSignCertificate {}", GetLastError()));
        }
        let cert = Cert(c);
        // Schlüssel ausdrücklich an das Zertifikat binden (für SignerSignEx2).
        if CertSetCertificateContextProperty(c, CERT_KEY_PROV_INFO_PROP_ID, 0, (&prov as *const CRYPT_KEY_PROV_INFO).cast()) == 0 {
            return Err(format!("CertSetCertificateContextProperty {}", GetLastError()));
        }
        Ok(cert)
    }
}

// ------------------------------------------------------------------------------------------------- SignerSignEx2

#[repr(C)]
struct SignerFileInfo {
    cb_size: u32,
    file_name: *const u16,
    file: *mut c_void,
}

#[repr(C)]
struct SignerSubjectInfo {
    cb_size: u32,
    index: *mut u32,
    choice: u32,
    file: *const SignerFileInfo,
}

#[repr(C)]
struct SignerCertStoreInfo {
    cb_size: u32,
    signing_cert: *const CERT_CONTEXT,
    policy: u32,
    store: HCERTSTORE,
}

#[repr(C)]
struct SignerCert {
    cb_size: u32,
    choice: u32,
    store_info: *const SignerCertStoreInfo,
    hwnd: *mut c_void,
}

#[repr(C)]
struct SignerSignatureInfo {
    cb_size: u32,
    alg_hash: u32,
    attr_choice: u32,
    attr: *const c_void,
    authenticated: *const c_void,
    unauthenticated: *const c_void,
}

#[repr(C)]
struct SignerSignEx2Params {
    flags: u32,
    subject: *const SignerSubjectInfo,
    cert: *const SignerCert,
    signature: *const SignerSignatureInfo,
    provider: *const c_void,
    timestamp_flags: u32,
    timestamp_alg: *const u8,
    timestamp_url: *const u16,
    crypt_attrs: *const c_void,
    sip_data: *mut c_void,
    signer_context: *mut *mut c_void,
    crypto_policy: *const c_void,
    reserved: *mut c_void,
}

#[repr(C)]
struct AppxSipClientData {
    params: *mut SignerSignEx2Params,
    appx_sip_state: *mut c_void,
}

type SignerSignEx2Fn = unsafe extern "system" fn(
    u32,
    *const SignerSubjectInfo,
    *const SignerCert,
    *const SignerSignatureInfo,
    *const c_void,
    u32,
    *const u8,
    *const u16,
    *const c_void,
    *mut c_void,
    *mut *mut c_void,
    *const c_void,
    *mut c_void,
) -> i32;
type SignerFreeSignerContextFn = unsafe extern "system" fn(*mut c_void) -> i32;

const SIGNER_SUBJECT_FILE: u32 = 1;
const SIGNER_CERT_STORE: u32 = 2;
const SIGNER_CERT_POLICY_CHAIN: u32 = 2;
const SIGNER_NO_ATTR: u32 = 0;
const CALG_SHA_256: u32 = 0x0000_800c;

/// Paket mit `cert` signieren (SHA-256, ohne Zeitstempel – kein Netz). Wie im Beispiel von Microsoft
/// „Sign an app package using SignerSignEx2“: AppX braucht `APPX_SIP_CLIENT_DATA`.
fn sign(file: &Path, cert: &Cert) -> Result<(), String> {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    let path = wide(&file.to_string_lossy());
    // SAFETY: mssign32.dll ist Teil von Windows; die Funktionszeiger haben die dokumentierten Signaturen. Alle
    // Strukturen leben bis nach dem Aufruf; der AppX-SIP-Zustand und der Signaturkontext werden freigegeben.
    unsafe {
        let lib = LoadLibraryW(wide("mssign32.dll").as_ptr());
        if lib.is_null() {
            return Err("mssign32.dll".into());
        }
        let Some(sign_ex2) = GetProcAddress(lib, b"SignerSignEx2\0".as_ptr()) else { return Err("SignerSignEx2".into()) };
        let sign_ex2: SignerSignEx2Fn = std::mem::transmute(sign_ex2);
        let free_ctx: Option<SignerFreeSignerContextFn> = GetProcAddress(lib, b"SignerFreeSignerContext\0".as_ptr()).map(|f| std::mem::transmute(f));
        let store = CertOpenStore(CERT_STORE_PROV_MEMORY, 0, 0, 0, std::ptr::null());
        if store.is_null() {
            return Err(format!("CertOpenStore {}", GetLastError()));
        }
        let mut index = 0u32;
        let file_info = SignerFileInfo { cb_size: size_of::<SignerFileInfo>() as u32, file_name: path.as_ptr(), file: std::ptr::null_mut() };
        let subject = SignerSubjectInfo { cb_size: size_of::<SignerSubjectInfo>() as u32, index: &mut index, choice: SIGNER_SUBJECT_FILE, file: &file_info };
        let store_info = SignerCertStoreInfo { cb_size: size_of::<SignerCertStoreInfo>() as u32, signing_cert: cert.0, policy: SIGNER_CERT_POLICY_CHAIN, store };
        let signer_cert = SignerCert { cb_size: size_of::<SignerCert>() as u32, choice: SIGNER_CERT_STORE, store_info: &store_info, hwnd: std::ptr::null_mut() };
        let sig = SignerSignatureInfo {
            cb_size: size_of::<SignerSignatureInfo>() as u32,
            alg_hash: CALG_SHA_256,
            attr_choice: SIGNER_NO_ATTR,
            attr: std::ptr::null(),
            authenticated: std::ptr::null(),
            unauthenticated: std::ptr::null(),
        };
        let mut ctx: *mut c_void = std::ptr::null_mut();
        let mut params = SignerSignEx2Params {
            flags: 0,
            subject: &subject,
            cert: &signer_cert,
            signature: &sig,
            provider: std::ptr::null(),
            timestamp_flags: 0,
            timestamp_alg: std::ptr::null(),
            timestamp_url: std::ptr::null(),
            crypt_attrs: std::ptr::null(),
            sip_data: std::ptr::null_mut(),
            signer_context: &mut ctx,
            crypto_policy: std::ptr::null(),
            reserved: std::ptr::null_mut(),
        };
        let mut sip = AppxSipClientData { params: &mut params, appx_sip_state: std::ptr::null_mut() };
        params.sip_data = (&mut sip as *mut AppxSipClientData).cast();
        let r = sign_ex2(
            params.flags,
            params.subject,
            params.cert,
            params.signature,
            params.provider,
            params.timestamp_flags,
            params.timestamp_alg,
            params.timestamp_url,
            params.crypt_attrs,
            params.sip_data,
            params.signer_context,
            params.crypto_policy,
            params.reserved,
        );
        if !sip.appx_sip_state.is_null() {
            // IUnknown::Release (dritter Eintrag der vtable).
            let vtbl = *(sip.appx_sip_state as *const *const usize);
            let release: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(*vtbl.add(2));
            release(sip.appx_sip_state);
        }
        if !ctx.is_null()
            && let Some(f) = free_ctx
        {
            f(ctx);
        }
        CertCloseStore(store, 0);
        if r != 0 {
            return Err(format!("SignerSignEx2 {}", hr(r)));
        }
    }
    Ok(())
}

// ------------------------------------------------------------------------------------------------- Zertifikatsspeicher

/// `CurrentUser\TrustedPeople`: eigene ältere Zertifikate entfernen und (wenn `der` gesetzt) das neue eintragen.
fn trust_user(der: Option<&[u8]>) -> Result<(), String> {
    let name = wide("TrustedPeople");
    let cn = wide(CERT_CN);
    // SAFETY: Speicher wird geöffnet und geschlossen; gefundene Kontexte werden für das Löschen dupliziert
    // (CertDeleteCertificateFromStore gibt den übergebenen Kontext frei, die Suche läuft mit dem Original weiter).
    unsafe {
        let store = CertOpenStore(CERT_STORE_PROV_SYSTEM_W, 0, 0, CERT_SYSTEM_STORE_CURRENT_USER, name.as_ptr().cast());
        if store.is_null() {
            return Err(format!("CertOpenStore TrustedPeople {}", GetLastError()));
        }
        let mut prev: *const CERT_CONTEXT = std::ptr::null();
        loop {
            let c = CertFindCertificateInStore(store, X509_ASN_ENCODING | PKCS_7_ASN_ENCODING, 0, CERT_FIND_SUBJECT_STR_W, cn.as_ptr().cast(), prev);
            if c.is_null() {
                break;
            }
            // Nur genau unser Name (die Suche findet Teilzeichenketten).
            let mut buf = [0u16; 256];
            let n = windows_sys::Win32::Security::Cryptography::CertGetNameStringW(c, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, std::ptr::null(), buf.as_mut_ptr(), buf.len() as u32);
            let got = String::from_utf16_lossy(&buf[..(n as usize).saturating_sub(1).min(buf.len())]);
            if got == CERT_CN {
                CertDeleteCertificateFromStore(CertDuplicateCertificateContext(c));
            }
            prev = c;
        }
        let mut r = Ok(());
        if let Some(der) = der
            && CertAddEncodedCertificateToStore(store, X509_ASN_ENCODING, der.as_ptr(), der.len() as u32, CERT_STORE_ADD_REPLACE_EXISTING, std::ptr::null_mut()) == 0
        {
            r = Err(format!("CertAddEncodedCertificateToStore {}", GetLastError()));
        }
        CertCloseStore(store, 0);
        r
    }
}

/// Programm im Systemordner (`%SystemRoot%\System32`, über `GetSystemDirectoryW`) – nie über Suchpfad oder aktuellen
/// Ordner (Security-Review 3.11.0, N2).
fn system32(name: &str) -> Result<PathBuf, String> {
    let mut buf = [0u16; 520];
    // SAFETY: Puffer mit der angegebenen Länge; die Funktion schreibt höchstens so viele Zeichen.
    let n = unsafe { windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if n == 0 || n >= buf.len() {
        return Err(format!("GetSystemDirectoryW {}", unsafe { GetLastError() }));
    }
    Ok(PathBuf::from(String::from_utf16_lossy(&buf[..n])).join(name))
}

/// `.cer` für certutil unmittelbar vor dem Aufruf neu schreiben, dann nur lesend und ohne Schreib-/Lösch-Freigabe
/// öffnen und den Inhalt mit `der` vergleichen (Security-Review 3.11.0, N2). Solange der zurückgegebene Griff lebt,
/// kann kein anderer Prozess die Datei ändern, ersetzen, umbenennen oder löschen – zwischen Prüfung und UAC-Abfrage
/// lässt sich also kein fremdes Zertifikat unterschieben.
fn pin_cer(path: &Path, der: &[u8]) -> Result<std::fs::File, String> {
    use std::io::Write;
    let _ = std::fs::remove_file(path);
    // `create_new`: folgt keiner Verknüpfung, die inzwischen dort liegt.
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    f.write_all(der).and_then(|()| f.sync_all()).map_err(|e| format!("{}: {e}", path.display()))?;
    drop(f);
    open_pinned(path, der)
}

/// `path` nur lesend öffnen (andere dürfen nur lesen) und prüfen, dass genau `der` darin steht.
fn open_pinned(path: &Path, der: &[u8]) -> Result<std::fs::File, String> {
    use std::io::Read;
    use std::os::windows::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ)
        .open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let mut got = Vec::new();
    f.read_to_end(&mut got).map_err(|e| format!("{}: {e}", path.display()))?;
    if got != der {
        return Err(format!("{}: {}", path.display(), crate::state::t("Zertifikatsdatei wurde verändert – abgebrochen", "certificate file was changed – aborted")));
    }
    Ok(f)
}

/// Steht genau dieses Zertifikat (`der`) unter `LocalMachine\TrustedPeople`? (Nur lesen, ohne Administratorrechte.)
fn machine_trusts(der: &[u8]) -> Result<bool, String> {
    let name = wide("TrustedPeople");
    // SAFETY: Speicher nur lesend geöffnet und geschlossen; beide Kontexte werden freigegeben.
    unsafe {
        let store = CertOpenStore(CERT_STORE_PROV_SYSTEM_W, 0, 0, CERT_SYSTEM_STORE_LOCAL_MACHINE | CERT_STORE_READONLY_FLAG, name.as_ptr().cast());
        if store.is_null() {
            return Err(format!("CertOpenStore LocalMachine\\TrustedPeople {}", GetLastError()));
        }
        let want = CertCreateCertificateContext(X509_ASN_ENCODING, der.as_ptr(), der.len() as u32);
        if want.is_null() {
            CertCloseStore(store, 0);
            return Err(format!("CertCreateCertificateContext {}", GetLastError()));
        }
        let found = CertFindCertificateInStore(store, X509_ASN_ENCODING, 0, CERT_FIND_EXISTING, want.cast(), std::ptr::null());
        let ok = !found.is_null();
        if ok {
            CertFreeCertificateContext(found);
        }
        CertFreeCertificateContext(want);
        CertCloseStore(store, 0);
        Ok(ok)
    }
}

/// `certutil -addstore TrustedPeople <cer>` mit Administratorrechten (UAC-Abfrage von Windows); wartet auf das Ende.
/// `certutil.exe` kommt absolut aus dem Systemordner; die `.cer` wird direkt davor neu geschrieben, geprüft und bis zum
/// Ende gesperrt ([`pin_cer`]); danach muss genau dieses Zertifikat unter `LocalMachine` stehen (Security-Review N2).
fn trust_machine(cer: &Path, der: &[u8]) -> Result<(), String> {
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject};
    use windows_sys::Win32::UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
    let certutil = system32("certutil.exe")?;
    let pinned = pin_cer(cer, der)?;
    let verb = wide("runas");
    let file = wide(&certutil.to_string_lossy());
    let params = wide(&format!("-addstore TrustedPeople \"{}\"", cer.to_string_lossy()));
    // SAFETY: Struktur vollständig initialisiert; der Prozessgriff wird geschlossen.
    unsafe {
        let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
        info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOCLOSEPROCESS;
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        info.lpParameters = params.as_ptr();
        info.nShow = 0;
        if ShellExecuteExW(&mut info) == 0 || info.hProcess.is_null() {
            return Err(format!("certutil (UAC) {}", GetLastError()));
        }
        WaitForSingleObject(info.hProcess, INFINITE);
        let mut code = 1u32;
        GetExitCodeProcess(info.hProcess, &mut code);
        windows_sys::Win32::Foundation::CloseHandle(info.hProcess);
        if code != 0 {
            return Err(format!("certutil -addstore TrustedPeople: {code}"));
        }
    }
    drop(pinned);
    // Fingerabdruck danach prüfen: genau unser Zertifikat muss eingetragen sein.
    if !machine_trusts(der)? {
        return Err(crate::state::t("certutil: das Zertifikat steht danach nicht unter LocalMachine\\TrustedPeople", "certutil: the certificate is not in LocalMachine\\TrustedPeople afterwards").to_string());
    }
    Ok(())
}

/// PowerShell ohne Fenster (absolut aus dem Systemordner); Fehlertext bei Misserfolg.
fn powershell(script: &str) -> Result<(), String> {
    let mut cmd = std::process::Command::new(system32(r"WindowsPowerShell\v1.0\powershell.exe")?);
    cmd.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", script]);
    crate::platform::process::hide_window(&mut cmd);
    let out = cmd.output().map_err(|e| format!("powershell: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    let err = String::from_utf8_lossy(&out.stderr);
    let err = err.lines().map(str::trim).filter(|l| !l.is_empty()).take(6).collect::<Vec<_>>().join(" ");
    Err(if err.is_empty() { format!("PowerShell: {}", out.status) } else { err })
}

/// Arbeitsordner im Datenordner.
fn work_dir(data: &Path) -> PathBuf {
    data.join("shell")
}

/// Paket signieren und für den angemeldeten Benutzer registrieren. Ergebnis: registrierte Paketversion.
/// `machine_trust`: darf bei abgelehntem Zertifikat die UAC-Abfrage für `LocalMachine\TrustedPeople` kommen?
pub fn register(exe: &Path, data: &Path, machine_trust: bool) -> Result<String, String> {
    let dir = exe.parent().ok_or("exe")?;
    let src = dir.join(PACKAGE_FILE);
    if !src.is_file() || !dir.join(win11::DLL).is_file() {
        return Err(format!("{} / {} fehlt im Programmordner", PACKAGE_FILE, win11::DLL));
    }
    let work = work_dir(data);
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let msix = work.join(PACKAGE_FILE);
    let cer = work.join("paneldeck-shell.cer");
    std::fs::copy(&src, &msix).map_err(|e| format!("{}: {e}", msix.display()))?;
    let der = {
        let key = Key::create()?;
        let cert = self_signed(&key)?;
        sign(&msix, &cert)?;
        cert.der()
        // `key` wird hier gelöscht (Drop), `cert` freigegeben.
    };
    std::fs::write(&cer, &der).map_err(|e| e.to_string())?;
    trust_user(Some(&der))?;
    // Eine ältere Registrierung (anderes Zertifikat) muss vorher weg.
    let _ = powershell(&win11::remove_command());
    let add = win11::add_command(&msix, dir);
    let r = match powershell(&add) {
        Err(e) if machine_trust && win11::needs_machine_trust(&e) => {
            trust_machine(&cer, &der)?;
            powershell(&add)
        }
        r => r,
    };
    let _ = std::fs::remove_file(&msix);
    r?;
    Ok(win11::registered_in(&crate::platform::registry::System).unwrap_or_else(|| win11::package_version(env!("CARGO_PKG_VERSION"))))
}

/// Registrierung und eigene Zertifikate (`CurrentUser`) entfernen. Ein Zertifikat unter `LocalMachine` bleibt (dafür
/// bräuchte es Administratorrechte); ohne privaten Schlüssel kann damit niemand etwas signieren.
/// `data = None` (Deinstallation): den Arbeitsordner nicht anfassen.
pub fn unregister(data: Option<&Path>) -> Result<(), String> {
    let r = powershell(&win11::remove_command());
    let _ = trust_user(None);
    if let Some(d) = data {
        let _ = std::fs::remove_dir_all(work_dir(d));
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Security-Review 3.11.0, N2: certutil (und PowerShell) kommen absolut aus dem Systemordner.
    #[test]
    fn system_programs_are_absolute() {
        let c = system32("certutil.exe").unwrap();
        assert!(c.is_absolute(), "{}", c.display());
        assert!(c.to_string_lossy().to_ascii_lowercase().ends_with(r"\system32\certutil.exe"), "{}", c.display());
        assert!(c.is_file(), "{}", c.display());
        assert!(system32(r"WindowsPowerShell\v1.0\powershell.exe").unwrap().is_file());
    }

    /// Security-Review 3.11.0, N2: Die `.cer` wird neu geschrieben und geprüft; solange sie gesperrt ist, kann sie niemand
    /// austauschen, und eine veränderte Datei wird abgelehnt.
    #[test]
    fn certificate_file_is_pinned() {
        let dir = std::env::temp_dir().join(format!("pd-cer-{}-{}", std::process::id(), random_suffix()));
        std::fs::create_dir_all(&dir).unwrap();
        let cer = dir.join("paneldeck-shell.cer");
        // eine alte (fremde) Datei an dieser Stelle wird ersetzt
        std::fs::write(&cer, b"old").unwrap();
        let der = b"\x30\x03\x02\x01\x01".to_vec();
        let pinned = pin_cer(&cer, &der).unwrap();
        assert_eq!(std::fs::read(&cer).unwrap(), der, "andere dürfen lesen (certutil)");
        assert!(std::fs::write(&cer, b"evil").is_err(), "kein Schreiben, solange gesperrt");
        assert!(std::fs::remove_file(&cer).is_err(), "kein Löschen, solange gesperrt");
        assert!(std::fs::rename(&cer, dir.join("x.cer")).is_err(), "kein Umbenennen, solange gesperrt");
        assert!(std::fs::rename(&dir, dir.with_extension("moved")).is_err(), "Ordner nicht austauschbar, solange gesperrt");
        drop(pinned);
        // nach dem Schreiben ausgetauscht → abgelehnt
        std::fs::write(&cer, b"evil").unwrap();
        assert!(open_pinned(&cer, &der).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn random_suffix() -> String {
        let mut b = [0u8; 4];
        getrandom::fill(&mut b).unwrap();
        b.iter().map(|x| format!("{x:02x}")).collect()
    }
}
