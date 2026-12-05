//! Einstellungen → Modelle → Server & Modelle für llama.cpp (#404): Programm, Modellordner (Suche mit Vorschlägen),
//! Grenzen, CUDA-Ordner und je Modell alle festen Felder für `llama-server` – jedes mit „?“, das erklärt, was es
//! ändert. Es gibt kein freies Argumentfeld. Freie Funktionen über den Einstellungsdaten (headless testbar).

use crate::llm::config::{self, LlmModel, LlmServer};
use crate::llm::llamacpp::{self as lc, gguf, manager as lm, memory, opts, program, scan};
use crate::llm::llamacpp::opts::{Backend, FlashAttn, GpuLayers, LlamaOpts};
use crate::llm::{ModelInfo, ServerKind};
use crate::state::Lang;
use crate::style::{self, S1, S2};
use eframe::egui::{self, Color32, RichText, Ui};
use std::collections::{HashMap, HashSet};
use std::time::Instant;

fn warn_col() -> Color32 {
    style::ui().warning
}

fn err_col() -> Color32 {
    style::ui().error
}

/// Zustand der llama.cpp-Teile des Reiters (nicht gespeichert).
#[derive(Default)]
pub(super) struct LlamaSettingsUi {
    /// Suche je Server.
    pub scans: HashMap<String, scan::Scanner>,
    /// Letztes Bild, in dem die Seite gezeichnet wurde (neu geöffnet = suchen).
    pub last_pass: Option<u64>,
    /// Offene Hilfetexte („?“).
    pub help: HashSet<String>,
    /// Wartet auf Bestätigung: „Im Netz erreichbar (0.0.0.0)“ für (Server, Modell).
    pub confirm_host: Option<(String, String)>,
    /// Eingegebene API-Schlüssel je (Server, Modell) (Klartext nur im Speicher).
    pub key_input: HashMap<(String, String), String>,
    pub key_msg: Option<String>,
    /// Programm im PATH bzw. Komponente (zwischengespeichert, alle 10 s neu).
    pub found: Option<(Instant, Option<std::path::PathBuf>, program::Installed)>,
    /// Zuletzt gesehener Stand von „llama.cpp installieren“ (`update::llama::Job::finished`): danach neu suchen.
    pub install_seen: u64,
    /// Bild-Projektoren neben einer Modelldatei (Ordner nicht in jedem Bild lesen; alle 5 s neu).
    pub projectors: HashMap<String, (Instant, Vec<std::path::PathBuf>)>,
    /// Speicher-Vorschau (#409): Entprellen je (Server, Modell) und „Neu berechnen“-Wünsche.
    pub fit_tracks: HashMap<(String, String), super::llama_fit_ui::Track>,
    pub fit_force: HashSet<(String, String)>,
    /// „Alle Optionen …“ aus Local AI → Modelle (#482): dieses Modell (Server, Name) aufklappen und hinscrollen.
    pub focus: Option<(String, String)>,
}

impl LlamaSettingsUi {
    /// Programm im PATH und die Komponente neben Paneldeck (höchstens alle 10 s neu gesucht).
    pub fn found(&mut self) -> (Option<std::path::PathBuf>, program::Installed) {
        // ebenso „CUDA-Paket installieren“ (#482): beide Zähler zählen nur hoch, die Summe ändert sich mit jedem Lauf
        let fin = crate::app::update::llama::job().finished().wrapping_add(crate::app::update::cuda_pack::job().finished());
        if fin != self.install_seen {
            // „llama.cpp installieren“ bzw. „CUDA-Paket installieren“ ist fertig: gleich neu nachsehen
            self.install_seen = fin;
            self.found = None;
        }
        if self.found.as_ref().is_none_or(|(t, _, _)| t.elapsed().as_secs() >= 10) {
            let inst = program::installed();
            if !(inst.cpu || inst.vulkan) {
                // fehlt (wieder): der Knopf statt der alten Erfolgsmeldung
                crate::app::update::llama::job().component_missing();
            }
            self.found = Some((Instant::now(), program::find_in_path(), inst));
        }
        let (_, p, i) = self.found.clone().unwrap_or((Instant::now(), None, Default::default()));
        (p, i)
    }

    /// `mmproj-*.gguf` im Ordner der Modelldatei (zwischengespeichert, höchstens alle 5 s neu gelesen).
    pub fn projectors(&mut self, file: &str) -> Vec<std::path::PathBuf> {
        if let Some((t, v)) = self.projectors.get(file) {
            if t.elapsed().as_secs() < 5 {
                return v.clone();
            }
        }
        let v: Vec<std::path::PathBuf> = std::path::Path::new(file).parent().and_then(|d| std::fs::read_dir(d).ok()).map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.file_name().is_some_and(|n| gguf::is_projector_name(&n.to_string_lossy()) && n.to_string_lossy().to_ascii_lowercase().ends_with(".gguf"))).collect()).unwrap_or_default();
        if self.projectors.len() > 64 {
            self.projectors.clear();
        }
        self.projectors.insert(file.to_string(), (Instant::now(), v.clone()));
        v
    }
}

/// Wurde ein llama-server gefunden (Komponente oder PATH)? Für den Vorschlag bei leerer Liste.
pub(super) fn llama_available(st: &mut LlamaSettingsUi) -> bool {
    let (p, i) = st.found();
    p.is_some() || i.cpu || i.vulkan || !i.cuda.is_empty()
}

/// „?“-Knopf: Klick zeigt bzw. verbirgt den Hilfetext darunter (Hover zeigt ihn als Tooltip).
pub(super) fn help(ui: &mut Ui, st: &mut LlamaSettingsUi, id: &str, text: &str) {
    let open = st.help.contains(id);
    if ui.small_button("?").on_hover_text(text).clicked() {
        if open {
            st.help.remove(id);
        } else {
            st.help.insert(id.to_string());
        }
    }
}

fn help_text(ui: &mut Ui, st: &LlamaSettingsUi, id: &str, text: &str) {
    if st.help.contains(id) {
        ui.label(RichText::new(text).small().color(style::dim(ui)));
    }
}

/// Zeile: Beschriftung (feste Breite), Steuerelemente, „?“; der Hilfetext steht aufgeklappt darunter.
pub(super) fn row(ui: &mut Ui, st: &mut LlamaSettingsUi, id: &str, label: &str, tip: &str, add: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        let w = 170.0_f32.min(ui.available_width() * 0.4);
        ui.allocate_ui_with_layout(egui::Vec2::new(w, 22.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.label(label);
        });
        add(ui);
        help(ui, st, id, tip);
    });
    help_text(ui, st, id, tip);
}

// ---------------------------------------------------------------------------------------------------------------
// Server

/// Was der Abschnitt des Servers ausgelöst hat.
#[derive(Default, Debug, PartialEq, Eq)]
pub(super) struct ServerOut {
    pub changed: bool,
}

/// Seite gezeichnet: beim ersten Bild nach dem Öffnen die Modellordner aller llama.cpp-Server durchsuchen.
pub(super) fn page_shown(ctx: &egui::Context, st: &mut LlamaSettingsUi, servers: &[LlmServer]) {
    let pass = ctx.cumulative_pass_nr();
    let opened = st.last_pass.is_none_or(|p| p + 2 < pass);
    st.last_pass = Some(pass);
    if opened {
        // Seite neu geöffnet: Programm und Komponente gleich neu suchen (sonst höchstens alle 10 s)
        st.found = None;
        for s in servers.iter().filter(|s| s.kind == ServerKind::LlamaCpp && !s.llamacpp.model_dirs.is_empty()) {
            start_scan(ctx, st, s);
        }
    }
    for sc in st.scans.values_mut() {
        if sc.poll() {
            ctx.request_repaint();
        }
    }
}

fn start_scan(ctx: &egui::Context, st: &mut LlamaSettingsUi, s: &LlmServer) {
    let c = ctx.clone();
    st.scans.entry(s.id.clone()).or_default().start(s.llamacpp.model_dirs.clone(), std::sync::Arc::new(move || c.request_repaint()));
}

