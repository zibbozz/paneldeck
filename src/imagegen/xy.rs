//! Vergleichsraster X/Y (#484, Entscheidung 17): ein Auftrag rechnet dasselbe Bild mit einem (X) oder zwei (X und Y)
//! veränderten Werten; die Bilder landen einzeln in der Galerie und werden in der Vorschau als Raster mit Beschriftung
//! gezeigt. Variiert werden nur Werte der Anfrage (kein anderes Modell): so bleibt ein sd-server geladen.

use super::params::{GenParams, ParamError};
use serde::{Deserialize, Serialize};

/// Höchstens so viele Werte je Achse.
pub const MAX_VALUES: usize = 12;
/// Höchstens so viele Bilder je Raster.
pub const MAX_CELLS: usize = 64;

/// Was eine Achse verändert.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum XyParam {
    #[default]
    Cfg,
    Steps,
    Seed,
    Sampler,
    Scheduler,
    Strength,
    /// Prompt suchen/ersetzen: der erste Wert steht im Prompt und wird je Spalte durch den Wert ersetzt.
    PromptSr,
}

impl XyParam {
    pub const ALL: [XyParam; 7] = [XyParam::Cfg, XyParam::Steps, XyParam::Seed, XyParam::Sampler, XyParam::Scheduler, XyParam::Strength, XyParam::PromptSr];

    pub fn label(self, lang: crate::state::Lang) -> &'static str {
        match self {
            XyParam::Cfg => "CFG",
            XyParam::Steps => lang.t("Schritte", "Steps"),
            XyParam::Seed => "Seed",
            XyParam::Sampler => "Sampler",
            XyParam::Scheduler => "Scheduler",
            XyParam::Strength => lang.t("Stärke", "Strength"),
            XyParam::PromptSr => lang.t("Prompt S/R", "Prompt S/R"),
        }
    }
}

/// Eine Achse: Parameter und Werte (als Text, wie eingegeben).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Axis {
    pub param: XyParam,
    pub values: Vec<String>,
}

impl Axis {
    /// Werte aus einer Eingabe mit Kommas (bei Prompt S/R auch `|` als Trenner, damit Kommas im Text bleiben können).
    pub fn parse(param: XyParam, text: &str) -> Axis {
        let sep: &[char] = if param == XyParam::PromptSr && text.contains('|') { &['|'] } else { &[',', '|'] };
        Axis { param, values: text.split(sep).map(str::trim).filter(|v| !v.is_empty()).map(str::to_string).collect() }
    }

    /// Wert `i` auf die Parameter anwenden. `Err` = Wert passt nicht zum Parameter.
    fn apply(&self, i: usize, p: &mut GenParams, seed: &mut i64) -> Result<(), ()> {
        let v = self.values.get(i).ok_or(())?;
        let name_ok = |s: &str| !s.is_empty() && s.len() <= 64 && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+' | '.'));
        match self.param {
            XyParam::Cfg => p.cfg = v.parse().map_err(|_| ())?,
            XyParam::Steps => p.steps = v.parse().map_err(|_| ())?,
            XyParam::Seed => *seed = v.parse::<i64>().ok().filter(|s| *s >= 0).ok_or(())?,
            XyParam::Strength => p.strength = v.parse().map_err(|_| ())?,
            XyParam::Sampler if name_ok(v) => p.sampler = Some(v.clone()),
            XyParam::Scheduler if name_ok(v) => p.scheduler = Some(v.clone()),
            XyParam::Sampler | XyParam::Scheduler => return Err(()),
            XyParam::PromptSr => {
                let from = self.values.first().ok_or(())?;
                if !p.prompt.contains(from.as_str()) {
                    return Err(());
                }
                p.prompt = p.prompt.replacen(from.as_str(), v, 1);
            }
        }
        Ok(())
    }
}

/// Das Raster eines Auftrags.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Xy {
    pub x: Axis,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<Axis>,
}

impl Xy {
    pub fn cols(&self) -> usize {
        self.x.values.len()
    }

    pub fn rows(&self) -> usize {
        self.y.as_ref().map_or(1, |y| y.values.len())
    }

    /// Zellen zeilenweise: (Spalte, Zeile).
    pub fn cells(&self) -> Vec<(usize, usize)> {
        (0..self.rows()).flat_map(|r| (0..self.cols()).map(move |c| (c, r))).collect()
    }

