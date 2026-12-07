//! Aufrufe von `sd-cli` (#483) für das, was sd-server nicht kann: Bilder mit einem ESRGAN-Modell hochskalieren
//! (`-M upscale`) und Modelle „In GGUF umwandeln“ (`-M convert`, q8_0/q5_K/q4_K) – das legt eine neue Datei an (nie
//! überschreiben), zeigt vorher den Platzbedarf und während der Arbeit den Fortschritt. Gestartet wie sd-server: ohne
//! Fenster, im Job Object, bereinigte Umgebung.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Ziel-Quantisierung beim Umwandeln.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quant {
    Q8_0,
    Q5K,
    Q4K,
}

impl Quant {
    pub const ALL: [Quant; 3] = [Quant::Q8_0, Quant::Q5K, Quant::Q4K];

    /// Wert für `--type`.
    pub fn as_str(self) -> &'static str {
        match self {
            Quant::Q8_0 => "q8_0",
            Quant::Q5K => "q5_K",
            Quant::Q4K => "q4_K",
        }
    }

    pub fn parse(s: &str) -> Option<Quant> {
        Quant::ALL.into_iter().find(|q| q.as_str().eq_ignore_ascii_case(s.trim()))
    }

    /// Bits je Gewicht (mit Skalen).
    pub fn bits(self) -> f64 {
        match self {
            Quant::Q8_0 => 8.5,
            Quant::Q5K => 5.5,
            Quant::Q4K => 4.5,
        }
    }

    pub fn label(self, lang: crate::state::Lang) -> &'static str {
        match self {
            Quant::Q8_0 => lang.t("q8_0 – fast verlustfrei", "q8_0 – nearly lossless"),
            Quant::Q5K => lang.t("q5_K – ausgewogen", "q5_K – balanced"),
            Quant::Q4K => lang.t("q4_K – am kleinsten", "q4_K – smallest"),
        }
    }
}

/// Zieldatei neben der Quelle: `<name>-<quant>.gguf` (gibt es sie schon: `-2`, `-3` …).
pub fn convert_target(input: &Path, q: Quant) -> PathBuf {
    let stem = input.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "model".into());
    let dir = input.parent().map(Path::to_path_buf).unwrap_or_default();
    let mut n = 1;
    loop {
        let name = if n == 1 { format!("{stem}-{}.gguf", q.as_str()) } else { format!("{stem}-{}-{n}.gguf", q.as_str()) };
        let p = dir.join(name);
        if !p.exists() || n > 999 {
            return p;
        }
        n += 1;
    }
}

/// Bits je Gewicht einer Quelle (`dtype` aus [`super::meta::Info`]); unbekannt = 16.
fn source_bits(dtype: Option<&str>) -> f64 {
    match dtype.map(|d| d.to_ascii_uppercase()) {
        Some(d) if d == "F32" => 32.0,
        Some(d) if d == "F16" || d == "BF16" => 16.0,
        Some(d) if d.starts_with("F8") || d == "Q8_0" => 8.5,
        _ => 16.0,
    }
}

/// Geschätzte Größe der umgewandelten Datei (≈; Teile wie Normen bleiben in voller Genauigkeit, daher +3 %).
pub fn convert_size(input_size: u64, dtype: Option<&str>, q: Quant) -> u64 {
    let ratio = (q.bits() / source_bits(dtype)).min(1.0);
    (input_size as f64 * ratio * 1.03) as u64
}

/// Platz für die Umwandlung: (Bedarf, frei auf dem Ziellaufwerk); `free` = `None`, wenn unbekannt.
pub fn convert_space(input: &Path, dtype: Option<&str>, q: Quant) -> (u64, Option<u64>) {
    let size = std::fs::metadata(input).map(|m| m.len()).unwrap_or(0);
    let dir = input.parent().unwrap_or(Path::new("."));
    (convert_size(size, dtype, q), crate::platform::fs::free_space(dir))
}

pub fn convert_args(input: &Path, output: &Path, q: Quant) -> Vec<String> {
    vec!["-M".into(), "convert".into(), "-m".into(), input.display().to_string(), "-o".into(), output.display().to_string(), "--type".into(), q.as_str().into()]
}

pub fn upscale_args(model: &Path, input: &Path, output: &Path, repeats: u32) -> Vec<String> {
    vec![
        "-M".into(),
        "upscale".into(),
        "--upscale-model".into(),
        model.display().to_string(),
        "--init-img".into(),
        input.display().to_string(),
        "-o".into(),
        output.display().to_string(),
        "--upscale-repeats".into(),
        repeats.clamp(1, 4).to_string(),
    ]
}

/// Fortschritt aus einer Zeile von sd-cli (`|=====>   | 3/20 - 1.23s/it` bzw. `[INFO] … 12/40`): (fertig, gesamt).
pub fn parse_progress(line: &str) -> Option<(u32, u32)> {
    let mut best = None;
    for w in line.split(|c: char| c.is_whitespace() || c == '|' || c == '[' || c == ']') {
        if let Some((a, b)) = w.split_once('/') {
            if let (Ok(a), Ok(b)) = (a.parse::<u32>(), b.parse::<u32>()) {
                if b > 0 && a <= b {
                    best = Some((a, b));
                }
            }
        }
    }
    best
}

