//! Batch (`.bat`, `.cmd`): Gliederung der Sprungmarken, Definition/Verweise/Umbenennen für `goto`/`call :marke`,
//! Warnung bei `goto` auf eine fehlende Marke, Vervollständigung von `%VAR%`/`!VAR!` (aus `set` und der Umgebung),
//! Hinweis auf `!VAR!` ohne `enabledelayedexpansion`, Vervollständigung und Hover für eingebaute Befehle (EN/DE,
//! Schalter), Stilprüfungen (fehlendes `@echo off`, Pfade mit Leerzeichen ohne Anführungszeichen, fehlendes
//! `setlocal`; Standard aus).

use crate::core::{self, item, sym, Analysis, Cx, Diag, Item, Language, Severity, Sym};
use crate::i18n::{tr, Tr};
use crate::text::{Doc, Span};
use regex::Regex;
use std::sync::LazyLock;

pub struct Batch;

/// (Name, Syntax/Schalter, Beschreibung).
pub const COMMANDS: &[(&str, &str, Tr)] = &[
    ("assoc", "ASSOC [.ext[=[fileType]]]", tr("Shows or changes file extension associations.", "Zeigt oder ändert Zuordnungen von Dateiendungen.")),
    ("attrib", "ATTRIB [+R|-R] [+A|-A] [+S|-S] [+H|-H] [drive:][path][filename] [/S [/D]] [/L]", tr("Shows or changes file attributes. /S also in subfolders, /D folders too, /L the link itself.", "Zeigt oder ändert Dateiattribute. /S auch in Unterordnern, /D auch Ordner, /L die Verknüpfung selbst.")),
    ("break", "BREAK [ON|OFF]", tr("Sets extended Ctrl+C checking (no effect on Windows).", "Erweiterte Strg+C-Prüfung (unter Windows ohne Wirkung).")),
    ("call", "CALL [drive:][path]filename [args] | CALL :label [args]", tr("Calls another batch file or a label in this file as a subroutine.", "Ruft eine andere Batch-Datei oder eine Sprungmarke dieser Datei als Unterprogramm auf.")),
    ("cd", "CD [/D] [drive:][path] | CD ..", tr("Shows or changes the current directory. /D also changes the drive.", "Zeigt oder wechselt das aktuelle Verzeichnis. /D wechselt auch das Laufwerk.")),
    ("chdir", "CHDIR [/D] [drive:][path]", tr("Same as CD.", "Wie CD.")),
    ("chcp", "CHCP [nnn]", tr("Shows or sets the active code page (65001 = UTF-8).", "Zeigt oder setzt die aktive Codepage (65001 = UTF-8).")),
    ("choice", "CHOICE [/C choices] [/N] [/CS] [/T timeout /D choice] [/M text]", tr("Lets the user pick from choices; sets ERRORLEVEL to the index.", "Lässt den Nutzer eine Auswahl treffen; ERRORLEVEL = Nummer der Auswahl.")),
    ("cls", "CLS", tr("Clears the screen.", "Löscht den Bildschirm.")),
    ("color", "COLOR [attr]", tr("Sets the console colors (two hex digits: background, foreground).", "Setzt die Konsolenfarben (zwei Hex-Ziffern: Hintergrund, Vordergrund).")),
    ("copy", "COPY [/D] [/V] [/N] [/Y|/-Y] [/Z] [/L] [/A|/B] source [+ source ...] [destination]", tr("Copies files. /Y overwrites without asking, /V verifies, /Z restartable.", "Kopiert Dateien. /Y überschreibt ohne Rückfrage, /V prüft, /Z neu startbar.")),
    ("date", "DATE [/T | date]", tr("Shows or sets the date. /T only shows it.", "Zeigt oder setzt das Datum. /T zeigt es nur.")),
    ("del", "DEL [/P] [/F] [/S] [/Q] [/A[[:]attributes]] names", tr("Deletes files. /F read-only too, /S in subfolders, /Q quiet.", "Löscht Dateien. /F auch schreibgeschützte, /S in Unterordnern, /Q ohne Rückfrage.")),
    ("dir", "DIR [drive:][path][filename] [/A[[:]attr]] [/B] [/S] [/O[[:]order]] [/W]", tr("Lists files and folders. /B bare names, /S recursive, /O sort order.", "Listet Dateien und Ordner. /B nur Namen, /S rekursiv, /O Sortierung.")),
    ("echo", "ECHO [ON|OFF] | ECHO [message] | ECHO.", tr("Prints a message or switches command echoing on/off.", "Gibt Text aus bzw. schaltet die Befehlsanzeige ein/aus.")),
    ("endlocal", "ENDLOCAL", tr("Ends the localization of environment changes started with SETLOCAL.", "Beendet die mit SETLOCAL begonnene lokale Umgebung.")),
    ("erase", "ERASE [/P] [/F] [/S] [/Q] names", tr("Same as DEL.", "Wie DEL.")),
    ("exit", "EXIT [/B] [exitCode]", tr("Quits the batch file (/B) or cmd.exe, optionally with an exit code.", "Beendet die Batch-Datei (/B) oder cmd.exe, optional mit Exit-Code.")),
    ("fc", "FC [/A] [/C] [/L] [/N] [/W] file1 file2", tr("Compares two files. /C ignores case, /N line numbers, /W ignores white space.", "Vergleicht zwei Dateien. /C ohne Groß/Klein, /N Zeilennummern, /W ohne Leerraum.")),
    ("find", "FIND [/V] [/C] [/N] [/I] \"string\" [files]", tr("Searches for text in files. /I ignores case, /V lines without it, /C count.", "Sucht Text in Dateien. /I ohne Groß/Klein, /V Zeilen ohne, /C Anzahl.")),
    ("findstr", "FINDSTR [/B] [/E] [/L] [/R] [/S] [/I] [/X] [/V] [/N] [/M] [/C:string] strings [files]", tr("Searches for strings (regular expressions with /R).", "Sucht Zeichenketten (reguläre Ausdrücke mit /R).")),
    ("for", "FOR %%v IN (set) DO cmd | FOR /F [\"opts\"] %%v IN (...) DO cmd | FOR /L %%v IN (start,step,end) DO cmd | FOR /R | FOR /D", tr("Runs a command for each item. In batch files use %%v, on the command line %v.", "Führt einen Befehl für jedes Element aus. In Batch-Dateien %%v, auf der Kommandozeile %v.")),
    ("ftype", "FTYPE [fileType[=[openCommand]]]", tr("Shows or changes the open command of file types.", "Zeigt oder ändert den Öffnen-Befehl von Dateitypen.")),
    ("goto", "GOTO label | GOTO :EOF", tr("Jumps to a label. GOTO :EOF ends the batch file or subroutine.", "Springt zu einer Sprungmarke. GOTO :EOF beendet die Datei bzw. das Unterprogramm.")),
    ("if", "IF [NOT] ERRORLEVEL n cmd | IF [/I] [NOT] a==b cmd | IF [NOT] EXIST file cmd | IF [NOT] DEFINED var cmd | IF a EQU|NEQ|LSS|LEQ|GTR|GEQ b cmd", tr("Conditional execution. /I compares without case.", "Bedingte Ausführung. /I vergleicht ohne Groß/Klein.")),
    ("md", "MD [drive:]path", tr("Creates a folder (with all missing parents).", "Legt einen Ordner an (samt fehlender Elternordner).")),
    ("mkdir", "MKDIR [drive:]path", tr("Same as MD.", "Wie MD.")),
    ("mklink", "MKLINK [/D | /H | /J] link target", tr("Creates a symbolic link. /D folder link, /H hard link, /J junction.", "Legt eine symbolische Verknüpfung an. /D Ordner, /H harte Verknüpfung, /J Junction.")),
    ("more", "MORE [/E [/C] [/P] [/S] [/Tn] [+n]] [files]", tr("Shows output page by page.", "Zeigt die Ausgabe seitenweise.")),
    ("move", "MOVE [/Y | /-Y] source destination", tr("Moves or renames files and folders.", "Verschiebt oder benennt Dateien und Ordner um.")),
    ("path", "PATH [[drive:]path[;...][;%PATH%]] | PATH ;", tr("Shows or sets the search path for programs.", "Zeigt oder setzt den Suchpfad für Programme.")),
    ("pause", "PAUSE", tr("Waits for a key press.", "Wartet auf einen Tastendruck.")),
    ("popd", "POPD", tr("Returns to the folder saved by PUSHD.", "Kehrt in den mit PUSHD gemerkten Ordner zurück.")),
    ("prompt", "PROMPT [text]", tr("Changes the command prompt.", "Ändert die Eingabeaufforderung.")),
    ("pushd", "PUSHD [path]", tr("Saves the current folder and changes to path (maps network paths).", "Merkt den aktuellen Ordner und wechselt nach path (verbindet Netzwerkpfade).")),
    ("rd", "RD [/S] [/Q] [drive:]path", tr("Removes a folder. /S with contents, /Q without asking.", "Löscht einen Ordner. /S samt Inhalt, /Q ohne Rückfrage.")),
    ("rmdir", "RMDIR [/S] [/Q] [drive:]path", tr("Same as RD.", "Wie RD.")),
    ("rem", "REM [comment]", tr("Comment (the rest of the line is ignored).", "Kommentar (der Rest der Zeile wird übergangen).")),
    ("ren", "REN [drive:][path]name newname", tr("Renames files.", "Benennt Dateien um.")),
    ("rename", "RENAME [drive:][path]name newname", tr("Same as REN.", "Wie REN.")),
    ("robocopy", "ROBOCOPY source destination [file ...] [/S] [/E] [/MIR] [/Z] [/MT[:n]] [/R:n] [/W:n] [/XD dirs] [/XF files] [/LOG:file]", tr("Robust file copy. /E with empty folders, /MIR mirrors (deletes extra files!), exit codes below 8 mean success.", "Robustes Kopieren. /E mit leeren Ordnern, /MIR spiegelt (löscht überzählige Dateien!), Exit-Codes unter 8 = Erfolg.")),
    ("set", "SET [var=[value]] | SET /A var=expression | SET /P var=[prompt] | SET \"var=value\"", tr("Shows, sets or removes environment variables. /A arithmetic, /P reads input.", "Zeigt, setzt oder entfernt Umgebungsvariablen. /A rechnet, /P liest eine Eingabe.")),
    ("setlocal", "SETLOCAL [ENABLEEXTENSIONS | DISABLEEXTENSIONS] [ENABLEDELAYEDEXPANSION | DISABLEDELAYEDEXPANSION]", tr("Starts local environment changes; ENABLEDELAYEDEXPANSION enables !var!.", "Beginnt lokale Änderungen der Umgebung; ENABLEDELAYEDEXPANSION schaltet !var! ein.")),
    ("shift", "SHIFT [/n]", tr("Shifts the batch parameters (%1 becomes %0 …).", "Verschiebt die Parameter (%1 wird %0 …).")),
    ("sort", "SORT [/R] [/+n] [/O outfile] [file]", tr("Sorts input. /R reverse.", "Sortiert die Eingabe. /R absteigend.")),
    ("start", "START [\"title\"] [/D path] [/MIN | /MAX] [/WAIT] [/B] [command [args]]", tr("Starts a program in a new window. The first quoted argument is the title!", "Startet ein Programm in einem neuen Fenster. Das erste Argument in Anführungszeichen ist der Titel!")),
    ("taskkill", "TASKKILL [/S system] [/F] [/T] /PID pid | /IM imagename", tr("Ends processes. /F forces, /T with child processes.", "Beendet Prozesse. /F erzwingt, /T samt Kindprozessen.")),
    ("tasklist", "TASKLIST [/S system] [/V] [/FI filter] [/FO TABLE|LIST|CSV] [/NH]", tr("Lists running processes.", "Listet laufende Prozesse.")),
    ("time", "TIME [/T | time]", tr("Shows or sets the time. /T only shows it.", "Zeigt oder setzt die Uhrzeit. /T zeigt sie nur.")),
    ("timeout", "TIMEOUT /T seconds [/NOBREAK]", tr("Waits the given seconds (-1 = until a key).", "Wartet die angegebenen Sekunden (-1 = bis zu einer Taste).")),
    ("title", "TITLE [text]", tr("Sets the window title.", "Setzt den Fenstertitel.")),
    ("type", "TYPE [drive:][path]filename", tr("Prints the contents of a text file.", "Gibt den Inhalt einer Textdatei aus.")),
    ("ver", "VER", tr("Shows the Windows version.", "Zeigt die Windows-Version.")),
    ("verify", "VERIFY [ON | OFF]", tr("Verifies written files.", "Prüft geschriebene Dateien.")),
    ("vol", "VOL [drive:]", tr("Shows the volume label and serial number.", "Zeigt Bezeichnung und Seriennummer des Laufwerks.")),
    ("where", "WHERE [/R dir] [/Q] [/F] [/T] pattern...", tr("Finds programs in PATH (or below /R dir).", "Findet Programme im PATH (bzw. unter /R dir).")),
    ("xcopy", "XCOPY source [destination] [/S] [/E] [/I] [/H] [/K] [/Y] [/D[:date]] [/EXCLUDE:file]", tr("Copies files and folder trees. /E with empty folders, /I target is a folder.", "Kopiert Dateien und Ordnerbäume. /E mit leeren Ordnern, /I Ziel ist ein Ordner.")),
];

