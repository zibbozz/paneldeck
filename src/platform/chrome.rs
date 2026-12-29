//! Window chrome of the borderless main window. Windows: rounded corners and Snap Layouts (below). Other platforms:
//! `init`/`apply_corners`/`shutdown` do nothing, corners stay square, there is no system hover on the maximize button.
//!
//! Windows-Rahmen des rahmenlosen Hauptfensters (Windows 11):
//! - abgerundete Fensterecken über DWM,
//! - Snap-Layouts-Flyout am Maximieren-Knopf der eigenen Fensterleiste (Fensterprozedur meldet dort `HTMAXBUTTON`).
//!
//! Alles Übrige (Ziehen, Resize-Ränder, Doppelklick) bleibt bei egui; die Fensterleiste meldet nur das Rechteck des
//! Maximieren-Knopfes (`report_max_button`) und fragt den Hover-Zustand ab (`max_hover`), weil egui für diesen
//! Bereich keine Mausereignisse mehr bekommt (das System behandelt ihn als Nicht-Client-Bereich).
//!
//! Unterklassifizierung: bewusst `SetWindowLongPtrW(GWLP_WNDPROC)` statt `SetWindowSubclass` (comctl32). Die
//! comctl32-Funktion wird in der Version 5.82 nur über die Ordnungszahl exportiert; ohne Manifest für comctl32 v6
//! (die .exe hat keins) würde der Namensimport beim Start scheitern. `GWLP_WNDPROC` liegt in user32, ist überall
//! vorhanden, und außer winit hängt sich im Hauptfenster niemand in die Prozedur.

use eframe::egui;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering::Relaxed};

/// Ecken-Radius des Fensters in Pixeln bei 100 % Skalierung (`DWMWCP_ROUND` von Windows 11).
const CORNER_PX: f32 = 8.0;

/// Rechteck des Maximieren-Knopfes in Client-Pixeln: `[links, oben, rechts, unten]`.
static BTN: [AtomicI32; 4] = [AtomicI32::new(0), AtomicI32::new(0), AtomicI32::new(0), AtomicI32::new(0)];
static BTN_VALID: AtomicBool = AtomicBool::new(false);
/// Zeiger steht (laut Nachrichten des Systems) auf dem Maximieren-Knopf.
static HOVER: AtomicBool = AtomicBool::new(false);
/// Linke Maustaste wurde auf dem Knopf gedrückt (Klick wird erst beim Loslassen ausgeführt).
#[cfg_attr(not(windows), allow(dead_code))]
static PRESSED: AtomicBool = AtomicBool::new(false);
/// Fensterecken sind tatsächlich rund (DWM hat das Attribut angenommen; unter Windows 10 nicht).
static ROUNDED: AtomicBool = AtomicBool::new(false);
/// #480: Rahmen-Abhilfe aktiv (Titelleisten-Stile entfernt, maximiert auf den Arbeitsbereich begrenzt).
static FRAME_FIX: AtomicBool = AtomicBool::new(false);

// ------------------------------------------------------------------ reine Hilfsfunktionen

/// Rechteck in egui-Punkten → Client-Pixel `[links, oben, rechts, unten]`; `inset_top_right` (Punkte) lässt oben und rechts
/// den Resize-Rand des Fensters frei. Links/oben werden abgerundet, rechts/unten aufgerundet (Treffer im Zweifel großzügig).
pub fn rect_to_px(min: (f32, f32), max: (f32, f32), ppp: f32, inset_top_right: f32) -> [i32; 4] {
    let l = (min.0 * ppp).floor() as i32;
    let t = ((min.1 + inset_top_right) * ppp).ceil() as i32;
    let r = ((max.0 - inset_top_right) * ppp).floor() as i32;
    let b = (max.1 * ppp).ceil() as i32;
    [l, t, r, b]
}

/// Liegt der Client-Punkt im Rechteck (links/oben eingeschlossen, rechts/unten ausgeschlossen)?
#[cfg_attr(not(windows), allow(dead_code))]
pub fn contains(r: [i32; 4], x: i32, y: i32) -> bool {
    r[2] > r[0] && r[3] > r[1] && x >= r[0] && x < r[2] && y >= r[1] && y < r[3]
}

