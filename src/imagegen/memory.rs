//! Speicher vor einem Bildauftrag (#483): Bedarf grob schätzen (Gewichte aus den Dateigrößen + Rechenpuffer nach
//! Familie und Bildgröße) und gegen den freien Speicher und die geladenen Sprachmodelle von Paneldeck halten. Passt es
//! nicht, aber nach dem Entladen der Sprachmodelle schon, ist das ein Konflikt mit dem Angebot „Sprachmodell
//! vorübergehend entladen“ (danach wird es wieder geladen); passt es auch dann nicht, bleibt „Trotzdem erzeugen“.
//! Hier fällt nur die Entscheidung – das Band über der Vorschau baut die Oberfläche (#482 Nr. 19).
//!
//! Wie bei llama.cpp: warnen, nie verhindern; unbekannter freier Speicher (z. B. Grafikspeicher ohne Messung) = keine
//! Warnung.

use super::meta::Family;
use super::settings::Build;
use crate::llm::llamacpp::memory::{Free, Need};

const MIB: u64 = 1 << 20;
/// Laufzeit und Puffer von sd-server neben Gewichten und Rechenpuffern.
pub const OVERHEAD: u64 = 300 * MIB;
/// Sicherheitsabstand je Speicherart.
pub const MARGIN: u64 = 512 * MIB;

/// Rechenpuffer einer Familie bei ihrer Grundgröße (Pixel) – grob nach Messungen mit sd.cpp, wächst mit der Bildfläche.
fn compute_at(f: Family) -> (u64, u64) {
    match f {
        Family::Sd1 | Family::Unknown => (700 * MIB, 512 * 512),
        Family::Sd2 => (1000 * MIB, 768 * 768),
        Family::Sdxl => (1600 * MIB, 1024 * 1024),
        Family::Sd3 => (2000 * MIB, 1024 * 1024),
        Family::Flux => (2600 * MIB, 1024 * 1024),
        // #484: grobe Werte nach Größe der Modelle (Z-Image 6B, FLUX.2 klein 4B/9B, Chroma 8.9B, Qwen Image 20B)
        Family::ZImage | Family::Flux2 => (2200 * MIB, 1024 * 1024),
        Family::Chroma => (2600 * MIB, 1024 * 1024),
        Family::QwenImage => (3200 * MIB, 1328 * 1328),
    }
}

/// Was in die Schätzung eingeht.
#[derive(Clone, Debug, PartialEq)]
pub struct JobSize {
    /// Größe aller Gewichte in Bytes (Modell + VAE + LoRAs).
    pub weights: u64,
    pub family: Family,
    pub width: u32,
    pub height: u32,
    /// VAE in Kacheln (der Decoder braucht dann kaum mehr als bei der Grundgröße).
    pub tiling: bool,
    pub build: Build,
}

/// Bedarf schätzen. CPU-Build: alles im Arbeitsspeicher; GPU-Build: Gewichte und Puffer im Grafikspeicher, Laufzeit im
/// Arbeitsspeicher.
pub fn estimate(j: &JobSize) -> Need {
    let (base, px) = compute_at(j.family);
    let area = u64::from(j.width.max(64)) * u64::from(j.height.max(64));
    let scale = if j.tiling { (area as f64 / px as f64).min(1.0) } else { area as f64 / px as f64 };
    let compute = (base as f64 * scale.max(0.25)) as u64;
    if j.build.effective().gpu() {
        Need { ram: OVERHEAD, vram: j.weights + compute }
    } else {
        Need { ram: j.weights + compute + OVERHEAD, vram: 0 }
    }
}

/// Ein geladenes Sprachmodell von Paneldeck und sein belegter Speicher (soweit bekannt).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadedLlm {
    pub server: String,
    pub model: String,
    pub need: Option<Need>,
}

/// Ein Speicherkonflikt (für das Band: Text, „Sprachmodell vorübergehend entladen“, „Trotzdem erzeugen“).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conflict {
    pub need: Need,
    pub free: Free,
    /// Sprachmodelle, deren Entladen Platz schafft.
    pub llms: Vec<LoadedLlm>,
    /// Reicht es nach dem Entladen der Sprachmodelle?
    pub fits_after_unload: bool,
}

