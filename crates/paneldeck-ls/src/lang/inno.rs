//! Inno Setup (`.iss`): Gliederung (`[Setup]`, `[Files]`, `[Code]` … samt Prozeduren im Code), Vervollständigung und
//! Hover für Direktiven, Parameter (`Source:`, `DestDir:`, `Flags:` …), Flags und Konstanten (`{app}`, `{tmp}` …),
//! Warnung bei unbekannten Direktiven in `[Setup]`, `#define`/`{#Name}` samt `#include` aufgelöst, Gehe zu Definition
//! (auch `Check: Funktion` → `[Code]`). ISCC-Ausgabe als Diagnosen kommt über den Adapter.

use crate::core::{self, item, sym, Analysis, Cx, Diag, Item, Language, Severity, Sym};
use crate::i18n::{tr, Tr};
use crate::text::{Doc, Span};
use regex::Regex;
use std::sync::LazyLock;

pub struct Inno;

pub const SECTIONS: &[&str] = &["Setup", "Types", "Components", "Tasks", "Dirs", "Files", "Icons", "INI", "InstallDelete", "Languages", "Messages", "CustomMessages", "LangOptions", "Registry", "Run", "UninstallDelete", "UninstallRun", "Code", "ISSigKeys"];

pub const SETUP: &[&str] = &[
    "AllowCancelDuringInstall", "AllowNetworkDrive", "AllowNoIcons", "AllowRootDirectory", "AllowUNCPath", "AlwaysRestart", "AlwaysShowComponentsList", "AlwaysShowDirOnReadyPage", "AlwaysShowGroupOnReadyPage", "AlwaysUsePersonalGroup", "AppComments", "AppContact", "AppCopyright", "AppendDefaultDirName", "AppendDefaultGroupName", "AppId", "AppModifyPath", "AppMutex", "AppName", "AppPublisher", "AppPublisherURL", "AppReadmeFile", "AppSupportPhone", "AppSupportURL", "AppUpdatesURL", "AppVerName", "AppVersion", "ArchitecturesAllowed", "ArchitecturesInstallIn64BitMode", "ArchiveExtraction", "ASLRCompatible", "BackColor", "BackColor2", "BackColorDirection", "BackSolid", "ChangesAssociations", "ChangesEnvironment", "CloseApplications", "CloseApplicationsFilter", "CloseApplicationsFilterExcludes", "Compression", "CompressionThreads", "CreateAppDir", "CreateUninstallRegKey", "DefaultDialogFontName", "DefaultDirName", "DefaultGroupName", "DefaultUserInfoName", "DefaultUserInfoOrg", "DefaultUserInfoSerial", "DEPCompatible", "DirExistsWarning", "DisableDirPage", "DisableFinishedPage", "DisableProgramGroupPage", "DisableReadyMemo", "DisableReadyPage", "DisableStartupPrompt", "DisableWelcomePage", "DiskClusterSize", "DiskSliceSize", "DiskSpanning", "DontMergeDuplicateFiles", "EnableDirDoesntExistWarning", "Encryption", "EncryptionKeyDerivation", "ExtraDiskSpaceRequired", "FlatComponentsList", "InfoAfterFile", "InfoBeforeFile", "InternalCompressLevel", "LanguageDetectionMethod", "LicenseFile", "LZMAAlgorithm", "LZMABlockSize", "LZMADictionarySize", "LZMAMatchFinder", "LZMANumBlockThreads", "LZMANumFastBytes", "LZMAUseSeparateProcess", "MergeDuplicateFiles", "MinVersion", "MissingMessagesWarning", "MissingRunOnceIdsWarning", "NotRecognizedMessagesWarning", "OnlyBelowVersion", "Output", "OutputBaseFilename", "OutputDir", "OutputManifestFile", "Password", "PrivilegesRequired", "PrivilegesRequiredOverridesAllowed", "ReserveBytes", "RestartApplications", "RestartIfNeededByRun", "SetupArchitecture", "SetupIconFile", "SetupLogging", "SetupMutex", "ShowComponentSizes", "ShowLanguageDialog", "ShowTasksTreeLines", "ShowUndisplayableLanguages", "SignedUninstaller", "SignedUninstallerDir", "SignTool", "SignToolMinimumTimeBetween", "SignToolRetryCount", "SignToolRetryDelay", "SignToolRunMinimized", "SlicesPerDisk", "SolidCompression", "SourceDir", "TerminalServicesAware", "TimeStampRounding", "TimeStampsInUTC", "TouchDate", "TouchTime", "Uninstallable", "UninstallDisplayIcon", "UninstallDisplayName", "UninstallDisplaySize", "UninstallFilesDir", "UninstallLogging", "UninstallLogMode", "UninstallRestartComputer", "UpdateUninstallLogAppName", "UsedUserAreasWarning", "UsePreviousAppDir", "UsePreviousGroup", "UsePreviousLanguage", "UsePreviousPrivileges", "UsePreviousSetupType", "UsePreviousTasks", "UsePreviousUserInfo", "UserInfoPage", "UseSetupLdr", "VersionInfoCompany", "VersionInfoCopyright", "VersionInfoDescription", "VersionInfoOriginalFileName", "VersionInfoProductName", "VersionInfoProductTextVersion", "VersionInfoProductVersion", "VersionInfoTextVersion", "VersionInfoVersion", "WindowResizable", "WindowShowCaption", "WindowStartMaximized", "WindowVisible", "WizardBackColor", "WizardImageAlphaFormat", "WizardImageBackColor", "WizardImageFile", "WizardImageStretch", "WizardKeepAspectRatio", "WizardResizable", "WizardSizePercent", "WizardSmallImageBackColor", "WizardSmallImageFile", "WizardStyle", "WizardStyleFile",
];

