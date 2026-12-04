//! Exakte Speicher-Vorschau mit `llama-fit-params` (#409), reiner Teil: Argumente (feste Positivliste), Ausgabe lesen
//! (`--log-jsonl -lv 4`), Fehlerklassen, Urteil (passt / knapp / passt nicht), Empfehlung und die Felder für MCP. Kein
//! egui und kein Prozess (den startet [`super::fit_service`]).
//!
//! Gemessen an Build b12835 (CPU, kleine Probe-Datei, Fixtures in `testdata/fit-*.jsonl`): Ein Aufruf mit
//! `--log-jsonl -lv 4` liefert Zeilen `{"type":"log","level":…,"msg":…}`, je Berechnungsschritt eine Zeile
//! `{"type":"fit_memory_breakdown","data":{"unit":"MiB","rows":[{"kind":"host","name":"Host","self":31,"model":5,
//! "context":20,"compute":5}]}}` (vorher/nachher) und zuletzt als reine Textzeile die angepassten Argumente
//! (`-c 1792 -ngl -1 [-ts a,b] [-ot Muster=CPU,…]`). Bei Fehlern endet der Aufruf mit Exit-Code 1 und einer
//! `error`-Zeile. Die Zeilen für Grafikkarten konnte der Entwicklungsrechner nicht messen (Vulkan-Absturz im Treiber):
//! ihre Felder (`total`, `free`, `self`, `model`, `context`, `compute`) liest der Parser tolerant, die Testdaten dafür
//! sind synthetisch.

use super::gguf::GgufInfo;
use super::memory;
use super::opts::{FlashAttn, Features, GpuLayers, LlamaOpts, MoeCpu};
use crate::state::Lang;
use serde_json::{json, Value};

pub const MIB: u64 = 1 << 20;
/// Kontext der Platz-Planung (64K je Platz).
pub const BIG_CTX: u32 = 65_536;
/// Zeitlimit eines Aufrufs.
pub const TIMEOUT_SECS: u64 = 15;
/// Optionen, die `llama-fit-params --help` nennen muss (sonst „zu alt“).
pub const REQUIRED_FLAGS: [&str; 4] = ["--fit-print", "--fit-target", "--fit-ctx", "--log-jsonl"];

/// Fehlende Pflicht-Optionen von `llama-fit-params`.
pub fn missing_flags(f: &Features) -> Vec<&'static str> {
    REQUIRED_FLAGS.iter().copied().filter(|r| !f.has(r)).collect()
}

/// Name des Programms.
pub fn exe_name() -> &'static str {
    if cfg!(windows) { "llama-fit-params.exe" } else { "llama-fit-params" }
}

// ---------------------------------------------------------------------------------------------------------------
// Eingabe

/// Alles, was in den Aufruf von `llama-fit-params` eingeht (Startfelder des Modells; nie Server-Optionen).
#[derive(Clone, Debug, PartialEq)]
pub struct FitInput {
    pub file: String,
    /// Projektor-Datei: wird nicht übergeben, Paneldeck addiert ihre Größe selbst.
    pub mmproj: String,
    /// `-c` (fest); `None` = fit darf den Kontext bestimmen (Platz-Planung).
    pub ctx: Option<u32>,
    /// `-fitc`: kleinster Kontext, den fit setzen darf.
    pub fit_ctx_min: Option<u32>,
    pub parallel: u32,
    pub flash_attn: FlashAttn,
    pub cache_k: Option<String>,
    pub cache_v: Option<String>,
    pub no_kv_offload: bool,
    pub batch: Option<u32>,
    pub ubatch: Option<u32>,
    pub gpu_layers: GpuLayers,
    pub n_cpu_moe: Option<MoeCpu>,
    /// Nur CPU (`-dev none`, `-ngl 0`).
    pub cpu_only: bool,
    /// Sicherheitsabstand je Gerät in MiB (`-fitt`).
    pub margin_mib: u32,
}

impl FitInput {
    /// Startfelder eines Modells mit festem Kontext (`ctx`).
    pub fn from_opts(o: &LlamaOpts, ctx: u32, margin_mib: u32, cpu_only: bool) -> FitInput {
        FitInput {
            file: o.file.clone(),
            mmproj: o.mmproj.clone(),
            ctx: Some(ctx),
            fit_ctx_min: None,
            parallel: o.parallel.unwrap_or(1).max(1),
            flash_attn: o.flash_attn,
            cache_k: o.cache_type_k.clone(),
            cache_v: o.cache_type_v.clone(),
            no_kv_offload: o.no_kv_offload,
            batch: o.batch,
            ubatch: o.ubatch,
            gpu_layers: if cpu_only || o.backend == super::opts::Backend::Cpu { GpuLayers::N(0) } else { o.gpu_layers },
            n_cpu_moe: o.n_cpu_moe,
            cpu_only: cpu_only || o.backend == super::opts::Backend::Cpu,
            margin_mib: margin_mib.clamp(super::opts::MIN_FIT_MARGIN_MIB, super::opts::MAX_FIT_MARGIN_MIB),
        }
    }

    /// Ohne festen Kontext, für `planned` Plätze: fit bestimmt den größten passenden Kontext (mindestens 64K).
    pub fn for_slots(mut self, planned: u32) -> FitInput {
        self.ctx = None;
        self.fit_ctx_min = Some(BIG_CTX);
        self.parallel = planned.max(1);
        self
    }

    /// Mit anderem festen Kontext (Knopf „Kontext auf 64K“: `64K × -np`).
    pub fn with_ctx(mut self, ctx: u32) -> FitInput {
        self.ctx = Some(ctx);
        self
    }

    /// Mit `-ngl auto` (Vorschlag „Mit GPU“).
    pub fn with_gpu_auto(mut self) -> FitInput {
        self.gpu_layers = GpuLayers::Auto;
        self.cpu_only = false;
        self
    }

    /// Kann fit etwas an der GPU-Verteilung ändern (nicht nur CPU, `-ngl auto`)?
    pub fn gpu_fit(&self) -> bool {
        !self.cpu_only && self.gpu_layers == GpuLayers::Auto
    }

    /// Argumente: feste Positivliste (`-m -c -np -fa -ctk -ctv -nkvo -b -ub -ngl -ncmoe/-cmoe -dev -fitt -fitc`), immer
    /// mit `--log-jsonl -lv 4 --offline --log-colors off`; nie Server-Optionen (`--host`, `--jinja`, `--mmproj` …, die
    /// lehnt das Programm mit Exit-Code 1 ab).
    pub fn args(&self) -> Vec<String> {
        let mut a: Vec<String> = Vec::new();
        let mut push = |k: &str, v: Option<String>| {
            a.push(k.to_string());
            if let Some(v) = v {
                a.push(v);
            }
        };
        push("-m", Some(self.file.clone()));
        if let Some(c) = self.ctx {
            push("-c", Some(c.to_string()));
        }
        push("-np", Some(self.parallel.to_string()));
        push("-fa", Some(self.flash_attn.as_str().into()));
        if let Some(t) = &self.cache_k {
            push("-ctk", Some(t.clone()));
        }
        if let Some(t) = &self.cache_v {
            push("-ctv", Some(t.clone()));
        }
        if self.no_kv_offload {
            push("-nkvo", None);
        }
        if let Some(n) = self.batch {
            push("-b", Some(n.to_string()));
        }
        if let Some(n) = self.ubatch {
            push("-ub", Some(n.to_string()));
        }
        push("-ngl", Some(if self.cpu_only { "0".into() } else { self.gpu_layers.arg() }));
        match self.n_cpu_moe {
            Some(MoeCpu::All) => push("-cmoe", None),
            Some(MoeCpu::N(n)) => push("-ncmoe", Some(n.to_string())),
            None => {}
        }
        if self.cpu_only {
            push("-dev", Some("none".into()));
        }
        push("-fit", Some("on".into()));
        push("-fitt", Some(self.margin_mib.to_string()));
        if let Some(c) = self.fit_ctx_min {
            push("-fitc", Some(c.to_string()));
        }
        push("--log-jsonl", None);
        push("-lv", Some("4".into()));
        push("--offline", None);
        push("--log-colors", Some("off".into()));
        a
    }
}

