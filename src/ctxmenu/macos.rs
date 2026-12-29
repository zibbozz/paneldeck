//! Finder-Kontextmenü unter macOS (#525): je Eintrag eine **Schnellaktion** (Automator-Workflow `.workflow` in
//! `~/Library/Services`, unsigniert, ohne Administratorrechte). Finder zeigt sie unter „Schnellaktionen ▸“ bzw.
//! „Dienste ▸“ – eine eigene Gruppe „Paneldeck ▸“ gibt es dort nicht, daher der Präfix „Paneldeck: …“. Gefiltert wird nach
//! Art (`NSSendFileTypes`); die Anzahl prüft der Hub. Den leeren Bereich eines Ordners erreicht eine Schnellaktion nicht.
//!
//! **Experimentell**, bis auf einem Mac getestet (Entscheidung „Detail-Runde M“). Gegebenenfalls muss man die Aktionen
//! einmal unter Systemeinstellungen → Erweiterungen → Finder aktivieren.
//!
//! Reiner Plan ([`BundleOp`]); `platform::desktop_macos::apply_bundles` schreibt bzw. entfernt die Bundles und fasst nie
//! eines ohne [`MARKER_LINE`] in `Info.plist` an.

use super::{Entry, Kinds, ProfileItem, Settings, Sub, Target, ENTRIES, GROUP_TITLE};
use crate::state::Lang;
use std::path::{Path, PathBuf};

/// Markierungszeile (XML-Kommentar) in `Info.plist` jeder Schnellaktion von Paneldeck.
pub const MARKER_LINE: &str = "<!-- X-Paneldeck-Integration: Paneldeck Quick Action (Settings → Context menu). -->";

/// Ist das ein Bundle von Paneldeck (genau die Markierungszeile in `Info.plist`)?
pub fn is_ours(info_plist: &str) -> bool {
    info_plist.lines().any(|l| l.trim_end_matches('\r') == MARKER_LINE)
}

/// Ein Workflow-Bundle schreiben (`files` relativ zum Bundle) oder entfernen (`None`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BundleOp {
    pub dir: PathBuf,
    pub files: Option<Vec<(String, String)>>,
}

fn esc(s: &str) -> Result<String, String> {
    if s.chars().any(|c| c.is_control() && c != '\t' && c != '\n') {
        return Err(crate::state::t("Ungültiges Zeichen im Pfad", "Invalid character in the path").to_string());
    }
    Ok(s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;"))
}

fn sh_quote(a: &str) -> String {
    format!("'{}'", a.replace('\'', "'\\''"))
}

const BACKGROUND: &str = "</dev/null >/dev/null 2>&1 &";

/// UTIs für `NSSendFileTypes`.
fn utis(e: &Entry) -> &'static [&'static str] {
    match (e.target, e.kinds) {
        (Target::Folder, _) => &["public.folder"],
        (Target::Files, Kinds::Any) => &["public.data"],
        (Target::Files, Kinds::Pdf) => &["com.adobe.pdf"],
        (Target::Files, Kinds::Images) => &["public.image"],
        (Target::Files, Kinds::PdfImages) => &["public.jpeg", "public.png", "com.microsoft.bmp", "org.webmproject.webp"],
        (Target::Files, Kinds::PdfOrImages) => &["com.adobe.pdf", "public.image"],
    }
}

fn info_plist(title: &str, e: &Entry) -> Result<String, String> {
    let types: String = utis(e).iter().map(|u| format!("\t\t\t\t<string>{u}</string>\n")).collect();
    Ok(format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n{MARKER_LINE}\n<plist version=\"1.0\">\n<dict>\n\t<key>NSServices</key>\n\t<array>\n\t\t<dict>\n\t\t\t<key>NSMenuItem</key>\n\t\t\t<dict>\n\t\t\t\t<key>default</key>\n\t\t\t\t<string>{}</string>\n\t\t\t</dict>\n\t\t\t<key>NSMessage</key>\n\t\t\t<string>runWorkflowAsService</string>\n\t\t\t<key>NSRequiredContext</key>\n\t\t\t<dict>\n\t\t\t\t<key>NSApplicationIdentifier</key>\n\t\t\t\t<string>com.apple.finder</string>\n\t\t\t</dict>\n\t\t\t<key>NSSendFileTypes</key>\n\t\t\t<array>\n{types}\t\t\t</array>\n\t\t</dict>\n\t</array>\n</dict>\n</plist>\n",
        esc(title)?
    ))
}

