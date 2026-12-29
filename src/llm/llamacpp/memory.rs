//! Grobe Speicher-Schätzung vor dem Laden (#404): warnen, nie verhindern. Aus Dateigröße (Gewichte), Kontext und
//! Aufbau des Modells (KV-Cache) und dem freien Arbeits- bzw. Grafikspeicher. Die Zahlen sind bewusst einfach – sie
//! sollen nur vor einem zähen Rechner warnen; llama.cpp passt mit `--fit` selbst an.

use super::gguf::GgufInfo;

const MIB: u64 = 1 << 20;
/// Zuschlag für Rechenpuffer und Laufzeit.
pub const OVERHEAD: u64 = 400 * MIB;

/// Bytes je Element eines KV-Cache-Typs (Blöcke samt Skalierung).
pub fn cache_bytes(t: Option<&str>) -> f64 {
    match t.unwrap_or("f16") {
        "f32" => 4.0,
        "f16" | "bf16" => 2.0,
        "q8_0" => 34.0 / 32.0,
        "f8_e4m3" => 1.0,
        "q5_1" => 24.0 / 32.0,
        "q5_0" => 22.0 / 32.0,
        "q4_1" => 20.0 / 32.0,
        "q4_0" | "iq4_nl" => 18.0 / 32.0,
        _ => 2.0,
    }
}

/// KV-Cache für `ctx` Tokens (`None`, wenn der Kopf die Maße nicht nennt).
pub fn kv_bytes(info: &GgufInfo, ctx: u32, k: Option<&str>, v: Option<&str>) -> Option<u64> {
    let layers = info.block_count?;
    let heads = info.head_count?.max(1);
    let kv_heads = info.head_count_kv.unwrap_or(heads);
    let embd = info.embedding_length?;
    let kd = info.key_length.unwrap_or(embd / heads);
    let vd = info.value_length.unwrap_or(embd / heads);
    let per_tok = layers as f64 * kv_heads as f64 * (kd as f64 * cache_bytes(k) + vd as f64 * cache_bytes(v));
    Some((per_tok * ctx as f64) as u64)
}

/// Bedarf in Arbeits- und Grafikspeicher.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Need {
    pub ram: u64,
    pub vram: u64,
}

impl Need {
    pub fn total(&self) -> u64 {
        self.ram + self.vram
    }
}

/// Wie viel von Gewichten und KV-Cache auf die GPU kommt.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Offload {
    None,
    /// Anteil der Schichten (0–1).
    Layers(f64),
}

/// Bedarf schätzen. `weights` = Größe der Modelldatei(en) samt Projektor.
pub fn estimate(weights: u64, kv: Option<u64>, offload: Offload, kv_on_gpu: bool) -> Need {
    // Ohne Maße: etwa ein Zehntel der Gewichte für den Kontext.
    let kv = kv.unwrap_or(weights / 10);
    match offload {
        Offload::None => Need { ram: weights + kv + OVERHEAD, vram: 0 },
        Offload::Layers(f) => {
            let f = f.clamp(0.0, 1.0);
            let on_gpu = (weights as f64 * f) as u64;
            let (kv_ram, kv_vram) = if kv_on_gpu { (0, kv) } else { (kv, 0) };
            Need { ram: weights - on_gpu + kv_ram + OVERHEAD / 2, vram: on_gpu + kv_vram + OVERHEAD / 2 }
        }
    }
}

/// Freier Speicher.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Free {
    pub ram: Option<u64>,
    pub vram: Option<u64>,
}

/// Passt es (laut Schätzung)? `None` = unbekannt (dann keine Warnung).
pub fn fits(need: &Need, free: &Free) -> Option<bool> {
    let ram_ok = free.ram.map(|r| need.ram <= r);
    let vram_ok = if need.vram == 0 { Some(true) } else { free.vram.map(|v| need.vram <= v) };
    match (ram_ok, vram_ok) {
        (Some(false), _) | (_, Some(false)) => Some(false),
        (Some(true), Some(true)) => Some(true),
        _ => None,
    }
}

/// Größter Kontext (Zweierpotenz ab 4096, höchstens `max`), bei dem die Schätzung passt; `None`, wenn nicht einmal 4096.
pub fn largest_fitting_ctx(weights: u64, info: &GgufInfo, max: u32, offload: Offload, kv_on_gpu: bool, k: Option<&str>, v: Option<&str>, free: &Free) -> Option<u32> {
    let mut best = None;
    let mut c = 4096u32;
    while c <= max.max(4096) {
        let need = estimate(weights, kv_bytes(info, c, k, v), offload, kv_on_gpu);
        if fits(&need, free) == Some(false) {
            break;
        }
        best = Some(c);
        match c.checked_mul(2) {
            Some(n) => c = n,
            None => break,
        }
    }
    best
}