    /// Parameter und Seed einer Zelle (ein Bild, keine Varianten).
    pub fn cell(&self, base: &GenParams, (c, r): (usize, usize)) -> Result<(GenParams, i64), ParamError> {
        let mut p = base.clone();
        p.xy = None;
        p.batch = 1;
        p.variants = 1;
        let mut seed = base.seed;
        self.x.apply(c, &mut p, &mut seed).map_err(|_| ParamError::Xy)?;
        if let Some(y) = &self.y {
            y.apply(r, &mut p, &mut seed).map_err(|_| ParamError::Xy)?;
        }
        Ok((p, seed))
    }

    /// Prüfen: Wertezahl, Größe und jede Zelle mit den normalen Regeln.
    pub fn validate(&self, base: &GenParams) -> Vec<ParamError> {
        let axes = std::iter::once(&self.x).chain(self.y.as_ref());
        if axes.clone().any(|a| a.values.is_empty() || a.values.len() > MAX_VALUES) || self.cols() * self.rows() > MAX_CELLS || self.y.as_ref().is_some_and(|y| y.param == self.x.param) {
            return vec![ParamError::Xy];
        }
        let mut errs = Vec::new();
        for cell in self.cells() {
            match self.cell(base, cell) {
                Ok((p, _)) => {
                    for e in p.validate() {
                        if !errs.contains(&e) {
                            errs.push(e);
                        }
                    }
                }
                Err(e) => return vec![e],
            }
        }
        errs
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> GenParams {
        GenParams { model: "m.safetensors".into(), prompt: "a red cat, studio".into(), seed: 5, batch: 3, variants: 2, ..Default::default() }
    }

    #[test]
    fn cells_vary_only_their_values() {
        let xy = Xy { x: Axis::parse(XyParam::Cfg, "4, 7.5 ,9"), y: Some(Axis::parse(XyParam::PromptSr, "red|blue|green")) };
        assert_eq!((xy.cols(), xy.rows()), (3, 3));
        assert_eq!(xy.cells()[..4], [(0, 0), (1, 0), (2, 0), (0, 1)]);
        let (p, seed) = xy.cell(&base(), (1, 2)).unwrap();
        assert_eq!((p.cfg, p.prompt.as_str(), seed, p.batch, p.variants, p.xy.is_none()), (7.5, "a green cat, studio", 5, 1, 1, true));
        assert!(xy.validate(&base()).is_empty());
        let seeds = Xy { x: Axis::parse(XyParam::Seed, "1,2"), y: None };
        assert_eq!(seeds.cell(&base(), (1, 0)).unwrap().1, 2);
        let sampler = Xy { x: Axis::parse(XyParam::Sampler, "euler_a, dpm++2m"), y: None };
        assert_eq!(sampler.cell(&base(), (1, 0)).unwrap().0.sampler.as_deref(), Some("dpm++2m"));
    }

    #[test]
    fn bad_grids_are_refused() {
        let bad = |xy: Xy| xy.validate(&base()) == vec![ParamError::Xy];
        assert!(bad(Xy { x: Axis::parse(XyParam::Cfg, ""), y: None }), "leer");
        assert!(bad(Xy { x: Axis::parse(XyParam::Cfg, "x,1"), y: None }), "keine Zahl");
        assert!(bad(Xy { x: Axis::parse(XyParam::PromptSr, "dog,cat"), y: None }), "Suchwort fehlt im Prompt");
        assert!(bad(Xy { x: Axis::parse(XyParam::Sampler, "a b"), y: None }), "ungültiger Name");
        assert!(bad(Xy { x: Axis::parse(XyParam::Seed, "-1"), y: None }), "Zufalls-Seed ergibt kein Raster");
        assert!(bad(Xy { x: Axis::parse(XyParam::Cfg, "1,2"), y: Some(Axis::parse(XyParam::Cfg, "3")) }), "zweimal dieselbe Achse");
        let many = (0..13).map(|i| i.to_string()).collect::<Vec<_>>().join(",");
        assert!(bad(Xy { x: Axis::parse(XyParam::Steps, &many), y: None }));
        let nine = (1..=9).map(|i| i.to_string()).collect::<Vec<_>>().join(",");
        assert!(bad(Xy { x: Axis::parse(XyParam::Steps, &nine), y: Some(Axis::parse(XyParam::Seed, &nine)) }), "81 > 64 Bilder");
        // Werte außerhalb der normalen Grenzen melden die normalen Fehler
        assert_eq!(Xy { x: Axis::parse(XyParam::Cfg, "5,99"), y: None }.validate(&base()), vec![ParamError::Cfg]);
    }
}
