//! Setup program: two windows with one choice each, then copies the player into
//! the user's programs folder.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() {
    windows_setup::main();
}

#[cfg(not(windows))]
fn main() {
    eprintln!("The setup program is for Windows.");
}

#[cfg(windows)]
mod windows_setup {
    use mlvplay::install;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Controls::{
        TASKDIALOG_BUTTON, TASKDIALOG_FLAGS, TASKDIALOGCONFIG, TASKDIALOGCONFIG_0, TD_ERROR_ICON, TDCBF_CANCEL_BUTTON,
        TDCBF_CLOSE_BUTTON, TDF_ALLOW_DIALOG_CANCELLATION, TDF_SIZE_TO_CONTENT, TDF_USE_HICON_MAIN,
        TDF_VERIFICATION_FLAG_CHECKED, TaskDialogIndirect,
    };
    use windows::Win32::UI::WindowsAndMessaging::{HICON, IMAGE_ICON, LR_DEFAULTCOLOR, LoadImageW};
    use windows::core::{BOOL, HSTRING, PCWSTR, w};

    static PLAYER: &[u8] = include_bytes!(env!("PLAYER"));
    static EXPLORER: &[u8] = include_bytes!(env!("EXPLORER"));

    const YES: i32 = 100;

    struct Page<'a> {
        title: &'a str,
        text: &'a str,
        /// Label and whether it is ticked.
        choice: Option<(&'a str, bool)>,
        button: Option<&'a str>,
        failed: bool,
    }

    /// Shows a window. Returns whether the button was pressed, and the choice.
    fn show(p: &Page) -> windows::core::Result<(bool, bool)> {
        let (title, text) = (HSTRING::from(p.title), HSTRING::from(p.text));
        let choice = p.choice.map(|c| HSTRING::from(c.0));
        let label = p.button.map(HSTRING::from).unwrap_or_default();
        let buttons = [TASKDIALOG_BUTTON { nButtonID: YES, pszButtonText: PCWSTR(label.as_ptr()) }];
        let mut flags: TASKDIALOG_FLAGS = TDF_ALLOW_DIALOG_CANCELLATION | TDF_SIZE_TO_CONTENT;
        if p.choice.is_some_and(|c| c.1) {
            flags |= TDF_VERIFICATION_FLAG_CHECKED;
        }
        let (mut pressed, mut ticked) = (0, BOOL(0));
        // SAFETY: everything the configuration points at lives until the end.
        unsafe {
            let module = GetModuleHandleW(None)?;
            // The first icon in the program.
            let icon = LoadImageW(Some(module.into()), PCWSTR(1 as *const u16), IMAGE_ICON, 48, 48, LR_DEFAULTCOLOR);
            let main_icon = match icon {
                Ok(i) if !p.failed => {
                    flags |= TDF_USE_HICON_MAIN;
                    TASKDIALOGCONFIG_0 { hMainIcon: HICON(i.0) }
                }
                _ => TASKDIALOGCONFIG_0 { pszMainIcon: TD_ERROR_ICON },
            };
            let config = TASKDIALOGCONFIG {
                cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
                hInstance: module.into(),
                dwFlags: flags,
                dwCommonButtons: if p.button.is_some() && p.choice.is_some() { TDCBF_CANCEL_BUTTON } else { TDCBF_CLOSE_BUTTON },
                pszWindowTitle: w!("MLV Player Setup"),
                Anonymous1: main_icon,
                pszMainInstruction: PCWSTR(title.as_ptr()),
                pszContent: PCWSTR(text.as_ptr()),
                cButtons: p.button.is_some() as u32,
                pButtons: buttons.as_ptr(),
                pszVerificationText: choice.as_ref().map_or(PCWSTR::null(), |c| PCWSTR(c.as_ptr())),
                ..Default::default()
            };
            TaskDialogIndirect(&config, Some(&mut pressed), None, Some(&mut ticked))?;
        }
        Ok((pressed == YES, ticked.as_bool()))
    }

    pub fn main() {
        // For scripts: --quiet [--no-association]
        let args: Vec<String> = std::env::args().skip(1).collect();
        let has = |a: &str| args.iter().any(|v| v == a);
        // The part that runs as administrator.
        if has(install::ADD_DETAILS) || has(install::REMOVE_DETAILS) {
            let r = if has(install::ADD_DETAILS) { install::add_details(EXPLORER) } else { install::remove_details() };
            std::process::exit(r.is_err() as i32);
        }
        if has("--quiet") {
            let r = install::install(PLAYER, EXPLORER, !has("--no-association"));
            std::process::exit(r.is_err() as i32);
        }
        if let Err(text) = run() {
            let page = Page { title: "MLV Player was not installed", text: &text, choice: None, button: None, failed: true };
            let _ = show(&page);
            std::process::exit(1);
        }
    }

    fn run() -> Result<(), String> {
        let before = install::installed();
        let text = format!(
            "The player is copied to this folder of your user account, so no administrator is needed:\n\n{}\n\n\
             File Explorer will show thumbnails of your clips. You can delete this setup file afterwards.",
            install::target()?.display()
        );
        let (go, open_clips) = show(&Page {
            title: if before.is_some() { "Update MLV Player" } else { "Install MLV Player" },
            text: &text,
            choice: Some(("Open .MLV files with MLV Player", before.unwrap_or(true))),
            button: Some(if before.is_some() { "Update" } else { "Install" }),
            failed: false,
        })
        .map_err(|e| e.to_string())?;
        if !go {
            return Ok(());
        }
        let had_details = install::has_details();
        let (go, details) = show(&Page {
            title: "Clip details in File Explorer",
            text: "The right pane of File Explorer can show the length, size, frame rate, camera, lens and exposure \
                   of a selected clip.\n\nWindows only lets an administrator turn this on, so it will ask you for \
                   permission. Leave the box empty to do without. The player works the same either way.",
            choice: Some(("Show clip details in the right pane (asks for administrator)", had_details)),
            button: Some("Continue"),
            failed: false,
        })
        .map_err(|e| e.to_string())?;
        if !go {
            return Ok(());
        }
        let exe = install::install(PLAYER, EXPLORER, open_clips)?;
        let change = match (details, had_details) {
            (true, _) if !install::details_current(EXPLORER) => Some(install::ADD_DETAILS),
            (false, true) => Some(install::REMOVE_DETAILS),
            _ => None,
        };
        let problem = change.and_then(|c| install::as_administrator(c).err());
        let text = if !open_clips {
            "You find it in the Start menu. To open a clip with it, right-click the clip and choose Open with."
        } else if install::overruled() {
            "Windows is set to open .MLV files with another program. To change that, right-click a clip, choose \
             Open with > Choose another app, pick MLV Player and then Always."
        } else {
            "Double-click an .MLV file to play it. If Windows asks which program to use, pick MLV Player and then \
             Always."
        };
        let text = match problem {
            Some(e) => format!("{text}\n\nThe clip details in File Explorer were not changed: {e}."),
            None => text.to_string(),
        };
        let done = Page { title: "MLV Player is installed", text: &text, choice: None, button: Some("Open MLV Player"), failed: false };
        if show(&done).map_err(|e| e.to_string())?.0 {
            std::process::Command::new(exe).spawn().map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}
