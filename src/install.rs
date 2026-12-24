//! Puts the player into the user's own programs folder and tells Windows about
//! it. Everything stays with the user, so no administrator is needed. The setup
//! program installs, the player itself uninstalls.
//!
//! The one exception is optional: Windows looks up who reads the details of a
//! file only in the part of the registry that belongs to the whole computer.
//! That step runs in a second copy of the program, started as administrator.

use std::path::{Path, PathBuf};
use windows::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, ERROR_SUCCESS};
use windows::Win32::Storage::FileSystem::{MOVEFILE_DELAY_UNTIL_REBOOT, MoveFileExW};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, IPersistFile,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CLASSES_ROOT, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, REG_DWORD, REG_NONE, REG_SZ, RRF_RT_REG_SZ,
    RegDeleteKeyValueW, RegDeleteTreeW, RegGetValueW, RegSetKeyValueW,
};
use windows::Win32::System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject};
use windows::Win32::UI::Shell::{
    IShellLinkW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify,
    SHELLEXECUTEINFOW, ShellExecuteExW, ShellLink,
};
use windows::core::{HSTRING, Interface, PCWSTR, w};

const EXE: &str = "mlv-player.exe";
const DLL: &str = "mlv_explorer.dll";
const TYPE: &str = "MLVPlayer.mlv";
const CLASSES: &str = r"Software\Classes";
const UNINSTALL: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\MLVPlayer";
const APP: &str = r"Software\MLVPlayer";
/// Who opened clips before.
const PREVIOUS: &str = "PreviousType";
/// What Windows calls "makes thumbnails".
const THUMBNAILS: &str = r"ShellEx\{E357FCCD-A995-4576-B01F-234630154E96}";

/// Who reads details, for the whole computer.
const READERS: &str = r"Software\Microsoft\Windows\CurrentVersion\PropertySystem\PropertyHandlers\.mlv";
const DETAILS: &str = r"Software\Classes\SystemFileAssociations\.mlv";
/// What Explorer lists. A star hides a property that the clip doesn't have.
const PANE: &str = "prop:*System.Media.Duration;*System.Video.FrameWidth;*System.Video.FrameHeight;\
    *System.Video.FrameRate;*System.Photo.CameraModel;*System.Photo.LensModel;*System.Photo.FocalLength;\
    *System.Photo.FNumber;*System.Photo.ExposureTime;*System.Photo.ISOSpeed;*System.Media.DateEncoded;\
    *System.Size;*System.DateModified";
const PROPERTIES: &str = "prop:System.PropGroup.Video;System.Media.Duration;System.Video.FrameWidth;\
    System.Video.FrameHeight;System.Video.FrameRate;System.Media.DateEncoded;System.PropGroup.Audio;\
    System.Audio.ChannelCount;System.Audio.SampleRate;System.PropGroup.Camera;System.Photo.CameraModel;\
    System.Photo.LensModel;System.Photo.FocalLength;System.Photo.FNumber;System.Photo.ExposureTime;\
    System.Photo.ISOSpeed;System.PropGroup.FileSystem;System.ItemNameDisplay;System.ItemTypeText;\
    System.ItemFolderPathDisplay;System.Size;System.DateCreated;System.DateModified";
/// Options of the copy that runs as administrator.
pub const ADD_DETAILS: &str = "--add-details";
pub const REMOVE_DETAILS: &str = "--remove-details";

type Result<T> = std::result::Result<T, String>;

// ------------------------------------------------------------------ registry

fn set_raw(root: HKEY, key: &str, name: &str, kind: u32, data: &[u8]) -> Result<()> {
    let (k, n) = (HSTRING::from(key), HSTRING::from(name));
    let ptr = (!data.is_empty()).then_some(data.as_ptr().cast());
    // SAFETY: the pointer and length describe `data`.
    let r = unsafe { RegSetKeyValueW(root, &k, &n, kind, ptr, data.len() as u32) };
    if r == ERROR_SUCCESS { Ok(()) } else { Err(format!("registry {key}: {}", r.to_hresult().message())) }
}