/// Freier Arbeitsspeicher dieses Rechners.
pub fn free_ram() -> Option<u64> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        // SAFETY: genullte Struktur mit gesetzter Länge, wie die API es verlangt.
        unsafe {
            let mut m: MEMORYSTATUSEX = std::mem::zeroed();
            m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
            if GlobalMemoryStatusEx(&mut m) != 0 {
                return Some(m.ullAvailPhys);
            }
        }
        None
    }
    #[cfg(target_os = "linux")]
    {
        let t = std::fs::read_to_string("/proc/meminfo").ok()?;
        let line = t.lines().find(|l| l.starts_with("MemAvailable:"))?;
        let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
        Some(kb * 1024)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        None
    }
}

/// Gesamter Arbeitsspeicher dieses Rechners (macOS: unbekannt).
pub fn total_ram() -> Option<u64> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        // SAFETY: genullte Struktur mit gesetzter Länge, wie die API es verlangt.
        unsafe {
            let mut m: MEMORYSTATUSEX = std::mem::zeroed();
            m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
            if GlobalMemoryStatusEx(&mut m) != 0 {
                return Some(m.ullTotalPhys);
            }
        }
        None
    }
    #[cfg(target_os = "linux")]
    {
        let t = std::fs::read_to_string("/proc/meminfo").ok()?;
        let line = t.lines().find(|l| l.starts_with("MemTotal:"))?;
        let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
        Some(kb * 1024)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        None
    }
}

/// Lesbare Größe (`4,9 GB` / `4.9 GB`, dezimal wie im Explorer der Dateigrößen üblich: 1 GB = 10⁹ Bytes).
pub fn gb(bytes: u64, lang: crate::state::Lang) -> String {
    let g = bytes as f64 / 1e9;
    let s = if g >= 10.0 { format!("{g:.0}") } else { format!("{g:.1}") };
    let s = if lang == crate::state::Lang::De { s.replace('.', ",") } else { s };
    format!("{s} GB")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info() -> GgufInfo {
        GgufInfo { block_count: Some(32), head_count: Some(32), head_count_kv: Some(8), embedding_length: Some(4096), ..Default::default() }
    }

    #[test]
    fn kv_cache_and_estimates() {
        // Llama 3.1 8B: 32 Schichten × 8 KV-Köpfe × 128 × (2+2) Bytes = 128 KiB je Token
        assert_eq!(kv_bytes(&info(), 1, None, None), Some(131072));
        assert_eq!(kv_bytes(&info(), 32768, None, None), Some(4 << 30), "32K Kontext = 4 GiB in f16");
        assert_eq!(kv_bytes(&info(), 32768, Some("q8_0"), Some("q8_0")), Some(((4u64 << 30) as f64 * 17.0 / 32.0) as u64));
        assert_eq!(kv_bytes(&GgufInfo::default(), 32768, None, None), None);
        let w = 4_900_000_000;
        let cpu = estimate(w, kv_bytes(&info(), 32768, None, None), Offload::None, false);
        assert_eq!((cpu.ram, cpu.vram), (w + (4 << 30) + OVERHEAD, 0));
        let gpu = estimate(w, Some(1000), Offload::Layers(1.0), true);
        assert_eq!(gpu.ram, OVERHEAD / 2);
        assert!(gpu.vram > w);
        let free = Free { ram: Some(8 << 30), vram: None };
        assert_eq!(fits(&cpu, &free), Some(false));
        assert_eq!(fits(&Need { ram: 1, vram: 0 }, &free), Some(true));
        assert_eq!(fits(&Need { ram: 1, vram: 5 }, &free), None, "Grafikspeicher unbekannt");
        assert_eq!(fits(&cpu, &Free::default()), None);
        // kleinerer Kontext passt
        let c = largest_fitting_ctx(w, &info(), 131072, Offload::None, false, None, None, &free);
        assert_eq!(c, Some(16384), "8 GiB frei: 4,9 GB + 2 GiB + Zuschlag");
        assert_eq!(largest_fitting_ctx(w, &info(), 131072, Offload::None, false, None, None, &Free { ram: Some(1 << 30), vram: None }), None);
        assert_eq!(gb(4_912_898_304, crate::state::Lang::De), "4,9 GB");
        assert_eq!(gb(14_912_898_304, crate::state::Lang::En), "15 GB");
    }
}