/// Zeilen „Build“ und „CUDA“ eines llama.cpp-Servers (#482): Build-Wahl, ob der gewählte Build da ist (sonst startet der
/// CPU-Build mit Hinweis), NVIDIA-Treiber, CUDA-Paket (Knopf „CUDA-Paket installieren“) und die selbst gefüllten CUDA-Ordner.
fn build_rows(ui: &mut Ui, lang: Lang, s: &mut LlmServer, st: &mut LlamaSettingsUi, inst: &program::Installed) {
    use crate::llm::gpu::{self, Build};
    let sid = s.id.clone();
    let tip_build = lang.t(
        "Welcher Build von llama-server für Modelle mit der Variante „Wie der Server“ startet. CPU (Standard) läuft überall. Vulkan nutzt die Grafikkarte über den Grafiktreiber (AMD, Intel, NVIDIA). CUDA (nur Windows) nutzt NVIDIA-Grafikkarten am schnellsten; es braucht einen aktuellen NVIDIA-Treiber und das CUDA-Paket (Download aus dem Release dieser Version, etwa 750 MB). Fehlt der gewählte Build oder passt der Treiber nicht, startet der CPU-Build mit Hinweis. Wie viel auf die Grafikkarte kommt, stellt je Modell „GPU-Schichten“ ein.",
        "Which build of llama-server starts for models with the backend “As server”. CPU (default) runs everywhere. Vulkan uses the graphics card through the graphics driver (AMD, Intel, NVIDIA). CUDA (Windows only) is the fastest on NVIDIA graphics cards; it needs a current NVIDIA driver and the CUDA pack (download from the release of this version, about 750 MB). If the chosen build is missing or the driver does not fit, the CPU build starts with a hint. How much goes onto the graphics card is set per model with “GPU layers”.",
    );
    row(ui, st, &format!("{sid}:build"), lang.t("Build", "Build"), tip_build, |ui| {
        for b in Build::ALL {
            if b.offered() || s.llamacpp.build == b {
                crate::afford::choice_value(ui, &mut s.llamacpp.build, b, b.label(), 0.0);
            }
        }
    });
    let chosen = s.llamacpp.build.effective();
    let own = !s.llamacpp.program.trim().is_empty();
    let cuda_here = !inst.cuda.is_empty();
    let status = match chosen {
        _ if own => None,
        Build::Cpu => None,
        Build::Vulkan if !inst.vulkan && cfg!(windows) => Some((program::Note::NoVulkan.text(lang), true)),
        Build::Cuda if !cuda_here => Some((program::Note::NoCuda.text(lang), true)),
        _ => None,
    };
    if let Some((t, warn)) = status {
        ui.label(RichText::new(t).small().color(if warn { warn_col() } else { style::dim(ui) }));
    }
    if !cfg!(windows) {
        return;
    }
    // CUDA: Paket, eigene Ordner, Treiber
    let tip_cuda = lang.t(
        "Das CUDA-Paket enthält den CUDA-Build von llama-server (Ordner llamacpp\\cuda) und nur die nötigen CUDA-Laufzeit-DLLs (cudart, cublas, cublasLt) im gemeinsamen Ordner cuda\\ neben Paneldeck – kein CUDA-Toolkit, keine Admin-Rechte. Paneldeck lädt es nur auf Klick aus dem Release dieser Version und prüft es gegen SHA256SUMS.txt. Der NVIDIA-Treiber muss installiert sein; Paneldeck prüft seine Version. Einen eigenen CUDA-Build kannst du weiterhin nach llamacpp\\cuda13 bzw. llamacpp\\cuda12 auspacken; er hat Vorrang vor dem Paket. Alle CUDA-Ordner bleiben bei Updates erhalten.",
        "The CUDA pack contains the CUDA build of llama-server (folder llamacpp\\cuda) and only the needed CUDA runtime DLLs (cudart, cublas, cublasLt) in the shared folder cuda\\ next to Paneldeck – no CUDA toolkit, no admin rights. Paneldeck downloads it only when you click, from the release of this version, and checks it against SHA256SUMS.txt. The NVIDIA driver must be installed; Paneldeck checks its version. You can still unpack an own CUDA build into llamacpp\\cuda13 or llamacpp\\cuda12; it takes precedence over the pack. All CUDA folders are kept on updates.",
    );
    row(ui, st, &format!("{sid}:cuda"), "CUDA", tip_cuda, |ui| {
        let mut parts: Vec<String> = Vec::new();
        if let Some(p) = &inst.pack {
            let b = p.component(gpu::Component::LlamaCpp).map(|c| c.build.clone()).unwrap_or_default();
            parts.push(format!("{} (CUDA {}{})", lang.t("CUDA-Paket", "CUDA pack"), p.cuda_version, if b.is_empty() { String::new() } else { format!(", {b}") }));
        }
        parts.extend(inst.cuda.iter().filter(|c| c.as_str() != gpu::PACK_BUILD_DIR).map(|c| format!("llamacpp\\{c}")));
        let t = if parts.is_empty() { lang.t("kein CUDA-Build", "no CUDA build").to_string() } else { parts.join(", ") };
        ui.label(RichText::new(t).small().color(style::dim(ui)));
        if ui.small_button(lang.t("CUDA-Ordner öffnen", "Open CUDA folder")).clicked() {
            if let Some(d) = program::exe_dir().map(|d| d.join(program::BUNDLE_DIR)) {
                for c in program::CUDA_DIRS {
                    let _ = std::fs::create_dir_all(d.join(c));
                }
                crate::platform::open::folder(&d);
            }
        }
    });
    // NVIDIA-Treiber: nur zeigen, wenn CUDA gewählt ist oder ein CUDA-Build da ist (sonst interessiert es nicht)
    let uses_cuda = chosen == Build::Cuda || s.models.iter().any(|m| m.llamacpp.as_ref().is_some_and(|o| o.backend == opts::Backend::Cuda));
    if uses_cuda || cuda_here {
        let (major, version) = inst.pack.as_ref().map(|p| (p.cuda_major, p.cuda_version.clone())).unwrap_or((12, String::new()));
        let d = gpu::system_driver(major, &version);
        let col = if d.usable() { if matches!(d, gpu::DriverStatus::Ok { .. }) { style::dim(ui) } else { warn_col() } } else { err_col() };
        ui.label(RichText::new(d.text(lang, major)).small().color(col));
    }
    // Knopf „CUDA-Paket installieren“ (fehlt das Paket und ist CUDA gewählt bzw. genutzt; sonst nur ein laufender Vorgang)
    crate::app::update::cuda_pack::install_ui(ui, lang, inst.pack.is_none() && uses_cuda);
}

