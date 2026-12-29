//! Git-Branch und Anzahl geänderter Dateien pro Sitzungsordner (Hintergrund-Thread).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Älter als das (Millisekunden) gilt ein Wert des Hintergrund-Threads für Agenten (`list_sessions`) als zu alt und wird
/// beim Abruf neu berechnet (#446). Der Thread selbst läuft alle 4 s.
pub const MAX_AGE_MS: i64 = 2000;
/// Höchstens so lange wartet ein Abruf auf `git status` (danach gilt der gespeicherte Wert mit seinem Alter).
pub const FRESH_TIMEOUT: Duration = Duration::from_secs(4);

/// Jetzt in Millisekunden seit 1970.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Zeitpunkt als ISO 8601 in Ortszeit mit Versatz (`2026-12-03T14:05:09.123+01:00`).
pub fn iso_local(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|t| t.with_timezone(&chrono::Local).to_rfc3339_opts(chrono::SecondsFormat::Millis, false))
        .unwrap_or_default()
}

/// Ist ein zu `as_of_ms` berechneter Wert zu `now_ms` zu alt (älter als `max_age_ms`)? Eine Uhr, die rückwärts springt,
/// zählt als zu alt.
pub fn is_stale(as_of_ms: i64, now_ms: i64, max_age_ms: i64) -> bool {
    now_ms < as_of_ms || now_ms - as_of_ms > max_age_ms
}

#[derive(Clone, Debug, PartialEq)]
pub struct GitInfo {
    pub branch: String,
    pub changed: usize,
}

fn find_repo(start: &Path) -> Option<PathBuf> {
    let mut p = Some(start);
    while let Some(d) = p {
        if d.join(".git").exists() {
            return Some(d.to_path_buf());
        }
        p = d.parent();
    }
    None
}

fn branch_of(repo: &Path) -> Option<String> {
    let git = repo.join(".git");
    let git = if git.is_file() {
        // Worktree/Submodule: "gitdir: <pfad>"
        let s = std::fs::read_to_string(&git).ok()?;
        let rel = s.trim().strip_prefix("gitdir:")?.trim().to_string();
        let p = PathBuf::from(&rel);
        if p.is_absolute() { p } else { repo.join(p) }
    } else {
        git
    };
    let head = std::fs::read_to_string(git.join("HEAD")).ok()?;
    let head = head.trim();
    Some(match head.strip_prefix("ref: refs/heads/") {
        Some(b) => b.to_string(),
        None => format!("{}…", head.chars().take(7).collect::<String>()),
    })
}

fn changed_files(repo: &Path) -> usize {
    // Gehärteter Aufruf (#385), keine Filter-Treiber aus der Konfiguration des Repositorys und kein `git status` in
    // Untermodulen (#253): der Aufruf läuft automatisch alle paar Sekunden.
    let mut cmd = crate::gitops::command(repo, true);
    cmd.args(crate::gitops::read_only_overrides(repo)).args(["--no-optional-locks", "status", "--porcelain", crate::gitops::IGNORE_SUBMODULES]);
    cmd.output().map(|o| String::from_utf8_lossy(&o.stdout).lines().count()).unwrap_or(0)
}

pub fn query(dir: &Path) -> Option<GitInfo> {
    query_repo(&find_repo(dir)?)
}

fn query_repo(repo: &Path) -> Option<GitInfo> {
    Some(GitInfo { branch: branch_of(repo)?, changed: changed_files(repo) })
}