/// Beschreibung der häufigsten Direktiven (Hover); die übrigen nennen nur ihren Abschnitt.
const SETUP_DOC: &[(&str, Tr)] = &[
    ("AppName", tr("Name of the application (required).", "Name der Anwendung (Pflicht).")),
    ("AppVersion", tr("Version of the application.", "Version der Anwendung.")),
    ("AppId", tr("Unique id of the application (keeps the uninstall entry across versions). Use {{ to start with a brace.", "Eindeutige Kennung der Anwendung (hält den Deinstallations-Eintrag über Versionen). {{ für eine geschweifte Klammer.")),
    ("AppPublisher", tr("Publisher shown in Apps & features.", "Herausgeber in Apps & Features.")),
    ("DefaultDirName", tr("Default installation folder (required), e.g. {autopf}\\MyApp.", "Standard-Installationsordner (Pflicht), z. B. {autopf}\\MyApp.")),
    ("DefaultGroupName", tr("Default Start menu folder.", "Standard-Ordner im Startmenü.")),
    ("OutputDir", tr("Folder of the compiled setup (relative to the script).", "Ordner der erzeugten Setup-Datei (relativ zum Skript).")),
    ("OutputBaseFilename", tr("File name of the setup without .exe.", "Dateiname der Setup-Datei ohne .exe.")),
    ("Compression", tr("lzma, lzma2, zip, bzip or none, e.g. lzma2/max.", "lzma, lzma2, zip, bzip oder none, z. B. lzma2/max.")),
    ("SolidCompression", tr("Compress all files as one block (smaller, slower to extract single files).", "Alle Dateien als ein Block komprimieren (kleiner, einzelne Dateien langsamer).")),
    ("PrivilegesRequired", tr("admin, lowest; lowest installs per user without elevation.", "admin, lowest; lowest installiert je Benutzer ohne Erhöhung.")),
    ("ArchitecturesInstallIn64BitMode", tr("Expression for 64-bit mode, e.g. x64compatible.", "Ausdruck für den 64-Bit-Modus, z. B. x64compatible.")),
    ("ArchitecturesAllowed", tr("Expression of allowed architectures, e.g. x64compatible.", "Ausdruck erlaubter Architekturen, z. B. x64compatible.")),
    ("WizardStyle", tr("classic or modern (optionally with dynamic/light/dark in newer versions).", "classic oder modern (in neueren Versionen auch mit dynamic/light/dark).")),
    ("SetupIconFile", tr("Icon of the setup .exe.", "Symbol der Setup-.exe.")),
    ("LicenseFile", tr("License shown on a wizard page.", "Lizenz auf einer Seite des Assistenten.")),
    ("SignTool", tr("Sign tool defined in the IDE/ISCC (/S) for signing setup and uninstaller.", "In IDE/ISCC (/S) definiertes Signierwerkzeug für Setup und Deinstallation.")),
    ("Uninstallable", tr("Whether an uninstaller is created.", "Ob eine Deinstallation erzeugt wird.")),
    ("UninstallDisplayIcon", tr("Icon in Apps & features, e.g. {app}\\MyApp.exe.", "Symbol in Apps & Features, z. B. {app}\\MyApp.exe.")),
    ("ChangesEnvironment", tr("Broadcast environment changes at the end (e.g. after PATH changes).", "Änderungen der Umgebung am Ende melden (z. B. nach PATH-Änderungen).")),
];

