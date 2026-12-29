//! `paneldeck-ls`: eigener Language Server von Paneldeck (#368) für Sprachen ohne brauchbaren Server – ein Programm,
//! ein Unterbefehl je Sprache (`paneldeck-ls batch`, …), dazu `paneldeck-ls tools` (nur der Adapter für externe
//! Formatierer/Linter). Spricht LSP über stdin/stdout. MIT-Lizenz, kommt im Sprachpaket mit.

mod adapter;
mod core;
mod i18n;
mod lang;
mod server;
mod text;
mod uri;

use i18n::Lang;

fn help(l: Lang) -> String {
    let mut s = String::new();
    s.push_str(&format!("paneldeck-ls {}\n", env!("CARGO_PKG_VERSION")));
    s.push_str(l.t(
        "Eigener Language Server von Paneldeck. Spricht das Language Server Protocol über stdin/stdout.\n\n",
        "Paneldeck's own language server. Speaks the Language Server Protocol over stdin/stdout.\n\n",
    ));
    s.push_str(l.t("Aufruf:\n  paneldeck-ls <sprache> [--lang en|de]\n  paneldeck-ls tools     ", "Usage:\n  paneldeck-ls <language> [--lang en|de]\n  paneldeck-ls tools     "));
    s.push_str(l.t("nur der Adapter für externe Formatierer und Linter\n", "only the adapter for external formatters and linters\n"));
    s.push_str("  paneldeck-ls --help | --version\n\n");
    s.push_str(l.t("Sprachen:\n", "Languages:\n"));
    for (name, aliases, de, en) in lang::LIST {
        let a = if aliases.is_empty() { String::new() } else { format!(" ({})", aliases.join(", ")) };
        s.push_str(&format!("  {:<11}{} {}\n", name, a, l.t(de, en)));
    }
    s.push_str(l.t(
        "\nOptionen kommen vom Editor (initializationOptions): lang, style (Stilprüfungen, Standard aus), checks,\nautoit_dir, tools (Werkzeuge des Adapters).\n",
        "\nOptions come from the editor (initializationOptions): lang, style (style checks, off by default), checks,\nautoit_dir, tools (adapter tools).\n",
    ));
    s
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut ui = Lang::from_env();
    let mut cmd: Option<String> = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--lang" => {
                if let Some(l) = it.next().and_then(|v| Lang::parse(v)) {
                    ui = l;
                }
            }
            s if s.starts_with("--lang=") => {
                if let Some(l) = Lang::parse(&s[7..]) {
                    ui = l;
                }
            }
            "--stdio" => {}
            _ if cmd.is_none() => cmd = Some(a.clone()),
            _ => {
                eprintln!("{}: {a}", ui.t("Unbekanntes Argument", "Unknown argument"));
                std::process::exit(2);
            }
        }
    }
    let Some(cmd) = cmd else {
        print!("{}", help(ui));
        std::process::exit(2);
    };
    match cmd.as_str() {
        "--help" | "-h" | "-?" | "help" => {
            print!("{}", help(ui));
        }
        "--version" | "-V" => println!("paneldeck-ls {}", env!("CARGO_PKG_VERSION")),
        "tools" => {
            if let Err(e) = server::run(Box::new(lang::Plain), true) {
                eprintln!("paneldeck-ls: {e}");
                std::process::exit(1);
            }
        }
        name => match lang::by_name(name) {
            Some(l) => {
                if let Err(e) = server::run(l, false) {
                    eprintln!("paneldeck-ls: {e}");
                    std::process::exit(1);
                }
            }
            None => {
                eprintln!("{}: {name}\n", ui.t("Unbekannte Sprache", "Unknown language"));
                eprint!("{}", help(ui));
                std::process::exit(2);
            }
        },
    }
}
