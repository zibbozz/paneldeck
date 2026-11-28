//! Ein Werkzeug ausführen: Temp-Datei im selben Ordner (für ungespeicherte Änderungen bzw. Werkzeuge, die die Datei
//! ändern), stdin, Zeitgrenze, Abbruch, Größengrenzen der Ausgabe, eigenes Job Object unter Windows, kein Fenster,
//! `.cmd`/`.bat` sicher über cmd.exe.

use super::parse::{self, Raw};
use super::{Output, ToolCfg};
use crate::core::{Diag, Severity};
use crate::text::Doc;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Höchstens so viel Ausgabe (stdout + stderr).
const MAX_OUTPUT: usize = 32 * 1024 * 1024;

pub struct Done {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// Zeichen, die cmd in der Zeile von `/c` anders liest – dann startet das Werkzeug nicht.
const CMD_SPECIAL: &str = "&|<>()%!^\"";

fn command_for(program: &Path, args: &[String]) -> Result<Command, String> {
    let ext = program.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    if ext == "cmd" || ext == "bat" {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            if program.to_string_lossy().chars().any(|c| CMD_SPECIAL.contains(c)) || args.iter().any(|a| a.chars().any(|c| CMD_SPECIAL.contains(c) || c.is_control())) {
                return Err("arguments or path contain cmd special characters (& | < > ( ) % ! ^ \")".into());
            }
            let sys = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows")).join("System32").join("cmd.exe");
            let mut line = format!("\"\"{}\"", program.display());
            for a in args {
                line.push(' ');
                if a.is_empty() || a.contains(' ') {
                    line.push_str(&format!("\"{a}\""));
                } else {
                    line.push_str(a);
                }
            }
            line.push('"');
            let mut c = Command::new(sys);
            c.args(["/d", "/s", "/c"]).raw_arg(line);
            return Ok(c);
        }
        #[cfg(not(windows))]
        return Err("batch wrappers only on Windows".into());
    }
    let mut c = Command::new(program);
    c.args(args);
    Ok(c)
}

#[cfg(windows)]
mod job {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::*;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE};

    /// Job Object mit „beim Schließen beenden“: Abbruch und Zeitgrenze beenden alle Prozesse des Laufs.
    pub struct Job(HANDLE);

    impl Job {
        pub fn for_pid(pid: u32) -> Option<Job> {
            unsafe {
                let h = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if h.is_null() {
                    return None;
                }
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                SetInformationJobObject(h, JobObjectExtendedLimitInformation, &info as *const _ as *const _, std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32);
                let p = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
                if !p.is_null() {
                    AssignProcessToJobObject(h, p);
                    CloseHandle(p);
                }
                Some(Job(h))
            }
        }
        pub fn kill(&self) {
            unsafe {
                TerminateJobObject(self.0, 1);
            }
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    unsafe impl Send for Job {}
}

/// Programm ausführen, `input` über stdin; bricht bei `cancelled()` oder nach `timeout` ab.
pub fn exec(program: &Path, args: &[String], cwd: &Path, input: Option<&str>, timeout: Duration, cancelled: &dyn Fn() -> bool) -> Result<Done, String> {
    let mut cmd = command_for(program, args)?;
    cmd.current_dir(cwd).stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
    // Programme nie aus dem Arbeitsordner auflösen (absoluter Pfad ist Pflicht), ohne Fenster
    cmd.env("NoDefaultCurrentDirectoryInExePath", "1");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().map_err(|e| format!("{}: {e}", program.display()))?;
    #[cfg(windows)]
    let job = job::Job::for_pid(child.id());
    let kill = |child: &mut std::process::Child| {
        #[cfg(windows)]
        if let Some(j) = &job {
            j.kill();
        }
        let _ = child.kill();
    };
    if let (Some(text), Some(mut sin)) = (input, child.stdin.take()) {
        let t = text.to_string();
        std::thread::spawn(move || {
            let _ = sin.write_all(t.as_bytes());
        });
    }
    let read = |r: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(r) = r {
                let _ = r.take(MAX_OUTPUT as u64).read_to_end(&mut buf);
            }
            buf
        })
    };
    let out = read(child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>));
    let err = read(child.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>));
    let start = Instant::now();
    let status = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(s) => break s,
            None if cancelled() => {
                kill(&mut child);
                return Err("cancelled".into());
            }
            None if start.elapsed() > timeout => {
                kill(&mut child);
                return Err(format!("timeout after {} s", timeout.as_secs()));
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    };
    let stdout = String::from_utf8_lossy(&out.join().unwrap_or_default()).to_string();
    let stderr = String::from_utf8_lossy(&err.join().unwrap_or_default()).to_string();
    Ok(Done { code: status.code(), stdout, stderr })
}

