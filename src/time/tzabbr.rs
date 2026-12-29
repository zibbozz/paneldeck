//! Zeitzonen-Kürzel der Weltuhren (#412, ab 3.5.0): „14:05 PST“ an jeder Uhr und die Suche nach Kürzeln („PST“, „CEST“,
//! „IST“) in der Zonensuche.
//!
//! Quelle ist die tzdata von `chrono-tz` (2025b in 0.10.4) zur Laufzeit plus eine **kleine kuratierte Ergänzung** im Code für
//! Zonen, die in tzdata nur numerische Pseudo-Kürzel haben („+03“ in Riad, Dubai, Singapur …). Nie ein Internet-Abruf.
//!
//! * **Anzeige** ([`abbreviation`]): das echte tzdata-Kürzel des Zeitpunkts (Berlin CET/CEST, Los Angeles PST/PDT – die
//!   Sommerzeit schaltet von selbst), sonst das kuratierte für Zone + aktuellen Abstand (Riad → AST), sonst keins.
//!   Numerische Pseudo-Kürzel werden nie gezeigt. tzdata gewinnt immer (Manila zeigt „PST“ wie tzdata).
//! * **Suche** ([`Index::search`]): Tabelle aller Kürzel des Kalenderjahres (beide Formen zählen das ganze Jahr), an den
//!   Monatsmitten gesampelt – `chrono-tz` kann die Kürzel einer Zone nicht auflisten. Einmal je Kalenderjahr gebaut
//!   ([`index_for`]). Genaue Treffer ab 2 Zeichen, Präfix-Treffer ab 3 Zeichen darunter; „UTC“, „UT“, „Z“, „Zulu“ führen
//!   direkt zu `Etc/UTC`; „GMT“ hat drei Bedeutungen (ohne Sommerzeit, London, Dublin). Mehrdeutige Kürzel (CST, IST, PST,
//!   AST …) liefern je Bedeutung eine Zeile in fester Relevanzreihenfolge ([`PRIORITY`]), sonst nach UTC-Abstand.
//! * Gespeichert wird nur der IANA-Name der Uhr; das Kürzel ergibt sich aus Zone + Datum.
//!
//! Die kuratierte Liste prüft ein Test gegen tzdata (Abstände stimmen, kein Eintrag überdeckt ein echtes tzdata-Kürzel) –
//! so fällt Drift beim nächsten `chrono-tz`-Update auf.

use crate::state::Lang;
use chrono::{DateTime, Datelike, Offset, TimeZone, Utc};
use chrono_tz::{OffsetName, Tz};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

/// Ein kuratiertes Kürzel für Zonen ohne echtes tzdata-Kürzel bei diesem Abstand. Die erste Zone vertritt die Bedeutung.
/// Steht eine Zone hier, die bei diesem Abstand ein echtes tzdata-Kürzel hat (Manila: PST), ist der Eintrag nur ein
/// Such-Alias (`alias: true`): „PHT“ findet Manila, angezeigt wird weiter „PST“.
pub struct Curated {
    pub abbr: &'static str,
    pub offset_min: i32,
    pub zones: &'static [&'static str],
    pub de: &'static str,
    pub en: &'static str,
    pub alias: bool,
}

