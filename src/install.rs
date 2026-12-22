//! Makes Windows, mpv and VLC open MLV clips. Everything goes into the user's
//! own folders and registry, so no administrator is needed.

use std::path::{Path, PathBuf};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::Storage::FileSystem::GetShortPathNameW;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, IPersistFile,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CLASSES_ROOT, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, REG_DWORD, REG_NONE, REG_SZ, RRF_RT_REG_SZ,
    RegDeleteKeyValueW, RegDeleteTreeW, RegGetValueW, RegSetKeyValueW,
};
use windows::Win32::UI::Shell::{IShellLinkW, SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify, ShellLink};
use windows::core::{HSTRING, Interface, PCWSTR};

const EXE: &str = "mlv-player.exe";
const DLL: &str = "mlv_explorer.dll";
const TYPE: &str = "MLVPlayer.mlv";
const CLASSES: &str = r"Software\Classes";
const UNINSTALL: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\MLVPlayer";
const APP: &str = r"Software\MLVPlayer";
/// What Windows calls "makes thumbnails".
const THUMBNAILS: &str = r"ShellEx\{E357FCCD-A995-4576-B01F-234630154E96}";

type Result<T> = std::result::Result<T, String>;

// ------------------------------------------------------------------ registry

fn set_raw(key: &str, name: &str, kind: u32, data: &[u8]) -> Result<()> {
    let (k, n) = (HSTRING::from(key), HSTRING::from(name));
    let ptr = (!data.is_empty()).then_some(data.as_ptr().cast());
    // SAFETY: the pointer and length describe `data`.
    let r = unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, &k, &n, kind, ptr, data.len() as u32) };
    if r == ERROR_SUCCESS { Ok(()) } else { Err(format!("registry {key}: {}", r.to_hresult().message())) }
}

fn set(key: &str, name: &str, value: &str) -> Result<()> {
    let data: Vec<u8> = value.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
    set_raw(key, name, REG_SZ.0, &data)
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

fn class_id() -> String {
    format!("{{{:?}}}", windows::core::GUID::from_u128(crate::EXPLORER_CLASS))
}

fn register(dir: &Path) -> Result<()> {
    let exe = dir.join(EXE).display().to_string();
    let open = format!("\"{exe}\" \"%1\"");
    let class = class_id();
    let c = |k: &str| format!(r"{CLASSES}\{k}");

    set(&c(TYPE), "", "Magic Lantern raw video")?;
    set(&c(&format!(r"{TYPE}\shell\open\command")), "", &open)?;
    set(&c(&format!(r"Applications\{EXE}")), "FriendlyAppName", "MLV Player")?;
    set(&c(&format!(r"Applications\{EXE}\shell\open\command")), "", &open)?;
    set(&c(&format!(r"Applications\{EXE}\SupportedTypes")), ".mlv", "")?;
    // An existing choice of program is left alone.
    if get(HKEY_CLASSES_ROOT, ".mlv", "").is_none() {
        set(&c(".mlv"), "", TYPE)?;
    }
    set_raw(&c(r".mlv\OpenWithProgids"), TYPE, REG_NONE.0, &[])?;
    set(&c(".mlv"), "PerceivedType", "video")?;

    if dir.join(DLL).is_file() {
        set(&c(&format!(r"CLSID\{class}")), "", "MLV thumbnails")?;
        let server = c(&format!(r"CLSID\{class}\InprocServer32"));
        set(&server, "", &dir.join(DLL).display().to_string())?;
        set(&server, "ThreadingModel", "Apartment")?;
        // Holds whichever program opens the clips.
        set(&c(&format!(r"SystemFileAssociations\.mlv\{THUMBNAILS}")), "", &class)?;
    }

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
        set_raw(UNINSTALL, v, REG_DWORD.0, &1u32.to_le_bytes())?;
    }
    Ok(())
}

fn unregister() {
    let c = |k: &str| format!(r"{CLASSES}\{k}");
    if get(HKEY_CURRENT_USER, &c(".mlv"), "").as_deref() == Some(TYPE) {
        remove_value(&c(".mlv"), "");
    }
    remove_value(&c(".mlv"), "PerceivedType");
    remove_value(&c(r".mlv\OpenWithProgids"), TYPE);
    remove_value(r"Software\RegisteredApplications", "MLV Player");
    let thumbnails = format!(r"SystemFileAssociations\.mlv\{THUMBNAILS}");
    let class = format!(r"CLSID\{}", class_id());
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
            let path = shortcut_path().unwrap_or_default();
            link.cast::<IPersistFile>()?.Save(&HSTRING::from(path.as_path()), true)
        }
    };
    save().map_err(|e| format!("Start menu: {e}"))
}