/// Optionen, die nie an `llama-fit-params` gehen (Test: keine davon in [`FitInput::args`]).
#[cfg(test)]
pub const NEVER: &[&str] = &["--host", "--port", "--jinja", "--no-jinja", "--mmproj", "--api-key", "--no-webui", "-a", "--alias", "--chat-template", "--temp", "-hf", "--lora", "--tools", "--rpc", "--log-file", "-t"];

// ---------------------------------------------------------------------------------------------------------------
// Ausgabe lesen

/// Eine Zeile der Speicheraufstellung (in MiB).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Row {
    pub kind: String,
    pub name: String,
    pub total: Option<u64>,
    pub free: Option<u64>,
    /// Summe des Aufrufs auf diesem Gerät (`self`).
    pub used: u64,
    pub model: u64,
    pub context: u64,
    pub compute: u64,
}

impl Row {
    pub fn is_host(&self) -> bool {
        self.kind.eq_ignore_ascii_case("host") || self.name.eq_ignore_ascii_case("host")
    }
}

/// Angepasste Argumente aus der letzten Textzeile (`-c 1792 -ngl 36 -ts 8,4 -ot …`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Fitted {
    pub ctx: Option<u32>,
    /// `-ngl`; negativ (-1) = nicht geändert/„auto“ ohne Grafikkarte.
    pub ngl: Option<i64>,
    pub ts: Option<String>,
    pub ot: Option<String>,
}

/// Wie ein Aufruf endete (Prozess-Ergebnis).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExitInfo {
    pub code: Option<i64>,
    /// Unix: das Signal, das den Prozess beendet hat.
    pub signal: Option<i32>,
    pub timed_out: bool,
}

/// Windows: 0xC0000005 (Zugriffsverletzung) und 0xC000001D (ungültiger Befehl) zählen als Absturz – 0xC0000409 (Abbruch
/// von `abort()` bei Ladefehlern) nicht.
pub fn is_crash_windows(code: Option<i64>) -> bool {
    code.is_some_and(|c| matches!(c as u32, 0xC000_0005 | 0xC000_001D))
}

/// Linux/macOS: SIGSEGV (11) und SIGILL (4).
pub fn is_crash_unix(signal: Option<i32>) -> bool {
    matches!(signal, Some(4 | 11))
}

impl ExitInfo {
    pub fn is_crash(&self) -> bool {
        if cfg!(windows) { is_crash_windows(self.code) } else { is_crash_unix(self.signal) }
    }

    /// Kurztext für Meldungen (`0xC0000005`, `SIGSEGV`, `3`).
    pub fn text(&self) -> String {
        if let Some(s) = self.signal {
            return match s {
                4 => "SIGILL".into(),
                11 => "SIGSEGV".into(),
                n => format!("signal {n}"),
            };
        }
        super::manager::exit_code_text(self.code)
    }
}

/// Fehlerklasse eines Aufrufs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// Exit 1 nach „failed to fit“: passt nicht (genaue Antwort).
    DoesNotFit,
    /// Exit 1 mit Ladefehler: Modelldatei nicht lesbar.
    LoadError,
    Timeout,
    Crash,
    /// Exit 1 mit „invalid argument“: Fehler in Paneldeck, nie als Speicherproblem zeigen.
    Bug(String),
    Other(Option<i64>),
}

/// Gelesene Ausgabe eines Aufrufs.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    pub fitted: Option<Fitted>,
    /// Speicher vor dem Anpassen (erste Aufstellung) und danach (letzte).
    pub before: Vec<Row>,
    pub after: Vec<Row>,
    /// „projected to use X MiB of host memory vs. Y MiB of total host memory“: Gesamtgröße des Arbeitsspeichers.
    pub host_total_mib: Option<u64>,
    /// Grund aus der Ausgabe (kann fehlen).
    pub reason: Option<String>,
    pub failure: Option<Failure>,
}

fn row_from(v: &Value) -> Row {
    let n = |k: &str| v[k].as_f64().filter(|x| x.is_finite() && *x >= 0.0).map(|x| x.round() as u64);
    Row {
        kind: v["kind"].as_str().unwrap_or("").to_string(),
        name: v["name"].as_str().unwrap_or("").chars().take(200).collect(),
        total: n("total"),
        free: n("free"),
        used: n("self").unwrap_or(0),
        model: n("model").unwrap_or(0),
        context: n("context").unwrap_or(0),
        compute: n("compute").unwrap_or(0),
    }
}

/// `-c 4096 -ngl -1 -ts 8,4 -ot a=CPU,b=CPU` lesen (nur wenn die Zeile mit `-c ` beginnt).
pub fn parse_fitted(line: &str) -> Option<Fitted> {
    let line = line.trim();
    if !line.starts_with("-c ") {
        return None;
    }
    let mut f = Fitted::default();
    let mut it = line.split_whitespace();
    while let Some(k) = it.next() {
        let v = it.next();
        match (k, v) {
            ("-c", Some(v)) => f.ctx = v.parse().ok(),
            ("-ngl", Some(v)) => f.ngl = v.parse().ok(),
            ("-ts", Some(v)) => f.ts = Some(v.to_string()),
            ("-ot", Some(v)) => f.ot = Some(v.to_string()),
            _ => {}
        }
    }
    Some(f)
}

/// „projected to use 6 MiB of host memory vs. 130992 MiB of total host memory“ → (6, 130992).
pub fn parse_host_projection(msg: &str) -> Option<(u64, u64)> {
    let i = msg.find("projected to use ")? + "projected to use ".len();
    let rest = &msg[i..];
    let (a, rest) = rest.split_once(" MiB of host memory vs. ")?;
    let b = rest.split_whitespace().next()?;
    Some((a.trim().parse().ok()?, b.parse().ok()?))
}