/// Ecken-Radius in egui-Punkten: Windows skaliert ihn mit der Bildschirm-DPI (nicht mit dem Zoom der Oberfläche).
pub fn corner_radius_pts(zoom: f32, rounded: bool, maximized: bool) -> f32 {
    if !rounded || maximized {
        0.0
    } else {
        CORNER_PX / zoom.max(0.1)
    }
}

/// Aus `lParam` von `WM_NCHITTEST` die Bildschirmkoordinaten holen (vorzeichenbehaftete 16-Bit-Werte).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn point_from_lparam(lp: isize) -> (i32, i32) {
    ((lp & 0xffff) as u16 as i16 as i32, ((lp >> 16) & 0xffff) as u16 as i16 as i32)
}

/// #480: Lage und Größe eines maximierten Fensters ohne Titelleisten-Stil, relativ zum Monitor (`MINMAXINFO.ptMaxPosition`/
/// `ptMaxSize`): der Arbeitsbereich, damit die Taskleiste frei bleibt. Rechtecke als `[links, oben, rechts, unten]`.
/// `autohide` = an diesem Rand (links, oben, rechts, unten) liegt eine automatisch ausgeblendete Taskleiste: dort 2 Pixel
/// frei lassen, sonst ließe sie sich mit der Maus nicht mehr einblenden.
pub fn max_rect(monitor: [i32; 4], work: [i32; 4], autohide: [bool; 4]) -> ((i32, i32), (i32, i32)) {
    let mut w = work;
    if autohide[0] {
        w[0] += 2;
    }
    if autohide[1] {
        w[1] += 2;
    }
    if autohide[2] {
        w[2] -= 2;
    }
    if autohide[3] {
        w[3] -= 2;
    }
    ((w[0] - monitor[0], w[1] - monitor[1]), ((w[2] - w[0]).max(1), (w[3] - w[1]).max(1)))
}

/// #480: Rahmen-Abhilfe einschalten? `env` = `PANELDECK_FRAME_FIX` (nur zum Testen: `1` erzwingt, `0` schaltet ab); sonst
/// nur, wenn das System keine runden Ecken kennt (Windows 10 – dort tritt der Versatz auf, Windows 11 braucht die Stile
/// für Snap-Layouts und Animationen).
pub fn frame_fix_wanted(env: Option<&str>, rounded: bool) -> bool {
    match env {
        Some("1") => true,
        Some("0") => false,
        _ => !rounded,
    }
}

// ------------------------------------------------------------------ Schnittstelle zur Fensterleiste

/// Rechteck des Maximieren-Knopfes (egui-Punkte) melden; jedes Frame aufrufen. Ohne aktives Subclass wirkungslos.
pub fn report_max_button(rect: egui::Rect, ppp: f32, inset_top_right: f32) {
    let px = rect_to_px((rect.min.x, rect.min.y), (rect.max.x, rect.max.y), ppp, inset_top_right);
    for (a, v) in BTN.iter().zip(px) {
        a.store(v, Relaxed);
    }
    BTN_VALID.store(true, Relaxed);
}

/// Zeigt der Zeiger laut System auf den Maximieren-Knopf? (egui sieht dort keine Mausereignisse.)
pub fn max_hover() -> bool {
    HOVER.load(Relaxed)
}

/// Sind die Fensterecken rund?
pub fn rounded() -> bool {
    ROUNDED.load(Relaxed)
}

// ------------------------------------------------------------------ Windows

