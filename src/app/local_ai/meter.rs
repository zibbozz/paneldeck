//! Speicheranzeige des Reiters „Local AI“ (#482 Entscheidung 9): GPU- und Arbeitsspeicher, sichtbar in allen Ansichten.
//!
//! Der Arbeitsspeicher kommt direkt vom System (schnell). Der Grafikspeicher kommt von `llama-server --list-devices`
//! des ersten llama.cpp-Servers – das startet einen Prozess und läuft darum in einem eigenen Faden, höchstens alle
//! [`EVERY`], und nur solange der Reiter gezeichnet wird. Ohne llama.cpp-Server oder ohne GPU-Build gibt es nur „RAM“.

use crate::llm::llamacpp::{memory, opts::Backend, program};
use crate::llm::config::LlmServer;
use crate::llm::ServerKind;
use crate::state::Lang;
use eframe::egui;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// So oft wird gemessen, solange der Reiter offen ist.
const EVERY: Duration = Duration::from_secs(2);

/// Ein Gerät (GPU) mit Gesamt- und freiem Speicher in Bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Gpu {
    pub name: String,
    pub total: u64,
    pub free: u64,
}

/// Letzte Messung.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Snap {
    pub ram_total: Option<u64>,
    pub ram_free: Option<u64>,
    pub gpus: Vec<Gpu>,
}

/// Ein Teil der Anzeige („GPU 13,5/16 GB“ + Balken).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Part {
    /// „GPU“ bzw. „RAM“ (schmale Fenster zeigen nur das).
    pub kind: &'static str,
    pub label: String,
    /// Belegt (0 … 1).
    pub share: f32,
    pub tip: String,
}

/// Messung im Hintergrund (je Fenster geteilt über `Arc`).
#[derive(Clone, Default)]
pub(crate) struct Meter {
    inner: Arc<Mutex<Inner>>,
}

#[derive(Default)]
struct Inner {
    snap: Snap,
    last: Option<Instant>,
    running: bool,
}

impl std::fmt::Debug for Meter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Meter")
    }
}

impl Meter {
    /// Stand für dieses Bild; stößt eine neue Messung an, wenn die letzte älter als [`EVERY`] ist.
    pub(crate) fn tick(&self, ctx: &egui::Context, servers: &[LlmServer]) -> Snap {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let due = g.last.is_none_or(|t| t.elapsed() >= EVERY);
        if due && !g.running {
            g.running = true;
            g.last = Some(Instant::now());
            let server = servers.iter().find(|s| s.kind == ServerKind::LlamaCpp).map(|s| (s.llamacpp.program.clone(), s.llamacpp.build));
            let inner = self.inner.clone();
            let ctx = ctx.clone();
            let spawned = std::thread::Builder::new().name("ai-meter".into()).spawn(move || {
                let snap = measure(server);
                let mut g = inner.lock().unwrap_or_else(|e| e.into_inner());
                g.snap = snap;
                g.running = false;
                drop(g);
                ctx.request_repaint();
            });
            if spawned.is_err() {
                g.running = false;
            }
        }
        if g.snap == Snap::default() && g.snap.ram_total.is_none() {
            // Erstes Bild: den Arbeitsspeicher gleich zeigen (billig).
            g.snap.ram_total = memory::total_ram();
            g.snap.ram_free = memory::free_ram();
        }
        ctx.request_repaint_after(EVERY);
        g.snap.clone()
    }
}