/// Ausgabe (stdout, stderr) und Ende eines Aufrufs lesen.
pub fn parse(stdout: &str, stderr: &str, exit: &ExitInfo) -> Report {
    let mut r = Report::default();
    let mut breakdowns: Vec<Vec<Row>> = Vec::new();
    let mut msgs: Vec<(String, String)> = Vec::new();
    for raw in stdout.lines() {
        let line = raw.trim_end_matches('\r');
        if line.starts_with('{') {
            let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
            match v["type"].as_str() {
                Some("log") => {
                    let m = v["msg"].as_str().unwrap_or("").trim().to_string();
                    if let Some((_, total)) = parse_host_projection(&m) {
                        r.host_total_mib = Some(total);
                    }
                    msgs.push((v["level"].as_str().unwrap_or("").to_string(), m));
                }
                Some("fit_memory_breakdown") => {
                    if let Some(rows) = v["data"]["rows"].as_array() {
                        breakdowns.push(rows.iter().take(32).map(row_from).collect());
                    }
                }
                _ => {}
            }
        } else if let Some(f) = parse_fitted(line) {
            r.fitted = Some(f);
        }
    }
    r.before = breakdowns.first().cloned().unwrap_or_default();
    r.after = breakdowns.last().cloned().unwrap_or_default();
    let has = |needle: &str| msgs.iter().any(|(_, m)| m.contains(needle)) || stderr.contains(needle) || stdout.contains(needle);
    // Grund: der Text hinter „failed to fit params to free device memory:“, sonst die letzte Fehlerzeile.
    r.reason = msgs
        .iter()
        .find_map(|(_, m)| m.split_once("failed to fit params to free device memory:").map(|(_, t)| t.trim().to_string()))
        .or_else(|| msgs.iter().rev().find(|(l, _)| l == "error").map(|(_, m)| m.clone()))
        .filter(|t| !t.is_empty())
        .map(|t| t.chars().take(300).collect());
    r.failure = if exit.timed_out {
        Some(Failure::Timeout)
    } else if exit.is_crash() {
        Some(Failure::Crash)
    } else if exit.code == Some(0) {
        None
    } else if let Some(l) = stderr.lines().chain(stdout.lines()).find(|l| l.contains("invalid argument")) {
        Some(Failure::Bug(l.trim().chars().take(200).collect()))
    } else if has("failed to load model") || has("error loading model") {
        Some(Failure::LoadError)
    } else if has("failed to fit") {
        Some(Failure::DoesNotFit)
    } else {
        Some(Failure::Other(exit.code))
    };
    r
}

// ---------------------------------------------------------------------------------------------------------------
// Ergebnis

/// Warum es keine genaue Rechnung gibt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unavailable {
    /// `llama-fit-params` liegt nicht neben `llama-server`.
    Missing,
    /// Es fehlen Optionen (aus `--help`).
    TooOld(Vec<String>),
    /// Zeitlimit.
    Timeout,
    /// Absturz (Exit-Code/Signal als Text); `remembered` = früher schon abgestürzt, nicht noch einmal versucht.
    Crashed { code: String, remembered: bool },
    ModelUnreadable,
    /// Fehler in Paneldeck (unzulässiges Argument) – nie als Speicherproblem zeigen.
    Internal(String),
    Failed(Option<i64>),
    /// Kein Programm für `llama-server` gefunden o. Ä.
    NoProgram,
}

impl Unavailable {
    /// „Exact calculation not possible (…)“.
    pub fn text(&self, lang: Lang) -> String {
        let why = match (self, lang) {
            (Unavailable::Missing, Lang::De) => "llama-fit-params fehlt".to_string(),
            (Unavailable::Missing, Lang::En) => "llama-fit-params missing".to_string(),
            (Unavailable::TooOld(m), Lang::De) => format!("llama-fit-params zu alt, es fehlen {}", m.join(", ")),
            (Unavailable::TooOld(m), Lang::En) => format!("llama-fit-params too old, missing {}", m.join(", ")),
            (Unavailable::Timeout, Lang::De) => format!("Zeitlimit von {TIMEOUT_SECS} s"),
            (Unavailable::Timeout, Lang::En) => format!("timeout after {TIMEOUT_SECS} s"),
            (Unavailable::Crashed { code, remembered: false }, Lang::De) => format!("llama-fit-params ist abgestürzt: {code}"),
            (Unavailable::Crashed { code, remembered: false }, Lang::En) => format!("llama-fit-params crashed: {code}"),
            (Unavailable::Crashed { code, remembered: true }, Lang::De) => format!("llama-fit-params ist mit diesem Treiber schon abgestürzt ({code}), nicht erneut versucht – „Erneut versuchen“ probiert es noch einmal"),
            (Unavailable::Crashed { code, remembered: true }, Lang::En) => format!("llama-fit-params already crashed with this driver ({code}), not tried again – “Try again” tries once more"),
            (Unavailable::ModelUnreadable, Lang::De) => "Modelldatei nicht lesbar".to_string(),
            (Unavailable::ModelUnreadable, Lang::En) => "model file not readable".to_string(),
            (Unavailable::Internal(t), Lang::De) => format!("interner Fehler: {t}"),
            (Unavailable::Internal(t), Lang::En) => format!("internal error: {t}"),
            (Unavailable::Failed(c), Lang::De) => format!("llama-fit-params endete mit Exit-Code {}", super::manager::exit_code_text(*c)),
            (Unavailable::Failed(c), Lang::En) => format!("llama-fit-params ended with exit code {}", super::manager::exit_code_text(*c)),
            (Unavailable::NoProgram, Lang::De) => "llama-server nicht gefunden".to_string(),
            (Unavailable::NoProgram, Lang::En) => "llama-server not found".to_string(),
        };
        match lang {
            Lang::De => format!("Genaue Berechnung nicht möglich ({why})"),
            Lang::En => format!("Exact calculation not possible ({why})"),
        }
    }

    /// Kurzes Kennzeichen für MCP (`reason` von `fit`).
    pub fn code(&self) -> &'static str {
        match self {
            Unavailable::Missing => "missing",
            Unavailable::TooOld(_) => "too_old",
            Unavailable::Timeout => "timeout",
            Unavailable::Crashed { .. } => "crashed",
            Unavailable::ModelUnreadable => "model_unreadable",
            Unavailable::Internal(_) => "internal",
            Unavailable::Failed(_) => "failed",
            Unavailable::NoProgram => "no_program",
        }
    }
}

/// Wie ein Aufruf ausging.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    /// Passt (mit den angepassten Werten des Berichts).
    Fit,
    /// Passt nicht (genaue Antwort von fit).
    DoesNotFit,
    Unavailable(Unavailable),
}

/// Aus dem Bericht die Antwort machen.
pub fn outcome_of(r: &Report) -> Outcome {
    match &r.failure {
        None => Outcome::Fit,
        Some(Failure::DoesNotFit) => Outcome::DoesNotFit,
        Some(Failure::LoadError) => Outcome::Unavailable(Unavailable::ModelUnreadable),
        Some(Failure::Timeout) => Outcome::Unavailable(Unavailable::Timeout),
        Some(Failure::Crash) => Outcome::Unavailable(Unavailable::Crashed { code: String::new(), remembered: false }),
        Some(Failure::Bug(t)) => Outcome::Unavailable(Unavailable::Internal(t.clone())),
        Some(Failure::Other(c)) => Outcome::Unavailable(Unavailable::Failed(*c)),
    }
}

/// Zweiter Aufruf mit `-ngl auto`, wenn eine Grafikkarte da ist und das Modell mit 0 Schichten läuft.
#[derive(Clone, Debug, PartialEq)]
pub struct GpuSuggestion {
    pub outcome: Outcome,
    pub report: Report,
    /// Die vorgeschlagene Zahl der GPU-Schichten (`None`, wenn nicht ableitbar).
    pub layers: Option<u32>,
}

