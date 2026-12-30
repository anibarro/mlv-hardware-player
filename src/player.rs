//! An opened clip, and the threads that decode it ahead of playback.

use crate::analysis::{self, Analysis};
use crate::camera::Camera;
use crate::decode::{self, Frame};
use crate::focus::{self, Mask};
use crate::mlv::Mlv;
use crate::color;
use crate::settings::Look;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;

pub struct Clip {
    pub mlv: Mlv,
    pub camera: &'static Camera,
    pub analysis: Analysis,
    pub focus: Option<(Vec<(u16, u16)>, focus::Source)>,
    pub dark: Option<Vec<f32>>,
    pub as_shot: Option<(f32, f32)>,
}

impl Clip {
    pub fn open(path: &Path) -> Result<Clip, String> {
        Clip::from_mlv(Mlv::open(path)?)
    }

    pub fn from_mlv(mut mlv: Mlv) -> Result<Clip, String> {
        let first = analysis::first_settled(&mlv);
        let samples = analysis::Samples::new(&mlv, first);
        if let Some(white) = analysis::white_level(&mlv, &samples) {
            mlv.white = white;
        }
        let model = mlv.meta.camera_model;
        // crop_rec line-skips differently from plain 720p, which decides the
        // focus pixel layout for short frames.
        let crop_rec = mlv.raw_height < 900 && mlv.sampling.is_some_and(|s| (s.x, s.y) != (3, 5));
        let exe = std::env::current_exe().ok().and_then(|p| p.parent().map(PathBuf::from));
        let dirs: Vec<&Path> = [mlv.path.parent(), exe.as_deref()].into_iter().flatten().collect();
        let focus = focus::find(model, mlv.raw_width, mlv.raw_height, crop_rec, &dirs);
        // Somebody who made a map for the clip wants all of it repaired.
        let (listed, check) = focus.as_ref().map_or((&[][..], false), |(px, s)| (px, *s != focus::Source::File));
        let analysis = analysis::analyse(&mlv, &samples, listed, check)?;
        let camera = Camera::find(model);
        let as_shot = mlv.wb.as_ref().and_then(|w| color::as_shot(camera, w, analysis.auto_wb));
        let dark = if mlv.dark.is_some() { decode::dark_frame(&mlv, &mlv).ok() } else { None };
        Ok(Clip { mlv, camera, analysis, focus, dark, as_shot })
    }

    pub fn load_dark(&mut self, path: &Path) -> Result<(), String> {
        self.dark = Some(decode::dark_frame(&self.mlv, &Mlv::open(path)?)?);
        Ok(())
    }

    pub fn white_balance(&self) -> (f32, f32) {
        self.as_shot.unwrap_or(self.analysis.auto_wb)
    }

    /// Starting point for the sliders.
    pub fn default_look(&self) -> Look {
        let (kelvin, tint) = self.white_balance();
        // A merged dual ISO frame is as dark as its low ISO rows, so meet halfway.
        let exposure = self.analysis.dual_iso.map_or(0.0, |d| d.gain.log2() / 2.0);
        Look { kelvin, tint, exposure, ..Look::default() }
    }

    pub fn mask(&self, pan: (u16, u16), focus: bool, bad: bool) -> Mask {
        let (w, h) = (self.mlv.width, self.mlv.height);
        let mut m = Mask::new(w, h);
        if focus {
            m.add_sensor(&self.analysis.focus_pixels, pan, w, h);
        }
        if bad {
            m.add_sensor(&self.analysis.bad_pixels, pan, w, h);
        }
        m
    }

    /// Size the picture should be shown at, with line skipping undone.
    pub fn display_size(&self) -> (f32, f32) {
        let (w, h, a) = (self.mlv.width as f32, self.mlv.height as f32, self.mlv.pixel_aspect());
        if a >= 1.0 { (w * a, h) } else { (w, h / a) }
    }

    pub fn decode(&self, index: usize) -> Result<Frame, String> {
        let m = &self.mlv;
        // The first good frame stands in for unusable ones before it.
        let mut f = decode::decode_frame(m, index.max(self.analysis.first_settled))?;
        f.index = index;
        if self.analysis.dual_iso.is_some() {
            f.dark_row = analysis::dark_row(m, &f, 1.25);
            f.single_iso = f.dark_row.is_none() && analysis::is_single_iso(m, &f);
        }
        Ok(f)
    }
}

/// Playback position driven by the system clock. Units are frame periods.
#[derive(Clone, Copy, Debug)]
pub struct Clock {
    base: f64,
    since: Option<Instant>,
    pub speed: f64,
    fps: f64,
}

impl Clock {
    pub fn new(fps: f64) -> Clock {
        Clock { base: 0.0, since: None, speed: 1.0, fps }
    }

    pub fn now(&self) -> f64 {
        self.base + self.since.map_or(0.0, |t| t.elapsed().as_secs_f64() * self.speed * self.fps)
    }

    pub fn seconds(&self) -> f64 {
        self.now() / self.fps
    }

    pub fn playing(&self) -> bool {
        self.since.is_some()
    }

