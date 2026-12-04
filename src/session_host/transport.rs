//! Kanal zwischen Hub und Sitzungs-Host (#475, Entscheidung 19): nur der eigene Benutzer, kein Netz.
//!
//! * Windows: Named Pipe `\\.\pipe\paneldeck-host-<zufällig>` mit einer DACL nur für die SID des Benutzers,
//!   `PIPE_REJECT_REMOTE_CLIENTS` und `FILE_FLAG_FIRST_PIPE_INSTANCE` (wer den Namen schon belegt, lässt den Host scheitern).
//!   Der Hub verbindet mit `SECURITY_IDENTIFICATION` (der Host kann ihn nicht vertreten) und prüft, dass der Prozess am
//!   anderen Ende demselben Benutzer gehört. Ein-/Ausgabe überlappt, damit Lesen und Schreiben gleichzeitig laufen.
//! * Linux/macOS: Unix-Socket in einem Ordner mit 0700 (`$XDG_RUNTIME_DIR` bzw. Temp-Ordner, `paneldeck-<uid>`), Socket
//!   0600; beide Seiten prüfen die Benutzer-ID der Gegenseite (`SO_PEERCRED` bzw. `getpeereid`).
//!
//! Der Name des Kanals ist zufällig und steht mit dem Token in `host.json` im Datenordner.

use std::io::{Read, Write};

/// Lese- und Schreibhälfte einer Verbindung (jede in ihrem eigenen Thread nutzbar). Das Verwerfen der Schreibhälfte
/// beendet die Verbindung (auch ein Lesen, das gerade in einem anderen Thread wartet).
pub type Halves = (Box<dyn Read + Send>, Box<dyn Write + Send>);

