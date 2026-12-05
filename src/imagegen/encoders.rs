//! Text-Encoder für Bildmodelle, die sie nicht enthalten (#484, offener Punkt aus Welle 1): Flux braucht `clip_l` und
//! `t5xxl`, SD3 `clip_l`, `clip_g` und `t5xxl` (Ordner `text_encoders`). Ein solches Modell startet sd-server mit
//! `--diffusion-model` statt `-m` und den Encodern einzeln (`--clip_l`, `--clip_g`, `--t5xxl`).
//!
//! Auswahl: eigene Wahl in [`super::params::GenParams::encoders`] (vollständiger Pfad), sonst automatisch aus dem Ordner –
//! nach dem Kopf der Datei (`meta::Encoder`), sonst nach dem Dateinamen. Fehlt einer, sagt [`missing`] welcher.

use super::layout::Category;
use super::meta::{Encoder, Family, Info, Kind};
use super::scan::Found;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Gewählte Encoder (vollständige Pfade, leer = automatisch).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Encoders {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub clip_l: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub clip_g: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub t5xxl: String,
}

impl Encoders {
    pub fn is_empty(&self) -> bool {
        self.clip_l.trim().is_empty() && self.clip_g.trim().is_empty() && self.t5xxl.trim().is_empty()
    }

    fn get(&self, e: Encoder) -> &str {
        match e {
            Encoder::ClipL => &self.clip_l,
            Encoder::ClipG => &self.clip_g,
            Encoder::T5xxl => &self.t5xxl,
            Encoder::Llm => "",
        }
    }
}

/// Encoder, die ein Modell dieser Familie ohne eigene braucht.
pub fn needed(f: Family) -> &'static [Encoder] {
    match f {
        Family::Flux => &[Encoder::ClipL, Encoder::T5xxl],
        Family::Sd3 => &[Encoder::ClipL, Encoder::ClipG, Encoder::T5xxl],
        _ => &[],
    }
}

/// Läuft das Modell als reines Diffusionsmodell (`--diffusion-model` + Encoder einzeln)? Ja, wenn Encoder gewählt sind
/// oder ein Flux/SD3-Modell sie nicht enthält.
pub fn diffusion_only(info: Option<&Info>, chosen: &Encoders) -> bool {
    if !chosen.is_empty() {
        return true;
    }
    info.is_some_and(|i| i.kind == Kind::Checkpoint && !i.complete && !needed(i.family).is_empty())
}

/// Encoder nach Dateinamen (wenn der Kopf nichts sagt): `clip_l`, `clip_g`, `t5`.
pub fn by_name(path: &Path) -> Option<Encoder> {
    let n = path.file_stem()?.to_string_lossy().to_ascii_lowercase();
    if n.contains("t5") {
        Some(Encoder::T5xxl)
    } else if n.contains("clip_g") || n.contains("clip-g") || n.contains("clipg") {
        Some(Encoder::ClipG)
    } else if n.contains("clip_l") || n.contains("clip-l") || n.contains("clipl") {
        Some(Encoder::ClipL)
    } else {
        None
    }
}

/// Ausgewählte Encoder für eine Familie: die eigene Wahl, sonst der erste passende im Ordner `text_encoders` (eigener
/// Modellordner zuerst). `kind_of` liefert den Encoder einer Datei aus ihrem Kopf (blockierend; in Tests ersetzbar).
pub fn pick(family: Family, chosen: &Encoders, found: &Found, kind_of: &dyn Fn(&Path) -> Option<Encoder>) -> Vec<(Encoder, PathBuf)> {
    let mut out = Vec::new();
    for &e in needed(family) {
        let own = chosen.get(e).trim();
        if !own.is_empty() {
            out.push((e, PathBuf::from(own)));
            continue;
        }
        let hit = found.of(Category::TextEncoder).filter(|f| f.usable()).find(|f| kind_of(&f.path).or_else(|| by_name(&f.path)) == Some(e));
        if let Some(f) = hit {
            out.push((e, f.path.clone()));
        }
    }
    // Eigene Wahl auch bei unbekannter Familie (z. B. ein Modell ohne erkennbare Namen).
    if needed(family).is_empty() {
        for e in [Encoder::ClipL, Encoder::ClipG, Encoder::T5xxl] {
            let own = chosen.get(e).trim();
            if !own.is_empty() {
                out.push((e, PathBuf::from(own)));
            }
        }
    }
    out
}

