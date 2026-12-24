//! Lauf-Ziele eines Projekts (#369), rein statisch aus Dateien gelesen: Cargo, npm/pnpm/yarn/bun, .NET, Go, Maven,
//! Gradle, CMake-Presets, Makefile, Composer, Rake, just, Taskfile, Deno, Python, Docker. Startet nie ein Programm und
//! folgt keiner Verknüpfung aus dem Projekt hinaus. Nur im Hintergrund aufrufen (Plattenzugriff).

use super::parse::{self, attr, read_in, Toml, Xml, XmlReader, MAX_MANIFEST};
use super::{valid_name, Arg, Kind, Prog, Role, Step, Target, TestTool};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Tiefe unter der Wurzel, in der Manifeste gesucht werden.
pub const MAX_DEPTH: usize = 4;
/// Grenzen gegen riesige Projekte.
const MAX_DIRS: usize = 3000;
const MAX_ENTRIES: usize = 60_000;
pub const MAX_TARGETS: usize = 2000;

/// Ordner, die nie durchsucht werden.
pub fn skip_dir(name: &str) -> bool {
    name.starts_with('.') || matches!(name, "node_modules" | "target" | "vendor" | "bin" | "obj" | "dist" | "out" | "__pycache__" | "venv" | "env" | "site-packages" | "bower_components" | "Pods")
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scan {
    pub targets: Vec<Target>,
    /// Grenzen erreicht: Liste unvollständig.
    pub truncated: bool,
}

/// Dateien, die ein Manifest sein können, je Ordner.
struct Dir {
    path: PathBuf,
    /// Relativ zur Wurzel mit `/`, `.` = Wurzel.
    rel: String,
    files: Vec<String>,
}

impl Dir {
    fn has(&self, n: &str) -> bool {
        self.files.iter().any(|f| f == n)
    }
    /// Erste vorhandene Datei aus `names`.
    fn first(&self, names: &[&str]) -> Option<PathBuf> {
        names.iter().find(|n| self.has(n)).map(|n| self.path.join(n))
    }
}

/// Relativer Pfad mit `/` (`.` für die Wurzel).
pub fn rel(root: &Path, p: &Path) -> String {
    let s = p.strip_prefix(root).map(|r| r.to_string_lossy().replace('\\', "/")).unwrap_or_default();
    if s.is_empty() { ".".into() } else { s }
}

fn walk(root: &Path, truncated: &mut bool) -> Vec<Dir> {
    let mut out = Vec::new();
    let mut queue = std::collections::VecDeque::from([(root.to_path_buf(), 0usize)]);
    let mut entries = 0usize;
    while let Some((p, depth)) = queue.pop_front() {
        if out.len() >= MAX_DIRS || entries >= MAX_ENTRIES {
            *truncated = true;
            break;
        }
        let Ok(rd) = std::fs::read_dir(&p) else { continue };
        let mut files = Vec::new();
        let mut dirs = Vec::new();
        for e in rd.flatten() {
            entries += 1;
            if entries >= MAX_ENTRIES {
                break;
            }
            let name = e.file_name().to_string_lossy().to_string();
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                if depth < MAX_DEPTH && !skip_dir(&name) {
                    dirs.push(e.path());
                }
            } else {
                files.push(name);
            }
        }
        files.sort();
        dirs.sort();
        queue.extend(dirs.into_iter().map(|d| (d, depth + 1)));
        out.push(Dir { rel: rel(root, &p), path: p, files });
    }
    out
}

/// Alle Ziele unter `root`. `temp` = Ordner für Testberichte.
pub fn scan(root: &Path, temp: &Path) -> Scan {
    let mut s = Scan::default();
    let dirs = walk(root, &mut s.truncated);
    let mut cx = Cx { root, temp, dirs: &dirs, out: Vec::new() };
    for d in &dirs {
        cx.cargo(d);
        cx.node(d);
        cx.deno(d);
        cx.dotnet(d);
        cx.go(d);
        cx.maven(d);
        cx.gradle(d);
        cx.cmake(d);
        cx.make(d);
        cx.composer(d);
        cx.rake(d);
        cx.just(d);
        cx.taskfile(d);
        cx.python(d);
        cx.docker(d);
        if cx.out.len() > MAX_TARGETS {
            break;
        }
    }
    let mut out = cx.out;
    out.extend(super::vscode::scan(root));
    let mut seen = BTreeSet::new();
    out.retain(|t| seen.insert(t.id.clone()));
    if out.len() > MAX_TARGETS {
        out.truncate(MAX_TARGETS);
        s.truncated = true;
    }
    s.targets = out;
    s
}