    pub fn set_playing(&mut self, on: bool) {
        self.base = self.now();
        self.since = on.then(Instant::now);
    }

    pub fn seek(&mut self, slot: f64) {
        self.base = slot;
        self.since = self.since.map(|_| Instant::now());
    }

    pub fn set_speed(&mut self, speed: f64) {
        self.seek(self.now());
        self.speed = speed;
    }
}

struct State {
    /// First frame wanted next, and how many after it.
    want: usize,
    looping: bool,
    /// Decode the target only, for scrubbing.
    ahead: usize,
    done: HashMap<usize, Result<Arc<Frame>, String>>,
    busy: HashSet<usize>,
    /// Somebody asked for a frame that isn't ready.
    missed: bool,
    quit: bool,
}

/// Decodes frames in parallel, nearest to the playhead first.
pub struct Decoder {
    clip: Arc<Clip>,
    shared: Arc<(Mutex<State>, Condvar)>,
    window: usize,
}

impl Decoder {
    /// `wake` is called from worker threads when a frame is ready after
    /// [`Decoder::get`] had none.
    pub fn new(clip: Arc<Clip>, wake: impl Fn() + Send + Sync + 'static) -> Decoder {
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).saturating_sub(1).clamp(2, 16);
        let frame_bytes = clip.mlv.width as usize * clip.mlv.height as usize * 2;
        // Up to 1 GB of decoded frames.
        let window = ((1 << 30) / frame_bytes).clamp(threads + 1, 60);
        let state = State {
            want: 0,
            looping: true,
            ahead: window,
            done: HashMap::new(),
            busy: HashSet::new(),
            missed: false,
            quit: false,
        };
        let shared = Arc::new((Mutex::new(state), Condvar::new()));
        let wake = Arc::new(wake);
        for _ in 0..threads {
            let (clip, shared, wake) = (clip.clone(), shared.clone(), wake.clone());
            std::thread::spawn(move || worker(&clip, &shared, &*wake));
        }
        Decoder { clip, shared, window }
    }

    /// Moves the playhead. Frames outside the new window are dropped.
    pub fn request(&self, index: usize, playing: bool, looping: bool) {
        let mut s = self.shared.0.lock().unwrap();
        let ahead = if playing { self.window } else { 3 };
        if (s.want, s.ahead, s.looping) == (index, ahead, looping) {
            return;
        }
        (s.want, s.ahead, s.looping) = (index, ahead, looping);
        let n = self.clip.mlv.frames.len();
        let window = self.window;
        // Keep a couple behind: a late frame is still better than none.
        s.done.retain(|&i, _| distance(index, i, n, looping).is_some_and(|d| d < window) || (i < index && index - i <= 2));
        drop(s);
        self.shared.1.notify_all();
    }

    pub fn get(&self, index: usize) -> Option<Result<Arc<Frame>, String>> {
        let mut s = self.shared.0.lock().unwrap();
        let found = s.done.get(&index).cloned();
        s.missed = found.is_none();
        found
    }

    /// Newest decoded frame in `after < i <= upto`.
    pub fn latest(&self, after: Option<usize>, upto: usize) -> Option<Arc<Frame>> {
        let s = self.shared.0.lock().unwrap();
        s.done
            .iter()
            .filter(|(i, _)| **i <= upto && after.is_none_or(|a| **i > a))
            .filter_map(|(i, f)| Some((*i, f.as_ref().ok()?)))
            .max_by_key(|(i, _)| *i)
            .map(|(_, f)| f.clone())
    }

    /// How many frames from the playhead on are ready without a gap.
    pub fn buffered(&self) -> usize {
        let s = self.shared.0.lock().unwrap();
        let n = self.clip.mlv.frames.len();
        (0..s.ahead.min(n)).take_while(|d| s.done.contains_key(&((s.want + d) % n))).count()
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        self.shared.0.lock().unwrap().quit = true;
        self.shared.1.notify_all();
    }
}

/// Frames from `from` forward to `to`, wrapping only when looping.
fn distance(from: usize, to: usize, n: usize, looping: bool) -> Option<usize> {
    if to >= from { Some(to - from) } else { looping.then(|| to + n - from) }
}

fn worker(clip: &Clip, shared: &(Mutex<State>, Condvar), wake: &dyn Fn()) {
    let n = clip.mlv.frames.len();
    let mut s = shared.0.lock().unwrap();
    loop {
        if s.quit {
            return;
        }
        let limit = if s.looping { n } else { n - s.want.min(n) };
        let next = (0..s.ahead.min(limit))
            .map(|d| (s.want + d) % n)
            .find(|i| !s.done.contains_key(i) && !s.busy.contains(i));
        let Some(i) = next else {
            s = shared.1.wait(s).unwrap();
            continue;
        };
        s.busy.insert(i);
        drop(s);
        let r = clip.decode(i).map(Arc::new);
        s = shared.0.lock().unwrap();
        s.busy.remove(&i);
        s.done.insert(i, r);
        if s.missed {
            drop(s);
            wake();
            s = shared.0.lock().unwrap();
        }
    }
}
