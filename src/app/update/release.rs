//! GitHub-Releases auswerten: Antwort von `releases/latest` lesen, Dateien des Releases finden, `SHA256SUMS.txt` lesen,
//! Adressen prüfen (nur HTTPS, nur GitHub, nur dieses Repository) und entscheiden, was angeboten wird.

use super::version::Version;
use serde_json::Value;

/// Einzige Abfrage-Adresse (öffentliche API ohne Anmeldung; liefert nur reguläre Releases, keine Entwürfe/Pre-Releases).
pub const LATEST_URL: &str = "https://api.github.com/repos/zibbozz/paneldeck/releases/latest";
/// Präfix der Download-Adressen der Release-Dateien.
pub const DOWNLOAD_PREFIX: &str = "https://github.com/zibbozz/paneldeck/releases/download/";
/// Präfix der Release-Seiten („Was ist neu“).
pub const PAGE_PREFIX: &str = "https://github.com/zibbozz/paneldeck/releases/";
pub const SUMS_NAME: &str = "SHA256SUMS.txt";

/// Hosts, zu denen eine Anfrage (auch nach Weiterleitung) gehen darf. GitHub leitet Release-Dateien von github.com auf
/// `release-assets.githubusercontent.com` (früher `objects.githubusercontent.com`) weiter.
pub const HOSTS: [&str; 4] = ["api.github.com", "github.com", "objects.githubusercontent.com", "release-assets.githubusercontent.com"];

pub const MAX_JSON: u64 = 1 << 20;
pub const MAX_SUMS: u64 = 64 << 10;
/// Höchstgröße einer Release-Datei, die das Selbst-Update lädt (Installer bzw. portables ZIP; seit 3.5.0 mit llama.cpp ca. 40 bzw. 80 MB).
pub const MAX_ASSET: u64 = 256 << 20;

#[derive(Clone, Debug, PartialEq)]
pub struct Asset {
    pub name: String,
    pub url: String,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub tag: String,
    pub version: Version,
    pub assets: Vec<Asset>,
}

pub fn setup_name(v: &Version) -> String {
    format!("Paneldeck-Setup-{v}.exe")
}

/// Linux-AppImage des Releases (#149).
pub fn appimage_name(v: &Version) -> String {
    format!("Paneldeck-{v}-x86_64.AppImage")
}

pub fn zip_name(v: &Version) -> String {
    format!("paneldeck-{v}-windows-x64.zip")
}

/// Großer Installer mit Sprachpaket (ab 3.5.0).
pub fn setup_full_name(v: &Version) -> String {
    format!("Paneldeck-Setup-{v}-full.exe")
}

/// Portables ZIP mit allem, auch dem Sprachpaket (ab 3.5.0).
pub fn zip_full_name(v: &Version) -> String {
    format!("paneldeck-{v}-windows-x64-full.zip")
}

/// Höchstgröße der großen Varianten (Full-Installer, Full-ZIP; mit Sprachpaket gut 1 GB).
pub const MAX_FULL: u64 = 3 * 1024 * 1024 * 1024;

/// Ist das eine der großen Varianten (eigene Größengrenze, wird nie ganz in den Speicher gelesen)?
pub fn is_full_name(name: &str) -> bool {
    name.ends_with("-full.zip") || name.ends_with("-full.exe")
}

/// Kennungen der Komponenten für den Schalter `/WITH=` der Installer (`installer/paneldeck.nsi`).
pub const WITH_LLAMACPP: &str = "llamacpp";
pub const WITH_LANGPACK: &str = "langpack";
/// stable-diffusion.cpp (#483): nur im Full-Installer.
pub const WITH_SDCPP: &str = "sdcpp";

/// macOS-ZIP des Releases (#150): enthält `Paneldeck.app/` (Universal-Binary, ad-hoc signiert).
pub fn macos_zip_name(v: &Version) -> String {
    format!("paneldeck-{v}-macos-universal.zip")
}

/// Ordner der App im macOS-ZIP.
pub const MAC_APP_PREFIX: &str = "Paneldeck.app/";

/// Pfad von `paneldeck.exe` im portablen ZIP.
pub fn zip_exe_entry(v: &Version) -> String {
    zip_entry(v, "paneldeck.exe")
}

/// Pfad einer Datei im Programmordner des portablen ZIPs (`paneldeck-<v>/<name>`).
pub fn zip_entry(v: &Version, name: &str) -> String {
    format!("paneldeck-{v}/{name}")
}