/// Shell-Skript der Schnellaktion (Eingabe als Argumente). Paneldeck startet im Hintergrund und ohne die Ausgabe-Kanäle
/// des Workflows: Läuft es noch nicht, wird der Aufruf selbst zum Programm – sonst bliebe die Schnellaktion bis zum
/// Beenden stehen, und weitere markierte Ordner kämen nicht an die Reihe (#415). Gleichzeitige Starts regelt die
/// Instanzsperre (`main::acquire_instance_lock`).
fn script(e: &Entry, e_args: &[String], exe: &Path, args: &[String]) -> String {
    let mut cmd = vec![sh_quote(&exe.to_string_lossy())];
    cmd.extend(args.iter().map(|a| sh_quote(a)));
    cmd.extend(e_args.iter().map(|a| sh_quote(a)));
    let cmd = cmd.join(" ");
    if e.multi() {
        format!("[ $# -gt 0 ] || exit 0\n{cmd} \"$@\" {BACKGROUND}")
    } else {
        format!("for f in \"$@\"; do\n  {cmd} \"$f\" {BACKGROUND}\ndone")
    }
}

/// `document.wflow`: ein einzelner Schritt „Shell-Skript ausführen“ (Eingabe als Argumente), Dienst für Dateien/Ordner.
fn wflow(script: &str) -> Result<String, String> {
    Ok(format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>AMApplicationBuild</key>
	<string>523</string>
	<key>AMApplicationVersion</key>
	<string>2.10</string>
	<key>AMDocumentVersion</key>
	<string>2</string>
	<key>actions</key>
	<array>
		<dict>
			<key>action</key>
			<dict>
				<key>AMAccepts</key>
				<dict>
					<key>Container</key>
					<string>List</string>
					<key>Optional</key>
					<true/>
					<key>Types</key>
					<array>
						<string>com.apple.cocoa.string</string>
					</array>
				</dict>
				<key>AMActionVersion</key>
				<string>2.0.3</string>
				<key>AMApplication</key>
				<array>
					<string>Automator</string>
				</array>
				<key>AMParameterProperties</key>
				<dict>
					<key>COMMAND_STRING</key>
					<dict/>
					<key>CheckedForUserDefaultShell</key>
					<dict/>
					<key>inputMethod</key>
					<dict/>
					<key>shell</key>
					<dict/>
					<key>source</key>
					<dict/>
				</dict>
				<key>AMProvides</key>
				<dict>
					<key>Container</key>
					<string>List</string>
					<key>Types</key>
					<array>
						<string>com.apple.cocoa.string</string>
					</array>
				</dict>
				<key>ActionBundlePath</key>
				<string>/System/Library/Automator/Run Shell Script.action</string>
				<key>ActionName</key>
				<string>Run Shell Script</string>
				<key>ActionParameters</key>
				<dict>
					<key>COMMAND_STRING</key>
					<string>{}</string>
					<key>CheckedForUserDefaultShell</key>
					<true/>
					<key>inputMethod</key>
					<integer>1</integer>
					<key>shell</key>
					<string>/bin/sh</string>
					<key>source</key>
					<string></string>
				</dict>
				<key>BundleIdentifier</key>
				<string>com.apple.RunShellScript</string>
				<key>CFBundleVersion</key>
				<string>2.0.3</string>
				<key>CanShowSelectedItemsWhenRun</key>
				<false/>
				<key>CanShowWhenRun</key>
				<true/>
				<key>Category</key>
				<array>
					<string>AMCategoryUtilities</string>
				</array>
				<key>Class Name</key>
				<string>RunShellScriptAction</string>
				<key>InputUUID</key>
				<string>8A2C61D4-5B0E-4C55-9E70-5D7A0D2C2E01</string>
				<key>Keywords</key>
				<array>
					<string>Shell</string>
					<string>Script</string>
				</array>
				<key>OutputUUID</key>
				<string>8A2C61D4-5B0E-4C55-9E70-5D7A0D2C2E02</string>
				<key>UUID</key>
				<string>8A2C61D4-5B0E-4C55-9E70-5D7A0D2C2E03</string>
				<key>UnlocalizedApplications</key>
				<array>
					<string>Automator</string>
				</array>
				<key>arguments</key>
				<dict/>
				<key>isViewVisible</key>
				<integer>1</integer>
				<key>location</key>
				<string>309.000000:253.000000</string>
				<key>nibPath</key>
				<string>/System/Library/Automator/Run Shell Script.action/Contents/Resources/Base.lproj/main.nib</string>
			</dict>
			<key>isViewVisible</key>
			<integer>1</integer>
		</dict>
	</array>
	<key>connectors</key>
	<dict/>
	<key>workflowMetaData</key>
	<dict>
		<key>applicationBundleIDsByPath</key>
		<dict/>
		<key>applicationPaths</key>
		<array/>
		<key>inputTypeIdentifier</key>
		<string>com.apple.Automator.fileSystemObject</string>
		<key>outputTypeIdentifier</key>
		<string>com.apple.Automator.nothing</string>
		<key>presentationMode</key>
		<integer>15</integer>
		<key>processesInput</key>
		<false/>
		<key>serviceApplicationBundleID</key>
		<string>com.apple.finder</string>
		<key>serviceApplicationPath</key>
		<string>/System/Library/CoreServices/Finder.app</string>
		<key>serviceInputTypeIdentifier</key>
		<string>com.apple.Automator.fileSystemObject</string>
		<key>serviceOutputTypeIdentifier</key>
		<string>com.apple.Automator.nothing</string>
		<key>serviceProcessesInput</key>
		<false/>
		<key>systemImageName</key>
		<string>NSActionTemplate</string>
		<key>useAutomaticInputType</key>
		<false/>
		<key>workflowTypeIdentifier</key>
		<string>com.apple.Automator.servicesMenu</string>
	</dict>
</dict>
</plist>
"#,
        esc(script)?
    ))
}