/// Nächstes Paket (Gruppe) über der aktiven Datei: seine Ziele stehen in der Auswahl oben.
pub fn package_of(root: &Path, targets: &[Target], file: &Path) -> Option<String> {
    let r = rel(root, file.parent()?);
    targets.iter().map(|t| t.group.as_str()).filter(|g| *g == "." || r == **g || r.starts_with(&format!("{g}/"))).max_by_key(|g| if *g == "." { 0 } else { g.len() }).map(str::to_string)
}

struct Cx<'a> {
    root: &'a Path,
    temp: &'a Path,
    dirs: &'a [Dir],
    out: Vec<Target>,
}

impl Cx<'_> {
    fn read(&self, p: &Path) -> Option<String> {
        read_in(self.root, p, MAX_MANIFEST)
    }

    fn add(&mut self, kind: Kind, role: Role, d: &Dir, name: &str, src: &Path, prog: Prog, args: &[&str]) -> Option<&mut Target> {
        if !valid_name(name) {
            return None;
        }
        self.out.push(Target::new(kind, role, &d.rel, name, src, vec![Step::new(prog, args, &d.path)]));
        self.out.last_mut()
    }

    fn cargo(&mut self, d: &Dir) {
        let Some(src) = d.first(&["Cargo.toml"]) else { return };
        let Some(t) = self.read(&src).map(|s| parse::toml(&s)) else { return };
        let cargo = || Prog::tool("cargo");
        if let Some(pkg) = t.at(&["package", "name"]).and_then(Toml::str).map(str::to_string) {
            let auto = |k: &str| t.at(&["package", k]) != Some(&Toml::Bool(false));
            let mut bins: Vec<String> = t.get("bin").map(Toml::list).unwrap_or_default().iter().filter_map(|b| b.get("name")?.str().map(str::to_string)).collect();
            if auto("autobins") {
                let has_main_entry = t.get("bin").map(Toml::list).unwrap_or_default().iter().any(|b| b.get("path").and_then(Toml::str).is_some_and(|p| p.replace('\\', "/") == "src/main.rs"));
                if d.path.join("src").join("main.rs").is_file() && !has_main_entry {
                    bins.insert(0, pkg.clone());
                }
                bins.extend(auto_rs(&d.path.join("src").join("bin")));
            }
            let mut ex: Vec<String> = t.get("example").map(Toml::list).unwrap_or_default().iter().filter_map(|b| b.get("name")?.str().map(str::to_string)).collect();
            if auto("autoexamples") {
                ex.extend(auto_rs(&d.path.join("examples")));
            }
            dedup(&mut bins);
            dedup(&mut ex);
            for b in &bins {
                self.add(Kind::Cargo, Role::Run, d, b, &src, cargo(), &["run", "--bin", b]);
            }
            for e in &ex {
                self.add(Kind::Cargo, Role::Run, d, &format!("example {e}"), &src, cargo(), &["run", "--example", e]);
            }
        }
        self.add(Kind::Cargo, Role::Build, d, "cargo build", &src, cargo(), &["build"]);
        if let Some(t) = self.add(Kind::Cargo, Role::Test, d, "cargo test", &src, cargo(), &["test"]) {
            t.test = Some(TestTool::Cargo);
        }
    }

    /// Paketmanager nach Sperrdatei (dieser Ordner oder ein Ordner darüber bis zur Wurzel), sonst `packageManager`.
    fn package_manager(&self, d: &Dir, pkg: &Value) -> &'static str {
        let mut dir = Some(d.path.as_path());
        while let Some(p) = dir {
            if let Some(x) = self.dirs.iter().find(|x| x.path == p) {
                for (f, pm) in [("pnpm-lock.yaml", "pnpm"), ("yarn.lock", "yarn"), ("bun.lock", "bun"), ("bun.lockb", "bun"), ("package-lock.json", "npm"), ("npm-shrinkwrap.json", "npm")] {
                    if x.has(f) {
                        return pm;
                    }
                }
            }
            if p == self.root {
                break;
            }
            dir = p.parent();
        }
        let named = pkg.get("packageManager").and_then(Value::as_str).unwrap_or("");
        ["pnpm", "yarn", "bun"].into_iter().find(|n| named.starts_with(&format!("{n}@"))).unwrap_or("npm")
    }

    fn node(&mut self, d: &Dir) {
        let Some(src) = d.first(&["package.json"]) else { return };
        let Some(v) = self.read(&src).and_then(|s| serde_json::from_str::<Value>(&s).ok()) else { return };
        let pm = self.package_manager(d, &v);
        for (name, _) in v.get("scripts").and_then(Value::as_object).into_iter().flatten() {
            let role = match name.split([':', '-', '_']).next().unwrap_or("") {
                "test" => Role::Test,
                "build" => Role::Build,
                "start" | "dev" | "serve" => Role::Run,
                _ => Role::Script,
            };
            self.add(Kind::Npm, role, d, name, &src, Prog::tool(pm), &["run", name]);
        }
        let dep = |n: &str| ["dependencies", "devDependencies"].iter().any(|k| v.get(k).and_then(|x| x.get(n)).is_some());
        // Der Paketmanager startet das Werkzeug des Projekts; `--no` lädt nie etwas nach.
        let exec: &[&str] = match pm {
            "pnpm" => &["exec"],
            "yarn" => &["run"],
            "bun" => &["x", "--no-install"],
            _ => &["exec", "--no", "--"],
        };
        if dep("vitest") {
            let out = super::report::out_file(self.temp, &src, "vitest", "xml");
            let mut a = exec.to_vec();
            a.extend(["vitest", "run", "--reporter=default", "--reporter=junit"]);
            if let Some(t) = self.add(Kind::Npm, Role::Test, d, "vitest", &src, Prog::tool(pm), &a) {
                t.steps[0].args.push(Arg::Pre("--outputFile.junit=".into(), out));
                t.test = Some(TestTool::Vitest);
            }
        }
        if dep("jest") {
            let out = super::report::out_file(self.temp, &src, "jest", "json");
            let mut a = exec.to_vec();
            a.extend(["jest", "--json"]);
            if let Some(t) = self.add(Kind::Npm, Role::Test, d, "jest", &src, Prog::tool(pm), &a) {
                t.steps[0].args.push(Arg::Pre("--outputFile=".into(), out));
                t.test = Some(TestTool::Jest);
            }
        }
    }

    fn deno(&mut self, d: &Dir) {
        let Some(src) = d.first(&["deno.json", "deno.jsonc"]) else { return };
        let Some(v) = self.read(&src).and_then(|s| parse::jsonc(&s)) else { return };
        for (name, _) in v.get("tasks").and_then(Value::as_object).into_iter().flatten() {
            self.add(Kind::Deno, Role::Script, d, name, &src, Prog::tool("deno"), &["task", name]);
        }
    }

    fn dotnet(&mut self, d: &Dir) {
        for f in &d.files {
            let l = f.to_ascii_lowercase();
            let src = d.path.join(f);
            if l.ends_with(".sln") || l.ends_with(".slnx") {
                self.add(Kind::Dotnet, Role::Build, d, &format!("build {f}"), &src, Prog::tool("dotnet"), &["build", f]);
            }
            if ![".csproj", ".fsproj", ".vbproj"].iter().any(|e| l.ends_with(e)) {
                continue;
            }
            let Some(p) = self.read(&src).map(|s| dotnet_project(&s)) else { continue };
            let stem = src.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
            if p.test {
                let out = super::report::out_file(self.temp, &src, "dotnet", "trx");
                if let Some(t) = self.add(Kind::Dotnet, Role::Test, d, &format!("test {stem}"), &src, Prog::tool("dotnet"), &["test", f]) {
                    dotnet_report(t, &out);
                    t.test = Some(TestTool::Dotnet);
                }
            } else if p.exe {
                self.add(Kind::Dotnet, Role::Run, d, &stem, &src, Prog::tool("dotnet"), &["run", "--project", f]);
            }
            self.add(Kind::Dotnet, Role::Build, d, &format!("build {f}"), &src, Prog::tool("dotnet"), &["build", f]);
        }
    }

    fn go(&mut self, d: &Dir) {
        let Some(src) = d.first(&["go.mod"]) else { return };
        // `package main` in diesem Modul (Unterordner mit eigenem go.mod gehören nicht dazu).
        let other: Vec<&Path> = self.dirs.iter().filter(|x| x.path != d.path && x.has("go.mod") && x.path.starts_with(&d.path)).map(|x| x.path.as_path()).collect();
        let mut mains = Vec::new();
        let mut tests = false;
        for x in self.dirs.iter().filter(|x| x.path.starts_with(&d.path) && !other.iter().any(|o| x.path.starts_with(o))) {
            tests |= x.files.iter().any(|f| f.ends_with("_test.go"));
            let main = x.files.iter().filter(|f| f.ends_with(".go") && !f.ends_with("_test.go")).take(50).any(|f| self.read(&x.path.join(f)).is_some_and(|s| go_package(&s) == Some("main")));
            if main {
                mains.push(rel(&d.path, &x.path));
            }
        }
        for m in mains {
            let (name, arg) = if m == "." { (d.path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| ".".into()), ".".to_string()) } else { (m.clone(), format!("./{m}")) };
            self.add(Kind::Go, Role::Run, d, &name, &src, Prog::tool("go"), &["run", &arg]);
        }
        self.add(Kind::Go, Role::Build, d, "go build", &src, Prog::tool("go"), &["build", "./..."]);
        if tests && let Some(t) = self.add(Kind::Go, Role::Test, d, "go test", &src, Prog::tool("go"), &["test", "-v", "./..."]) {
            t.test = Some(TestTool::Go);
        }
    }

    fn maven(&mut self, d: &Dir) {
        let Some(src) = d.first(&["pom.xml"]) else { return };
        let text = self.read(&src).unwrap_or_default();
        let prog = wrapper(self.root, &d.path, "mvnw", "mvnw.cmd").map(Prog::File).unwrap_or_else(|| Prog::tool("mvn"));
        for (g, role) in [("compile", Role::Build), ("package", Role::Build), ("test", Role::Test)] {
            if let Some(t) = self.add(Kind::Maven, role, d, &format!("mvn {g}"), &src, prog.clone(), &[g])
                && role == Role::Test
            {
                t.test = Some(TestTool::Maven);
            }
        }
        if text.contains("spring-boot-maven-plugin") {
            self.add(Kind::Maven, Role::Run, d, "mvn spring-boot:run", &src, prog.clone(), &["spring-boot:run"]);
        }
        if text.contains("quarkus-maven-plugin") {
            self.add(Kind::Maven, Role::Run, d, "mvn quarkus:dev", &src, prog, &["quarkus:dev"]);
        }
    }

    fn gradle(&mut self, d: &Dir) {
        let Some(src) = d.first(&["build.gradle.kts", "build.gradle"]) else { return };
        let text = self.read(&src).unwrap_or_default();
        let prog = wrapper(self.root, &d.path, "gradlew", "gradlew.bat").map(Prog::File).unwrap_or_else(|| Prog::tool("gradle"));
        let plugin = |n: &str| text.lines().map(str::trim).any(|l| !l.starts_with("//") && l.contains(n));
        if plugin("org.springframework.boot") {
            self.add(Kind::Gradle, Role::Run, d, "gradle bootRun", &src, prog.clone(), &["bootRun"]);
        }
        if text.lines().map(str::trim).any(|l| l == "application" || l == "`application`" || l.contains("'application'") || l.contains("\"application\"")) {
            self.add(Kind::Gradle, Role::Run, d, "gradle run", &src, prog.clone(), &["run"]);
        }
        self.add(Kind::Gradle, Role::Build, d, "gradle build", &src, prog.clone(), &["build"]);
        if let Some(t) = self.add(Kind::Gradle, Role::Test, d, "gradle test", &src, prog, &["test"]) {
            t.test = Some(TestTool::Gradle);
        }
    }

    fn cmake(&mut self, d: &Dir) {
        for f in ["CMakePresets.json", "CMakeUserPresets.json"] {
            if !d.has(f) {
                continue;
            }
            let src = d.path.join(f);
            let Some(v) = self.read(&src).and_then(|s| serde_json::from_str::<Value>(&s).ok()) else { continue };
            let names = |k: &str| -> Vec<String> {
                v.get(k).and_then(Value::as_array).into_iter().flatten().filter(|p| p.get("hidden").and_then(Value::as_bool) != Some(true)).filter_map(|p| p.get("name")?.as_str().map(str::to_string)).collect()
            };
            for n in names("configurePresets") {
                self.add(Kind::Cmake, Role::Build, d, &format!("configure {n}"), &src, Prog::tool("cmake"), &["--preset", &n]);
            }
            for n in names("buildPresets") {
                self.add(Kind::Cmake, Role::Build, d, &format!("build {n}"), &src, Prog::tool("cmake"), &["--build", "--preset", &n]);
            }
            for n in names("testPresets") {
                let out = super::report::out_file(self.temp, &src, &format!("ctest-{n}"), "xml");
                if let Some(t) = self.add(Kind::Cmake, Role::Test, d, &format!("ctest {n}"), &src, Prog::tool("ctest"), &["--preset", &n, "--output-junit"]) {
                    t.steps[0].args.push(Arg::Path(out));
                    t.test = Some(TestTool::Ctest);
                }
            }
        }
    }

    fn make(&mut self, d: &Dir) {
        let Some(src) = d.first(&["GNUmakefile", "makefile", "Makefile"]) else { return };
        let Some(text) = self.read(&src) else { return };
        for n in make_targets(&text) {
            let role = role_of_word(&n);
            self.add(Kind::Make, role, d, &n, &src, Prog::Tool(vec!["make".into(), "gmake".into(), "mingw32-make".into()]), &[&n]);
        }
    }

    fn composer(&mut self, d: &Dir) {
        if let Some(src) = d.first(&["composer.json"])
            && let Some(v) = self.read(&src).and_then(|s| serde_json::from_str::<Value>(&s).ok())
        {
            for (name, _) in v.get("scripts").and_then(Value::as_object).into_iter().flatten() {
                // Ereignisse von Composer (`post-install-cmd`) sind keine Ziele.
                if name.starts_with("pre-") || name.starts_with("post-") {
                    continue;
                }
                self.add(Kind::Composer, role_of_word(name), d, name, &src, Prog::tool("composer"), &["run-script", name]);
            }
        }
        if let Some(src) = d.first(&["phpunit.xml", "phpunit.xml.dist", "phpunit.dist.xml"])
            && d.path.join("vendor").join("bin").join("phpunit").is_file()
        {
            let out = super::report::out_file(self.temp, &src, "phpunit", "xml");
            if let Some(t) = self.add(Kind::Composer, Role::Test, d, "phpunit", &src, Prog::tool("php"), &[]) {
                t.steps[0].args = vec![Arg::Path(d.path.join("vendor").join("bin").join("phpunit")), "--log-junit".into(), Arg::Path(out)];
                t.test = Some(TestTool::Phpunit);
            }
        }
    }

    fn rake(&mut self, d: &Dir) {
        let Some(src) = d.first(&["Rakefile", "rakefile", "Rakefile.rb"]) else { return };
        let Some(text) = self.read(&src) else { return };
        for n in rake_tasks(&text) {
            self.add(Kind::Rake, role_of_word(&n), d, &n, &src, Prog::tool("rake"), &[&n]);
        }
    }

    fn just(&mut self, d: &Dir) {
        let Some(src) = d.first(&["justfile", "Justfile", ".justfile"]) else { return };
        let Some(text) = self.read(&src) else { return };
        for (n, needs_args) in just_recipes(&text) {
            if let Some(t) = self.add(Kind::Just, role_of_word(&n), d, &n, &src, Prog::tool("just"), &[&n])
                && needs_args
            {
                t.disabled = Some(("Das Rezept braucht Argumente – eine eigene Lauf-Konfiguration anlegen.".into(), "The recipe needs arguments – create your own run configuration.".into()));
            }
        }
    }

    fn taskfile(&mut self, d: &Dir) {
        let Some(src) = d.first(&["Taskfile.yml", "taskfile.yml", "Taskfile.yaml", "taskfile.yaml", "Taskfile.dist.yml", "Taskfile.dist.yaml"]) else { return };
        let Some(text) = self.read(&src) else { return };
        for n in yaml_keys_under(&text, "tasks", Some("internal")) {
            self.add(Kind::Taskfile, role_of_word(&n), d, &n, &src, Prog::tool("task"), &[&n]);
        }
    }

    fn python(&mut self, d: &Dir) {
        let Some(src) = d.first(&["pytest.ini", "pyproject.toml", "tox.ini", "setup.cfg", "conftest.py"]) else { return };
        let used = d.has("pytest.ini") || d.has("conftest.py") || self.read(&src).is_some_and(|t| t.contains("pytest"));
        if !used {
            return;
        }
        let out = super::report::out_file(self.temp, &src, "pytest", "xml");
        if let Some(t) = self.add(Kind::Python, Role::Test, d, "pytest", &src, super::file::python(), &["-m", "pytest"]) {
            t.steps[0].args.push(Arg::Pre("--junitxml=".into(), out));
            t.test = Some(TestTool::Pytest);
        }
    }

    fn docker(&mut self, d: &Dir) {
        if let Some(src) = d.first(&["Dockerfile"]) {
            let tag: String = d.path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
            let tag = tag.trim_matches('-').to_string();
            let tag = if tag.is_empty() { "app".to_string() } else { tag };
            self.add(Kind::Docker, Role::Build, d, "docker build", &src, Prog::tool("docker"), &["build", "-t", &tag, "."]);
        }
        if let Some(src) = d.first(&["compose.yaml", "compose.yml", "docker-compose.yml", "docker-compose.yaml"]) {
            self.add(Kind::Docker, Role::Run, d, "compose up", &src, Prog::tool("docker"), &["compose", "up"]);
            self.add(Kind::Docker, Role::Build, d, "compose build", &src, Prog::tool("docker"), &["compose", "build"]);
        }
    }
}

