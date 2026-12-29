//! Gemerkte Größen ziehbarer Bereiche (#452, ab 3.5.1) und die Lage des Hauptfensters. Beides steht in `settings.json`
//! (`panel_sizes`, `main_window`) und gilt damit auch mit „Sitzungen merken“ aus – es sind reine Darstellungswerte, keine
//! Sitzungsdaten. Die Bereiche (Dateibaum rechts, Ticket-Seitenfenster, Zeit-Detailbereich, Problem-/Verweisliste des
//! Editors) lesen ihren Wert beim Zeichnen ([`get`]) und melden eine geänderte Größe ([`put`]); der Hub übernimmt den Stand
//! in die Einstellungen ([`take_changed`]) und schreibt sie wie alle Einstellungen (alle 60 s und beim Beenden).
//!
//! Bei geänderter Monitorgröße oder Skalierung wird jeder Wert beim Lesen auf den erlaubten Bereich des Bereichs und auf
//! einen Anteil des verfügbaren Platzes begrenzt ([`fit`]); die Fensterlage passt `fit_window` an die Monitore an.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Mutex;

/// Größte gemerkte Größe (Punkte) – größere Werte sind Müll aus einer von Hand bearbeiteten Datei.
const MAX_STORED: f32 = 4000.0;
/// Kleinste gemerkte Größe (Punkte).
const MIN_STORED: f32 = 40.0;

static STORE: Mutex<Option<State>> = Mutex::new(None);

#[derive(Default)]
struct State {
    map: BTreeMap<String, f32>,
    changed: bool,
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let mut g = STORE.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(State::default))
}

/// Gespeicherte Größen übernehmen (beim Start, aus `settings.json`).
pub fn load(map: &BTreeMap<String, f32>) {
    with(|s| {
        s.map = map.clone();
        s.changed = false;
    });
}

/// Gemerkte Größe von `key` (Punkte), falls vorhanden und brauchbar.
pub fn stored(key: &str) -> Option<f32> {
    with(|s| s.map.get(key).copied()).filter(|v| v.is_finite() && *v >= MIN_STORED)
}

/// Größe für `key`: die gemerkte, sonst `default`, begrenzt auf `lo..=hi` und höchstens `max_share` (0–1) von `avail`
/// (Platz, den der Bereich zusammen mit dem Rest der Oberfläche teilt; `avail <= 0` = unbekannt).
pub fn get(key: &str, default: f32, lo: f32, hi: f32, avail: f32, max_share: f32) -> f32 {
    fit(stored(key).unwrap_or(default), lo, hi, avail, max_share)
}

/// Wert auf den erlaubten Bereich und den Platz begrenzen (nie unter `lo`).
pub fn fit(v: f32, lo: f32, hi: f32, avail: f32, max_share: f32) -> f32 {
    let v = if v.is_finite() { v } else { lo };
    let cap = if avail.is_finite() && avail > 0.0 { hi.min((avail * max_share).max(lo)) } else { hi };
    v.clamp(lo, cap.max(lo))
}

/// Geänderte Größe merken (Änderungen unter einem halben Punkt zählen nicht).
pub fn put(key: &str, v: f32) {
    if !v.is_finite() || !(MIN_STORED..=MAX_STORED).contains(&v) {
        return;
    }
    with(|s| {
        if s.map.get(key).is_none_or(|old| (old - v).abs() > 0.5) {
            s.map.insert(key.to_string(), v);
            s.changed = true;
        }
    });
}

/// Hat sich seit dem letzten Aufruf etwas geändert? Dann der neue Stand für `settings.json`.
pub fn take_changed() -> Option<BTreeMap<String, f32>> {
    with(|s| std::mem::take(&mut s.changed).then(|| s.map.clone()))
}

/// Gelesene Größen bereinigen: nur endliche Werte im erlaubten Bereich, höchstens 64 Einträge.
pub fn sanitize(map: &mut BTreeMap<String, f32>) {
    map.retain(|k, v| !k.is_empty() && k.len() <= 64 && v.is_finite() && (MIN_STORED..=MAX_STORED).contains(v));
    while map.len() > 64 {
        if let Some(k) = map.keys().next_back().cloned() {
            map.remove(&k);
        }
    }
}

/// Lage des Hauptfensters (Punkte; `ppp` = Pixel je Punkt beim Speichern, für den Abgleich mit den Monitoren).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct MainWindow {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    #[serde(default)]
    pub maximized: bool,
    #[serde(default = "one")]
    pub ppp: f32,
}

fn one() -> f32 {
    1.0
}

impl MainWindow {
    /// Nur brauchbare Werte (endlich, sinnvolle Größe, Lage nicht „außerhalb“ wie bei einem minimierten Fenster).
    pub fn valid(&self) -> bool {
        [self.x, self.y, self.w, self.h, self.ppp].iter().all(|v| v.is_finite()) && self.w >= 320.0 && self.h >= 200.0 && self.w <= 20000.0 && self.h <= 20000.0 && self.x > -20000.0 && self.y > -20000.0 && self.x < 40000.0 && self.y < 40000.0 && self.ppp > 0.0 && self.ppp <= 8.0
    }
}