/// Kopfteil eines llama.cpp-Servers: Programm, Modellordner, Grenzen, CUDA-Ordner, Funde.
pub(super) fn server_section(ui: &mut Ui, lang: Lang, s: &mut LlmServer, st: &mut LlamaSettingsUi) -> ServerOut {
    let mut out = ServerOut::default();
    let before = s.llamacpp.clone();
    let (path_hit, inst) = st.found();
    // Programm
    let tip_prog = lang.t(
        "Welches llama-server Paneldeck startet. Reihenfolge: eigener Pfad, dann die mitgelieferte Komponente (CPU- und Vulkan-Build, nur Windows), dann PATH (winget, Homebrew …). Paneldeck lädt von sich aus nichts herunter; fehlt die Komponente, holt „llama.cpp installieren“ sie auf Klick aus dem Release dieser Version.",
        "Which llama-server Paneldeck starts. Order: your own path, then the bundled component (CPU and Vulkan build, Windows only), then PATH (winget, Homebrew …). Paneldeck never downloads anything on its own; if the component is missing, “Install llama.cpp” fetches it from the release of this version when you click it.",
    );
    let sid = s.id.clone();
    row(ui, st, &format!("{sid}:program"), lang.t("Programm", "Program"), tip_prog, |ui| {
        ui.add(egui::TextEdit::singleline(&mut s.llamacpp.program).hint_text(lang.t("automatisch", "automatic")).desired_width(260.0));
        if ui.small_button(lang.t("Wählen …", "Choose …")).clicked() {
            if let Some(p) = crate::platform::notify::pick_file(&s.llamacpp.program) {
                s.llamacpp.program = p.display().to_string();
            }
        }
    });
    let origin = if !s.llamacpp.program.trim().is_empty() {
        if !program::is_complete(std::path::Path::new(s.llamacpp.program.trim())) {
            (lang.t("der Pfad muss vollständig sein (z. B. mit Laufwerk), nicht relativ", "the path must be complete (e.g. with a drive), not relative").to_string(), true)
        } else if std::path::Path::new(s.llamacpp.program.trim()).is_file() {
            (lang.t("eigener Pfad", "own path").to_string(), false)
        } else {
            (lang.t("eigener Pfad nicht gefunden", "own path not found").to_string(), true)
        }
    } else if inst.vulkan || inst.cpu {
        let mut parts = Vec::new();
        if inst.vulkan {
            parts.push("Vulkan");
        }
        if inst.cpu {
            parts.push("CPU");
        }
        (format!("{} ({}{})", lang.t("mitgeliefert", "bundled"), parts.join(" + "), inst.build.as_ref().map(|b| format!(", {b}")).unwrap_or_default()), false)
    } else if let Some(p) = &path_hit {
        (format!("PATH: {}", p.display()), false)
    } else {
        (lang.t("nicht gefunden – Komponente „llama.cpp“ installieren, llama.cpp selbst installieren (winget install llama.cpp, brew install llama.cpp) oder den Pfad eintragen", "not found – install the component “llama.cpp”, install llama.cpp yourself (winget install llama.cpp, brew install llama.cpp) or enter the path").to_string(), true)
    };
    ui.label(RichText::new(format!("{} {}", lang.t("Gefunden:", "Found:"), origin.0)).small().color(if origin.1 { warn_col() } else { style::dim(ui) }));
    // Komponente fehlt (#404): aus dem Release der installierten Version nachinstallieren (nur Windows)
    crate::app::update::llama::install_ui(ui, lang, !(inst.cpu || inst.vulkan));
    // Build-Wahl (#482): CPU (Standard), Vulkan, CUDA (nur Windows); CUDA-Paket und NVIDIA-Treiber
    build_rows(ui, lang, s, st, &inst);
    // Modellordner
    let tip_dirs = lang.t(
        "Nur diese Ordner (samt Unterordnern) werden nach GGUF-Modellen durchsucht – wenn diese Seite geöffnet wird oder mit „Erneut suchen“. Funde sind Vorschläge; übernommen wird nichts ohne Klick. Projektoren (mmproj) und weitere Teile geteilter Modelle erscheinen nicht als eigenes Modell.",
        "Only these folders (including subfolders) are searched for GGUF models – when this page opens or with “Scan again”. Found models are suggestions; nothing is added without a click. Projectors (mmproj) and further parts of split models do not show up as models of their own.",
    );
    let mut drop_dir = None;
    let mut scan_now = false;
    let busy = st.scans.get(&s.id).is_some_and(|x| x.busy());
    row(ui, st, &format!("{sid}:dirs"), lang.t("Modellordner", "Model folders"), tip_dirs, |ui| {
        if ui.small_button(lang.t("+ Ordner …", "+ Folder …")).clicked() {
            if let Some(d) = crate::platform::notify::pick_folder(s.llamacpp.model_dirs.last().map(String::as_str).unwrap_or("")) {
                if !s.llamacpp.model_dirs.iter().any(|x| x.eq_ignore_ascii_case(&d)) {
                    s.llamacpp.model_dirs.push(d);
                    scan_now = true;
                }
            }
        }
        if ui.add_enabled(!busy && !s.llamacpp.model_dirs.is_empty(), egui::Button::new(lang.t("Erneut suchen", "Scan again")).small()).clicked() {
            scan_now = true;
        }
        if busy {
            ui.spinner();
        }
    });
    for (i, d) in s.llamacpp.model_dirs.iter().enumerate() {
        ui.horizontal(|ui| {
            ui.add_space(176.0_f32.min(ui.available_width() * 0.4));
            ui.label(RichText::new(d).small().monospace());
            if ui.small_button("✕").on_hover_text(lang.t("Ordner entfernen (Modelle bleiben eingerichtet)", "Remove the folder (models stay set up)")).clicked() {
                drop_dir = Some(i);
            }
        });
    }
    if let Some(i) = drop_dir {
        s.llamacpp.model_dirs.remove(i);
    }
    // Speicher-Vorschau (#409)
    super::llama_fit_ui::server_fields(ui, lang, s, st);
    // Grenzen
    let tip_max = lang.t(
        "So viele Modelle dürfen gleichzeitig geladen sein (Standard 1, höchstens 4). Jedes belegt seinen ganzen Speicher. Wird ein weiteres gebraucht, entlädt Paneldeck das am längsten unbenutzte – eines, das gerade antwortet, nie; das neue wartet dann.",
        "This many models may be loaded at the same time (default 1, at most 4). Each one takes its whole memory. When another one is needed, Paneldeck unloads the one unused for the longest time – never one that is answering; the new one waits then.",
    );
    row(ui, st, &format!("{sid}:max"), lang.t("Gleichzeitig geladen", "Loaded at once"), tip_max, |ui| {
        let mut n = s.llamacpp.max_loaded();
        if ui.add(egui::DragValue::new(&mut n).range(1..=opts::MAX_LOADED)).changed() {
            s.llamacpp.max_loaded = (n != opts::DEFAULT_MAX_LOADED).then_some(n);
        }
        ui.label(RichText::new(lang.t("Modelle", "models")).small().color(style::dim(ui)));
    });
    let tip_idle = lang.t(
        "Nach so vielen Minuten ohne Anfrage wird ein Modell entladen (Standard 10, 0 = nie). Ein Modell, das antwortet, wird nie entladen. Je Modell änderbar.",
        "After this many minutes without a request a model is unloaded (default 10, 0 = never). A model that is answering is never unloaded. Can be changed per model.",
    );
    row(ui, st, &format!("{sid}:idle"), lang.t("Entladen nach", "Unload after"), tip_idle, |ui| {
        let mut n = s.llamacpp.idle_minutes();
        if ui.add(egui::DragValue::new(&mut n).range(0..=opts::MAX_IDLE_MINUTES).suffix(" min")).changed() {
            s.llamacpp.idle_minutes = (n != opts::DEFAULT_IDLE_MINUTES).then_some(n);
        }
        ui.label(RichText::new(if n == 0 { lang.t("nie", "never") } else { lang.t("ohne Anfrage", "without requests") }).small().color(style::dim(ui)));
    });
    if scan_now {
        let c = ui.ctx().clone();
        start_scan(&c, st, s);
    }
    // Funde
    if let Some(r) = st.scans.get(&s.id).and_then(|x| x.last.as_ref()).cloned() {
        let have: HashSet<String> = s.models.iter().filter_map(|m| m.llamacpp.as_ref().map(|o| o.file.to_lowercase())).collect();
        let new: Vec<&scan::Found> = r.found.iter().filter(|f| !have.contains(&f.path.display().to_string().to_lowercase())).collect();
        if !new.is_empty() {
            ui.add_space(S1);
            ui.label(RichText::new(lang.t("Gefunden in deinen Ordnern (Vorschläge):", "Found in your folders (suggestions):")).small().strong());
        }
        for f in new {
            ui.horizontal(|ui| {
                ui.label(RichText::new(&f.name).monospace().size(12.5));
                let line = lc::short_line(Some(&f.info), &f.path.display().to_string(), f.size, !f.projectors.is_empty() && f.info.clip_vision.is_none(), lang);
                ui.label(RichText::new(&line).small().color(style::dim(ui))).on_hover_text(found_tooltip(f, lang));
                if f.parts_found < f.parts {
                    ui.label(RichText::new(format!("{}/{} {}", f.parts_found, f.parts, lang.t("Teile", "parts"))).small().color(warn_col()));
                }
                if ui.small_button(lang.t("Hinzufügen", "Add")).clicked() {
                    add_found(s, f);
                    out.changed = true;
                }
            });
        }
        if r.truncated {
            ui.label(RichText::new(lang.t("Sehr viele Dateien – die Suche hat früher aufgehört.", "Very many files – the search stopped early.")).small().color(warn_col()));
        }
        if !r.broken.is_empty() {
            ui.label(RichText::new(match lang {
                Lang::De => format!("{} Datei(en) mit beschädigtem GGUF-Kopf übersprungen.", r.broken.len()),
                Lang::En => format!("Skipped {} file(s) with a damaged GGUF header.", r.broken.len()),
            }))
            .on_hover_text(r.broken.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join("\n"));
        }
    }
    s.llamacpp.sanitize();
    if s.llamacpp != before {
        out.changed = true;
    }
    out
}

fn found_tooltip(f: &scan::Found, lang: Lang) -> String {
    let mut t = vec![f.path.display().to_string()];
    if !f.info.arch.is_empty() {
        t.push(format!("{}: {}", lang.t("Architektur", "Architecture"), f.info.arch));
    }
    if let Some(n) = &f.info.name {
        t.push(format!("{}: {n}", lang.t("Name", "Name")));
    }
    t.push(format!("{}: {}", lang.t("Chat-Vorlage", "Chat template"), if f.info.has_chat_template { lang.t("vorhanden", "present") } else { lang.t("fehlt", "missing") }));
    if !f.projectors.is_empty() {
        t.push(format!("{}: {}", lang.t("Projektor daneben", "Projector next to it"), f.projectors.iter().filter_map(|p| p.file_name()).map(|n| n.to_string_lossy().to_string()).collect::<Vec<_>>().join(", ")));
    }
    t.join("\n")
}

/// Fund übernehmen: Modell mit Datei, gemerkte Länge und Werkzeug-Fähigkeit aus dem GGUF. Der Projektor wird nur
/// vorgeschlagen (ein Klick in den Einstellungen des Modells setzt ihn).
pub(super) fn add_found(s: &mut LlmServer, f: &scan::Found) {
    let taken = s.model_names();
    let name = scan::free_name(&f.name, &taken);
    let cfg = LlmModel { llamacpp: Some(LlamaOpts::with_file(&f.path.display().to_string())), ..LlmModel::named(&name) };
    // Standardwerte würden nicht gespeichert – die Datei ist keiner.
    s.models.push(cfg);
    s.last_models.retain(|m| m.name != name);
    s.last_models.push(ModelInfo { name, tools: f.info.template_tools.then_some(true), context_length: f.info.context_length.map(|c| c.min(u32::MAX as u64) as u32), vision: None });
}

// ---------------------------------------------------------------------------------------------------------------
// Modell