fn random_hex(n: usize) -> std::io::Result<String> {
    let mut b = vec![0u8; n];
    getrandom::fill(&mut b).map_err(|e| std::io::Error::other(e.to_string()))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

#[cfg(windows)]
pub use win::{connect, new_endpoint, Listener};
/// Sicherheitsbeschreibung „nur der eigene Benutzer“ (auch für die benannten Sitzungs-Jobs, #475).
#[cfg(windows)]
pub use win::pipe_sddl as own_only_sddl;

#[cfg(unix)]
pub use unix::{connect, new_endpoint, Listener};

#[cfg(windows)]
mod win {
    use super::Halves;
    use std::io::{Read, Write};
    use std::os::windows::ffi::OsStrExt;
    use std::sync::{Arc, Mutex};
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, LocalFree, ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING, ERROR_NO_DATA, ERROR_PIPE_BUSY,
        ERROR_PIPE_CONNECTED, ERROR_PIPE_NOT_CONNECTED, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Security::Authorization::{ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
    use windows_sys::Win32::Security::{EqualSid, GetTokenInformation, TokenUser, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, ReadFile, WriteFile, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, OPEN_EXISTING, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION,
        SECURITY_SQOS_PRESENT,
    };
    use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeServerProcessId, WaitNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE,
        PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    };
    use windows_sys::Win32::System::Threading::{CreateEventW, GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION};

    /// Eigenes Handle (schließt sich beim Verwerfen).
    struct Owned(HANDLE);
    // SAFETY: Kernel-Handles dürfen von jedem Thread benutzt werden; geschlossen wird nur einmal in `Drop`.
    unsafe impl Send for Owned {}
    unsafe impl Sync for Owned {}
    impl Drop for Owned {
        fn drop(&mut self) {
            // SAFETY: gültiges, nur hier geschlossenes Handle.
            unsafe { CloseHandle(self.0) };
        }
    }

    fn wide(s: &str) -> Vec<u16> {
        std::ffi::OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    fn last_error() -> std::io::Error {
        std::io::Error::last_os_error()
    }

    /// Neuer zufälliger Pipe-Name.
    pub fn new_endpoint() -> std::io::Result<String> {
        Ok(format!(r"\\.\pipe\paneldeck-host-{}", super::random_hex(16)?))
    }

    /// TOKEN_USER eines Prozesses (Puffer, in dem die SID liegt).
    fn token_user(process: HANDLE) -> std::io::Result<Vec<u64>> {
        let mut tok: HANDLE = std::ptr::null_mut();
        // SAFETY: gültiges Prozess-Handle, Ausgabe in `tok`.
        if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut tok) } == 0 {
            return Err(last_error());
        }
        let tok = Owned(tok);
        let mut len = 0u32;
        // SAFETY: Größenabfrage ohne Puffer.
        unsafe { GetTokenInformation(tok.0, TokenUser, std::ptr::null_mut(), 0, &mut len) };
        if len == 0 {
            return Err(last_error());
        }
        // u64-Puffer: ausreichend ausgerichtet für TOKEN_USER.
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        // SAFETY: Puffer mit mindestens `len` Bytes.
        if unsafe { GetTokenInformation(tok.0, TokenUser, buf.as_mut_ptr().cast(), len, &mut len) } == 0 {
            return Err(last_error());
        }
        Ok(buf)
    }

    fn sid_of(buf: &[u64]) -> *mut core::ffi::c_void {
        // SAFETY: `buf` enthält ein TOKEN_USER (von `token_user`).
        unsafe { (*(buf.as_ptr() as *const TOKEN_USER)).User.Sid }
    }

    /// SID des eigenen Benutzers als Text (`S-1-5-21-…`).
    pub fn own_sid_string() -> std::io::Result<String> {
        // SAFETY: Pseudo-Handle des eigenen Prozesses.
        let buf = token_user(unsafe { GetCurrentProcess() })?;
        let mut p: *mut u16 = std::ptr::null_mut();
        // SAFETY: gültige SID; das Ergebnis wird mit LocalFree freigegeben.
        if unsafe { ConvertSidToStringSidW(sid_of(&buf), &mut p) } == 0 {
            return Err(last_error());
        }
        let mut n = 0;
        // SAFETY: nullterminierte Zeichenkette von ConvertSidToStringSidW.
        while unsafe { *p.add(n) } != 0 {
            n += 1;
        }
        // SAFETY: `n` Zeichen ab `p`.
        let s = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(p, n) });
        // SAFETY: von ConvertSidToStringSidW angelegt.
        unsafe { LocalFree(p.cast()) };
        Ok(s)
    }

    /// Sicherheitsbeschreibung der Pipe: nur der eigene Benutzer, geschützt (keine geerbten Einträge).
    pub fn pipe_sddl() -> std::io::Result<String> {
        Ok(format!("D:P(A;;GA;;;{})", own_sid_string()?))
    }

    /// Gehört der Prozess `pid` demselben Benutzer wie dieser?
    fn same_user(pid: u32) -> bool {
        // SAFETY: nur Abfragerechte; Nullhandle = Fehler.
        let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if h.is_null() {
            return false;
        }
        let h = Owned(h);
        // SAFETY: Pseudo-Handle des eigenen Prozesses.
        let (Ok(theirs), Ok(ours)) = (token_user(h.0), token_user(unsafe { GetCurrentProcess() })) else { return false };
        // SAFETY: zwei gültige SIDs.
        unsafe { EqualSid(sid_of(&theirs), sid_of(&ours)) != 0 }
    }

    /// Eine Hälfte einer Verbindung: das gemeinsame Pipe-Handle und ein eigenes Ereignis für überlappte Ein-/Ausgabe.
    struct Half {
        pipe: Arc<Owned>,
        event: Owned,
        /// Schreibhälfte: beim Verwerfen alle wartenden Aufrufe am Handle abbrechen (die Lesehälfte gibt es dann frei).
        cancel_on_drop: bool,
    }

    impl Drop for Half {
        fn drop(&mut self) {
            if self.cancel_on_drop {
                // SAFETY: gültiges Handle; bricht nur wartende Aufrufe ab.
                unsafe { CancelIoEx(self.pipe.0, std::ptr::null()) };
            }
        }
    }

    impl Half {
        fn new(pipe: Arc<Owned>, cancel_on_drop: bool) -> std::io::Result<Half> {
            // SAFETY: unbenanntes Ereignis mit manuellem Zurücksetzen; Nullhandle = Fehler.
            let ev = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
            if ev.is_null() {
                return Err(last_error());
            }
            Ok(Half { pipe, event: Owned(ev), cancel_on_drop })
        }

        /// Überlappten Aufruf starten und auf sein Ende warten. `None` = Pipe geschlossen.
        fn run(&self, op: impl FnOnce(HANDLE, *mut OVERLAPPED) -> i32) -> std::io::Result<Option<usize>> {
            // SAFETY: OVERLAPPED ist ein reines Datenobjekt; null ist ein gültiger Anfangszustand.
            let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
            ov.hEvent = self.event.0;
            let h = self.pipe.0;
            if op(h, &mut ov) == 0 {
                // SAFETY: einfacher Abruf des letzten Fehlers.
                let e = unsafe { GetLastError() };
                if e != ERROR_IO_PENDING {
                    return closed_or(e);
                }
            }
            let mut n = 0u32;
            // SAFETY: `ov` lebt bis zum Ende des Aufrufs (wir warten hier darauf).
            if unsafe { GetOverlappedResult(h, &ov, &mut n, 1) } == 0 {
                // SAFETY: einfacher Abruf des letzten Fehlers.
                return closed_or(unsafe { GetLastError() });
            }
            Ok(Some(n as usize))
        }
    }

    impl Half {
        /// Überlapptes ConnectNamedPipe. War der Hub schneller (`ERROR_PIPE_CONNECTED`), ist keine E/A unterwegs und
        /// es darf nicht gewartet werden: das Ereignis würde nie gesetzt.
        fn connect(&self) -> std::io::Result<()> {
            // SAFETY: OVERLAPPED ist ein reines Datenobjekt; null ist ein gültiger Anfangszustand.
            let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
            ov.hEvent = self.event.0;
            let h = self.pipe.0;
            // SAFETY: gültige Pipe; `ov` lebt, bis unten auf das Ende gewartet wurde.
            if unsafe { ConnectNamedPipe(h, &mut ov) } != 0 {
                return Ok(());
            }
            // SAFETY: einfacher Abruf des letzten Fehlers.
            match unsafe { GetLastError() } {
                ERROR_PIPE_CONNECTED => Ok(()),
                ERROR_IO_PENDING => {
                    let mut n = 0u32;
                    // SAFETY: `ov` lebt bis zum Ende des Aufrufs (wir warten hier darauf).
                    if unsafe { GetOverlappedResult(h, &ov, &mut n, 1) } == 0 {
                        // SAFETY: einfacher Abruf des letzten Fehlers.
                        return Err(std::io::Error::from_raw_os_error(unsafe { GetLastError() } as i32));
                    }
                    Ok(())
                }
                e => Err(std::io::Error::from_raw_os_error(e as i32)),
            }
        }
    }

    fn closed_or(e: u32) -> std::io::Result<Option<usize>> {
        if matches!(e, ERROR_BROKEN_PIPE | ERROR_PIPE_NOT_CONNECTED | ERROR_NO_DATA) {
            Ok(None)
        } else {
            Err(std::io::Error::from_raw_os_error(e as i32))
        }
    }

    impl Read for Half {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let len = buf.len().min(u32::MAX as usize) as u32;
            let p = buf.as_mut_ptr();
            // SAFETY: `buf` lebt, bis `run` auf das Ende gewartet hat.
            Ok(self.run(|h, ov| unsafe { ReadFile(h, p, len, std::ptr::null_mut(), ov) })?.unwrap_or(0))
        }
    }

    impl Write for Half {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            let len = buf.len().min(u32::MAX as usize) as u32;
            let p = buf.as_ptr();
            // SAFETY: `buf` lebt, bis `run` auf das Ende gewartet hat.
            match self.run(|h, ov| unsafe { WriteFile(h, p, len, std::ptr::null_mut(), ov) })? {
                Some(n) => Ok(n),
                None => Err(std::io::ErrorKind::BrokenPipe.into()),
            }
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn halves(pipe: Owned) -> std::io::Result<Halves> {
        let pipe = Arc::new(pipe);
        Ok((Box::new(Half::new(pipe.clone(), false)?), Box::new(Half::new(pipe, true)?)))
    }

    /// Wartende Pipe des Hosts. Es gibt immer eine freie Instanz, damit ein Hub jederzeit verbinden kann.
    pub struct Listener {
        name: Vec<u16>,
        sd: PSECURITY_DESCRIPTOR,
        next: Mutex<Option<Owned>>,
    }

    // SAFETY: die Sicherheitsbeschreibung wird nur gelesen und erst in `Drop` freigegeben.
    unsafe impl Send for Listener {}
    unsafe impl Sync for Listener {}

    impl Drop for Listener {
        fn drop(&mut self) {
            // SAFETY: von ConvertStringSecurityDescriptorToSecurityDescriptorW angelegt.
            unsafe { LocalFree(self.sd) };
        }
    }

    impl Listener {
        /// Pipe `name` anlegen. Scheitert, wenn es den Namen schon gibt (`FILE_FLAG_FIRST_PIPE_INSTANCE`).
        pub fn bind(name: &str) -> std::io::Result<Listener> {
            let sddl = wide(&pipe_sddl()?);
            let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
            // SAFETY: gültige, nullterminierte SDDL; Ergebnis in `sd` (mit LocalFree freigegeben).
            if unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), SDDL_REVISION_1, &mut sd, std::ptr::null_mut()) } == 0 {
                return Err(last_error());
            }
            let l = Listener { name: wide(name), sd, next: Mutex::new(None) };
            let first = l.instance(true)?;
            *l.next.lock().unwrap_or_else(|e| e.into_inner()) = Some(first);
            Ok(l)
        }

        fn instance(&self, first: bool) -> std::io::Result<Owned> {
            let sa = SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: self.sd, bInheritHandle: 0 };
            let open = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | if first { FILE_FLAG_FIRST_PIPE_INSTANCE } else { 0 };
            let mode = PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
            // SAFETY: gültiger Name und Sicherheitsattribute; INVALID_HANDLE_VALUE = Fehler.
            let h = unsafe { CreateNamedPipeW(self.name.as_ptr(), open, mode, PIPE_UNLIMITED_INSTANCES, 64 * 1024, 64 * 1024, 0, &sa) };
            if h == INVALID_HANDLE_VALUE {
                return Err(last_error());
            }
            Ok(Owned(h))
        }

        /// Auf den nächsten Hub warten (blockiert).
        pub fn accept(&self) -> std::io::Result<Halves> {
            let pipe = match self.next.lock().unwrap_or_else(|e| e.into_inner()).take() {
                Some(p) => p,
                None => self.instance(false)?,
            };
            let pipe = Arc::new(pipe);
            let waiter = Half::new(pipe.clone(), false)?;
            let r = waiter.connect();
            // Nächste freie Instanz sofort, auch nach einem Fehler.
            if let Ok(n) = self.instance(false) {
                *self.next.lock().unwrap_or_else(|e| e.into_inner()) = Some(n);
            }
            r?;
            drop(waiter);
            let pipe = Arc::try_unwrap(pipe).map_err(|_| std::io::Error::other("pipe still shared"))?;
            halves(pipe)
        }
    }

    /// Mit der Pipe `name` verbinden (wartet höchstens `timeout`, solange alle Instanzen belegt sind) und prüfen, dass
    /// der Host demselben Benutzer gehört.
    pub fn connect(name: &str, timeout: std::time::Duration) -> std::io::Result<Halves> {
        let w = wide(name);
        let until = std::time::Instant::now() + timeout;
        let h = loop {
            // SAFETY: gültiger Name; SECURITY_IDENTIFICATION: der Host darf den Hub nicht vertreten.
            let h = unsafe {
                CreateFileW(
                    w.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                    std::ptr::null_mut(),
                )
            };
            if h != INVALID_HANDLE_VALUE {
                break Owned(h);
            }
            // SAFETY: einfacher Abruf des letzten Fehlers.
            let e = unsafe { GetLastError() };
            let left = until.saturating_duration_since(std::time::Instant::now());
            if e == ERROR_PIPE_BUSY && !left.is_zero() {
                // SAFETY: gültiger Name.
                unsafe { WaitNamedPipeW(w.as_ptr(), left.as_millis().clamp(1, u32::MAX as u128) as u32) };
                continue;
            }
            if e == ERROR_FILE_NOT_FOUND {
                return Err(std::io::ErrorKind::NotFound.into());
            }
            return Err(std::io::Error::from_raw_os_error(e as i32));
        };
        let mut pid = 0u32;
        // SAFETY: gültiges Pipe-Handle.
        if unsafe { GetNamedPipeServerProcessId(h.0, &mut pid) } == 0 || !same_user(pid) {
            return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "session host belongs to another user"));
        }
        halves(h)
    }
}

