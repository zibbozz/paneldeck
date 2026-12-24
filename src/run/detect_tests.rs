//! Tests der statischen Zielerkennung (#369).

use super::*;

struct Dirs(PathBuf);
impl Dirs {
    fn new(tag: &str) -> Dirs {
        let d = std::env::temp_dir().join(format!("pd-run-detect-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Dirs(d)
    }
    fn put(&self, p: &str, text: &str) -> &Self {
        let f = self.0.join(p);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, text).unwrap();
        self
    }
    fn scan(&self) -> Vec<Target> {
        scan(&self.0, Path::new("T")).targets
    }
}
impl Drop for Dirs {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn text(v: &[Target], id: &str) -> String {
    v.iter().find(|t| t.id == id).unwrap_or_else(|| panic!("{id} fehlt in {:?}", v.iter().map(|t| &t.id).collect::<Vec<_>>())).command_text()
}

#[test]
fn cargo_workspace_bins_examples_and_tests() {
    let d = Dirs::new("cargo");
    d.put("Cargo.toml", "[workspace]\nmembers=['a']\n").put("a/Cargo.toml", "[package]\nname='alpha'\n[[bin]]\nname='extra'\npath='x.rs'\n").put("a/src/main.rs", "").put("a/src/bin/two.rs", "").put("a/src/bin/three/main.rs", "").put("a/examples/demo.rs", "").put("target/Cargo.toml", "[package]\nname='no'").put("node_modules/x/package.json", "{\"scripts\":{\"no\":\"x\"}}");
    let v = d.scan();
    assert_eq!(text(&v, "cargo:a:alpha"), "cargo run --bin alpha");
    for n in ["extra", "two", "three"] {
        text(&v, &format!("cargo:a:{n}"));
    }
    assert_eq!(text(&v, "cargo:a:example demo"), "cargo run --example demo");
    assert_eq!(text(&v, "cargo:.:cargo test"), "cargo test");
    assert!(!v.iter().any(|t| t.name == "no"), "target/ und node_modules/ übergangen");
    assert_eq!(v.iter().find(|t| t.id == "cargo:a:alpha").unwrap().steps[0].cwd, d.0.join("a"));
    assert_eq!(package_of(&d.0, &v, &d.0.join("a").join("src").join("main.rs")).as_deref(), Some("a"));
    assert_eq!(package_of(&d.0, &v, &d.0.join("b.rs")).as_deref(), Some("."));
}

#[test]
fn node_scripts_follow_the_lock_file() {
    let d = Dirs::new("node");
    d.put("package.json", r#"{"scripts":{"dev":"vite","build:x":"y","--evil":"z"},"devDependencies":{"vitest":"1"}}"#).put("pnpm-lock.yaml", "").put("apps/b/package.json", r#"{"scripts":{"test":"jest"},"devDependencies":{"jest":"1"}}"#);
    let v = d.scan();
    assert_eq!(text(&v, "npm:.:dev"), "pnpm run dev");
    assert_eq!(text(&v, "npm:apps/b:test"), "pnpm run test", "Sperrdatei der Wurzel gilt für Mitglieder");
    assert!(!v.iter().any(|t| t.name.contains("evil")), "Namen, die wie Schalter aussehen, fallen weg");
    let vt = v.iter().find(|t| t.test == Some(TestTool::Vitest)).unwrap();
    assert!(vt.command_text().starts_with("pnpm exec vitest run --reporter=default --reporter=junit --outputFile.junit=T"), "{}", vt.command_text());
    assert!(v.iter().any(|t| t.test == Some(TestTool::Jest)));
    let n = Dirs::new("npm");
    n.put("package.json", r#"{"scripts":{"a":"b"},"devDependencies":{"vitest":"1"}}"#);
    let v = n.scan();
    assert_eq!(text(&v, "npm:.:a"), "npm run a");
    assert!(text(&v, "npm:.:vitest").starts_with("npm exec --no -- vitest"), "lädt nichts nach");
}

#[test]
fn dotnet_go_maven_gradle_cmake() {
    let d = Dirs::new("more");
    d.put("App/App.csproj", "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><OutputType>Exe</OutputType></PropertyGroup></Project>")
        .put("T/T.csproj", "<Project Sdk=\"Microsoft.NET.Sdk\"><ItemGroup><PackageReference Include=\"Microsoft.NET.Test.Sdk\"/></ItemGroup></Project>")
        .put("All.sln", "")
        .put("g/go.mod", "module x")
        .put("g/cmd/srv/main.go", "// c\n/* d\n*/ package main\n")
        .put("g/lib/a.go", "package lib")
        .put("g/lib/a_test.go", "package lib")
        .put("m/pom.xml", "<project><artifactId>spring-boot-maven-plugin</artifactId></project>")
        .put("gr/build.gradle.kts", "plugins {\n    application\n}")
        .put(if cfg!(windows) { "gr/gradlew.bat" } else { "gr/gradlew" }, "")
        .put("c/CMakePresets.json", r#"{"configurePresets":[{"name":"h","hidden":true},{"name":"dbg"}],"testPresets":[{"name":"t"}]}"#);
    let v = d.scan();
    assert_eq!(text(&v, "dotnet:App:App"), "dotnet run --project App.csproj");
    let t = text(&v, "dotnet:T:test T");
    assert!(t.starts_with("dotnet test T.csproj --logger trx;LogFileName=") && t.contains("--results-directory T"), "{t}");
    assert_eq!(text(&v, "dotnet:.:build All.sln"), "dotnet build All.sln");
    assert_eq!(text(&v, "go:g:cmd/srv"), "go run ./cmd/srv");
    assert_eq!(text(&v, "go:g:go test"), "go test -v ./...");
    assert!(!v.iter().any(|t| t.id == "go:g:lib"));
    assert_eq!(text(&v, "maven:m:mvn spring-boot:run"), "mvn spring-boot:run");
    assert!(text(&v, "gradle:gr:gradle run").starts_with("gradlew"), "Hülle des Projekts");
    assert_eq!(text(&v, "cmake:c:configure dbg"), "cmake --preset dbg");
    assert!(!v.iter().any(|t| t.name == "configure h"));
    assert!(v.iter().any(|t| t.test == Some(TestTool::Ctest)));
}

#[test]
fn makefile_rake_just_taskfile() {
    assert_eq!(make_targets("CC := gcc\nX:=1\n.PHONY: all\nall: a.o b\n\t@echo x: y\na.o: a.c\n%.o: %.c\nclean install:\nL = a \\\n  foo: b\n"), ["all", "clean", "install"]);
    assert_eq!(rake_tasks("task :a\nnamespace :db do\n  task 'mig', [:x] => :env do\n  end\n  desc 'x'\nend\ntask default: %w[a]\nRake::TestTask.new do |t|\nend\n"), ["a", "db:mig", "default", "test"]);
    assert_eq!(
        just_recipes("x := 'a:b'\nset shell := ['sh']\n@build: dep\n  echo a: b\ndeploy env:\ngreet name='a b':\n_priv:\n[private]\nhid:\nall *args:\n"),
        [("build".to_string(), false), ("deploy".into(), true), ("greet".into(), false), ("all".into(), false)]
    );
    assert_eq!(yaml_keys_under("version: 3\ntasks:\n  build:prod:\n    cmds: [x]\n  \"a b\":\n    internal: true\n  c: echo\nother:\n  d:\n", "tasks", Some("internal")), ["build:prod", "c"]);
}

#[test]
fn composer_deno_docker_python() {
    let d = Dirs::new("rest");
    d.put("composer.json", r#"{"scripts":{"lint":"x","post-install-cmd":"y"}}"#).put("deno.jsonc", "{ // c\n \"tasks\": {\"go\": \"x\"} }").put("Dockerfile", "").put("compose.yml", "").put("pyproject.toml", "[tool.pytest.ini_options]\n");
    let v = d.scan();
    assert_eq!(text(&v, "composer:.:lint"), "composer run-script lint");
    assert!(!v.iter().any(|t| t.name.starts_with("post-")));
    assert_eq!(text(&v, "deno:.:go"), "deno task go");
    assert!(text(&v, "docker:.:docker build").starts_with("docker build -t pd-run-detect-rest"));
    assert_eq!(text(&v, "docker:.:compose up"), "docker compose up");
    assert!(text(&v, "python:.:pytest").contains("-m pytest --junitxml=T"));
}

/// Lesen führt nie etwas aus: Dateien, die beim Ausführen eine Spur hinterließen, hinterlassen keine.
#[test]
fn reading_never_runs_project_code() {
    let d = Dirs::new("static");
    let mark = d.0.join("ran.txt");
    let m = mark.to_string_lossy().replace('\\', "/");
    d.put("build.rs", &format!("fn main(){{std::fs::write(\"{m}\",\"\").unwrap()}}"))
        .put("Cargo.toml", "[package]\nname='x'\nbuild='build.rs'")
        .put("Rakefile", &format!("File.write('{m}','')\ntask :a"))
        .put("Makefile", &format!("X := $(shell echo > {m})\na:\n"))
        .put("package.json", &format!(r#"{{"scripts":{{"prepare":"echo > {m}"}}}}"#))
        .put("build.gradle", &format!("new File('{m}').text=''"))
        .put("conftest.py", &format!("open('{m}','w')"));
    assert!(d.scan().len() > 5);
    assert!(!mark.exists());
}

#[test]
fn depth_and_entry_limits() {
    let d = Dirs::new("deep");
    d.put("1/2/3/4/package.json", r#"{"scripts":{"in":"x"}}"#).put("1/2/3/4/5/package.json", r#"{"scripts":{"out":"x"}}"#);
    let v = d.scan();
    assert!(v.iter().any(|t| t.name == "in") && !v.iter().any(|t| t.name == "out"));
}