fn set_in(root: HKEY, key: &str, name: &str, value: &str) -> Result<()> {
    let data: Vec<u8> = value.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
    set_raw(root, key, name, REG_SZ.0, &data)
}

fn set(key: &str, name: &str, value: &str) -> Result<()> {
    set_in(HKEY_CURRENT_USER, key, name, value)
}

fn get(root: HKEY, key: &str, name: &str) -> Option<String> {
    let (k, n) = (HSTRING::from(key), HSTRING::from(name));
    let mut buf = vec![0u16; 4096];
    let mut len = buf.len() as u32 * 2;
    // SAFETY: `len` is the size of `buf` in bytes.
    let r = unsafe { RegGetValueW(root, &k, &n, RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr().cast()), Some(&mut len)) };
    let text = String::from_utf16_lossy(&buf[..(len as usize / 2).saturating_sub(1).min(buf.len())]);
    (r == ERROR_SUCCESS && !text.is_empty()).then_some(text)
}

fn remove_key(key: &str) {
    // SAFETY: plain call; a missing key is fine.
    let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(key)) };
}

fn remove_value(key: &str, name: &str) {
    // SAFETY: as above.
    let _ = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(key), &HSTRING::from(name)) };
}

fn class_id(class: u128) -> String {
    format!("{{{:?}}}", windows::core::GUID::from_u128(class))
}

fn register(dir: &Path, open_clips: bool) -> Result<()> {
    let exe = dir.join(EXE).display().to_string();
    let open = format!("\"{exe}\" \"%1\"");
    let class = class_id(crate::EXPLORER_CLASS);
    let c = |k: &str| format!(r"{CLASSES}\{k}");

    set(&c(TYPE), "", "Magic Lantern raw video")?;
    set(&c(&format!(r"{TYPE}\shell\open\command")), "", &open)?;
    set(&c(&format!(r"{TYPE}\DefaultIcon")), "", &format!("\"{exe}\",0"))?;
    set(&c(&format!(r"Applications\{EXE}")), "FriendlyAppName", "MLV Player")?;
    set(&c(&format!(r"Applications\{EXE}\shell\open\command")), "", &open)?;
    set(&c(&format!(r"Applications\{EXE}\SupportedTypes")), ".mlv", "")?;
    let current = get(HKEY_CURRENT_USER, &c(".mlv"), "");
    if open_clips {
        if let Some(p) = current.filter(|p| p != TYPE) {
            set(APP, PREVIOUS, &p)?;
        }
        set(&c(".mlv"), "", TYPE)?;
    } else {
        give_back_clips();
    }
    set_raw(HKEY_CURRENT_USER, &c(r".mlv\OpenWithProgids"), TYPE, REG_NONE.0, &[])?;
    set(&c(".mlv"), "PerceivedType", "video")?;

    set(&c(&format!(r"CLSID\{class}")), "", "MLV thumbnails")?;
    let server = c(&format!(r"CLSID\{class}\InprocServer32"));
    set(&server, "", &dir.join(DLL).display().to_string())?;
    set(&server, "ThreadingModel", "Apartment")?;
    // Holds whichever program opens the clips.
    set(&c(&format!(r"SystemFileAssociations\.mlv\{THUMBNAILS}")), "", &class)?;

    // Lists the player under Settings > Default apps.
    set(&format!(r"{APP}\Capabilities"), "ApplicationName", "MLV Player")?;
    set(&format!(r"{APP}\Capabilities"), "ApplicationDescription", "Plays Magic Lantern raw video")?;
    set(&format!(r"{APP}\Capabilities\FileAssociations"), ".mlv", TYPE)?;
    set(r"Software\RegisteredApplications", "MLV Player", &format!(r"{APP}\Capabilities"))?;

    set(UNINSTALL, "DisplayName", "MLV Player")?;
    set(UNINSTALL, "DisplayVersion", env!("CARGO_PKG_VERSION"))?;
    set(UNINSTALL, "Publisher", "MLV Player")?;
    set(UNINSTALL, "InstallLocation", &dir.display().to_string())?;
    set(UNINSTALL, "UninstallString", &format!("\"{exe}\" --uninstall"))?;
    set(UNINSTALL, "QuietUninstallString", &format!("\"{exe}\" --uninstall --quiet"))?;
    for v in ["NoModify", "NoRepair"] {
        set_raw(HKEY_CURRENT_USER, UNINSTALL, v, REG_DWORD.0, &1u32.to_le_bytes())?;
    }
    Ok(())
}