#[cfg(windows)]
mod imp {
    use super::*;
    use std::sync::atomic::AtomicIsize;
    use std::sync::OnceLock;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
    use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT};
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    /// Ursprüngliche Fensterprozedur (von winit); 0 = nicht installiert.
    static OLD_PROC: AtomicIsize = AtomicIsize::new(0);
    static HWND_MAIN: AtomicIsize = AtomicIsize::new(0);
    static CTX: OnceLock<egui::Context> = OnceLock::new();

    fn repaint() {
        if let Some(c) = CTX.get() {
            c.request_repaint();
        }
    }

    /// Fensterprozedur des Hauptfensters. Darf nie paniken (die App läuft mit `panic = "abort"`): nur Atomics, keine
    /// `unwrap`/Indexzugriffe. Alles, was nicht den Maximieren-Knopf betrifft, geht unverändert an winit weiter.
    unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        let old = OLD_PROC.load(Relaxed);
        // SAFETY: `old` ist der von `SetWindowLongPtrW` gelieferte vorherige Prozedur-Zeiger (oder 0 = None).
        let old_fn: WNDPROC = unsafe { std::mem::transmute::<isize, WNDPROC>(old) };
        // SAFETY (alle Aufrufe unten): `hwnd` ist das Fenster, dem diese Prozedur gehört; Zeiger zeigen auf lokale Werte.
        unsafe {
            match msg {
                WM_NCHITTEST => {
                    let r = CallWindowProcW(old_fn, hwnd, msg, wp, lp);
                    // Nur dort eingreifen, wo winit „Client“ meldet (Ränder/Resize bleiben unberührt).
                    if r == HTCLIENT as LRESULT && BTN_VALID.load(Relaxed) {
                        let (x, y) = point_from_lparam(lp);
                        let mut pt = POINT { x, y };
                        if ScreenToClient(hwnd, &mut pt) != 0 && !is_iconic(hwnd) {
                            let rect = [BTN[0].load(Relaxed), BTN[1].load(Relaxed), BTN[2].load(Relaxed), BTN[3].load(Relaxed)];
                            if contains(rect, pt.x, pt.y) {
                                return HTMAXBUTTON as LRESULT;
                            }
                        }
                    }
                    return r;
                }
                WM_NCMOUSEMOVE => {
                    if wp == HTMAXBUTTON as WPARAM {
                        if !HOVER.swap(true, Relaxed) {
                            repaint();
                        }
                        // Ohne eigene Verfolgung käme kein WM_NCMOUSELEAVE.
                        let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE | TME_NONCLIENT, hwndTrack: hwnd, dwHoverTime: 0 };
                        TrackMouseEvent(&mut t);
                    } else if HOVER.swap(false, Relaxed) {
                        repaint();
                    }
                }
                WM_NCMOUSELEAVE => {
                    PRESSED.store(false, Relaxed);
                    if HOVER.swap(false, Relaxed) {
                        repaint();
                    }
                }
                WM_MOUSEMOVE => {
                    // Zeiger ist in den Client-Bereich zurückgekehrt.
                    if HOVER.swap(false, Relaxed) {
                        repaint();
                    }
                }
                WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if wp == HTMAXBUTTON as WPARAM => {
                    // Standardverhalten (Tracking-Schleife) vermeiden; geklickt wird beim Loslassen.
                    PRESSED.store(true, Relaxed);
                    return 0;
                }
                WM_NCLBUTTONUP if wp == HTMAXBUTTON as WPARAM => {
                    if PRESSED.swap(false, Relaxed) {
                        let cmd = if IsZoomed(hwnd) != 0 { SC_RESTORE } else { SC_MAXIMIZE };
                        // Post statt Send: die Größenänderung läuft nach dem Verlassen dieser Prozedur.
                        PostMessageW(hwnd, WM_SYSCOMMAND, cmd as WPARAM, 0);
                    }
                    return 0;
                }
                WM_GETMINMAXINFO if FRAME_FIX.load(Relaxed) => {
                    // Erst winit (Mindest-/Höchstgröße), dann die maximierte Lage auf den Arbeitsbereich setzen: ohne
                    // `WS_CAPTION` würde Windows sonst über den ganzen Monitor maximieren und die Taskleiste verdecken.
                    let r = CallWindowProcW(old_fn, hwnd, msg, wp, lp);
                    let mmi = lp as *mut MINMAXINFO;
                    if !mmi.is_null() {
                        if let Some((pos, size)) = max_placement(hwnd) {
                            (*mmi).ptMaxPosition = POINT { x: pos.0, y: pos.1 };
                            (*mmi).ptMaxSize = POINT { x: size.0, y: size.1 };
                        }
                    }
                    return r;
                }
                WM_NCDESTROY => {
                    reset_state();
                    if old != 0 {
                        SetWindowLongPtrW(hwnd, GWLP_WNDPROC, old);
                    }
                }
                _ => {}
            }
            CallWindowProcW(old_fn, hwnd, msg, wp, lp)
        }
    }

    fn reset_state() {
        BTN_VALID.store(false, Relaxed);
        HOVER.store(false, Relaxed);
        PRESSED.store(false, Relaxed);
    }

    /// Minimiert (z. B. im Tray versteckt) gibt es keinen Knopf.
    unsafe fn is_iconic(hwnd: HWND) -> bool {
        // SAFETY: reine Abfrage auf das eigene Fenster.
        unsafe { IsIconic(hwnd) != 0 }
    }

    fn proc_addr() -> isize {
        proc as *const () as usize as isize
    }

    pub fn init(hwnd: isize, ctx: &egui::Context) {
        let _ = CTX.set(ctx.clone());
        apply_corners(hwnd);
        if OLD_PROC.load(Relaxed) != 0 {
            return;
        }
        let h = hwnd as HWND;
        HWND_MAIN.store(hwnd, Relaxed);
        // SAFETY: `h` ist das Hauptfenster (Aufruf im UI-Thread, der es erzeugt hat); `proc` hat die passende Signatur.
        let old = unsafe { SetWindowLongPtrW(h, GWLP_WNDPROC, proc_addr()) };
        OLD_PROC.store(old, Relaxed);
    }

    /// Abgerundete Ecken verlangen; unter Windows 10 lehnt DWM das Attribut ab (dann bleibt es still bei eckig).
    pub fn apply_corners(hwnd: isize) {
        const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
        const DWMWCP_ROUND: i32 = 2;
        let pref: i32 = DWMWCP_ROUND;
        // SAFETY: `pref` lebt über den Aufruf; die Größe stimmt mit dem Attributtyp (DWORD) überein.
        let hr = unsafe { DwmSetWindowAttribute(hwnd as HWND, DWMWA_WINDOW_CORNER_PREFERENCE, (&pref as *const i32).cast(), 4) };
        ROUNDED.store(hr >= 0, Relaxed);
    }

    /// #480: winit gibt einem rahmenlosen Fenster trotzdem `WS_CAPTION | WS_BORDER` (rust-windowing/winit#2419). Auf
    /// manchen Windows-10-Systemen reserviert DWM diesen Rahmen für die Zeichenfläche: der Inhalt erscheint um Titel- und
    /// Randhöhe nach unten verschoben (oben ein durchsichtiger Streifen), die Mauskoordinaten bleiben aber am
    /// Client-Bereich – Klicks landen über den Knöpfen. Abhilfe: beide Stile entfernen und den Rahmen neu berechnen lassen.
    /// winit setzt sie bei Maximieren/Wiederherstellen erneut, darum jedes Frame aufrufen (kostet nur ein `GetWindowLongPtrW`).
    pub fn frame_guard() {
        static WANTED: OnceLock<bool> = OnceLock::new();
        let hw = HWND_MAIN.load(Relaxed);
        if hw == 0 || OLD_PROC.load(Relaxed) == 0 {
            return;
        }
        let wanted = *WANTED.get_or_init(|| frame_fix_wanted(std::env::var("PANELDECK_FRAME_FIX").ok().as_deref(), ROUNDED.load(Relaxed)));
        if !wanted {
            return;
        }
        FRAME_FIX.store(true, Relaxed);
        let h = hw as HWND;
        // SAFETY: Abfrage und Änderung der Stile des eigenen Hauptfensters im UI-Thread; `SetWindowPos` ändert nur den Rahmen.
        unsafe {
            let style = GetWindowLongPtrW(h, GWL_STYLE);
            let bad = WS_CAPTION as isize; // = WS_BORDER | WS_DLGFRAME
            if style & bad != 0 {
                SetWindowLongPtrW(h, GWL_STYLE, style & !bad);
                SetWindowPos(h, std::ptr::null_mut(), 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER);
                // Schon maximiert: Lage neu setzen lassen (sonst bliebe es bis zum nächsten Maximieren über der Taskleiste).
                if IsZoomed(h) != 0 {
                    if let Some(mon) = monitor_of(h) {
                        let (pos, size) = max_rect_now(&mon);
                        SetWindowPos(h, std::ptr::null_mut(), mon.rcMonitor.left + pos.0, mon.rcMonitor.top + pos.1, size.0, size.1, SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER);
                    }
                }
            }
        }
    }

    unsafe fn monitor_of(h: HWND) -> Option<windows_sys::Win32::Graphics::Gdi::MONITORINFO> {
        use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
        // SAFETY: `mi` ist ein lokaler, richtig dimensionierter Wert.
        unsafe {
            let mut mi: MONITORINFO = std::mem::zeroed();
            mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            (GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut mi) != 0).then_some(mi)
        }
    }

    fn rect4(r: &windows_sys::Win32::Foundation::RECT) -> [i32; 4] {
        [r.left, r.top, r.right, r.bottom]
    }

    /// Ränder des Monitors mit automatisch ausgeblendeter Taskleiste (links, oben, rechts, unten).
    fn autohide_edges(mon: &windows_sys::Win32::Graphics::Gdi::MONITORINFO) -> [bool; 4] {
        use windows_sys::Win32::UI::Shell::{SHAppBarMessage, ABE_BOTTOM, ABE_LEFT, ABE_RIGHT, ABE_TOP, ABM_GETAUTOHIDEBAREX, APPBARDATA};
        let mut out = [false; 4];
        for (i, edge) in [ABE_LEFT, ABE_TOP, ABE_RIGHT, ABE_BOTTOM].into_iter().enumerate() {
            // SAFETY: `abd` ist lokal und vollständig initialisiert; die Abfrage ändert nichts.
            let hit = unsafe {
                let mut abd: APPBARDATA = std::mem::zeroed();
                abd.cbSize = std::mem::size_of::<APPBARDATA>() as u32;
                abd.uEdge = edge;
                abd.rc = mon.rcMonitor;
                SHAppBarMessage(ABM_GETAUTOHIDEBAREX, &mut abd) != 0
            };
            out[i] = hit;
        }
        out
    }

    fn max_rect_now(mon: &windows_sys::Win32::Graphics::Gdi::MONITORINFO) -> ((i32, i32), (i32, i32)) {
        max_rect(rect4(&mon.rcMonitor), rect4(&mon.rcWork), autohide_edges(mon))
    }

    unsafe fn max_placement(h: HWND) -> Option<((i32, i32), (i32, i32))> {
        // SAFETY: siehe `monitor_of`.
        unsafe { monitor_of(h) }.map(|m| max_rect_now(&m))
    }

    pub fn shutdown() {
        let hwnd = HWND_MAIN.load(Relaxed);
        let old = OLD_PROC.load(Relaxed);
        if hwnd == 0 || old == 0 {
            return;
        }
        let h = hwnd as HWND;
        // SAFETY: nur zurückschreiben, wenn unsere Prozedur noch ganz oben hängt; sonst bliebe ein fremdes Subclass
        // hinter uns verwaist. Dann bleibt `proc` installiert und reicht alles unverändert durch (OLD_PROC bleibt gesetzt).
        unsafe {
            if GetWindowLongPtrW(h, GWLP_WNDPROC) == proc_addr() {
                SetWindowLongPtrW(h, GWLP_WNDPROC, old);
                OLD_PROC.store(0, Relaxed);
            }
        }
        reset_state();
    }
}

