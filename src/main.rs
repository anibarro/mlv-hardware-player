#![cfg_attr(windows, windows_subsystem = "windows")]

use mlvplay::gpu::{self, Gpu};
use mlvplay::player::Clip;
use mlvplay::settings::{Demosaic, Fixes, Look};
use mlvplay::{app, lut, thumbnail};
use std::path::{Path, PathBuf};
use std::time::Instant;

const HELP: &str = "MLV Player: plays Magic Lantern raw video

usage: mlv-player [FILE.MLV]            open the player
       mlv-player --info FILE           describe a clip
       mlv-player --snapshot OUT.png FILE [--frame N]
       mlv-player --bench FILE          measure decoding and GPU speed
       mlv-player --thumbnail OUT.png FILE
       mlv-player --install             Linux: install the downloaded player
       mlv-player --uninstall [--quiet] Windows, Linux: remove the installed player

options for the commands above:
  --no-fixes            leave sensor defects in
  --demosaic NAME       bilinear, malvar or rcd (default)
  --chroma-smooth N     2, 3 or 5
  --pattern-noise       remove row and column noise
  --dark FILE.MLV       subtract a dark frame
  --lut FILE.cube       apply a 3D LUT
  --exposure STOPS
  --width N             scale the output

The WGPU_BACKEND variable picks the graphics API: vulkan, dx12 or metal.";

#[derive(Default)]
struct Args {
    command: Option<String>,
    out: Option<PathBuf>,
    file: Option<PathBuf>,
    frame: usize,
    dark: Option<PathBuf>,
    lut: Option<PathBuf>,
    width: Option<u32>,
    quiet: bool,
    fixes: Fixes,
    look: Look,
}