/// Replaces a file even while a program is using it.
fn replace(from: &Path, to: &Path) -> Result<()> {
    let old = to.with_extension(format!("old{}", std::process::id()));
    if to.exists() {
        std::fs::rename(to, &old).map_err(|e| format!("{}: {e}", to.display()))?;
    }
    let r = std::fs::copy(from, to).map(|_| ()).map_err(|e| format!("{}: {e}", to.display()));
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

/// VLC's scripts start programs with a path in the old 8-bit encoding.
fn plain_path(p: &Path) -> String {
    let text = p.display().to_string();
    if text.is_ascii() {
        return text;
    }
    let long = HSTRING::from(p);
    let mut buf = [0u16; 1024];
    // SAFETY: the length comes with the slice.
    let n = unsafe { GetShortPathNameW(PCWSTR(long.as_ptr()), Some(&mut buf)) } as usize;
    if n == 0 || n > buf.len() { text } else { String::from_utf16_lossy(&buf[..n]) }
}

// ------------------------------------------------------------- other players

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

fn mpv_script() -> &'static str {
    include_str!("../scripts/mlv-player.lua")
}

struct Script {
    player: &'static str,
    file: PathBuf,
    text: String,
}

/// Scripts for the players on this computer, or for all when removing.
fn scripts(dir: &Path, all: bool) -> Result<Vec<Script>> {
    let mut out = vec![];
    let data = folder("APPDATA")?;
    let exe = dir.join(EXE);
    for (player, program, name) in [("mpv", "mpv.exe", "mpv"), ("mpv.net", "mpvnet.exe", "mpv.net")] {
        let home = find_program(program);
        let portable = home.as_ref().map(|h| h.join("portable_config")).filter(|p| p.is_dir());
        let settings = data.join(name);
        let text = mpv_script().replace("@PROGRAM@", &exe.display().to_string());
        let mut add = |base: PathBuf| {
            out.push(Script { player, file: base.join("scripts").join("mlv-player.lua"), text: text.clone() })
        };
        if all {
            portable.into_iter().for_each(&mut add);
            add(settings);
        } else if let Some(p) = portable {
            add(p);
        } else if home.is_some() || settings.is_dir() {
            add(settings);
        }
    }
    let settings = data.join("vlc");
    let installed = ["ProgramFiles", "ProgramFiles(x86)"]
        .iter()
        .any(|v| folder(v).is_ok_and(|p| p.join(r"VideoLAN\VLC\vlc.exe").is_file()));
    if all || installed || settings.is_dir() {
        let reply = PathBuf::from(plain_path(dir)).join("vlc-reply.txt");
        let text = include_str!("../scripts/vlc-playlist.lua")
            .replace("@PROGRAM@", &plain_path(&exe))
            .replace("@REPLY@", &reply.display().to_string());
        out.push(Script { player: "VLC", file: settings.join(r"lua\playlist\mlv-player.lua"), text });
    }
    Ok(out)
}

// ------------------------------------------------------------------ commands

fn target() -> Result<PathBuf> {
    Ok(folder("LOCALAPPDATA")?.join(r"Programs\MLV Player"))
}

/// Returns what to tell the user.
pub fn install() -> Result<String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let from = exe.parent().ok_or("no program folder")?;
    let dir = target()?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    sweep(&dir);
    let same = from.canonicalize().ok() == dir.canonicalize().ok();
    if !same {
        replace(&exe, &dir.join(EXE))?;
        for f in [DLL, "README.md", "LICENSE"] {
            if from.join(f).is_file() {
                replace(&from.join(f), &dir.join(f))?;
            }
        }
    }
    register(&dir)?;
    let mut text = String::from("Double-click an .MLV clip to play it.");
    if dir.join(DLL).is_file() {
        text += " File Explorer shows thumbnails of your clips.";
    }
    let (mut players, mut problems) = (vec![], vec![]);
    for s in scripts(&dir, false)? {
        let write = || -> std::io::Result<()> {
            std::fs::create_dir_all(s.file.parent().unwrap())?;
            std::fs::write(&s.file, &s.text)
        };
        match write() {
            Ok(()) => players.push(s.player),
            Err(e) => problems.push(format!("{}: {e}", s.player)),
        }
    }
    problems.extend(make_shortcut(&dir.join(EXE)).err());
    refresh_explorer();
    if !players.is_empty() {
        text += &format!("\n\nThese players open them too: {}.", players.join(", "));
    }
    if !problems.is_empty() {
        text += &format!("\n\nThis part didn't work:\n{}", problems.join("\n"));
    }
    Ok(text)
}

pub fn uninstall() -> Result<String> {
    let dir = target()?;
    unregister();
    for s in scripts(&dir, true)? {
        let _ = std::fs::remove_file(s.file);
    }
    let _ = std::fs::remove_file(shortcut_path()?);
    refresh_explorer();
    sweep(&dir);
    for f in [DLL, "README.md", "LICENSE", "vlc-reply.txt"] {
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
    Ok("MLV Player was removed. Your clips were not touched.".into())
}