/// Eine Messung (blockiert: `--list-devices`).
fn measure(server: Option<(String, crate::llm::gpu::Build)>) -> Snap {
    let mut s = Snap { ram_total: memory::total_ram(), ram_free: memory::free_ram(), gpus: Vec::new() };
    let Some((own, build)) = server else { return s };
    // Der gewählte Build; ist das CPU, trotzdem einen vorhandenen Vulkan-Build fragen (er kennt die Grafikkarte).
    let mut tries = vec![Backend::Auto.effective(build)];
    if tries[0] == Backend::Cpu {
        tries.push(Backend::Vulkan);
    }
    for b in tries {
        let Ok(p) = program::resolve_system(&own, b, false) else { continue };
        if p.cpu_only {
            continue;
        }
        if let Some(devs) = program::devices_fresh(&p.path, program::FREE_MAX_AGE) {
            s.gpus = devs
                .into_iter()
                .filter_map(|d| {
                    let total = d.total_mib? * 1024 * 1024;
                    let free = d.free_mib.unwrap_or(0) * 1024 * 1024;
                    Some(Gpu { name: if d.desc.is_empty() { d.name } else { d.desc }, total, free: free.min(total) })
                })
                .collect();
            if !s.gpus.is_empty() {
                break;
            }
        }
    }
    s
}

/// Teile der Anzeige: alle GPUs zusammen, dann RAM. Unbekannter Arbeitsspeicher (macOS) entfällt.
pub(crate) fn parts(s: &Snap, lang: Lang) -> Vec<Part> {
    let mut v = Vec::new();
    if !s.gpus.is_empty() {
        let total: u64 = s.gpus.iter().map(|g| g.total).sum();
        let used: u64 = s.gpus.iter().map(|g| g.total - g.free).sum();
        let tip = s
            .gpus
            .iter()
            .map(|g| format!("{}: {} / {} {}", g.name, memory::gb(g.total - g.free, lang), memory::gb(g.total, lang), lang.t("belegt", "in use")))
            .collect::<Vec<_>>()
            .join("\n");
        v.push(Part { kind: "GPU", label: format!("GPU {}", used_of(used, total, lang)), share: share(used, total), tip });
    }
    if let Some(total) = s.ram_total {
        let used = total.saturating_sub(s.ram_free.unwrap_or(0));
        let tip = format!("{}: {} / {} {}", lang.t("Arbeitsspeicher", "Memory"), memory::gb(used, lang), memory::gb(total, lang), lang.t("belegt", "in use"));
        v.push(Part { kind: "RAM", label: format!("RAM {}", used_of(used, total, lang)), share: share(used, total), tip });
    }
    v
}

fn share(used: u64, total: u64) -> f32 {
    if total == 0 { 0.0 } else { (used as f64 / total as f64).clamp(0.0, 1.0) as f32 }
}

/// „13,5/16 GB“: eine Nachkommastelle, „,0“ entfällt.
fn used_of(used: u64, total: u64, lang: Lang) -> String {
    format!("{}/{} GB", num(used, lang), num(total, lang))
}

fn num(bytes: u64, lang: Lang) -> String {
    let s = format!("{:.1}", bytes as f64 / 1e9);
    let s = s.strip_suffix(".0").map(str::to_string).unwrap_or(s);
    if lang == Lang::De { s.replace('.', ",") } else { s }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_show_gpu_first_and_ram_without_unknowns() {
        let gib = 1_000_000_000u64;
        let s = Snap { ram_total: Some(96 * gib), ram_free: Some(74 * gib), gpus: vec![Gpu { name: "RTX".into(), total: 16 * gib, free: 2 * gib + gib / 2 }] };
        let p = parts(&s, Lang::De);
        assert_eq!(p.len(), 2);
        assert_eq!(p[0].kind, "GPU");
        assert_eq!(p[0].label, "GPU 13,5/16 GB");
        assert_eq!(p[1].label, "RAM 22/96 GB");
        assert!((p[0].share - 0.84375).abs() < 0.001);
        assert!(p[0].tip.contains("RTX"));
        assert_eq!(parts(&Snap::default(), Lang::En), vec![], "nichts bekannt: keine Anzeige");
        let en = parts(&Snap { ram_total: Some(8 * gib), ram_free: None, gpus: vec![] }, Lang::En);
        assert_eq!(en[0].label, "RAM 8/8 GB");
    }
}
