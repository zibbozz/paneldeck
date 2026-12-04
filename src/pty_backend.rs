//! Wo das Programm einer Sitzung läuft (#475): im eigenen Pseudo-Terminal des Hubs ([`LocalPty`], wie bisher) oder
//! später im Sitzungs-Host (`session_host`), der einen Neustart des Hubs überlebt. Die Sitzung (`terminal::Session`)
//! kennt nur diese Schnittstelle plus einen Lese- und einen Schreibkanal; Emulation, Marken und Antworten bleiben im Hub.

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize};
use std::io::{Read, Write};
use std::sync::Mutex;

/// Steuerung des Programms einer Sitzung. Alle Abfragen sind nicht blockierend: Ist das Programm gerade gesperrt,
/// liefern sie „unbekannt“ (`None`/`false`) wie die bisherigen `try_lock`-Aufrufe.
pub trait PtyBackend: Send {
    /// Neue Größe des Pseudo-Terminals (Zeilen/Spalten, Pixel). Fehler werden verschluckt (wie bisher).
    fn resize(&self, size: PtySize);
    /// Nur das Programm selbst beenden (ohne Job/Prozessgruppe). `true`, wenn das gelang.
    fn kill(&self) -> bool;
    /// Exit-Code, sobald das Programm beendet ist (`None`, solange es läuft oder der Code unbekannt ist).
    fn exit_code(&self) -> Option<u32>;
    /// Ist das Programm beendet? (Unter ConPTY kommt das EOF am Ausgabekanal erst mit ClosePseudoConsole.)
    fn has_exited(&self) -> bool;
    /// Prozess-ID des Programms, falls bekannt.
    fn process_id(&self) -> Option<u32>;
    /// Beim Verwerfen der Sitzung: Programm beenden (wartet notfalls auf die Sperre).
    fn terminate(&mut self);
}

/// Ein gestartetes Programm: Steuerung, Lese- und Schreibkanal sowie was die Sitzung sonst darüber weiß.
pub struct Spawned {
    pub backend: Box<dyn PtyBackend>,
    pub reader: Box<dyn Read + Send>,
    pub writer: Box<dyn Write + Send>,
    /// Konsolen-Host (#183): `"bundled"` oder `"system"`; `None` außerhalb von Windows (und im Sitzungs-Host).
    pub console_host: Option<&'static str>,
    /// PID der Shell beim Start.
    pub shell_pid: Option<u32>,
    /// Job Object (#168) bzw. Sitzungs-Markierung (Unix) der Shell, falls vorhanden.
    pub job: Option<crate::platform::process::SessionJob>,
    /// Nur im Sitzungs-Host (#475): Stand und „nachgespielt“ des zuletzt gelesenen Stücks.
    pub tap: Option<crate::session_host::link::Tap>,
}

/// Pseudo-Terminal im eigenen Prozess (ConPTY unter Windows): das bisherige Verhalten.
pub struct LocalPty {
    master: Box<dyn MasterPty + Send>,
    child: Mutex<Box<dyn Child + Send + Sync>>,
}

impl LocalPty {
    /// Pseudo-Terminal der Größe `size` öffnen und `cmd` darin starten (Umgebung, Ordner und Argumente stehen schon in
    /// `cmd`). Die Shell startet in einem eigenen Job Object (#168) bzw. mit Sitzungs-Markierung (Unix).
    pub fn spawn(cmd: CommandBuilder, size: PtySize) -> Result<Spawned, String> {
        Self::spawn_with_job(cmd, size, None)
    }