/// Ergebnis einer Berechnung (zwischengespeichert).
#[derive(Clone, Debug, PartialEq)]
pub struct FitResult {
    pub outcome: Outcome,
    pub report: Report,
    /// Größe des Projektors in MiB (Paneldeck addiert sie selbst).
    pub projector_mib: u64,
    /// Rechnet das Ergebnis mit Grafikkarte (läuft nach 60 s ab und wenn ein Server startet/endet)?
    pub uses_gpu: bool,
    pub gpu: Option<GpuSuggestion>,
}

impl FitResult {
    pub fn exact(&self) -> bool {
        matches!(self.outcome, Outcome::Fit | Outcome::DoesNotFit)
    }

    pub fn unavailable(&self) -> Option<&Unavailable> {
        match &self.outcome {
            Outcome::Unavailable(u) => Some(u),
            _ => None,
        }
    }

    pub fn unavailable_result(u: Unavailable) -> FitResult {
        FitResult { outcome: Outcome::Unavailable(u), report: Report::default(), projector_mib: 0, uses_gpu: false, gpu: None }
    }

    /// Zeilen der Tabelle: nach dem Anpassen, bei „passt nicht“ der Stand vor dem Anpassen.
    pub fn rows(&self) -> &[Row] {
        if self.outcome == Outcome::Fit && !self.report.after.is_empty() { &self.report.after } else { &self.report.before }
    }

    /// Bedarf in MiB: (Grafikspeicher, Arbeitsspeicher), mit Projektor (auf der ersten Karte, sonst im Arbeitsspeicher).
    pub fn need_mib(&self, gpu_used: bool) -> (u64, u64) {
        let rows = self.rows();
        let gpu: u64 = rows.iter().filter(|r| !r.is_host()).map(|r| r.used).sum();
        let ram: u64 = rows.iter().filter(|r| r.is_host()).map(|r| r.used).sum();
        if gpu_used && rows.iter().any(|r| !r.is_host()) { (gpu + self.projector_mib, ram) } else { (gpu, ram + self.projector_mib) }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Urteil

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Verdict {
    /// Passt.
    Ok,
    /// Passt, aber knapp (Arbeitsspeicher reicht nicht frei, oder weniger als der Sicherheitsabstand bleibt).
    Tight,
    /// Passt nicht.
    No,
}

impl Verdict {
    pub fn code(self) -> &'static str {
        match self {
            Verdict::Ok => "ok",
            Verdict::Tight => "tight",
            Verdict::No => "no",
        }
    }

    pub fn label(self, lang: Lang) -> &'static str {
        match self {
            Verdict::Ok => lang.t("passt", "fits"),
            Verdict::Tight => lang.t("knapp", "tight"),
            Verdict::No => lang.t("passt nicht", "does not fit"),
        }
    }
}

/// Freier Speicher jetzt (MiB).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FreeNow {
    pub ram_free_mib: Option<u64>,
    pub ram_total_mib: Option<u64>,
    /// Anteil, den das Modell selbst gerade belegt (läuft es, ist dieser Teil des freien Speichers schon seiner).
    pub own_ram_mib: u64,
    pub own_vram_mib: u64,
}

fn rank(a: Verdict, b: Verdict) -> Verdict {
    a.max(b)
}

/// Urteil über ein genaues Ergebnis. Grün: passt und je Gerät Bedarf + Abstand ≤ frei. Gelb: passt, aber der Bedarf an
/// Arbeitsspeicher übersteigt den freien (Windows würde auslagern) oder es bleibt weniger als der Abstand. Rot: fit
/// meldet „passt nicht“ oder der Bedarf übersteigt den gesamten Speicher. `None`, wenn nichts Genaues gerechnet ist.
pub fn verdict(res: &FitResult, now: &FreeNow, margin_mib: u64) -> Option<Verdict> {
    match &res.outcome {
        Outcome::Unavailable(_) => None,
        Outcome::DoesNotFit => Some(Verdict::No),
        Outcome::Fit => Some(verdict_rows(res.rows(), res.projector_mib, res.uses_gpu, res.report.host_total_mib, now, margin_mib)),
    }
}

fn verdict_rows(rows: &[Row], projector_mib: u64, uses_gpu: bool, host_total: Option<u64>, now: &FreeNow, margin: u64) -> Verdict {
    let mut v = Verdict::Ok;
    let first_dev = rows.iter().position(|r| !r.is_host());
    for (i, r) in rows.iter().enumerate() {
        let mut need = r.used;
        let gets_projector = if first_dev.is_some() && uses_gpu { first_dev == Some(i) } else { r.is_host() };
        if gets_projector {
            need += projector_mib;
        }
        if r.is_host() {
            let total = host_total.or(now.ram_total_mib);
            let free = now.ram_free_mib.map(|f| f + now.own_ram_mib);
            if total.is_some_and(|t| need > t) {
                v = rank(v, Verdict::No);
            } else if free.is_some_and(|f| need > f || f - need < margin) {
                v = rank(v, Verdict::Tight);
            }
        } else {
            let free = r.free.map(|f| f + now.own_vram_mib);
            if r.total.is_some_and(|t| need > t) {
                v = rank(v, Verdict::No);
            } else if free.is_some_and(|f| need > f || f - need < margin) {
                v = rank(v, Verdict::Tight);
            }
        }
    }
    v
}

/// Gleiche Schwellen für die grobe Schätzung (grau, ≈).
pub fn verdict_approx(need: &memory::Need, free: &memory::Free, total_ram: Option<u64>, margin_mib: u64) -> Verdict {
    let mut v = Verdict::Ok;
    let margin = margin_mib * MIB;
    if total_ram.is_some_and(|t| need.ram > t) {
        v = Verdict::No;
    } else if free.ram.is_some_and(|f| need.ram > f || f - need.ram < margin) {
        v = Verdict::Tight;
    }
    if need.vram > 0 {
        if let Some(f) = free.vram {
            if need.vram > f {
                v = rank(v, Verdict::No);
            } else if f - need.vram < margin {
                v = rank(v, Verdict::Tight);
            }
        }
    }
    v
}

// ---------------------------------------------------------------------------------------------------------------
// Empfehlung

/// Werte, die fit berechnen durfte (nur die kann „Empfehlung übernehmen“ schreiben).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Recommendation {
    pub gpu_layers: Option<u32>,
    pub n_cpu_moe: Option<MoeCpu>,
    pub context: Option<u32>,
    /// Nur zur Anzeige (`-ts`, nicht übersetzbare `-ot`-Antwort).
    pub tensor_split: Option<String>,
    pub override_hint: Option<String>,
}

impl Recommendation {
    /// Gibt es etwas zu übernehmen?
    pub fn applicable(&self) -> bool {
        self.gpu_layers.is_some() || self.n_cpu_moe.is_some() || self.context.is_some()
    }

    /// Schreibt die Werte in die Felder des Modells (nur die berechneten).
    pub fn apply(&self, o: &mut LlamaOpts) {
        if let Some(n) = self.gpu_layers {
            o.gpu_layers = GpuLayers::N(n);
        }
        if let Some(m) = self.n_cpu_moe {
            o.n_cpu_moe = Some(m);
        }
    }
}