fn parse() -> Result<Args, String> {
    let mut a = Args::default();
    let mut it = std::env::args_os().skip(1);
    while let Some(arg) = it.next() {
        let name = arg.to_string_lossy().into_owned();
        let mut value = || it.next().ok_or(format!("{name} needs a value"));
        fn num<T: std::str::FromStr>(v: std::ffi::OsString) -> Result<T, String> {
            v.to_str().and_then(|s| s.parse().ok()).ok_or(format!("bad number {v:?}"))
        }
        match name.as_str() {
            "--info" | "--bench" | "--install" | "--uninstall" | "--remove-details" | "--help" | "-h" | "--version" => a.command = Some(name),
            "--snapshot" | "--thumbnail" => {
                a.out = Some(value()?.into());
                a.command = Some(name);
            }
            "--frame" => a.frame = num(value()?)?,
            "--quiet" => a.quiet = true,
            "--no-fixes" => a.fixes.enabled = false,
            "--pattern-noise" => a.fixes.pattern_noise = true,
            "--chroma-smooth" => {
                a.fixes.chroma_smooth = num(value()?)?;
                if !matches!(a.fixes.chroma_smooth, 2 | 3 | 5) {
                    return Err("--chroma-smooth takes 2, 3 or 5".into());
                }
            }
            "--demosaic" => {
                a.fixes.demosaic = match value()?.to_str() {
                    Some("bilinear") => Demosaic::Bilinear,
                    Some("malvar") => Demosaic::Malvar,
                    Some("rcd") => Demosaic::Rcd,
                    _ => return Err("--demosaic takes bilinear, malvar or rcd".into()),
                }
            }
            "--dark" => a.dark = Some(value()?.into()),
            "--lut" => a.lut = Some(value()?.into()),
            "--exposure" => a.look.exposure = num(value()?)?,
            "--width" => a.width = Some(num::<u32>(value()?)?.clamp(16, 8192)),
            _ if name.starts_with("--") => return Err(format!("unknown option {name}")),
            _ => a.file = Some(arg.into()),
        }
    }
    Ok(a)
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn,wgpu_hal=error")).init();
    #[cfg(windows)]
    attach_console();
    let r = parse().and_then(|a| match a.command.as_deref() {
        None => app::run(a.file).inspect_err(|e| show_error(e)),
        Some("--help" | "-h") => {
            println!("{HELP}");
            Ok(())
        }
        Some("--version") => {
            println!("mlv-player {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        #[cfg(target_os = "linux")]
        Some("--install") => mlvplay::linux::install(),
        #[cfg(not(target_os = "linux"))]
        Some("--install") => Err("this option is for Linux".into()),
        Some("--uninstall") => uninstall(a.quiet),
        // Part of uninstalling, started as administrator.
        #[cfg(windows)]
        Some(mlvplay::install::REMOVE_DETAILS) => mlvplay::install::remove_details(),
        Some(c) => {
            let file = a.file.as_deref().ok_or("no clip given")?;
            match c {
                "--info" => info(file),
                "--snapshot" => snapshot(&a, file),
                "--thumbnail" => thumbnail(&a, file),
                _ => bench(&a, file),
            }
        }
    });
    if let Err(e) = r {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

/// Started from a menu, nobody sees what is printed.
fn show_error(e: &str) {
    if cfg!(target_os = "linux") {
        rfd::MessageDialog::new().set_title("MLV Player").set_description(e).set_level(rfd::MessageLevel::Error).show();
    }
}

/// A windowed program has no console of its own; borrow the caller's so that
/// the command line options can print. Redirected output is left alone.
#[cfg(windows)]
fn attach_console() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn AttachConsole(process: u32) -> i32;
    }
    const PARENT: u32 = u32::MAX;
    // SAFETY: plain Win32 call without pointers; failure just means no console.
    unsafe { AttachConsole(PARENT) };
}

fn info(file: &Path) -> Result<(), String> {
    println!("{}", app::describe(&Clip::open(file)?));
    Ok(())
}

struct Offline {
    clip: Clip,
    gpu: Gpu,
    look: Look,
    fixes: Fixes,
    size: (u32, u32),
}

impl Offline {
    fn new(a: &Args, file: &Path) -> Result<Offline, String> {
        let mut clip = Clip::open(file)?;
        if let Some(d) = &a.dark {
            clip.load_dark(d)?;
        }
        let (info, device, queue) = gpu::headless()?;
        eprintln!("{} ({:?})", info.name, info.backend);
        let mut gpu = Gpu::new(&device, &queue, eframe::wgpu::TextureFormat::Rgba8Unorm);
        gpu.set_clip(&clip)?;
        if let Some(l) = &a.lut {
            let text = std::fs::read_to_string(l).map_err(|e| format!("{}: {e}", l.display()))?;
            gpu.set_lut(Some(&lut::parse_cube("lut", &text)?));
        }
        let mut look = clip.default_look();
        look.exposure += a.look.exposure;
        let (w, h) = clip.display_size();
        let k = a.width.map_or(1.0, |v| v as f32 / w);
        let size = ((w * k).round() as u32, (h * k).round() as u32);
        if size.0.max(size.1) > 8192 {
            return Err(format!("{}x{} is too large, use --width", size.0, size.1));
        }
        Ok(Offline { clip, gpu, look, fixes: a.fixes, size })
    }

    fn render(&mut self, index: usize) -> Result<Vec<u8>, String> {
        let f = self.clip.decode(index)?;
        self.gpu.upload(&f);
        self.gpu.develop(&self.clip, &f, &self.fixes, false);
        self.gpu.render_image(&self.clip, &self.look, self.size.0, self.size.1)
    }
}

fn snapshot(a: &Args, file: &Path) -> Result<(), String> {
    let mut o = Offline::new(a, file)?;
    let last = o.clip.mlv.frames.len() - 1;
    let img = o.render(a.frame.min(last))?;
    app::save_png(a.out.as_deref().unwrap(), &img, o.size.0, o.size.1)
}

fn bench(a: &Args, file: &Path) -> Result<(), String> {
    let t = Instant::now();
    let mut o = Offline::new(a, file)?;
    println!("open: {:.0} ms", t.elapsed().as_secs_f64() * 1e3);
    let n = o.clip.mlv.frames.len();
    let count = n.min(48);
    let t = Instant::now();
    let frames: Vec<_> = (0..count).map(|i| o.clip.decode(i)).collect::<Result<_, _>>()?;
    let one = t.elapsed().as_secs_f64() / count as f64;
    println!("decode: {:.1} ms per frame on one core", one * 1e3);
    let mut time = |what: &str, fixes: &Fixes, half: bool| -> Result<(), String> {
        let mut run = |f: &mlvplay::decode::Frame| -> Result<(), String> {
            o.gpu.upload(f);
            o.gpu.develop(&o.clip, f, fixes, half && Gpu::can_halve(&o.clip, f, fixes));
            o.gpu.wait()
        };
        // Warm up, then time complete frames.
        run(&frames[0])?;
        let t = Instant::now();
        frames.iter().try_for_each(&mut run)?;
        let gpu = t.elapsed().as_secs_f64() / count as f64;
        println!("upload and develop, {what}: {:.1} ms per frame ({:.0} fps)", gpu * 1e3, 1.0 / gpu);
        Ok(())
    };
    for (name, demosaic) in [("fast", Demosaic::Bilinear), ("good", Demosaic::Malvar), ("best", Demosaic::Rcd)] {
        time(name, &Fixes { demosaic, ..a.fixes }, false)?;
    }
    time("half size", &a.fixes, true)?;
    Ok(())
}

fn thumbnail(a: &Args, file: &Path) -> Result<(), String> {
    let clip = Clip::open(file)?;
    let t = thumbnail::render(&clip, thumbnail::best_frame(&clip), a.width.unwrap_or(1024))?;
    app::save_png(a.out.as_deref().unwrap(), &t.rgba, t.width, t.height)
}

#[cfg(windows)]
fn uninstall(quiet: bool) -> Result<(), String> {
    use rfd::{MessageButtons, MessageDialog, MessageDialogResult};
    let ask = |text: &str| MessageDialog::new().set_title("MLV Player").set_description(text);
    if !quiet {
        let sure = ask("Remove MLV Player from this computer? Your clips stay where they are.");
        if sure.set_buttons(MessageButtons::YesNo).show() != MessageDialogResult::Yes {
            return Ok(());
        }
    }
    use mlvplay::install;
    // Quietly there is nobody to ask for an administrator, so that part stays.
    if !quiet && install::has_details() {
        if let Err(e) = install::as_administrator(install::REMOVE_DETAILS) {
            let text = format!(
                "The clip details in File Explorer's right pane could not be removed: {e}.\n\n\
                 Remove the player anyway? To remove the details later, install it again."
            );
            if ask(&text).set_buttons(MessageButtons::YesNo).show() != MessageDialogResult::Yes {
                return Ok(());
            }
        }
    }
    let r = install::uninstall();
    if !quiet {
        ask(&r.clone().map_or_else(|e| format!("That didn't work: {e}"), |_| "MLV Player was removed.".into())).show();
    }
    r
}

#[cfg(target_os = "linux")]
fn uninstall(quiet: bool) -> Result<(), String> {
    if quiet { mlvplay::linux::uninstall() } else { app::ask_uninstall() }
}

#[cfg(not(any(windows, target_os = "linux")))]
fn uninstall(_: bool) -> Result<(), String> {
    Err("this option is for Windows and Linux".into())
}