    /// Wie [`LocalPty::spawn`], mit benanntem Job (`job_name`, Sitzungs-Host #475, Entscheidung 4A). Lässt sich der
    /// benannte Job nicht anlegen, startet die Sitzung ohne Job (der Prozessbaum bleibt als Rückfallweg).
    pub fn spawn_with_job(mut cmd: CommandBuilder, size: PtySize, job_name: Option<&str>) -> Result<Spawned, String> {
        // Mitgelieferte ConPTY (Einstellung, Dateien neben paneldeck.exe) oder die von Windows (#183).
        let (pty, want_bundled) = crate::platform::conpty::pty_system();
        let pair = pty.openpty(size).map_err(|e| e.to_string())?;
        let console_host = crate::platform::conpty::host_of(&*pair.master);
        crate::platform::conpty::note_spawn(want_bundled, console_host);

        // Job Object der Sitzung (#168): Die Shell startet schon darin (vendored portable-pty,
        // `PROC_THREAD_ATTRIBUTE_JOB_LIST`) – kein Zeitfenster zwischen Start und Zuweisung. Ihre Nachfahren gehören
        // dann sicher zu ihr, auch losgelöst. Lehnt Windows den Job beim Start ab, wird die Shell direkt danach
        // zugewiesen (mit Nachholen schon gestarteter Kinder); scheitert auch das, bleibt der Prozessbaum.
        let job = match job_name {
            Some(n) => crate::platform::process::SessionJob::new_named(n),
            None => crate::platform::process::SessionJob::new(),
        };
        // Linux/macOS: Markierung der Sitzung in der Umgebung (erben alle Nachfahren, `platform::unix_proc`).
        if let Some((k, v)) = job.as_ref().and_then(|j| j.env_var()) {
            cmd.env(k, v);
        }
        let (spawned, in_job) = crate::platform::process::spawn_in_job(job.as_ref(), || pair.slave.spawn_command(cmd));
        let child = spawned.map_err(|e| e.to_string())?;
        let job = adopt_into_job(job, in_job, child.as_ref());
        let shell_pid = child.process_id();
        // Linux: eigenes Kind – der Subreaper-Aufräumer fasst es nie an (`platform::unix_proc::note_own_child`).
        #[cfg(unix)]
        if let Some(p) = shell_pid {
            crate::platform::unix_proc::note_own_child(p);
        }
        drop(pair.slave);

        let reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
        let writer = pair.master.take_writer().map_err(|e| e.to_string())?;
        let backend = LocalPty { master: pair.master, child: Mutex::new(child) };
        Ok(Spawned { backend: Box::new(backend), reader, writer, console_host, shell_pid, job, tap: None })
    }
}

impl PtyBackend for LocalPty {
    fn resize(&self, size: PtySize) {
        let _ = self.master.resize(size);
    }

    fn kill(&self) -> bool {
        self.child.try_lock().is_ok_and(|mut c| c.kill().is_ok())
    }

    fn exit_code(&self) -> Option<u32> {
        self.child.try_lock().ok().and_then(|mut c| c.try_wait().ok().flatten()).map(|s| s.exit_code())
    }

    fn has_exited(&self) -> bool {
        self.child.try_lock().is_ok_and(|mut c| matches!(c.try_wait(), Ok(Some(_))))
    }

    fn process_id(&self) -> Option<u32> {
        self.child.try_lock().ok().and_then(|c| c.process_id())
    }

    fn terminate(&mut self) {
        let _ = self.child.get_mut().unwrap_or_else(|e| e.into_inner()).kill();
    }
}

/// Job Object der gerade gestarteten Shell (#168): `in_job` = schon im Job gestartet (`platform::process::spawn_in_job`), sonst
/// jetzt zuweisen (mit Nachholen schon gestarteter Kinder). `None` ohne Windows oder wenn das scheitert.
#[cfg(windows)]
fn adopt_into_job(job: Option<crate::platform::process::SessionJob>, in_job: bool, child: &(dyn Child + Send + Sync)) -> Option<crate::platform::process::SessionJob> {
    let job = job?;
    if in_job {
        return Some(job);
    }
    let (h, pid) = (child.as_raw_handle()?, child.process_id()?);
    job.adopt(h, pid).then_some(job)
}

/// Linux/macOS: die Shell merken (Prozessbaum ab ihr; die Markierung steckt schon in ihrer Umgebung).
#[cfg(unix)]
fn adopt_into_job(job: Option<crate::platform::process::SessionJob>, _in_job: bool, child: &(dyn Child + Send + Sync)) -> Option<crate::platform::process::SessionJob> {
    let job = job?;
    job.adopt_pid(child.process_id()?).then_some(job)
}