/// Zustand, Laden/Entladen, Kurzzeile, Speicher und Details eines Modells (oben in seinem Abschnitt).
pub(super) fn model_head(ui: &mut Ui, lang: Lang, s: &LlmServer, name: &str, st: &mut LlamaSettingsUi) {
    let key = lm::Key::new(&s.id, name);
    let status = lm::manager().status(&key);
    let cfg = s.model_cfg(name);
    let o = cfg.llamacpp.clone().unwrap_or_default();
    let info = lc::file_info_now(s, name);
    let exists = std::path::Path::new(&o.file).is_file();
    // Kopf wird noch im Hintergrund gelesen: gleich noch einmal zeichnen.
    if info.is_none() && exists && scan::header_now(std::path::Path::new(&o.file)).is_none() {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
    }
    ui.horizontal_wrapped(|ui| {
        let phase = status.as_ref().map(|x| x.phase.clone());
        let label = phase.as_ref().map(|p| p.label(lang)).unwrap_or_else(|| lang.t("nicht geladen", "not loaded").into());
        ui.label(RichText::new(label).small().strong());
        let active = phase.as_ref().is_some_and(|p| p.active());
        if active {
            if ui.small_button(lang.t("Entladen", "Unload")).clicked() {
                lm::manager().stop(&key, lm::StopReason::User);
            }
            if ui.small_button(lang.t("Neu starten", "Restart")).clicked() {
                if let Ok(spec) = lc::spec_for(s, name, lang) {
                    std::thread::spawn(move || {
                        let k = spec.key.clone();
                        lm::manager().restart(&k, Some(spec), false, lm::Why::User);
                    });
                }
            }
        } else if ui.add_enabled(exists, egui::Button::new(lang.t("Laden", "Load")).small()).clicked() {
            match lc::spec_for(s, name, lang) {
                Ok(spec) => {
                    // Im Hilfsfaden: wird der alte Prozess noch beendet, wartet der Neustart darauf.
                    let k = key.clone();
                    std::thread::spawn(move || {
                        lm::manager().restart(&k, Some(spec), false, lm::Why::User);
                    });
                }
                Err(e) => st.key_msg = Some(e),
            }
        }
        // Läuft mit anderen Einstellungen: erst ein Neustart übernimmt sie (ohne den Schlüssel zu entschlüsseln – das
        // passiert erst beim Laden). Zurück auf 127.0.0.1 startet Paneldeck selbst neu, sobald das Modell nicht antwortet.
        if active {
            if let Some(x) = status.as_ref() {
                if x.restart_pending || (x.host_all && !o.host_all) {
                    ui.label(RichText::new(lang.t("Wird mit den neuen Einstellungen neu gestartet, sobald das Modell nicht mehr antwortet.", "Restarts with the new settings as soon as the model is not answering.")).small().color(warn_col()));
                } else if x.ctx != lc::start_ctx(s, name) || x.jinja != o.jinja || x.host_all != o.host_all {
                    ui.label(RichText::new(lang.t("Geänderte Einstellungen gelten nach „Neu starten“.", "Changed settings apply after “Restart”.")).small().color(warn_col()));
                }
            }
        }
    });
    if !exists {
        ui.label(RichText::new(format!("{} {}", lang.t("Datei fehlt:", "File missing:"), o.file)).small().color(err_col()));
    }
    let size = lm::model_bytes(&o);
    let line = lc::short_line(info.as_ref(), &o.file, size, !o.mmproj.is_empty(), lang);
    ui.label(RichText::new(&line).small().color(style::dim(ui))).on_hover_text(o.file.clone());
    egui::CollapsingHeader::new(RichText::new(lang.t("Details aus der GGUF-Datei", "Details from the GGUF file")).small()).id_salt(("llama_details", s.id.as_str(), name)).show(ui, |ui| {
        let Some(i) = info.as_ref() else {
            ui.label(RichText::new(lang.t("Der Dateikopf ließ sich nicht lesen.", "The file header could not be read.")).small().color(warn_col()));
            return;
        };
        egui::Grid::new(("llama_details_grid", s.id.as_str(), name)).num_columns(2).spacing([12.0, 2.0]).show(ui, |ui| {
            for (k, v) in details(i, &o.file, size, lang) {
                ui.label(RichText::new(k).small());
                ui.label(RichText::new(v).small().monospace());
                ui.end_row();
            }
        });
    });
}

/// Zeilen der Detailansicht (nur aus der Datei selbst).
pub(super) fn details(i: &gguf::GgufInfo, file: &str, size: u64, lang: Lang) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = Vec::new();
    let mut add = |k: &str, val: String| v.push((k.to_string(), val));
    add(lang.t("Architektur", "Architecture"), i.arch.clone());
    if let Some(n) = &i.name {
        add(lang.t("Name", "Name"), n.clone());
    }
    if let Some(n) = &i.basename {
        add(lang.t("Grundname", "Base name"), n.clone());
    }
    if let Some(n) = &i.size_label {
        add(lang.t("Parameter", "Parameters"), n.clone());
    }
    add(lang.t("Quantisierung", "Quantization"), i.quant().map(str::to_string).or_else(|| gguf::quant_from_name(file)).unwrap_or_else(|| "?".into()));
    add(lang.t("Größe", "Size"), memory::gb(size, lang));
    if let Some(c) = i.context_length {
        add(lang.t("Trainierte Kontextlänge", "Trained context length"), c.to_string());
    }
    if let Some(n) = i.block_count {
        add(lang.t("Schichten", "Layers"), n.to_string());
    }
    if let Some(n) = i.embedding_length {
        add(lang.t("Einbettung", "Embedding"), n.to_string());
    }
    if let (Some(h), kv) = (i.head_count, i.head_count_kv) {
        add(lang.t("Köpfe (KV)", "Heads (KV)"), format!("{h} ({})", kv.unwrap_or(h)));
    }
    add(lang.t("Chat-Vorlage", "Chat template"), match (i.has_chat_template, i.template_tools) {
        (true, true) => lang.t("vorhanden, mit Werkzeugen", "present, with tools").into(),
        (true, false) => lang.t("vorhanden, ohne Werkzeuge", "present, without tools").into(),
        _ => lang.t("fehlt", "missing").into(),
    });
    if let Some(l) = i.license_name.clone().or_else(|| i.license.clone()) {
        add(lang.t("Lizenz", "License"), l);
    }
    let s = &i.sampling;
    let mut rec = Vec::new();
    if let Some(x) = s.temp {
        rec.push(format!("temp {x:.2}"));
    }
    if let Some(x) = s.top_k {
        rec.push(format!("top-k {x}"));
    }
    if let Some(x) = s.top_p {
        rec.push(format!("top-p {x:.2}"));
    }
    if let Some(x) = s.min_p {
        rec.push(format!("min-p {x:.2}"));
    }
    if let Some(x) = s.repeat_penalty {
        rec.push(format!("repeat {x:.2}"));
    }
    if !rec.is_empty() {
        add(lang.t("Empfohlenes Sampling", "Recommended sampling"), rec.join(", "));
    }
    if let (Some(n), Some(c)) = (i.split_no, i.split_count) {
        add(lang.t("Geteilt", "Split"), format!("{} / {c}", n + 1));
    }
    add(lang.t("Tensoren", "Tensors"), i.tensor_count.to_string());
    add(lang.t("GGUF-Version", "GGUF version"), i.version.to_string());
    let p = std::path::Path::new(file);
    add(lang.t("Ordner", "Folder"), p.parent().map(|d| d.display().to_string()).unwrap_or_default());
    add(lang.t("Datei", "File"), p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
    v
}

fn source_label(src: opts::Source, lang: Lang) -> &'static str {
    match src {
        opts::Source::Own => lang.t("eigener Wert", "own value"),
        opts::Source::Model => lang.t("Empfehlung des Modells", "the model's recommendation"),
        opts::Source::LlamaCpp => lang.t("Standard von llama.cpp", "llama.cpp default"),
    }
}

/// Optionale Zahl: „eigene“ an/aus und Feld; aus = grauer wirksamer Wert mit Quelle.
fn opt_f32(ui: &mut Ui, v: &mut Option<f32>, model: Option<f64>, def: f32, range: std::ops::RangeInclusive<f32>, speed: f64, lang: Lang) {
    let mut own = v.is_some();
    let (eff, src) = opts::effective(*v, model.map(|m| m as f32), def);
    if ui.checkbox(&mut own, lang.t("eigener", "own")).changed() {
        *v = own.then_some(eff);
    }
    match v.as_mut() {
        Some(x) => {
            ui.add(egui::DragValue::new(x).range(range).speed(speed).max_decimals(3));
        }
        None => {
            ui.label(RichText::new(format!("{eff:.2} ({})", source_label(src, lang))).small().color(style::dim(ui)));
        }
    }
}