static GOTO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(?:^|[\s&|(@])(goto|call)\s+(:?)([^\s&|<>()]+)").unwrap());
static SET: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)(?:^|[\s&|(@])set\s+(?:/[ap]\s+)?"?([^\s="&|<>]+)\s*="#).unwrap());
static PCT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"%([A-Za-z_][^%\s:~=]*)(?::[^%]*)?%").unwrap());
static BANG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"!([A-Za-z_][^!\s:~=]*)(?::[^!]*)?!").unwrap());
static UNQUOTED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)(?:^|[\s=(])((?:[a-z]:\\|%(?:programfiles|programfiles\(x86\)|programw6432|commonprogramfiles)%\\)[^"\s&|<>]*(?:\s+[^"\s&|<>\\]+)+\\[^"\s&|<>]*)"#).unwrap());
static ECHO_OFF: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^\s*@\s*echo\s+off\b").unwrap());

fn is_comment(line: &str) -> bool {
    let t = line.trim_start().trim_start_matches('@');
    t.starts_with("::") || t.len() >= 3 && t[..3].eq_ignore_ascii_case("rem") && t[3..].chars().next().is_none_or(|c| c.is_whitespace() || c == '.')
}

/// Name einer Sprungmarke in einer Zeile `:name …` (nicht `::`).
fn label(line: &str) -> Option<(usize, &str)> {
    let t = line.trim_start();
    let lead = line.len() - t.len();
    let rest = t.strip_prefix(':')?;
    if rest.starts_with(':') {
        return None;
    }
    let end = rest.find(|c: char| c.is_whitespace() || matches!(c, ':' | '+' | '&' | '|' | '<' | '>')).unwrap_or(rest.len());
    (end > 0).then(|| (lead + 1, &rest[..end]))
}

fn k(ns: &str, n: &str) -> String {
    core::key(ns, n, true)
}

impl Language for Batch {
    fn id(&self) -> &'static str {
        "batch"
    }

    fn is_word(&self, c: char) -> bool {
        c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '$' | '#')
    }

    fn triggers(&self) -> &'static [&'static str] {
        &["%", "!", ":"]
    }

    fn valid_name(&self, _key: &str, name: &str) -> bool {
        !name.is_empty() && !name.chars().any(|c| c.is_whitespace() || "%!:&|<>()\"^".contains(c))
    }

    fn analyze(&self, doc: &Doc, cx: &Cx) -> Analysis {
        let mut a = Analysis::default();
        let mut labels: Vec<(usize, Span, String)> = Vec::new();
        let mut delayed = false;
        let mut first_bang: Option<Span> = None;
        let mut first_set: Option<Span> = None;
        let mut setlocal = false;
        let mut gotos: Vec<(Span, String)> = Vec::new();
        let mut called: Vec<String> = Vec::new();
        let mut first_code: Option<(usize, String)> = None;
        for (n, ls, line) in doc.lines() {
            if line.trim().is_empty() {
                continue;
            }
            if is_comment(line) {
                continue;
            }
            if first_code.is_none() {
                first_code = Some((n, line.to_string()));
            }
            let low = line.to_ascii_lowercase();
            if low.contains("enabledelayedexpansion") && !low.contains("disabledelayedexpansion") {
                delayed = true;
            }
            if Regex::new(r"(?i)(?:^|[\s&|(@])setlocal\b").unwrap().is_match(line) {
                setlocal = true;
            }
            if let Some((col, name)) = label(line) {
                let sp = Span::new(ls + col, ls + col + name.len());
                a.add(k("label", name), sp, true);
                labels.push((n, sp, name.to_string()));
                continue;
            }
            for c in GOTO.captures_iter(line) {
                let target = c.get(3).unwrap();
                let is_call = c[1].eq_ignore_ascii_case("call");
                if is_call && c[2].is_empty() {
                    continue; // CALL datei.bat
                }
                let name = target.as_str();
                if name.contains(['%', '!']) {
                    continue; // berechnetes Ziel
                }
                let sp = Span::new(ls + target.start(), ls + target.end());
                if name.eq_ignore_ascii_case("eof") {
                    continue;
                }
                a.add(k("label", name), sp, false);
                if is_call {
                    called.push(name.to_lowercase());
                }
                gotos.push((sp, name.to_string()));
            }
            for c in SET.captures_iter(line) {
                let m = c.get(1).unwrap();
                let sp = Span::new(ls + m.start(), ls + m.end());
                a.add(k("var", m.as_str()), sp, true);
                first_set.get_or_insert(sp);
                a.items.push(Item::new(m.as_str(), item::VARIABLE).detail(format!("%{}%", m.as_str())));
            }
            for c in PCT.captures_iter(line) {
                let m = c.get(1).unwrap();
                a.add(k("var", m.as_str()), Span::new(ls + m.start(), ls + m.end()), false);
            }
            for c in BANG.captures_iter(line) {
                let m = c.get(1).unwrap();
                let sp = Span::new(ls + m.start(), ls + m.end());
                a.add(k("var", m.as_str()), sp, false);
                first_bang.get_or_insert(sp);
            }
            if let Some(m) = UNQUOTED.captures(line).and_then(|c| c.get(1)) {
                a.diags.push(Diag::style(Span::new(ls + m.start(), ls + m.end()), "unquoted-path", cx.t("Pfad mit Leerzeichen ohne Anführungszeichen – cmd teilt ihn an den Leerzeichen.", "Path with spaces without quotes – cmd splits it at the spaces.")));
            }
        }
        // Gliederung: Marke bis vor die nächste Marke.
        for (i, (n, sp, name)) in labels.iter().enumerate() {
            let end = labels.get(i + 1).map(|(m, _, _)| doc.line_start(*m).saturating_sub(1)).unwrap_or(doc.text.len());
            let _ = n;
            a.symbols.push(Sym::new(format!(":{name}"), if called.contains(&name.to_lowercase()) { sym::FUNCTION } else { sym::KEY }, Span::new(sp.start - 1, end.max(sp.end)), *sp));
            a.items.push(Item::new(name.clone(), item::REFERENCE).detail(format!(":{name}")));
        }
        for (sp, name) in gotos {
            if !labels.iter().any(|(_, _, l)| l.eq_ignore_ascii_case(&name)) {
                a.diags.push(Diag::check(sp, Severity::Warning, "missing-label", format!("{} :{name}", cx.t("Sprungmarke fehlt:", "Label not found:"))));
            }
        }
        if let (Some(sp), false) = (first_bang, delayed) {
            a.diags.push(Diag::check(sp, Severity::Information, "delayed-expansion", cx.t("!VAR! wirkt nur nach „setlocal enabledelayedexpansion“.", "!VAR! only works after \"setlocal enabledelayedexpansion\".")));
        }
        if let Some((n, l)) = &first_code
            && !ECHO_OFF.is_match(l)
        {
            let s = doc.line_start(*n);
            a.diags.push(Diag::style(Span::new(s, s + l.len()), "echo-off", cx.t("Erste Zeile ist nicht „@echo off“ – jeder Befehl wird mit ausgegeben.", "First line is not \"@echo off\" – every command is echoed.")));
        }
        if let (Some(sp), false) = (first_set, setlocal) {
            a.diags.push(Diag::style(sp, "setlocal", cx.t("„set“ ohne „setlocal“ ändert die Umgebung des Aufrufers.", "\"set\" without \"setlocal\" changes the caller's environment.")));
        }
        a
    }

    fn complete(&self, doc: &Doc, off: usize, an: &Analysis, cx: &Cx) -> Vec<Item> {
        let pre = doc.prefix(off);
        let word_start = pre.char_indices().rev().take_while(|(_, c)| self.is_word(*c)).last().map(|(i, _)| i).unwrap_or(pre.len());
        let before = &pre[..word_start];
        let next = doc.text[off..].chars().next();
        // Variablen nach % bzw. !
        if let Some(q) = before.chars().last().filter(|c| *c == '%' || *c == '!') {
            let close = if next == Some(q) { String::new() } else { q.to_string() };
            let mut v: Vec<Item> = an.items.iter().filter(|i| i.kind == item::VARIABLE).map(|i| Item::new(i.label.clone(), item::VARIABLE).detail(format!("{q}{}{q}", i.label)).snippet(format!("{}{close}", i.label))).collect();
            for e in &cx.opts.env_names {
                v.push(Item::new(e.clone(), item::VARIABLE).detail(cx.t("Umgebung", "environment")).snippet(format!("{e}{close}")));
            }
            return v;
        }
        // Sprungmarken nach goto / call :
        let bl = before.trim_end().to_ascii_lowercase();
        if bl.ends_with("goto") || bl.ends_with("goto :") || before.to_ascii_lowercase().trim_end().ends_with("call :") || bl.ends_with(':') && bl.contains("call") {
            let mut v: Vec<Item> = an.items.iter().filter(|i| i.kind == item::REFERENCE).cloned().collect();
            v.push(Item::new("eof", item::REFERENCE).detail(":EOF"));
            return v;
        }
        // Befehle am Anfang eines Befehls
        let t = before.trim();
        if t.is_empty() || t.ends_with(['&', '|', '(', '@']) || t.eq_ignore_ascii_case("do") || t.to_ascii_lowercase().ends_with(" do") || t.to_ascii_lowercase().ends_with(" else") {
            return COMMANDS.iter().map(|(n, syn, d)| Item::new(*n, item::KEYWORD).detail(*syn).doc(d.get(cx.lang))).collect();
        }
        Vec::new()
    }

    fn exclusive(&self, doc: &Doc, off: usize) -> bool {
        let pre = doc.prefix(off);
        let ws = pre.char_indices().rev().take_while(|(_, c)| self.is_word(*c)).last().map(|(i, _)| i).unwrap_or(pre.len());
        pre[..ws].ends_with(['%', '!'])
    }

    fn hover(&self, doc: &Doc, off: usize, an: &Analysis, cx: &Cx) -> Option<String> {
        let w = doc.word_at(off, &|c| c.is_alphanumeric())?;
        let word = doc.text[w.start..w.end].to_ascii_lowercase();
        // nur in Befehlsstellung (erstes Wort eines Befehls), nicht als Argument
        let before = doc.prefix(w.start).trim_end();
        let cmd_pos = before.is_empty() || before.ends_with(['&', '|', '(', '@']) || before.to_ascii_lowercase().ends_with(" do") || before.eq_ignore_ascii_case("do");
        if cmd_pos && let Some((n, syn, d)) = COMMANDS.iter().find(|(n, _, _)| *n == word) {
            return Some(format!("**{}**\n\n```\n{syn}\n```\n\n{}", n.to_uppercase(), d.get(cx.lang)));
        }
        let o = an.occ_at(off)?;
        o.key.strip_prefix("var:").map(|_| {
            let defs = an.defs(&o.key).count();
            if defs > 0 { format!("{} ({}×)", cx.t("Variable, gesetzt mit „set“", "Variable, set with \"set\""), defs) } else { cx.t("Variable (Umgebung)", "Variable (environment)") }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::testutil::*;
    use crate::text::Encoding;
    use serde_json::json;

    const SRC: &str = "@echo off\r\nsetlocal\r\nset \"NAME=Welt\"\r\ncall :gruss %NAME%\r\ngoto :ende\r\n\r\n:gruss\r\necho Hallo %~1\r\ngoto :eof\r\n\r\n:ende\r\ngoto fehlt\r\necho !NAME!\r\n";

    #[test]
    fn outline_and_labels() {
        let (d, a) = analyze(&Batch, SRC);
        assert_eq!(names(&a), vec![":gruss", ":ende"]);
        assert_eq!(a.symbols[0].kind, sym::FUNCTION, "mit call aufgerufen");
        assert_eq!(a.symbols[1].kind, sym::KEY);
        assert_eq!(codes(&a), vec!["missing-label", "delayed-expansion"]);
        // Definition von :gruss aus dem call
        with_cx(|cx| {
            let def = core::definition(&Batch, &d, &a, at(&d, "gruss %"), cx, Encoding::Utf16);
            assert_eq!(def[0]["range"]["start"], json!({"line": 6, "character": 1}));
            let refs = core::references(&Batch, &d, &a, at(&d, "ende\r\ngoto"), true, cx, Encoding::Utf16);
            assert_eq!(refs.as_array().unwrap().len(), 2);
        });
        // Umbenennen ändert Marke und Sprung
        let r = core::rename(&Batch, &d, &a, at(&d, "gruss\r\necho"), "hallo", Encoding::Utf16).unwrap();
        assert_eq!(r["changes"]["file:///C:/p/test.txt"].as_array().unwrap().len(), 2);
        assert!(core::rename(&Batch, &d, &a, at(&d, "gruss\r\necho"), "a b", Encoding::Utf16).is_err());
        assert!(core::prepare_rename(&d, &a, at(&d, "fehlt"), Encoding::Utf16).is_null(), "fehlende Marke");
    }

    #[test]
    fn variables_and_completion() {
        let (d, a) = analyze(&Batch, SRC);
        with_cx(|cx| {
            let off = at(&d, "NAME%\r\ngoto");
            let items = core::completion(&Batch, &d, &a, off, cx);
            assert!(items.iter().any(|i| i.label == "NAME" && i.insert.as_deref() == Some("NAME%")), "{items:?}");
            // Sprungmarken nach goto
            let d2 = Doc::new("u", 1, ":a\r\n:b\r\ngoto ".into());
            let (_, a2) = analyze(&Batch, &d2.text);
            let items = core::completion(&Batch, &d2, &a2, d2.text.len(), cx);
            assert!(["a", "b", "eof"].iter().all(|n| items.iter().any(|i| i.label == *n)));
            // Befehle am Zeilenanfang
            let d3 = Doc::new("u", 1, "ec".into());
            let items = core::completion(&Batch, &d3, &Analysis::default(), 2, cx);
            assert_eq!(items[0].label, "echo");
            assert!(Batch.hover(&Doc::new("u", 1, "echo".into()), 1, &Analysis::default(), cx).unwrap().contains("ECHO [ON|OFF]"));
            let d4 = Doc::new("u", 1, "echo echo".into());
            assert!(Batch.hover(&d4, 7, &Analysis::default(), cx).is_none(), "Argument, kein Befehl");
        });
        // set definiert, %NAME% und !NAME! verweisen
        let refs: Vec<_> = a.occs.iter().filter(|o| o.key == "var:name").collect();
        assert_eq!(refs.len(), 3);
        assert!(refs[0].def);
    }

    #[test]
    fn style_checks() {
        let (_, a) = analyze(&Batch, "echo hi\r\nset X=1\r\ncd C:\\Program Files\\App\r\ncd \"C:\\Program Files\\App\"\r\n:: kommentar goto nirgends\r\nrem goto nirgends\r\n");
        assert_eq!(codes(&a), vec!["unquoted-path", "echo-off", "setlocal"]);
        assert!(a.diags.iter().all(|d| d.group == crate::core::Group::Style));
        let (_, a) = analyze(&Batch, "@echo off\nsetlocal enabledelayedexpansion\necho !X!\n");
        assert!(codes(&a).is_empty());
    }
}
