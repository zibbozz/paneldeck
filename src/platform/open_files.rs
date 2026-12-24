//! Files the system hands to the running program (#464). Only macOS needs this: Finder sends an Apple Event
//! (`application:openURLs:`) instead of command line arguments, and winit does not pass it on. Elsewhere the queue
//! stays empty.

#[cfg(target_os = "macos")]
#[path = "open_files_macos.rs"]
mod os;

#[cfg(not(target_os = "macos"))]
mod os {
    pub fn install() {}
    pub fn take() -> Vec<std::path::PathBuf> {
        Vec::new()
    }
    pub fn set_waker(_wake: Box<dyn Fn() + Send + Sync>) {}
}

/// Call once before the event loop starts.
pub fn install() {
    os::install();
}

/// Files that arrived since the last call.
pub fn take() -> Vec<std::path::PathBuf> {
    os::take()
}

/// How to wake the UI when a file arrives (the first call wins).
pub fn set_waker(wake: Box<dyn Fn() + Send + Sync>) {
    os::set_waker(wake);
}