/// Zerlegt eine HTTPS-Adresse in (Host, Pfad mit Abfrage). Lehnt alles ab, was nicht eindeutig ist:
/// anderes Schema, Benutzerangaben (`user@`), abweichender Port, Fragmente, Leer-/Steuerzeichen.
pub fn split_https(url: &str) -> Option<(String, String)> {
    let rest = url.strip_prefix("https://")?;
    if url.chars().any(|c| c.is_whitespace() || c.is_control() || c == '\\') || url.contains('#') {
        return None;
    }
    let (authority, path) = match rest.find(['/', '?']) {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    if authority.contains('@') {
        return None;
    }
    let host = match authority.split_once(':') {
        Some((h, "443")) => h,
        Some(_) => return None,
        None => authority,
    };
    if host.is_empty() || !host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-') {
        return None;
    }
    let path = if path.starts_with('?') { format!("/{path}") } else { path.to_string() };
    Some((host.to_ascii_lowercase(), path))
}

/// Darf diese Adresse abgerufen werden? Nur HTTPS zu den GitHub-Hosts in `HOSTS` (genauer Hostname, keine Unterdomains).
pub fn allowed_url(url: &str) -> bool {
    split_https(url).is_some_and(|(h, _)| HOSTS.contains(&h.as_str()))
}

/// Release-Seite einer (geprüften, regulären) Version – lokal gebaut, nicht aus der API-Antwort übernommen.
pub fn release_page(v: &Version) -> String {
    format!("{PAGE_PREFIX}tag/v{v}")
}

/// Release-Seite dieses Repositorys (nur dann wird sie im Browser geöffnet).
pub fn safe_release_page(url: &str) -> bool {
    url.starts_with(PAGE_PREFIX) && split_https(url).is_some() && !url[PAGE_PREFIX.len()..].contains("..")
}

