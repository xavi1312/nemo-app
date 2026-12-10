//! The application icon while Nemo runs: the logo of the top bar.
//!
//! On Windows and Linux the window's `icon` (ui/app.slint) is shown in the
//! title bar and the task bar, and the executable carries `nemo.ico` on
//! Windows (build.rs). macOS ignores window icons and shows the icon of the
//! application in the Dock, which a bare executable does not have, so it is set
//! here at startup.

/// Shows the Nemo icon in the macOS Dock. Must run on the main thread after
/// the window exists, so the application object is the one the event loop
/// uses; elsewhere it does nothing.
#[cfg(target_os = "macos")]
pub fn show_in_dock() {
    use objc2::{AllocAnyThread, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::NSData;

    const ICON: &[u8] = include_bytes!("../assets/icon-macos.png");

    let Some(main_thread) = MainThreadMarker::new() else {
        return;
    };
    let Some(image) = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(ICON)) else {
        return;
    };
    let app = NSApplication::sharedApplication(main_thread);
    // SAFETY: called on the main thread (checked above) with a valid image;
    // AppKit keeps its own reference to it.
    unsafe { app.setApplicationIconImage(Some(&image)) };
}

#[cfg(not(target_os = "macos"))]
pub fn show_in_dock() {}