/// Ergebnis eines Laufs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CliError {
    Cancelled,
    /// Exit-Code ≠ 0 bzw. keine Ausgabedatei; mit den letzten Zeilen der Ausgabe.
    Failed { code: Option<i64>, tail: Vec<String> },
    Start(String),
}

impl CliError {
    pub fn text(&self, lang: crate::state::Lang) -> String {
        use crate::state::Lang;
        match (self, lang) {
            (CliError::Cancelled, _) => lang.t("abgebrochen", "cancelled").into(),
            (CliError::Start(e), Lang::De) => format!("sd-cli ließ sich nicht starten: {e}"),
            (CliError::Start(e), Lang::En) => format!("sd-cli could not be started: {e}"),
            (CliError::Failed { code, tail }, Lang::De) => format!("sd-cli ist fehlgeschlagen (Exit-Code {}). {}", crate::llm::llamacpp::manager::exit_code_text(*code), tail.join(" | ")),
            (CliError::Failed { code, tail }, Lang::En) => format!("sd-cli failed (exit code {}). {}", crate::llm::llamacpp::manager::exit_code_text(*code), tail.join(" | ")),
        }
    }
}

/// sd-cli ausführen und auf das Ende warten; `progress` bekommt (fertig, gesamt), `cancel` bricht ab (Prozess wird
/// beendet, eine halbe Ausgabedatei gelöscht). `output` muss danach existieren.
pub fn run(prog: &Path, args: &[String], work_dir: &Path, output: &Path, cancel: &AtomicBool, progress: Arc<dyn Fn(u32, u32) + Send + Sync>) -> Result<(), CliError> {
    let _ = std::fs::create_dir_all(work_dir);
    let (mut child, job) = super::server::spawn_hidden(prog, args, work_dir).map_err(|e| CliError::Start(e.to_string()))?;
    let tail: Arc<Mutex<std::collections::VecDeque<String>>> = Arc::default();
    let t2 = tail.clone();
    let readers = super::server::read_output(
        &mut child,
        Arc::new(move |l: &str| {
            if let Some((a, b)) = parse_progress(l) {
                progress(a, b);
            }
            let l = l.trim();
            if !l.is_empty() {
                let mut g = t2.lock().unwrap_or_else(|e| e.into_inner());
                g.push_back(l.chars().take(300).collect());
                if g.len() > 4 {
                    g.pop_front();
                }
            }
        }),
    );
    let status = loop {
        if cancel.load(Ordering::SeqCst) {
            if let Some(j) = &job {
                j.terminate_all();
            }
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        match child.try_wait() {
            Ok(Some(s)) => break Some(s.code().map(i64::from)),
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(_) => break Some(None),
        }
    };
    drop(job);
    for r in readers {
        let _ = r.join();
    }
    match status {
        None => {
            let _ = std::fs::remove_file(output);
            Err(CliError::Cancelled)
        }
        Some(Some(0)) if output.is_file() => Ok(()),
        Some(code) => {
            let _ = std::fs::remove_file(output);
            Err(CliError::Failed { code, tail: tail.lock().unwrap_or_else(|e| e.into_inner()).iter().cloned().collect() })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_targets_space_and_progress() {
        let a = convert_args(Path::new("/m/x.safetensors"), Path::new("/m/x-q8_0.gguf"), Quant::Q8_0);
        assert_eq!(a[..2], ["-M", "convert"]);
        assert_eq!(a.last().map(String::as_str), Some("q8_0"));
        let u = upscale_args(Path::new("/m/esr.safetensors"), Path::new("/in.png"), Path::new("/out.png"), 9);
        assert_eq!((u[1].as_str(), u.last().map(String::as_str)), ("upscale", Some("4")));
        assert_eq!(Quant::parse("Q5_k"), Some(Quant::Q5K));
        assert_eq!(convert_size(2_000_000_000, Some("F16"), Quant::Q8_0), 1_094_375_000);
        assert_eq!(convert_size(4_000_000_000, Some("F32"), Quant::Q4K), 579_375_000);
        assert_eq!(convert_size(1_000, Some("Q8_0"), Quant::Q8_0), 1_030, "nie größer als die Quelle (+3 %)");
        let d = std::env::temp_dir().join(format!("paneldeck-test-sdcli-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let src = d.join("model.safetensors");
        assert_eq!(convert_target(&src, Quant::Q4K), d.join("model-q4_K.gguf"));
        std::fs::write(d.join("model-q4_K.gguf"), b"x").unwrap();
        assert_eq!(convert_target(&src, Quant::Q4K), d.join("model-q4_K-2.gguf"), "nie überschreiben");
        let _ = std::fs::remove_dir_all(&d);
        assert_eq!(parse_progress("  |==================>   | 15/20 - 1.23s/it"), Some((15, 20)));
        assert_eq!(parse_progress("[INFO ] stable-diffusion.cpp:123 - converting 12/400"), Some((12, 400)));
        assert_eq!(parse_progress("loading 3/2/1"), None);
        assert_eq!(parse_progress("no progress here"), None);
        for e in [CliError::Cancelled, CliError::Start("x".into()), CliError::Failed { code: Some(1), tail: vec!["boom".into()] }] {
            assert_ne!(e.text(crate::state::Lang::De), e.text(crate::state::Lang::En));
        }
    }
}
