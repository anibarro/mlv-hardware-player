//! The player window.

use crate::audio::{Audio, Track};
use crate::decode::Frame;
use crate::gpu::{self, Gpu, Viewport};
use crate::lut::{self, Lut};
use crate::player::{Clip, Clock, Decoder};
use crate::settings::{Auto, Curve, Demosaic, Fixes, Look};
use crate::focus;
use eframe::egui::{self, Align2, Color32, Key, Pos2, Rect, Sense, Vec2, ViewportCommand, vec2};
use eframe::{egui_wgpu, wgpu};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub fn run(file: Option<PathBuf>) -> Result<(), String> {
    let mut setup = egui_wgpu::WgpuSetupCreateNew::without_display_handle();
    setup.instance_descriptor.backends = gpu::backends();
    setup.native_adapter_selector = Some(Arc::new(|adapters, surface| {
        adapters
            .iter()
            .filter(|a| surface.is_none_or(|s| a.is_surface_supported(s)))
            .min_by_key(|a| gpu::rank(&a.get_info()))
            .cloned()
            .ok_or_else(|| "no graphics card with Vulkan, Metal or DirectX 12 was found".into())
    }));
    setup.device_descriptor = Arc::new(|adapter| wgpu::DeviceDescriptor {
        label: Some("player"),
        required_limits: gpu::limits(adapter),
        ..Default::default()
    });
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("MLV Player")
            .with_icon(icon())
            .with_inner_size([1280.0, 760.0])
            .with_min_inner_size([480.0, 320.0])
            .with_drag_and_drop(true),
        wgpu_options: egui_wgpu::WgpuConfiguration { wgpu_setup: setup.into(), ..Default::default() },
        ..Default::default()
    };
    start(options, Box::new(|cc| Ok(Box::new(App::new(cc, file)?)))).map_err(|e| format!("Couldn't start the player: {e}"))
}

#[cfg(not(target_os = "macos"))]
fn start(options: eframe::NativeOptions, app: eframe::AppCreator) -> eframe::Result {
    eframe::run_native("mlv-player", options, app)
}

#[cfg(target_os = "macos")]
fn start(options: eframe::NativeOptions, app: eframe::AppCreator) -> eframe::Result {
    let events = winit::event_loop::EventLoop::<eframe::UserEvent>::with_user_event().build()?;
    crate::mac::accept_files();
    crate::mac::start_addons();
    let mut app = eframe::create_native("mlv-player", options, app, &events);
    Ok(events.run_app(&mut app)?)
}

fn icon() -> egui::IconData {
    // The Dock shows the one of the app bundle.
    if cfg!(target_os = "macos") {
        return egui::IconData::default();
    }
    let mut png = png::Decoder::new(std::io::Cursor::new(include_bytes!("../assets/icon.png")))
        .read_info()
        .expect("built-in icon");
    let (width, height) = png.info().size();
    let mut rgba = vec![0; width as usize * height as usize * 4];
    png.next_frame(&mut rgba).expect("built-in icon");
    egui::IconData { rgba, width, height }
}

pub fn save_png(path: &Path, rgba: &[u8], w: u32, h: u32) -> Result<(), String> {
    let file = std::fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    let rgb: Vec<u8> = rgba.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect();
    enc.write_header().and_then(|mut w| w.write_image_data(&rgb)).map_err(|e| e.to_string())
}

fn time_text(seconds: f64) -> String {
    let s = seconds.max(0.0) as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{:02}:{:02}", s / 60, s % 60)
    }
}

/// Clip facts as label and value.
fn facts(c: &Clip) -> Vec<(&'static str, String)> {
    let m = &c.mlv;
    let mut v = vec![];
    let camera = if m.meta.camera_name.is_empty() { c.camera.name.into() } else { m.meta.camera_name.clone() };
    v.push(("Camera", if c.camera.is_known() { camera } else { format!("{camera} (no colour profile, using 5D Mark III)") }));
    if !m.meta.lens.is_empty() {
        v.push(("Lens", m.meta.lens.clone()));
    }
    let mut shot = vec![];
    if m.meta.focal_length > 0 {
        shot.push(format!("{} mm", m.meta.focal_length));
    }
    if m.meta.aperture > 0 {
        shot.push(format!("f/{:.1}", m.meta.aperture as f32 / 100.0));
    }
    if m.meta.shutter_us > 0 {
        shot.push(format!("1/{:.0} s", 1e6 / m.meta.shutter_us as f64));
    }
    if m.meta.iso > 0 {
        shot.push(format!("ISO {}", m.meta.iso));
    }
    if !shot.is_empty() {
        v.push(("Exposure", shot.join(", ")));
    }
    if !m.meta.date.is_empty() {
        v.push(("Recorded", m.meta.date.clone()));
    }
    v.push(("Frame", format!("{} x {}", m.width, m.height)));
    let (dw, dh) = c.display_size();
    if (dw as u32, dh as u32) != (m.width, m.height) {
        v.push(("Shown as", format!("{dw:.0} x {dh:.0} (line skipping undone)")));
    }
    let packing = match m.compression {
        crate::mlv::Compression::Lj92 => format!("lossless, about {} bit", ((m.white - m.black) as f32).log2().ceil()),
        _ => format!("{} bit uncompressed", m.bits),
    };
    let white = if m.white == m.file_white { String::new() } else { format!(" (the file says {})", m.file_white) };
    v.push(("Raw", format!("{packing}, black {}, white {}{white}", m.black, m.white)));
    let missing = m.duration_slots() as usize - m.frames.len();
    let dropped = if missing > 0 { format!(", {missing} dropped") } else { String::new() };
    v.push(("Length", format!("{} at {:.3} fps, {} frames{dropped}", time_text(m.duration_slots() as f64 / m.fps), m.fps, m.frames.len())));
    let (kelvin, tint) = c.white_balance();
    let source = if c.as_shot.is_some() { "from the camera" } else { "estimated" };
    v.push(("White bal.", format!("{kelvin:.0} K, tint {tint:+.0}, {source}")));
    v.push(("Sound", m.audio.map_or("none".into(), |a| format!("{} Hz, {} channels", a.rate, a.channels))));
    let focus = match &c.focus {
        Some((_, focus::Source::File)) => "custom map file",
        Some((_, focus::Source::Map)) => "map for this mode",
        Some((_, focus::Source::NearbyMap)) => "map for a nearly identical mode",
        Some((_, focus::Source::Pattern)) => "generated pattern",
        None if focus::has_focus_pixels(m.meta.camera_model) => "no map for this mode",
        None => "not needed for this camera",
    };
    v.push(("Focus pixels", focus.into()));
    v.push(("Bad pixels", format!("{} found", c.analysis.bad_pixels.len())));
    if let Some(d) = c.analysis.dual_iso {
        v.push(("Dual ISO", format!("{:.1} stops apart", d.gain.log2())));
    }
    v
}