/// Lets the program that had them before open the clips again.
fn give_back_clips() {
    let key = format!(r"{CLASSES}\.mlv");
    if get(HKEY_CURRENT_USER, &key, "").as_deref() == Some(TYPE) {
        match get(HKEY_CURRENT_USER, APP, PREVIOUS) {
            Some(p) => drop(set(&key, "", &p)),
            None => remove_value(&key, ""),
        }
    }
    remove_value(APP, PREVIOUS);
}

fn unregister() {
    let c = |k: &str| format!(r"{CLASSES}\{k}");
    give_back_clips();
    remove_value(&c(".mlv"), "PerceivedType");
    remove_value(&c(r".mlv\OpenWithProgids"), TYPE);
    remove_value(r"Software\RegisteredApplications", "MLV Player");
    let thumbnails = format!(r"SystemFileAssociations\.mlv\{THUMBNAILS}");
    let class = format!(r"CLSID\{}", class_id(crate::EXPLORER_CLASS));
    for k in [TYPE, &format!(r"Applications\{EXE}"), &class, &thumbnails] {
        remove_key(&c(k));
    }
    remove_key(APP);
    remove_key(UNINSTALL);
}

fn refresh_explorer() {
    // SAFETY: no pointers involved.
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
}

// --------------------------------------------------------------------- files

fn folder(variable: &str) -> Result<PathBuf> {
    std::env::var_os(variable).map(PathBuf::from).ok_or(format!("{variable} isn't set"))
}

fn shortcut_path() -> Result<PathBuf> {
    Ok(folder("APPDATA")?.join(r"Microsoft\Windows\Start Menu\Programs\MLV Player.lnk"))
}

fn make_shortcut(exe: &Path) -> Result<()> {
    let save = || -> windows::core::Result<()> {
        // SAFETY: the strings outlive the calls.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.SetPath(&HSTRING::from(exe))?;
            link.SetIconLocation(&HSTRING::from(exe), 0)?;
            let path = shortcut_path().unwrap_or_default();
            link.cast::<IPersistFile>()?.Save(&HSTRING::from(path.as_path()), true)
        }
    };
    save().map_err(|e| format!("Start menu: {e}"))
}

/// Writes a file even while a program is using the old one.
fn replace(data: &[u8], to: &Path) -> Result<()> {
    let old = to.with_extension(format!("old{}", std::process::id()));
    if to.exists() {
        std::fs::rename(to, &old).map_err(|e| format!("{}: {e}", to.display()))?;
    }
    let r = std::fs::write(to, data).map_err(|e| format!("{}: {e}", to.display()));
    if r.is_err() {
        let _ = std::fs::rename(&old, to);
    }
    let _ = std::fs::remove_file(&old);
    r
}

/// Removes what earlier updates could not.
fn sweep(dir: &Path) {
    for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if f.path().extension().is_some_and(|e| e.to_string_lossy().starts_with("old")) {
            let _ = std::fs::remove_file(f.path());
        }
    }
}

/// Folder of a program that is installed or has been used to open files.
fn find_program(exe: &str) -> Option<PathBuf> {
    let paths = format!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\{exe}");
    let command = get(HKEY_CLASSES_ROOT, &format!(r"Applications\{exe}\shell\open\command"), "");
    let known = [get(HKEY_CURRENT_USER, &paths, ""), get(HKEY_LOCAL_MACHINE, &paths, ""), command];
    let known = known.into_iter().flatten().map(|c| {
        // The first word, which may be quoted.
        let c = c.trim();
        PathBuf::from(c.strip_prefix('"').and_then(|c| c.split('"').next()).unwrap_or(c))
    });
    let search = std::env::var_os("PATH").unwrap_or_default();
    let search: Vec<_> = std::env::split_paths(&search).map(|d| d.join(exe)).collect();
    known.chain(search).find(|p| p.is_file())?.parent().map(PathBuf::from)
}

