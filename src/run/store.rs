//! Gemerktes je Projekt (#369), `run.json` im Datenordner: letztes Ziel, eigene Lauf-Konfigurationen, Shell je Ziel,
//! letzter Stand je Ziel und Test (ohne Ausgabe). Internes Format, keine öffentliche API.

use super::tests_tree::{Case, Status};
use super::vscode::{Raw, Template};
use super::{Kind, Role, Target};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const FILE: &str = "run.json";
/// So viele Projekte bleiben gemerkt (die zuletzt benutzten).
pub const MAX_PROJECTS: usize = 50;
const MAX_TESTS: usize = 5000;

/// Eigene Lauf-Konfiguration des Nutzers. Texte dürfen `${file}`, `${workspaceFolder}`, `${env:X}` … enthalten.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    /// Leer = Projektwurzel.
    pub cwd: String,
    /// Kennung der Shell; leer = Standard.
    pub shell: String,
}

/// Letzter Stand eines Ziels.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Last {
    pub status: String,
    pub exit: Option<i32>,
    pub ms: u64,
    /// Unix-Zeit (Sekunden).
    pub at: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TestMark {
    pub suite: String,
    pub name: String,
    pub status: Status,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Project {
    pub root: PathBuf,
    /// Zuletzt benutzt (Unix-Sekunden).
    pub used: i64,
    pub last_target: String,
    pub configs: Vec<Config>,
    /// Ziel-Kennung → Shell.
    pub shells: BTreeMap<String, String>,
    pub results: BTreeMap<String, Last>,
    pub tests: BTreeMap<String, Vec<TestMark>>,
    /// Ziel-Kennung → Fingerabdruck beim letzten Lauf durch den Nutzer bzw. beim ersten Erkennen (`start::fingerprint`).
    pub seen: BTreeMap<String, String>,
    /// Die Ziele des Projekts wurden schon einmal erkannt: neue bekommen keinen Fingerabdruck mehr von selbst.
    pub scanned: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Store {
    pub projects: Vec<Project>,
}

fn same(a: &Path, b: &Path) -> bool {
    crate::lsp::trust::within(a, b) && crate::lsp::trust::within(b, a)
}

impl Store {
    pub fn load(data: &Path) -> Store {
        crate::state::load_json(&data.join(FILE)).unwrap_or_default()
    }

    pub fn save(&self, data: &Path) {
        crate::state::save_json(&data.join(FILE), self);
    }

    pub fn project(&self, root: &Path) -> Option<&Project> {
        self.projects.iter().find(|p| same(&p.root, root))
    }

    /// Eintrag zum Ändern (angelegt, falls neu); wirft das am längsten unbenutzte Projekt weg, wenn es zu viele sind –
    /// nie eines mit eigenen Konfigurationen.
    pub fn project_mut(&mut self, root: &Path, now: i64) -> &mut Project {
        let i = match self.projects.iter().position(|p| same(&p.root, root)) {
            Some(i) => i,
            None => {
                while self.projects.len() >= MAX_PROJECTS {
                    let Some(old) = (0..self.projects.len()).filter(|i| self.projects[*i].configs.is_empty()).min_by_key(|i| self.projects[*i].used) else { break };
                    self.projects.remove(old);
                }
                self.projects.push(Project { root: root.to_path_buf(), ..Default::default() });
                self.projects.len() - 1
            }
        };
        let p = &mut self.projects[i];
        p.used = now;
        p
    }
}

impl Project {
    pub fn set_tests(&mut self, target: &str, cases: &[Case]) {
        self.tests.insert(target.to_string(), cases.iter().filter(|c| c.status != Status::Unknown).take(MAX_TESTS).map(|c| TestMark { suite: c.suite.clone(), name: c.name.clone(), status: c.status }).collect());
    }

    /// Gemerkten Stand in statisch gefundene Tests übernehmen.
    pub fn apply_tests(&self, target: &str, cases: &mut [Case]) {
        let Some(m) = self.tests.get(target) else { return };
        let by: std::collections::HashMap<&str, &TestMark> = m.iter().map(|t| (t.name.as_str(), t)).collect();
        for c in cases.iter_mut().filter(|c| c.status == Status::Unknown) {
            if let Some(t) = by.get(c.name.as_str()).filter(|t| t.suite == c.suite || c.suite.is_empty() || t.suite.is_empty()) {
                c.status = t.status;
            }
        }
    }
}

impl Config {
    /// Als Ziel. `data` = `run.json` (Quelle).
    pub fn target(&self, root: &Path, data: &Path) -> Target {
        let raw = Raw { command: self.command.clone(), args: self.args.clone(), cwd: (!self.cwd.trim().is_empty()).then(|| self.cwd.clone()), env: self.env.clone().into_iter().collect(), ..Default::default() };
        let mut t = Target::new(Kind::Config, Role::Run, ".", &self.name, &data.join(FILE), super::vscode::preview(std::slice::from_ref(&raw), root));
        t.template = Some(Template { steps: vec![raw], inputs: Vec::new() });
        t.shell = (!self.shell.is_empty()).then(|| self.shell.clone());
        if self.command.trim().is_empty() {
            t.disabled = Some(("Kein Befehl eingetragen.".into(), "No command entered.".into()));
        }
        t
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projects_are_limited_and_survive_a_reload() {
        let d = std::env::temp_dir().join(format!("pd-run-store-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let root = |i: usize| if cfg!(windows) { PathBuf::from(format!(r"C:\p{i}")) } else { PathBuf::from(format!("/p{i}")) };
        let mut s = Store::default();
        s.project_mut(&root(0), 1).configs.push(Config { name: "c".into(), command: "x".into(), ..Default::default() });
        for i in 1..MAX_PROJECTS + 5 {
            s.project_mut(&root(i), i as i64 + 1).last_target = format!("t{i}");
        }
        assert_eq!(s.projects.len(), MAX_PROJECTS);
        assert!(s.project(&root(0)).is_some(), "eigene Konfigurationen bleiben");
        assert!(s.project(&root(1)).is_none() && s.project(&root(MAX_PROJECTS + 4)).is_some());
        s.save(&d);
        assert_eq!(Store::load(&d), s);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn test_marks_and_config_targets() {
        let mut p = Project::default();
        let c = |n: &str, s| Case { name: n.into(), status: s, output: "geheim".into(), ..Default::default() };
        p.set_tests("t", &[c("a", Status::Failed), c("b", Status::Unknown)]);
        assert!(!serde_json::to_string(&p).unwrap().contains("geheim"), "ohne Ausgabe");
        let mut v = vec![c("a", Status::Unknown), c("b", Status::Unknown)];
        p.apply_tests("t", &mut v);
        assert_eq!((v[0].status, v[1].status), (Status::Failed, Status::Unknown));
        let t = Config { name: "n".into(), command: "tool".into(), args: vec!["${file}".into()], shell: "cmd".into(), ..Default::default() }.target(Path::new("r"), Path::new("d"));
        assert_eq!((t.id.as_str(), t.command_text(), t.shell.as_deref()), ("config:.:n", "tool ${file}".to_string(), Some("cmd")));
    }
}