pub fn describe(c: &Clip) -> String {
    let mut lines: Vec<String> = facts(c).iter().map(|(k, v)| format!("{k:13} {v}")).collect();
    lines.extend(c.mlv.warnings.iter().map(|w| format!("Warning: {w}")));
    lines.join("\n")
}

enum Event {
    Opened(u64, Result<Box<Clip>, String>),
    Sound(u64, Arc<Track>),
    Pick(Pick, PathBuf),
}

#[derive(Clone, Copy, PartialEq)]
enum Pick {
    Clip,
    Dark,
    Lut,
    Snapshot,
}

struct Loaded {
    clip: Arc<Clip>,
    decoder: Decoder,
    clock: Clock,
    /// On the GPU now, and the fixes it was developed with.
    shown: Option<(Arc<Frame>, Fixes)>,
    error: Option<String>,
    /// Frames that could not be shown in time.
    late: u64,
}

struct View {
    gpu: Gpu,
    clip: Option<Arc<Clip>>,
}

struct App {
    view: Arc<Mutex<View>>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    adapter: String,
    tx: Sender<Event>,
    rx: Receiver<Event>,
    /// Counts open requests, so a slow one can't replace a newer one.
    ticket: u64,
    loading: Option<PathBuf>,
    loaded: Option<Loaded>,
    audio: Option<Audio>,
    fixes: Fixes,
    look: Look,
    lut: Option<Arc<Lut>>,
    looping: bool,
    volume: f32,
    muted: bool,
    panel: bool,
    details: bool,
    /// 0 fits the window, otherwise screen pixels per frame pixel.
    zoom: f32,
    centre: Vec2,
    message: Option<(String, Instant)>,
    last_input: Instant,
}

const SPEEDS: [f64; 6] = [0.25, 0.5, 1.0, 1.5, 2.0, 4.0];
const ICON: Vec2 = vec2(28.0, 22.0);
const FADE_AFTER: Duration = Duration::from_millis(2500);

impl App {
    fn new(cc: &eframe::CreationContext, file: Option<PathBuf>) -> Result<App, String> {
        let rs = cc.wgpu_render_state.as_ref().ok_or("no graphics device")?;
        let info = rs.adapter.get_info();
        cc.egui_ctx.set_theme(egui::Theme::Dark);
        let (tx, rx) = channel();
        let audio = Audio::new().inspect_err(|e| log::warn!("sound is off: {e}")).ok();
        let mut app = App {
            view: Arc::new(Mutex::new(View { gpu: Gpu::new(&rs.device, &rs.queue, rs.target_format), clip: None })),
            device: rs.device.clone(),
            queue: rs.queue.clone(),
            adapter: format!("{} ({:?})", info.name, info.backend),
            tx,
            rx,
            ticket: 0,
            loading: None,
            loaded: None,
            audio,
            fixes: Fixes::default(),
            look: Look::default(),
            lut: None,
            looping: true,
            volume: 1.0,
            muted: false,
            panel: false,
            details: false,
            zoom: 0.0,
            centre: vec2(0.5, 0.5),
            message: None,
            last_input: Instant::now(),
        };
        if let Some(f) = file {
            app.open(&cc.egui_ctx, f);
        }
        Ok(app)
    }

    fn say(&mut self, text: impl Into<String>) {
        self.message = Some((text.into(), Instant::now()));
    }

    fn open(&mut self, ctx: &egui::Context, path: PathBuf) {
        self.ticket += 1;
        self.loading = Some(path.clone());
        let (tx, ctx, ticket) = (self.tx.clone(), ctx.clone(), self.ticket);
        std::thread::spawn(move || {
            // A malformed file must not take the player down.
            let r = std::panic::catch_unwind(|| Clip::open(&path))
                .unwrap_or_else(|_| Err(format!("{} is damaged and can't be opened", path.display())));
            let _ = tx.send(Event::Opened(ticket, r.map(Box::new)));
            ctx.request_repaint();
        });
    }

    fn pick(&self, ctx: &egui::Context, what: Pick) {
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        let clip = self.loaded.as_ref().map(|l| l.clip.mlv.path.clone());
        let frame = self.shown_index();
        std::thread::spawn(move || {
            let mut d = rfd::FileDialog::new();
            if let Some(dir) = clip.as_ref().and_then(|p| p.parent()) {
                d = d.set_directory(dir);
            }
            let r = match what {
                Pick::Clip | Pick::Dark => d
                    .add_filter("Magic Lantern video", &["mlv", "MLV"])
                    .add_filter("All files", &["*"])
                    .pick_file(),
                Pick::Lut => d.add_filter("3D LUT", &["cube", "CUBE"]).pick_file(),
                Pick::Snapshot => {
                    let stem = clip.as_ref().and_then(|p| p.file_stem()).map_or("frame".into(), |s| s.to_string_lossy());
                    d.add_filter("PNG image", &["png"]).set_file_name(format!("{stem}_{frame:05}.png")).save_file()
                }
            };
            if let Some(p) = r {
                let _ = tx.send(Event::Pick(what, p));
                ctx.request_repaint();
            }
        });
    }