#[cfg(windows)]
pub use imp::{apply_corners, frame_guard, init, shutdown};

#[cfg(not(windows))]
pub fn init(_hwnd: isize, _ctx: &egui::Context) {}
#[cfg(not(windows))]
pub fn apply_corners(_hwnd: isize) {}
#[cfg(not(windows))]
pub fn shutdown() {}
#[cfg(not(windows))]
pub fn frame_guard() {}

// ------------------------------------------------------------------ Rahmen des Fensters

/// Zeichnet das System die Fensterknöpfe (macOS: Ampel links), oder zeichnet Paneldeck sie selbst (rechts)?
pub const NATIVE_BUTTONS: bool = cfg!(target_os = "macos");

/// Rahmen der Hub-Fenster. Windows/Linux: rahmenlos, alles zeichnet `titlebar`. macOS (#415): ein echtes Mac-Fenster mit
/// Ampel, Schatten, runden Ecken und Rändern zum Ziehen vom System; die Titelleiste ist durchsichtig, und unsere Leiste
/// liegt darunter (`fullSizeContentView`).
pub fn frame(b: egui::ViewportBuilder) -> egui::ViewportBuilder {
    if NATIVE_BUTTONS {
        b.with_decorations(true).with_fullsize_content_view(true).with_titlebar_shown(false).with_title_shown(false)
    } else {
        b.with_decorations(false)
    }
}

