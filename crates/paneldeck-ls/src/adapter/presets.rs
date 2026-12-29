//! Eingebaute Vorgaben je Werkzeug (Reihenfolge der Entscheidung zu #368): Prettier → PHP (PHPStan, PHPCS,
//! PHP-CS-Fixer, Mago) → sqruff → HTML/CSS (stylelint, HTMLHint) → Compiler (ISCC, makensis, Au3Check) → checkmake,
//! pasfmt, Tidy. Paneldeck schickt nur Name, Programm (samt Laufzeit/Skript) und ggf. eine erzeugte Konfiguration; die
//! Argumente und das Ausgabeformat stehen hier.
//!
//! Platzhalter in Argumenten: `${file}` (geprüfte Datei bzw. Temp-Datei im selben Ordner), `${config}` (nur wenn eine
//! Konfiguration übergeben wurde – sonst fällt das Argument samt Schalter davor weg, siehe [`Preset::config_flag`]).

use super::Output;

#[derive(Clone, Debug, PartialEq)]
pub struct Preset {
    pub kind: &'static str,
    pub languages: &'static [&'static str],
    pub args: &'static [&'static str],
    /// Text über stdin (sonst die Datei bzw. eine Temp-Datei).
    pub stdin: bool,
    pub output: Output,
    pub columns: &'static str,
    /// Teure Analyse: nur beim Speichern (Zeitgrenze 120 s).
    pub on_save: bool,
    /// Exit-Codes, die kein Fehler sind (Linter melden Funde oft mit 1).
    pub exit_ok: &'static [i32],
    /// Schalter vor `${config}` (z. B. `--config`); fehlt die Konfiguration, fallen beide weg.
    pub config_flag: Option<&'static str>,
}

const WEB: &[&str] = &["javascript", "typescript", "tsx", "json", "css", "scss", "less", "html", "markdown", "yaml", "vue", "graphql"];

