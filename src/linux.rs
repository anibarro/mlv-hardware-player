//! Puts the player into the user's own folders and the applications menu.
//! Nothing here needs an administrator or depends on the distribution.
//!
//! The download is an AppImage, which mounts its files while it runs. They are
//! copied out, so the installed player starts without mounting anything.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Starts the player, see linux/AppRun.
const START: &str = "AppRun";
const PLAYER: &str = "mlv-player";
const MENU: &str = "applications/mlv-player.desktop";
const TYPE: &str = "mime/packages/mlv-player.xml";
/// Tells file managers how to make thumbnails.
const THUMBNAILS: &str = "thumbnailers/mlv-player.thumbnailer";
const ICONS: [(&str, &[u8]); 2] = [
    ("icons/hicolor/256x256/apps/mlv-player.png", include_bytes!("../assets/icon.png")),
    ("icons/hicolor/scalable/apps/mlv-player.svg", include_bytes!("../assets/icon.svg")),
];

type Result<T> = std::result::Result<T, String>;

/// What the start screen can offer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Offer {
    Install,
    Update,
}

fn data() -> Result<PathBuf> {
    let absolute = |name: &str| std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
    absolute("XDG_DATA_HOME")
        .or_else(|| Some(absolute("HOME")?.join(".local/share")))
        .ok_or("the home folder is unknown".into())
}

/// The unpacked download that this program runs from.
fn source() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    (dir.join(START).is_file() && dir != std::fs::canonicalize(target().ok()?).unwrap_or_default()).then(|| dir.into())
}

/// Where the player goes.
pub fn target() -> Result<PathBuf> {
    Ok(data()?.join("mlv-player"))
}

/// Nothing when this is the installed player, or the same one.
pub fn offer() -> Option<Offer> {
    let new = source()?.join(PLAYER);
    match std::fs::read(target().ok()?.join(PLAYER)) {
        Err(_) => Some(Offer::Install),
        Ok(old) => (std::fs::read(new).ok()? != old).then_some(Offer::Update),
    }
}

fn copy(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for f in std::fs::read_dir(from)? {
        let f = f?;
        let to = to.join(f.file_name());
        // Follows links, so that every library is a file of its own.
        if f.path().is_dir() { copy(&f.path(), &to)? } else { std::fs::copy(f.path(), to).map(drop)? }
    }
    Ok(())
}

fn write(path: &Path, text: &[u8]) -> Result<()> {
    let dir = path.parent().unwrap_or(path);
    std::fs::create_dir_all(dir).and_then(|_| std::fs::write(path, text)).map_err(|e| format!("{}: {e}", path.display()))
}

/// A path as one word of a menu entry's command.
fn quote(path: &Path) -> Result<String> {
    let path = path.to_str().ok_or("the name of the home folder isn't valid text")?;
    let mut word = String::new();
    for c in path.chars() {
        match c {
            // Undone twice: once as text, once as a quoted word.
            '\\' => word.push_str(r"\\\\"),
            '"' | '`' | '$' => word.extend([r"\\", &c.to_string()]),
            '%' => word.push_str("%%"),
            c => word.push(c),
        }
    }
    Ok(format!("\"{word}\""))
}

/// Fills in where the player is.
fn entry(text: &str, start: &Path) -> Result<String> {
    Ok(text.replace("Exec=mlv-player", &format!("Exec={}", quote(start)?)))
}

/// Tells the desktop about the change. Desktops without one of these programs
/// don't need it or notice by themselves.
fn refresh(data: &Path) {
    let run = |program: &str, options: &[&str], dir: &str| {
        let _ = Command::new(program)
            .args(options)
            .arg(data.join(dir))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    };
    run("update-mime-database", &[], "mime");
    run("update-desktop-database", &["-q"], "applications");
    // Only a folder with an index has a cache that could be out of date.
    if data.join("icons/hicolor/index.theme").exists() {
        run("gtk-update-icon-cache", &["-q", "-f"], "icons/hicolor");
    }
}

/// Installs or updates. Works while the installed player runs.
pub fn install() -> Result<()> {
    let from = source().ok_or("only the downloaded player can be installed")?;
    let (data, to) = (data()?, target()?);
    let beside = |end: &str| to.with_extension(format!("{end}{}", std::process::id()));
    let (new, old) = (beside("new"), beside("old"));
    let failed = |e: std::io::Error| format!("{}: {e}", to.display());
    let copied = copy(&from, &new).and_then(|_| {
        if to.exists() {
            std::fs::rename(&to, &old)?;
        }
        std::fs::rename(&new, &to).inspect_err(|_| drop(std::fs::rename(&old, &to)))
    });
    let _ = std::fs::remove_dir_all(&old);
    if let Err(e) = copied {
        let _ = std::fs::remove_dir_all(&new);
        return Err(failed(e));
    }
    for (path, icon) in ICONS {
        write(&data.join(path), icon)?;
    }
    write(&data.join(TYPE), include_bytes!("../linux/mlv-player.xml"))?;
    for (path, text) in [
        (THUMBNAILS, include_str!("../linux/mlv-player.thumbnailer")),
        (MENU, include_str!("../linux/mlv-player.desktop")),
    ] {
        write(&data.join(path), entry(text, &to.join(START))?.as_bytes())?;
    }
    refresh(&data);
    Ok(())
}

pub fn uninstall() -> Result<()> {
    let (data, dir) = (data()?, target()?);
    if !dir.join(PLAYER).exists() {
        return Err("MLV Player isn't installed".into());
    }
    for path in ICONS.map(|i| i.0).into_iter().chain([MENU, TYPE, THUMBNAILS]) {
        let _ = std::fs::remove_file(data.join(path));
    }
    refresh(&data);
    std::fs::remove_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))
}

/// Winit has no drag and drop on Wayland yet.
pub fn can_drop() -> bool {
    let set = |name: &str| std::env::var_os(name).is_some_and(|v| v != OsStr::new(""));
    !set("WAYLAND_DISPLAY") && !set("WAYLAND_SOCKET")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_entry_survives_odd_folders() {
        assert_eq!(quote(Path::new("/home/a b/100%")).unwrap(), "\"/home/a b/100%%\"");
        assert_eq!(quote(Path::new(r"/a$b\c")).unwrap(), r#""/a\\$b\\\\c""#);
        let e = entry(include_str!("../linux/mlv-player.desktop"), Path::new("/x/AppRun")).unwrap();
        assert!(e.contains("Exec=\"/x/AppRun\" %f\n") && e.contains("Exec=\"/x/AppRun\" --uninstall\n"), "{e}");
    }
}