/// Welche der nötigen Encoder fehlen.
pub fn missing(family: Family, picked: &[(Encoder, PathBuf)]) -> Vec<Encoder> {
    needed(family).iter().copied().filter(|e| !picked.iter().any(|(p, _)| p == e)).collect()
}

/// Meldung „es fehlen …“ (für den Auftrag).
pub fn missing_text(family: Family, miss: &[Encoder], lang: crate::state::Lang) -> String {
    let names = miss.iter().map(|e| e.as_str()).collect::<Vec<_>>().join(", ");
    match lang {
        crate::state::Lang::De => format!("{} braucht eigene Text-Encoder; es fehlen: {names} (in den Ordner text_encoders legen).", family.label()),
        crate::state::Lang::En => format!("{} needs separate text encoders; missing: {names} (put them into the text_encoders folder).", family.label()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::imagegen::scan::ModelFile;

    fn mf(rel: &str) -> ModelFile {
        ModelFile { path: PathBuf::from("/m/text_encoders").join(rel), category: Category::TextEncoder, root: 0, rel: rel.into(), size: 1, modified: None, format: Some(super::super::meta::Format::Safetensors), refused: None }
    }

    #[test]
    fn flux_and_sd3_get_their_encoders_from_the_folder_or_the_own_choice() {
        assert_eq!(needed(Family::Flux), &[Encoder::ClipL, Encoder::T5xxl]);
        assert_eq!(needed(Family::Sd3).len(), 3);
        assert!(needed(Family::Sdxl).is_empty());
        let found = Found { files: vec![mf("clip_l.safetensors"), mf("t5xxl_fp8_e4m3fn.safetensors"), mf("other/enc.safetensors")], missing_roots: vec![] };
        // Kopf sagt nichts → Dateiname
        let none = |_: &Path| None;
        let p = pick(Family::Flux, &Encoders::default(), &found, &none);
        assert_eq!(p.iter().map(|(e, _)| *e).collect::<Vec<_>>(), vec![Encoder::ClipL, Encoder::T5xxl]);
        assert!(missing(Family::Flux, &p).is_empty());
        // SD3: clip_g fehlt; nach dem Kopf ist enc.safetensors aber CLIP-G
        assert_eq!(missing(Family::Sd3, &pick(Family::Sd3, &Encoders::default(), &found, &none)), vec![Encoder::ClipG]);
        let head = |p: &Path| p.to_string_lossy().contains("enc.safetensors").then_some(Encoder::ClipG);
        assert!(missing(Family::Sd3, &pick(Family::Sd3, &Encoders::default(), &found, &head)).is_empty());
        // eigene Wahl geht vor
        let own = Encoders { t5xxl: "/x/my-t5.gguf".into(), ..Default::default() };
        let p = pick(Family::Flux, &own, &found, &none);
        assert_eq!(p[1], (Encoder::T5xxl, PathBuf::from("/x/my-t5.gguf")));
        assert!(missing_text(Family::Sd3, &[Encoder::ClipG], crate::state::Lang::En).contains("clip_g"));
        assert_eq!(by_name(Path::new("CLIP-G.safetensors")), Some(Encoder::ClipG));
    }

    #[test]
    fn only_flux_and_sd3_models_without_encoders_run_as_diffusion_models() {
        let flux = Info { kind: Kind::Checkpoint, family: Family::Flux, complete: false, ..Default::default() };
        assert!(diffusion_only(Some(&flux), &Encoders::default()));
        assert!(!diffusion_only(Some(&Info { complete: true, ..flux.clone() }), &Encoders::default()), "ganzer Checkpoint mit Encodern");
        assert!(!diffusion_only(Some(&Info { family: Family::Sdxl, ..flux.clone() }), &Encoders::default()));
        assert!(!diffusion_only(None, &Encoders::default()));
        assert!(diffusion_only(None, &Encoders { clip_l: "/a".into(), ..Default::default() }), "eigene Wahl");
        assert_eq!(serde_json::to_value(Encoders::default()).unwrap(), serde_json::json!({}));
    }
}