/// Frisch berechnen (#446): `git status --porcelain` jetzt, je Repository einmal, mit höchstens vier Hilfsthreads und
/// höchstens `timeout` Wartezeit. Liefert nur, was rechtzeitig fertig wurde: Sitzungs-Kennung → Ergebnis (`None` = kein
/// Repository). Blockiert den Aufrufer – nie im UI-Thread aufrufen.
pub fn query_fresh(items: &[(u64, PathBuf)], timeout: Duration) -> HashMap<u64, Option<GitInfo>> {
    // Ein Repository, auch wenn mehrere Sitzungen in verschiedenen Unterordnern darin arbeiten.
    let keyed: Vec<(u64, Option<PathBuf>)> = items.iter().map(|(id, d)| (*id, find_repo(d))).collect();
    let mut repos: Vec<PathBuf> = keyed.iter().filter_map(|(_, r)| r.clone()).collect();
    repos.sort();
    repos.dedup();
    let total = repos.len();
    let queue = Arc::new(Mutex::new(repos));
    let (tx, rx) = std::sync::mpsc::channel::<(PathBuf, Option<GitInfo>)>();
    for _ in 0..total.min(4) {
        let (queue, tx) = (queue.clone(), tx.clone());
        std::thread::spawn(move || {
            loop {
                let Some(repo) = queue.lock().unwrap_or_else(|e| e.into_inner()).pop() else { break };
                let info = query_repo(&repo);
                if tx.send((repo, info)).is_err() {
                    break;
                }
            }
        });
    }
    drop(tx);
    let end = Instant::now() + timeout;
    let mut done: HashMap<PathBuf, Option<GitInfo>> = HashMap::new();
    while done.len() < total {
        match rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
            Ok((repo, info)) => {
                done.insert(repo, info);
            }
            Err(_) => break,
        }
    }
    keyed
        .into_iter()
        .filter_map(|(id, repo)| match repo {
            None => Some((id, None)), // kein Repository: gleich fertig
            Some(r) => done.get(&r).map(|i| (id, i.clone())),
        })
        .collect()
}

/// Gespeicherter Wert: das Ergebnis und wann es berechnet wurde (`as_of_ms`).
#[derive(Clone, Debug, PartialEq)]
struct Entry {
    info: Option<GitInfo>,
    as_of_ms: i64,
}

#[derive(Clone, Default)]
pub struct GitWatcher {
    dirs: Arc<Mutex<HashMap<u64, PathBuf>>>,
    infos: Arc<Mutex<HashMap<u64, Entry>>>,
}