/// Versions 0.2.0 and 0.2.1 gave mpv, mpv.net and VLC a script to open clips.
fn remove_old_scripts(dir: &Path) {
    let Ok(data) = folder("APPDATA") else { return };
    let mut files = vec![data.join(r"vlc\lua\playlist\mlv-player.lua")];
    for (program, name) in [("mpv.exe", "mpv"), ("mpvnet.exe", "mpv.net")] {
        let portable = find_program(program).map(|h| h.join("portable_config"));
        files.extend([Some(data.join(name)), portable].into_iter().flatten().map(|d| d.join(r"scripts\mlv-player.lua")));
    }
    for f in files {
        // Only ours.
        if std::fs::read_to_string(&f).is_ok_and(|t| t.contains("opens Magic Lantern .MLV clips through MLV Player")) {
            let _ = std::fs::remove_file(f);
        }
    }
    for f in ["vlc-reply.txt", "vlc-request.txt"] {
        let _ = std::fs::remove_file(dir.join(f));
    }
}

// ------------------------------------------------------------------ commands

/// Where the player goes.
pub fn target() -> Result<PathBuf> {
    Ok(folder("LOCALAPPDATA")?.join(r"Programs\MLV Player"))
}

/// Whether the player is installed, and if so, whether it opens clips.
pub fn installed() -> Option<bool> {
    get(HKEY_CURRENT_USER, UNINSTALL, "DisplayVersion")?;
    Some(get(HKEY_CURRENT_USER, &format!(r"{CLASSES}\.mlv"), "").as_deref() == Some(TYPE))
}

/// True when the user has told Windows to open clips with something else. Only
/// the user can change that.
pub fn overruled() -> bool {
    let key = r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\.mlv";
    [r"UserChoiceLatest\ProgId", "UserChoice"]
        .iter()
        .filter_map(|k| get(HKEY_CURRENT_USER, &format!(r"{key}\{k}"), "ProgId"))
        .any(|p| p != TYPE && !p.eq_ignore_ascii_case(&format!(r"Applications\{EXE}")))
}

/// Where the add-on goes when it reads details. Explorer runs it for everyone
/// on the computer, so only an administrator may change the file.
fn details_dll() -> Result<PathBuf> {
    Ok(folder("ProgramW6432").or_else(|_| folder("ProgramFiles"))?.join("MLV Player").join(DLL))
}

fn details_reader() -> Option<String> {
    get(HKEY_LOCAL_MACHINE, READERS, "")
}

/// Whether Explorer shows clip details.
pub fn has_details() -> bool {
    details_reader().is_some_and(|c| c.eq_ignore_ascii_case(&class_id(crate::DETAILS_CLASS)))
}

/// Whether the installed add-on is this one.
pub fn details_current(addon: &[u8]) -> bool {
    has_details() && details_dll().is_ok_and(|f| std::fs::read(f).is_ok_and(|d| d == addon))
}

/// Runs this program again as administrator, with one option. Windows asks the
/// user first.
pub fn as_administrator(option: &str) -> Result<()> {
    let exe = HSTRING::from(std::env::current_exe().map_err(|e| e.to_string())?.as_path());
    let option = HSTRING::from(option);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(exe.as_ptr()),
        lpParameters: PCWSTR(option.as_ptr()),
        ..Default::default()
    };
    let mut code = 1;
    // SAFETY: the strings outlive the calls, and the handle is ours.
    unsafe {
        ShellExecuteExW(&mut info).map_err(|e| {
            if e.code() == ERROR_CANCELLED.to_hresult() { "administrator access was not given".into() } else { e.message() }
        })?;
        WaitForSingleObject(info.hProcess, INFINITE);
        let _ = GetExitCodeProcess(info.hProcess, &mut code);
        let _ = CloseHandle(info.hProcess);
    }
    if code == 0 { Ok(()) } else { Err("Windows did not accept the change".into()) }
}