    fn shown_index(&self) -> usize {
        self.loaded.as_ref().and_then(|l| l.shown.as_ref()).map_or(0, |(f, _)| f.index)
    }

    fn handle_events(&mut self, ctx: &egui::Context) {
        while let Ok(e) = self.rx.try_recv() {
            match e {
                Event::Opened(t, _) if t != self.ticket => {}
                Event::Opened(_, Err(e)) => {
                    self.loading = None;
                    self.say(e);
                }
                Event::Opened(_, Ok(clip)) => {
                    self.loading = None;
                    self.show_clip(ctx, *clip);
                }
                Event::Sound(t, track) => {
                    if let Some(a) = self.audio.as_ref().filter(|_| t == self.ticket) {
                        a.set_track(Some(track));
                    }
                }
                Event::Pick(Pick::Clip, p) => self.open(ctx, p),
                Event::Pick(Pick::Lut, p) => self.load_lut(&p),
                Event::Pick(Pick::Dark, p) => self.load_dark(ctx, &p),
                Event::Pick(Pick::Snapshot, p) => self.snapshot(&p),
            }
        }
    }

    fn show_clip(&mut self, ctx: &egui::Context, clip: Clip) {
        let clip = Arc::new(clip);
        {
            let mut v = self.view.lock().unwrap();
            v.clip = None;
            if let Err(e) = v.gpu.set_clip(&clip) {
                drop(v);
                self.loaded = None;
                return self.say(e);
            }
            v.clip = Some(clip.clone());
        }
        self.look = Look { use_lut: self.look.use_lut, curve: self.look.curve, ..clip.default_look() };
        self.zoom = 0.0;
        let name = clip.mlv.path.file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned());
        ctx.send_viewport_cmd(ViewportCommand::Title(format!("{name} - MLV Player")));
        if let Some(w) = clip.mlv.warnings.first() {
            let more = clip.mlv.warnings.len() - 1;
            self.say(if more > 0 { format!("{w} (and {more} more, see clip details)") } else { w.clone() });
        }
        if let Some(a) = &self.audio {
            a.set_track(None);
            let (tx, c, ticket) = (self.tx.clone(), clip.clone(), self.ticket);
            std::thread::spawn(move || {
                if let (Some(pcm), Some(f)) = (c.mlv.read_audio(), c.mlv.audio) {
                    let track = Track { pcm, channels: f.channels as usize, rate: f.rate as f64 };
                    let _ = tx.send(Event::Sound(ticket, Arc::new(track)));
                }
            });
        }
        self.start(ctx, clip, 0.0, true);
    }

    fn start(&mut self, ctx: &egui::Context, clip: Arc<Clip>, at: f64, playing: bool) {
        let repaint = ctx.clone();
        let decoder = Decoder::new(clip.clone(), move || repaint.request_repaint());
        let mut clock = Clock::new(clip.mlv.fps);
        clock.seek(at);
        clock.set_playing(playing);
        self.loaded = Some(Loaded { clip, decoder, clock, shown: None, error: None, late: 0 });
    }

    fn load_lut(&mut self, p: &Path) {
        let name = p.file_stem().map_or(String::new(), |s| s.to_string_lossy().into_owned());
        let r = std::fs::read_to_string(p).map_err(|e| e.to_string()).and_then(|t| lut::parse_cube(&name, &t));
        match r {
            Ok(l) => {
                self.view.lock().unwrap().gpu.set_lut(Some(&l));
                self.lut = Some(Arc::new(l));
                self.look.use_lut = true;
            }
            Err(e) => self.say(format!("Can't use this LUT: {e}")),
        }
    }

    fn load_dark(&mut self, ctx: &egui::Context, p: &Path) {
        let Some(l) = &self.loaded else { return };
        let (path, at, playing) = (l.clip.mlv.path.clone(), l.clock.now(), l.clock.playing());
        // Clips are immutable once shared, so make a new one with the dark frame.
        let r = Clip::open(&path).and_then(|mut c| c.load_dark(p).map(|_| c));
        match r {
            Ok(c) => {
                let c = Arc::new(c);
                {
                    let mut v = self.view.lock().unwrap();
                    v.gpu.set_dark_frame(&c);
                    v.clip = Some(c.clone());
                }
                self.fixes.dark_frame = true;
                self.start(ctx, c, at, playing);
            }
            Err(e) => self.say(format!("Can't use this dark frame: {e}")),
        }
    }

    /// Full-size PNG of the frame on screen.
    fn snapshot(&mut self, path: &Path) {
        let Some(l) = &self.loaded else { return };
        let Some((frame, _)) = &l.shown else { return };
        let mut g = Gpu::new(&self.device, &self.queue, wgpu::TextureFormat::Rgba8Unorm);
        let (w, h) = l.clip.display_size();
        let k = (8192.0 / w.max(h)).min(1.0);
        let (w, h) = ((w * k) as u32, (h * k) as u32);
        let r = g.set_clip(&l.clip).and_then(|_| {
            g.set_lut(self.lut.as_deref());
            g.upload(frame);
            g.develop(&l.clip, frame, &self.fixes);
            save_png(path, &g.render_image(&l.clip, &self.look, w, h)?, w, h)
        });
        match r {
            Ok(()) => self.say(format!("Saved {}", path.display())),
            Err(e) => self.say(format!("Couldn't save the picture: {e}")),
        }
    }

    /// Opens the next or previous clip in the folder.
    fn neighbour(&mut self, ctx: &egui::Context, step: isize) {
        let Some(l) = &self.loaded else { return };
        let cur = &l.clip.mlv.path;
        let dir = match cur.parent() {
            Some(p) if !p.as_os_str().is_empty() => p,
            _ => Path::new("."),
        };
        let mut clips: Vec<PathBuf> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .filter_map(|e| Some(e.ok()?.path()))
            .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("mlv")))
            .collect();
        clips.sort();
        let at = clips.iter().position(|p| p.file_name() == cur.file_name());
        let next = at.and_then(|i| i.checked_add_signed(step)).and_then(|i| clips.get(i).cloned());
        match next {
            Some(p) => self.open(ctx, p),
            None => self.say(if step > 0 { "This is the last clip in the folder" } else { "This is the first clip in the folder" }),
        }
    }

    /// Moves by whole frames and pauses.
    fn step(&mut self, by: isize) {
        let Some(l) = &mut self.loaded else { return };
        let m = &l.clip.mlv;
        let i = m.frame_at_slot(l.clock.now() as u32).saturating_add_signed(by).min(m.frames.len() - 1);
        l.clock.set_playing(false);
        l.clock.seek(m.slots[i] as f64);
    }

    fn toggle_play(&mut self) {
        let Some(l) = &mut self.loaded else { return };
        let on = !l.clock.playing();
        // Play at the end starts over.
        if on && l.clock.now() + 1.0 >= l.clip.mlv.duration_slots() as f64 {
            l.clock.seek(0.0);
        }
        l.clock.set_playing(on);
    }

    fn change_speed(&mut self, by: isize) {
        let Some(l) = &mut self.loaded else { return };
        let i = SPEEDS.iter().position(|s| *s >= l.clock.speed).unwrap_or(2);
        let s = SPEEDS[i.saturating_add_signed(by).min(SPEEDS.len() - 1)];
        l.clock.set_speed(s);
        self.say(format!("Speed {s}x"));
    }

    fn keys(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        let pressed = |k| ctx.input(|i| i.key_pressed(k));
        let shift = ctx.input(|i| i.modifiers.shift);
        if pressed(Key::Space) || pressed(Key::K) {
            self.toggle_play();
        }
        let jump = |app: &mut App, seconds: f64| {
            if let Some(l) = &mut app.loaded {
                let end = l.clip.mlv.duration_slots() as f64 - 1.0;
                l.clock.seek((l.clock.now() + seconds * l.clip.mlv.fps).clamp(0.0, end));
            }
        };
        let repeat = |k| ctx.input(|i| i.num_presses(k)) as isize;
        let sideways = repeat(Key::ArrowRight) - repeat(Key::ArrowLeft);
        if sideways != 0 {
            if shift { jump(self, sideways as f64 * 5.0) } else { self.step(sideways) }
        }
        if pressed(Key::J) {
            jump(self, -10.0);
        }
        if pressed(Key::L) {
            jump(self, 10.0);
        }
        if pressed(Key::Home) {
            jump(self, -1e9);
        }
        if pressed(Key::End) {
            jump(self, 1e9);
        }
        let louder = repeat(Key::ArrowUp) - repeat(Key::ArrowDown);
        if louder != 0 {
            self.volume = (self.volume + louder as f32 * 0.05).clamp(0.0, 1.0);
            self.muted = false;
            self.say(format!("Volume {:.0}%", self.volume * 100.0));
        }
        if pressed(Key::M) {
            self.muted = !self.muted;
        }
        if pressed(Key::OpenBracket) {
            self.change_speed(-1);
        }
        if pressed(Key::CloseBracket) {
            self.change_speed(1);
        }
        if pressed(Key::PageDown) {
            self.neighbour(ctx, 1);
        }
        if pressed(Key::PageUp) {
            self.neighbour(ctx, -1);
        }
        if pressed(Key::O) {
            self.pick(ctx, Pick::Clip);
        }
        if pressed(Key::S) && self.loaded.is_some() {
            self.pick(ctx, Pick::Snapshot);
        }
        if pressed(Key::I) {
            self.details = !self.details;
        }
        if pressed(Key::A) {
            self.panel = !self.panel;
        }
        if pressed(Key::X) {
            self.fixes.enabled = !self.fixes.enabled;
            self.say(if self.fixes.enabled { "Fixes on" } else { "Fixes off" });
        }
        if pressed(Key::Z) {
            self.zoom = if self.zoom == 0.0 { 1.0 } else { 0.0 };
        }
        let full = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
        if pressed(Key::F) || pressed(Key::F11) {
            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(!full));
        } else if full && pressed(Key::Escape) {
            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(false));
        }
    }

    /// Picks the frame for this moment and develops it if it is new.
    fn advance(&mut self, ctx: &egui::Context) {
        let Some(l) = &mut self.loaded else { return };
        let m = &l.clip.mlv;
        let end = m.duration_slots() as f64;
        if l.clock.playing() && l.clock.now() >= end {
            if self.looping {
                l.clock.seek(l.clock.now() % end);
            } else {
                l.clock.set_playing(false);
                l.clock.seek(end - 1.0);
            }
        }
        let now = l.clock.now();
        let want = m.frame_at_slot(now as u32);
        let shown = l.shown.as_ref().map(|(f, _)| f.index);
        let playing = l.clock.playing();

        let mut fresh = None;
        l.error = None;
        if shown != Some(want) {
            match l.decoder.get(want) {
                Some(Ok(f)) => fresh = Some(f),
                Some(Err(e)) => l.error = Some(e),
                // Behind: show the newest that is ready rather than freeze.
                None if playing => fresh = l.decoder.latest(shown.filter(|s| *s < want), want),
                None => {}
            }
        }
        l.decoder.request(want, playing, self.looping);

        let stale = l.shown.as_ref().is_some_and(|(_, f)| *f != self.fixes);
        if fresh.is_some() || stale {
            let frame = fresh.clone().unwrap_or_else(|| l.shown.as_ref().unwrap().0.clone());
            if let (true, Some(s)) = (playing && fresh.is_some(), shown) {
                l.late += frame.index.saturating_sub(s + 1).min(100) as u64;
            }
            let mut v = self.view.lock().unwrap();
            if fresh.is_some() {
                v.gpu.upload(&frame);
            }
            v.gpu.develop(&l.clip, &frame, &self.fixes);
            l.shown = Some((frame, self.fixes));
        }
        if let Some(a) = &self.audio {
            a.sync(l.clock, if self.muted { 0.0 } else { self.volume });
        }
        if playing {
            // Wake up just when the next frame is due.
            let next = m.slots.get(want + 1).map_or(end, |s| *s as f64);
            let wait = ((next - l.clock.now()) / (m.fps * l.clock.speed)).clamp(0.0, 0.5);
            ctx.request_repaint_after(Duration::from_secs_f64(wait));
        }
    }

    fn picture(&mut self, ui: &mut egui::Ui, area: Rect) {
        let Some(l) = &self.loaded else { return };
        let r = ui.interact(area, ui.scope_id().with("picture"), Sense::click_and_drag());
        let ppp = ui.ctx().pixels_per_point();
        let (w, h) = l.clip.display_size();
        let fit = (area.width() * ppp / w).min(area.height() * ppp / h);

        // The wheel, or two fingers spread on a touchpad.
        let by = ui.input(|i| (i.smooth_scroll_delta.y * 0.004).exp() * i.zoom_delta());
        let mut scale = if self.zoom > 0.0 { self.zoom } else { fit };
        if let (Some(at), true) = (r.hover_pos(), by != 1.0) {
            let new = (scale * by).clamp(fit.min(1.0), 16.0);
            // Keep the point under the cursor where it is.
            let off = (at - area.center()) * ppp / vec2(w, h);
            self.centre += off / scale - off / new;
            scale = new;
            self.zoom = if new <= fit * 1.001 { 0.0 } else { new };
        }
        if r.dragged() {
            self.centre -= r.drag_delta() * ppp / vec2(w, h) / scale;
        }
        // Don't let the picture leave the window.
        let half = area.size() * ppp / vec2(w, h) / scale * 0.5;
        for i in 0..2 {
            self.centre[i] = if half[i] >= 0.5 { 0.5 } else { self.centre[i].clamp(half[i], 1.0 - half[i]) };
        }
        if r.double_clicked() {
            let full = ui.input(|i| i.viewport().fullscreen.unwrap_or(false));
            ui.ctx().send_viewport_cmd(ViewportCommand::Fullscreen(!full));
        } else if r.clicked() {
            self.toggle_play();
        }
        let Some(l) = &self.loaded else { return };
        if l.shown.is_none() {
            return;
        }

        let size = vec2(w, h) * scale / ppp;
        let whole = Rect::from_min_size(area.center() - self.centre * size, size);
        let vis = whole.intersect(area);
        if !vis.is_positive() {
            return;
        }
        // Whole screen pixels, so 1:1 really is 1:1.
        let snap = |p: Pos2| ((p.to_vec2() * ppp).round() / ppp).to_pos2();
        let vis = Rect::from_min_max(snap(vis.min), snap(vis.max));
        let origin = (vis.min - whole.min) / size;
        let part = vis.size() / size;
        let vp = Viewport {
            uv_origin: [origin.x, origin.y],
            uv_size: [part.x, part.y],
            pixels: [vis.width() * ppp, vis.height() * ppp],
        };
        let paint = Paint { view: self.view.clone(), look: self.look, vp };
        ui.painter().add(egui_wgpu::Callback::new_paint_callback(vis, paint));
    }

    fn controls(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if self.loaded.is_some() {
            self.timeline(ui);
        }
        ui.horizontal(|ui| {
            if ui.button("Open").on_hover_text("Open a clip (O)").clicked() {
                self.pick(&ctx, Pick::Clip);
            }
            let Some(l) = &self.loaded else { return };
            let (playing, speed) = (l.clock.playing(), l.clock.speed);
            if icon_button(ui, Icon::Previous, "Previous clip (Page Up)", false, ICON).clicked() {
                self.neighbour(&ctx, -1);
            }
            if icon_button(ui, Icon::StepBack, "Back one frame (Left)", false, ICON).clicked() {
                self.step(-1);
            }
            let icon = if playing { Icon::Pause } else { Icon::Play };
            if icon_button(ui, icon, "Play or pause (Space)", false, vec2(40.0, 26.0)).clicked() {
                self.toggle_play();
            }
            if icon_button(ui, Icon::StepForward, "Forward one frame (Right)", false, ICON).clicked() {
                self.step(1);
            }
            if icon_button(ui, Icon::Next, "Next clip (Page Down)", false, ICON).clicked() {
                self.neighbour(&ctx, 1);
            }
            if icon_button(ui, Icon::Repeat, "Repeat", self.looping, ICON).clicked() {
                self.looping = !self.looping;
            }
            let Some(l) = &mut self.loaded else { return };
            let m = &l.clip.mlv;
            let now = l.clock.now().min(m.duration_slots() as f64 - 1.0);
            ui.monospace(format!("{} / {}", time_text(now / m.fps), time_text(m.duration_slots() as f64 / m.fps)));
            ui.weak(format!("frame {}", now as u32 + 1));

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if icon_button(ui, Icon::FullScreen, "Full screen (F)", false, ICON).clicked() {
                    let full = ui.input(|i| i.viewport().fullscreen.unwrap_or(false));
                    ctx.send_viewport_cmd(ViewportCommand::Fullscreen(!full));
                }
                ui.toggle_value(&mut self.panel, "Adjust").on_hover_text("Fixes, colour and exposure (A)");
                ui.toggle_value(&mut self.details, "Info").on_hover_text("Clip details (I)");
                egui::ComboBox::from_id_salt("speed").width(56.0).selected_text(format!("{speed}x")).show_ui(ui, |ui| {
                    for s in SPEEDS {
                        if ui.selectable_label(s == speed, format!("{s}x")).clicked()
                            && let Some(l) = &mut self.loaded
                        {
                            l.clock.set_speed(s);
                        }
                    }
                });
                if self.audio.is_some() && self.loaded.as_ref().is_some_and(|l| l.clip.mlv.audio.is_some()) {
                    ui.spacing_mut().slider_width = 70.0;
                    if ui.add(egui::Slider::new(&mut self.volume, 0.0..=1.0).show_value(false)).changed() {
                        self.muted = false;
                    }
                    let icon = if self.muted { Icon::Muted } else { Icon::Sound };
                    if icon_button(ui, icon, "Mute (M)", false, ICON).clicked() {
                        self.muted = !self.muted;
                    }
                }
            });
        });
    }

    fn timeline(&mut self, ui: &mut egui::Ui) {
        let Some(l) = &mut self.loaded else { return };
        let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 16.0), Sense::click_and_drag());
        let end = (l.clip.mlv.duration_slots() as f64 - 1.0).max(1.0);
        if let (true, Some(p)) = (r.dragged() || r.clicked(), r.interact_pointer_pos()) {
            let at = ((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0) as f64;
            l.clock.seek((at * end).floor());
        }
        let bar = Rect::from_center_size(rect.center(), vec2(rect.width(), if r.hovered() { 6.0 } else { 4.0 }));
        let x = |slot: f64| bar.left() + bar.width() * (slot / end).min(1.0) as f32;
        let to = |x: f32| Rect::from_min_max(bar.min, Pos2::new(x, bar.max.y));
        let (p, now) = (ui.painter(), l.clock.now());
        p.rect_filled(bar, 2.0, Color32::from_white_alpha(40));
        p.rect_filled(to(x(now + l.decoder.buffered() as f64)), 2.0, Color32::from_white_alpha(50));
        p.rect_filled(to(x(now)), 2.0, ui.visuals().selection.bg_fill);
        p.circle_filled(Pos2::new(x(now), bar.center().y), 6.0, Color32::WHITE);
    }

    fn adjust_panel(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let clip = self.loaded.as_ref().map(|l| l.clip.clone());
        let slider = |ui: &mut egui::Ui, name: &str, v: &mut f32, range, reset: f32| {
            ui.label(name);
            let r = ui.add(egui::Slider::new(v, range).max_decimals(2));
            if r.double_clicked() {
                *v = reset;
            }
            r.on_hover_text("Double-click to reset");
            ui.end_row();
        };

        ui.heading("Picture");
        let l = &mut self.look;
        egui::Grid::new("look").num_columns(2).show(ui, |ui| {
            let start = clip.as_ref().map_or(Look::default(), |c| c.default_look());
            slider(ui, "Exposure", &mut l.exposure, -4.0..=6.0, start.exposure);
            slider(ui, "Contrast", &mut l.contrast, -0.5..=1.0, 0.0);
            slider(ui, "Saturation", &mut l.saturation, 0.0..=2.0, 1.0);
            slider(ui, "Sharpen", &mut l.sharpen, 0.0..=2.0, 0.0);
            ui.label("Temperature");
            if ui.add(egui::Slider::new(&mut l.kelvin, 2000.0..=12000.0).suffix(" K").max_decimals(0)).double_clicked() {
                l.kelvin = start.kelvin;
            }
            ui.end_row();
            slider(ui, "Tint", &mut l.tint, -100.0..=100.0, start.tint);
            ui.label("White balance");
            ui.horizontal(|ui| {
                if let Some(c) = &clip {
                    if ui.add_enabled(c.as_shot.is_some(), egui::Button::new("Camera")).on_hover_text("As set on the camera").clicked() {
                        (l.kelvin, l.tint) = c.as_shot.unwrap();
                    }
                    if ui.button("Auto").on_hover_text("Estimated from the picture").clicked() {
                        (l.kelvin, l.tint) = c.analysis.auto_wb;
                    }
                }
            });
            ui.end_row();
            ui.label("Tone curve");
            egui::ComboBox::from_id_salt("curve")
                .selected_text(match l.curve {
                    Curve::Standard => "Standard",
                    Curve::Rec709 => "Rec.709",
                    Curve::Log => "Log (LogC3)",
                    Curve::Linear => "Linear",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut l.curve, Curve::Standard, "Standard");
                    ui.selectable_value(&mut l.curve, Curve::Rec709, "Rec.709");
                    ui.selectable_value(&mut l.curve, Curve::Log, "Log (LogC3)");
                    ui.selectable_value(&mut l.curve, Curve::Linear, "Linear");
                });
            ui.end_row();
        });
        ui.checkbox(&mut l.rebuild_highlights, "Rebuild clipped highlights");
        ui.horizontal(|ui| {
            if ui.button("Load LUT…").clicked() {
                self.pick(&ctx, Pick::Lut);
            }
            if let Some(lut) = &self.lut {
                ui.checkbox(&mut self.look.use_lut, &lut.name);
            }
        });

        ui.separator();
        ui.heading("Sensor fixes");
        ui.checkbox(&mut self.fixes.enabled, "Apply fixes").on_hover_text("Compare with and without (X)");
        ui.add_enabled_ui(self.fixes.enabled, |ui| {
            let f = &mut self.fixes;
            let has = |on: bool, none: &'static str| if on { "" } else { none };
            let focus = clip.as_ref().is_some_and(|c| c.focus.is_some());
            ui.add_enabled(focus, egui::Checkbox::new(&mut f.focus_pixels, format!("Focus pixels{}", has(focus, " (none on this clip)"))));
            let n = clip.as_ref().map_or(0, |c| c.analysis.bad_pixels.len());
            ui.checkbox(&mut f.bad_pixels, format!("Bad pixels ({n} found)"));
            let dark = clip.as_ref().is_some_and(|c| c.dark.is_some());
            ui.horizontal(|ui| {
                ui.add_enabled(dark, egui::Checkbox::new(&mut self.fixes.dark_frame, "Dark frame"));
                if ui.button("Load…").on_hover_text("A clip shot with the lens cap on").clicked() {
                    self.pick(&ctx, Pick::Dark);
                }
            });
            let f = &mut self.fixes;
            ui.checkbox(&mut f.pattern_noise, "Pattern noise").on_hover_text("Row and column noise in deep shadows");
            egui::Grid::new("fixes").num_columns(2).show(ui, |ui| {
                ui.label("Vertical stripes");
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut f.stripes, Auto::Off, "Off");
                    ui.selectable_value(&mut f.stripes, Auto::Auto, "Auto");
                    ui.selectable_value(&mut f.stripes, Auto::On, "On");
                });
                ui.end_row();
                if clip.as_ref().is_some_and(|c| c.analysis.dual_iso.is_some()) {
                    ui.label("Dual ISO");
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut f.dual_iso, Auto::Off, "Off");
                        ui.selectable_value(&mut f.dual_iso, Auto::Auto, "Merge");
                    });
                    ui.end_row();
                }
                ui.label("Chroma smooth");
                ui.horizontal(|ui| {
                    for (v, n) in [(0, "Off"), (2, "2x2"), (3, "3x3"), (5, "5x5")] {
                        ui.selectable_value(&mut f.chroma_smooth, v, n);
                    }
                });
                ui.end_row();
            });
        });
        ui.horizontal(|ui| {
            ui.label("Demosaic");
            let d = &mut self.fixes.demosaic;
            ui.selectable_value(d, Demosaic::Bilinear, "Fast");
            ui.selectable_value(d, Demosaic::Malvar, "Good");
            ui.selectable_value(d, Demosaic::Rcd, "Best");
        });

        ui.separator();
        ui.horizontal(|ui| {
            if ui.button("Reset all").clicked() {
                self.fixes = Fixes::default();
                self.look = clip.as_ref().map_or(Look::default(), |c| c.default_look());
            }
            if ui.add_enabled(clip.is_some(), egui::Button::new("Save picture…")).on_hover_text("Current frame as PNG (S)").clicked() {
                self.pick(&ctx, Pick::Snapshot);
            }
        });
    }

    fn overlays(&mut self, ui: &mut egui::Ui, area: Rect) {
        let note = |ui: &egui::Ui, at: Pos2, anchor: Align2, text: String, size: f32| {
            let p = ui.painter();
            let g = p.layout(text, egui::FontId::proportional(size), Color32::from_gray(235), area.width() * 0.8);
            let r = anchor.anchor_size(at, g.size());
            p.rect_filled(r.expand(8.0), 6.0, Color32::from_black_alpha(190));
            p.galley(r.min, g, Color32::WHITE);
        };
        if let Some(p) = &self.loading {
            let name = p.file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned());
            note(ui, area.center(), Align2::CENTER_CENTER, format!("Opening {name}…"), 16.0);
        } else if self.loaded.is_none() {
            let text = "Drop an MLV clip here, or press O to open one";
            ui.painter().text(area.center(), Align2::CENTER_CENTER, text, egui::FontId::proportional(20.0), Color32::from_gray(170));
        }
        if self.details
            && let Some(l) = &self.loaded
        {
            let mut t = describe(&l.clip);
            let shown = l.shown.as_ref().map_or(0, |(f, _)| f.index + 1);
            t += &format!("\nGraphics      {}\nPlayback      frame {shown}, {} ready, {} skipped", self.adapter, l.decoder.buffered(), l.late);
            let font = egui::FontId::monospace(13.0);
            let g = ui.painter().layout(t, font, Color32::from_gray(235), area.width() * 0.8);
            let r = Rect::from_min_size(area.min + vec2(20.0, 20.0), g.size());
            ui.painter().rect_filled(r.expand(10.0), 6.0, Color32::from_black_alpha(190));
            ui.painter().galley(r.min, g, Color32::WHITE);
        }
        if let Some(e) = self.loaded.as_ref().and_then(|l| l.error.clone()) {
            note(ui, area.center_top() + vec2(0.0, 24.0), Align2::CENTER_TOP, e, 14.0);
        }
        if let Some((t, at)) = &self.message {
            let left = Duration::from_secs(4).saturating_sub(at.elapsed());
            if left.is_zero() {
                self.message = None;
            } else {
                note(ui, area.center_top() + vec2(0.0, 24.0), Align2::CENTER_TOP, t.clone(), 14.0);
                ui.ctx().request_repaint_after(left);
            }
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.handle_events(&ctx);
        if let Some(p) = ctx.input(|i| i.raw.dropped_files.first().map(|f| f.path().to_path_buf())) {
            self.open(&ctx, p);
        }
        #[cfg(target_os = "macos")]
        if let Some(p) = crate::mac::opened(&ctx) {
            self.open(&ctx, p);
        }
        self.keys(&ctx);
        self.advance(&ctx);

        // In full screen the controls and the pointer go away while playing.
        let full = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
        if ctx.input(|i| i.pointer.is_moving() || i.pointer.any_down() || !i.events.is_empty()) {
            self.last_input = Instant::now();
        }
        let playing = self.loaded.as_ref().is_some_and(|l| l.clock.playing());
        let idle = self.last_input.elapsed() > FADE_AFTER;
        let bare = full && playing && idle && !self.panel;
        if bare {
            ctx.set_cursor_icon(egui::CursorIcon::None);
        } else {
            let frame = egui::Frame::side_top_panel(ui.style()).inner_margin(8.0);
            egui::Panel::bottom("controls").frame(frame).show(ui, |ui| self.controls(ui));
            if self.panel {
                egui::Panel::right("adjust").default_size(310.0).show(ui, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| self.adjust_panel(ui));
                });
            }
        }
        egui::CentralPanel::default().frame(egui::Frame::NONE.fill(Color32::BLACK)).show(ui, |ui| {
            let area = ui.max_rect();
            self.picture(ui, area);
            self.overlays(ui, area);
        });
    }
}