const fn cur(abbr: &'static str, offset_min: i32, zones: &'static [&'static str], de: &'static str, en: &'static str) -> Curated {
    Curated { abbr, offset_min, zones, de, en, alias: false }
}

/// Kuratierte Ergänzung (nur weit verbreitete Kürzel). Neue Kollisionen (BST UK/Bangladesch, AMT Armenien/Amazonas) landen
/// in der Auswahlliste.
pub const CURATED: &[Curated] = &[
    cur("AST", 180, &["Asia/Riyadh", "Asia/Baghdad", "Asia/Kuwait", "Asia/Qatar", "Asia/Bahrain", "Asia/Aden"], "Arabien", "Arabia"),
    cur("GST", 240, &["Asia/Dubai", "Asia/Muscat"], "Golf", "Gulf"),
    cur("SGT", 480, &["Asia/Singapore"], "Singapur", "Singapore"),
    cur("ICT", 420, &["Asia/Bangkok", "Asia/Ho_Chi_Minh", "Asia/Phnom_Penh", "Asia/Vientiane"], "Indochina", "Indochina"),
    cur("IRST", 210, &["Asia/Tehran"], "Iran", "Iran"),
    cur(
        "BRT",
        -180,
        &["America/Sao_Paulo", "America/Bahia", "America/Fortaleza", "America/Recife", "America/Belem", "America/Maceio", "America/Araguaina", "America/Santarem"],
        "Brasília",
        "Brasília",
    ),
    cur(
        "ART",
        -180,
        &[
            "America/Argentina/Buenos_Aires",
            "America/Argentina/Cordoba",
            "America/Argentina/Mendoza",
            "America/Argentina/Salta",
            "America/Argentina/Jujuy",
            "America/Argentina/Tucuman",
            "America/Argentina/Catamarca",
            "America/Argentina/La_Rioja",
            "America/Argentina/San_Juan",
            "America/Argentina/San_Luis",
            "America/Argentina/Rio_Gallegos",
            "America/Argentina/Ushuaia",
        ],
        "Argentinien",
        "Argentina",
    ),
    cur("TRT", 180, &["Europe/Istanbul"], "Türkei", "Turkey"),
    cur("MYT", 480, &["Asia/Kuala_Lumpur", "Asia/Kuching"], "Malaysia", "Malaysia"),
    Curated { abbr: "PHT", offset_min: 480, zones: &["Asia/Manila"], de: "Philippinen", en: "Philippines", alias: true },
    cur("NPT", 345, &["Asia/Kathmandu"], "Nepal", "Nepal"),
    cur("BST", 360, &["Asia/Dhaka"], "Bangladesch", "Bangladesh"),
    cur("VET", -240, &["America/Caracas"], "Venezuela", "Venezuela"),
    cur("COT", -300, &["America/Bogota"], "Kolumbien", "Colombia"),
    cur("PET", -300, &["America/Lima"], "Peru", "Peru"),
    cur("ECT", -300, &["America/Guayaquil"], "Ecuador", "Ecuador"),
    cur("BOT", -240, &["America/La_Paz"], "Bolivien", "Bolivia"),
    cur("UYT", -180, &["America/Montevideo"], "Uruguay", "Uruguay"),
    cur("CLT", -240, &["America/Santiago"], "Chile", "Chile"),
    cur("CLST", -180, &["America/Santiago"], "Chile", "Chile"),
    cur("GET", 240, &["Asia/Tbilisi"], "Georgien", "Georgia"),
    cur("AMT", 240, &["Asia/Yerevan"], "Armenien", "Armenia"),
    cur("AMT", -240, &["America/Manaus", "America/Porto_Velho", "America/Boa_Vista", "America/Cuiaba", "America/Campo_Grande"], "Amazonas", "Amazon"),
    cur("AZT", 240, &["Asia/Baku"], "Aserbaidschan", "Azerbaijan"),
    cur("UZT", 300, &["Asia/Tashkent", "Asia/Samarkand"], "Usbekistan", "Uzbekistan"),
    cur("AFT", 270, &["Asia/Kabul"], "Afghanistan", "Afghanistan"),
    cur("MMT", 390, &["Asia/Yangon"], "Myanmar", "Myanmar"),
    cur("YEKT", 300, &["Asia/Yekaterinburg"], "Jekaterinburg", "Yekaterinburg"),
    cur("OMST", 360, &["Asia/Omsk"], "Omsk", "Omsk"),
    cur("NOVT", 420, &["Asia/Novosibirsk"], "Nowosibirsk", "Novosibirsk"),
    cur("KRAT", 420, &["Asia/Krasnoyarsk"], "Krasnojarsk", "Krasnoyarsk"),
    cur("IRKT", 480, &["Asia/Irkutsk"], "Irkutsk", "Irkutsk"),
    cur("YAKT", 540, &["Asia/Yakutsk"], "Jakutsk", "Yakutsk"),
    cur("VLAT", 600, &["Asia/Vladivostok"], "Wladiwostok", "Vladivostok"),
    cur("MAGT", 660, &["Asia/Magadan"], "Magadan", "Magadan"),
    cur("PETT", 720, &["Asia/Kamchatka"], "Kamtschatka", "Kamchatka"),
    cur("FJT", 720, &["Pacific/Fiji"], "Fidschi", "Fiji"),
    cur("ULAT", 480, &["Asia/Ulaanbaatar"], "Mongolei", "Mongolia"),
];

/// Namen der Bedeutungen echter tzdata-Kürzel: (Kürzel, Abstand, Variante, deutsch, englisch, vertretende Zone).
/// Die Variante trennt nur „GMT“: `""` ohne Sommerzeit, `uk` London (GMT/BST), `ie` Dublin (GMT/IST).
const NAMES: &[(&str, i32, &str, &str, &str, &str)] = &[
    ("ACDT", 630, "", "Zentralaustralien", "Central Australia", "Australia/Adelaide"),
    ("ACST", 570, "", "Zentralaustralien", "Central Australia", "Australia/Adelaide"),
    ("ADT", -180, "", "Atlantik", "Atlantic", "America/Halifax"),
    ("AST", -240, "", "Atlantik", "Atlantic", "America/Halifax"),
    ("AEDT", 660, "", "Ostaustralien", "Eastern Australia", "Australia/Sydney"),
    ("AEST", 600, "", "Ostaustralien", "Eastern Australia", "Australia/Sydney"),
    ("AKDT", -480, "", "Alaska", "Alaska", "America/Anchorage"),
    ("AKST", -540, "", "Alaska", "Alaska", "America/Anchorage"),
    ("AWST", 480, "", "Westaustralien", "Western Australia", "Australia/Perth"),
    ("BST", 60, "", "Vereinigtes Königreich", "United Kingdom", "Europe/London"),
    ("CAT", 120, "", "Zentralafrika", "Central Africa", "Africa/Maputo"),
    ("CDT", -300, "", "US-Zentral", "US Central", "America/Chicago"),
    ("CST", -360, "", "US-Zentral", "US Central", "America/Chicago"),
    ("CDT", -240, "", "Kuba", "Cuba", "America/Havana"),
    ("CST", -300, "", "Kuba", "Cuba", "America/Havana"),
    ("CEST", 120, "", "Mitteleuropa", "Central Europe", "Europe/Berlin"),
    ("CET", 60, "", "Mitteleuropa", "Central Europe", "Europe/Berlin"),
    ("CST", 480, "", "China", "China", "Asia/Shanghai"),
    ("ChST", 600, "", "Chamorro", "Chamorro", "Pacific/Guam"),
    ("EAT", 180, "", "Ostafrika", "East Africa", "Africa/Nairobi"),
    ("EDT", -240, "", "US-Ost", "US Eastern", "America/New_York"),
    ("EST", -300, "", "US-Ost", "US Eastern", "America/New_York"),
    ("EEST", 180, "", "Osteuropa", "Eastern Europe", "Europe/Athens"),
    ("EET", 120, "", "Osteuropa", "Eastern Europe", "Europe/Athens"),
    ("GMT", 0, "", "Greenwich ohne Sommerzeit", "Greenwich, no daylight saving", "Atlantic/Reykjavik"),
    ("GMT", 0, "uk", "Vereinigtes Königreich", "United Kingdom", "Europe/London"),
    ("GMT", 0, "ie", "Irland", "Ireland", "Europe/Dublin"),
    ("HDT", -540, "", "Hawaii-Aleuten", "Hawaii–Aleutian", "America/Adak"),
    ("HST", -600, "", "Hawaii-Aleuten", "Hawaii–Aleutian", "Pacific/Honolulu"),
    ("HKT", 480, "", "Hongkong", "Hong Kong", "Asia/Hong_Kong"),
    ("IDT", 180, "", "Israel", "Israel", "Asia/Jerusalem"),
    ("IST", 120, "", "Israel", "Israel", "Asia/Jerusalem"),
    ("IST", 60, "", "Irland", "Ireland", "Europe/Dublin"),
    ("IST", 330, "", "Indien", "India", "Asia/Kolkata"),
    ("JST", 540, "", "Japan", "Japan", "Asia/Tokyo"),
    ("KST", 540, "", "Korea", "Korea", "Asia/Seoul"),
    ("MDT", -360, "", "US-Gebirge", "US Mountain", "America/Denver"),
    ("MST", -420, "", "US-Gebirge", "US Mountain", "America/Denver"),
    ("MSK", 180, "", "Moskau", "Moscow", "Europe/Moscow"),
    ("NDT", -150, "", "Neufundland", "Newfoundland", "America/St_Johns"),
    ("NST", -210, "", "Neufundland", "Newfoundland", "America/St_Johns"),
    ("NZDT", 780, "", "Neuseeland", "New Zealand", "Pacific/Auckland"),
    ("NZST", 720, "", "Neuseeland", "New Zealand", "Pacific/Auckland"),
    ("PDT", -420, "", "US-Pazifik", "US Pacific", "America/Los_Angeles"),
    ("PST", -480, "", "US-Pazifik", "US Pacific", "America/Los_Angeles"),
    ("PKT", 300, "", "Pakistan", "Pakistan", "Asia/Karachi"),
    ("PST", 480, "", "Philippinen", "Philippines", "Asia/Manila"),
    ("SAST", 120, "", "Südafrika", "South Africa", "Africa/Johannesburg"),
    ("SST", -660, "", "Amerikanisch-Samoa", "American Samoa", "Pacific/Pago_Pago"),
    ("UTC", 0, "", "Koordinierte Weltzeit", "Coordinated Universal Time", "Etc/UTC"),
    ("WAT", 60, "", "Westafrika", "West Africa", "Africa/Lagos"),
    ("WEST", 60, "", "Westeuropa", "Western Europe", "Europe/Lisbon"),
    ("WET", 0, "", "Westeuropa", "Western Europe", "Europe/Lisbon"),
    ("WIB", 420, "", "Westindonesien", "Western Indonesia", "Asia/Jakarta"),
    ("WIT", 540, "", "Ostindonesien", "Eastern Indonesia", "Asia/Jayapura"),
    ("WITA", 480, "", "Zentralindonesien", "Central Indonesia", "Asia/Makassar"),
];

/// Feste Relevanzreihenfolge mehrdeutiger Kürzel: (Kürzel, [(Abstand, Variante)]). Bedeutungen ohne Eintrag folgen nach
/// UTC-Abstand.
pub const PRIORITY: &[(&str, &[(i32, &str)])] = &[
    ("IST", &[(330, ""), (120, ""), (60, "")]),
    ("CST", &[(-360, ""), (480, ""), (-300, "")]),
    ("PST", &[(-480, ""), (480, "")]),
    ("AST", &[(-240, ""), (180, "")]),
    ("GMT", &[(0, ""), (0, "uk"), (0, "ie")]),
];

/// Deutsche Kürzel, die die Suche als Alias kennt (angezeigt wird das internationale).
const ALIASES: &[(&str, &str)] = &[("MEZ", "CET"), ("MESZ", "CEST"), ("OEZ", "EET"), ("OESZ", "EEST"), ("WEZ", "WET"), ("WESZ", "WEST")];

/// Suchwörter, die direkt zu `Etc/UTC` führen.
const UTC_WORDS: &[&str] = &["UTC", "UT", "Z", "ZULU"];

/// Veraltete Aliasnamen aus tzdatas `backward` (ohne den Abschnitt „Pre-2013 practice“, dessen Städte wie Amsterdam oder
/// Oslo gültig bleiben). Sie erscheinen nicht im Abschnitt „Kürzel“ der Suche; als Uhr gewählt zeigen sie ihr Kürzel trotzdem.
const OUTDATED: &[&str] = &[
    "Australia/ACT", "Australia/LHI", "Australia/NSW", "Australia/North", "Australia/Queensland", "Australia/South", "Australia/Tasmania", "Australia/Victoria",
    "Australia/West", "Australia/Yancowinna", "America/Buenos_Aires", "America/Catamarca", "America/Cordoba", "America/Indianapolis", "America/Jujuy",
    "America/Knox_IN", "America/Louisville", "America/Mendoza", "America/Virgin", "Pacific/Samoa", "Africa/Timbuktu", "America/Argentina/ComodRivadavia",
    "America/Atka", "America/Coral_Harbour", "America/Ensenada", "America/Fort_Wayne", "America/Montreal", "America/Nipigon", "America/Pangnirtung",
    "America/Porto_Acre", "America/Rainy_River", "America/Rosario", "America/Santa_Isabel", "America/Shiprock", "America/Thunder_Bay", "America/Yellowknife",
    "Antarctica/South_Pole", "Asia/Choibalsan", "Asia/Chongqing", "Asia/Harbin", "Asia/Kashgar", "Asia/Tel_Aviv", "Atlantic/Jan_Mayen", "Australia/Canberra",
    "Australia/Currie", "Europe/Belfast", "Europe/Tiraspol", "Europe/Uzhgorod", "Europe/Zaporozhye", "Pacific/Enderbury", "Pacific/Johnston", "Pacific/Yap",
    "Africa/Asmera", "America/Godthab", "Asia/Ashkhabad", "Asia/Calcutta", "Asia/Chungking", "Asia/Dacca", "Asia/Istanbul", "Asia/Katmandu", "Asia/Macao",
    "Asia/Rangoon", "Asia/Saigon", "Asia/Thimbu", "Asia/Ujung_Pandang", "Asia/Ulan_Bator", "Atlantic/Faeroe", "Europe/Kiev", "Europe/Nicosia", "Pacific/Ponape",
    "Pacific/Truk",
];

/// Veralteter Name, der nicht im Abschnitt „Kürzel“ erscheint: ohne `/` (`EST5EDT`, `GB`, `Japan`), alte Länder-Präfixe
/// (`US/`, `Canada/` …), `Etc/*` außer `Etc/UTC` und die Liste [`OUTDATED`].
pub fn is_outdated(name: &str) -> bool {
    if !name.contains('/') {
        return true;
    }
    if name.starts_with("Etc/") {
        return name != "Etc/UTC";
    }
    ["US/", "Canada/", "Brazil/", "Chile/", "Mexico/", "SystemV/"].iter().any(|p| name.starts_with(p)) || OUTDATED.contains(&name)
}

/// Echtes Kürzel (Buchstaben, mindestens zwei) – kein numerisches Pseudo-Kürzel wie „+03“ oder „-0530“.
fn is_real(a: &str) -> bool {
    a.len() >= 2 && a.chars().all(|c| c.is_ascii_alphabetic())
}

/// Abstand (Minuten) und echtes tzdata-Kürzel einer Zone zu einem Zeitpunkt.
fn tzdata_form(zone: Tz, at: DateTime<Utc>) -> (i32, Option<String>) {
    let t = at.with_timezone(&zone);
    let off = t.offset().fix().local_minus_utc() / 60;
    (off, t.offset().abbreviation().filter(|a| is_real(a)).map(str::to_string))
}

/// Kuratiertes Kürzel für Zone + Abstand (nur Einträge, die keine bloßen Such-Aliase sind).
fn curated_for(zone: &str, offset_min: i32) -> Option<&'static Curated> {
    CURATED.iter().find(|c| !c.alias && c.offset_min == offset_min && c.zones.contains(&zone))
}

