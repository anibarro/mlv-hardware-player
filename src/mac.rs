//! Clips opened from Finder. macOS doesn't pass them on the command line but
//! sends them to the running program, which the window library doesn't handle.
//! Also gets the details of clips that were there before the player.

use eframe::egui;
use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
use objc2::{MainThreadMarker, sel};
use objc2_app_kit::NSApplication;
use objc2_foundation::{NSArray, NSString, NSURL, NSUserDefaults};
use std::ffi::{OsStr, OsString};
use std::io;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Mutex;
use std::time::Duration;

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

/// Makes macOS use the add-ons for Finder, once for each version of the player and
/// each place it is moved to. The thumbnail service only looks for add-ons when it
/// starts, and Spotlight only reads new clips when it gets one.
pub fn start_addons() {
    let Ok(exe) = std::env::current_exe() else { return };
    let Some(addon) = exe.ancestors().nth(2).map(|c| c.join("Library/Spotlight/MLV.mdimporter")) else { return };
    // Opened straight from the download, macOS runs a copy that is soon gone.
    if !addon.exists() || addon.components().any(|c| c.as_os_str() == "AppTranslocation") {
        return;
    }
    // Two steps, because the second takes minutes and starts over when the player
    // is closed before, while the first clears every saved thumbnail.
    const STARTED: &str = "AddonsStartedBy";
    const INDEXED: &str = "ClipsIndexedBy";
    let this = format!("{} {}", env!("CARGO_PKG_VERSION"), addon.display());
    let started = setting(STARTED).is_some_and(|by| by == this);
    if started && setting(INDEXED).is_some_and(|by| by == this) {
        return;
    }
    std::thread::spawn(move || {
        // Once macOS has registered the add-ons.
        std::thread::sleep(Duration::from_secs(5));
        if !started {
            renew_thumbnails();
            if let Err(e) = import("-r", addon.as_os_str()) {
                log::warn!("clip details won't show in Finder: {e}");
                return;
            }
            if thumbnails_registered() {
                set_setting(STARTED, &this);
            }
        }
        match import_older_clips() {
            Ok(()) => set_setting(INDEXED, &this),
            Err(e) => {
                log::warn!("the details of older clips won't show in Finder: {e}");
                // Not the add-on being new any more, so don't try forever.
                if started {
                    set_setting(INDEXED, &this);
                }
            }
        }
    });
}

fn setting(key: &str) -> Option<String> {
    NSUserDefaults::standardUserDefaults().stringForKey(&NSString::from_str(key)).map(|v| v.to_string())
}

fn set_setting(key: &str, value: &str) {
    // SAFETY: the value is a string, which settings can hold.
    unsafe {
        NSUserDefaults::standardUserDefaults()
            .setObject_forKey(Some(&NSString::from_str(value)), &NSString::from_str(key));
    }
}

/// The service, an add-on of the last version that still runs and the pictures it
/// made would all stay. macOS starts both again when it needs them, and the
/// service ignores a polite request to stop.
fn renew_thumbnails() {
    for name in ["com.apple.quicklook.ThumbnailsAgent", "PlugIns/Thumbnail.appex/Contents/MacOS/thumbnail"] {
        let _ = Command::new("/usr/bin/pkill").args(["-9", "-f", name]).status();
    }
    let _ = Command::new("/usr/bin/qlmanage").args(["-r", "cache"]).output();
}

fn thumbnails_registered() -> bool {
    let list = Command::new("/usr/bin/pluginkit").args(["-m", "-i", "io.github.anibarro.mlv-player.thumbnail"]).output();
    list.is_ok_and(|l| !l.stdout.is_empty())
}

/// macOS 27 accepts the request for all clips but does nothing, so this asks for
/// each one that has no details yet.
fn import_older_clips() -> io::Result<()> {
    let (mut most, mut last) = (0, 0);
    // macOS may need minutes to notice a new add-on, and until then reads the
    // clips without it, or doesn't list them.
    for round in 0..15 {
        std::thread::sleep(Duration::from_secs(20));
        let clips = clips_without_details()?;
        most = most.max(clips.len());
        // Those that stay behind when others got theirs are damaged.
        if round >= 6 && (clips.is_empty() || clips.len() < most && clips.len() == last) {
            return Ok(());
        }
        last = clips.len();
        for clip in clips {
            // Given several files, it only reads the first.
            if let Err(e) = import("-i", &clip) {
                log::warn!("{}: {e}", clip.display());
            }
        }
    }
    Err(io::Error::other("Spotlight doesn't use the add-on"))
}

fn import(how: &str, path: &OsStr) -> io::Result<()> {
    let out = Command::new("/usr/bin/mdimport").arg(how).arg(path).output()?;
    if out.status.success() { Ok(()) } else { Err(io::Error::other(String::from_utf8_lossy(&out.stderr))) }
}

fn clips_without_details() -> io::Result<Vec<OsString>> {
    let query = "kMDItemFSName == '*.mlv'c && kMDItemPixelWidth != '*'";
    let out = Command::new("/usr/bin/mdfind").args(["-0", query]).output()?;
    Ok(out.stdout.split(|&b| b == 0).filter(|p| !p.is_empty()).map(|p| OsString::from_vec(p.to_vec())).collect())
}