/// Parameter je Abschnitt (gemeinsame zusätzlich).
const COMMON_PARAMS: &[&str] = &["Components", "Tasks", "Languages", "Check", "BeforeInstall", "AfterInstall", "MinVersion", "OnlyBelowVersion"];

fn params(section: &str) -> &'static [&'static str] {
    match section {
        "files" => &["Source", "DestDir", "DestName", "Excludes", "ExternalSize", "CopyMode", "Attribs", "Permissions", "FontInstall", "StrongAssemblyName", "Hash", "ISSigAllowedKeys", "Flags"],
        "icons" => &["Name", "Filename", "Parameters", "WorkingDir", "HotKey", "Comment", "IconFilename", "IconIndex", "AppUserModelID", "AppUserModelToastActivatorCLSID", "Flags"],
        "registry" => &["Root", "Subkey", "ValueType", "ValueName", "ValueData", "Permissions", "Flags"],
        "run" | "uninstallrun" => &["Filename", "Description", "Parameters", "WorkingDir", "StatusMsg", "RunOnceId", "Verb", "Flags"],
        "dirs" => &["Name", "Attribs", "Permissions", "Flags"],
        "tasks" => &["Name", "Description", "GroupDescription", "Flags"],
        "components" => &["Name", "Description", "Types", "ExtraDiskSpaceRequired", "Flags"],
        "types" => &["Name", "Description", "Flags"],
        "ini" => &["Filename", "Section", "Key", "String", "Flags"],
        "installdelete" | "uninstalldelete" => &["Type", "Name"],
        "languages" => &["Name", "MessagesFile", "LicenseFile", "InfoBeforeFile", "InfoAfterFile"],
        _ => &[],
    }
}

fn flags(section: &str) -> &'static [&'static str] {
    match section {
        "files" => &["32bit", "64bit", "allowunsafefiles", "comparetimestamp", "confirmoverwrite", "createallsubdirs", "deleteafterinstall", "dontcopy", "dontverifychecksum", "external", "extractarchive", "fontisnttruetype", "gacinstall", "ignoreversion", "isreadme", "issigverify", "nocompression", "noencryption", "noregerror", "onlyifdestfileexists", "onlyifdoesntexist", "overwritereadonly", "promptifolder", "recursesubdirs", "regserver", "regtypelib", "replacesameversion", "restartreplace", "setntfscompression", "sharedfile", "sign", "signcheck", "signonce", "skipifsourcedoesntexist", "solidbreak", "sortfilesbyextension", "sortfilesbyname", "touch", "uninsnosharedfileprompt", "uninsremovereadonly", "uninsrestartdelete", "uninsneveruninstall", "unsetntfscompression"],
        "run" | "uninstallrun" => &["32bit", "64bit", "dontlogparameters", "hidewizard", "logoutput", "nowait", "postinstall", "runascurrentuser", "runasoriginaluser", "runhidden", "runmaximized", "runminimized", "shellexec", "skipifdoesntexist", "skipifnotsilent", "skipifsilent", "unchecked", "waituntilidle", "waituntilterminated"],
        "registry" => &["32bit", "64bit", "createvalueifdoesntexist", "deletekey", "deletevalue", "dontcreatekey", "noerror", "preservestringtype", "uninsclearvalue", "uninsdeletekey", "uninsdeletekeyifempty", "uninsdeletevalue"],
        "icons" => &["closeonexit", "createonlyiffileexists", "dontcloseonexit", "excludefromshowinnewinstall", "foldershortcut", "preventpinning", "runmaximized", "runminimized", "uninsneveruninstall", "useapppaths"],
        "dirs" => &["deleteafterinstall", "setntfscompression", "uninsalwaysuninstall", "uninsneveruninstall", "unsetntfscompression"],
        "tasks" => &["checkablealone", "checkedonce", "dontinheritcheck", "exclusive", "restart", "unchecked"],
        "components" => &["checkablealone", "disablenouninstallwarning", "dontinheritcheck", "exclusive", "fixed", "restart"],
        "types" => &["iscustom"],
        "ini" => &["createkeyifdoesntexist", "uninsdeleteentry", "uninsdeletesection", "uninsdeletesectionifempty"],
        _ => &[],
    }
}