/// Needs an administrator.
pub fn add_details(addon: &[u8]) -> Result<()> {
    if details_reader().is_some() && !has_details() {
        return Err("another program already reads the details of MLV files".into());
    }
    let dll = details_dll()?;
    let dir = dll.parent().unwrap_or(&dll);
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    sweep(dir);
    replace(addon, &dll)?;
    let class = class_id(crate::DETAILS_CLASS);
    let set = |key: &str, name: &str, value: &str| set_in(HKEY_LOCAL_MACHINE, key, name, value);
    set(&format!(r"{CLASSES}\CLSID\{class}"), "", "MLV clip details")?;
    let server = format!(r"{CLASSES}\CLSID\{class}\InprocServer32");
    set(&server, "", &dll.display().to_string())?;
    set(&server, "ThreadingModel", "Apartment")?;
    set(DETAILS, "PreviewDetails", PANE)?;
    set(DETAILS, "FullDetails", PROPERTIES)?;
    // Last, so that Windows never finds half of it.
    set(READERS, "", &class)?;
    refresh_explorer();
    Ok(())
}

/// Needs an administrator.
pub fn remove_details() -> Result<()> {
    if !has_details() {
        return Ok(());
    }
    // SAFETY: plain calls.
    unsafe {
        let r = RegDeleteTreeW(HKEY_LOCAL_MACHINE, &HSTRING::from(READERS));
        if r != ERROR_SUCCESS {
            return Err(r.to_hresult().message());
        }
        let class = format!(r"{CLASSES}\CLSID\{}", class_id(crate::DETAILS_CLASS));
        let _ = RegDeleteTreeW(HKEY_LOCAL_MACHINE, &HSTRING::from(class));
        for v in ["PreviewDetails", "FullDetails"] {
            let _ = RegDeleteKeyValueW(HKEY_LOCAL_MACHINE, &HSTRING::from(DETAILS), &HSTRING::from(v));
        }
    }
    refresh_explorer();
    let dll = details_dll()?;
    let dir = dll.parent().unwrap_or(&dll);
    sweep(dir);
    if std::fs::remove_file(&dll).is_err() {
        // Explorer still has it open. Under another name, so that installing
        // again before the restart is safe.
        let old = dll.with_extension(format!("old{}", std::process::id()));
        if std::fs::rename(&dll, &old).is_ok() {
            // SAFETY: plain call.
            let _ = unsafe { MoveFileExW(&HSTRING::from(old.as_path()), None, MOVEFILE_DELAY_UNTIL_REBOOT) };
        }
    }
    // Only when empty.
    let _ = std::fs::remove_dir(dir);
    Ok(())
}

/// Installs or updates. Returns the path of the installed player.
pub fn install(player: &[u8], thumbnails: &[u8], open_clips: bool) -> Result<PathBuf> {
    let dir = target()?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    sweep(&dir);
    let exe = dir.join(EXE);
    replace(player, &exe)?;
    replace(thumbnails, &dir.join(DLL))?;
    replace(include_bytes!("../LICENSE"), &dir.join("LICENSE"))?;
    let _ = std::fs::remove_file(dir.join("README.md"));
    remove_old_scripts(&dir);
    register(&dir, open_clips)?;
    make_shortcut(&exe)?;
    refresh_explorer();
    Ok(exe)
}

pub fn uninstall() -> Result<()> {
    let dir = target()?;
    unregister();
    remove_old_scripts(&dir);
    let _ = std::fs::remove_file(shortcut_path()?);
    refresh_explorer();
    sweep(&dir);
    for f in [DLL, "LICENSE", "README.md"] {
        let _ = std::fs::remove_file(dir.join(f));
    }
    // A program can't delete itself while it runs. Only empty folders go.
    use std::os::windows::process::CommandExt;
    const NO_WINDOW: u32 = 0x0800_0000;
    let later = format!(
        "/c \"ping -n 4 127.0.0.1 >nul & del /q \"{0}\\{EXE}\" \"{0}\\{DLL}\" 2>nul & rmdir \"{0}\" 2>nul\"",
        dir.display()
    );
    let _ = std::process::Command::new("cmd")
        .raw_arg(later)
        .current_dir(std::env::temp_dir())
        .creation_flags(NO_WINDOW)
        .spawn();
    Ok(())
}
