#![cfg_attr(windows, windows_subsystem = "windows")]

use mlvplay::gpu::{self, Gpu};
use mlvplay::player::Clip;
use mlvplay::settings::{Demosaic, Fixes, Look};
use mlvplay::{app, lut, stream, thumbnail};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

const HELP: &str = "MLV Player: plays Magic Lantern raw video

usage: mlv-player [FILE.MLV]            open the player
       mlv-player --info FILE           describe a clip
       mlv-player --snapshot OUT.png FILE [--frame N]
       mlv-player --y4m FILE [> out]    decode to a YUV4MPEG2 stream, for
                                        'mlv-player --y4m a.MLV | vlc -'
       mlv-player --bench FILE          measure decoding and GPU speed
       mlv-player --serve FILE          print an address where other players on
                                        this computer can open the clip
       mlv-player --thumbnail OUT.png FILE
       mlv-player --install | --uninstall [--quiet]
                                        Windows: open clips with a double click,
                                        show thumbnails, support mpv and VLC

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
            "--info" | "--y4m" | "--bench" | "--serve" | "--serve-here" | "--install" | "--uninstall" | "--help" | "-h" | "--version" => a.command = Some(name),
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
            "--write-to" => a.out = Some(value()?.into()),
            "--dark" => a.dark = Some(value()?.into()),
            "--lut" => a.lut = Some(value()?.into()),
            "--exposure" => a.look.exposure = num(value()?)?,
            "--width" => a.width = Some(num::<u32>(value()?)?.clamp(16, 8192)),
            _ if name.starts_with("--") => return Err(format!("unknown option {name}")),
            // VLC's scripts only have the address form of a path.
            _ if name.starts_with("file:///") => {
                let p = stream::unpercent(&name[if cfg!(windows) { 8 } else { 7 }..]);
                a.file = Some(p.into());
            }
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
        None => app::run(a.file),
        Some("--help" | "-h") => {
            println!("{HELP}");
            Ok(())
        }
        Some("--version") => {
            println!("mlv-player {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some(c @ ("--install" | "--uninstall")) => setup(c == "--install", a.quiet),
        Some(c) => {
            let file = a.file.as_deref().ok_or("no clip given")?;
            match c {
                "--info" => info(file),
                "--snapshot" => snapshot(&a, file),
                "--y4m" => y4m(&a, file),
                "--serve" => serve(&a, file),
                "--serve-here" => serve_here(file),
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
        // Even sizes, as video formats want.
        let size = ((w * k / 2.0).round() as u32 * 2, (h * k / 2.0).round() as u32 * 2);
        if size.0.max(size.1) > 8192 {
            return Err(format!("{}x{} is too large, use --width", size.0, size.1));
        }
        Ok(Offline { clip, gpu, look, fixes: a.fixes, size })
    }

    fn render(&mut self, index: usize) -> Result<Vec<u8>, String> {
        let f = self.clip.decode(index)?;
        self.gpu.upload(&f);
        self.gpu.develop(&self.clip, &f, &self.fixes);
        self.gpu.render_image(&self.clip, &self.look, self.size.0, self.size.1)
    }

    /// I420. The stream can't name its matrix, so use the one players assume
    /// for the size: BT.709 for HD and BT.601 for anything smaller.
    fn video(&mut self, index: usize) -> Result<Vec<u8>, String> {
        let f = self.clip.decode(index)?;
        self.gpu.upload(&f);
        self.gpu.develop(&self.clip, &f, &self.fixes);
        let (w, h) = self.size;
        let p = self.gpu.start_i420(&self.clip, &self.look, w, h, h > 576);
        self.gpu.finish_i420(p)
    }
}

fn snapshot(a: &Args, file: &Path) -> Result<(), String> {
    let mut o = Offline::new(a, file)?;
    let last = o.clip.mlv.frames.len() - 1;
    let img = o.render(a.frame.min(last))?;
    app::save_png(a.out.as_deref().unwrap(), &img, o.size.0, o.size.1)
}

fn y4m(a: &Args, file: &Path) -> Result<(), String> {
    let mut o = Offline::new(a, file)?;
    let (w, h) = (o.size.0 as usize, o.size.1 as usize);
    let mut out = BufWriter::new(std::io::stdout().lock());
    let fps = (o.clip.mlv.fps * 1000.0).round() as u32;
    let io = |e: std::io::Error| e.to_string();
    writeln!(out, "YUV4MPEG2 W{w} H{h} F{fps}:1000 Ip A1:1 C420mpeg2").map_err(io)?;
    let mut last = None;
    for slot in 0..o.clip.mlv.duration_slots() {
        let i = o.clip.mlv.frame_at_slot(slot);
        if last.as_ref().is_none_or(|(n, _)| *n != i) {
            match o.video(i) {
                Ok(yuv) => last = Some((i, yuv)),
                Err(e) => eprintln!("{e}"), // repeat the previous picture
            }
        }
        if let Some((_, yuv)) = &last {
            let r = out.write_all(b"FRAME\n").and_then(|_| out.write_all(yuv));
            match r {
                // The player on the other end was closed.
                Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => return Ok(()),
                r => r.map_err(io)?,
            }
        }
    }
    out.flush().map_err(io)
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
    // Warm up, then time complete frames.
    let mut run = |f: &mlvplay::decode::Frame| -> Result<(), String> {
        o.gpu.upload(f);
        o.gpu.develop(&o.clip, f, &o.fixes);
        o.gpu.wait()
    };
    run(&frames[0])?;
    let t = Instant::now();
    frames.iter().try_for_each(&mut run)?;
    let gpu = t.elapsed().as_secs_f64() / count as f64;
    println!("upload and develop: {:.1} ms per frame ({:.0} fps)", gpu * 1e3, 1.0 / gpu);
    drop(o);
    // Everything mpv and VLC wait for, short of sending it.
    let v = stream::Virtual::new(Clip::open(file)?);
    v.copy(v.frame_bytes(0, 1), &mut std::io::sink()).map_err(|e| e.to_string())?;
    let t = Instant::now();
    v.copy(v.frame_bytes(1, n.min(200)), &mut std::io::sink()).map_err(|e| e.to_string())?;
    let fps = (n.min(200) - 1) as f64 / t.elapsed().as_secs_f64();
    println!("for other players: {fps:.0} fps, the clip needs {:.0}", v.fps());
    Ok(())
}

/// Starts a copy of this program that outlives it, and passes on its address.
fn serve(a: &Args, file: &Path) -> Result<(), String> {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    #[cfg(windows)]
    keep_output_private();
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut cmd = Command::new(exe);
    cmd.arg("--serve-here").arg(file).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).map_err(|e| e.to_string())?;
    let line = line.trim();
    if !line.starts_with("http") {
        return Err(if line.is_empty() { "the clip could not be opened".into() } else { line.into() });
    }
    match &a.out {
        Some(p) => std::fs::write(p, line).map_err(|e| e.to_string()),
        None => {
            println!("{line}");
            Ok(())
        }
    }
}

fn serve_here(file: &Path) -> Result<(), String> {
    match stream::Server::open(file) {
        Ok(s) => {
            println!("{}", s.url());
            s.run();
        }
        Err(e) => println!("{e}"),
    }
    Ok(())
}

/// Whoever started this program waits until its output is closed, so the copy
/// that stays behind must not inherit it.
#[cfg(windows)]
fn keep_output_private() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(which: u32) -> isize;
        fn SetHandleInformation(handle: isize, mask: u32, flags: u32) -> i32;
    }
    const INHERIT: u32 = 1;
    for which in [-10i32, -11, -12] {
        // SAFETY: plain Win32 calls; a missing handle just makes the second fail.
        unsafe { SetHandleInformation(GetStdHandle(which as u32), INHERIT, 0) };
    }
}

fn thumbnail(a: &Args, file: &Path) -> Result<(), String> {
    let clip = Clip::open(file)?;
    let t = thumbnail::render(&clip, thumbnail::best_frame(&clip), a.width.unwrap_or(1024))?;
    app::save_png(a.out.as_deref().unwrap(), &t.rgba, t.width, t.height)
}

#[cfg(windows)]
fn setup(install: bool, quiet: bool) -> Result<(), String> {
    use mlvplay::install;
    let r = if install { install::install() } else { install::uninstall() };
    if quiet {
        return r.map(|text| println!("{text}"));
    }
    let (level, text) = match &r {
        Ok(t) => (rfd::MessageLevel::Info, t.clone()),
        Err(e) => (rfd::MessageLevel::Error, format!("That didn't work: {e}")),
    };
    rfd::MessageDialog::new().set_level(level).set_title("MLV Player").set_description(text).show();
    r.map(|_| ())
}

#[cfg(not(windows))]
fn setup(_: bool, _: bool) -> Result<(), String> {
    Err("this option is for Windows".into())
}
