//! macOS application integration (#415, CLAUDE.md "macOS-Regeln" 3), modelled on Ame (`RunEvent::Reopen`, quit through
//! the close guard):
//!
//! * **Quit** from Cmd+Q, *Paneldeck → Quit*, the Dock menu or a logout goes through `applicationShouldTerminate:`.
//!   Paneldeck answers "cancel" and reports [`AppRequest::Quit`]; the app then quits like *Quit* in the menu bar icon –
//!   through the same questions as closing (running processes, actions on save). Without this, `terminate:` of winit's
//!   default menu ended the process at once. A logout or shutdown is therefore held up by Paneldeck as well (as by any
//!   app that asks before quitting); it can be started again once Paneldeck has quit.
//! * **Dock click** (`applicationShouldHandleReopen:hasVisibleWindows:`): [`AppRequest::Reopen`] brings a hidden or
//!   minimized window back – winit 0.30 does not report it.
//! * **App menu:** *Settings … ⌘,* ([`AppRequest::Settings`]), *Full Screen ⌃⌘F* ([`AppRequest::FullScreen`]; the
//!   window has no green button of its own), and the items of winit's default menu (About, Services,
//!   Hide, Hide Others, Show All, Quit) get Paneldeck's name and the language of the interface ([`set_language`]).
//!   There is deliberately no Edit menu: its key equivalents (⌘C/⌘V/⌘X) would take the keys from the terminal.
//!
//! The methods are added at run time to winit's application delegate class (`class_addMethod`), after winit built its
//! menu; [`install`] runs on the first frame. Everything else is a no-op outside macOS.

/// What the user asked the application for (outside the window).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppRequest {
    Quit,
    Reopen,
    Settings,
    /// *Full Screen* (⌃⌘F): the focused window in or out of full screen.
    FullScreen,
}

#[cfg(target_os = "macos")]
pub use mac::{install, set_language, take_requests};

#[cfg(not(target_os = "macos"))]
pub fn install(_wake: impl Fn() + Send + Sync + 'static, _de: bool) {}

#[cfg(not(target_os = "macos"))]
pub fn set_language(_de: bool) {}

#[cfg(not(target_os = "macos"))]
pub fn take_requests() -> Vec<AppRequest> {
    Vec::new()
}

/// Titles of the app menu items (German, English), keyed by the action selector.
pub fn menu_title(selector: &str, de: bool) -> Option<&'static str> {
    let (d, e) = match selector {
        "orderFrontStandardAboutPanel:" => ("Über Paneldeck", "About Paneldeck"),
        "paneldeckSettings:" => ("Einstellungen …", "Settings …"),
        "paneldeckFullScreen:" => ("Vollbild", "Full Screen"),
        "hide:" => ("Paneldeck ausblenden", "Hide Paneldeck"),
        "hideOtherApplications:" => ("Andere ausblenden", "Hide Others"),
        "unhideAllApplications:" => ("Alle einblenden", "Show All"),
        "terminate:" => ("Paneldeck beenden", "Quit Paneldeck"),
        "services" => ("Dienste", "Services"),
        _ => return None,
    };
    Some(if de { d } else { e })
}