impl Conflict {
    pub fn text(&self, lang: crate::state::Lang) -> String {
        use crate::llm::llamacpp::memory::gb;
        use crate::state::Lang;
        let gpu = self.need.vram > 0;
        let (need, free) = if gpu { (self.need.vram, self.free.vram.unwrap_or(0)) } else { (self.need.ram, self.free.ram.unwrap_or(0)) };
        let names = self.llms.iter().map(|l| l.model.as_str()).collect::<Vec<_>>().join(", ");
        let (need, free) = (gb(need, lang), gb(free, lang));
        match (lang, gpu, self.fits_after_unload, self.llms.is_empty()) {
            (Lang::De, true, _, _) if self.llms.is_empty() => format!("Das Bildmodell braucht etwa {need} Grafikspeicher, frei sind {free} (≈). Erzeugen kann sehr langsam werden oder abbrechen."),
            (Lang::En, true, _, _) if self.llms.is_empty() => format!("The image model needs about {need} of graphics memory, {free} are free (≈). Generating may become very slow or fail."),
            (Lang::De, _, true, false) => format!("Bildmodell und Sprachmodell ({names}) passen nicht zusammen in den Speicher (braucht etwa {need}, frei sind {free}, ≈). Das Sprachmodell kann vorübergehend entladen werden; danach wird es wieder geladen."),
            (Lang::En, _, true, false) => format!("The image model and the language model ({names}) do not fit into memory together (needs about {need}, {free} are free, ≈). The language model can be unloaded temporarily; it is reloaded afterwards."),
            (Lang::De, _, _, _) => format!("Das Bildmodell passt laut Schätzung nicht in den freien Speicher (braucht etwa {need}, frei sind {free}, ≈) – auch nicht ohne geladene Sprachmodelle. Erzeugen kann den Rechner stark verlangsamen."),
            (Lang::En, _, _, _) => format!("By estimate the image model does not fit into free memory (needs about {need}, {free} are free, ≈) – not even without loaded language models. Generating can slow the computer down a lot."),
        }
    }
}

/// Ergebnis der Prüfung.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    Fits,
    /// Freier Speicher unbekannt: keine Warnung.
    Unknown,
    Conflict(Conflict),
}

/// Wahl des Nutzers im Band.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    /// Sprachmodelle aus [`Conflict::llms`] entladen und nach dem Auftrag (bzw. wenn die Warteschlange leer ist) wieder laden.
    UnloadLlmTemporarily,
    GenerateAnyway,
    /// Mit `--offload-to-cpu` erzeugen (Gewichte im Arbeitsspeicher; langsamer, aber weniger Grafikspeicher).
    GenerateSavingMemory,
    Cancel,
}

fn fits(need: &Need, free: &Free) -> Option<bool> {
    let ram_ok = match free.ram {
        Some(f) => need.ram + MARGIN <= f,
        None if need.ram == 0 => true,
        None => return None,
    };
    let vram_ok = match free.vram {
        Some(f) => need.vram + MARGIN <= f,
        None if need.vram == 0 => true,
        None => return None,
    };
    Some(ram_ok && vram_ok)
}

/// Entscheidung: passt `need` in `free`? Sonst: würde es nach dem Entladen der Sprachmodelle passen? `released` =
/// Speicher, der ohnehin frei wird (ein anderes Bildmodell, das für dieses entladen wird).
pub fn decide(need: Need, free: Free, released: Need, llms: &[LoadedLlm]) -> Decision {
    let add = |f: Option<u64>, x: u64| f.map(|v| v + x);
    let free_now = Free { ram: add(free.ram, released.ram), vram: add(free.vram, released.vram) };
    match fits(&need, &free_now) {
        None => Decision::Unknown,
        Some(true) => Decision::Fits,
        Some(false) => {
            // nur Sprachmodelle mit bekanntem Anteil am passenden Speicher helfen
            let helpful: Vec<LoadedLlm> = llms.iter().filter(|l| l.need.is_some_and(|n| (need.vram > 0 && n.vram > 0) || (need.ram > 0 && n.ram > 0) || n.total() > 0)).cloned().collect();
            let sum = helpful.iter().filter_map(|l| l.need).fold(Need::default(), |a, n| Need { ram: a.ram + n.ram, vram: a.vram + n.vram });
            let after = Free { ram: add(free_now.ram, sum.ram), vram: add(free_now.vram, sum.vram) };
            let fits_after = !helpful.is_empty() && fits(&need, &after) == Some(true);
            Decision::Conflict(Conflict { need, free: free_now, llms: helpful, fits_after_unload: fits_after })
        }
    }
}

/// Geladene Sprachmodelle von Paneldeck (llama.cpp) mit ihrem Anteil am Speicher.
pub fn loaded_llms() -> Vec<LoadedLlm> {
    use crate::llm::llamacpp::manager::{manager, Phase};
    manager().snapshot().into_iter().filter(|s| matches!(s.phase, Phase::Ready | Phase::Loading | Phase::Starting)).map(|s| LoadedLlm { server: s.key.server.clone(), model: s.key.model.clone(), need: s.fit_need }).collect()
}

/// Freier Speicher jetzt. Grafikspeicher nur für GPU-Builds und nur, wenn der übergebene Messer ihn kennt (sd.cpp meldet
/// mit `--list-devices` keine Speichergröße; die Oberfläche kann die Messung von llama.cpp hineingeben).
pub fn free_now(build: Build, vram: impl FnOnce() -> Option<u64>) -> Free {
    Free { ram: crate::llm::llamacpp::memory::free_ram(), vram: if build.effective().gpu() { vram() } else { None } }
}