#[cfg(unix)]
mod unix {
    use super::Halves;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    use std::os::unix::io::AsRawFd;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};

    /// Längster sicherer Socket-Pfad (macOS: 104 Bytes inklusive Null).
    const MAX_PATH: usize = 100;

    fn uid() -> u32 {
        // SAFETY: einfache Abfrage ohne Seiteneffekte.
        unsafe { libc::geteuid() }
    }

    /// Ordner nur für den Benutzer (0700) anlegen bzw. prüfen: kein Symlink, eigener Besitz, keine Rechte für andere.
    pub fn private_dir(p: &Path) -> std::io::Result<()> {
        match std::fs::DirBuilder::new().mode(0o700).create(p) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        let m = std::fs::symlink_metadata(p)?;
        if !m.file_type().is_dir() || m.uid() != uid() {
            return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, format!("{} is not a private folder of this user", p.display())));
        }
        if m.mode() & 0o077 != 0 {
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700))?;
            if std::fs::symlink_metadata(p)?.mode() & 0o077 != 0 {
                return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, format!("{} is not private", p.display())));
            }
        }
        Ok(())
    }

    /// Ordner für den Socket: `$XDG_RUNTIME_DIR/paneldeck` (Linux) bzw. `<Temp>/paneldeck-<uid>`, zu lange Pfade unter `/tmp`.
    fn socket_dir() -> std::io::Result<PathBuf> {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|p| p.is_absolute() && p.is_dir());
        let mut candidates = Vec::new();
        if let Some(r) = runtime {
            candidates.push(r.join("paneldeck"));
        }
        candidates.push(std::env::temp_dir().join(format!("paneldeck-{}", uid())));
        candidates.push(PathBuf::from(format!("/tmp/paneldeck-{}", uid())));
        let mut last = std::io::Error::other("no folder for the session host socket");
        for c in candidates {
            if c.as_os_str().len() + 40 > MAX_PATH {
                continue;
            }
            match private_dir(&c) {
                Ok(()) => return Ok(c),
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    /// Neuer zufälliger Socket-Pfad im privaten Ordner.
    pub fn new_endpoint() -> std::io::Result<String> {
        let p = socket_dir()?.join(format!("host-{}.sock", super::random_hex(8)?));
        p.into_os_string().into_string().map_err(|_| std::io::Error::other("socket path is not UTF-8"))
    }

    /// Benutzer-ID der Gegenseite.
    fn peer_uid(s: &UnixStream) -> std::io::Result<u32> {
        let fd = s.as_raw_fd();
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            // SAFETY: `ucred` ist ein reines Datenobjekt; getsockopt schreibt höchstens `len` Bytes.
            let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
            let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
            // SAFETY: gültiger Socket, Puffer passender Größe.
            if unsafe { libc::getsockopt(fd, libc::SOL_SOCKET, libc::SO_PEERCRED, (&mut cred as *mut libc::ucred).cast(), &mut len) } != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(cred.uid)
        }
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        {
            let (mut u, mut g): (libc::uid_t, libc::gid_t) = (0, 0);
            // SAFETY: gültiger Socket, Ausgabe in zwei Zahlen.
            if unsafe { libc::getpeereid(fd, &mut u, &mut g) } != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(u)
        }
    }

    /// Schreibhälfte: beim Verwerfen die Verbindung in beide Richtungen schließen (auch für die Lesehälfte).
    struct WriteHalf(UnixStream);

    impl std::io::Write for WriteHalf {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.write(b)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            self.0.flush()
        }
    }

    impl Drop for WriteHalf {
        fn drop(&mut self) {
            let _ = self.0.shutdown(std::net::Shutdown::Both);
        }
    }

    fn halves(s: UnixStream) -> std::io::Result<Halves> {
        Ok((Box::new(s.try_clone()?), Box::new(WriteHalf(s))))
    }

    pub struct Listener {
        inner: UnixListener,
        path: PathBuf,
    }

    impl Listener {
        /// Socket `path` anlegen (0600). Scheitert, wenn es ihn schon gibt.
        pub fn bind(path: &str) -> std::io::Result<Listener> {
            let path = PathBuf::from(path);
            if let Some(dir) = path.parent() {
                private_dir(dir)?;
            }
            let inner = UnixListener::bind(&path)?;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
            Ok(Listener { inner, path })
        }

        /// Auf den nächsten Hub warten (blockiert). Verbindungen anderer Benutzer werden still geschlossen.
        pub fn accept(&self) -> std::io::Result<Halves> {
            loop {
                let (s, _) = self.inner.accept()?;
                if peer_uid(&s).is_ok_and(|u| u == uid()) {
                    return halves(s);
                }
            }
        }
    }

    impl Drop for Listener {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    /// Mit dem Socket verbinden und prüfen, dass der Host demselben Benutzer gehört.
    pub fn connect(path: &str, _timeout: std::time::Duration) -> std::io::Result<Halves> {
        let s = UnixStream::connect(path)?;
        if !peer_uid(&s).is_ok_and(|u| u == uid()) {
            return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "session host belongs to another user"));
        }
        halves(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoints_are_random_and_a_name_can_be_bound_only_once() {
        let a = new_endpoint().unwrap();
        let b = new_endpoint().unwrap();
        assert_ne!(a, b);
        let l = Listener::bind(&a).expect("erster");
        assert!(Listener::bind(&a).is_err(), "Name schon belegt: zweiter Host scheitert");
        drop(l);
    }

    #[test]
    fn data_flows_both_ways_at_the_same_time() {
        let ep = new_endpoint().unwrap();
        let l = Listener::bind(&ep).unwrap();
        let server = std::thread::spawn(move || {
            let (mut r, mut w) = l.accept().unwrap();
            // Lesen blockiert in einem Thread, Schreiben im anderen (überlappt unter Windows).
            let reader = std::thread::spawn(move || {
                let mut b = [0u8; 5];
                r.read_exact(&mut b).unwrap();
                b
            });
            std::thread::sleep(std::time::Duration::from_millis(100));
            w.write_all(b"pong!").unwrap();
            reader.join().unwrap()
        });
        let (mut r, mut w) = connect(&ep, std::time::Duration::from_secs(5)).unwrap();
        let mut b = [0u8; 5];
        r.read_exact(&mut b).unwrap();
        assert_eq!(&b, b"pong!");
        w.write_all(b"ping!").unwrap();
        assert_eq!(&server.join().unwrap(), b"ping!");
        drop(w);
        assert_eq!(r.read(&mut b).unwrap(), 0, "Gegenseite zu: EOF");
    }

    #[test]
    fn connecting_to_a_missing_endpoint_fails() {
        let ep = new_endpoint().unwrap();
        assert!(connect(&ep, std::time::Duration::from_millis(100)).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn the_pipe_grants_access_only_to_the_current_user() {
        let sddl = win_sddl();
        assert!(sddl.starts_with("D:P(A;;GA;;;S-1-"), "{sddl}");
        assert_eq!(sddl.matches("(A;").count(), 1, "genau ein Eintrag: {sddl}");
    }

    #[cfg(windows)]
    fn win_sddl() -> String {
        win::pipe_sddl().unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn the_socket_folder_and_file_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let ep = new_endpoint().unwrap();
        let l = Listener::bind(&ep).unwrap();
        let dir = std::path::Path::new(&ep).parent().unwrap();
        assert_eq!(std::fs::metadata(dir).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(std::fs::metadata(&ep).unwrap().permissions().mode() & 0o777, 0o600);
        drop(l);
        assert!(!std::path::Path::new(&ep).exists(), "Socket beim Beenden entfernt");
    }
}
