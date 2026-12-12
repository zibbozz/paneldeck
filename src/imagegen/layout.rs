//! Fester Aufbau des Modellordners (#483): `<Datenordner>\models\` (Ort in den Einstellungen verlegbar) mit `llm\`,
//! `checkpoints\`, `loras\`, `vae\`, `upscale\`, `embeddings\`, `text_encoders\` (Flux/SD3: clip_l, clip_g, t5xxl; #484),
//! `controlnet\` (#484) und `detect\`. Leere Ordner bekommen eine Platzhalterdatei,
//! damit der Aufbau sichtbar ist. Der Ordner ist nie Teil der Komplett-Sicherung (`full_backup::EXCLUDED`) und wird von
//! einer Wiederherstellung nie angefasst (`full_backup::KEPT`).
//!
//! In weiteren Ordnern, die der Nutzer selbst hinzufügt (z. B. den `models`-Ordner einer WebUI), gelten zusätzlich die
//! dort üblichen Namen (`Stable-diffusion`, `Lora`, `LyCORIS`, `VAE`, `ESRGAN`, `RealESRGAN`); Groß-/Kleinschreibung zählt
//! nicht. Paneldeck sucht nie von selbst in den Ordnern anderer Programme.

use std::path::{Path, PathBuf};

/// Name des Modellordners im Datenordner.
pub const DIR: &str = "models";
/// Platzhalter in einem leeren Unterordner (wird bei der Suche übersprungen).
pub const PLACEHOLDER: &str = "PUT-MODELS-HERE.txt";

/// Art eines Unterordners.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Category {
    /// Sprachmodelle (GGUF für llama.cpp); gehört zum Aufbau, die Bildgenerierung liest ihn nicht.
    Llm,
    /// Bildmodelle (ganze Checkpoints bzw. Diffusionsmodelle).
    Checkpoint,
    Lora,
    Vae,
    /// ESRGAN-Modelle zum Hochskalieren.
    Upscale,
    /// Textual Inversion (Name im Prompt).
    Embedding,
    /// Text-Encoder für Modelle, die sie nicht enthalten (Flux: clip_l + t5xxl, SD3: clip_l + clip_g + t5xxl; #484).
    TextEncoder,
    /// ControlNet-Modelle (#484).
    ControlNet,
    /// Erkennungsmodelle (`.onnx`, YOLOv8 auch als `.safetensors`) für das automatische Nachbessern (#484).
    Detect,
}

impl Category {
    pub const ALL: [Category; 9] = [Category::Llm, Category::Checkpoint, Category::Lora, Category::Vae, Category::Upscale, Category::Embedding, Category::TextEncoder, Category::ControlNet, Category::Detect];

    /// Ordnername im eigenen Modellordner.
    pub fn dir(self) -> &'static str {
        match self {
            Category::Llm => "llm",
            Category::Checkpoint => "checkpoints",
            Category::Lora => "loras",
            Category::Vae => "vae",
            Category::Upscale => "upscale",
            Category::Embedding => "embeddings",
            Category::TextEncoder => "text_encoders",
            Category::ControlNet => "controlnet",
            Category::Detect => "detect",
        }
    }

    /// Weitere übliche Namen (nur in Ordnern, die der Nutzer hinzufügt).
    pub fn aliases(self) -> &'static [&'static str] {
        match self {
            Category::Checkpoint => &["Stable-diffusion", "diffusion_models", "unet"],
            Category::Lora => &["Lora", "LyCORIS"],
            Category::Upscale => &["ESRGAN", "RealESRGAN", "upscale_models"],
            Category::TextEncoder => &["clip", "text_encoder", "t5"],
            Category::ControlNet => &["ControlNet", "controlnets"],
            Category::Detect => &["adetailer", "ultralytics"],
            _ => &[],
        }
    }

    /// Wert in Daten (Galerie, MCP später): `checkpoint`, `lora` …
    pub fn as_str(self) -> &'static str {
        match self {
            Category::Llm => "llm",
            Category::Checkpoint => "checkpoint",
            Category::Lora => "lora",
            Category::Vae => "vae",
            Category::Upscale => "upscale",
            Category::Embedding => "embedding",
            Category::TextEncoder => "text_encoder",
            Category::ControlNet => "controlnet",
            Category::Detect => "detect",
        }
    }

    /// Text des Platzhalters (beide Sprachen, damit er unabhängig von der Spracheinstellung verständlich ist).
    fn placeholder_text(self) -> String {
        let (en, de) = match self {
            Category::Llm => ("Language models (GGUF) for llama.cpp.", "Sprachmodelle (GGUF) für llama.cpp."),
            Category::Checkpoint => ("Image models (checkpoints): SD 1.5, SDXL, SD3.5, Flux … as .safetensors or .gguf.", "Bildmodelle (Checkpoints): SD 1.5, SDXL, SD3.5, Flux … als .safetensors oder .gguf."),
            Category::Lora => ("LoRAs (.safetensors or .gguf).", "LoRAs (.safetensors oder .gguf)."),
            Category::Vae => ("VAEs (.safetensors or .gguf).", "VAEs (.safetensors oder .gguf)."),
            Category::Upscale => ("ESRGAN upscaling models (.safetensors or .gguf).", "ESRGAN-Modelle zum Hochskalieren (.safetensors oder .gguf)."),
            Category::Embedding => ("Embeddings (textual inversion, .safetensors); use them by name in the prompt.", "Embeddings (Textual Inversion, .safetensors); im Prompt per Name verwenden."),
            Category::TextEncoder => ("Text encoders for models without them: Flux needs clip_l + t5xxl, SD3 clip_l + clip_g + t5xxl (.safetensors or .gguf).", "Text-Encoder für Modelle ohne eigene: Flux braucht clip_l + t5xxl, SD3 clip_l + clip_g + t5xxl (.safetensors oder .gguf)."),
            Category::ControlNet => ("ControlNet models (.safetensors or .gguf), e.g. canny, depth, openpose.", "ControlNet-Modelle (.safetensors oder .gguf), z. B. Canny, Tiefe, OpenPose."),
            Category::Detect => ("Detection models (.onnx, YOLOv8 also as .safetensors) for automatic detail fixes.", "Erkennungsmodelle (.onnx, YOLOv8 auch als .safetensors) für das automatische Nachbessern von Details."),
        };
        format!(
            "Paneldeck – {en}\r\nPut your model files into this folder. Paneldeck never downloads models. .ckpt/.pt/.pth files (pickle) are refused.\r\n\r\nPaneldeck – {de}\r\nModelldateien in diesen Ordner legen. Paneldeck lädt nie Modelle herunter. .ckpt-/.pt-/.pth-Dateien (Pickle) werden abgelehnt.\r\n"
        )
    }
}