/// Kürzel zu einem Zeitpunkt: tzdata, sonst kuratiert, sonst keins.
fn form_at(zone: Tz, at: DateTime<Utc>) -> (i32, Option<String>) {
    let (off, real) = tzdata_form(zone, at);
    let a = real.or_else(|| curated_for(zone.name(), off).map(|c| c.abbr.to_string()));
    (off, a)
}

/// Das gerade gültige Kürzel einer Zone („PST“, „CEST“, „AST“ für Riad) oder `None`.
pub fn abbreviation(zone: Tz, now_ms: i64) -> Option<String> {
    let at = Utc.timestamp_millis_opt(now_ms).single()?;
    form_at(zone, at).1
}

/// Kompakter UTC-Abstand mit echtem Minus: „UTC−4“, „UTC+5:30“, „UTC+0“.
pub fn fmt_utc_short(min: i32) -> String {
    let sign = if min < 0 { '−' } else { '+' };
    let a = min.abs();
    if a % 60 == 0 { format!("UTC{sign}{}", a / 60) } else { format!("UTC{sign}{}:{:02}", a / 60, a % 60) }
}

/// Variante einer Bedeutung (nur GMT: London und Dublin getrennt von GMT ohne Sommerzeit).
fn variant_of(abbr: &str, forms: &[(String, i32)]) -> &'static str {
    if abbr != "GMT" {
        return "";
    }
    if forms.iter().any(|(a, _)| a == "BST") {
        "uk"
    } else if forms.iter().any(|(a, _)| a == "IST") {
        "ie"
    } else {
        ""
    }
}