#[derive(Clone, Copy)]
enum Icon {
    Play,
    Pause,
    StepBack,
    StepForward,
    Previous,
    Next,
    Repeat,
    Sound,
    Muted,
    FullScreen,
}

/// Drawn by hand: the built-in fonts don't have media symbols.
fn icon_button(ui: &mut egui::Ui, icon: Icon, name: &str, active: bool, size: Vec2) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(size, Sense::click());
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    let look = ui.style().interact_selectable(&r, active);
    let p = ui.painter();
    p.rect_filled(rect, 4.0, look.weak_bg_fill);
    let k = size.y * 0.26;
    let at = |x: f32, y: f32| rect.center() + vec2(x, y) * k;
    let c = look.fg_stroke.color;
    let line = egui::Stroke::new(1.6, c);
    let triangle = |x0: f32, x1: f32| {
        p.add(egui::Shape::convex_polygon(vec![at(x0, -1.0), at(x1, 0.0), at(x0, 1.0)], c, egui::Stroke::NONE));
    };
    let bar = |x: f32, w: f32| {
        p.rect_filled(Rect::from_min_max(at(x, -1.0), at(x + w, 1.0)), 0.0, c);
    };
    let path = |v: &[(f32, f32)]| {
        p.add(egui::Shape::line(v.iter().map(|q| at(q.0, q.1)).collect(), line));
    };
    match icon {
        Icon::Play => triangle(-0.75, 1.0),
        Icon::Pause => {
            bar(-0.8, 0.55);
            bar(0.25, 0.55);
        }
        Icon::StepBack => {
            triangle(0.4, -0.9);
            bar(0.6, 0.3);
        }
        Icon::StepForward => {
            triangle(-0.4, 0.9);
            bar(-0.9, 0.3);
        }
        Icon::Previous => {
            bar(-1.2, 0.3);
            triangle(0.0, -0.9);
            triangle(1.1, 0.1);
        }
        Icon::Next => {
            triangle(-1.1, -0.1);
            triangle(0.0, 0.9);
            bar(0.9, 0.3);
        }
        Icon::Repeat => {
            path(&[(-1.1, 0.1), (-1.1, -0.6), (1.0, -0.6)]);
            path(&[(0.6, -1.0), (1.1, -0.6), (0.6, -0.2)]);
            path(&[(1.1, -0.1), (1.1, 0.6), (-1.0, 0.6)]);
            path(&[(-0.6, 1.0), (-1.1, 0.6), (-0.6, 0.2)]);
        }
        Icon::Sound | Icon::Muted => {
            p.rect_filled(Rect::from_min_max(at(-1.1, -0.4), at(-0.5, 0.4)), 0.0, c);
            let horn = vec![at(-0.6, -0.4), at(0.0, -1.0), at(0.0, 1.0), at(-0.6, 0.4)];
            p.add(egui::Shape::convex_polygon(horn, c, egui::Stroke::NONE));
            if matches!(icon, Icon::Muted) {
                path(&[(0.4, -0.4), (1.2, 0.4)]);
                path(&[(0.4, 0.4), (1.2, -0.4)]);
            } else {
                path(&[(0.4, -0.45), (0.6, 0.0), (0.4, 0.45)]);
                path(&[(0.8, -0.85), (1.15, 0.0), (0.8, 0.85)]);
            }
        }
        Icon::FullScreen => {
            for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                path(&[(x * 1.1, y * 0.35), (x * 1.1, y * 0.9), (x * 0.5, y * 0.9)]);
            }
        }
    }
    r.on_hover_text(name)
}

struct Paint {
    view: Arc<Mutex<View>>,
    look: Look,
    vp: Viewport,
}

impl egui_wgpu::CallbackTrait for Paint {
    fn prepare(
        &self,
        _: &wgpu::Device,
        _: &wgpu::Queue,
        _: &egui_wgpu::ScreenDescriptor,
        _: &mut wgpu::CommandEncoder,
        _: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let mut v = self.view.lock().unwrap();
        if let Some(c) = v.clip.clone() {
            v.gpu.prepare(&c, &self.look, &self.vp);
        }
        vec![]
    }

    fn paint(&self, _: egui::PaintCallbackInfo, pass: &mut wgpu::RenderPass<'static>, _: &egui_wgpu::CallbackResources) {
        self.view.lock().unwrap().gpu.paint(pass);
    }
}