pub const CONSTANTS: &[(&str, Tr)] = &[
    ("app", tr("Application folder chosen by the user.", "Vom Nutzer gewählter Anwendungsordner.")),
    ("tmp", tr("Temporary folder of this setup run (deleted at the end).", "Temporärer Ordner dieses Setup-Laufs (wird am Ende gelöscht).")),
    ("win", tr("Windows folder.", "Windows-Ordner.")),
    ("sys", tr("System32 (or SysWOW64 for 32-bit setups on 64-bit Windows).", "System32 (bzw. SysWOW64 bei 32-Bit-Setups unter 64-Bit-Windows).")),
    ("sysnative", tr("Real System32 folder (64-bit).", "Echter System32-Ordner (64 Bit).")),
    ("syswow64", tr("SysWOW64 folder.", "SysWOW64-Ordner.")),
    ("src", tr("Folder of the setup files.", "Ordner der Setup-Dateien.")),
    ("srcexe", tr("Full path of the setup .exe.", "Voller Pfad der Setup-.exe.")),
    ("sd", tr("System drive.", "Systemlaufwerk.")),
    ("group", tr("Start menu folder.", "Startmenü-Ordner.")),
    ("autopf", tr("Program Files (per machine) or the user's Programs folder (per user).", "Programme (für alle) bzw. Programme des Benutzers (je Benutzer).")),
    ("autoappdata", tr("Common or user AppData, depending on the install mode.", "Gemeinsames bzw. Benutzer-AppData je nach Installationsart.")),
    ("autodesktop", tr("Common or user desktop.", "Gemeinsamer bzw. Benutzer-Desktop.")),
    ("autoprograms", tr("Common or user Start menu Programs.", "Gemeinsame bzw. Benutzer-Startmenü-Programme.")),
    ("autostartmenu", tr("Common or user Start menu.", "Gemeinsames bzw. Benutzer-Startmenü.")),
    ("autostartup", tr("Common or user Startup folder.", "Gemeinsamer bzw. Benutzer-Autostart.")),
    ("autodocs", tr("Common or user documents.", "Gemeinsame bzw. Benutzer-Dokumente.")),
    ("autocf", tr("Common Files (per machine or per user).", "Gemeinsame Dateien (für alle bzw. je Benutzer).")),
    ("autofonts", tr("Fonts folder (per machine or per user).", "Schriftarten-Ordner (für alle bzw. je Benutzer).")),
    ("commonpf", tr("Program Files.", "Programme.")),
    ("commonpf32", tr("Program Files (x86).", "Programme (x86).")),
    ("commonpf64", tr("Program Files (64-bit).", "Programme (64 Bit).")),
    ("commoncf", tr("Common Files.", "Gemeinsame Dateien.")),
    ("commonappdata", tr("ProgramData.", "ProgramData.")),
    ("commondesktop", tr("Public desktop.", "Öffentlicher Desktop.")),
    ("commondocs", tr("Public documents.", "Öffentliche Dokumente.")),
    ("commonprograms", tr("All users' Start menu Programs.", "Startmenü-Programme aller Benutzer.")),
    ("commonstartmenu", tr("All users' Start menu.", "Startmenü aller Benutzer.")),
    ("commonstartup", tr("All users' Startup folder.", "Autostart aller Benutzer.")),
    ("userappdata", tr("Roaming AppData of the user.", "Roaming-AppData des Benutzers.")),
    ("localappdata", tr("Local AppData of the user.", "Lokales AppData des Benutzers.")),
    ("userdesktop", tr("Desktop of the user.", "Desktop des Benutzers.")),
    ("userdocs", tr("Documents of the user.", "Dokumente des Benutzers.")),
    ("userpf", tr("Programs folder of the user.", "Programme-Ordner des Benutzers.")),
    ("usercf", tr("Common Files of the user.", "Gemeinsame Dateien des Benutzers.")),
    ("userprograms", tr("Start menu Programs of the user.", "Startmenü-Programme des Benutzers.")),
    ("userstartmenu", tr("Start menu of the user.", "Startmenü des Benutzers.")),
    ("userstartup", tr("Startup folder of the user.", "Autostart des Benutzers.")),
    ("userfonts", tr("Fonts folder of the user.", "Schriftarten des Benutzers.")),
    ("usersavedgames", tr("Saved Games of the user.", "Gespeicherte Spiele des Benutzers.")),
    ("sendto", tr("SendTo folder of the user.", "SendTo-Ordner des Benutzers.")),
    ("fonts", tr("Fonts folder.", "Schriftarten-Ordner.")),
    ("dotnet20", tr(".NET Framework 2.0 folder.", ".NET-Framework-2.0-Ordner.")),
    ("dotnet40", tr(".NET Framework 4 folder.", ".NET-Framework-4-Ordner.")),
    ("cmd", tr("Full path of cmd.exe.", "Voller Pfad von cmd.exe.")),
    ("computername", tr("Name of the computer.", "Name des Rechners.")),
    ("username", tr("Name of the user running setup.", "Name des Benutzers, der Setup ausführt.")),
    ("groupname", tr("Name of the Start menu folder.", "Name des Startmenü-Ordners.")),
    ("language", tr("Internal name of the chosen language.", "Interner Name der gewählten Sprache.")),
    ("log", tr("Path of the log file (with /LOG).", "Pfad der Protokolldatei (mit /LOG).")),
    ("uninstallexe", tr("Path of the uninstaller.", "Pfad der Deinstallation.")),
    ("hwnd", tr("Window handle of the background window.", "Fensterkennung des Hintergrundfensters.")),
    ("wizardhwnd", tr("Window handle of the wizard.", "Fensterkennung des Assistenten.")),
    ("pf", tr("Program Files (old name of {commonpf}).", "Programme (alter Name von {commonpf}).")),
    ("cf", tr("Common Files (old name of {commoncf}).", "Gemeinsame Dateien (alter Name von {commoncf}).")),
    ("reg:", tr("Value from the registry: {reg:HKXX\\Key,Name|Default}.", "Wert aus der Registry: {reg:HKXX\\Schlüssel,Name|Standard}.")),
    ("param:", tr("Command line parameter: {param:Name|Default}.", "Parameter der Befehlszeile: {param:Name|Standard}.")),
    ("code:", tr("Result of a [Code] function: {code:Func|Param}.", "Ergebnis einer [Code]-Funktion: {code:Funktion|Param}.")),
    ("ini:", tr("Value from an INI file: {ini:File,Section,Key|Default}.", "Wert aus einer INI-Datei: {ini:Datei,Abschnitt,Schlüssel|Standard}.")),
    ("cm:", tr("Custom message: {cm:Name,Arg1,...}.", "Eigene Meldung: {cm:Name,Arg1,...}.")),
    ("drive:", tr("Drive of a path: {drive:Path}.", "Laufwerk eines Pfads: {drive:Pfad}.")),
];

static DEFINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^\s*#\s*(?:define|dim|redim)\s+(?:(?:private|protected|public)\s+)?([A-Za-z_][A-Za-z0-9_]*)").unwrap());
static INCLUDE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)^\s*#\s*include\s+"([^"]+)""#).unwrap());
static USE_DEF: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{#\s*([A-Za-z_][A-Za-z0-9_]*)").unwrap());
static PP_LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^\s*#\s*(?:if|ifdef|ifndef|elif|emit|expr|sub|for)\b(.*)$").unwrap());
static PROC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^\s*(procedure|function)\s+([A-Za-z_][A-Za-z0-9_]*)").unwrap());
static PARAM_CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:Check|BeforeInstall|AfterInstall)\s*:\s*(?:not\s+)?([A-Za-z_][A-Za-z0-9_]*)|\{code:([A-Za-z_][A-Za-z0-9_]*)").unwrap());
static IDENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z_][A-Za-z0-9_]*").unwrap());

fn section_at(doc: &Doc, off: usize) -> String {
    let line = doc.line_of(off);
    for n in (0..=line).rev() {
        let t = doc.line(n).trim();
        if t.starts_with('[') && t.contains(']') {
            return t[1..t.find(']').unwrap()].trim().to_ascii_lowercase();
        }
    }
    String::new()
}