/// Unterordner einer Wurzel für eine Art: der eigene Name, in weiteren Ordnern auch die üblichen anderen Namen (die es
/// tatsächlich gibt; Groß-/Kleinschreibung egal).
pub fn dirs_for(root: &Path, cat: Category, own: bool) -> Vec<PathBuf> {
    let mut names: Vec<&str> = vec![cat.dir()];
    if !own {
        names.extend(cat.aliases());
    }
    let Ok(rd) = std::fs::read_dir(root) else { return Vec::new() };
    let mut out: Vec<PathBuf> = Vec::new();
    let mut entries: Vec<(String, PathBuf)> = rd.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| (e.file_name().to_string_lossy().to_string(), e.path())).collect();
    entries.sort();
    for n in names {
        for (name, p) in &entries {
            if name.eq_ignore_ascii_case(n) && !out.contains(p) {
                out.push(p.clone());
            }
        }
    }
    out
}

/// Aufbau anlegen bzw. ergänzen: fehlende Unterordner anlegen, leere bekommen den Platzhalter; ein Ordner mit Dateien
/// verliert ihn wieder. Gibt die angelegten Ordner zurück. Fehler (z. B. Laufwerk fehlt) werden gemeldet, nichts wird
/// gelöscht außer dem eigenen Platzhalter.
pub fn ensure(root: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut made = Vec::new();
    std::fs::create_dir_all(root)?;
    for c in Category::ALL {
        let d = root.join(c.dir());
        if !d.is_dir() {
            std::fs::create_dir_all(&d)?;
            made.push(d.clone());
        }
        let ph = d.join(PLACEHOLDER);
        let others = std::fs::read_dir(&d)?.flatten().any(|e| !e.file_name().to_string_lossy().eq_ignore_ascii_case(PLACEHOLDER));
        if others {
            if ph.is_file() {
                let _ = std::fs::remove_file(&ph);
            }
        } else if !ph.is_file() {
            std::fs::write(&ph, c.placeholder_text())?;
        }
    }
    Ok(made)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("pd-img-layout-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn the_layout_is_created_with_placeholders_that_go_away_when_files_arrive() {
        let root = tmp("ensure");
        let made = ensure(&root).unwrap();
        assert_eq!(made.len(), 9);
        assert!(root.join("text_encoders").is_dir() && root.join("controlnet").is_dir(), "#484");
        for c in Category::ALL {
            let t = std::fs::read_to_string(root.join(c.dir()).join(PLACEHOLDER)).unwrap();
            assert!(t.contains("Paneldeck never downloads") && t.contains("lädt nie"), "{t}");
        }
        std::fs::write(root.join("checkpoints").join("a.safetensors"), b"x").unwrap();
        assert!(ensure(&root).unwrap().is_empty(), "nichts neu angelegt");
        assert!(!root.join("checkpoints").join(PLACEHOLDER).exists(), "Platzhalter weg, sobald Dateien da sind");
        assert!(root.join("loras").join(PLACEHOLDER).exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn webui_names_count_only_in_added_folders() {
        let root = tmp("alias");
        for d in ["Stable-diffusion", "Lora", "checkpoints", "ESRGAN"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        assert_eq!(dirs_for(&root, Category::Checkpoint, true), vec![root.join("checkpoints")]);
        assert_eq!(dirs_for(&root, Category::Checkpoint, false), vec![root.join("checkpoints"), root.join("Stable-diffusion")]);
        assert_eq!(dirs_for(&root, Category::Lora, false), vec![root.join("Lora")]);
        assert_eq!(dirs_for(&root, Category::Upscale, false), vec![root.join("ESRGAN")]);
        assert!(dirs_for(&root, Category::Upscale, true).is_empty());
        assert!(dirs_for(&root.join("missing"), Category::Vae, false).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }
}
