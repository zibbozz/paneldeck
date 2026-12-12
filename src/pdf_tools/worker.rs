//! Helferprozess der PDF-Werkzeuge (Entscheidung B: Werkzeuge, Stapel und OCR laufen außerhalb des Hubs).
//!
//! `paneldeck --pdf-tools-worker` (intern, nicht Teil der öffentlichen Kommandozeile) liest **einen** Auftrag als JSON
//! von stdin – so steht ein Passwort nie in der Befehlszeile oder in einer Datei – und schreibt [`Event`]s als
//! JSON-Zeilen auf stdout. Stürzt der Prozess ab (feindliches PDF, `panic = "abort"`), braucht er zu lange oder
//! schreibt er zu viel, ist nur dieser Auftrag fehlgeschlagen.

use super::job::{run_job, Event, Job};
use std::io::{BufRead, Read, Write};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

/// Interner Schalter des Helferprozesses.
pub const CHILD_FLAG: &str = "--pdf-tools-worker";
/// Größter Auftrag (Byte) auf stdin.
const MAX_JOB: u64 = 4 << 20;
/// Höchstdauer eines Auftrags.
pub const TIMEOUT: Duration = Duration::from_secs(4 * 60 * 60);
/// Größte Zeile einer Meldung.
const MAX_LINE: usize = 1 << 20;

/// Speichergrenze des Helfers aus dem Arbeitsspeicher des Rechners: die Hälfte, mindestens 2 GiB, höchstens 8 GiB
/// (unbekannt: 4 GiB). Windows: Job Object, Linux: `RLIMIT_DATA` (`platform::process::MemoryLimit`).
pub fn memory_limit(total_ram: Option<u64>) -> u64 {
    total_ram.map(|t| t / 2).unwrap_or(4 << 30).clamp(2 << 30, 8 << 30)
}

/// Einstieg des Helferprozesses. Exit-Code 0 = Auftrag gelaufen (einzelne Dateien können fehlgeschlagen sein).
pub fn run_child() -> i32 {
    let mut buf = String::new();
    if std::io::stdin().lock().take(MAX_JOB).read_to_string(&mut buf).is_err() {
        return 2;
    }
    let job: Result<Job, _> = serde_json::from_str(&buf);
    super::wipe(&mut buf);
    let stdout = std::io::stdout();
    let mut out = std::io::BufWriter::new(stdout.lock());
    let mut emit = |e: Event| {
        if let Ok(s) = serde_json::to_string(&e) {
            let _ = writeln!(out, "{s}");
            let _ = out.flush();
        }
    };
    let job = match job {
        Ok(j) => j,
        Err(e) => {
            emit(Event::Error { message: format!("job: {e}") });
            return 2;
        }
    };
    crate::state::set_lang(if job.lang == "de" { crate::state::Lang::De } else { crate::state::Lang::En });
    run_job(&job, &mut emit);
    0
}

/// Ein laufender Auftrag (Seite der Oberfläche).
pub struct Running {
    child: std::process::Child,
    rx: Receiver<Event>,
    started: Instant,
    finished: bool,
    /// Speichergrenze (Windows: Job Object; schließt beim Verwerfen und beendet dabei einen noch laufenden Helfer).
    _limit: Option<crate::platform::process::MemoryLimit>,
}

/// Auftrag im Helferprozess starten (`exe` = dieses Programm).
pub fn spawn(job: &Job) -> Result<Running, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    spawn_with(&exe, job)
}

/// Wie [`spawn`] mit ausdrücklichem Programm (Tests).
pub fn spawn_with(exe: &std::path::Path, job: &Job) -> Result<Running, String> {
    let mut cmd = std::process::Command::new(exe);
    cmd.arg(CHILD_FLAG).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null());
    crate::platform::process::hide_window(&mut cmd);
    let limit = memory_limit(crate::llm::llamacpp::memory::total_ram());
    crate::platform::process::limit_memory_before_spawn(&mut cmd, limit);
    crate::platform::process::die_with_parent(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| format!("PDF tools: {e}"))?;
    // Grenze setzen, bevor der Helfer seinen Auftrag bekommt (bis dahin wartet er nur auf stdin).
    let limit = crate::platform::process::limit_memory(&child, limit);
    let mut json = serde_json::to_string(job).map_err(|e| e.to_string())?;
    let w = child.stdin.take().map(|mut s| s.write_all(json.as_bytes()));
    super::wipe(&mut json);
    if !matches!(w, Some(Ok(()))) {
        let _ = child.kill();
        let _ = child.wait();
        return Err("PDF tools: cannot send the job".into());
    }
    let stdout = child.stdout.take().ok_or("PDF tools: no output")?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let r = std::io::BufReader::new(stdout);
        for line in r.split(b'\n') {
            let Ok(line) = line else { break };
            if line.len() > MAX_LINE {
                let _ = tx.send(Event::Error { message: "PDF tools: output too large".into() });
                break;
            }
            if let Ok(e) = serde_json::from_slice::<Event>(&line) {
                if tx.send(e).is_err() {
                    break;
                }
            }
        }
    });
    Ok(Running { child, rx, started: Instant::now(), finished: false, _limit: limit })
}

impl Running {
    /// Neue Meldungen abholen (nicht blockierend). Endet der Prozess ohne `Done`, kommt eine Fehlermeldung.
    pub fn poll(&mut self) -> Vec<Event> {
        let mut out = Vec::new();
        if self.finished {
            return out;
        }
        loop {
            match self.rx.try_recv() {
                Ok(e) => {
                    if matches!(e, Event::Done { .. }) {
                        self.finished = true;
                    }
                    out.push(e);
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    if !self.finished {
                        self.finished = true;
                        let _ = self.child.wait();
                        out.push(Event::Error { message: crate::state::t("Der Helferprozess wurde unerwartet beendet (beschädigtes PDF oder Speichergrenze erreicht?)", "The helper process stopped unexpectedly (damaged PDF or memory limit reached?)").to_string() });
                    }
                    break;
                }
            }
        }
        if !self.finished && self.started.elapsed() > TIMEOUT {
            self.cancel();
            out.push(Event::Error { message: crate::state::t("Abgebrochen: Zeitgrenze erreicht", "Cancelled: time limit reached").to_string() });
        }
        if self.finished {
            let _ = self.child.try_wait();
        }
        out
    }

    pub fn finished(&self) -> bool {
        self.finished
    }

    /// Abbrechen (Prozess beenden).
    pub fn cancel(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.finished = true;
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// Meldungen aus einem Lesestrom (Tests).
#[cfg(test)]
pub fn parse_events(r: impl BufRead) -> Vec<Event> {
    r.lines().map_while(|l| l.ok()).filter_map(|l| serde_json::from_str(&l).ok()).collect()
}
