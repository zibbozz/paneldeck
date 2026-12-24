//! Tests für VS-Code-Aufgaben und Platzhalter (#369).

use super::*;

fn project(tasks: &str, launch: &str) -> (PathBuf, Vec<Target>) {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let d = std::env::temp_dir().join(format!("pd-run-vscode-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join(".vscode")).unwrap();
    std::fs::write(d.join(".vscode/tasks.json"), tasks).unwrap();
    std::fs::write(d.join(".vscode/launch.json"), launch).unwrap();
    let v = scan(&d);
    let _ = std::fs::remove_dir_all(&d);
    (d, v)
}
fn get<'a>(v: &'a [Target], n: &str) -> &'a Target {
    v.iter().find(|t| t.name == n).unwrap_or_else(|| panic!("{n} fehlt"))
}
fn run(t: &Target, x: &Vars) -> Result<Target, VarErr> {
    expand(t, t.template.as_ref().unwrap(), x)
}

#[test]
fn tasks_platform_sections_depends_on_and_inputs() {
    let tasks = format!(
        r#"{{ // Kommentar
        "version": "2.0.0",
        "tasks": [
            {{"label": "a", "type": "process", "command": "tool", "args": ["x", {{"value": "y z", "quoting": "strong"}}], "options": {{"cwd": "${{workspaceFolder}}/sub", "env": {{"K": "v", "PANELDECK_X": "no"}}}}, "{PLATFORM}": {{"command": "plat"}}}},
            {{"label": "b", "type": "process", "command": "tool", "args": ["${{input:w}}", "${{input:p}}"], "dependsOn": ["a", "a"], "group": {{"kind": "build"}}}},
            {{"label": "only deps", "dependsOn": "b"}},
            {{"label": "loop", "type": "process", "command": "x", "dependsOn": "loop"}},
            {{"label": "ext", "type": "gulp", "task": "x"}},
            {{"label": "cfg", "type": "process", "command": "${{config:x}}"}},
            {{"type": "npm", "script": "dev"}},
        ],
        "inputs": [{{"id": "w", "type": "promptString", "default": "d"}}, {{"id": "p", "type": "pickString", "options": ["1", {{"label": "L", "value": "2"}}]}}]
    }}"#
    );
    let (root, v) = project(&tasks, "{}");
    let x = Vars { root: root.clone(), inputs: vec![("w".into(), "a b".into()), ("p".into(), "2".into())], ..Default::default() };
    let a = run(get(&v, "a"), &x).unwrap();
    assert_eq!(a.steps, vec![Step { prog: Prog::tool("plat"), args: vec!["x".into(), "y z".into()], cwd: PathBuf::from(format!("{}/sub", root.display())) }]);
    assert_eq!(a.env, vec![("K".to_string(), "v".to_string())], "geschützte Namen fallen weg");
    let b = get(&v, "b");
    assert_eq!(b.role, Role::Build);
    assert_eq!(b.template.as_ref().unwrap().needed_inputs().iter().map(|i| i.id.clone()).collect::<Vec<_>>(), ["w", "p"]);
    let e = run(b, &x).unwrap();
    assert_eq!((e.steps.len(), e.steps[1].args.clone()), (2, vec!["a b".into(), "2".into()]));
    assert_eq!(run(b, &Vars { root: root.clone(), ..Default::default() }), Err(VarErr::MissingInput("w".into())));
    assert_eq!(run(get(&v, "only deps"), &x).unwrap().steps.len(), 2);
    for n in ["loop", "ext", "cfg"] {
        assert!(get(&v, n).disabled.is_some(), "{n}");
    }
    assert_eq!(run(get(&v, "npm: dev"), &x).unwrap().command_text(), "npm run dev");
}

#[test]
fn shell_tasks_get_one_quoted_line_and_refuse_unsafe_values() {
    let (root, v) = project(r#"{"tasks":[{"label":"s","type":"shell","command":"echo ${fileBasename}","args":["a b","$x"]}]}"#, "{}");
    let x = |f: &str| Vars { root: root.clone(), file: Some(root.join(f)), ..Default::default() };
    let ok = run(get(&v, "s"), &Vars { wsl: true, ..x("ok file.txt") }).unwrap();
    assert_eq!(ok.steps[0].args, vec!["-c".into(), "echo ok file.txt 'a b' '$x'".into()]);
    for bad in ["a;calc.txt", "$(id).txt", "a`b", "x&y", "q'", "p|q"] {
        assert_eq!(run(get(&v, "s"), &x(bad)), Err(VarErr::Unsafe("fileBasename".into())), "{bad}");
    }
    assert_eq!(run(get(&v, "s"), &Vars { root: root.clone(), ..Default::default() }), Err(VarErr::NoFile));
    if cfg!(windows) {
        let w = run(get(&v, "s"), &x("a.txt")).unwrap();
        assert_eq!(w.steps[0].prog, Prog::Tool(vec!["pwsh".into(), "powershell".into()]));
        assert!(matches!(&w.steps[0].args[2], Arg::Text(t) if t.starts_with("echo a.txt 'a b' '$x'; ")));
    }
}

#[test]
fn launch_configurations_without_a_debugger() {
    let (root, v) = project(
        r#"{"tasks":[{"label":"pre","type":"process","command":"mk"}]}"#,
        r#"{"configurations":[
        {"name":"n","type":"node","request":"launch","program":"${workspaceFolder}/a.js","args":["1"],"runtimeArgs":["--x"],"preLaunchTask":"pre","envFile":"${workspaceFolder}/.env"},
        {"name":"p","type":"debugpy","request":"launch","module":"pkg","args":["1"]},
        {"name":"g","type":"go","request":"launch","program":"./cmd"},
        {"name":"c","type":"coreclr","request":"launch","program":"${workspaceFolder}/x.dll"},
        {"name":"at","type":"node","request":"attach"},
        {"name":"cpp","type":"cppdbg","request":"launch","program":"x"}]}"#,
    );
    let x = Vars { root: root.clone(), ..Default::default() };
    let n = run(get(&v, "n"), &x).unwrap();
    assert_eq!((n.steps.len(), n.steps[1].args.last().cloned()), (2, Some("1".into())));
    assert_eq!(n.env_file, Some(PathBuf::from(format!("{}/.env", root.display()))));
    assert!(run(get(&v, "p"), &x).unwrap().command_text().ends_with("-m pkg 1"));
    assert_eq!(run(get(&v, "g"), &x).unwrap().command_text(), "go run ./cmd");
    assert!(run(get(&v, "c"), &x).unwrap().command_text().starts_with("dotnet "));
    assert!(get(&v, "at").disabled.is_some() && get(&v, "cpp").disabled.is_some());
}

#[test]
fn own_variables_of_paneldeck_are_never_inserted() {
    let x = Vars::default();
    assert_eq!(value("env:PANELDECK_TOKEN", &x), Err(VarErr::Unknown("env:PANELDECK_TOKEN".into())));
    assert!(value("command:x", &x).is_err());
}
