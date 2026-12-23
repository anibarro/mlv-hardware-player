//! Clips opened from Finder. macOS doesn't pass them on the command line but
//! sends them to the running program, which the window library doesn't handle.
//! Also gets the details of clips that were there before the player.

use eframe::egui;
use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
use objc2::{MainThreadMarker, sel};
use objc2_app_kit::NSApplication;
use objc2_foundation::{NSArray, NSString, NSURL, NSUserDefaults};
use std::path::PathBuf;
use std::process::Command;
use std::sync::Mutex;

static OPENED: Mutex<(Option<PathBuf>, Option<egui::Context>)> = Mutex::new((None, None));

unsafe extern "C-unwind" fn open_urls(_: &AnyObject, _: Sel, _: &AnyObject, urls: &NSArray<NSURL>) {
    let Some(path) = urls.iter().find_map(|u| u.path()) else { return };
    let mut opened = OPENED.lock().unwrap();
    opened.0 = Some(PathBuf::from(path.to_string()));
    if let Some(ctx) = &opened.1 {
        ctx.request_repaint();
    }
}

/// To be called once the event loop exists, before it runs: teaches its
/// application delegate to accept files.
pub fn accept_files() {
    let Some(main) = MainThreadMarker::new() else { return };
    let app = NSApplication::sharedApplication(main);
    let Some(delegate) = app.delegate() else { return };
    let object: &AnyObject = delegate.as_ref();
    let class: *const AnyClass = object.class();
    // SAFETY: the function matches the selector's signature, two objects in and
    // nothing out. Adding a method to a registered class is allowed.
    unsafe {
        let imp: Imp = std::mem::transmute(
            open_urls as unsafe extern "C-unwind" fn(&AnyObject, Sel, &AnyObject, &NSArray<NSURL>),
        );
        let added = objc2::ffi::class_addMethod(class.cast_mut(), sel!(application:openURLs:), imp, c"v@:@@".as_ptr());
        if !added.as_bool() {
            log::warn!("clips can't be opened from Finder");
        }
    }
    // The application remembers what its delegate can do, so set it again.
    app.setDelegate(None);
    app.setDelegate(Some(&delegate));
}

/// The clip that was opened since the last call, if any.
pub fn opened(ctx: &egui::Context) -> Option<PathBuf> {
    let mut opened = OPENED.lock().unwrap();
    opened.1.get_or_insert_with(|| ctx.clone());
    opened.0.take()
}

/// Spotlight only reads new clips when it gets a new add-on. Asks it once for
/// each version of the player, and each place it is moved to, to read the others.
pub fn index_clips() {
    let Ok(exe) = std::env::current_exe() else { return };
    let Some(addon) = exe.ancestors().nth(2).map(|c| c.join("Library/Spotlight/MLV.mdimporter")) else { return };
    // Opened straight from the download, macOS runs a copy that is soon gone.
    if !addon.exists() || addon.components().any(|c| c.as_os_str() == "AppTranslocation") {
        return;
    }
    let settings = NSUserDefaults::standardUserDefaults();
    let key = NSString::from_str("ClipsIndexedBy");
    let this = NSString::from_str(&format!("{} {}", env!("CARGO_PKG_VERSION"), addon.display()));
    if settings.stringForKey(&key).is_some_and(|by| by == this) {
        return;
    }
    std::thread::spawn(move || match Command::new("/usr/bin/mdimport").arg("-r").arg(&addon).output() {
        Ok(o) if o.status.success() => {}
        r => log::warn!("the details of older clips won't show in Finder: {r:?}"),
    });
    // SAFETY: the value is a string, which settings can hold.
    unsafe { settings.setObject_forKey(Some(&this), &key) };
}