impl Language for Inno {
    fn id(&self) -> &'static str {
        "innosetup"
    }

    fn triggers(&self) -> &'static [&'static str] {
        &["{", "#", ":", " "]
    }

    fn analyze(&self, doc: &Doc, cx: &Cx) -> Analysis {
        let mut a = Analysis::default();
        let mut section = String::new();
        let mut cur: Option<Sym> = None;
        let mut in_code_comment = false;
        for (_n, ls, line) in doc.lines() {
            let t = line.trim();
            if t.is_empty() {
                continue;
            }
            if let Some(c) = DEFINE.captures(line) {
                let m = c.get(1).unwrap();
                let sp = Span::new(ls + m.start(), ls + m.end());
                a.add(core::key("define", m.as_str(), true), sp, true);
                a.items.push(Item::new(m.as_str(), item::CONSTANT).detail("#define"));
                a.def_detail.insert(core::key("define", m.as_str(), true), format!("```\n{}\n```", t));
                continue;
            }
            if let Some(c) = INCLUDE.captures(line) {
                if let Some(d) = cx.dir() {
                    a.includes.push(d.join(&c[1]));
                }
                continue;
            }
            for c in USE_DEF.captures_iter(line) {
                let m = c.get(1).unwrap();
                a.add(core::key("define", m.as_str(), true), Span::new(ls + m.start(), ls + m.end()), false);
            }
            if let Some(c) = PP_LINE.captures(line) {
                let g = c.get(1).unwrap();
                for m in IDENT.find_iter(g.as_str()) {
                    a.add(core::key("define", m.as_str(), true), Span::new(ls + g.start() + m.start(), ls + g.start() + m.end()), false);
                }
                continue;
            }
            if t.starts_with('#') {
                continue;
            }
            if t.starts_with('[') && t.contains(']') && section != "code" || section == "code" && t.starts_with('[') && SECTIONS.iter().any(|s| t[1..].trim_end_matches(']').eq_ignore_ascii_case(s)) {
                let name = t[1..t.find(']').unwrap()].trim();
                if let Some(s) = cur.take() {
                    a.symbols.push(s);
                }
                section = name.to_ascii_lowercase();
                let col = line.find('[').unwrap() + 1;
                let sp = Span::new(ls + col, ls + col + name.len());
                cur = Some(Sym::new(format!("[{name}]"), sym::NAMESPACE, Span::new(ls, ls + line.len()), sp));
                if !name.starts_with("Code") && !SECTIONS.iter().any(|s| s.eq_ignore_ascii_case(name)) && !name.contains(':') {
                    a.diags.push(Diag::check(sp, Severity::Warning, "unknown-section", format!("{} [{name}]", cx.t("Unbekannter Abschnitt", "Unknown section"))));
                }
                continue;
            }
            if let Some(s) = &mut cur {
                s.range.end = ls + line.len();
            }
            if section == "code" {
                // Pascal Script: Prozeduren/Funktionen, Bezeichner als Verweise (ohne Kommentare/Zeichenketten)
                let masked = core::mask(line, &['\''], &|l, i| l[i..].starts_with("//"), true);
                let mut m2 = masked.clone();
                if in_code_comment {
                    match m2.find('}') {
                        Some(e) => {
                            m2.replace_range(..=e, &" ".repeat(e + 1));
                            in_code_comment = false;
                        }
                        None => continue,
                    }
                }
                if let Some(s) = m2.find('{')
                    && m2[s..].find('}').is_none()
                {
                    m2.truncate(s);
                    in_code_comment = true;
                }
                if let Some(c) = PROC.captures(&m2) {
                    let m = c.get(2).unwrap();
                    let sp = Span::new(ls + m.start(), ls + m.end());
                    let k = core::key("code", m.as_str(), true);
                    a.add(k.clone(), sp, true);
                    a.items.push(Item::new(m.as_str(), item::FUNCTION).detail(t.to_string()));
                    a.def_detail.insert(k, format!("```pascal\n{t}\n```"));
                    if let Some(s) = &mut cur {
                        s.children.push(Sym::new(m.as_str(), sym::FUNCTION, Span::new(ls, ls + line.len()), sp).detail(c[1].to_ascii_lowercase()));
                    }
                    for x in IDENT.find_iter(&m2[m.end()..]) {
                        a.add(core::key("code", x.as_str(), true), Span::new(ls + m.end() + x.start(), ls + m.end() + x.end()), false);
                    }
                    continue;
                }
                for x in IDENT.find_iter(&m2) {
                    a.add(core::key("code", x.as_str(), true), Span::new(ls + x.start(), ls + x.end()), false);
                }
                continue;
            }
            if t.starts_with(';') {
                continue;
            }
            for c in PARAM_CODE.captures_iter(line) {
                let m = c.get(1).or(c.get(2)).unwrap();
                a.add(core::key("code", m.as_str(), true), Span::new(ls + m.start(), ls + m.end()), false);
            }
            if section == "setup" {
                if let Some(eq) = line.find('=') {
                    let name = line[..eq].trim();
                    let col = line.find(name).unwrap_or(0);
                    let sp = Span::new(ls + col, ls + col + name.len());
                    if !name.is_empty() && !SETUP.iter().any(|s| s.eq_ignore_ascii_case(name)) {
                        a.diags.push(Diag::check(sp, Severity::Warning, "unknown-directive", format!("{} „{name}“", cx.t("Unbekannte Direktive in [Setup]:", "Unknown directive in [Setup]:"))));
                    }
                    if let Some(s) = &mut cur {
                        s.children.push(Sym::new(name, sym::PROPERTY, Span::new(ls, ls + line.len()), sp).detail(line[eq + 1..].trim().chars().take(60).collect::<String>()));
                    }
                }
            } else if let Some(s) = &mut cur {
                // Eintrag: Name bzw. Source als Kind
                let label = Regex::new(r#"(?i)\b(?:Name|Source|Filename|Subkey)\s*:\s*"?([^";]+)"#).unwrap().captures(line).map(|c| c[1].trim().to_string());
                if let Some(l) = label {
                    let lead = line.len() - line.trim_start().len();
                    s.children.push(Sym::new(l, sym::FIELD, Span::new(ls, ls + line.len()), Span::new(ls + lead, ls + line.len())));
                }
            }
        }
        if let Some(s) = cur.take() {
            a.symbols.push(s);
        }
        a
    }

    fn complete(&self, doc: &Doc, off: usize, _an: &Analysis, cx: &Cx) -> Vec<Item> {
        let pre = doc.prefix(off);
        let section = section_at(doc, off);
        let ws = pre.char_indices().rev().take_while(|(_, c)| self.is_word(*c)).last().map(|(i, _)| i).unwrap_or(pre.len());
        let before = &pre[..ws];
        if before.ends_with('{') {
            return CONSTANTS.iter().map(|(n, d)| Item::new(*n, item::CONSTANT).detail(format!("{{{n}}}")).doc(d.get(cx.lang)).snippet(if n.ends_with(':') { format!("{n}$1}}") } else { format!("{n}}}") })).collect();
        }
        if before.ends_with("{#") {
            return Vec::new(); // eigene Defines liefert der Kern
        }
        if before.trim_start() == "#" {
            return ["define", "include", "if", "ifdef", "ifndef", "elif", "else", "endif", "emit", "expr", "sub", "endsub", "for", "error", "pragma", "undef"].iter().map(|k| Item::new(*k, item::KEYWORD)).collect();
        }
        if section == "setup" && !before.contains('=') {
            return SETUP.iter().map(|d| Item::new(*d, item::PROPERTY).detail("[Setup]").snippet(format!("{d}=$1"))).collect();
        }
        // Flags: nach „Flags:“ in diesem Parameter
        if let Some(fi) = before.to_ascii_lowercase().rfind("flags:")
            && !before[fi..].contains(';')
        {
            return flags(&section).iter().map(|f| Item::new(*f, item::VALUE).detail("Flags")).collect();
        }
        let ps = params(&section);
        if !ps.is_empty() && (before.trim_end().is_empty() || before.trim_end().ends_with(';')) {
            return ps.iter().chain(COMMON_PARAMS).map(|p| Item::new(*p, item::PROPERTY).detail(format!("[{section}]")).snippet(format!("{p}: $1"))).collect();
        }
        if before.trim().is_empty() && section.is_empty() {
            return SECTIONS.iter().map(|s| Item::new(format!("[{s}]"), item::MODULE)).collect();
        }
        Vec::new()
    }

    fn exclusive(&self, doc: &Doc, off: usize) -> bool {
        let pre = doc.prefix(off);
        let ws = pre.char_indices().rev().take_while(|(_, c)| self.is_word(*c)).last().map(|(i, _)| i).unwrap_or(pre.len());
        let s = section_at(doc, off);
        pre[..ws].ends_with('{') || s == "setup" && !pre.contains('=')
    }

    fn hover(&self, doc: &Doc, off: usize, an: &Analysis, cx: &Cx) -> Option<String> {
        let w = doc.word_at(off, &|c| c.is_alphanumeric() || c == '_')?;
        let word = &doc.text[w.start..w.end];
        let before = doc.prefix(w.start);
        let after = &doc.text[w.end..];
        if before.ends_with('{') {
            let probe = if after.starts_with(':') { format!("{}:", word.to_ascii_lowercase()) } else { word.to_ascii_lowercase() };
            if let Some((n, d)) = CONSTANTS.iter().find(|(n, _)| *n == probe) {
                return Some(format!("**{{{n}}}** — {}", d.get(cx.lang)));
            }
        }
        let section = section_at(doc, off);
        if section == "setup" && before.trim().is_empty() {
            let name = SETUP.iter().find(|s| s.eq_ignore_ascii_case(word))?;
            let d = SETUP_DOC.iter().find(|(n, _)| n == name).map(|(_, d)| d.get(cx.lang).to_string()).unwrap_or_else(|| cx.t("Direktive des Abschnitts [Setup].", "Directive of the [Setup] section."));
            return Some(format!("**{name}** — {d}"));
        }
        if after.trim_start().starts_with(':') && params(&section).iter().chain(COMMON_PARAMS).any(|p| p.eq_ignore_ascii_case(word)) {
            return Some(format!("**{word}:** — {} [{section}]", cx.t("Parameter in", "Parameter in")));
        }
        let o = an.occ_at(off)?;
        an.def_detail.get(&o.key).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::testutil::*;
    use crate::text::Encoding;

    const SRC: &str = "#define MyApp \"Demo\"\n#define Ver \"1.0\"\n[Setup]\nAppName={#MyApp}\nAppVersion={#Ver}\nDefaultDirName={autopf}\\{#MyApp}\nAppNmae=x\n\n[Files]\nSource: \"bin\\app.exe\"; DestDir: \"{app}\"; Flags: ignoreversion; Check: IsX64Ok\n\n[Code]\nfunction IsX64Ok: Boolean;\nbegin\n  Result := True; { [Files] im Kommentar }\nend;\n";

    #[test]
    fn outline_defines_and_code() {
        let (d, a) = analyze(&Inno, SRC);
        let n = names(&a);
        assert!(["[Setup]", "AppName", "[Files]", "bin\\app.exe", "[Code]", "IsX64Ok"].iter().all(|x| n.iter().any(|y| y == x)), "{n:?}");
        assert_eq!(codes(&a), vec!["unknown-directive"]);
        with_cx(|cx| {
            let def = core::definition(&Inno, &d, &a, at(&d, "MyApp}\nAppVersion") + 1, cx, Encoding::Utf16);
            assert_eq!(def[0]["range"]["start"]["line"], 0);
            let def = core::definition(&Inno, &d, &a, at(&d, "IsX64Ok\n") + 2, cx, Encoding::Utf16);
            assert_eq!(def[0]["range"]["start"]["line"], 12, "Check: → [Code]");
            assert!(Inno.hover(&d, at(&d, "autopf") + 1, &a, cx).unwrap().contains("Program Files"));
            assert!(Inno.hover(&d, at(&d, "AppName") + 1, &a, cx).unwrap().contains("required"));
            assert!(Inno.hover(&d, at(&d, "DestDir") + 1, &a, cx).unwrap().contains("[files]"));
        });
    }

    #[test]
    fn completion_in_context() {
        with_cx(|cx| {
            let d = Doc::new("u", 1, "[Setup]\nApp".into());
            let it = core::completion(&Inno, &d, &Analysis::default(), d.text.len(), cx);
            assert!(it.iter().all(|i| i.label.starts_with("App")) && it.iter().any(|i| i.label == "AppName"));
            let d = Doc::new("u", 1, "[Files]\nSource: \"a\"; DestDir: \"{".into());
            let it = core::completion(&Inno, &d, &Analysis::default(), d.text.len(), cx);
            assert!(it.iter().any(|i| i.label == "app" && i.insert.as_deref() == Some("app}")));
            let d = Doc::new("u", 1, "[Files]\nSource: \"a\"; Flags: ignoreversion ".into());
            let it = core::completion(&Inno, &d, &Analysis::default(), d.text.len(), cx);
            assert!(it.iter().any(|i| i.label == "recursesubdirs"));
            let d = Doc::new("u", 1, "[Run]\nFilename: \"x\"; ".into());
            let it = core::completion(&Inno, &d, &Analysis::default(), d.text.len(), cx);
            assert!(it.iter().any(|i| i.label == "StatusMsg") && it.iter().any(|i| i.label == "Check"));
        });
    }
}