/// `-ot blk\.0\.ffn_(up|down|gate)_(ch|)exps=CPU,blk\.1…` → Zahl der Schichten, nur wenn es genau die Form
/// `blk.0 … blk.N-1` hat (alle auf CPU, lückenlos von 0); sonst `None` (nur als Hinweis anzeigen).
pub fn n_cpu_moe_from_ot(ot: &str) -> Option<u32> {
    let mut n = 0u32;
    for part in ot.split(',') {
        let (pat, buft) = part.rsplit_once('=')?;
        if buft.trim() != "CPU" {
            return None;
        }
        let pat = pat.trim().strip_prefix("blk")?;
        let pat = pat.strip_prefix("\\.").or_else(|| pat.strip_prefix('.'))?;
        let digits: String = pat.chars().take_while(char::is_ascii_digit).collect();
        let rest = &pat[digits.len()..];
        let rest = rest.strip_prefix("\\.").or_else(|| rest.strip_prefix('.'))?;
        if rest != "ffn_(up|down|gate)_(ch|)exps" || digits.parse::<u32>().ok()? != n {
            return None;
        }
        n += 1;
    }
    (n > 0).then_some(n)
}

/// Auf ein Vielfaches von `1024 × np` abrunden (mindestens ein Vielfaches).
pub fn round_ctx(ctx: u32, np: u32) -> u32 {
    let step = 1024 * np.max(1);
    (ctx / step) * step
}

/// Empfehlung aus einem Ergebnis. Nur Werte, die fit berechnen durfte: `-ngl` bei `auto`, `-ncmoe` ohne eigene Angabe
/// (bei MoE-Modellen, nur übersetzbare Antworten), `-c` nur ohne festen Kontext.
pub fn recommend(input: &FitInput, res: &FitResult, info: Option<&GgufInfo>) -> Recommendation {
    let mut r = Recommendation::default();
    if res.outcome != Outcome::Fit {
        return r;
    }
    let Some(f) = &res.report.fitted else { return r };
    if input.gpu_fit() {
        r.gpu_layers = f.ngl.filter(|n| *n >= 0).map(|n| n.min(9999) as u32);
    }
    r.tensor_split = f.ts.clone();
    if input.n_cpu_moe.is_none() {
        if let Some(ot) = &f.ot {
            if info.is_some_and(GgufInfo::is_moe) {
                match n_cpu_moe_from_ot(ot) {
                    Some(n) => r.n_cpu_moe = Some(MoeCpu::N(n)),
                    None => r.override_hint = Some(ot.clone()),
                }
            } else {
                r.override_hint = Some(ot.clone());
            }
        }
    }
    if input.ctx.is_none() {
        r.context = f.ctx.map(|c| round_ctx(c, input.parallel)).filter(|c| *c > 0);
    }
    r
}

/// So viele Plätze zu je 64K passen (`min(geplant, Kontext ÷ 65536)`), `None` ohne genaues Ergebnis.
pub fn slots_possible(res: &FitResult, planned: u32) -> Option<u32> {
    if res.outcome != Outcome::Fit {
        return None;
    }
    let c = res.report.fitted.as_ref()?.ctx?;
    Some((c / BIG_CTX).min(planned))
}

// ---------------------------------------------------------------------------------------------------------------
// MCP

/// Zusammenfassung für `list_models.fit`. Felder: `quality` (`exact`, `approx`, `unavailable`, `pending`), `verdict`
/// (`ok`, `tight`, `no`; `null`, wenn nichts gerechnet ist), `need_mb` (`gpu`, `ram` in MiB), `recommended`
/// (`gpu_layers`, `n_cpu_moe`, `context`; `null`, wo fit nichts berechnen durfte). Nie Gerätenamen oder Pfade.
#[derive(Clone, Debug, PartialEq)]
pub struct Summary {
    pub quality: &'static str,
    pub verdict: Option<Verdict>,
    pub need_gpu_mib: Option<u64>,
    pub need_ram_mib: Option<u64>,
    pub recommended: Recommendation,
    /// Kennzeichen, warum es nur ≈ gibt (`missing`, `crashed` …).
    pub reason: Option<&'static str>,
}

impl Summary {
    pub fn pending() -> Summary {
        Summary { quality: "pending", verdict: None, need_gpu_mib: None, need_ram_mib: None, recommended: Recommendation::default(), reason: None }
    }

    pub fn unavailable() -> Summary {
        Summary { quality: "unavailable", ..Summary::pending() }
    }

    pub fn approx(verdict: Option<Verdict>, need: &memory::Need, reason: Option<&'static str>) -> Summary {
        Summary { quality: "approx", verdict, need_gpu_mib: Some(need.vram / MIB), need_ram_mib: Some(need.ram / MIB), recommended: Recommendation::default(), reason }
    }

    pub fn exact(res: &FitResult, verdict: Option<Verdict>, rec: Recommendation) -> Summary {
        let (g, r) = res.need_mib(res.uses_gpu);
        Summary { quality: "exact", verdict, need_gpu_mib: Some(g), need_ram_mib: Some(r), recommended: rec, reason: None }
    }