/// Name einer Bedeutung (deutsch, englisch).
fn name_of(abbr: &str, offset_min: i32, variant: &str) -> Option<(&'static str, &'static str)> {
    NAMES
        .iter()
        .find(|n| n.0 == abbr && n.1 == offset_min && n.2 == variant)
        .map(|n| (n.3, n.4))
        .or_else(|| CURATED.iter().find(|c| c.abbr == abbr && c.offset_min == offset_min).map(|c| (c.de, c.en)))
}

/// Eine Bedeutung eines Kürzels: „AST – Atlantik (Halifax, UTC−4)“ mit allen Zonen dieser Bedeutung.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Meaning {
    /// Kürzel wie in tzdata (z. B. `ChST`).
    pub abbr: String,
    /// Abstand des Kürzels zu UTC in Minuten (nicht der aktuelle der Zone).
    pub offset_min: i32,
    pub variant: &'static str,
    pub name: Option<(&'static str, &'static str)>,
    /// Zonen dieser Bedeutung, die vertretende zuerst, dann nach Namen.
    pub zones: Vec<Tz>,
    /// Aus der kuratierten Ergänzung.
    pub curated: bool,
}

impl Meaning {
    pub fn rep(&self) -> Tz {
        self.zones[0]
    }

    /// Schlüssel (für aufgeklappte „weitere Städte“).
    pub fn key(&self) -> String {
        format!("{}|{}|{}", self.abbr, self.offset_min, self.variant)
    }

    /// Zeile der Auswahlliste: „AST – Atlantic (Halifax, UTC−4)“.
    pub fn line(&self, lang: Lang) -> String {
        let city = super::worldclock::city_of(self.rep().name());
        match self.name {
            Some((de, en)) => format!("{} – {} ({city}, {})", self.abbr, lang.t(de, en), fmt_utc_short(self.offset_min)),
            None => format!("{} – {city} ({})", self.abbr, fmt_utc_short(self.offset_min)),
        }
    }