pub fn get(name: &str) -> Option<Preset> {
    let p = |kind, languages, args, stdin, output, columns, on_save, exit_ok, config_flag| Preset { kind, languages, args, stdin, output, columns, on_save, exit_ok, config_flag };
    Some(match name {
        // 1. Prettier: Text über stdin, formatierter Text auf stdout
        "prettier" => p("formatter", WEB, &["--stdin-filepath", "${file}"], true, Output::Text, "chars", false, &[0], Some("--config")),
        // Python, Shell, Web (Werkzeuge des Pakets, die sonst nur in einem Server stecken)
        "ruff" => p("linter", &["python"], &["check", "--output-format=json", "--stdin-filename", "${file}", "-"], true, Output::Json("ruff"), "chars", false, &[0, 1], Some("--config")),
        "ruff-format" => p("formatter", &["python"], &["format", "--stdin-filename", "${file}", "-"], true, Output::Text, "chars", false, &[0], Some("--config")),
        "shellcheck" => p("linter", &["shell"], &["-f", "json1", "-"], true, Output::Json("shellcheck"), "tab8", false, &[0, 1], Some("--rcfile")),
        "shfmt" => p("formatter", &["shell"], &["-filename", "${file}"], true, Output::Text, "chars", false, &[0], None),
        "biome" => p("formatter", &["javascript", "typescript", "tsx", "json", "css"], &["format", "--stdin-file-path=${file}"], true, Output::Text, "chars", false, &[0], Some("--config-path")),
        // 2. PHP
        "phpstan" => p("linter", &["php"], &["analyse", "--error-format=json", "--no-progress", "--no-interaction", "${file}"], false, Output::Json("phpstan"), "chars", true, &[0, 1], Some("--configuration")),
        "phpcs" => p("linter", &["php"], &["--report=json", "-q", "--stdin-path=${file}", "-"], true, Output::Json("phpcs"), "chars", false, &[0, 1, 2], Some("--standard")),
        "php-cs-fixer" => p("formatter", &["php"], &["fix", "--using-cache=no", "--quiet", "--no-interaction", "${file}"], false, Output::FileText, "chars", false, &[0, 8], Some("--config")),
        "mago" => p("linter", &["php"], &["lint", "--reporting-format", "checkstyle", "${file}"], false, Output::Checkstyle, "chars", false, &[0, 1], Some("--config")),
        "mago-fmt" => p("formatter", &["php"], &["fmt", "--stdin-input"], true, Output::Text, "chars", false, &[0], Some("--config")),
        // 3. SQL
        "sqruff" => p("linter", &["sql"], &["lint", "--format", "github-annotation-native", "${file}"], false, Output::Regex(r"^::(?P<severity>error|warning|notice)[^:]*?(?:line=(?P<line>\d+))(?:,(?:col|column)=(?P<col>\d+))?[^:]*::(?P<message>.*)$"), "chars", false, &[0, 1], Some("--config")),
        "sqruff-fix" => p("formatter", &["sql"], &["fix", "--force", "${file}"], false, Output::FileText, "chars", false, &[0, 1], Some("--config")),
        // 4. HTML/CSS
        "stylelint" => p("linter", &["css", "scss", "less"], &["--formatter", "json", "--stdin-filename", "${file}"], true, Output::Json("stylelint"), "chars", false, &[0, 2], Some("--config")),
        "htmlhint" => p("linter", &["html"], &["--format", "checkstyle", "${file}"], false, Output::Checkstyle, "chars", false, &[0, 1], Some("--config")),
        // 5. Compiler-Ausgaben (installierte Programme, nicht im Paket)
        "iscc" => p("linter", &["innosetup"], &["/O-", "/Q", "${file}"], false, Output::Regex(r"^(?:(?P<severity>Error|Warning)) on line (?P<line>\d+) in (?P<file>.+?): (?P<message>.*)$"), "chars", true, &[0, 1, 2], None),
        "makensis" => p("linter", &["nsis"], &["-V2", "-NOCD", "${file}"], false, Output::Regex(r#"^(?:(?P<severity>[Ee]rror|[Ww]arning)(?: \d+)?:?.*?)?(?P<message>.+?) \((?P<file>[^:()]+(?::[^:()]+)?):(?P<line>\d+)\)$|^Error in script "(?P<file2>[^"]+)" on line (?P<line2>\d+)"#), "chars", true, &[0, 1], None),
        "au3check" => p("linter", &["autoit"], &["-q", "${file}"], false, Output::Regex(r#"^"(?P<file>[^"]+)"\((?P<line>\d+),(?P<col>\d+)\)\s*:\s*(?P<severity>error|warning):\s*(?P<message>.*)$"#), "chars", true, &[0, 1, 2], None),
        // 6. checkmake, pasfmt, Tidy
        "checkmake" => p("linter", &["makefile"], &["--format", "{{.LineNumber}}:{{.Rule}}:{{.Violation}}\n", "${file}"], false, Output::Regex(r"^(?P<line>\d+):(?P<code>[^:]+):(?P<message>.*)$"), "chars", false, &[0, 1, 2], Some("--config")),
        "pasfmt" => p("formatter", &["pascal"], &[], true, Output::Text, "chars", false, &[0], None),
        "tidy" => p("formatter", &["autoit"], &["/q", "/nogen", "/sci", "0", "${file}"], false, Output::FileText, "chars", false, &[0, 1], None),
        _ => return None,
    })
}

/// Alle Vorgaben (für Tests und die Doku).
#[cfg(test)]
pub const NAMES: &[&str] = &["ruff", "ruff-format", "shellcheck", "shfmt", "biome", "prettier", "phpstan", "phpcs", "php-cs-fixer", "mago", "mago-fmt", "sqruff", "sqruff-fix", "stylelint", "htmlhint", "iscc", "makensis", "au3check", "checkmake", "pasfmt", "tidy"];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_preset_is_consistent() {
        for n in NAMES {
            let p = get(n).unwrap();
            assert!(matches!(p.kind, "formatter" | "linter"), "{n}");
            assert!(!p.languages.is_empty());
            if let Output::Regex(r) = p.output {
                assert!(regex::Regex::new(r).is_ok(), "{n}");
            }
            if p.kind == "formatter" {
                assert!(matches!(p.output, Output::Text | Output::FileText), "{n}");
            }
            assert!(p.exit_ok.contains(&0));
        }
        assert!(get("x").is_none());
        // PHPStan teuer: nur beim Speichern
        assert!(get("phpstan").unwrap().on_save && !get("phpcs").unwrap().on_save);
    }

    #[test]
    fn sqruff_and_checkmake_lines() {
        let Output::Regex(r) = get("sqruff").unwrap().output else { panic!() };
        let raws = super::super::parse::regex(r, "::warning title=SQRUFF,file=q.sql,line=3,col=5::LT01: Expected only single space.\n", crate::core::Severity::Warning).unwrap();
        assert_eq!((raws[0].line, raws[0].col), (3, Some(5)));
        assert!(raws[0].message.starts_with("LT01"));
        let Output::Regex(r) = get("checkmake").unwrap().output else { panic!() };
        let raws = super::super::parse::regex(r, "12:phonydeclared:Target \"all\" should be declared PHONY.\n", crate::core::Severity::Warning).unwrap();
        assert_eq!((raws[0].line, raws[0].code.as_deref()), (12, Some("phonydeclared")));
        let Output::Regex(r) = get("makensis").unwrap().output else { panic!() };
        let raws = super::super::parse::regex(r, "warning 6000: unknown variable/constant \"x\" detected, ignoring (setup.nsi:14)\n", crate::core::Severity::Warning).unwrap();
        assert_eq!(raws[0].line, 14);
    }
}
