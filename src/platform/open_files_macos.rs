//! Receive `application:openURLs:` without a further crate, through the Objective-C runtime (#464).
//!
//! winit registers its own application delegate and has no handler for opened files. When AppKit posts
//! `NSApplicationWillFinishLaunchingNotification` (the delegate is set, the open event is not yet delivered), the method
//! is added to the delegate's class. `class_addMethod` never replaces an existing method, so a later winit that handles
//! the event itself keeps its own.
//!
//! Only `std` is used, so the file can be type-checked for Apple targets on any host
//! (`rustc --target aarch64-apple-darwin --crate-type lib --emit=metadata`). Behaviour can only be verified on a Mac.

use std::ffi::{c_char, c_void, CStr, OsString};
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

type Id = *mut c_void;
type Sel = *const c_void;

#[link(name = "objc", kind = "dylib")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> Id;
    fn sel_registerName(name: *const c_char) -> Sel;
    fn objc_msgSend();
    fn object_getClass(obj: Id) -> Id;
    fn class_addMethod(cls: Id, sel: Sel, imp: *const c_void, types: *const c_char) -> u8;
    fn objc_allocateClassPair(superclass: Id, name: *const c_char, extra: usize) -> Id;
    fn objc_registerClassPair(cls: Id);
}

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {
    static NSApplicationWillFinishLaunchingNotification: Id;
}

static QUEUE: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
static WAKE: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

pub fn take() -> Vec<PathBuf> {
    QUEUE.lock().map(|mut q| std::mem::take(&mut *q)).unwrap_or_default()
}

pub fn set_waker(wake: Box<dyn Fn() + Send + Sync>) {
    let _ = WAKE.set(wake);
}

fn sel(name: &CStr) -> Sel {
    // SAFETY: a NUL-terminated name.
    unsafe { sel_registerName(name.as_ptr()) }
}

fn class(name: &CStr) -> Id {
    // SAFETY: a NUL-terminated name.
    unsafe { objc_getClass(name.as_ptr()) }
}

// objc_msgSend must be called through a pointer of the exact signature of the method (arm64 passes variadic and fixed
// arguments differently).

/// # Safety
/// `obj` must understand `sel` with no argument and an object (or pointer) result.
unsafe fn send(obj: Id, sel: Sel) -> Id {
    let f: unsafe extern "C" fn(Id, Sel) -> Id = unsafe { std::mem::transmute(objc_msgSend as unsafe extern "C" fn()) };
    unsafe { f(obj, sel) }
}

/// # Safety
/// `obj` must be an `NSArray`.
unsafe fn count(obj: Id) -> usize {
    let f: unsafe extern "C" fn(Id, Sel) -> usize = unsafe { std::mem::transmute(objc_msgSend as unsafe extern "C" fn()) };
    unsafe { f(obj, sel(c"count")) }
}

/// # Safety
/// `obj` must be an `NSArray` with more than `i` elements.
unsafe fn at(obj: Id, i: usize) -> Id {
    let f: unsafe extern "C" fn(Id, Sel, usize) -> Id = unsafe { std::mem::transmute(objc_msgSend as unsafe extern "C" fn()) };
    unsafe { f(obj, sel(c"objectAtIndex:"), i) }
}

unsafe extern "C" fn open_urls(_this: Id, _cmd: Sel, _app: Id, urls: Id) {
    if urls.is_null() {
        return;
    }
    let mut got = Vec::new();
    // SAFETY: AppKit passes an NSArray of NSURL; `path` of a file URL is an NSString or nil.
    unsafe {
        for i in 0..count(urls) {
            let url = at(urls, i);
            // BOOL: one byte in the low bits of the result register.
            if send(url, sel(c"isFileURL")) as usize & 0xff == 0 {
                continue;
            }
            let path = send(url, sel(c"path"));
            if path.is_null() {
                continue;
            }
            let utf8 = send(path, sel(c"UTF8String")) as *const c_char;
            if !utf8.is_null() {
                got.push(PathBuf::from(OsString::from_vec(CStr::from_ptr(utf8).to_bytes().to_vec())));
            }
        }
    }
    if let Ok(mut q) = QUEUE.lock() {
        q.extend(got);
    }
    if let Some(wake) = WAKE.get() {
        wake();
    }
}

unsafe extern "C" fn will_finish_launching(_this: Id, _cmd: Sel, _notification: Id) {
    // SAFETY: on the main thread during launch; NSApplication exists and has winit's delegate.
    unsafe {
        let app = send(class(c"NSApplication"), sel(c"sharedApplication"));
        if app.is_null() {
            return;
        }
        let delegate = send(app, sel(c"delegate"));
        if delegate.is_null() {
            return;
        }
        let f: unsafe extern "C" fn(Id, Sel, Id, Id) = open_urls;
        class_addMethod(object_getClass(delegate), sel(c"application:openURLs:"), f as *const c_void, c"v@:@@".as_ptr());
    }
}

pub fn install() {
    static DONE: OnceLock<()> = OnceLock::new();
    if DONE.set(()).is_err() {
        return;
    }
    // SAFETY: a new NSObject subclass with one method "v@:@", registered once; the observer object is never released,
    // so the notification centre always has a valid target.
    unsafe {
        let cls = objc_allocateClassPair(class(c"NSObject"), c"PaneldeckOpenHook".as_ptr(), 0);
        if cls.is_null() {
            return;
        }
        let f: unsafe extern "C" fn(Id, Sel, Id) = will_finish_launching;
        class_addMethod(cls, sel(c"paneldeckWillFinish:"), f as *const c_void, c"v@:@".as_ptr());
        objc_registerClassPair(cls);
        let observer = send(send(cls, sel(c"alloc")), sel(c"init"));
        let center = send(class(c"NSNotificationCenter"), sel(c"defaultCenter"));
        let add: unsafe extern "C" fn(Id, Sel, Id, Sel, Id, Id) = std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
        add(center, sel(c"addObserver:selector:name:object:"), observer, sel(c"paneldeckWillFinish:"), NSApplicationWillFinishLaunchingNotification, std::ptr::null_mut());
    }
}