    /// „derzeit ADT, UTC−3“, wenn die vertretende Zone gerade eine andere Form zeigt.
    pub fn currently(&self, now_ms: i64, lang: Lang) -> Option<String> {
        let at = Utc.timestamp_millis_opt(now_ms).single()?;
        let (off, a) = form_at(self.rep(), at);
        if off == self.offset_min && a.as_deref() == Some(self.abbr.as_str()) {
            return None;
        }
        Some(match a {
            Some(a) => format!("{} {a}, {}", lang.t("derzeit", "currently"), fmt_utc_short(off)),
            None => format!("{} {}", lang.t("derzeit", "currently"), fmt_utc_short(off)),
        })
    }

    fn rank(&self) -> (usize, i32, &'static str) {
        let pri = PRIORITY.iter().find(|p| p.0 == self.abbr).and_then(|p| p.1.iter().position(|&(o, v)| o == self.offset_min && v == self.variant));
        (pri.unwrap_or(usize::MAX), self.offset_min, self.variant)
    }
}

/// Treffer der Kürzel-Suche.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit<'a> {
    pub meaning: &'a Meaning,
    /// Genau (auch über einen Alias wie „MEZ“) statt nur Präfix.
    pub exact: bool,
}

/// Kürzel-Tabelle eines Kalenderjahres.
#[derive(Debug)]
pub struct Index {
    pub year: i32,
    pub meanings: Vec<Meaning>,
    /// Formen (Kürzel, Abstand) jeder Zone im Jahr, in der Reihenfolge der Monate; ohne Zonen ohne Kürzel.
    forms: HashMap<Tz, Vec<(String, i32)>>,
}

/// Die zwölf Monatsmitten (15., 12:00 UTC) eines Jahres.
fn samples(year: i32) -> Vec<DateTime<Utc>> {
    (1..=12).filter_map(|m| Utc.with_ymd_and_hms(year, m, 15, 12, 0, 0).single()).collect()
}

impl Index {
    pub fn build(year: i32) -> Index {
        let at = samples(year);
        let mut forms: HashMap<Tz, Vec<(String, i32)>> = HashMap::new();
        // (Kürzel, Abstand, Variante) → Zonen
        let mut groups: BTreeMap<(String, i32, &'static str), (Vec<Tz>, bool)> = BTreeMap::new();
        for &tz in chrono_tz::TZ_VARIANTS.iter() {
            let mut f: Vec<(String, i32)> = Vec::new();
            let mut real: Vec<(String, i32)> = Vec::new();
            for &t in &at {
                let (off, r) = tzdata_form(tz, t);
                let shown = r.clone().or_else(|| curated_for(tz.name(), off).map(|c| c.abbr.to_string()));
                if let Some(a) = shown
                    && !f.contains(&(a.clone(), off))
                {
                    f.push((a, off));
                }
                if let Some(a) = r
                    && !real.contains(&(a.clone(), off))
                {
                    real.push((a, off));
                }
            }
            if !is_outdated(tz.name()) {
                for (a, off) in &real {
                    let v = variant_of(a, &real);
                    groups.entry((a.clone(), *off, v)).or_default().0.push(tz);
                }
            }
            if !f.is_empty() {
                forms.insert(tz, f);
            }
        }
        // kuratierte Bedeutungen: nur Zonen, die den Abstand in diesem Jahr wirklich haben
        for c in CURATED {
            let zones: Vec<Tz> = c.zones.iter().filter_map(|z| z.parse::<Tz>().ok()).filter(|z| at.iter().any(|&t| tzdata_form(*z, t).0 == c.offset_min)).collect();
            if zones.is_empty() {
                continue;
            }
            let e = groups.entry((c.abbr.to_string(), c.offset_min, "")).or_default();
            for z in zones {
                if !e.0.contains(&z) {
                    e.0.push(z);
                }
            }
            e.1 = true;
        }
        let mut meanings: Vec<Meaning> = groups
            .into_iter()
            .map(|((abbr, off, variant), (mut zones, curated))| {
                let rep = NAMES
                    .iter()
                    .find(|n| n.0 == abbr && n.1 == off && n.2 == variant)
                    .map(|n| n.5)
                    .or_else(|| CURATED.iter().find(|c| c.abbr == abbr && c.offset_min == off).and_then(|c| c.zones.first().copied()));
                zones.sort_by(|a, b| {
                    let ra = Some(a.name()) == rep;
                    let rb = Some(b.name()) == rep;
                    rb.cmp(&ra).then_with(|| a.name().cmp(b.name()))
                });
                Meaning { name: name_of(&abbr, off, variant), abbr, offset_min: off, variant, zones, curated }
            })
            .collect();
        meanings.sort_by(|a, b| a.abbr.to_uppercase().cmp(&b.abbr.to_uppercase()).then_with(|| a.rank().cmp(&b.rank())));
        Index { year, meanings, forms }
    }

    /// Bedeutungen zur Suche: genaue Treffer (ohne Groß-/Kleinschreibung, ab 2 Zeichen; Aliase wie „MEZ“) zuerst, dann
    /// Präfix-Treffer ab 3 Zeichen („CES“ → CEST); „UTC“, „UT“, „Z“, „Zulu“ → `Etc/UTC`.
    pub fn search(&self, query: &str) -> Vec<Hit<'_>> {
        let q = query.trim().to_uppercase();
        if UTC_WORDS.contains(&q.as_str()) {
            return self.meanings.iter().filter(|m| m.abbr == "UTC").map(|m| Hit { meaning: m, exact: true }).collect();
        }
        if q.chars().count() < 2 || !q.chars().all(|c| c.is_ascii_alphabetic()) {
            return Vec::new();
        }
        let keys = |m: &Meaning| {
            let up = m.abbr.to_uppercase();
            let mut k = vec![up.clone()];
            k.extend(ALIASES.iter().filter(|(_, to)| *to == up).map(|(al, _)| al.to_string()));
            k
        };
        let mut exact = Vec::new();
        let mut prefix = Vec::new();
        for m in &self.meanings {
            let k = keys(m);
            if k.contains(&q) {
                exact.push(Hit { meaning: m, exact: true });
            } else if q.chars().count() >= 3 && k.iter().any(|k| k.starts_with(&q)) {
                prefix.push(Hit { meaning: m, exact: false });
            }
        }
        exact.extend(prefix);
        exact
    }