fn opt_u32(ui: &mut Ui, v: &mut Option<u32>, shown_default: String, start: u32, range: std::ops::RangeInclusive<u32>, lang: Lang) {
    let mut own = v.is_some();
    if ui.checkbox(&mut own, lang.t("eigener", "own")).changed() {
        *v = own.then_some(start);
    }
    match v.as_mut() {
        Some(x) => {
            ui.add(egui::DragValue::new(x).range(range));
        }
        None => {
            ui.label(RichText::new(shown_default).small().color(style::dim(ui)));
        }
    }
}

/// Alle festen Felder eines Modells. `cfg` ist die Einstellung, die der Aufrufer danach speichert.
pub(super) fn model_options(ui: &mut Ui, lang: Lang, s: &LlmServer, name: &str, cfg: &mut LlmModel, st: &mut LlamaSettingsUi) {
    let Some(o) = cfg.llamacpp.as_mut() else { return };
    let info = scan::header(std::path::Path::new(&o.file)).ok();
    let id = |k: &str| format!("{}:{name}:{k}", s.id);
    ui.add_space(S1);
    ui.label(RichText::new(lang.t("llama-server", "llama-server")).small().strong());
    super::llama_fit_ui::panel(ui, lang, s, name, o, &mut cfg.context_length, st);
    // Variante
    let server_build = s.llamacpp.build.effective();
    row(ui, st, &id("backend"), lang.t("Variante", "Backend"), lang.t(
        "„Wie der Server“ (Standard): der Build, der oben unter „Build“ gewählt ist (Standard CPU). Eine eigene Variante gilt nur für dieses Modell. CPU läuft überall, aber langsamer. Vulkan braucht einen aktuellen Grafiktreiber; scheitert es, bietet der Chat „Mit CPU starten“. CUDA (nur Windows) braucht eine NVIDIA-Grafikkarte und das CUDA-Paket oder einen selbst ausgepackten CUDA-Build. Fehlt der gewählte Build, startet der CPU-Build mit Hinweis.",
        "“As server” (default): the build chosen above under “Build” (CPU by default). An own backend applies to this model only. CPU runs everywhere but slower. Vulkan needs a current graphics driver; if it fails, the chat offers “Start with CPU”. CUDA (Windows only) needs an NVIDIA graphics card and the CUDA pack or a CUDA build you unpacked yourself. If the chosen build is missing, the CPU build starts with a hint.",
    ), |ui| {
        let auto = format!("{} ({})", lang.t("Wie der Server", "As server"), server_build.label());
        crate::afford::choice_value(ui, &mut o.backend, Backend::Auto, &auto, 0.0);
        for (b, de, en) in [(Backend::Cpu, "CPU", "CPU"), (Backend::Vulkan, "Vulkan", "Vulkan"), (Backend::Cuda, "CUDA", "CUDA")] {
            if b != Backend::Cuda || cfg!(windows) || o.backend == Backend::Cuda {
                crate::afford::choice_value(ui, &mut o.backend, b, lang.t(de, en), 0.0);
            }
        }
    });
    gpu_rows(ui, lang, s, name, o, info.as_ref(), st);
    row(ui, st, &id("fa"), lang.t("Flash Attention (-fa)", "Flash attention (-fa)"), lang.t(
        "Schnellere, sparsamere Berechnung der Aufmerksamkeit; nicht jedes Backend und Modell kann sie. Standard: aus. „auto“ lässt llama.cpp entscheiden.",
        "Faster, more economical attention computation; not every backend and model supports it. Default: off. “auto” lets llama.cpp decide.",
    ), |ui| {
        for f in FlashAttn::ALL {
            crate::afford::choice_value(ui, &mut o.flash_attn, f, match f {
                FlashAttn::Off => lang.t("aus", "off"),
                FlashAttn::On => lang.t("an", "on"),
                FlashAttn::Auto => "auto",
            }, 0.0);
        }
    });
    row(ui, st, &id("fit"), "--fit", lang.t(
        "llama.cpp passt nicht gesetzte Werte so an, dass das Modell in den Speicher der Geräte passt (Standard: an). Selbst gesetzte Werte wie der Kontext bleiben unverändert.",
        "llama.cpp adjusts values you did not set so that the model fits into the devices' memory (default: on). Values you set yourself, such as the context, stay unchanged.",
    ), |ui| {
        ui.checkbox(&mut o.fit, lang.t("an", "on"));
    });
    parallel_row(ui, lang, s, name, o, st);
    for (k, label, which) in [("ctk", "KV-Cache K (-ctk)", 0), ("ctv", "KV-Cache V (-ctv)", 1)] {
        row(ui, st, &id(k), label, lang.t(
            "Datentyp des Kontext-Speichers. Standard f16 (nicht übergeben). q8_0 halbiert den Speicher für den Kontext bei kaum messbarem Qualitätsverlust, q4_0 viertelt ihn. Ein quantisierter V-Cache braucht meist Flash Attention.",
            "Data type of the context memory. Default f16 (not passed). q8_0 halves the memory for the context with hardly measurable quality loss, q4_0 quarters it. A quantized V cache usually needs flash attention.",
        ), |ui| {
            let v = if which == 0 { &mut o.cache_type_k } else { &mut o.cache_type_v };
            let shown = v.clone().unwrap_or_else(|| lang.t("Standard (f16)", "default (f16)").into());
            egui::ComboBox::from_id_salt((k, s.id.as_str(), name)).selected_text(shown).width(140.0).show_ui(ui, |ui| {
                ui.selectable_value(v, None, lang.t("Standard (f16)", "default (f16)"));
                for t in opts::CACHE_TYPES {
                    ui.selectable_value(v, Some(t.to_string()), t);
                }
            });
        });
    }
    row(ui, st, &id("nkvo"), "-nkvo", lang.t(
        "Kontext-Speicher (KV-Cache) nicht in den Grafikspeicher legen – spart Grafikspeicher, kostet Tempo. Standard: nicht übergeben.",
        "Do not put the context memory (KV cache) into graphics memory – saves graphics memory, costs speed. Default: not passed.",
    ), |ui| {
        ui.checkbox(&mut o.no_kv_offload, lang.t("KV-Cache im Arbeitsspeicher", "KV cache in RAM"));
    });
    // Projektor
    let projectors = st.projectors(&o.file);
    row(ui, st, &id("mmproj"), lang.t("Bilder (--mmproj)", "Images (--mmproj)"), lang.t(
        "Bild-Projektor (mmproj-….gguf) für Modelle, die Bilder lesen. Ohne Projektor kann das Modell unter llama.cpp keine Bilder sehen. Paneldeck schlägt einen Projektor aus demselben Ordner vor; nur ein Klick setzt ihn.",
        "Image projector (mmproj-….gguf) for models that read images. Without a projector the model cannot see images under llama.cpp. Paneldeck suggests a projector from the same folder; only a click sets it.",
    ), |ui| {
        if o.mmproj.is_empty() {
            ui.label(RichText::new(lang.t("keiner", "none")).small().color(style::dim(ui)));
        } else {
            ui.label(RichText::new(std::path::Path::new(&o.mmproj).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()).small().monospace());
            if ui.small_button(lang.t("Entfernen", "Remove")).clicked() {
                o.mmproj.clear();
            }
        }
        if ui.small_button(lang.t("Wählen …", "Choose …")).clicked() {
            if let Some(p) = crate::platform::notify::pick_file(&o.file) {
                o.mmproj = p.display().to_string();
            }
        }
    });
    if o.mmproj.is_empty() {
        for p in projectors.iter().take(3) {
            ui.horizontal(|ui| {
                let n = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                ui.label(RichText::new(match lang {
                    Lang::De => format!("Gefunden: {n} – verwenden?"),
                    Lang::En => format!("Found: {n} – use it?"),
                }).small().color(style::dim(ui)));
                if ui.small_button(lang.t("Verwenden", "Use")).clicked() {
                    o.mmproj = p.display().to_string();
                }
            });
        }
    }
    // Antwortlänge
    row(ui, st, &id("n"), lang.t("Max. Tokens je Antwort (-n)", "Max tokens per answer (-n)"), lang.t(
        "Höchstens so viele Tokens erzeugt das Modell je Antwort. Ohne eigenen Wert: unbegrenzt (Standard von llama.cpp), die Antwort endet dann am Kontext.",
        "The model generates at most this many tokens per answer. Without a value of your own: unlimited (llama.cpp default); the answer then ends at the context.",
    ), |ui| {
        let mut own = o.n_predict.is_some();
        if ui.checkbox(&mut own, lang.t("eigene", "custom")).changed() {
            o.n_predict = own.then_some(4096);
        }
        let shown = o.n_predict.unwrap_or(4096);
        let mut idx = opts::PREDICT_STEPS.iter().enumerate().min_by_key(|(_, s)| (i64::from(**s) - i64::from(shown)).abs()).map(|(i, _)| i).unwrap_or(4);
        let r = ui.add_enabled(o.n_predict.is_some(), egui::Slider::new(&mut idx, 0..=opts::PREDICT_STEPS.len() - 1).show_value(false));
        if r.changed() {
            o.n_predict = Some(opts::PREDICT_STEPS[idx]);
        }
        match o.n_predict.as_mut() {
            Some(n) => {
                ui.add(egui::DragValue::new(n).range(1..=1 << 20).speed(32.0));
            }
            None => {
                ui.label(RichText::new(lang.t("unbegrenzt (Standard von llama.cpp)", "unlimited (llama.cpp default)")).small().color(style::dim(ui)));
            }
        }
    });
    // Sampling
    let smp = info.as_ref().map(|i| i.sampling.clone()).unwrap_or_default();
    let tip_smp = lang.t(
        "Wird nur übergeben, wenn du einen eigenen Wert setzt. Grau steht der Wert, der gilt, und woher er kommt: die Empfehlung im GGUF des Modells, sonst der Standard von llama.cpp.",
        "Only passed when you set a value of your own. In grey: the value that applies and where it comes from – the model's GGUF recommendation, otherwise the llama.cpp default.",
    );
    row(ui, st, &id("temp"), lang.t("Temperatur (--temp)", "Temperature (--temp)"), tip_smp, |ui| opt_f32(ui, &mut o.temp, smp.temp, opts::DEFAULT_TEMP, 0.0..=5.0, 0.01, lang));
    row(ui, st, &id("top_p"), "Top-p (--top-p)", tip_smp, |ui| opt_f32(ui, &mut o.top_p, smp.top_p, opts::DEFAULT_TOP_P, 0.0..=1.0, 0.01, lang));
    row(ui, st, &id("top_k"), "Top-k (--top-k)", tip_smp, |ui| {
        let (eff, src) = opts::effective(o.top_k, smp.top_k.map(|k| k.min(u32::MAX as u64) as u32), opts::DEFAULT_TOP_K);
        opt_u32(ui, &mut o.top_k, format!("{eff} ({})", source_label(src, lang)), eff, 0..=100_000, lang);
    });
    row(ui, st, &id("min_p"), "Min-p (--min-p)", tip_smp, |ui| opt_f32(ui, &mut o.min_p, smp.min_p, opts::DEFAULT_MIN_P, 0.0..=1.0, 0.01, lang));
    row(ui, st, &id("rep"), lang.t("Wiederholungsstrafe (--repeat-penalty)", "Repeat penalty (--repeat-penalty)"), tip_smp, |ui| opt_f32(ui, &mut o.repeat_penalty, smp.repeat_penalty, opts::DEFAULT_REPEAT_PENALTY, 0.0..=5.0, 0.01, lang));
    // Jinja
    row(ui, st, &id("jinja"), "Jinja (--jinja)", lang.t(
        "Chat-Vorlage des Modells mit der Jinja-Engine auswerten. Nur damit kann das Modell Werkzeuge aufrufen. Standard: aus – ohne Jinja kann das Modell keine Werkzeuge nutzen und Paneldeck also nicht steuern.",
        "Render the model's chat template with the Jinja engine. Only with it can the model call tools. Default: off – without Jinja the model cannot use tools, so it cannot control Paneldeck.",
    ), |ui| {
        ui.checkbox(&mut o.jinja, lang.t("an", "on"));
    });
    if !o.jinja {
        ui.label(RichText::new(lang.t("Ohne Jinja kann das Modell keine Werkzeuge nutzen – es kann Paneldeck also nicht steuern (nur Chat).", "Without Jinja the model cannot use tools – so it cannot control Paneldeck (chat only).")).small().color(warn_col()));
    }
    row(ui, st, &id("tpl"), lang.t("Chat-Vorlage", "Chat template"), lang.t(
        "Eingebaute Vorlage von llama.cpp statt der aus der Datei (nur, wenn die eigene Vorlage des Modells fehlt oder falsch ist). Standard: aus der Datei.",
        "A built-in template of llama.cpp instead of the one in the file (only when the model's own template is missing or wrong). Default: from the file.",
    ), |ui| {
        let shown = if o.chat_template.is_empty() { lang.t("aus der Datei", "from the file").to_string() } else { o.chat_template.clone() };
        egui::ComboBox::from_id_salt(("tpl", s.id.as_str(), name)).selected_text(shown).width(180.0).show_ui(ui, |ui| {
            ui.selectable_value(&mut o.chat_template, String::new(), lang.t("aus der Datei", "from the file"));
            for t in opts::BUILTIN_TEMPLATES {
                ui.selectable_value(&mut o.chat_template, t.to_string(), *t);
            }
        });
    });
    row(ui, st, &id("rb"), lang.t("Nachdenken (--reasoning-budget)", "Thinking (--reasoning-budget)"), lang.t(
        "Wie viele Tokens ein Denk-Modell nachdenken darf: unbegrenzt, gar nicht (0) oder eine Zahl. Standard: nicht übergeben (llama.cpp: unbegrenzt).",
        "How many tokens a thinking model may think: unlimited, not at all (0) or a number. Default: not passed (llama.cpp: unlimited).",
    ), |ui| {
        let mut mode = match o.reasoning_budget {
            None => 0,
            Some(-1) => 1,
            Some(0) => 2,
            Some(_) => 3,
        };
        let before = mode;
        for (m, de, en) in [(0, "Standard", "default"), (1, "unbegrenzt", "unlimited"), (2, "aus", "off"), (3, "Zahl", "number")] {
            crate::afford::choice_value(ui, &mut mode, m, lang.t(de, en), 0.0);
        }
        if mode != before {
            o.reasoning_budget = match mode {
                0 => None,
                1 => Some(-1),
                2 => Some(0),
                _ => Some(1024),
            };
        }
        if let Some(n) = o.reasoning_budget.as_mut().filter(|n| **n > 0) {
            ui.add(egui::DragValue::new(n).range(1..=1 << 20).speed(16.0));
        }
    });
    row(ui, st, &id("t"), lang.t("Threads (-t)", "Threads (-t)"), lang.t("CPU-Threads für die Antwort. Standard: llama.cpp wählt selbst.", "CPU threads for generating. Default: llama.cpp chooses."), |ui| {
        opt_u32(ui, &mut o.threads, lang.t("automatisch", "automatic").into(), std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(4), 1..=1024, lang);
    });
    row(ui, st, &id("b"), lang.t("Batch (-b / -ub)", "Batch (-b / -ub)"), lang.t(
        "Logische (-b, Standard 2048) und physische (-ub, Standard 512) Stapelgröße beim Einlesen des Prompts. Größer = schneller bei langen Prompts, braucht mehr Speicher.",
        "Logical (-b, default 2048) and physical (-ub, default 512) batch size when reading the prompt. Larger = faster on long prompts, needs more memory.",
    ), |ui| {
        opt_u32(ui, &mut o.batch, "2048".into(), 2048, 1..=1 << 20, lang);
        opt_u32(ui, &mut o.ubatch, "512".into(), 512, 1..=1 << 20, lang);
    });
    row(ui, st, &id("idle"), lang.t("Entladen nach", "Unload after"), lang.t(
        "Eigene Leerlaufzeit dieses Modells; sonst die des Servers. 0 = nie entladen.",
        "Own idle time of this model; otherwise the server's. 0 = never unload.",
    ), |ui| {
        let def = s.llamacpp.idle_minutes();
        opt_u32(ui, &mut o.idle_minutes, match lang {
            Lang::De => format!("wie der Server ({def} min)"),
            Lang::En => format!("like the server ({def} min)"),
        }, def, 0..=opts::MAX_IDLE_MINUTES, lang);
    });
    // Netz
    network(ui, lang, s, name, o, st);
    if !o.is_default() && ui.small_button(lang.t("llama-server-Optionen auf Standard", "Reset llama-server options")).on_hover_text(lang.t("Alle Felder oben auf ihren Standard (Datei und API-Schlüssel bleiben).", "All fields above back to their defaults (file and API key stay).")).clicked() {
        *o = o.defaults_like();
    }
    o.sanitize();
}