#[cfg(target_os = "macos")]
mod mac {
    use super::{menu_title, AppRequest};
    use objc2::ffi::class_addMethod;
    use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
    use objc2::{class, msg_send, sel};
    use std::ffi::{CStr, CString};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Mutex, OnceLock};

    static REQUESTS: Mutex<Vec<AppRequest>> = Mutex::new(Vec::new());
    static WAKE: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();
    static INSTALLED: AtomicBool = AtomicBool::new(false);
    static LANG_DE: AtomicBool = AtomicBool::new(false);

    fn push(r: AppRequest) {
        let mut q = REQUESTS.lock().unwrap_or_else(|e| e.into_inner());
        if !q.contains(&r) {
            q.push(r);
        }
        drop(q);
        if let Some(w) = WAKE.get() {
            w();
        }
    }

    /// Requests since the last call (each at most once).
    pub fn take_requests() -> Vec<AppRequest> {
        std::mem::take(&mut *REQUESTS.lock().unwrap_or_else(|e| e.into_inner()))
    }

    // NSTerminateCancel = 0
    extern "C-unwind" fn should_terminate(_this: *mut AnyObject, _cmd: Sel, _sender: *mut AnyObject) -> usize {
        push(AppRequest::Quit);
        0
    }

    extern "C-unwind" fn should_reopen(_this: *mut AnyObject, _cmd: Sel, _app: *mut AnyObject, _visible: bool) -> bool {
        push(AppRequest::Reopen);
        true
    }

    extern "C-unwind" fn open_settings(_this: *mut AnyObject, _cmd: Sel, _sender: *mut AnyObject) {
        push(AppRequest::Settings);
    }

    extern "C-unwind" fn full_screen(_this: *mut AnyObject, _cmd: Sel, _sender: *mut AnyObject) {
        push(AppRequest::FullScreen);
    }

    fn ns_string(s: &str) -> *mut AnyObject {
        let c = CString::new(s).unwrap_or_default();
        unsafe { msg_send![class!(NSString), stringWithUTF8String: c.as_ptr()] }
    }

    fn sel_name(s: Sel) -> String {
        s.name().to_string_lossy().into_owned()
    }

    /// Add the delegate methods and the Settings item, and translate the app menu (first frame, main thread).
    pub fn install(wake: impl Fn() + Send + Sync + 'static, de: bool) {
        if INSTALLED.swap(true, Ordering::SeqCst) {
            return;
        }
        let _ = WAKE.set(Box::new(wake));
        LANG_DE.store(de, Ordering::Relaxed);
        unsafe {
            let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
            if app.is_null() {
                return;
            }
            let delegate: *mut AnyObject = msg_send![app, delegate];
            if delegate.is_null() {
                return;
            }
            let cls = (*delegate).class() as *const AnyClass as *mut AnyClass;
            // BOOL is `signed char` on x86_64 and `bool` on arm64 (type encodings only describe the method).
            let bool_enc = if cfg!(target_arch = "x86_64") { "c" } else { "B" };
            let add = |name: &CStr, imp: Imp, types: String| {
                let types = CString::new(types).unwrap_or_default();
                class_addMethod(cls, Sel::register(name), imp, types.as_ptr());
            };
            add(c"applicationShouldTerminate:", std::mem::transmute::<_, Imp>(should_terminate as extern "C-unwind" fn(_, _, _) -> _), "Q@:@".into());
            add(
                c"applicationShouldHandleReopen:hasVisibleWindows:",
                std::mem::transmute::<_, Imp>(should_reopen as extern "C-unwind" fn(_, _, _, _) -> _),
                format!("{bool_enc}@:@{bool_enc}"),
            );
            add(c"paneldeckSettings:", std::mem::transmute::<_, Imp>(open_settings as extern "C-unwind" fn(_, _, _)), "v@:@".into());
            add(c"paneldeckFullScreen:", std::mem::transmute::<_, Imp>(full_screen as extern "C-unwind" fn(_, _, _)), "v@:@".into());

            // Settings … ⌘, and Full Screen ⌃⌘F below About (and a separator), targeted at the delegate.
            let app_menu = app_menu(app);
            if !app_menu.is_null() {
                let item: *mut AnyObject = msg_send![class!(NSMenuItem), alloc];
                let item: *mut AnyObject = msg_send![item, initWithTitle: ns_string("Settings …"), action: sel!(paneldeckSettings:), keyEquivalent: ns_string(",")];
                let _: () = msg_send![item, setTarget: delegate];
                let sep: *mut AnyObject = msg_send![class!(NSMenuItem), separatorItem];
                let n: isize = msg_send![app_menu, numberOfItems];
                let at = n.min(1);
                let _: () = msg_send![app_menu, insertItem: item, atIndex: at];
                let full: *mut AnyObject = msg_send![class!(NSMenuItem), alloc];
                let full: *mut AnyObject = msg_send![full, initWithTitle: ns_string("Full Screen"), action: sel!(paneldeckFullScreen:), keyEquivalent: ns_string("f")];
                // NSEventModifierFlagControl | NSEventModifierFlagCommand
                let _: () = msg_send![full, setKeyEquivalentModifierMask: (1usize << 18) | (1usize << 20)];
                let _: () = msg_send![full, setTarget: delegate];
                let _: () = msg_send![app_menu, insertItem: full, atIndex: at + 1];
                let _: () = msg_send![app_menu, insertItem: sep, atIndex: at + 2];
            }
        }
        set_language(de);
    }

    unsafe fn app_menu(app: *mut AnyObject) -> *mut AnyObject {
        unsafe {
            let main: *mut AnyObject = msg_send![app, mainMenu];
            if main.is_null() {
                return std::ptr::null_mut();
            }
            let n: isize = msg_send![main, numberOfItems];
            if n == 0 {
                return std::ptr::null_mut();
            }
            let first: *mut AnyObject = msg_send![main, itemAtIndex: 0isize];
            msg_send![first, submenu]
        }
    }

    /// Titles of the app menu in the language of the interface (call when it changes; cheap when unchanged).
    pub fn set_language(de: bool) {
        if !INSTALLED.load(Ordering::Relaxed) {
            return;
        }
        LANG_DE.store(de, Ordering::Relaxed);
        unsafe {
            let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
            let menu = app_menu(app);
            if menu.is_null() {
                return;
            }
            let n: isize = msg_send![menu, numberOfItems];
            for i in 0..n {
                let item: *mut AnyObject = msg_send![menu, itemAtIndex: i];
                let action: Option<Sel> = msg_send![item, action];
                let has_sub: *mut AnyObject = msg_send![item, submenu];
                let key = match action {
                    Some(a) => sel_name(a),
                    None if !has_sub.is_null() => "services".to_string(),
                    None => continue,
                };
                if let Some(t) = menu_title(&key, de) {
                    let _: () = msg_send![item, setTitle: ns_string(t)];
                    if key == "services" {
                        let _: () = msg_send![has_sub, setTitle: ns_string(t)];
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every item of the app menu has a title in both languages (CLAUDE.md rule 8).
    #[test]
    fn app_menu_titles_are_bilingual() {
        for s in ["orderFrontStandardAboutPanel:", "paneldeckSettings:", "paneldeckFullScreen:", "hide:", "hideOtherApplications:", "unhideAllApplications:", "terminate:", "services"] {
            let (de, en) = (menu_title(s, true).unwrap(), menu_title(s, false).unwrap());
            assert_ne!(de, en, "{s}");
            assert!(!de.is_empty() && !en.is_empty());
        }
        assert_eq!(menu_title("terminate:", false), Some("Quit Paneldeck"));
        assert_eq!(menu_title("nope:", true), None);
        assert!(take_requests().is_empty() || cfg!(target_os = "macos"));
    }
}