/// Antwort von `releases/latest` lesen. Entwürfe, Pre-Releases und Tags, die keine reguläre Version `vX.Y.Z` sind, werden abgelehnt.
pub fn parse_latest(json: &[u8]) -> Result<Release, String> {
    let v: Value = serde_json::from_slice(json).map_err(|e| format!("JSON: {e}"))?;
    if v["draft"].as_bool() == Some(true) || v["prerelease"].as_bool() == Some(true) {
        return Err("pre-release/draft".into());
    }
    let tag = v["tag_name"].as_str().ok_or("tag_name")?.to_string();
    let version = Version::from_tag(&tag).ok_or_else(|| format!("tag {tag}"))?;
    let assets = v["assets"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| {
                    Some(Asset {
                        name: x["name"].as_str()?.to_string(),
                        url: x["browser_download_url"].as_str()?.to_string(),
                        size: x["size"].as_u64().unwrap_or(0),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(Release { tag, version, assets })
}

impl Release {
    /// Datei des Releases mit genau diesem Namen, deren Adresse auf dieses Repository und dieses Tag zeigt.
    pub fn asset(&self, name: &str) -> Option<&Asset> {
        let want = format!("{DOWNLOAD_PREFIX}{}/{name}", self.tag);
        self.assets.iter().find(|a| a.name == name && a.url == want)
    }
}

/// `SHA256SUMS.txt` im Format von `sha256sum`: `<64 hex>  <datei>` (Binärmodus `<hex> *<datei>` ebenso). Ungültige Zeilen
/// werden übersprungen; ein BOM am Anfang und CRLF stören nicht.
pub fn parse_sums(text: &str) -> Vec<([u8; 32], String)> {
    text.trim_start_matches('\u{feff}')
        .lines()
        .filter_map(|l| {
            let l = l.trim_end_matches('\r');
            let (hash, rest) = l.split_once(' ')?;
            let name = rest.strip_prefix(' ').or_else(|| rest.strip_prefix('*'))?;
            let name = name.trim_end();
            if name.is_empty() || name.contains(['/', '\\']) {
                return None;
            }
            Some((super::sha256::parse_hex(hash)?, name.to_string()))
        })
        .collect()
}

/// Kennung der Kommentarzeile in `SHA256SUMS.txt` mit dem Inhalts-Hash des Sprachpakets (`# <Kennung> <hex>`). Eine
/// `#`-Zeile überspringen `sha256sum -c` und `parse_sums` (ältere Paneldeck-Versionen); sie ist keine Datei.
pub const PACK_HASH_KEY: &str = "paneldeck-langpack-content-sha256";

/// Kennung der Kommentarzeile mit dem Inhalts-Hash der llama.cpp-Komponente (#404): über die Dateien unter `llamacpp/` im
/// portablen ZIP ohne die CUDA-Ordner (`super::llama::content_hash`, `tools/llamacpp.py content-hash`).
pub const LLAMA_HASH_KEY: &str = "paneldeck-llamacpp-content-sha256";

/// Inhalts-Hash des Sprachpakets aus `SHA256SUMS.txt`; `None`, wenn die Zeile fehlt, kaputt oder widersprüchlich doppelt ist.
pub fn parse_pack_hash(text: &str) -> Option<[u8; 32]> {
    parse_content_hash(text, PACK_HASH_KEY)
}

/// Inhalts-Hash zur Kennung `key` (`# <key> <hex>`) aus `SHA256SUMS.txt`; `None`, wenn die Zeile fehlt, kaputt oder
/// widersprüchlich doppelt ist. Die Kennung muss als ganzes Wort dastehen.
pub fn parse_content_hash(text: &str, key: &str) -> Option<[u8; 32]> {
    let mut found = text.trim_start_matches('\u{feff}').lines().filter_map(|l| {
        let rest = l.trim_end_matches('\r').strip_prefix('#')?.trim();
        let hex = rest.strip_prefix(key)?;
        if !hex.starts_with([' ', '\t']) {
            return None;
        }
        super::sha256::parse_hex(hex.trim())
    });
    let first = found.next()?;
    found.all(|h| h == first).then_some(first)
}

/// Erwartete Prüfsumme einer Datei; `None`, wenn sie fehlt oder widersprüchlich doppelt vorkommt.
pub fn expected_hash(sums: &[([u8; 32], String)], name: &str) -> Option<[u8; 32]> {
    let mut found = sums.iter().filter(|(_, n)| n == name).map(|(h, _)| *h);
    let first = found.next()?;
    found.all(|h| h == first).then_some(first)
}

/// Art der Installation (bestimmt, welche Datei geladen wird).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))] // Linux: nur `AppImage`, macOS: nur `MacApp`
pub enum Flavor {
    /// Mit dem Installer eingerichtet: Setup still in denselben Ordner ausführen.
    Installed,
    /// Portables ZIP: `paneldeck.exe` ersetzen.
    Portable,
    /// Linux-AppImage (#149): die `.AppImage`-Datei ersetzen (geprüft per `SHA256SUMS.txt`).
    AppImage,
    /// macOS (#150): das ganze `Paneldeck.app` aus dem ZIP ersetzen (geprüft per `SHA256SUMS.txt`).
    MacApp,
}

/// Was mit einer neueren Version möglich ist.
#[derive(Clone, Debug, PartialEq)]
pub enum Plan {
    /// Automatisch installierbar: Datei samt Prüfsummen-Datei.
    Install { asset: Asset, sums: Asset },
    /// Nur ankündigen (Link zur Release-Seite).
    AnnounceOnly(NoInstall),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoInstall {
    /// Release ohne `SHA256SUMS.txt` (2.0.0 und älter).
    NoChecksums,
    /// Die passende Datei (Setup bzw. ZIP) fehlt im Release.
    NoAsset,
    /// Hier gibt es nichts zu installieren (Linux-Pakete .deb/.rpm/Tarball: über die Paketverwaltung bzw. von Hand).
    Unsupported,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Offer {
    pub version: Version,
    pub plan: Plan,
    pub major: bool,
    /// ZIP mit Sprachpaket (#368), nur wenn neben der .exe ein Paket installiert ist (Windows); geladen wird es erst,
    /// wenn sein SHA-256 von dem des installierten abweicht (`pack::needed`).
    pub pack: Option<Asset>,
    /// Große Variante für diese Installationsart (Full-Installer bzw. Full-ZIP), falls im Release (höchstens [`MAX_FULL`]).
    pub full: Option<Asset>,
    /// Fehlende Komponenten, die das Update nachinstallieren kann (Häkchen im Dialog, Standard aus).
    pub extras: Extras,
}

/// Komponenten, die (noch) nicht installiert sind und mit dem Update dazukommen können (Windows).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Extras {
    /// llama.cpp: steckt im normalen ZIP bzw. als optionale Komponente im normalen Installer.
    pub llama: bool,
    /// Sprachpaket: nur in der großen Variante (Full-Installer bzw. Full-ZIP).
    pub pack: bool,
}

/// Was geladen und wie installiert wird, je nach Auswahl im Dialog.
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    /// Die eine Datei, die geladen wird.
    pub asset: Asset,
    /// Größengrenze für diese Datei.
    pub max: u64,
    /// Installer: Komponenten für `/WITH=` (leer = wie bisher nur die schon installierten).
    pub setup_with: Vec<&'static str>,
    /// Portabel: llama.cpp bzw. das Sprachpaket aus dem geladenen ZIP neu installieren.
    pub llama_from_zip: bool,
    pub pack_from_zip: bool,
}

/// Welche Datei für die Auswahl gezogen wird: Sprachpaket angehakt → die große Variante (Full-Installer bzw. Full-ZIP), sonst
/// immer die kleine (llama.cpp ist dort enthalten). Nur angebotene Komponenten (`offer.extras`) zählen; andere
/// Installationsarten kennen keine Komponenten. `None` = kein Installations-Plan bzw. die große Variante fehlt im Release.
pub fn choose(offer: &Offer, flavor: Option<Flavor>, llama: bool, pack: bool) -> Option<Choice> {
    let Plan::Install { asset, .. } = &offer.plan else { return None };
    let windows = matches!(flavor, Some(Flavor::Installed | Flavor::Portable));
    let (llama, pack) = (windows && llama && offer.extras.llama, windows && pack && offer.extras.pack);
    let (asset, max) = if pack { (offer.full.clone()?, MAX_FULL) } else { (asset.clone(), MAX_ASSET) };
    let installed = flavor == Some(Flavor::Installed);
    let mut setup_with = Vec::new();
    if installed && llama {
        setup_with.push(WITH_LLAMACPP);
    }
    if installed && pack {
        setup_with.push(WITH_LANGPACK);
    }
    Some(Choice { asset, max, setup_with, llama_from_zip: !installed && llama, pack_from_zip: !installed && pack })
}

/// Wie [`choose`]; ist stable-diffusion.cpp installiert (`sd`) und fällt die Wahl auf den Full-Installer, kommt `/WITH=sdcpp`
/// dazu: das Setup frischt die Komponente mit auf (#483; das Setup nimmt eine installierte zwar ohnehin mit, der Schalter
/// macht es ausdrücklich). Der Lite-Installer und die ZIPs fassen `sdcpp\` nicht an – dafür gibt es
/// „stable-diffusion.cpp aktualisieren“ (`super::sdcpp`).
pub fn choose_with_sd(offer: &Offer, flavor: Option<Flavor>, llama: bool, pack: bool, sd: bool) -> Option<Choice> {
    let mut c = choose(offer, flavor, llama, pack)?;
    if sd && flavor == Some(Flavor::Installed) && c.setup_with.contains(&WITH_LANGPACK) {
        c.setup_with.push(WITH_SDCPP);
    }
    Some(c)
}

/// Große Variante des Releases für diese Installationsart (genauer Name, Adresse dieses Repositorys, höchstens [`MAX_FULL`]).
pub fn full_asset(rel: &Release, flavor: Option<Flavor>) -> Option<Asset> {
    let name = match flavor? {
        Flavor::Installed => setup_full_name(&rel.version),
        Flavor::Portable => zip_full_name(&rel.version),
        _ => return None,
    };
    rel.asset(&name).filter(|a| a.size <= MAX_FULL).cloned()
}

#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    UpToDate,
    /// Neuere Version; `skipped` = der Nutzer hat genau diese Version übersprungen.
    Newer { offer: Offer, skipped: bool },
}

/// Entscheidung für ein abgefragtes Release: nie ein Downgrade, keine gleiche Version.
pub fn evaluate(current: &Version, rel: &Release, flavor: Option<Flavor>, skip_version: &str) -> Outcome {
    if rel.version <= *current {
        return Outcome::UpToDate;
    }
    let plan = match flavor {
        None => Plan::AnnounceOnly(NoInstall::Unsupported),
        Some(f) => {
            let name = match f {
                Flavor::Installed => setup_name(&rel.version),
                Flavor::Portable => zip_name(&rel.version),
                Flavor::AppImage => appimage_name(&rel.version),
                Flavor::MacApp => macos_zip_name(&rel.version),
            };
            match (rel.asset(SUMS_NAME), rel.asset(&name)) {
                (None, _) => Plan::AnnounceOnly(NoInstall::NoChecksums),
                (Some(_), None) => Plan::AnnounceOnly(NoInstall::NoAsset),
                (Some(_), Some(a)) if a.size > MAX_ASSET => Plan::AnnounceOnly(NoInstall::NoAsset),
                (Some(s), Some(a)) => Plan::Install { asset: a.clone(), sums: s.clone() },
            }
        }
    };
    let offer = Offer { version: rel.version.clone(), plan, major: current.is_major_jump(&rel.version), pack: None, full: None, extras: Extras::default() };
    Outcome::Newer { skipped: !skip_version.is_empty() && skip_version == rel.version.to_string(), offer }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// Gekürzte echte Antwort der GitHub-API (Felder, die wir lesen, plus Beiwerk).
    pub(crate) fn fixture(tag: &str, with_sums: bool) -> String {
        let v = tag.trim_start_matches('v');
        let mut assets = vec![
            format!(r#"{{"name":"paneldeck-{v}-windows-x64.zip","size":17399219,"content_type":"application/zip","browser_download_url":"https://github.com/zibbozz/paneldeck/releases/download/{tag}/paneldeck-{v}-windows-x64.zip","uploader":{{"login":"x"}}}}"#),
            format!(r#"{{"name":"Paneldeck-Setup-{v}.exe","size":15499036,"browser_download_url":"https://github.com/zibbozz/paneldeck/releases/download/{tag}/Paneldeck-Setup-{v}.exe"}}"#),
        ];
        if with_sums {
            assets.push(format!(r#"{{"name":"SHA256SUMS.txt","size":180,"browser_download_url":"https://github.com/zibbozz/paneldeck/releases/download/{tag}/SHA256SUMS.txt"}}"#));
        }
        format!(
            r#"{{"url":"https://api.github.com/repos/zibbozz/paneldeck/releases/1","html_url":"https://github.com/zibbozz/paneldeck/releases/tag/{tag}","id":1,"tag_name":"{tag}","target_commitish":"release/2.1","name":"Paneldeck {v} – Title","draft":false,"prerelease":false,"created_at":"2026-11-15T08:00:00Z","assets":[{}],"body":"Text"}}"#,
            assets.join(",")
        )
    }

    #[test]
    fn parses_fixture() {
        let r = parse_latest(fixture("v2.1.0", true).as_bytes()).unwrap();
        assert_eq!(r.version, Version::new(2, 1, 0));
        assert_eq!(r.tag, "v2.1.0");
        assert_eq!(release_page(&r.version), "https://github.com/zibbozz/paneldeck/releases/tag/v2.1.0");
        assert!(safe_release_page(&release_page(&r.version)));
        assert_eq!(r.assets.len(), 3);
        assert_eq!(r.asset("Paneldeck-Setup-2.1.0.exe").unwrap().size, 15499036);
        assert!(r.asset(SUMS_NAME).is_some());
        assert!(r.asset("nope").is_none());
    }

    #[test]
    fn rejects_bad_releases() {
        let pre = fixture("v2.1.0", true).replace(r#""prerelease":false"#, r#""prerelease":true"#);
        assert!(parse_latest(pre.as_bytes()).is_err());
        let draft = fixture("v2.1.0", true).replace(r#""draft":false"#, r#""draft":true"#);
        assert!(parse_latest(draft.as_bytes()).is_err());
        assert!(parse_latest(fixture("v2.1.0-rc.1", true).as_bytes()).is_err());
        assert!(parse_latest(fixture("2.1.0", true).as_bytes()).is_err());
        assert!(parse_latest(b"not json").is_err());
        assert!(parse_latest(b"{}").is_err());
        // Fehlende Assets sind kein Fehler (nur ankündigen)
        assert!(parse_latest(br#"{"tag_name":"v3.0.0"}"#).unwrap().assets.is_empty());
    }

    #[test]
    fn asset_must_point_to_this_repo_and_tag() {
        let j = fixture("v2.1.0", true).replace("https://github.com/zibbozz/paneldeck/releases/download/v2.1.0/Paneldeck-Setup", "https://github.com/evil/paneldeck/releases/download/v2.1.0/Paneldeck-Setup");
        let r = parse_latest(j.as_bytes()).unwrap();
        assert!(r.asset("Paneldeck-Setup-2.1.0.exe").is_none());
        let j = fixture("v2.1.0", true).replace("download/v2.1.0/paneldeck-2.1.0", "download/v2.0.0/paneldeck-2.1.0");
        assert!(parse_latest(j.as_bytes()).unwrap().asset("paneldeck-2.1.0-windows-x64.zip").is_none());
    }

    #[test]
    fn sums_format() {
        let h1 = "a".repeat(64);
        let h2 = "B".repeat(64);
        let text = format!("\u{feff}{h1}  Paneldeck-Setup-2.1.0.exe\r\n{h2} *paneldeck-2.1.0-windows-x64.zip\n\nGarbage line\n{h1}  ../evil.exe\nabc  short.txt\n");
        let s = parse_sums(&text);
        assert_eq!(s.len(), 2);
        assert_eq!(expected_hash(&s, "Paneldeck-Setup-2.1.0.exe"), Some([0xaa; 32]));
        assert_eq!(expected_hash(&s, "paneldeck-2.1.0-windows-x64.zip"), Some([0xbb; 32]));
        assert_eq!(expected_hash(&s, "SHA256SUMS.txt"), None);
        // Widersprüchlich doppelt → nicht vertrauen
        let twice = format!("{h1}  a.exe\n{h2}  a.exe\n");
        assert_eq!(expected_hash(&parse_sums(&twice), "a.exe"), None);
        let same = format!("{h1}  a.exe\n{h1}  a.exe\n");
        assert!(expected_hash(&parse_sums(&same), "a.exe").is_some());
    }

    #[test]
    fn url_whitelist() {
        assert!(allowed_url(LATEST_URL));
        assert!(allowed_url("https://github.com/zibbozz/paneldeck/releases/download/v2.1.0/x.zip"));
        assert!(allowed_url("https://release-assets.githubusercontent.com/github-production-release-asset/1/2?sp=r&sig=a%2Fb"));
        assert!(allowed_url("https://objects.githubusercontent.com/x"));
        assert!(allowed_url("https://GitHub.com:443/x"));
        for bad in [
            "http://github.com/x",
            "https://github.com.evil.com/x",
            "https://evil.com/github.com",
            "https://sub.github.com/x",
            "https://user@github.com/x",
            "https://github.com@evil.com/x",
            "https://github.com:8443/x",
            "https://github.com/x#frag",
            "https://github.com/a b",
            "https://github.com\\@evil.com/",
            "ftp://github.com/x",
            "https://",
            "//github.com/x",
            "",
        ] {
            assert!(!allowed_url(bad), "{bad}");
        }
        assert_eq!(split_https("https://api.github.com?x=1"), Some(("api.github.com".into(), "/?x=1".into())));
        assert_eq!(split_https("https://github.com"), Some(("github.com".into(), "/".into())));
    }

    #[test]
    fn release_page_check() {
        assert!(safe_release_page("https://github.com/zibbozz/paneldeck/releases/tag/v2.1.0"));
        assert!(!safe_release_page("https://github.com/zibbozz/paneldeck-evil/releases/tag/v2.1.0"));
        assert!(!safe_release_page("https://github.com/zibbozz/paneldeck/releases/../../evil"));
        assert!(!safe_release_page("http://github.com/zibbozz/paneldeck/releases/tag/v2.1.0"));
        assert!(!safe_release_page("javascript:alert(1)"));
        assert!(!safe_release_page(""));
    }

    #[test]
    fn evaluate_offers() {
        let cur = Version::new(2, 1, 0);
        let r = |tag: &str, sums: bool| parse_latest(fixture(tag, sums).as_bytes()).unwrap();
        // Gleich oder älter: nie anbieten (kein Downgrade)
        assert_eq!(evaluate(&cur, &r("v2.1.0", true), Some(Flavor::Installed), ""), Outcome::UpToDate);
        assert_eq!(evaluate(&cur, &r("v2.0.0", true), Some(Flavor::Portable), ""), Outcome::UpToDate);
        // Neuere Version: passende Datei je Installationsart
        let Outcome::Newer { offer, skipped } = evaluate(&cur, &r("v2.2.0", true), Some(Flavor::Installed), "") else { panic!() };
        assert!(!skipped && !offer.major);
        let Plan::Install { asset, sums } = &offer.plan else { panic!() };
        assert_eq!(asset.name, "Paneldeck-Setup-2.2.0.exe");
        assert_eq!(sums.name, SUMS_NAME);
        let Outcome::Newer { offer, .. } = evaluate(&cur, &r("v2.2.0", true), Some(Flavor::Portable), "") else { panic!() };
        let Plan::Install { asset, .. } = &offer.plan else { panic!() };
        assert_eq!(asset.name, "paneldeck-2.2.0-windows-x64.zip");
        // Ohne Prüfsummen nur ankündigen
        let Outcome::Newer { offer, .. } = evaluate(&cur, &r("v2.2.0", false), Some(Flavor::Installed), "") else { panic!() };
        assert_eq!(offer.plan, Plan::AnnounceOnly(NoInstall::NoChecksums));
        // Fehlende Datei, kein Windows
        let mut rel = r("v2.2.0", true);
        rel.assets.retain(|a| !a.name.ends_with(".zip"));
        let Outcome::Newer { offer, .. } = evaluate(&cur, &rel, Some(Flavor::Portable), "") else { panic!() };
        assert_eq!(offer.plan, Plan::AnnounceOnly(NoInstall::NoAsset));
        let Outcome::Newer { offer, .. } = evaluate(&cur, &r("v2.2.0", true), None, "") else { panic!() };
        assert_eq!(offer.plan, Plan::AnnounceOnly(NoInstall::Unsupported));
        // Zu große Datei wird nicht geladen
        let mut rel = r("v2.2.0", true);
        rel.assets.iter_mut().for_each(|a| a.size = MAX_ASSET + 1);
        let Outcome::Newer { offer, .. } = evaluate(&cur, &rel, Some(Flavor::Installed), "") else { panic!() };
        assert_eq!(offer.plan, Plan::AnnounceOnly(NoInstall::NoAsset));
        // Hauptversion und übersprungene Version
        let Outcome::Newer { offer, skipped } = evaluate(&cur, &r("v3.0.0", true), Some(Flavor::Installed), "3.0.0") else { panic!() };
        assert!(offer.major && skipped);
        let Outcome::Newer { skipped, .. } = evaluate(&cur, &r("v3.0.1", true), Some(Flavor::Installed), "3.0.0") else { panic!() };
        assert!(!skipped, "eine neuere Version als die übersprungene wird wieder angeboten");
        // Eigene Pre-Release-Version: die reguläre gleiche Nummer ist neuer
        assert!(matches!(evaluate(&Version::parse("2.2.0-dev").unwrap(), &r("v2.2.0", true), Some(Flavor::Installed), ""), Outcome::Newer { .. }));
    }

    /// Auswahl „fehlende Komponenten nachinstallieren“: welche Datei gezogen wird und welche Schalter das Setup bekommt.
    #[test]
    fn component_choice_picks_the_file() {
        let cur = Version::new(2, 1, 0);
        let v = "2.2.0";
        let full = |tag: &str| {
            fixture(tag, true).replacen(
                r#""assets":["#,
                &format!(r#""assets":[{{"name":"Paneldeck-Setup-{v}-full.exe","size":1400000000,"browser_download_url":"https://github.com/zibbozz/paneldeck/releases/download/{tag}/Paneldeck-Setup-{v}-full.exe"}},{{"name":"paneldeck-{v}-windows-x64-full.zip","size":1300000000,"browser_download_url":"https://github.com/zibbozz/paneldeck/releases/download/{tag}/paneldeck-{v}-windows-x64-full.zip"}},"#),
                1,
            )
        };
        let rel = parse_latest(full("v2.2.0").as_bytes()).unwrap();
        let offer_for = |flavor: Flavor, extras: Extras| {
            let Outcome::Newer { mut offer, .. } = evaluate(&cur, &rel, Some(flavor), "") else { panic!() };
            offer.full = full_asset(&rel, Some(flavor));
            offer.extras = extras;
            offer
        };
        let both = Extras { llama: true, pack: true };
        // Installer
        let o = offer_for(Flavor::Installed, both);
        assert_eq!(o.full.as_ref().map(|a| a.name.as_str()), Some("Paneldeck-Setup-2.2.0-full.exe"));
        let c = choose(&o, Some(Flavor::Installed), false, false).unwrap();
        assert_eq!((c.asset.name.as_str(), c.setup_with.len(), c.max), ("Paneldeck-Setup-2.2.0.exe", 0, MAX_ASSET), "nichts angehakt: wie bisher");
        let c = choose(&o, Some(Flavor::Installed), true, false).unwrap();
        assert_eq!((c.asset.name.as_str(), c.setup_with.clone()), ("Paneldeck-Setup-2.2.0.exe", vec![WITH_LLAMACPP]), "nur llama.cpp: kleiner Installer mit /WITH=llamacpp");
        let c = choose(&o, Some(Flavor::Installed), false, true).unwrap();
        assert_eq!((c.asset.name.as_str(), c.setup_with.clone(), c.max), ("Paneldeck-Setup-2.2.0-full.exe", vec![WITH_LANGPACK], MAX_FULL), "nur Sprachpaket: Full-Installer, llama.cpp nicht mit");
        let c = choose(&o, Some(Flavor::Installed), true, true).unwrap();
        assert_eq!((c.asset.name.as_str(), c.setup_with.clone()), ("Paneldeck-Setup-2.2.0-full.exe", vec![WITH_LLAMACPP, WITH_LANGPACK]));
        assert!(!c.llama_from_zip && !c.pack_from_zip);
        // stable-diffusion.cpp installiert (#483): mit dem Full-Installer ausdrücklich /WITH=sdcpp, der Lite-Installer hat es nicht
        let c = choose_with_sd(&o, Some(Flavor::Installed), true, true, true).unwrap();
        assert_eq!(c.setup_with, vec![WITH_LLAMACPP, WITH_LANGPACK, WITH_SDCPP]);
        assert_eq!(choose_with_sd(&o, Some(Flavor::Installed), true, false, true).unwrap().setup_with, vec![WITH_LLAMACPP]);
        assert_eq!(choose_with_sd(&o, Some(Flavor::Installed), false, true, false).unwrap().setup_with, vec![WITH_LANGPACK], "nicht installiert: nicht mit");
        // Portabel
        let o = offer_for(Flavor::Portable, both);
        assert!(choose_with_sd(&o, Some(Flavor::Portable), true, true, true).unwrap().setup_with.is_empty(), "portabel: keine Setup-Schalter");
        let c = choose(&o, Some(Flavor::Portable), false, false).unwrap();
        assert_eq!((c.asset.name.as_str(), c.llama_from_zip, c.pack_from_zip), ("paneldeck-2.2.0-windows-x64.zip", false, false));
        let c = choose(&o, Some(Flavor::Portable), true, false).unwrap();
        assert_eq!((c.asset.name.as_str(), c.llama_from_zip, c.pack_from_zip), ("paneldeck-2.2.0-windows-x64.zip", true, false), "llama.cpp steckt im kleinen ZIP");
        let c = choose(&o, Some(Flavor::Portable), false, true).unwrap();
        assert_eq!((c.asset.name.as_str(), c.llama_from_zip, c.pack_from_zip, c.max), ("paneldeck-2.2.0-windows-x64-full.zip", false, true, MAX_FULL));
        assert!(c.setup_with.is_empty(), "portabel: keine Setup-Schalter");
        // Schon installierte Komponenten werden nicht angeboten: Häkchen zählen dann nicht
        let o = offer_for(Flavor::Installed, Extras { llama: false, pack: false });
        let c = choose(&o, Some(Flavor::Installed), true, true).unwrap();
        assert_eq!((c.asset.name.as_str(), c.setup_with.len()), ("Paneldeck-Setup-2.2.0.exe", 0));
        // Große Variante fehlt bzw. zu groß: kein Plan mit Sprachpaket
        let mut o = offer_for(Flavor::Portable, both);
        o.full = None;
        assert!(choose(&o, Some(Flavor::Portable), false, true).is_none());
        assert!(choose(&o, Some(Flavor::Portable), true, false).is_some());
        let mut big = rel.clone();
        big.assets.iter_mut().for_each(|a| a.size = MAX_FULL + 1);
        assert!(full_asset(&big, Some(Flavor::Portable)).is_none());
        // Andere Installationsarten: keine Komponenten, keine große Variante
        assert!(full_asset(&rel, Some(Flavor::AppImage)).is_none() && full_asset(&rel, None).is_none());
        let mut o = offer_for(Flavor::Portable, both);
        o.plan = Plan::AnnounceOnly(NoInstall::NoAsset);
        assert!(choose(&o, Some(Flavor::Portable), true, true).is_none());
        assert!(is_full_name("paneldeck-2.2.0-windows-x64-full.zip") && is_full_name("Paneldeck-Setup-2.2.0-full.exe") && !is_full_name("paneldeck-2.2.0-windows-x64.zip"));
    }
}
