//! The player window.

use crate::audio::{Audio, Track};
use crate::decode::Frame;
use crate::gpu::{self, Gpu, Viewport};
use crate::lut::{self, Lut};
use crate::player::{Clip, Clock, Decoder};
use crate::settings::{Auto, Curve, Demosaic, Fixes, Look};
use crate::focus;
use crate::ui::{self, icon};
use eframe::egui::{self, Align, Align2, Color32, Key, Layout, Pos2, Rect, RichText, Sense, UiBuilder, Vec2, ViewportCommand, vec2};
use eframe::{egui_wgpu, wgpu};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub fn run(file: Option<PathBuf>) -> Result<(), String> {
    open_window(file, StartScreen::new())
}

/// Opens the window with the question whether to remove the player.
#[cfg(target_os = "linux")]
pub fn ask_uninstall() -> Result<(), String> {
    open_window(None, StartScreen::Uninstall)
}

/// What the window shows while no clip is open.
enum StartScreen {
    /// Whether the player can be put into the applications menu.
    #[cfg(target_os = "linux")]
    Open(Option<crate::linux::Offer>),
    #[cfg(not(target_os = "linux"))]
    Open,
    #[cfg(target_os = "linux")]
    Installed,
    #[cfg(target_os = "linux")]
    Uninstall,
    #[cfg(target_os = "linux")]
    Uninstalled,
}

impl StartScreen {
    fn new() -> StartScreen {
        #[cfg(target_os = "linux")]
        return StartScreen::Open(crate::linux::offer());
        #[cfg(not(target_os = "linux"))]
        StartScreen::Open
    }
}

fn open_window(file: Option<PathBuf>, screen: StartScreen) -> Result<(), String> {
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
        required_limits: gpu::limits(&adapter.limits()),
        required_features: gpu::features(adapter),
        ..Default::default()
    });
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("MLV Player")
            .with_icon(window_icon())
            .with_inner_size([1280.0, 760.0])
            .with_min_inner_size([640.0, 400.0])
            .with_drag_and_drop(true),
        wgpu_options: egui_wgpu::WgpuConfiguration { wgpu_setup: setup.into(), ..Default::default() },
        ..Default::default()
    };
    start(options, Box::new(|cc| Ok(Box::new(App::new(cc, file, screen)?)))).map_err(|e| format!("Couldn't start the player: {e}"))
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

fn title_and_hint(ui: &mut egui::Ui, title: &str, hint: &str) {
    ui.label(RichText::new(title).font(ui::semibold(20.0)));
    ui.label(RichText::new(hint).size(14.0).color(ui::DIM));
    ui.add_space(16.0);
}

fn window_icon() -> egui::IconData {
    // The Dock shows the one of the app bundle.
    if cfg!(target_os = "macos") { egui::IconData::default() } else { icon_data() }
}

fn icon_data() -> egui::IconData {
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
    v.push(("White balance", format!("{kelvin:.0} K, tint {tint:+.0}, {source}")));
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
    /// It was developed at half size, to keep up.
    half: bool,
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
    /// Lighter on a slow graphics card.
    first_fixes: Fixes,
    /// The graphics card needs lighter defaults.
    slow: bool,
    /// Develop at half size while playing, to keep up on a slow computer.
    half_size: bool,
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
    /// Where the controls were drawn last.
    bar: Rect,
    logo: egui::TextureHandle,
    start_screen: StartScreen,
}

const SPEEDS: [f64; 6] = [0.25, 0.5, 1.0, 1.5, 2.0, 4.0];
const ICON: Vec2 = vec2(34.0, 34.0);
const PLAY: f32 = 42.0;
/// Height of the row of buttons, and what the controls keep clear around them.
const ROW: f32 = 44.0;
const BAR_PADDING: Vec2 = vec2(14.0, 8.0);
const FADE_AFTER: Duration = Duration::from_millis(2500);

