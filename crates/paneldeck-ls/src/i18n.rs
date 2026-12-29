//! Sprache der Texte (Hilfe, Hover, Meldungen): Englisch als Standard, Deutsch auf Wunsch (`--lang de`,
//! `initializationOptions.lang`, `locale` des Clients, `PANELDECK_LS_LANG`).

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Lang {
    #[default]
    En,
    De,
}

impl Lang {
    pub fn t<'a>(self, de: &'a str, en: &'a str) -> &'a str {
        match self {
            Lang::De => de,
            Lang::En => en,
        }
    }

    pub fn parse(s: &str) -> Option<Lang> {
        let s = s.to_ascii_lowercase();
        if s == "de" || s.starts_with("de-") || s.starts_with("de_") {
            Some(Lang::De)
        } else if s == "en" || s.starts_with("en-") || s.starts_with("en_") {
            Some(Lang::En)
        } else {
            None
        }
    }

    /// Aus der Umgebung (`PANELDECK_LS_LANG`, dann `LANG`/`LC_ALL`), sonst Englisch.
    pub fn from_env() -> Lang {
        ["PANELDECK_LS_LANG", "LC_ALL", "LANG"].iter().find_map(|k| std::env::var(k).ok().and_then(|v| Lang::parse(&v))).unwrap_or_default()
    }
}

/// Text in beiden Sprachen (für Tabellen eingebauter Befehle).
#[derive(Clone, Copy, Debug)]
pub struct Tr {
    pub en: &'static str,
    pub de: &'static str,
}

impl Tr {
    pub fn get(&self, l: Lang) -> &'static str {
        match l {
            Lang::De => self.de,
            Lang::En => self.en,
        }
    }
}

pub const fn tr(en: &'static str, de: &'static str) -> Tr {
    Tr { en, de }
}