/// Netz: Adresse (mit Warnung und Bestätigung für 0.0.0.0), Port, Alias, API-Schlüssel.
fn network(ui: &mut Ui, lang: Lang, s: &LlmServer, name: &str, o: &mut LlamaOpts, st: &mut LlamaSettingsUi) {
    let id = |k: &str| format!("{}:{name}:{k}", s.id);
    let tip_host = lang.t(
        "127.0.0.1 (Standard) heißt: nur dieser PC – nicht einmal andere Geräte im eigenen Netz. 0.0.0.0 heißt: jeder, der diesen PC erreichen kann (Netz, je nach Firewall auch das Internet), kann das Modell benutzen. Dann besser einen API-Schlüssel setzen.",
        "127.0.0.1 (default) means: only this PC – not even other devices in your own network. 0.0.0.0 means: everyone who can reach this PC (network, depending on the firewall even the internet) can use the model. Then better set an API key.",
    );
    let key = (s.id.clone(), name.to_string());
    let confirming = st.confirm_host.as_ref() == Some(&key);
    let mut want_all = false;
    row(ui, st, &id("host"), lang.t("Adresse (--host)", "Address (--host)"), tip_host, |ui| {
        if crate::afford::choice(ui, !o.host_all, lang.t("127.0.0.1 (nur dieser PC)", "127.0.0.1 (only this PC)"), 0.0).clicked() {
            o.host_all = false;
        }
        if crate::afford::choice(ui, o.host_all, RichText::new(lang.t("0.0.0.0 (alle im Netz)", "0.0.0.0 (everyone on the network)")).color(if o.host_all { err_col() } else { ui.visuals().text_color() }), 0.0).clicked() && !o.host_all {
            want_all = true;
        }
    });
    if want_all {
        st.confirm_host = Some(key.clone());
    }
    if o.host_all {
        ui.label(RichText::new(lang.t("Im Netz erreichbar: Jeder, der diesen PC erreicht, kann das Modell benutzen.", "Reachable on the network: everyone who reaches this PC can use the model.")).small().color(err_col()));
    }
    if confirming || want_all {
        egui::Frame::new().fill(err_col().gamma_multiply(0.15)).inner_margin(egui::Margin::same(6)).corner_radius(egui::CornerRadius::same(style::RADIUS)).show(ui, |ui| {
            ui.label(RichText::new(lang.t(
                "Wirklich für alle im Netz öffnen? Jeder, der diesen PC erreichen kann, kann das Modell dann benutzen und deinen Rechner damit auslasten. Ein API-Schlüssel wird empfohlen.",
                "Really open it to everyone on the network? Everyone who can reach this PC can then use the model and load your computer with it. An API key is recommended.",
            )).color(err_col()));
            ui.horizontal(|ui| {
                if ui.button(RichText::new(lang.t("Im Netz freigeben", "Open on the network")).color(err_col())).clicked() {
                    o.host_all = true;
                    st.confirm_host = None;
                }
                if ui.button(lang.t("Abbrechen", "Cancel")).clicked() {
                    st.confirm_host = None;
                }
            });
        });
    }
    let tip_port = match lang {
        Lang::De => format!("Port des Servers. Standard: der von llama.cpp ({}). Ist er belegt, nimmt Paneldeck den nächsten freien und zeigt ihn an; mit „genau dieser Port“ ist ein belegter Port stattdessen ein Fehler.", opts::DEFAULT_PORT),
        Lang::En => format!("Port of the server. Default: llama.cpp's ({}). When it is taken, Paneldeck uses the next free one and shows it; with “exactly this port” a taken port is an error instead.", opts::DEFAULT_PORT),
    };
    row(ui, st, &id("port"), lang.t("Port (--port)", "Port (--port)"), &tip_port, |ui| {
        let mut own = o.port.is_some();
        if ui.checkbox(&mut own, lang.t("eigener", "own")).changed() {
            o.port = own.then_some(opts::DEFAULT_PORT);
        }
        match o.port.as_mut() {
            Some(p) => {
                ui.add(egui::DragValue::new(p).range(1..=65535));
            }
            None => {
                ui.label(RichText::new(format!("{} ({})", opts::DEFAULT_PORT, lang.t("Standard", "default"))).small().color(style::dim(ui)));
            }
        }
        ui.checkbox(&mut o.exact_port, lang.t("genau dieser Port", "exactly this port"));
        if let Some(p) = lm::manager().status(&lm::Key::new(&s.id, name)).and_then(|x| x.port) {
            ui.label(RichText::new(format!("{} {p}", lang.t("läuft auf", "running on"))).small().color(style::dim(ui)));
        }
    });
    row(ui, st, &id("alias"), lang.t("Alias (-a)", "Alias (-a)"), lang.t("Name des Modells in der API (/v1/models). Standard: leer (der Dateipfad).", "Name of the model in the API (/v1/models). Default: empty (the file path)."), |ui| {
        ui.add(egui::TextEdit::singleline(&mut o.alias).hint_text(lang.t("aus", "off")).desired_width(200.0));
    });
    let mut input = st.key_input.remove(&key).unwrap_or_default();
    let mut msg: Option<String> = None;
    row(ui, st, &id("key"), lang.t("API-Schlüssel (--api-key)", "API key (--api-key)"), lang.t(
        "Andere Programme brauchen dann diesen Schlüssel; Paneldeck schickt ihn selbst mit. Er wird verschlüsselt gespeichert und geht über die Umgebung (nicht die Befehlszeile) an llama-server. Standard: leer.",
        "Other programs then need this key; Paneldeck sends it itself. It is stored encrypted and reaches llama-server through the environment (not the command line). Default: empty.",
    ), |ui| {
        let input = &mut input;
        let hint = if o.api_key.is_empty() { lang.t("aus", "off") } else { lang.t("gespeichert – neu eingeben zum Ersetzen", "stored – type to replace") };
        ui.add(egui::TextEdit::singleline(input).password(true).hint_text(hint).desired_width(200.0));
        if !input.trim().is_empty() && ui.small_button(lang.t("Speichern", "Save")).clicked() {
            if !crate::llm::http::bearer_ok(input.trim()) {
                msg = Some(crate::llm::LlmError::BadKey.text(lang));
            } else {
                match crate::llm::secret::protect(input.trim()) {
                    Ok(b) => {
                        o.api_key = b;
                        input.clear();
                        msg = Some(lang.t("Schlüssel verschlüsselt gespeichert (gilt nach einem Neustart des Servers).", "Key stored encrypted (applies after the server restarts).").into());
                    }
                    Err(e) => msg = Some(e.text(lang)),
                }
            }
        }
        if !o.api_key.is_empty() && ui.small_button(lang.t("Entfernen", "Remove")).clicked() {
            o.api_key.clear();
        }
    });
    if !input.is_empty() {
        st.key_input.insert(key.clone(), input);
    }
    if msg.is_some() {
        st.key_msg = msg;
    }
    if let Some(m) = &st.key_msg {
        ui.label(RichText::new(m).small().color(style::dim(ui)));
    }
    if o.host_all && o.api_key.is_empty() {
        ui.label(RichText::new(lang.t("Empfohlen: einen API-Schlüssel setzen, solange der Server im Netz erreichbar ist.", "Recommended: set an API key while the server is reachable on the network.")).small().color(warn_col()));
    }
    let _ = S2;
}