impl App {
    fn new(cc: &eframe::CreationContext, file: Option<PathBuf>, start_screen: StartScreen) -> Result<App, String> {
        let rs = cc.wgpu_render_state.as_ref().ok_or("no graphics device")?;
        let info = rs.adapter.get_info();
        let mut fixes = Fixes::default();
        let slow = gpu::is_slow(&info);
        if slow {
            fixes.enabled = false;
            fixes.demosaic = Demosaic::Bilinear;
        }
        ui::apply(&cc.egui_ctx);
        let logo = icon_data();
        let logo = egui::ColorImage::from_rgba_unmultiplied([logo.width as usize, logo.height as usize], &logo.rgba);
        let smooth = egui::TextureOptions::LINEAR.with_mipmap_mode(Some(egui::TextureFilter::Linear));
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
            fixes,
            first_fixes: fixes,
            slow,
            half_size: slow,
            look: Look { rebuild_highlights: !slow, ..Look::default() },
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
            bar: Rect::NOTHING,
            logo: cc.egui_ctx.load_texture("logo", logo, smooth),
            start_screen,
        };
        if let Some(f) = file {
            app.open(&cc.egui_ctx, f);
        }
        Ok(app)
    }

    /// Where the look of this clip starts, and what "Reset all" goes back to.
    fn first_look(&self, clip: Option<&Clip>) -> Look {
        let mut look = clip.map_or(Look::default(), |c| c.default_look());
        look.rebuild_highlights &= !self.slow;
        look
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
        self.look = Look { use_lut: self.look.use_lut, curve: self.look.curve, ..self.first_look(Some(&clip)) };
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
        self.loaded = Some(Loaded { clip, decoder, clock, shown: None, half: false, error: None, late: 0 });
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
            g.develop(&l.clip, frame, &self.fixes, false);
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
        if pressed(Key::F) || pressed(Key::F11) {
            self.toggle_full_screen(ctx);
        } else if full_screen(ctx) && pressed(Key::Escape) {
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

        // A paused or enlarged picture gets the full size.
        let half = self.half_size && playing && self.zoom < 1.0;
        let stale = l.shown.as_ref().is_some_and(|(_, f)| *f != self.fixes) || (l.half && !half);
        if fresh.is_some() || stale {
            let frame = fresh.clone().unwrap_or_else(|| l.shown.as_ref().unwrap().0.clone());
            if let (true, Some(s)) = (playing && fresh.is_some(), shown) {
                l.late += frame.index.saturating_sub(s + 1).min(100) as u64;
            }
            let mut v = self.view.lock().unwrap();
            if fresh.is_some() || l.half {
                v.gpu.upload(&frame);
            }
            l.half = half && Gpu::can_halve(&l.clip, &frame, &self.fixes);
            v.gpu.develop(&l.clip, &frame, &self.fixes, l.half);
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
            self.toggle_full_screen(ui.ctx());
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

    fn toggle_full_screen(&self, ctx: &egui::Context) {
        ctx.send_viewport_cmd(ViewportCommand::Fullscreen(!full_screen(ctx)));
    }

    /// Whether the controls are wanted now. They get out of the way of a
    /// playing clip, and of a paused one once the pointer has left the window.
    fn wants_controls(&self, ctx: &egui::Context) -> bool {
        let Some(l) = &self.loaded else { return false };
        let (pointer, down) = ctx.input(|i| (i.pointer.hover_pos(), i.pointer.any_down()));
        let busy = down || egui::Popup::is_any_open(ctx) || pointer.is_some_and(|p| self.bar.contains(p));
        let left = FADE_AFTER.saturating_sub(self.last_input.elapsed());
        if !left.is_zero() {
            ctx.request_repaint_after(left);
        }
        busy || !left.is_zero() || (!l.clock.playing() && pointer.is_some())
    }

    /// The controls float over the lower edge of the picture.
    fn controls(&mut self, ui: &mut egui::Ui, area: Rect, opacity: f32) {
        let width = (area.width() - 32.0).min(860.0);
        let height = 24.0 + ROW + 2.0 * BAR_PADDING.y;
        self.bar = Rect::from_min_size(Pos2::new(area.center().x - width * 0.5, area.bottom() - 16.0 - height), vec2(width, height));
        egui::Area::new(egui::Id::unique("controls")).fixed_pos(self.bar.min).constrain(false).fade_in(false).show(ui.ctx(), |ui| {
            ui.set_opacity(opacity);
            // Clicks between the buttons must not reach the picture.
            ui.interact(self.bar, ui.scope_id().with("background"), Sense::click_and_drag());
            ui::floating().inner_margin(egui::Margin::symmetric(BAR_PADDING.x as i8, BAR_PADDING.y as i8)).show(ui, |ui| {
                let inner = self.bar.shrink2(BAR_PADDING);
                ui.set_width(inner.width());
                ui.set_height(inner.height());
                ui.spacing_mut().item_spacing = vec2(4.0, 0.0);
                let (top, row) = inner.split_top_bottom_at_y(inner.top() + 24.0);
                self.timeline(ui, top);
                self.buttons(ui, row.translate(vec2(0.0, 2.0)));
            });
        });
    }

    fn buttons(&mut self, ui: &mut egui::Ui, row: Rect) {
        let ctx = ui.ctx().clone();
        let Some(l) = &self.loaded else { return };
        let (playing, speed) = (l.clock.playing(), l.clock.speed);
        let frame = (l.clock.now() as u32 + 1).min(l.clip.mlv.duration_slots());
        // In a narrow window the less needed ones make room; their keys still work.
        let (all, skips, volume, count) = (row.width() > 370.0, row.width() > 540.0, row.width() > 620.0, row.width() > 700.0);
        let left_to_right = Layout::left_to_right(Align::Center);

        ui.scope_builder(UiBuilder::new().max_rect(row).layout(left_to_right), |ui| {
            if ui::icon_button(ui, icon::OPEN, "Open a clip (O)", false, ICON).clicked() {
                self.pick(&ctx, Pick::Clip);
            }
            if all && ui::icon_button(ui, icon::REPEAT, "Repeat", self.looping, ICON).clicked() {
                self.looping = !self.looping;
            }
            if self.audio.is_some() && self.loaded.as_ref().is_some_and(|l| l.clip.mlv.audio.is_some()) {
                let icon = if self.muted { icon::MUTED } else { icon::SOUND };
                if ui::icon_button(ui, icon, "Mute (M)", false, ICON).clicked() {
                    self.muted = !self.muted;
                }
                if volume {
                    let at = if self.muted { 0.0 } else { self.volume };
                    if let (_, Some(v)) = ui::slider(ui, "Volume", 84.0, at, ui::Line::From(0.0)) {
                        self.volume = v;
                        self.muted = false;
                    }
                }
            }
        });

        let width = if skips { PLAY + 4.0 * ICON.x + 4.0 * 6.0 } else { PLAY };
        let middle = Rect::from_center_size(row.center(), vec2(width, row.height()));
        ui.scope_builder(UiBuilder::new().max_rect(middle).layout(left_to_right), |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if skips && ui::icon_button(ui, icon::PREVIOUS, "Previous clip (Page Up)", false, ICON).clicked() {
                self.neighbour(&ctx, -1);
            }
            if skips && ui::icon_button(ui, icon::STEP_BACK, "Back one frame (Left)", false, ICON).clicked() {
                self.step(-1);
            }
            if ui::play_button(ui, playing, PLAY).clicked() {
                self.toggle_play();
            }
            if skips && ui::icon_button(ui, icon::STEP_FORWARD, "Forward one frame (Right)", false, ICON).clicked() {
                self.step(1);
            }
            if skips && ui::icon_button(ui, icon::NEXT, "Next clip (Page Down)", false, ICON).clicked() {
                self.neighbour(&ctx, 1);
            }
        });

        ui.scope_builder(UiBuilder::new().max_rect(row).layout(Layout::right_to_left(Align::Center)), |ui| {
            let full = full_screen(&ctx);
            let icon = if full { icon::LEAVE_FULL_SCREEN } else { icon::FULL_SCREEN };
            if ui::icon_button(ui, icon, "Full screen (F)", false, ICON).clicked() {
                self.toggle_full_screen(&ctx);
            }
            if ui::icon_button(ui, icon::ADJUST, "Fixes, colour and exposure (A)", self.panel, ICON).clicked() {
                self.panel = !self.panel;
            }
            if !all {
                return;
            }
            if ui::icon_button(ui, icon::INFO, "Clip details (I)", self.details, ICON).clicked() {
                self.details = !self.details;
            }
            let text = RichText::new(format!("{speed}x")).font(ui::semibold(13.0));
            let r = ui.add(egui::Button::new(text).frame_when_inactive(false).corner_radius(9).min_size(vec2(46.0, ICON.y)));
            let r = r.on_hover_text("Speed ([ and ])");
            egui::Popup::menu(&r).align(egui::RectAlign::TOP).gap(42.0).show(|ui| {
                ui.spacing_mut().button_padding.x = 10.0;
                ui.set_width(64.0);
                for s in SPEEDS {
                    if ui.selectable_label(s == speed, format!("{s}x")).clicked()
                        && let Some(l) = &mut self.loaded
                    {
                        l.clock.set_speed(s);
                    }
                }
            });
            if count {
                ui.add_space(6.0);
                ui.label(RichText::new(format!("Frame {frame}")).color(ui::DIM));
            }
        });
    }

    /// Time, position and length.
    fn timeline(&mut self, ui: &mut egui::Ui, row: Rect) {
        let Some(l) = &mut self.loaded else { return };
        let m = &l.clip.mlv;
        let slots = m.duration_slots() as f64;
        let font = egui::FontId::proportional(12.0);
        let p = ui.painter().clone();
        let now = l.clock.now();
        let start = p.text(row.left_center(), Align2::LEFT_CENTER, time_text(now.min(slots - 1.0) / m.fps), font.clone(), ui::TEXT);
        let length = p.text(row.right_center(), Align2::RIGHT_CENTER, time_text(slots / m.fps), font, ui::DIM);
        let rect = Rect::from_x_y_ranges(start.right() + 12.0..=length.left() - 12.0, row.y_range());

        let r = ui.interact(rect, ui.scope_id().with("timeline"), Sense::click_and_drag());
        let end = (slots - 1.0).max(1.0);
        r.widget_info(|| egui::WidgetInfo::slider(true, now, "Position"));
        if let (true, Some(p)) = (r.dragged() || r.clicked(), r.interact_pointer_pos()) {
            let at = ((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0) as f64;
            l.clock.seek((at * end).floor());
        }
        let hot = ui.ctx().animate_bool_with_time(r.id, r.hovered() || r.dragged(), 0.1);
        let bar = Rect::from_center_size(rect.center(), vec2(rect.width(), 4.0 + 2.0 * hot));
        let x = |slot: f64| bar.left() + bar.width() * (slot / end).min(1.0) as f32;
        let to = |x: f32| Rect::from_min_max(bar.min, Pos2::new(x, bar.max.y));
        let now = l.clock.now();
        p.rect_filled(bar, 3.0, Color32::from_white_alpha(34));
        p.rect_filled(to(x(now + l.decoder.buffered() as f64)), 3.0, Color32::from_white_alpha(44));
        p.rect_filled(to(x(now)), 3.0, ui::ACCENT);
        p.circle_filled(Pos2::new(x(now), bar.center().y), 5.5 + 1.5 * hot, Color32::WHITE);
    }

    fn adjust_panel(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let clip = self.loaded.as_ref().map(|l| l.clip.clone());
        egui::Panel::bottom("adjust buttons").frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(16, 10))).show(ui, |ui| {
            ui.columns(2, |c| {
                let size = vec2(c[0].available_width(), 34.0);
                if c[0].add_sized(size, egui::Button::new("Reset all")).clicked() {
                    self.fixes = self.first_fixes;
                    self.half_size = self.slow;
                    self.look = self.first_look(clip.as_deref());
                }
                let save = c[1].add_enabled_ui(clip.is_some(), |ui| ui.add_sized(size, egui::Button::new("Save picture…"))).inner;
                if save.on_hover_text("Current frame as PNG (S)").clicked() {
                    self.pick(&ctx, Pick::Snapshot);
                }
            });
        });
        let frame = egui::Frame::NONE.inner_margin(egui::Margin { left: 16, right: 16, top: 12, bottom: 4 });
        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                frame.show(ui, |ui| {
                    self.adjust_picture(ui, clip.as_deref());
                    ui.add_space(3.0);
                    ui.separator();
                    ui.add_space(3.0);
                    self.adjust_fixes(ui, clip.as_deref());
                });
            });
        });
    }

    fn adjust_picture(&mut self, ui: &mut egui::Ui, clip: Option<&Clip>) {
        let ctx = ui.ctx().clone();
        let start = self.first_look(clip);
        let l = &mut self.look;
        let plain = |name, range, reset| ui::Value { name, range, reset, step: 0.01, suffix: "", colors: None };
        ui.heading("Picture");
        ui.add_space(2.0);
        ui::value(ui, &mut l.exposure, plain("Exposure", -4.0..=6.0, start.exposure));
        ui::value(ui, &mut l.contrast, plain("Contrast", -0.5..=1.0, 0.0));
        ui::value(ui, &mut l.saturation, plain("Saturation", 0.0..=2.0, 1.0));
        ui::value(ui, &mut l.sharpen, plain("Sharpen", 0.0..=2.0, 0.0));
        // Which way the picture goes.
        let warm = [Color32::from_rgb(82, 134, 214), Color32::from_gray(170), Color32::from_rgb(230, 160, 66)];
        let tint = [Color32::from_rgb(88, 178, 104), Color32::from_gray(170), Color32::from_rgb(204, 98, 190)];
        let kelvin = ui::Value { step: 10.0, suffix: " K", colors: Some(&warm), ..plain("Temperature", 2000.0..=12000.0, start.kelvin) };
        ui::value(ui, &mut l.kelvin, kelvin);
        ui::value(ui, &mut l.tint, ui::Value { step: 1.0, colors: Some(&tint), ..plain("Tint", -100.0..=100.0, start.tint) });
        ui.horizontal(|ui| {
            ui::label(ui, "White balance");
            let Some(c) = clip else { return };
            let size = vec2((ui.available_width() - ui.spacing().item_spacing.x) * 0.5, 28.0);
            let camera = ui.add_enabled(c.as_shot.is_some(), egui::Button::new("Camera").min_size(size));
            if camera.on_hover_text("As set on the camera").clicked() {
                (l.kelvin, l.tint) = c.as_shot.unwrap();
            }
            if ui.add(egui::Button::new("Auto").min_size(size)).on_hover_text("Estimated from the picture").clicked() {
                (l.kelvin, l.tint) = c.analysis.auto_wb;
            }
        });
        ui.horizontal(|ui| {
            ui::label(ui, "Tone curve");
            const CURVES: [(Curve, &str); 4] =
                [(Curve::Standard, "Standard"), (Curve::Rec709, "Rec.709"), (Curve::Log, "Log (LogC3)"), (Curve::Linear, "Linear")];
            let now = CURVES.iter().find(|c| c.0 == l.curve).map_or("", |c| c.1);
            let width = ui.available_width();
            egui::ComboBox::from_id_salt("curve").width(width).selected_text(now).show_ui(ui, |ui| {
                for (v, name) in CURVES {
                    ui.selectable_value(&mut l.curve, v, name);
                }
            });
        });
        ui::switch_row(ui, &mut l.rebuild_highlights, "Rebuild clipped highlights", "", |_| {});
        let mut load = false;
        let mut load_button = |ui: &mut egui::Ui| load = ui.button("Load…").clicked();
        if let Some(lut) = &self.lut {
            ui::switch_row(ui, &mut l.use_lut, "LUT", &lut.name, load_button);
        } else {
            ui.horizontal(|ui| {
                ui::label(ui, "LUT");
                ui.with_layout(Layout::right_to_left(Align::Center), &mut load_button);
            });
        }
        if load {
            self.pick(&ctx, Pick::Lut);
        }
    }

    fn adjust_fixes(&mut self, ui: &mut egui::Ui, clip: Option<&Clip>) {
        let ctx = ui.ctx().clone();
        let f = &mut self.fixes;
        ui.horizontal(|ui| {
            ui.heading("Sensor fixes");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui::switch(ui, &mut f.enabled, "Apply fixes").on_hover_text("Compare with and without (X)");
            });
        });
        ui.add_space(2.0);
        let mut load_dark = false;
        ui.add_enabled_ui(f.enabled, |ui| {
            let focus = clip.is_some_and(|c| c.focus.is_some());
            ui.add_enabled_ui(focus, |ui| {
                let note = if focus { "" } else { "none on this clip" };
                ui::switch_row(ui, &mut f.focus_pixels, "Focus pixels", note, |_| {});
            });
            let n = clip.map_or(0, |c| c.analysis.bad_pixels.len());
            ui::switch_row(ui, &mut f.bad_pixels, "Bad pixels", &format!("{n} found"), |_| {});
            ui::switch_row(ui, &mut f.pattern_noise, "Pattern noise", "", |_| {}).on_hover_text("Row and column noise in deep shadows");
            if clip.is_some_and(|c| c.dark.is_some()) {
                ui::switch_row(ui, &mut f.dark_frame, "Dark frame", "", |ui| load_dark = dark_button(ui));
            } else {
                ui.horizontal(|ui| {
                    ui::label(ui, "Dark frame");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| load_dark = dark_button(ui));
                });
            }
            ui.horizontal(|ui| {
                ui::label(ui, "Vertical stripes");
                ui::choice(ui, &mut f.stripes, &[(Auto::Off, "Off"), (Auto::Auto, "Auto"), (Auto::On, "On")]);
            });
            if clip.is_some_and(|c| c.analysis.dual_iso.is_some()) {
                ui.horizontal(|ui| {
                    ui::label(ui, "Dual ISO");
                    ui::choice(ui, &mut f.dual_iso, &[(Auto::Off, "Off"), (Auto::Auto, "Merge")]);
                });
            }
            ui.horizontal(|ui| {
                ui::label(ui, "Chroma smooth");
                ui::choice(ui, &mut f.chroma_smooth, &[(0, "Off"), (2, "2x2"), (3, "3x3"), (5, "5x5")]);
            });
        });
        ui.horizontal(|ui| {
            ui::label(ui, "Demosaic");
            ui::choice(ui, &mut f.demosaic, &[(Demosaic::Bilinear, "Fast"), (Demosaic::Malvar, "Good"), (Demosaic::Rcd, "Best")]);
        });
        ui::switch_row(ui, &mut self.half_size, "Play at half size", "", |_| {})
            .on_hover_text("Smoother on a slow computer. Full quality as soon as you pause.");
        if load_dark {
            self.pick(&ctx, Pick::Dark);
        }
    }

    /// Shown while no clip is open.
    fn welcome(&mut self, ui: &mut egui::Ui, area: Rect) {
        ui.painter().rect_filled(area, 0.0, Color32::from_gray(18));
        let middle = Rect::from_center_size(area.center(), vec2(area.width().min(420.0), 260.0));
        ui.scope_builder(UiBuilder::new().max_rect(middle).layout(Layout::top_down(Align::Center)), |ui| {
            ui.add(egui::Image::new(&self.logo).fit_to_exact_size(Vec2::splat(104.0)));
            ui.add_space(14.0);
            #[cfg(target_os = "linux")]
            if self.uninstall_screen(ui) {
                return;
            }
            #[cfg(target_os = "linux")]
            let can_drop = crate::linux::can_drop();
            #[cfg(not(target_os = "linux"))]
            let can_drop = true;
            let (title, hint) =
                if can_drop { ("Drop an MLV clip here", "or press O to open one") } else { ("Open an MLV clip", "or press O") };
            title_and_hint(ui, title, hint);
            if ui::main_button(ui, "Open clip").clicked() {
                self.pick(ui.ctx(), Pick::Clip);
            }
            #[cfg(target_os = "linux")]
            self.offer_install(ui);
        });
    }

    /// Below the button of the start screen.
    #[cfg(target_os = "linux")]
    fn offer_install(&mut self, ui: &mut egui::Ui) {
        use crate::linux::{self, Offer};
        ui.add_space(14.0);
        let text = match self.start_screen {
            StartScreen::Open(Some(Offer::Install)) => "Install on this computer",
            StartScreen::Open(Some(Offer::Update)) => "Update the installed player",
            StartScreen::Installed => {
                let done = "Installed. MLV Player is in your applications menu and opens MLV clips. You can delete the downloaded file.";
                ui.label(RichText::new(done).color(ui::DIM));
                return;
            }
            _ => return,
        };
        let button = ui.add(egui::Button::new(text).corner_radius(10).min_size(vec2(132.0, 34.0)));
        if button.on_hover_text("Adds it to your applications menu and to MLV clips. No administrator needed.").clicked() {
            match linux::install() {
                Ok(()) => self.start_screen = StartScreen::Installed,
                Err(e) => self.say(format!("Couldn't install the player: {e}")),
            }
        }
    }

    /// Shows the question or the answer when the player is to be removed.
    #[cfg(target_os = "linux")]
    fn uninstall_screen(&mut self, ui: &mut egui::Ui) -> bool {
        let close = |ui: &egui::Ui| ui.ctx().send_viewport_cmd(ViewportCommand::Close);
        match self.start_screen {
            StartScreen::Uninstall => {
                title_and_hint(ui, "Remove MLV Player from this computer?", "Your clips stay where they are.");
                if ui::main_button(ui, "Remove").clicked() {
                    match crate::linux::uninstall() {
                        Ok(()) => self.start_screen = StartScreen::Uninstalled,
                        Err(e) => self.say(format!("That didn't work: {e}")),
                    }
                }
                ui.add_space(8.0);
                if ui.add(egui::Button::new("Cancel").corner_radius(10).min_size(vec2(132.0, 34.0))).clicked() {
                    close(ui);
                }
            }
            StartScreen::Uninstalled => {
                title_and_hint(ui, "MLV Player was removed", "Your clips are still where they were.");
                if ui::main_button(ui, "Close").clicked() {
                    close(ui);
                }
            }
            _ => return false,
        }
        true
    }

    fn details_card(&self, ui: &mut egui::Ui, area: Rect) {
        let Some(l) = &self.loaded else { return };
        let mut rows = facts(&l.clip);
        let shown = l.shown.as_ref().map_or(0, |(f, _)| f.index + 1);
        rows.push(("Graphics", self.adapter.clone()));
        rows.push(("Playback", {
            let size = if l.half { ", half size" } else { "" };
            format!("frame {shown}, {} ready, {} skipped{size}", l.decoder.buffered(), l.late)
        }));
        let name = l.clip.mlv.path.file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned());
        egui::Area::new(egui::Id::unique("details")).fixed_pos(area.min + vec2(16.0, 16.0)).show(ui.ctx(), |ui| {
            ui::floating().inner_margin(16).show(ui, |ui| {
                // Stays clear of the controls, and scrolls in a small window.
                let room = area.size() - vec2(64.0, 164.0);
                ui.set_max_width(room.x.min(460.0));
                ui.spacing_mut().scroll.floating_allocated_width = 10.0;
                egui::ScrollArea::vertical().max_height(room.y).show(ui, |ui| {
                    ui.label(RichText::new(name).font(ui::semibold(15.0)));
                    ui.add_space(6.0);
                    for (k, v) in rows {
                        ui.horizontal_top(|ui| {
                            ui.spacing_mut().interact_size.y = 0.0;
                            let (r, _) = ui.allocate_exact_size(vec2(100.0, 16.0), Sense::hover());
                            ui.painter().text(r.left_top(), Align2::LEFT_TOP, k, egui::FontId::proportional(13.0), ui::DIM);
                            ui.add(egui::Label::new(v).wrap());
                        });
                    }
                    for w in &l.clip.mlv.warnings {
                        ui.label(RichText::new(w).color(ui::WARNING));
                    }
                });
            });
        });
    }

    fn overlays(&mut self, ui: &mut egui::Ui, area: Rect) {
        if self.loaded.is_none() && self.loading.is_none() {
            self.welcome(ui, area);
        }
        if self.details {
            self.details_card(ui, area);
        }
        if let Some(p) = &self.loading {
            let name = p.file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned());
            note(ui, "loading", area.shrink(16.0), Align2::CENTER_CENTER, |ui| {
                ui.add(egui::Spinner::new().size(18.0).color(ui::TEXT));
                ui.label(RichText::new(format!("Opening {name}…")).size(14.0));
            });
        }
        let top = area.shrink(16.0);
        if let Some(e) = self.loaded.as_ref().and_then(|l| l.error.clone()) {
            note(ui, "error", top, Align2::CENTER_TOP, |ui| {
                ui::warning_icon(ui);
                ui.label(e);
            });
        } else if let Some((t, at)) = &self.message {
            let left = Duration::from_secs(4).saturating_sub(at.elapsed());
            if left.is_zero() {
                self.message = None;
            } else {
                note(ui, "message", top, Align2::CENTER_TOP, |ui| {
                    ui.label(t.as_str());
                });
                ui.ctx().request_repaint_after(left);
            }
        }
    }
}