/// Temp-Datei im Ordner der Datei (damit das Werkzeug dieselbe Konfiguration findet): `.<name>.paneldeck-<n>.<ext>`.
struct Temp(PathBuf);

impl Temp {
    fn new(path: &Path, text: &str) -> Result<Temp, String> {
        let dir = path.parent().ok_or("no folder")?;
        let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        let ext = path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
        let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0) ^ (std::process::id() as u128);
        let p = dir.join(format!(".{stem}.paneldeck-{:x}{ext}", n & 0xffff_ffff));
        // nie eine vorhandene Datei überschreiben
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&p).map_err(|e| format!("temp file: {e}"))?;
        f.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
        Ok(Temp(p))
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn cwd_for(path: &Path, root: Option<&Path>) -> PathBuf {
    root.filter(|r| r.is_dir()).map(Path::to_path_buf).or_else(|| path.parent().map(Path::to_path_buf)).unwrap_or_else(std::env::temp_dir)
}

fn check_exit(t: &ToolCfg, d: &Done) -> Result<(), String> {
    match d.code {
        Some(c) if t.exit_ok.contains(&c) => Ok(()),
        c => {
            let msg = d.stderr.lines().chain(d.stdout.lines()).map(str::trim).find(|l| !l.is_empty()).unwrap_or("").chars().take(300).collect::<String>();
            Err(format!("exit code {} {msg}", c.map(|c| c.to_string()).unwrap_or_else(|| "?".into())))
        }
    }
}

/// Linter: Funde für die Datei. `saved` = Text entspricht der Platte (dann ohne Temp-Datei).
pub fn lint(t: &ToolCfg, doc: &Doc, path: &Path, saved: bool, root: Option<&Path>, cancelled: &dyn Fn() -> bool) -> Result<Vec<Diag>, String> {
    let temp = if t.stdin || saved { None } else { Some(Temp::new(path, &doc.text)?) };
    let target = temp.as_ref().map(|x| x.0.clone()).unwrap_or_else(|| path.to_path_buf());
    let d = exec(&t.program, &t.argv(&target), &cwd_for(path, root), t.stdin.then_some(doc.text.as_str()), t.timeout, cancelled)?;
    check_exit(t, &d)?;
    let both = format!("{}\n{}", d.stdout, d.stderr);
    let raws: Vec<Raw> = match &t.output {
        Output::Sarif => parse::sarif(&d.stdout)?,
        Output::Json(p) => {
            if d.stdout.trim().is_empty() {
                Vec::new()
            } else {
                parse::json(p, &d.stdout)?
            }
        }
        Output::Checkstyle => {
            if d.stdout.trim().is_empty() {
                Vec::new()
            } else {
                parse::checkstyle(&d.stdout)?
            }
        }
        Output::Rdjson => parse::rdjson(&d.stdout)?,
        Output::Regex(r) => parse::regex(r, &both, Severity::Warning)?,
        Output::OwnRegex(r) => parse::regex(r, &both, Severity::Warning)?,
        Output::Text | Output::FileText => return Err("not a linter".into()),
    };
    let alias = temp.as_ref().map(|x| x.0.to_string_lossy().to_string());
    Ok(parse::into_diags(doc, &t.name, raws, t.columns, &path.to_string_lossy(), alias.as_deref()))
}