/// Neue Lage des Hauptfensters zum Merken, oder `None` (nichts zu ändern). `outer_min`/`inner_size` in egui-Punkten,
/// `zoom` = Zoomfaktor der Ansicht (logische Einheiten je egui-Punkt; gespeichert wird in logischen Einheiten, wie sie
/// `ViewportBuilder` beim Start erwartet), `native` = physische Pixel je logischer Einheit (Bildschirmskalierung). Ein minimiertes oder
/// verstecktes Fenster ändert nichts; ein maximiertes behält die letzte normale Lage und setzt nur `maximized`.
pub fn window_to_save(prev: Option<MainWindow>, outer_min: Option<(f32, f32)>, inner_size: Option<(f32, f32)>, maximized: bool, minimized: bool, zoom: f32, native: f32) -> Option<MainWindow> {
    if minimized {
        return None;
    }
    let z = if zoom.is_finite() && zoom > 0.0 { zoom } else { 1.0 };
    let native = if native.is_finite() && native > 0.0 { native } else { 1.0 };
    let next = if maximized {
        match prev {
            Some(p) => MainWindow { maximized: true, ..p },
            None => {
                let ((x, y), (w, h)) = (outer_min?, inner_size?);
                MainWindow { x: x * z, y: y * z, w: w * z, h: h * z, maximized: true, ppp: native }
            }
        }
    } else {
        let ((x, y), (w, h)) = (outer_min?, inner_size?);
        MainWindow { x: x * z, y: y * z, w: w * z, h: h * z, maximized: false, ppp: native }
    };
    (next.valid() && prev != Some(next)).then_some(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_clamped_to_range_and_space() {
        assert_eq!(fit(900.0, 180.0, 520.0, 0.0, 0.5), 520.0);
        assert_eq!(fit(50.0, 180.0, 520.0, 0.0, 0.5), 180.0);
        // kleines Fenster: höchstens die Hälfte des Platzes, nie unter dem Minimum
        assert_eq!(fit(500.0, 180.0, 520.0, 700.0, 0.5), 350.0);
        assert_eq!(fit(500.0, 180.0, 520.0, 200.0, 0.5), 180.0);
        assert_eq!(fit(f32::NAN, 180.0, 520.0, 700.0, 0.5), 180.0);
    }

    #[test]
    fn put_remembers_once_and_reports_changes() {
        load(&BTreeMap::new());
        assert!(take_changed().is_none());
        put("t_a", 300.0);
        put("t_a", 300.2);
        put("t_bad", f32::NAN);
        put("t_bad2", 5.0);
        let m = take_changed().expect("geändert");
        assert_eq!(m.get("t_a"), Some(&300.0));
        assert!(!m.contains_key("t_bad") && !m.contains_key("t_bad2"));
        assert!(take_changed().is_none());
        assert_eq!(stored("t_a"), Some(300.0));
        put("t_a", 320.0);
        assert!(take_changed().is_some());
        load(&BTreeMap::new());
    }

    #[test]
    fn sanitize_drops_garbage() {
        let mut m: BTreeMap<String, f32> = [("a".to_string(), 300.0), ("b".to_string(), f32::INFINITY), ("c".to_string(), 3.0), (String::new(), 100.0), ("d".to_string(), 99999.0)].into_iter().collect();
        sanitize(&mut m);
        assert_eq!(m.keys().cloned().collect::<Vec<_>>(), vec!["a".to_string()]);
    }

    #[test]
    fn window_is_tracked_but_not_while_minimized_or_maximized() {
        let a = window_to_save(None, Some((100.0, 50.0)), Some((1200.0, 800.0)), false, false, 1.0, 1.5).expect("neu");
        assert_eq!((a.x, a.y, a.w, a.h, a.maximized, a.ppp), (100.0, 50.0, 1200.0, 800.0, false, 1.5));
        assert!(window_to_save(Some(a), Some((100.0, 50.0)), Some((1200.0, 800.0)), false, false, 1.0, 1.5).is_none(), "unverändert");
        assert!(window_to_save(Some(a), Some((-32000.0, -32000.0)), Some((160.0, 28.0)), false, true, 1.0, 1.5).is_none(), "minimiert");
        assert!(window_to_save(Some(a), Some((-32000.0, -32000.0)), Some((160.0, 28.0)), false, false, 1.0, 1.5).is_none(), "ungültige Lage");
        let m = window_to_save(Some(a), Some((0.0, 0.0)), Some((1920.0, 1000.0)), true, false, 1.0, 1.5).expect("maximiert");
        assert!(m.maximized && (m.x, m.w) == (100.0, 1200.0), "die normale Lage bleibt erhalten");
        // Zoom (Ansicht 125 %): logische Einheiten = Punkte * Zoom.
        let z = window_to_save(None, Some((80.0, 40.0)), Some((1000.0, 640.0)), false, false, 1.25, 1.0).unwrap();
        assert_eq!((z.x, z.y, z.w, z.h), (100.0, 50.0, 1250.0, 800.0));
    }

    #[test]
    fn window_validity() {
        let ok = MainWindow { x: 10.0, y: 20.0, w: 1200.0, h: 800.0, maximized: false, ppp: 1.5 };
        assert!(ok.valid());
        assert!(!MainWindow { x: -32000.0, ..ok }.valid(), "minimiertes Fenster meldet -32000");
        assert!(!MainWindow { w: 10.0, ..ok }.valid());
        assert!(!MainWindow { h: f32::NAN, ..ok }.valid());
        let back: MainWindow = serde_json::from_str(r#"{"x":1,"y":2,"w":900,"h":600}"#).unwrap();
        assert_eq!((back.maximized, back.ppp), (false, 1.0));
    }
}