    pub fn json(&self) -> Value {
        let layers = self.recommended.gpu_layers;
        let moe = self.recommended.n_cpu_moe.map(|m| match m {
            MoeCpu::N(n) => json!(n),
            MoeCpu::All => json!("all"),
        });
        let mut v = json!({
            "quality": self.quality,
            "verdict": self.verdict.map(Verdict::code),
            "need_mb": if self.need_gpu_mib.is_some() || self.need_ram_mib.is_some() { json!({"gpu": self.need_gpu_mib, "ram": self.need_ram_mib}) } else { Value::Null },
            "recommended": json!({"gpu_layers": layers, "n_cpu_moe": moe, "context": self.recommended.context}),
        });
        if let (Some(r), Some(o)) = (self.reason, v.as_object_mut()) {
            o.insert("reason".into(), json!(r));
        }
        v
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Anzeige

/// „Memory: fits · GPU 9.8 of 15.2 GB free · RAM 14.2 of 96 GB free“ (ohne Verdict-Wort).
pub fn memory_line(res: Option<&FitResult>, need: (u64, u64), now: &FreeNow, gpu_free_mib: Option<u64>, lang: Lang) -> String {
    let gb = |mib: u64| memory::gb(mib * MIB, lang);
    let mut parts: Vec<String> = Vec::new();
    let _ = res;
    if need.0 > 0 {
        parts.push(match (lang, gpu_free_mib) {
            (Lang::De, Some(f)) => format!("GPU {} von {} frei", gb(need.0), gb(f)),
            (Lang::En, Some(f)) => format!("GPU {} of {} free", gb(need.0), gb(f)),
            (_, None) => format!("GPU {}", gb(need.0)),
        });
    }
    parts.push(match (lang, now.ram_free_mib) {
        (Lang::De, Some(f)) => format!("RAM {} von {} frei", gb(need.1), gb(f)),
        (Lang::En, Some(f)) => format!("RAM {} of {} free", gb(need.1), gb(f)),
        (_, None) => format!("RAM {}", gb(need.1)),
    });
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/llm/llamacpp/testdata").join(name)).unwrap()
    }

    fn ok0() -> ExitInfo {
        ExitInfo { code: Some(0), ..Default::default() }
    }

    fn input() -> FitInput {
        let mut o = LlamaOpts::with_file(r"D:\m\model.gguf");
        o.gpu_layers = GpuLayers::Auto;
        FitInput::from_opts(&o, 32768, 1024, false)
    }

    #[test]
    fn arguments_are_a_fixed_allowlist_and_never_server_options() {
        let a = input().args();
        let s = a.join(" ");
        for want in ["-m D:\\m\\model.gguf", "-c 32768", "-np 1", "-fa off", "-ngl auto", "-fit on", "-fitt 1024", "--log-jsonl", "-lv 4", "--offline", "--log-colors off"] {
            assert!(s.contains(want), "{want} fehlt in {s}");
        }
        for x in &a {
            assert!(!NEVER.contains(&x.as_str()) && !super::super::opts::FORBIDDEN.contains(&x.as_str()), "verbotene Option {x}");
        }
        // alle Felder: nur Optionen der Liste
        let o = LlamaOpts {
            mmproj: r"D:\m\mmproj.gguf".into(),
            parallel: Some(2),
            flash_attn: FlashAttn::On,
            cache_type_k: Some("q8_0".into()),
            cache_type_v: Some("q4_0".into()),
            no_kv_offload: true,
            batch: Some(1024),
            ubatch: Some(256),
            n_cpu_moe: Some(MoeCpu::N(12)),
            jinja: true,
            host_all: true,
            api_key: "BLOB".into(),
            alias: "x".into(),
            threads: Some(4),
            ..LlamaOpts::with_file(r"D:\m\model.gguf")
        };
        let a = FitInput::from_opts(&o, 8192, 2048, true).args();
        let s = a.join(" ");
        for want in ["-np 2", "-fa on", "-ctk q8_0", "-ctv q4_0", "-nkvo", "-b 1024", "-ub 256", "-ngl 0", "-ncmoe 12", "-dev none", "-fitt 2048"] {
            assert!(s.contains(want), "{want} fehlt in {s}");
        }
        for not in ["--mmproj", "--jinja", "--host", "BLOB", "-a ", "-t "] {
            assert!(!s.contains(not), "{not} in {s}");
        }
        let all = FitInput::from_opts(&LlamaOpts { n_cpu_moe: Some(MoeCpu::All), ..LlamaOpts::with_file("m.gguf") }, 4096, 1024, false).args();
        assert!(all.contains(&"-cmoe".to_string()) && !all.contains(&"-ncmoe".to_string()));
        // Rand: der Abstand bleibt in 256–16384
        assert!(FitInput::from_opts(&o, 4096, 1, false).args().join(" ").contains("-fitt 256"));
        assert!(FitInput::from_opts(&o, 4096, 999_999, false).args().join(" ").contains("-fitt 16384"));
        // Platz-Planung: ohne -c, mit -fitc 65536 und geplantem -np
        let a = input().for_slots(3).args().join(" ");
        assert!(!a.contains("-c 32768") && a.contains("-fitc 65536") && a.contains("-np 3"), "{a}");
        assert!(input().with_ctx(131072).args().join(" ").contains("-c 131072"));
    }

    #[test]
    fn real_output_of_a_successful_cpu_call_is_read() {
        let r = parse(&fixture("fit-cpu-ok.jsonl"), "", &ok0());
        assert_eq!(r.failure, None);
        assert_eq!(r.fitted, Some(Fitted { ctx: Some(4096), ngl: Some(-1), ts: None, ot: None }));
        assert_eq!(r.before.len(), 1);
        assert!(r.before[0].is_host());
        assert_eq!((r.before[0].used, r.before[0].model, r.before[0].context, r.before[0].compute), (31, 5, 20, 5));
        assert_eq!(r.host_total_mib, Some(130_992));
        assert_eq!(r.before, r.after, "ohne Änderung ein Zustand");
        assert_eq!(outcome_of(&r), Outcome::Fit);
    }

    #[test]
    fn real_output_with_a_reduced_context_has_before_and_after() {
        let r = parse(&fixture("fit-cpu-reduced.jsonl"), "", &ok0());
        assert_eq!(r.fitted.as_ref().and_then(|f| f.ctx), Some(1792));
        assert_eq!(r.before[0].used, 31);
        assert_eq!(r.after[0].used, 10);
        assert_eq!((r.after[0].model, r.after[0].context, r.after[0].compute), (5, 2, 1));
        // Bei „passt“ zeigt die Tabelle den Stand nach dem Anpassen.
        let res = FitResult { outcome: Outcome::Fit, report: r, projector_mib: 0, uses_gpu: false, gpu: None };
        assert_eq!(res.rows()[0].used, 10);
        assert_eq!(res.need_mib(false), (0, 10));
    }

    #[test]
    fn real_output_of_a_call_that_does_not_fit() {
        let r = parse(&fixture("fit-cpu-nofit.jsonl"), "", &ExitInfo { code: Some(1), ..Default::default() });
        assert_eq!(r.failure, Some(Failure::DoesNotFit));
        assert_eq!(r.fitted, None);
        assert_eq!(r.reason.as_deref(), Some("was unable to fit model into system memory by reducing context, abort"));
        assert_eq!(outcome_of(&r), Outcome::DoesNotFit);
        let res = FitResult { outcome: outcome_of(&r), report: r, projector_mib: 0, uses_gpu: false, gpu: None };
        assert_eq!(verdict(&res, &FreeNow::default(), 1024), Some(Verdict::No), "genaue Antwort: rot");
        assert_eq!(res.rows()[0].used, 31, "bei „passt nicht“ der Stand vor dem Anpassen");
    }

    #[test]
    fn real_load_error_and_invalid_argument_are_told_apart() {
        let r = parse(&fixture("fit-load-error.jsonl"), "", &ExitInfo { code: Some(1), ..Default::default() });
        assert_eq!(r.failure, Some(Failure::LoadError));
        assert_eq!(outcome_of(&r), Outcome::Unavailable(Unavailable::ModelUnreadable));
        let r = parse("", &fixture("fit-invalid-arg.txt"), &ExitInfo { code: Some(1), ..Default::default() });
        assert!(matches!(&r.failure, Some(Failure::Bug(t)) if t.contains("--jinja")), "{:?}", r.failure);
        assert!(matches!(outcome_of(&r), Outcome::Unavailable(Unavailable::Internal(_))), "nie als Speicherproblem");
        // Zeitlimit, Absturz, anderer Fehler
        assert_eq!(parse("", "", &ExitInfo { timed_out: true, ..Default::default() }).failure, Some(Failure::Timeout));
        assert_eq!(parse("", "", &ExitInfo { code: Some(7), ..Default::default() }).failure, Some(Failure::Other(Some(7))));
    }

    #[test]
    fn crashes_count_per_platform_only_access_violation_and_illegal_instruction() {
        // Windows: nur 0xC0000005 und 0xC000001D (als negative Zahl gemeldet)
        assert!(is_crash_windows(Some(0xC000_0005u32 as i32 as i64)) && is_crash_windows(Some(0xC000_001Du32 as i32 as i64)));
        assert!(is_crash_windows(Some(0xC000_0005)), "auch als vorzeichenlose Zahl");
        assert!(!is_crash_windows(Some(0xC000_0409u32 as i32 as i64)), "Abbruch bei Ladefehler zählt nicht");
        assert!(!is_crash_windows(Some(1)) && !is_crash_windows(Some(0)) && !is_crash_windows(None));
        // Linux/macOS: SIGSEGV (11) und SIGILL (4)
        assert!(is_crash_unix(Some(11)) && is_crash_unix(Some(4)));
        assert!(!is_crash_unix(Some(6)) && !is_crash_unix(Some(9)) && !is_crash_unix(None));
        let e = if cfg!(windows) { ExitInfo { code: Some(0xC000_0005u32 as i32 as i64), ..Default::default() } } else { ExitInfo { signal: Some(11), ..Default::default() } };
        assert!(e.is_crash());
        assert_eq!(parse("", "", &e).failure, Some(Failure::Crash));
        assert!(!ExitInfo { code: Some(1), ..Default::default() }.is_crash());
        assert_eq!(ExitInfo { signal: Some(11), ..Default::default() }.text(), "SIGSEGV");
        assert_eq!(ExitInfo { signal: Some(4), ..Default::default() }.text(), "SIGILL");
    }

    /// Synthetisch (der Entwicklungsrechner konnte Vulkan nicht messen): Zeilen mit Grafikkarte.
    fn gpu_report() -> Report {
        let out = concat!(
            "{\"type\":\"log\",\"level\":\"info\",\"msg\":\"common_params_fit_impl: projected to use 20000 MiB of host memory vs. 98304 MiB of total host memory\\n\"}\n",
            "{\"type\":\"fit_memory_breakdown\",\"data\":{\"unit\":\"MiB\",\"rows\":[{\"kind\":\"device\",\"name\":\"Vulkan0 (Fake GPU)\",\"total\":16211,\"free\":15229,\"self\":2000,\"model\":1500,\"context\":300,\"compute\":200},{\"kind\":\"host\",\"name\":\"Host\",\"self\":20000,\"model\":19000,\"context\":500,\"compute\":500}]}}\n",
            "{\"type\":\"fit_memory_breakdown\",\"data\":{\"unit\":\"MiB\",\"rows\":[{\"kind\":\"device\",\"name\":\"Vulkan0 (Fake GPU)\",\"total\":16211,\"free\":15229,\"self\":9800,\"model\":8800,\"context\":600,\"compute\":400},{\"kind\":\"host\",\"name\":\"Host\",\"self\":12000,\"model\":11500,\"context\":300,\"compute\":200}]}}\n",
            "-c 32768 -ngl 36 -ts 8,4 -ot blk\\.0\\.ffn_(up|down|gate)_(ch|)exps=CPU,blk\\.1\\.ffn_(up|down|gate)_(ch|)exps=CPU,blk\\.2\\.ffn_(up|down|gate)_(ch|)exps=CPU\n",
        );
        parse(out, "", &ok0())
    }

    #[test]
    fn gpu_rows_and_the_fitted_arguments_of_a_synthetic_gpu_call() {
        let r = gpu_report();
        assert_eq!(r.after.len(), 2);
        let d = r.after.iter().find(|x| !x.is_host()).unwrap();
        assert_eq!((d.total, d.free, d.used, d.model, d.context, d.compute), (Some(16211), Some(15229), 9800, 8800, 600, 400));
        assert_eq!(r.before.iter().find(|x| !x.is_host()).unwrap().used, 2000);
        let f = r.fitted.clone().unwrap();
        assert_eq!((f.ctx, f.ngl, f.ts.as_deref()), (Some(32768), Some(36), Some("8,4")));
        assert!(f.ot.as_deref().unwrap().starts_with("blk\\.0\\."));
        assert_eq!(r.host_total_mib, Some(98_304));
        let res = FitResult { outcome: Outcome::Fit, report: r, projector_mib: 0, uses_gpu: true, gpu: None };
        assert_eq!(res.need_mib(true), (9800, 12000));
        // Urteil: genug frei = grün
        let now = FreeNow { ram_free_mib: Some(60_000), ram_total_mib: Some(98_304), ..Default::default() };
        assert_eq!(verdict(&res, &now, 1024), Some(Verdict::Ok));
        // GPU: 15229 frei – 9800 = 5429 ≥ 1024. Mit Abstand 16384 bleibt zu wenig: gelb
        assert_eq!(verdict(&res, &now, 16384), Some(Verdict::Tight));
        // Arbeitsspeicher: Bedarf 12000 > frei 8000 (Windows würde auslagern): gelb
        let low = FreeNow { ram_free_mib: Some(8000), ..now };
        assert_eq!(verdict(&res, &low, 1024), Some(Verdict::Tight));
        // … läuft das Modell selbst, zählt sein Anteil zum freien Speicher
        let own = FreeNow { own_ram_mib: 12_000, ..low };
        assert_eq!(verdict(&res, &own, 1024), Some(Verdict::Ok));
        // Bedarf über dem gesamten Speicher: rot
        let tiny = FreeNow { ram_free_mib: Some(100), ram_total_mib: Some(4000), ..now };
        assert_eq!(verdict(&FitResult { report: Report { host_total_mib: None, ..res.report.clone() }, ..res.clone() }, &tiny, 1024), Some(Verdict::No));
        // Projektor: auf die erste Karte
        let p = FitResult { projector_mib: 1000, ..res.clone() };
        assert_eq!(p.need_mib(true), (10800, 12000));
        assert_eq!(p.need_mib(false), (9800, 13000));
    }

    #[test]
    fn the_moe_pattern_is_translated_only_in_the_exact_form() {
        let p = |n: u32| (0..n).map(|i| format!("blk\\.{i}\\.ffn_(up|down|gate)_(ch|)exps=CPU")).collect::<Vec<_>>().join(",");
        assert_eq!(n_cpu_moe_from_ot(&p(1)), Some(1));
        assert_eq!(n_cpu_moe_from_ot(&p(24)), Some(24));
        assert_eq!(n_cpu_moe_from_ot(&p(3).replace("\\.", ".")), Some(3), "auch ohne Maskierung");
        // Lücke, falscher Anfang, anderer Puffer, fremdes Muster: nicht übersetzbar
        assert_eq!(n_cpu_moe_from_ot("blk\\.1\\.ffn_(up|down|gate)_(ch|)exps=CPU"), None);
        assert_eq!(n_cpu_moe_from_ot(&format!("{},blk\\.5\\.ffn_(up|down|gate)_(ch|)exps=CPU", p(2))), None);
        assert_eq!(n_cpu_moe_from_ot(&p(2).replace("=CPU", "=CUDA0")), None);
        assert_eq!(n_cpu_moe_from_ot("ffn_.*_exps=CPU"), None);
        assert_eq!(n_cpu_moe_from_ot("blk\\.0\\.attn_q=CPU"), None);
        assert_eq!(n_cpu_moe_from_ot(""), None);
    }

    #[test]
    fn only_fields_fit_was_allowed_to_calculate_are_recommended() {
        let info = GgufInfo { expert_count: Some(128), arch: "qwen3moe".into(), ..Default::default() };
        let ot: String = (0..3).map(|i| format!("blk\\.{i}\\.ffn_(up|down|gate)_(ch|)exps=CPU")).collect::<Vec<_>>().join(",");
        let res = FitResult { outcome: Outcome::Fit, report: gpu_report(), projector_mib: 0, uses_gpu: true, gpu: None };
        let mut res = res;
        res.report.fitted.as_mut().unwrap().ot = Some(ot);
        // -ngl auto, -ncmoe leer, Kontext fest: -ngl und -ncmoe, kein Kontext
        let r = recommend(&input(), &res, Some(&info));
        assert_eq!((r.gpu_layers, r.n_cpu_moe, r.context), (Some(36), Some(MoeCpu::N(3)), None));
        assert_eq!(r.tensor_split.as_deref(), Some("8,4"), "-ts nur zur Anzeige");
        assert!(r.applicable());
        // feste Schichtzahl und eigenes -ncmoe bleiben
        let mut o = LlamaOpts::with_file("m.gguf");
        o.gpu_layers = GpuLayers::N(10);
        o.n_cpu_moe = Some(MoeCpu::N(5));
        let r = recommend(&FitInput::from_opts(&o, 32768, 1024, false), &res, Some(&info));
        assert_eq!((r.gpu_layers, r.n_cpu_moe), (None, None));
        // dichtes Modell: -ot nur als Hinweis
        let r = recommend(&input(), &res, Some(&GgufInfo::default()));
        assert_eq!((r.n_cpu_moe, r.override_hint.is_some()), (None, true));
        // nicht übersetzbare Antwort: Hinweis, nichts anzuwenden
        let mut odd = res.clone();
        odd.report.fitted.as_mut().unwrap().ot = Some("ffn_.*=CPU".into());
        let r = recommend(&input(), &odd, Some(&info));
        assert_eq!((r.n_cpu_moe, r.override_hint.as_deref()), (None, Some("ffn_.*=CPU")));
        // Platz-Planung: Kontext gerundet auf 1024 × np
        let mut slots = res.clone();
        slots.report.fitted.as_mut().unwrap().ctx = Some(200_000);
        let r = recommend(&input().for_slots(3), &slots, Some(&info));
        assert_eq!(r.context, Some(199_680), "Vielfaches von 3072");
        assert_eq!(slots_possible(&slots, 3), Some(3));
        assert_eq!(slots_possible(&slots, 2), Some(2));
        slots.report.fitted.as_mut().unwrap().ctx = Some(100_000);
        assert_eq!(slots_possible(&slots, 3), Some(1));
        // „passt nicht“: keine Empfehlung
        let no = FitResult { outcome: Outcome::DoesNotFit, ..res };
        assert_eq!(recommend(&input(), &no, Some(&info)), Recommendation::default());
        // Übernehmen schreibt nur die berechneten Felder
        let mut o = LlamaOpts::with_file("m.gguf");
        o.gpu_layers = GpuLayers::Auto;
        Recommendation { gpu_layers: Some(36), n_cpu_moe: Some(MoeCpu::N(3)), ..Default::default() }.apply(&mut o);
        assert_eq!((o.gpu_layers, o.n_cpu_moe), (GpuLayers::N(36), Some(MoeCpu::N(3))));
        assert_eq!(round_ctx(65_535, 1), 64_512);
    }

    #[test]
    fn the_rough_estimate_uses_the_same_thresholds() {
        let g = 1u64 << 30;
        let need = memory::Need { ram: 4 * g, vram: 0 };
        assert_eq!(verdict_approx(&need, &memory::Free { ram: Some(16 * g), vram: None }, Some(32 * g), 1024), Verdict::Ok);
        assert_eq!(verdict_approx(&need, &memory::Free { ram: Some(4 * g + 100), vram: None }, Some(32 * g), 1024), Verdict::Tight, "weniger als der Abstand bleibt");
        assert_eq!(verdict_approx(&need, &memory::Free { ram: Some(2 * g), vram: None }, Some(32 * g), 1024), Verdict::Tight, "mehr als frei, weniger als gesamt");
        assert_eq!(verdict_approx(&need, &memory::Free { ram: Some(2 * g), vram: None }, Some(3 * g), 1024), Verdict::No, "mehr als der gesamte Speicher");
        assert_eq!(verdict_approx(&memory::Need { ram: g, vram: 20 * g }, &memory::Free { ram: Some(16 * g), vram: Some(8 * g) }, None, 1024), Verdict::No);
        assert_eq!(verdict_approx(&need, &memory::Free::default(), None, 1024), Verdict::Ok, "unbekannt: keine Warnung");
    }

    #[test]
    fn mcp_summary_has_stable_fields_and_no_device_names() {
        let res = FitResult { outcome: Outcome::Fit, report: gpu_report(), projector_mib: 0, uses_gpu: true, gpu: None };
        let rec = Recommendation { gpu_layers: Some(36), n_cpu_moe: Some(MoeCpu::All), context: None, ..Default::default() };
        let v = Summary::exact(&res, Some(Verdict::Tight), rec).json();
        assert_eq!(v["quality"], "exact");
        assert_eq!(v["verdict"], "tight");
        assert_eq!((v["need_mb"]["gpu"].as_u64(), v["need_mb"]["ram"].as_u64()), (Some(9800), Some(12000)));
        assert_eq!((v["recommended"]["gpu_layers"].as_u64(), v["recommended"]["n_cpu_moe"].as_str(), v["recommended"]["context"].is_null()), (Some(36), Some("all"), true));
        assert!(!v.to_string().contains("Vulkan") && !v.to_string().contains("Fake GPU"));
        let p = Summary::pending().json();
        assert_eq!((p["quality"].as_str(), p["verdict"].is_null(), p["need_mb"].is_null()), (Some("pending"), true, true));
        let a = Summary::approx(Some(Verdict::Ok), &memory::Need { ram: 5 << 30, vram: 0 }, Some("missing")).json();
        assert_eq!((a["quality"].as_str(), a["need_mb"]["ram"].as_u64(), a["reason"].as_str()), (Some("approx"), Some(5120), Some("missing")));
        assert_eq!(Summary::unavailable().json()["quality"], "unavailable");
    }

    #[test]
    fn texts_exist_in_both_languages() {
        for u in [Unavailable::Missing, Unavailable::TooOld(vec!["--fit-print".into()]), Unavailable::Timeout, Unavailable::Crashed { code: "SIGSEGV".into(), remembered: true }, Unavailable::Crashed { code: "SIGSEGV".into(), remembered: false }, Unavailable::ModelUnreadable, Unavailable::Internal("x".into()), Unavailable::Failed(Some(2)), Unavailable::NoProgram] {
            let (de, en) = (u.text(Lang::De), u.text(Lang::En));
            assert!(de.starts_with("Genaue Berechnung nicht möglich (") && en.starts_with("Exact calculation not possible ("), "{de} / {en}");
            assert_ne!(de, en);
            assert!(!u.code().is_empty());
        }
        for v in [Verdict::Ok, Verdict::Tight, Verdict::No] {
            assert_ne!(v.label(Lang::De), v.label(Lang::En));
        }
    }

    #[test]
    fn the_pinned_help_lists_the_flags_paneldeck_needs() {
        let f = super::super::opts::parse_help(&fixture("fit-params-help-b12835.txt"));
        assert!(missing_flags(&f).is_empty(), "{:?}", missing_flags(&f));
        for k in ["-m", "-c", "-np", "-fa", "-ctk", "-ctv", "-nkvo", "-b", "-ub", "-ngl", "-ncmoe", "-cmoe", "-dev", "-fitt", "-fitc", "-fit", "--offline", "--log-colors", "-lv"] {
            assert!(f.has(k), "{k} fehlt in der Hilfe von llama-fit-params");
        }
        let old = super::super::opts::parse_help("-m, --model F  x\n-c, --ctx-size N  x\n");
        assert_eq!(missing_flags(&old).len(), 4);
    }
}