/// GPU-Schichten und (bei MoE-Modellen) Experten auf der CPU – in „Alle Optionen“ und in Local AI → Modelle (#482).
fn gpu_rows(ui: &mut Ui, lang: Lang, s: &LlmServer, name: &str, o: &mut LlamaOpts, info: Option<&gguf::GgufInfo>, st: &mut LlamaSettingsUi) {
    let id = |k: &str| format!("{}:{name}:{k}", s.id);
    // GPU-Schichten
    row(ui, st, &id("ngl"), lang.t("GPU-Schichten (-ngl)", "GPU layers (-ngl)"), lang.t(
        "Wie viele Schichten des Modells in den Grafikspeicher kommen. 0 (Standard) = alles rechnet die CPU. Mehr Schichten = schneller, braucht Grafikspeicher. „alle“ legt alles auf die GPU, „auto“ lässt llama.cpp entscheiden.",
        "How many layers of the model go into graphics memory. 0 (default) = the CPU computes everything. More layers = faster, needs graphics memory. “all” puts everything on the GPU, “auto” lets llama.cpp decide.",
    ), |ui| {
        let mut n = match o.gpu_layers {
            GpuLayers::N(n) => n,
            _ => info.and_then(|i| i.block_count).unwrap_or(99) as u32,
        };
        let is_n = matches!(o.gpu_layers, GpuLayers::N(_));
        if ui.add_enabled(is_n, egui::DragValue::new(&mut n).range(0..=9999)).changed() {
            o.gpu_layers = GpuLayers::N(n);
        }
        if crate::afford::choice(ui, is_n, lang.t("Zahl", "number"), 0.0).clicked() && !is_n {
            o.gpu_layers = GpuLayers::N(0);
        }
        crate::afford::choice_value(ui, &mut o.gpu_layers, GpuLayers::Auto, "auto", 0.0);
        crate::afford::choice_value(ui, &mut o.gpu_layers, GpuLayers::All, lang.t("alle", "all"), 0.0);
        if let Some(b) = info.and_then(|i| i.block_count) {
            ui.label(RichText::new(format!("{} {b}", lang.t("von", "of"))).small().color(style::dim(ui)));
        }
    });
    // MoE-Experten auf der CPU (#409): nur bei Modellen mit Experten
    if info.is_some_and(|i| i.is_moe()) {
        row(ui, st, &id("ncmoe"), lang.t("Experten auf CPU (-ncmoe)", "Experts on CPU (-ncmoe)"), lang.t(
            "Nur für MoE-Modelle: Die Experten-Gewichte der ersten N Schichten bleiben im Arbeitsspeicher (CPU), der Rest kommt auf die GPU. „alle“ = alle Experten auf der CPU (-cmoe). Aus (Standard): nichts wird übergeben. Die Speicher-Vorschau kann einen Wert empfehlen.",
            "MoE models only: the expert weights of the first N layers stay in RAM (CPU), the rest goes to the GPU. “all” = all experts on the CPU (-cmoe). Off (default): nothing is passed. The memory preview can recommend a value.",
        ), |ui| {
            let blocks = info.and_then(|i| i.block_count).unwrap_or(32) as u32;
            let is_n = matches!(o.n_cpu_moe, Some(opts::MoeCpu::N(_)));
            let mut n = match o.n_cpu_moe {
                Some(opts::MoeCpu::N(n)) => n,
                _ => blocks / 2,
            };
            crate::afford::choice_value(ui, &mut o.n_cpu_moe, None, lang.t("aus", "off"), 0.0);
            if crate::afford::choice(ui, is_n, lang.t("Zahl", "number"), 0.0).clicked() && !is_n {
                o.n_cpu_moe = Some(opts::MoeCpu::N(n.max(1)));
            }
            if ui.add_enabled(is_n, egui::DragValue::new(&mut n).range(0..=9999)).changed() {
                o.n_cpu_moe = Some(opts::MoeCpu::N(n));
            }
            crate::afford::choice_value(ui, &mut o.n_cpu_moe, Some(opts::MoeCpu::All), lang.t("alle", "all"), 0.0);
        });
    }
}