/// Freier Grafikspeicher laut `--list-devices` eines mitgelieferten Vulkan-llama-server (erstes Gerät mit Angabe), sonst
/// `None`. Startet ein Programm – nur im Hintergrund aufrufen.
pub fn vram_from_llama() -> Option<u64> {
    use crate::llm::llamacpp::{opts::Backend, program};
    let p = program::resolve_system("", Backend::Vulkan, false).ok().filter(|p| !p.cpu_only)?;
    let d = program::devices_fresh(&p.path, program::FREE_MAX_AGE)?;
    d.iter().find_map(|x| x.free_mib).map(|m| m * MIB)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Lang;

    const GB: u64 = 1 << 30;

    fn llm(name: &str, ram: u64, vram: u64) -> LoadedLlm {
        LoadedLlm { server: "s".into(), model: name.into(), need: Some(Need { ram, vram }) }
    }

    #[test]
    fn estimates_grow_with_size_and_go_to_the_right_memory() {
        let j = JobSize { weights: 2 * GB, family: Family::Sd1, width: 512, height: 512, tiling: false, build: Build::Cpu };
        let n = estimate(&j);
        assert_eq!((n.ram, n.vram), (2 * GB + 700 * MIB + OVERHEAD, 0));
        let big = estimate(&JobSize { width: 1024, height: 1024, ..j.clone() });
        assert_eq!(big.ram, 2 * GB + 4 * 700 * MIB + OVERHEAD, "vierfache Fläche");
        let tiled = estimate(&JobSize { width: 1024, height: 1024, tiling: true, ..j.clone() });
        assert_eq!(tiled.ram, n.ram, "Kacheln: nicht mehr als bei der Grundgröße");
        if cfg!(windows) {
            let g = estimate(&JobSize { build: Build::Cuda, ..j.clone() });
            assert_eq!((g.ram, g.vram), (OVERHEAD, 2 * GB + 700 * MIB));
        }
        let v = estimate(&JobSize { build: Build::Vulkan, family: Family::Flux, ..j });
        assert!(v.vram > 2 * GB && v.ram == OVERHEAD);
    }

    #[test]
    fn conflicts_offer_unloading_language_models_only_when_it_helps() {
        let need = Need { ram: 6 * GB, vram: 0 };
        let free = Free { ram: Some(4 * GB), vram: None };
        assert_eq!(decide(Need { ram: 2 * GB, vram: 0 }, free, Need::default(), &[]), Decision::Fits);
        assert_eq!(decide(need, Free { ram: None, vram: None }, Need::default(), &[]), Decision::Unknown, "unbekannt = keine Warnung");
        // passt nach dem Entladen eines Sprachmodells
        let Decision::Conflict(c) = decide(need, free, Need::default(), &[llm("qwen", 4 * GB, 0), LoadedLlm { server: "s".into(), model: "unknown".into(), need: None }]) else { panic!() };
        assert!(c.fits_after_unload);
        assert_eq!(c.llms.iter().map(|l| l.model.as_str()).collect::<Vec<_>>(), ["qwen"], "nur Modelle mit bekanntem Anteil");
        assert!(c.text(Lang::En).contains("qwen") && c.text(Lang::De).contains("vorübergehend"));
        // passt auch dann nicht
        let Decision::Conflict(c) = decide(Need { ram: 20 * GB, vram: 0 }, free, Need::default(), &[llm("qwen", 4 * GB, 0)]) else { panic!() };
        assert!(!c.fits_after_unload);
        assert!(c.text(Lang::En).contains("not even"));
        // ein anderes Bildmodell, das ohnehin entladen wird, zählt zum Freien
        assert_eq!(decide(need, free, Need { ram: 3 * GB, vram: 0 }, &[]), Decision::Fits);
        // Grafikspeicher
        let Decision::Conflict(c) = decide(Need { ram: OVERHEAD, vram: 10 * GB }, Free { ram: Some(32 * GB), vram: Some(8 * GB) }, Need::default(), &[llm("llama", 0, 6 * GB)]) else { panic!() };
        assert!(c.fits_after_unload);
        assert_eq!(decide(Need { ram: OVERHEAD, vram: 10 * GB }, Free { ram: Some(32 * GB), vram: None }, Need::default(), &[]), Decision::Unknown);
        let Decision::Conflict(c) = decide(Need { ram: OVERHEAD, vram: 10 * GB }, Free { ram: Some(32 * GB), vram: Some(8 * GB) }, Need::default(), &[]) else { panic!() };
        assert_ne!(c.text(Lang::De), c.text(Lang::En));
    }
}