/// Platz links für die Ampel in Punkten von macOS, solange ihre Lage noch nicht gemessen ist.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const LIGHTS_WIDTH: f32 = 78.0;

/// Linke Kante des Inhalts der Fensterleiste (egui-Punkte): hinter der Ampel, im Vollbild ohne sie; `lights` = rechte
/// Kante der Ampel in Punkten von macOS, `None` = Paneldeck zeichnet die Knöpfe selbst (rechts).
pub fn bar_left(lights: Option<f32>, fullscreen: bool, zoom: f32) -> f32 {
    match lights {
        Some(w) if !fullscreen => w / zoom.max(0.1),
        _ => 0.0,
    }
}

/// Ampel aller Hub-Fenster mittig in die Leiste der Höhe `bar` (Punkte von macOS) setzen; liefert ihre rechte Kante samt
/// Abstand. Jedes Bild aufrufen: macOS setzt die Knöpfe nach Größenänderungen und Vollbild zurück.
#[cfg(target_os = "macos")]
pub fn place_lights(bar: f32) -> Option<f32> {
    use objc2::encode::{Encode, Encoding};
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    // CGRect/CGPoint/CGSize
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Pt(f64, f64);
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Sz(f64, f64);
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Rc(Pt, Sz);
    unsafe impl Encode for Pt {
        const ENCODING: Encoding = Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]);
    }
    unsafe impl Encode for Sz {
        const ENCODING: Encoding = Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING]);
    }
    unsafe impl Encode for Rc {
        const ENCODING: Encoding = Encoding::Struct("CGRect", &[Pt::ENCODING, Sz::ENCODING]);
    }
    const FULLSCREEN: usize = 1 << 14;
    const FULL_SIZE_CONTENT: usize = 1 << 15;
    let bar = bar as f64;
    let mut right = LIGHTS_WIDTH;
    // SAFETY: AppKit on the main thread (egui draws there); every object is checked for null before it is used.
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let windows: *mut AnyObject = if app.is_null() { std::ptr::null_mut() } else { msg_send![app, windows] };
        let n: usize = if windows.is_null() { 0 } else { msg_send![windows, count] };
        for i in 0..n {
            let win: *mut AnyObject = msg_send![windows, objectAtIndex: i];
            let mask: usize = msg_send![win, styleMask];
            if mask & FULL_SIZE_CONTENT == 0 || mask & FULLSCREEN != 0 {
                continue; // settings and dialogs have a normal title bar; in full screen macOS places the buttons
            }
            let buttons: [*mut AnyObject; 3] = std::array::from_fn(|k| msg_send![win, standardWindowButton: k]);
            if buttons.iter().any(|b| b.is_null()) {
                continue;
            }
            let title: *mut AnyObject = msg_send![buttons[0], superview];
            let container: *mut AnyObject = if title.is_null() { std::ptr::null_mut() } else { msg_send![title, superview] };
            if container.is_null() {
                continue;
            }
            let wf: Rc = msg_send![win, frame];
            let mut cf: Rc = msg_send![container, frame];
            if (cf.1.1 - bar).abs() > 0.5 || (cf.0.1 - (wf.1.1 - bar)).abs() > 0.5 {
                cf.1.1 = bar;
                cf.0.1 = wf.1.1 - bar;
                let _: () = msg_send![container, setFrame: cf];
            }
            let tf: Rc = msg_send![title, frame];
            for b in buttons {
                let f: Rc = msg_send![b, frame];
                let y = ((tf.1.1 - f.1.1) / 2.0).round();
                if (f.0.1 - y).abs() > 0.5 {
                    let _: () = msg_send![b, setFrameOrigin: Pt(f.0.0, y)];
                }
                right = (f.0.0 + f.1.0) as f32 + 12.0;
            }
        }
    }
    Some(right)
}
#[cfg(not(target_os = "macos"))]
pub fn place_lights(_bar: f32) -> Option<f32> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #415: Mac-Fenster mit Ampel vom System, sonst rahmenlos; die Leiste beginnt hinter der Ampel, im Vollbild ganz links.
    #[test]
    fn mac_windows_use_the_traffic_lights() {
        let b = frame(egui::ViewportBuilder::default());
        assert_eq!(b.decorations, Some(NATIVE_BUTTONS));
        assert_eq!(b.fullsize_content_view, NATIVE_BUTTONS.then_some(true));
        assert_eq!(bar_left(Some(78.0), false, 1.0), 78.0);
        assert_eq!(bar_left(Some(78.0), false, 2.0), 39.0, "die Ampel wächst nicht mit dem Zoom");
        assert_eq!(bar_left(Some(78.0), true, 1.0), 0.0);
        assert_eq!(bar_left(None, false, 1.0), 0.0);
    }

    #[test]
    fn rect_conversion_scales_and_insets() {
        // 100 %: Punkte = Pixel
        assert_eq!(rect_to_px((1000.0, 0.0), (1046.0, 34.0), 1.0, 0.0), [1000, 0, 1046, 34]);
        // Resize-Rand 6 Punkte oben und rechts frei lassen
        assert_eq!(rect_to_px((1000.0, 0.0), (1046.0, 34.0), 1.0, 6.0), [1000, 6, 1040, 34]);
        // 150 %: Pixel = Punkte * 1,5 (links abrunden, rechts abrunden nach dem Inset, unten aufrunden)
        assert_eq!(rect_to_px((100.5, 0.0), (146.5, 34.0), 1.5, 0.0), [150, 0, 219, 51]);
    }

    #[test]
    fn hit_test_is_half_open_and_ignores_empty_rects() {
        let r = [100, 0, 146, 34];
        assert!(contains(r, 100, 0));
        assert!(contains(r, 145, 33));
        assert!(!contains(r, 146, 10));
        assert!(!contains(r, 120, 34));
        assert!(!contains(r, 99, 10));
        assert!(!contains([10, 10, 10, 20], 10, 15), "leeres Rechteck trifft nie");
        assert!(!contains([0, 0, 0, 0], 0, 0));
    }

    #[test]
    fn lparam_screen_coordinates_are_signed() {
        assert_eq!(point_from_lparam((20 << 16) | 10), (10, 20));
        // negative Koordinaten (Monitor links/oberhalb des Hauptmonitors)
        assert_eq!(point_from_lparam(((-5i16 as u16 as isize) << 16) | (-300i16 as u16 as isize)), (-300, -5));
    }

    #[test]
    fn maximized_window_keeps_the_taskbar_free() {
        // Taskleiste unten (40 px), Hauptmonitor
        assert_eq!(max_rect([0, 0, 1920, 1080], [0, 0, 1920, 1040], [false; 4]), ((0, 0), (1920, 1040)));
        // zweiter Monitor rechts, Taskleiste links: Lage relativ zum Monitor
        assert_eq!(max_rect([1920, 0, 3840, 1080], [1980, 0, 3840, 1080], [false; 4]), ((60, 0), (1860, 1080)));
        // automatisch ausgeblendete Taskleiste unten: 2 px frei
        assert_eq!(max_rect([0, 0, 1920, 1080], [0, 0, 1920, 1080], [false, false, false, true]), ((0, 0), (1920, 1078)));
        // Monitor mit negativen Koordinaten (links vom Hauptmonitor)
        assert_eq!(max_rect([-2560, 0, 0, 1440], [-2560, 0, 0, 1400], [false; 4]), ((0, 0), (2560, 1400)));
    }

    #[test]
    fn frame_fix_only_on_windows_10_unless_forced() {
        assert!(frame_fix_wanted(None, false), "Windows 10 (keine runden Ecken)");
        assert!(!frame_fix_wanted(None, true), "Windows 11");
        assert!(frame_fix_wanted(Some("1"), true));
        assert!(!frame_fix_wanted(Some("0"), false));
        assert!(!frame_fix_wanted(Some("x"), true));
    }

    #[test]
    fn corner_radius_follows_dpi_not_zoom_and_vanishes_when_maximized() {
        assert_eq!(corner_radius_pts(1.0, true, false), 8.0);
        assert_eq!(corner_radius_pts(2.0, true, false), 4.0);
        assert_eq!(corner_radius_pts(1.0, true, true), 0.0);
        assert_eq!(corner_radius_pts(1.0, false, false), 0.0);
    }
}