fn dotnet_report(t: &mut Target, out: &Path) {
    let (dir, file) = (out.parent().unwrap_or(out).to_path_buf(), out.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
    t.steps[0].args.extend([Arg::from("--logger"), format!("trx;LogFileName={file}").into(), "--results-directory".into(), Arg::Path(dir)]);
}

fn dedup(v: &mut Vec<String>) {
    let mut seen = BTreeSet::new();
    v.retain(|x| seen.insert(x.clone()));
}

/// Automatisch erkannte Ziele von Cargo in `dir`: `x.rs` und `x/main.rs`.
fn auto_rs(dir: &Path) -> Vec<String> {
    let mut v = Vec::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten().take(2000) {
        let p = e.path();
        let n = e.file_name().to_string_lossy().to_string();
        if let Some(s) = n.strip_suffix(".rs") {
            v.push(s.to_string());
        } else if p.join("main.rs").is_file() {
            v.push(n);
        }
    }
    v.sort();
    v
}

/// Hülle (`gradlew`, `mvnw`) in diesem Ordner oder darüber bis zur Wurzel.
fn wrapper(root: &Path, dir: &Path, unix: &str, win: &str) -> Option<PathBuf> {
    let name = if cfg!(windows) { win } else { unix };
    let mut d = Some(dir);
    while let Some(p) = d {
        let f = p.join(name);
        if f.is_file() {
            return Some(f);
        }
        if p == root {
            break;
        }
        d = p.parent();
    }
    None
}

fn role_of_word(n: &str) -> Role {
    match n.split([':', '-', '_', '.', '/']).next().unwrap_or("") {
        "test" | "tests" | "check" => Role::Test,
        "build" | "all" | "compile" | "release" => Role::Build,
        "run" | "start" | "serve" | "dev" => Role::Run,
        _ => Role::Script,
    }
}

#[derive(Debug, Default, PartialEq)]
pub struct DotnetProject {
    pub exe: bool,
    pub test: bool,
}

pub fn dotnet_project(xml: &str) -> DotnetProject {
    let mut p = DotnetProject::default();
    let mut tag = String::new();
    for e in XmlReader::new(xml) {
        match e {
            Xml::Start { name, attrs, .. } => {
                if name == "Project" && attr(&attrs, "Sdk").is_some_and(|s| s.starts_with("Microsoft.NET.Sdk.Web") || s.starts_with("Microsoft.NET.Sdk.Worker") || s.starts_with("Microsoft.NET.Sdk.BlazorWebAssembly")) {
                    p.exe = true;
                }
                if name == "PackageReference" && attr(&attrs, "Include").is_some_and(|s| s.eq_ignore_ascii_case("Microsoft.NET.Test.Sdk")) {
                    p.test = true;
                }
                tag = name;
            }
            Xml::Text(t) => match tag.as_str() {
                "OutputType" if ["exe", "winexe"].contains(&t.trim().to_ascii_lowercase().as_str()) => p.exe = true,
                "IsTestProject" if t.trim().eq_ignore_ascii_case("true") => p.test = true,
                _ => {}
            },
            Xml::End(_) => tag.clear(),
        }
    }
    p
}

/// Name nach `package` in einer Go-Datei (Kommentare davor übergangen).
pub fn go_package(src: &str) -> Option<&str> {
    let mut block = false;
    for l in src.lines().take(500) {
        let mut l = l.trim();
        if block {
            match l.find("*/") {
                Some(i) => {
                    block = false;
                    l = l[i + 2..].trim();
                }
                None => continue,
            }
        }
        if l.starts_with("/*") {
            match l.find("*/") {
                Some(i) => l = l[i + 2..].trim(),
                None => {
                    block = true;
                    continue;
                }
            }
        }
        if l.is_empty() || l.starts_with("//") {
            continue;
        }
        return l.strip_prefix("package ").map(|r| r.split(|c: char| c.is_whitespace() || c == ';' || c == '/').next().unwrap_or("")).filter(|n| !n.is_empty());
    }
    None
}

/// Ziele eines Makefiles: `name:` am Zeilenanfang; keine Muster, Variablen, Spezialziele oder Dateien mit Endung.
pub fn make_targets(text: &str) -> Vec<String> {
    let mut v = Vec::new();
    let mut cont = false;
    for l in text.lines() {
        let was = cont;
        cont = l.trim_end().ends_with('\\');
        if was || l.starts_with(['\t', ' ', '#', '.']) {
            continue;
        }
        let Some(i) = l.find(':') else { continue };
        let rest = &l[i + 1..];
        if rest.starts_with('=') || rest.starts_with(":=") || l[..i].contains(['=', '$', '%', '"', '(']) {
            continue;
        }
        for n in l[..i].split_whitespace() {
            let file = Path::new(n).extension().is_some();
            if !file && n.chars().all(|c| c.is_alphanumeric() || "_-./+".contains(c)) {
                v.push(n.to_string());
            }
        }
    }
    dedup(&mut v);
    v
}

/// Aufgaben eines Rakefiles; Namensräume nach der Einrückung ihres `end`.
pub fn rake_tasks(text: &str) -> Vec<String> {
    let word = |s: &str| -> Option<String> {
        let s = s.trim_start_matches(['(', ' ']);
        let s = s.strip_prefix(':').unwrap_or(s);
        let (q, s) = match s.chars().next()? {
            c @ ('"' | '\'') => (Some(c), &s[1..]),
            _ => (None, s),
        };
        let end = match q {
            Some(q) => s.find(q)?,
            None => s.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(s.len()),
        };
        (end > 0).then(|| s[..end].to_string())
    };
    let mut ns: Vec<(usize, String)> = Vec::new();
    let mut v = Vec::new();
    for l in text.lines() {
        let t = l.trim_start();
        let ind = l.len() - t.len();
        if t.trim_end() == "end" {
            if ns.last().is_some_and(|(i, _)| *i == ind) {
                ns.pop();
            }
        } else if let Some(r) = t.strip_prefix("namespace ").or_else(|| t.strip_prefix("namespace(")) {
            if let Some(n) = word(r) {
                ns.push((ind, n));
            }
        } else if let Some(r) = t.strip_prefix("task ").or_else(|| t.strip_prefix("task(")) {
            if let Some(n) = word(r) {
                v.push(ns.iter().map(|(_, n)| n.as_str()).chain([n.as_str()]).collect::<Vec<_>>().join(":"));
            }
        } else if t.starts_with("Rake::TestTask.new") {
            v.push(ns.iter().map(|(_, n)| n.as_str()).chain(["test"]).collect::<Vec<_>>().join(":"));
        }
    }
    dedup(&mut v);
    v
}

/// Rezepte eines justfiles: (Name, braucht Argumente). Private (`_x`, `[private]`) fehlen.
pub fn just_recipes(text: &str) -> Vec<(String, bool)> {
    let mut v: Vec<(String, bool)> = Vec::new();
    let mut private = false;
    for l in text.lines() {
        if l.starts_with('[') {
            private |= l.contains("private");
            continue;
        }
        if l.trim().is_empty() || l.starts_with([' ', '\t', '#']) {
            continue;
        }
        let l = l.strip_prefix('@').unwrap_or(l);
        let n: String = l.chars().take_while(|c| c.is_alphanumeric() || matches!(c, '_' | '-')).collect();
        let was_private = std::mem::take(&mut private);
        // Doppelpunkt außerhalb von Anführungszeichen, kein `:=`.
        let mut q = None;
        let colon = l.char_indices().find(|(_, c)| {
            match (q, *c) {
                (Some(x), c) if x == c => q = None,
                (None, '"' | '\'') => q = Some(*c),
                (None, ':') => return true,
                _ => {}
            }
            false
        });
        let Some((i, _)) = colon else { continue };
        if n.is_empty() || l[i..].starts_with(":=") || n.starts_with('_') || was_private || ["set", "alias", "export", "import", "mod"].contains(&n.as_str()) {
            continue;
        }
        let params = l[n.len()..i].trim();
        let mut needs = false;
        let mut in_q = None;
        let mut word = String::new();
        for c in params.chars().chain([' ']) {
            match (in_q, c) {
                (Some(x), c) if x == c => in_q = None,
                (None, '"' | '\'') => in_q = Some(c),
                (None, ' ') => {
                    needs |= !word.is_empty() && !word.contains('=') && !word.starts_with('*');
                    word.clear();
                    continue;
                }
                _ => {}
            }
            word.push(c);
        }
        v.push((n, needs));
    }
    v
}

/// Schlüssel direkt unter `top:` einer YAML-Datei (nur Blockform); mit `<skip_if>: true` darunter weggelassen.
pub fn yaml_keys_under(text: &str, top: &str, skip_if: Option<&str>) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    let mut inside = false;
    let mut level = None;
    for l in text.lines() {
        let t = l.trim_start_matches(' ');
        let ind = l.len() - t.len();
        if t.trim().is_empty() || t.starts_with('#') {
            continue;
        }
        if ind == 0 {
            inside = t.trim_end().strip_suffix(':') == Some(top);
            level = None;
            continue;
        }
        if !inside {
            continue;
        }
        let lv = *level.get_or_insert(ind);
        if ind == lv {
            let (k, q) = match t.chars().next() {
                Some(q @ ('"' | '\'')) => (t[1..].split(q).next().unwrap_or(""), true),
                // Namen dürfen `:` enthalten (`build:prod:`); der Schlüssel endet am `:` vor Leerraum/Ende.
                _ => (t.find(": ").map(|i| &t[..i]).or_else(|| t.trim_end().strip_suffix(':')).unwrap_or(""), false),
            };
            if !k.is_empty() && (q || !k.starts_with('-')) && !k.contains('*') {
                v.push(k.to_string());
            }
        } else if ind > lv && skip_if.is_some_and(|s| t.strip_prefix(s).is_some_and(|r| r.trim().trim_start_matches(':').trim() == "true")) {
            v.pop();
        }
    }
    v
}

#[cfg(test)]
#[path = "detect_tests.rs"]
mod tests;