/// Name des Bundles (ohne Schrägstriche).
fn bundle_name(title: &str) -> String {
    format!("{}.workflow", title.replace(": ", " – ").replace(['/', ':'], "-"))
}

/// Titel einer Schnellaktion.
fn title(e: &Entry, lang: Lang, profile: Option<&str>) -> String {
    let mut t = format!("{GROUP_TITLE}: ");
    if e.sub == Sub::Pdf {
        t.push_str("PDF: ");
    }
    t.push_str(e.label(lang));
    if let Some(p) = profile {
        t.push_str(&format!(" ({p})"));
    }
    t
}

/// Plan: eingeschaltete Einträge als Schnellaktionen, alle übrigen (beider Sprachen) entfernen.
pub fn plan(s: &Settings, profiles: &[ProfileItem], services: &Path, exe: &Path, args: &[String], lang: Lang) -> Result<Vec<BundleOp>, String> {
    let enabled = s.enabled();
    let profiles: &[ProfileItem] = if s.profile_submenu { profiles } else { &[] };
    let mut want: Vec<(String, Vec<(String, String)>)> = Vec::new();
    for e in &enabled {
        let mut variants = vec![(title(e, lang, None), e.args())];
        if e.id == "terminal" {
            for (id, name) in profiles.iter().take(super::windows::MAX_PROFILES) {
                variants.push((title(e, lang, Some(name)), Entry::profile_args(*id)));
            }
        }
        for (t, a) in variants {
            let files = vec![("Contents/Info.plist".to_string(), info_plist(&t, e)?), ("Contents/document.wflow".to_string(), wflow(&script(e, &a, exe, args))?)];
            want.push((bundle_name(&t), files));
        }
    }
    let mut ops: Vec<BundleOp> = Vec::new();
    // alles, was es von uns geben könnte, zuerst als „entfernen“ – ohne Profilnamen (die räumt `stale` auf)
    for e in ENTRIES {
        for l in [Lang::De, Lang::En] {
            let name = bundle_name(&title(e, l, None));
            if !want.iter().any(|(n, _)| *n == name) && !ops.iter().any(|o| o.dir.file_name().is_some_and(|f| f.to_string_lossy() == name)) {
                ops.push(BundleOp { dir: services.join(&name), files: None });
            }
        }
    }
    for (name, files) in want {
        ops.push(BundleOp { dir: services.join(name), files: Some(files) });
    }
    Ok(ops)
}

/// Unsere Bundles, die der Plan nicht mehr schreibt (z. B. Profile, die es nicht mehr gibt): `names` = vorhandene
/// Bundle-Namen mit Markierung.
pub fn stale(ops: &[BundleOp], ours: &[String], services: &Path) -> Vec<BundleOp> {
    ours.iter()
        .filter(|n| n.starts_with(&format!("{GROUP_TITLE} – ")) && !ops.iter().any(|o| o.dir.file_name().is_some_and(|f| f.to_string_lossy() == n.as_str())))
        .map(|n| BundleOp { dir: services.join(n), files: None })
        .collect()
}