    /// Formen (Kürzel, Abstand) einer Zone im Jahr.
    pub fn forms(&self, zone: Tz) -> &[(String, i32)] {
        self.forms.get(&zone).map(Vec::as_slice).unwrap_or(&[])
    }

    /// Erklärung zum Kürzel einer Zone (Tooltip und Detail): Bedeutung, beide Formen und Abstände, z. B.
    /// „US Pacific: PST (UTC−8) – in summer PDT (UTC−7)“. `None` ohne Kürzel.
    pub fn describe(&self, zone: Tz, now_ms: i64, lang: Lang) -> Option<String> {
        let at = Utc.timestamp_millis_opt(now_ms).single()?;
        let (off, a) = form_at(zone, at);
        let a = a?;
        let forms = self.forms(zone);
        let name = name_of(&a, off, variant_of(&a, forms)).map(|(de, en)| lang.t(de, en).to_string()).unwrap_or_else(|| super::worldclock::city_of(zone.name()));
        let other = forms.iter().find(|(x, o)| *x != a || *o != off);
        Some(match other {
            // die Form mit dem größeren Abstand ist die des Sommers (auch bei Dublins „negativer“ Sommerzeit)
            Some((b, o)) => {
                let when = if *o > off { lang.t("im Sommer", "in summer") } else { lang.t("im Winter", "in winter") };
                format!("{name}: {a} ({}) – {when} {b} ({})", fmt_utc_short(off), fmt_utc_short(*o))
            }
            None => format!("{name}: {a} ({}), {}", fmt_utc_short(off), lang.t("keine Sommerzeit", "no daylight saving time")),
        })
    }
}