/// Formatierer: formatierter Text (stdout bzw. Inhalt der Temp-Datei danach).
pub fn format(t: &ToolCfg, doc: &Doc, path: &Path, root: Option<&Path>, cancelled: &dyn Fn() -> bool) -> Result<String, String> {
    match t.output {
        Output::FileText => {
            // nie die echte Datei ändern: Kopie im selben Ordner formatieren
            let temp = Temp::new(path, &doc.text)?;
            let d = exec(&t.program, &t.argv(&temp.0), &cwd_for(path, root), None, t.timeout, cancelled)?;
            check_exit(t, &d)?;
            std::fs::read_to_string(&temp.0).map_err(|e| e.to_string())
        }
        _ => {
            let d = exec(&t.program, &t.argv(path), &cwd_for(path, root), Some(&doc.text), t.timeout, cancelled)?;
            check_exit(t, &d)?;
            if d.stdout.is_empty() && !doc.text.is_empty() {
                return Err("empty output".into());
            }
            Ok(d.stdout)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::parse::Columns;
    use super::*;

    /// Unechtes Werkzeug: gibt eine Datei aus (Windows: `cmd /c type`, sonst `cat`).
    fn printer(fixture: &Path) -> (PathBuf, Vec<String>) {
        if cfg!(windows) {
            (PathBuf::from(std::env::var("ComSpec").unwrap_or_else(|_| r"C:\Windows\System32\cmd.exe".into())), vec!["/d".into(), "/c".into(), "type".into(), fixture.to_string_lossy().to_string()])
        } else {
            (PathBuf::from("/bin/cat"), vec![fixture.to_string_lossy().to_string()])
        }
    }

    fn cfg(program: PathBuf, prefix: Vec<String>, output: Output, formatter: bool) -> ToolCfg {
        ToolCfg { name: "fake".into(), formatter, languages: vec!["php".into()], program, prefix, args: vec![], stdin: false, output, columns: Columns::Chars, on_save: false, exit_ok: vec![0], config: None, timeout: Duration::from_secs(20) }
    }

    #[test]
    fn fake_linter_end_to_end() {
        let dir = std::env::temp_dir().join(format!("pdls-run-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.php");
        std::fs::write(&file, "<?php\n$x = 1;\n").unwrap();
        let out = dir.join("out.xml");
        std::fs::write(&out, format!("<checkstyle><file name=\"{}\"><error line=\"2\" column=\"1\" severity=\"error\" message=\"bad\" source=\"r1\"/></file><file name=\"other.php\"><error line=\"1\" message=\"x\"/></file></checkstyle>", file.display())).unwrap();
        let (p, a) = printer(&out);
        let t = cfg(p, a, Output::Checkstyle, false);
        let doc = Doc::new(&crate::uri::path_to_uri(&file), 3, "<?php\n$x = 1;\n".into());
        let d = lint(&t, &doc, &file, true, Some(&dir), &|| false).unwrap();
        assert_eq!(d.len(), 1, "nur die eigene Datei");
        assert_eq!(d[0].message, "bad [r1]");
        assert_eq!(d[0].source, "fake");
        assert_eq!(doc.line_of(d[0].span.start), 1, "Bereich in Zeile 2");
        // ungespeichert ohne stdin: Temp-Datei im selben Ordner, danach weg
        let d = lint(&t, &doc, &file, false, Some(&dir), &|| false).unwrap();
        assert_eq!(d.len(), 1);
        let leftovers: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().contains(".paneldeck-")).collect();
        assert!(leftovers.is_empty(), "Temp-Datei aufgeräumt");
        // Formatierer über stdout
        let fmt = dir.join("fmt.txt");
        std::fs::write(&fmt, "<?php\n$x = 2;\n").unwrap();
        let (p, a) = printer(&fmt);
        let f = cfg(p, a, Output::Text, true);
        assert_eq!(format(&f, &doc, &file, Some(&dir), &|| false).unwrap().replace("\r\n", "\n"), "<?php\n$x = 2;\n");
        // falscher Exit-Code
        let mut bad = cfg(PathBuf::from(std::env::var("ComSpec").unwrap_or_else(|_| "/bin/sh".into())), if cfg!(windows) { vec!["/d".into(), "/c".into(), "exit".into(), "3".into()] } else { vec!["-c".into(), "exit 3".into()] }, Output::Checkstyle, false);
        assert!(lint(&bad, &doc, &file, true, Some(&dir), &|| false).unwrap_err().contains("exit code 3"));
        bad.exit_ok = vec![0, 3];
        assert!(lint(&bad, &doc, &file, true, Some(&dir), &|| false).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn timeout_and_cancel_end_the_process_tree() {
        let ps = PathBuf::from(std::env::var("ComSpec").unwrap());
        let t0 = Instant::now();
        let r = exec(&ps, &["/d".into(), "/c".into(), "ping -n 30 127.0.0.1 >nul".into()], &std::env::temp_dir(), None, Duration::from_millis(300), &|| false);
        assert!(r.err().unwrap().contains("timeout"));
        assert!(t0.elapsed() < Duration::from_secs(10));
        let r = exec(&ps, &["/d".into(), "/c".into(), "ping -n 30 127.0.0.1 >nul".into()], &std::env::temp_dir(), None, Duration::from_secs(30), &|| true);
        assert_eq!(r.err().as_deref(), Some("cancelled"));
    }

    #[cfg(windows)]
    #[test]
    fn batch_wrappers_refuse_cmd_special_characters() {
        let dir = std::env::temp_dir().join(format!("pdls-cmd-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let w = dir.join("tool.cmd");
        std::fs::write(&w, "@echo %~1\r\n").unwrap();
        let ok = exec(&w, &["hallo".into()], &dir, None, Duration::from_secs(20), &|| false).unwrap();
        assert_eq!(ok.stdout.trim(), "hallo");
        for bad in ["a&calc", "%PATH%", "x|y", "\"q\""] {
            assert!(exec(&w, &[bad.into()], &dir, None, Duration::from_secs(5), &|| false).is_err(), "{bad}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