/// Gespeicherter Befehl (aus dem Skript einer Schnellaktion), an dem man die Instanz erkennt.
pub fn command_of(wflow: &str) -> Option<String> {
    let start = wflow.find("<key>COMMAND_STRING</key>\n\t\t\t\t\t<string>")? + "<key>COMMAND_STRING</key>\n\t\t\t\t\t<string>".len();
    let end = wflow[start..].find("</string>")? + start;
    Some(wflow[start..end].replace("&quot;", "\"").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&"))
}

/// Gehört das Skript dieser Instanz?
pub fn script_is_mine(script: &str, exe: &Path, args: &[String]) -> bool {
    let mut me = vec![sh_quote(&exe.to_string_lossy())];
    me.extend(args.iter().map(|a| sh_quote(a)));
    let me = me.join(" ");
    script.contains(&format!("{me} '--"))
}

/// Übernahme: welche Schnellaktionen dieser Instanz gibt es schon (`read(bundle)` liefert `document.wflow`)?
pub fn adopt(read: &dyn Fn(&Path) -> Option<String>, services: &Path, exe: &Path, args: &[String]) -> super::windows::Adopted {
    let mut a = super::windows::Adopted::default();
    for e in ENTRIES {
        for l in [Lang::De, Lang::En] {
            let dir = services.join(bundle_name(&title(e, l, None)));
            if read(&dir).and_then(|w| command_of(&w)).is_some_and(|c| script_is_mine(&c, exe, args)) && !a.on.iter().any(|x| x == e.id) {
                a.found = true;
                a.on.push(e.id.into());
            }
        }
    }
    a
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on(ids: &[&str]) -> Settings {
        let mut st = Settings { adopted: true, ..Default::default() };
        for id in ids {
            st.set(id, true);
        }
        st
    }

    #[test]
    fn quick_actions() {
        let exe = PathBuf::from("/Applications/Paneldeck.app/Contents/MacOS/paneldeck");
        let sv = PathBuf::from("/Users/a/Library/Services");
        let ops = plan(&on(&["terminal", "compare"]), &[], &sv, &exe, &[], Lang::En).unwrap();
        let t = ops.iter().find(|o| o.dir.ends_with("Paneldeck – Open terminal here.workflow")).unwrap();
        let files = t.files.as_ref().unwrap();
        assert!(is_ours(&files[0].1) && files[0].1.contains("<string>public.folder</string>") && files[0].1.contains("<string>Paneldeck: Open terminal here</string>"));
        let script = command_of(&files[1].1).unwrap();
        assert_eq!(script, "for f in \"$@\"; do\n  '/Applications/Paneldeck.app/Contents/MacOS/paneldeck' '--open' \"$f\" </dev/null >/dev/null 2>&1 &\ndone");
        assert!(script_is_mine(&script, &exe, &[]) && !script_is_mine(&script, &exe, &["--profile".into(), "w".into()]));
        let c = ops.iter().find(|o| o.dir.ends_with("Paneldeck – Compare two files.workflow")).unwrap();
        assert!(command_of(&c.files.as_ref().unwrap()[1].1).unwrap().contains("\n'/Applications/Paneldeck.app/Contents/MacOS/paneldeck' '--ctx' 'compare' \"$@\" </dev/null >/dev/null 2>&1 &"));
        // alles andere: entfernen (auch die deutschen Namen)
        assert!(ops.iter().any(|o| o.dir.ends_with("Paneldeck – Terminal hier öffnen.workflow") && o.files.is_none()));
        assert!(ops.iter().any(|o| o.dir.ends_with("Paneldeck – New local chat with this folder.workflow") && o.files.is_none()));
        assert!(!ops.iter().any(|o| o.dir.ends_with("Paneldeck – Open terminal here.workflow") && o.files.is_none()), "nicht zugleich entfernen");
        // Übernahme
        let read = |d: &Path| ops.iter().find(|o| o.dir == d).and_then(|o| o.files.as_ref()).map(|f| f[1].1.clone());
        let a = adopt(&read, &sv, &exe, &[]);
        assert!(a.found && a.on == ["terminal", "compare"]);
        // veraltete Profil-Aktion
        let st = stale(&ops, &["Paneldeck – Open terminal here (Old).workflow".into(), "Other.workflow".into()], &sv);
        assert_eq!(st.len(), 1);
        assert!(info_plist("x\u{1}", ENTRIES.first().unwrap()).is_err());
        assert_eq!(bundle_name("Paneldeck: PDF: Bilder → PDF"), "Paneldeck – PDF – Bilder → PDF.workflow");
        assert_eq!(bundle_name("Paneldeck: a/b"), "Paneldeck – a-b.workflow");
    }
}