fn full_screen(ctx: &egui::Context) -> bool {
    ctx.input(|i| i.viewport().fullscreen.unwrap_or(false))
}

fn dark_button(ui: &mut egui::Ui) -> bool {
    ui.button("Load…").on_hover_text("A clip shot with the lens cap on").clicked()
}

/// A short text over the picture that clicks go through.
fn note(ui: &egui::Ui, id: &str, area: Rect, at: Align2, add: impl FnOnce(&mut egui::Ui)) {
    let place = at.pos_in_rect(&area);
    egui::Area::new(egui::Id::unique(id)).order(egui::Order::Foreground).pivot(at).fixed_pos(place).interactable(false).show(ui.ctx(), |ui| {
        ui.set_max_width(area.width() * 0.8);
        ui::floating().inner_margin(egui::Margin::symmetric(16, 10)).show(ui, |ui| {
            ui.spacing_mut().interact_size.y = 0.0;
            ui.horizontal(add);
        });
    });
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

        if ctx.input(|i| i.pointer.is_moving() || i.pointer.any_down() || !i.events.is_empty()) {
            self.last_input = Instant::now();
        }
        let wanted = self.wants_controls(&ctx);
        if full_screen(&ctx) && self.loaded.is_some() && !wanted && !self.panel {
            ctx.set_cursor_icon(egui::CursorIcon::None);
        }
        if self.panel {
            let frame = egui::Frame::NONE.fill(ui::PANEL);
            egui::Panel::right("adjust").exact_size(328.0).resizable(false).frame(frame).show(ui, |ui| self.adjust_panel(ui));
        }
        egui::CentralPanel::default().frame(egui::Frame::NONE.fill(Color32::BLACK)).show(ui, |ui| {
            let area = ui.max_rect();
            self.picture(ui, area);
            self.overlays(ui, area);
            let opacity = ctx.animate_bool_with_time(egui::Id::unique("show controls"), wanted, 0.2);
            if opacity > 0.0 && self.loaded.is_some() {
                self.controls(ui, area, opacity);
            } else {
                self.bar = Rect::NOTHING;
            }
        });
    }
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