/// Parallele Plätze (-np).
fn parallel_row(ui: &mut Ui, lang: Lang, s: &LlmServer, name: &str, o: &mut LlamaOpts, st: &mut LlamaSettingsUi) {
    let id = |k: &str| format!("{}:{name}:{k}", s.id);
    row(ui, st, &id("np"), lang.t("Parallele Plätze (-np)", "Parallel slots (-np)"), lang.t(
        "So viele Anfragen kann der Server gleichzeitig bearbeiten (Standard 1). Die Plätze teilen sich den Kontext: bei 2 Plätzen hat jeder die Hälfte.",
        "This many requests the server can handle at the same time (default 1). The slots share the context: with 2 slots each gets half.",
    ), |ui| {
        let mut n = o.parallel.unwrap_or(1);
        if ui.add(egui::DragValue::new(&mut n).range(1..=16)).changed() {
            o.parallel = (n != 1).then_some(n);
        }
    });
}

/// Die vier meistgenutzten Startfelder (#482 Entscheidung 10) für Local AI → Modelle: GPU-Schichten, Experten auf der
/// CPU (nur MoE) und parallele Plätze; die Kontextlänge zeichnet der Aufrufer davor. `cfg` speichert der Aufrufer.
pub(super) fn start_fields(ui: &mut Ui, lang: Lang, s: &LlmServer, name: &str, cfg: &mut LlmModel, st: &mut LlamaSettingsUi) {
    let Some(o) = cfg.llamacpp.as_mut() else { return };
    let info = scan::header(std::path::Path::new(&o.file)).ok();
    gpu_rows(ui, lang, s, name, o, info.as_ref(), st);
    parallel_row(ui, lang, s, name, o, st);
}

/// Kontext-Anzeige neben dem gesperrten Regler: „Standard 32K · Modell max. 128K“.
pub(super) fn context_label(s: &LlmServer, name: &str, lang: Lang) -> String {
    let max = lc::model_max_ctx(s, name);
    let def = opts::start_ctx(None, max);
    let short = |v: u32| config::context_short(v).unwrap_or_else(|| v.to_string());
    match (lang, max) {
        (Lang::De, Some(m)) => format!("Standard {} · Modell max. {}", short(def), short(m.min(u32::MAX as u64) as u32)),
        (Lang::En, Some(m)) => format!("default {} · model max. {}", short(def), short(m.min(u32::MAX as u64) as u32)),
        (Lang::De, None) => format!("Standard {}", short(def)),
        (Lang::En, None) => format!("default {}", short(def)),
    }
}

/// Einmaliger Hinweis für bestehende „OpenAI-kompatibel“-Einträge, die wie ein llama.cpp-Server aussehen (keine
/// automatische Umwandlung). `true` = Einstellungen geändert.
pub(super) fn migration_hint(ui: &mut Ui, lang: Lang, servers: &mut Vec<LlmServer>, dismissed: &mut bool) -> bool {
    if *dismissed || servers.iter().any(|s| s.kind == ServerKind::LlamaCpp) {
        return false;
    }
    let looks_llama = |s: &LlmServer| {
        s.kind == ServerKind::OpenAi && crate::llm::net::parse(&s.url).is_ok_and(|u| {
            let local = matches!(u.host_display().as_str(), "localhost" | "127.0.0.1" | "[::1]" | "::1");
            local && (u.port == 8080 || u.port == opts::DEFAULT_PORT || s.name.to_ascii_lowercase().contains("llama") || s.url.to_ascii_lowercase().contains("llama"))
        })
    };
    if !servers.iter().any(looks_llama) {
        return false;
    }
    let mut changed = false;
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.label(RichText::new(lang.t(
            "Paneldeck kann llama.cpp jetzt selbst starten: Modelle aus deinen Ordnern, Laden und Entladen ohne Terminal, alle Optionen als Felder. Dein bisheriger „OpenAI-kompatibel“-Eintrag bleibt unverändert.",
            "Paneldeck can now start llama.cpp itself: models from your folders, loading and unloading without a terminal, all options as fields. Your existing “OpenAI-compatible” entry stays unchanged.",
        )).small());
        ui.horizontal(|ui| {
            if ui.button(lang.t("llama.cpp einrichten", "Set up llama.cpp")).clicked() {
                add_llama_server(servers);
                *dismissed = true;
                changed = true;
            }
            if ui.button(lang.t("Nicht mehr zeigen", "Don't show again")).clicked() {
                *dismissed = true;
                changed = true;
            }
        });
    });
    ui.add_space(S2);
    changed
}

/// Neuen llama.cpp-Server anlegen. Rückgabe: Kennung.
pub(super) fn add_llama_server(servers: &mut Vec<LlmServer>) -> String {
    let id = config::new_server_id(servers);
    servers.push(LlmServer { id: id.clone(), name: "llama.cpp".into(), kind: ServerKind::LlamaCpp, url: String::new(), ..LlmServer::default() });
    id
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn found_models_are_added_with_their_file_and_details_come_from_the_header() {
        let d = std::env::temp_dir().join(format!("paneldeck-test-llamaui-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("Llama-3.1-8B-Instruct-Q4_K_M.gguf");
        std::fs::write(&p, gguf::tests::llama_header()).unwrap();
        let r = scan::scan(&[d.display().to_string()]);
        let mut s = LlmServer { id: "srv-ui".into(), kind: ServerKind::LlamaCpp, ..Default::default() };
        add_found(&mut s, &r.found[0]);
        add_found(&mut s, &r.found[0]);
        assert_eq!(s.model_names(), ["Llama-3.1-8B-Instruct-Q4_K_M", "Llama-3.1-8B-Instruct-Q4_K_M (2)"]);
        assert_eq!(s.info("Llama-3.1-8B-Instruct-Q4_K_M").unwrap().context_length, Some(131072));
        assert_eq!(s.model_cfg("Llama-3.1-8B-Instruct-Q4_K_M").llamacpp.unwrap().file, p.display().to_string());
        let i = lc::file_info(&s, "Llama-3.1-8B-Instruct-Q4_K_M").unwrap();
        for lang in [Lang::De, Lang::En] {
            let rows = details(&i, &p.display().to_string(), 123, lang);
            assert!(rows.iter().any(|(_, v)| v == "llama") && rows.iter().any(|(_, v)| v == "Q4_K_M") && rows.iter().any(|(_, v)| v.contains("temp 0.60")), "{rows:?}");
        }
        assert_eq!(context_label(&s, "Llama-3.1-8B-Instruct-Q4_K_M", Lang::En), "default 32K · model max. 128K");
        assert_eq!(context_label(&s, "Llama-3.1-8B-Instruct-Q4_K_M", Lang::De), "Standard 32K · Modell max. 128K");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_migration_hint_only_adds_a_new_server_and_never_converts() {
        let ctx = egui::Context::default();
        let mut servers = vec![LlmServer { id: "o".into(), name: "llama".into(), kind: ServerKind::OpenAi, url: "http://localhost:8080/v1".into(), ..Default::default() }];
        let mut dismissed = false;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                assert!(!migration_hint(ui, Lang::En, &mut servers, &mut dismissed), "nur Anzeige ohne Klick");
            });
        });
        let id = add_llama_server(&mut servers);
        assert_eq!(servers.len(), 2);
        assert_eq!((servers[0].kind, servers[0].url.as_str()), (ServerKind::OpenAi, "http://localhost:8080/v1"), "alter Eintrag unverändert");
        assert_eq!(servers.iter().find(|s| s.id == id).unwrap().kind, ServerKind::LlamaCpp);
        // Mit einem llama.cpp-Server kein Hinweis mehr
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                assert!(!migration_hint(ui, Lang::En, &mut servers, &mut dismissed));
            });
        });
    }
}