/// Die Tabelle für das Kalenderjahr von `now_ms` (UTC), beim ersten Gebrauch gebaut und je Jahr zwischengespeichert.
pub fn index_for(now_ms: i64) -> Arc<Index> {
    static CACHE: Mutex<Option<Arc<Index>>> = Mutex::new(None);
    let year = Utc.timestamp_millis_opt(now_ms).single().map(|d| d.year()).unwrap_or(2026);
    let mut c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(i) = c.as_ref()
        && i.year == year
    {
        return i.clone();
    }
    let i = Arc::new(Index::build(year));
    *c = Some(i.clone());
    i
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn ms(y: i32, mo: u32, d: u32) -> i64 {
        Utc.from_utc_datetime(&NaiveDate::from_ymd_opt(y, mo, d).unwrap().and_hms_opt(12, 0, 0).unwrap()).timestamp_millis()
    }

    fn tz(n: &str) -> Tz {
        n.parse().unwrap()
    }

    fn lines(idx: &Index, q: &str) -> Vec<String> {
        idx.search(q).iter().map(|h| h.meaning.line(Lang::En)).collect()
    }

    #[test]
    fn display_follows_daylight_saving_and_skips_numeric_pseudo_abbreviations() {
        let (jan, jul) = (ms(2026, 1, 15), ms(2026, 7, 15));
        assert_eq!(abbreviation(tz("Europe/Berlin"), jan).as_deref(), Some("CET"));
        assert_eq!(abbreviation(tz("Europe/Berlin"), jul).as_deref(), Some("CEST"));
        assert_eq!(abbreviation(tz("America/Los_Angeles"), jan).as_deref(), Some("PST"));
        assert_eq!(abbreviation(tz("America/Los_Angeles"), jul).as_deref(), Some("PDT"));
        // Dublin: tzdata mit „negativer“ Sommerzeit – im Winter GMT, im Sommer IST
        assert_eq!(abbreviation(tz("Europe/Dublin"), jan).as_deref(), Some("GMT"));
        assert_eq!(abbreviation(tz("Europe/Dublin"), jul).as_deref(), Some("IST"));
        // Riad hat in tzdata nur „+03“: kuratiert AST
        assert_eq!(tzdata_form(tz("Asia/Riyadh"), Utc.timestamp_millis_opt(jan).unwrap()), (180, None));
        assert_eq!(abbreviation(tz("Asia/Riyadh"), jan).as_deref(), Some("AST"));
        // keine kuratierte Ergänzung und nur numerisch: keins (Colombo „+0530“)
        assert_eq!(abbreviation(tz("Asia/Colombo"), jan), None);
        // tzdata gewinnt: Manila zeigt PST, nicht das kuratierte PHT
        assert_eq!(abbreviation(tz("Asia/Manila"), jan).as_deref(), Some("PST"));
        // veraltete Namen zeigen ihr Kürzel trotzdem
        assert_eq!(abbreviation(tz("US/Pacific"), jan).as_deref(), Some("PST"));
        assert_eq!(fmt_utc_short(-240), "UTC−4");
        assert_eq!(fmt_utc_short(330), "UTC+5:30");
        assert_eq!(fmt_utc_short(-210), "UTC−3:30");
        assert_eq!(fmt_utc_short(0), "UTC+0");
    }

    #[test]
    fn index_finds_both_forms_all_year_and_prefixes_from_three_chars() {
        let idx = Index::build(2026);
        assert_eq!(idx.year, 2026);
        // CEST im Winter gefunden, mit „derzeit CET“
        let h = idx.search("cest");
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].meaning.line(Lang::En), "CEST – Central Europe (Berlin, UTC+2)");
        assert_eq!(h[0].meaning.line(Lang::De), "CEST – Mitteleuropa (Berlin, UTC+2)");
        assert_eq!(h[0].meaning.currently(ms(2026, 1, 15), Lang::En).as_deref(), Some("currently CET, UTC+1"));
        assert_eq!(h[0].meaning.currently(ms(2026, 7, 15), Lang::En), None);
        assert!(h[0].meaning.zones.contains(&tz("Europe/Amsterdam")), "Alias-Zonen bleiben (Amsterdam ist 2025b ein Link)");
        // nur eine Bedeutung: trotzdem ein Treffer im Abschnitt
        assert_eq!(lines(&idx, "jst"), vec!["JST – Japan (Tokyo, UTC+9)"]);
        // Präfix ab 3 Zeichen unter den genauen; 1 Zeichen nichts; 2 Zeichen nur genau
        assert_eq!(lines(&idx, "CES"), vec!["CEST – Central Europe (Berlin, UTC+2)"]);
        assert!(!idx.search("CES")[0].exact);
        assert!(idx.search("c").is_empty());
        assert!(idx.search("ce").is_empty(), "2 Zeichen: kein Präfix");
        assert!(idx.search("+03").is_empty() && idx.search("-05").is_empty(), "numerische Pseudo-Kürzel nie");
        assert_eq!(lines(&idx, "CET"), vec!["CET – Central Europe (Berlin, UTC+1)"], "CEST beginnt nicht mit CET");
        // genaue Treffer vor Präfix-Treffern
        let wit: Vec<(&str, bool)> = idx.search("wit").iter().map(|h| (h.meaning.abbr.as_str(), h.exact)).collect();
        assert_eq!(wit, vec![("WIT", true), ("WITA", false)]);
        let nz = idx.search("NZS");
        assert_eq!((nz.len(), nz[0].meaning.abbr.as_str(), nz[0].exact), (1, "NZST", false));
        let ac = idx.search("ACS");
        assert_eq!(ac.iter().map(|h| h.meaning.abbr.as_str()).collect::<Vec<_>>(), vec!["ACST"]);
        // deutsche Aliase
        assert_eq!(lines(&idx, "mesz"), vec!["CEST – Central Europe (Berlin, UTC+2)"]);
        assert_eq!(lines(&idx, "MEZ"), vec!["CET – Central Europe (Berlin, UTC+1)"]);
        assert_eq!(lines(&idx, "oesz"), vec!["EEST – Eastern Europe (Athens, UTC+3)"]);
        assert_eq!(lines(&idx, "WEZ"), vec!["WET – Western Europe (Lisbon, UTC+0)"]);
        // Groß/klein egal, „ChST“ bleibt wie in tzdata
        assert_eq!(lines(&idx, "chst"), vec!["ChST – Chamorro (Guam, UTC+10)"]);
        // die Tabelle ist je Jahr zwischengespeichert
        assert!(Arc::ptr_eq(&index_for(ms(2026, 3, 1)), &index_for(ms(2026, 11, 1))));
        assert_eq!(index_for(ms(2027, 1, 1)).year, 2027);
    }

    #[test]
    fn ambiguous_abbreviations_list_every_meaning_in_relevance_order() {
        let idx = Index::build(2026);
        assert_eq!(lines(&idx, "IST"), vec!["IST – India (Kolkata, UTC+5:30)", "IST – Israel (Jerusalem, UTC+2)", "IST – Ireland (Dublin, UTC+1)"]);
        assert_eq!(lines(&idx, "cst"), vec!["CST – US Central (Chicago, UTC−6)", "CST – China (Shanghai, UTC+8)", "CST – Cuba (Havana, UTC−5)"]);
        assert_eq!(lines(&idx, "PST"), vec!["PST – US Pacific (Los Angeles, UTC−8)", "PST – Philippines (Manila, UTC+8)"]);
        assert_eq!(lines(&idx, "AST"), vec!["AST – Atlantic (Halifax, UTC−4)", "AST – Arabia (Riyadh, UTC+3)"]);
        assert_eq!(lines(&idx, "gmt"), vec!["GMT – Greenwich, no daylight saving (Reykjavik, UTC+0)", "GMT – United Kingdom (London, UTC+0)", "GMT – Ireland (Dublin, UTC+0)"]);
        // ohne festen Eintrag nach UTC-Abstand
        assert_eq!(lines(&idx, "AMT"), vec!["AMT – Amazon (Manaus, UTC−4)", "AMT – Armenia (Yerevan, UTC+4)"]);
        assert_eq!(lines(&idx, "bst"), vec!["BST – United Kingdom (London, UTC+1)", "BST – Bangladesh (Dhaka, UTC+6)"]);
        // UTC-Wörter direkt zu Etc/UTC
        for w in ["utc", "UT", "z", "Zulu"] {
            let h = idx.search(w);
            assert_eq!(h.len(), 1, "{w}");
            assert_eq!(h[0].meaning.zones, vec![tz("Etc/UTC")], "{w}: nur Etc/UTC, keine veralteten Aliase");
        }
        // Halifax hat AST/ADT; Puerto Rico (ohne Sommerzeit) unter „weitere Städte“ derselben Bedeutung
        let ast = idx.search("AST");
        assert_eq!(ast[0].meaning.rep(), tz("America/Halifax"));
        assert!(ast[0].meaning.zones.contains(&tz("America/Puerto_Rico")));
        assert_eq!(ast[0].meaning.currently(ms(2026, 7, 15), Lang::En).as_deref(), Some("currently ADT, UTC−3"));
        assert_eq!(ast[1].meaning.zones[0], tz("Asia/Riyadh"));
        assert!(ast[1].meaning.curated && ast[1].meaning.zones.contains(&tz("Asia/Baghdad")));
        // PHT ist ein Such-Alias für Manila (angezeigt wird PST)
        let pht = idx.search("PHT");
        assert_eq!(pht.len(), 1);
        assert_eq!(pht[0].meaning.rep(), tz("Asia/Manila"));
        assert_eq!(pht[0].meaning.currently(ms(2026, 1, 15), Lang::De).as_deref(), Some("derzeit PST, UTC+8"));
        // veraltete Aliase nicht im Abschnitt, gültige Stadt-Aliase schon
        let ist = idx.search("IST");
        assert!(!ist[0].meaning.zones.contains(&tz("Asia/Calcutta")));
        let pst = idx.search("PST");
        assert!(!pst[0].meaning.zones.contains(&tz("US/Pacific")) && !pst[0].meaning.zones.contains(&tz("PST8PDT")));
        assert!(pst[0].meaning.zones.contains(&tz("America/Vancouver")));
        assert!(is_outdated("Etc/GMT+5") && !is_outdated("Etc/UTC") && is_outdated("GB") && !is_outdated("Europe/Oslo"));
    }

    #[test]
    fn tooltips_name_both_forms_in_the_ui_language() {
        let idx = Index::build(2026);
        let jan = ms(2026, 1, 15);
        assert_eq!(idx.describe(tz("America/Los_Angeles"), jan, Lang::En).as_deref(), Some("US Pacific: PST (UTC−8) – in summer PDT (UTC−7)"));
        assert_eq!(idx.describe(tz("America/Los_Angeles"), ms(2026, 7, 15), Lang::De).as_deref(), Some("US-Pazifik: PDT (UTC−7) – im Winter PST (UTC−8)"));
        assert_eq!(idx.describe(tz("Europe/Dublin"), jan, Lang::En).as_deref(), Some("Ireland: GMT (UTC+0) – in summer IST (UTC+1)"));
        assert_eq!(idx.describe(tz("Europe/London"), jan, Lang::En).as_deref(), Some("United Kingdom: GMT (UTC+0) – in summer BST (UTC+1)"));
        assert_eq!(idx.describe(tz("Australia/Sydney"), jan, Lang::En).as_deref(), Some("Eastern Australia: AEDT (UTC+11) – in winter AEST (UTC+10)"));
        assert_eq!(idx.describe(tz("Asia/Riyadh"), jan, Lang::De).as_deref(), Some("Arabien: AST (UTC+3), keine Sommerzeit"));
        assert_eq!(idx.describe(tz("America/Santiago"), jan, Lang::En).as_deref(), Some("Chile: CLST (UTC−3) – in winter CLT (UTC−4)"));
        assert_eq!(idx.describe(tz("Asia/Colombo"), jan, Lang::En), None);
    }

    /// Die kuratierte Liste passt zu tzdata: jede Zone gibt es, sie hat den Abstand im Jahr, und kein Eintrag überdeckt ein
    /// echtes tzdata-Kürzel (dann muss er ein reiner Such-Alias sein); kuratierte Kürzel kollidieren nicht mit tzdata-Paaren.
    /// Geprüft fürs feste Jahr 2026 und fürs laufende Jahr – so fällt Drift beim nächsten `chrono-tz`-Update auf.
    #[test]
    fn curated_list_is_consistent_with_tzdata() {
        let this_year = Utc::now().year();
        for year in [2026, this_year] {
            let at = samples(year);
            let idx = Index::build(year);
            for c in CURATED {
                assert!(is_real(c.abbr) && c.abbr.chars().all(|x| x.is_ascii_uppercase()), "{}", c.abbr);
                assert!(!c.zones.is_empty());
                for z in c.zones {
                    let t: Tz = z.parse().unwrap_or_else(|_| panic!("{year}: Zone {z} fehlt in tzdata"));
                    let at_off: Vec<(i32, Option<String>)> = at.iter().map(|&s| tzdata_form(t, s)).filter(|f| f.0 == c.offset_min).collect();
                    assert!(!at_off.is_empty(), "{year}: {} {z} hat den Abstand {} nicht mehr", c.abbr, c.offset_min);
                    let real = at_off.iter().any(|f| f.1.is_some());
                    assert_eq!(real, c.alias, "{year}: {} {z}: echtes tzdata-Kürzel nur bei reinen Such-Aliasen", c.abbr);
                    if real {
                        // tzdata gewinnt bei der Anzeige
                        for &s in &at {
                            let (off, r) = tzdata_form(t, s);
                            assert_eq!(form_at(t, s), (off, r));
                        }
                    }
                }
                // keine Kollision mit einem echten tzdata-Paar (Kürzel + Abstand)
                let clash = idx.meanings.iter().any(|m| !m.curated && m.abbr == c.abbr && m.offset_min == c.offset_min);
                assert!(!clash, "{year}: {} {} gibt es schon in tzdata", c.abbr, c.offset_min);
            }
            // Bedeutungen echter tzdata-Kürzel haben (fast) alle einen Namen, und die vertretende Zone steht vorn
            for m in &idx.meanings {
                assert!(!m.zones.is_empty());
                if let Some(n) = NAMES.iter().find(|n| n.0 == m.abbr && n.1 == m.offset_min && n.2 == m.variant) {
                    assert_eq!(m.rep().name(), n.5, "{year}: {}", m.key());
                }
                assert!(m.zones.iter().all(|z| !is_outdated(z.name())), "{year}: {}", m.key());
            }
            if year == 2026 {
                let unnamed: Vec<String> = idx.meanings.iter().filter(|m| m.name.is_none()).map(Meaning::key).collect();
                assert!(unnamed.is_empty(), "Bedeutungen ohne Namen: {unnamed:?}");
            }
        }
    }
}