impl GitWatcher {
    pub fn start(ctx: eframe::egui::Context) -> Self {
        let w = GitWatcher::default();
        let (dirs, infos) = (w.dirs.clone(), w.infos.clone());
        std::thread::spawn(move || loop {
            let snapshot: Vec<(u64, PathBuf)> = dirs.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|(k, v)| (*k, v.clone())).collect();
            let mut changed = false;
            let mut cache: HashMap<PathBuf, Option<GitInfo>> = HashMap::new();
            for (id, dir) in snapshot {
                let info = cache.entry(dir.clone()).or_insert_with(|| query(&dir)).clone();
                let mut m = infos.lock().unwrap_or_else(|e| e.into_inner());
                // Die Anzeige zeichnet nur neu, wenn sich der Wert geändert hat; der Zeitpunkt wird immer nachgeführt.
                if m.get(&id).map(|e| &e.info) != Some(&info) {
                    changed = true;
                }
                m.insert(id, Entry { info, as_of_ms: now_ms() });
            }
            if changed {
                ctx.request_repaint();
            }
            std::thread::sleep(Duration::from_secs(4));
        });
        w
    }

    pub fn set_dir(&self, id: u64, dir: PathBuf) {
        self.dirs.lock().unwrap_or_else(|e| e.into_inner()).insert(id, dir);
    }

    pub fn get(&self, id: u64) -> Option<GitInfo> {
        self.infos.lock().unwrap_or_else(|e| e.into_inner()).get(&id).and_then(|e| e.info.clone())
    }

    /// Wert mit dem Zeitpunkt seiner Berechnung (Millisekunden seit 1970); `None` = noch nie berechnet.
    pub fn get_aged(&self, id: u64) -> Option<(Option<GitInfo>, i64)> {
        self.infos.lock().unwrap_or_else(|e| e.into_inner()).get(&id).map(|e| (e.info.clone(), e.as_of_ms))
    }

    /// Sitzungen mit Ordner, deren Wert fehlt oder zu alt ist (#446), mit ihrem Ordner. Nur aus `ids`.
    pub fn stale_among(&self, ids: &[u64], now_ms: i64, max_age_ms: i64) -> Vec<(u64, PathBuf)> {
        let dirs = self.dirs.lock().unwrap_or_else(|e| e.into_inner());
        let infos = self.infos.lock().unwrap_or_else(|e| e.into_inner());
        ids.iter()
            .filter_map(|id| {
                let dir = dirs.get(id)?;
                match infos.get(id) {
                    Some(e) if !is_stale(e.as_of_ms, now_ms, max_age_ms) => None,
                    _ => Some((*id, dir.clone())),
                }
            })
            .collect()
    }

    /// Frisch berechnete Werte übernehmen (auch für die Seitenleiste), berechnet zu `as_of_ms`.
    pub fn store(&self, fresh: &HashMap<u64, Option<GitInfo>>, as_of_ms: i64) {
        let dirs = self.dirs.lock().unwrap_or_else(|e| e.into_inner());
        let mut infos = self.infos.lock().unwrap_or_else(|e| e.into_inner());
        for (id, info) in fresh {
            // Eine inzwischen entfernte Sitzung bekommt keinen Eintrag mehr.
            if dirs.contains_key(id) {
                infos.insert(*id, Entry { info: info.clone(), as_of_ms });
            }
        }
    }

    pub fn remove(&self, id: u64) {
        self.dirs.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
        self.infos.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_branch_and_changes() {
        let dir = std::env::temp_dir().join(format!("git-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let run = |args: &[&str]| Command::new("git").args(args).current_dir(&dir).output().unwrap();
        run(&["init", "-q", "-b", "feature-x"]);
        std::fs::write(dir.join("a.txt"), "x").unwrap();
        let sub = dir.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let info = query(&sub).unwrap(); // aus Unterordner gefunden
        assert_eq!(info.branch, "feature-x");
        assert_eq!(info.changed, 1);
    }

    #[test]
    fn staleness_and_iso() {
        assert!(!is_stale(1000, 1500, MAX_AGE_MS));
        assert!(!is_stale(1000, 3000, MAX_AGE_MS), "genau an der Grenze");
        assert!(is_stale(1000, 3001, MAX_AGE_MS));
        assert!(is_stale(5000, 1000, MAX_AGE_MS), "Uhr zurückgesprungen");
        let s = iso_local(1_700_000_000_123);
        assert!(s.len() >= 25 && s.contains('T') && s.contains(".123"), "{s}");
    }

    /// #446: ein veralteter Wert wird erkannt; frisch berechnet gilt `git status --porcelain` von jetzt.
    #[test]
    fn fresh_query_replaces_stale_value() {
        let dir = std::env::temp_dir().join(format!("git-fresh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let run = |args: &[&str]| Command::new("git").args(args).current_dir(&dir).output().unwrap();
        run(&["init", "-q", "-b", "main"]);
        run(&["config", "user.email", "t@example.invalid"]);
        run(&["config", "user.name", "t"]);
        run(&["config", "commit.gpgsign", "false"]);
        std::fs::write(dir.join("a.txt"), "x").unwrap();
        let w = GitWatcher::default();
        w.set_dir(7, dir.clone());
        w.set_dir(8, dir.clone()); // zweite Sitzung im selben Repository
        assert_eq!(w.stale_among(&[7, 8, 9], 10_000, MAX_AGE_MS).len(), 2, "nie berechnet = veraltet; 9 hat keinen Ordner");
        // Alter Stand: eine geänderte Datei, berechnet vor 60 s.
        let old = HashMap::from([(7, query(&dir)), (8, query(&dir))]);
        assert_eq!(old[&7].as_ref().unwrap().changed, 1);
        w.store(&old, 1_000);
        assert!(w.stale_among(&[7], 1_500, MAX_AGE_MS).is_empty(), "jung genug");
        // Danach wird committet: der Arbeitsordner ist sauber.
        run(&["add", "-A"]);
        run(&["commit", "-q", "-m", "x"]);
        assert_eq!(w.get(7).unwrap().changed, 1, "der gespeicherte Wert ist veraltet");
        let stale = w.stale_among(&[7, 8], 61_000, MAX_AGE_MS);
        assert_eq!(stale.len(), 2);
        let fresh = query_fresh(&stale, Duration::from_secs(30));
        assert_eq!((fresh[&7].as_ref().unwrap().changed, fresh[&8].as_ref().unwrap().changed), (0, 0));
        w.store(&fresh, 61_000);
        assert_eq!(w.get(7).unwrap().changed, 0);
        assert_eq!(w.get_aged(7).unwrap().1, 61_000);
        // Kein Repository: sofort fertig, `None`.
        let plain = std::env::temp_dir().join(format!("git-fresh-plain-{}", std::process::id()));
        std::fs::create_dir_all(&plain).unwrap();
        if find_repo(&plain).is_none() {
            assert_eq!(query_fresh(&[(1, plain.clone())], Duration::from_secs(5)), HashMap::from([(1, None)]));
        }
        let _ = std::fs::remove_dir_all(&plain);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

