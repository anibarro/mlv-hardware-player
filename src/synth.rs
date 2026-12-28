//! Writes synthetic MLV clips with known content and known sensor defects, for
//! tests and demos when no camera footage is at hand.

use crate::camera::Camera;
use crate::{color, decode, focus, lj92};
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;

#[derive(Clone, Debug)]
pub struct Spec {
    pub width: u32,
    pub height: u32,
    pub raw_width: u32,
    pub raw_height: u32,
    pub pan: (u16, u16),
    pub camera: u32,
    /// Everything is scaled down to this, black level included.
    pub bits: u32,
    pub lossless: bool,
    pub frames: u32,
    /// Numerator and denominator.
    pub fps: (u32, u32),
    pub audio: bool,
    pub focus_pixels: bool,
    pub stripes: bool,
    pub hot_pixels: u32,
    /// Standard deviation in 14-bit levels.
    pub noise: f32,
    /// Ratio between the two exposures, 1 = off.
    pub dual_iso: f32,
    /// First of the two rows in each four with the low ISO.
    pub dark_row: u32,
    /// Frames at the start that were recorded before dual ISO took effect.
    pub single_iso: u32,
    /// Whether the camera only switches to `range` after the first two frames: one
    /// with all 14 bits and one of garbage, both with a single exposure.
    pub late_start: bool,
    /// Puts a sun into the sky that is so bright that the sensor reads it as
    /// darker than clipping, as Canon's do.
    pub sun: bool,
    /// Pixels combined per axis.
    pub sampling: (u8, u8),
    /// Frames per file, 0 = everything in one.
    pub split: u32,
    /// Levels between black and clipping, before `bits` is applied.
    pub range: u32,
    /// White level in the header, relative to the real one.
    pub white_error: f32,
    /// Left out of the recording, as if the card had been too slow.
    pub dropped: Vec<u32>,
}

impl Default for Spec {
    fn default() -> Self {
        Spec {
            width: 1736,
            height: 976,
            raw_width: 1808,
            raw_height: 1190,
            pan: (64, 100),
            camera: 0x8000_0331,
            bits: 14,
            lossless: true,
            frames: 48,
            fps: (23976, 1000),
            audio: true,
            focus_pixels: true,
            stripes: false,
            hot_pixels: 40,
            noise: 3.0,
            dual_iso: 1.0,
            dark_row: 0,
            single_iso: 0,
            late_start: false,
            sun: false,
            sampling: (3, 3),
            split: 0,
            range: 12952,
            white_error: 1.0,
            dropped: vec![],
        }
    }
}

const BLACK: f32 = 2048.0;
pub const KELVIN: f64 = 5600.0;

struct Rng(u32);
impl Rng {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as f32 / u32::MAX as f32
    }
    fn normal(&mut self) -> f32 {
        // Sum of uniforms is close enough to a bell curve here.
        ((0..6).map(|_| self.next()).sum::<f32>() - 3.0) * 1.414
    }
}

/// White-balanced linear scene colour, 1 = sensor clipping for grey.
pub fn scene(x: f32, y: f32, w: f32, h: f32, t: f32) -> [f32; 3] {
    let (u, v) = (x / w, y / h);
    let mut c = [0.10 + 0.25 * (1.0 - v), 0.14 + 0.25 * (1.0 - v), 0.20 + 0.35 * (1.0 - v)];
    // Row of colour patches over a grey ramp.
    if v > 0.72 && v < 0.86 {
        const P: [[f32; 3]; 8] = [
            [0.18, 0.18, 0.18], [0.35, 0.06, 0.05], [0.08, 0.28, 0.07], [0.05, 0.08, 0.32],
            [0.45, 0.38, 0.05], [0.35, 0.08, 0.28], [0.05, 0.30, 0.35], [0.36, 0.22, 0.16],
        ];
        c = P[((u * 8.0) as usize).min(7)];
    } else if v >= 0.86 {
        c = [(u * 9.0 - 9.0).exp2() * 1.3; 3];
    }
    // Fine rings, to stress demosaicing.
    let (dx, dy) = (x - w * 0.25, y - h * 0.38);
    let r2 = dx * dx + dy * dy;
    let ring = h * 0.26;
    if r2 < ring * ring {
        c = [0.22 + 0.18 * (r2 / ring * 0.55).cos(); 3];
    }
    // A ball that moves left to right, with soft shading and a clipped glint.
    let (bx, by, br) = (w * (0.5 + 0.4 * (t * 0.9).sin()), h * 0.42, h * 0.13);
    let (dx, dy) = ((x - bx) / br, (y - by) / br);
    let d = dx * dx + dy * dy;
    if d < 1.0 {
        let shade = 0.25 + 0.75 * ((1.0 - d).sqrt() * 0.7 - dx * 0.35 - dy * 0.45).max(0.0);
        c = [0.75 * shade, 0.30 * shade, 0.08 * shade];
        let glint = (dx + 0.35).powi(2) + (dy + 0.4).powi(2);
        if glint < 0.02 {
            c = [2.0; 3];
        }
    }
    c
}

pub const STRIPE_GAIN: [f32; 8] = [1.0, 1.02, 0.985, 1.01, 0.99, 1.015, 1.0, 0.98];

struct Block(Vec<u8>);
impl Block {
    fn new(tag: &[u8; 4], time: u64) -> Block {
        let mut b = tag.to_vec();
        b.extend([0; 4]);
        b.extend(time.to_le_bytes());
        Block(b)
    }
    fn u8(mut self, v: &[u8]) -> Self {
        self.0.extend(v);
        self
    }
    fn u16(mut self, v: &[u16]) -> Self {
        v.iter().for_each(|v| self.0.extend(v.to_le_bytes()));
        self
    }
    fn u32(mut self, v: &[u32]) -> Self {
        v.iter().for_each(|v| self.0.extend(v.to_le_bytes()));
        self
    }
    fn text(mut self, s: &str, len: usize) -> Self {
        let mut b = s.as_bytes().to_vec();
        b.resize(len, 0);
        self.0.extend(b);
        self
    }
    fn write(mut self, f: &mut impl Write) -> io::Result<()> {
        let n = self.0.len() as u32;
        self.0[4..8].copy_from_slice(&n.to_le_bytes());
        f.write_all(&self.0)
    }
}

/// One frame of recorded samples at the clip's bit depth.
fn render(s: &Spec, n: u32, focus: &focus::Mask, hot: &[(usize, bool)]) -> Vec<u16> {
    let (w, h) = (s.width as usize, s.height as usize);
    let neutral = color::neutral(Camera::find(s.camera), KELVIN, 0.0);
    let top = neutral.iter().fold(0f64, |a, &b| a.max(b));
    let t = n as f32 * s.fps.1 as f32 / s.fps.0 as f32;
    let shift = 14 - s.bits;
    let mut rng = Rng(0x9e37_79b9 ^ (n + 1).wrapping_mul(0x0100_0193));
    if s.late_start && n == 1 {
        return (0..w * h).map(|i| if i % 999 == 0 { 16000 } else { (rng.next() * 900.0) as u16 >> shift }).collect();
    }
    let range = if s.late_start && n == 0 { 12952.0 } else { s.range as f32 };
    let white = BLACK + range;
    let dual_iso = if n < s.single_iso || s.late_start && n == 0 { 1.0 } else { s.dual_iso };
    let mut px = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            let ch = (x & 1) + (y & 1);
            let light = scene(x as f32, y as f32, w as f32, h as f32, t)[ch] * (neutral[ch] / top) as f32;
            let mut v = light * range / dual_iso.sqrt();
            if dual_iso > 1.0 && (y + 4 - s.dark_row as usize) % 4 >= 2 {
                v *= dual_iso;
            }
            if s.stripes {
                v /= STRIPE_GAIN[x & 7];
            }
            if s.focus_pixels && focus.get(y * w + x) {
                v = v * 0.45 + 30.0;
            }
            v += BLACK + rng.normal() * s.noise;
            v = v.clamp(0.0, white);
            if s.sun {
                v = sunlit(s, x, y, v, range, dual_iso > 1.0 && (y + 4 - s.dark_row as usize) % 4 >= 2);
            }
            px.push(v as u16);
        }
    }
    for &(i, bright) in hot {
        px[i] = if bright { white as u16 } else { 0 };
    }
    px.iter_mut().for_each(|v| *v >>= shift);
    px
}

/// Where the sun is, and how far from its centre it blows everything out.
pub fn sun(s: &Spec) -> (f32, f32, f32) {
    (s.width as f32 * 0.8, s.height as f32 * 0.2, s.height as f32 * 0.09)
}

/// The low ISO rows stay below white in the middle, and all rows dip around it.
fn sunlit(s: &Spec, x: usize, y: usize, v: f32, range: f32, bright: bool) -> f32 {
    let (cx, cy, r) = sun(s);
    let d = (x as f32 - cx).hypot(y as f32 - cy) / r;
    let level = match d {
        d if d < 0.35 => if bright { 1.0 } else { 0.85 },
        d if d < 0.45 => 0.8,
        d if d < 1.0 => 1.0,
        _ => return v,
    };
    BLACK + range * level
}

pub fn hot_pixels(s: &Spec) -> Vec<(usize, bool)> {
    let mut rng = Rng(77);
    (0..s.hot_pixels)
        .map(|i| {
            let x = 8 + (rng.next() * (s.width - 17) as f32) as usize;
            let y = 8 + (rng.next() * (s.height - 17) as f32) as usize;
            (y * s.width as usize + x, i % 4 != 0)
        })
        .collect()
}

pub fn write(s: &Spec, path: &Path) -> io::Result<()> {
    assert!(s.width % 8 == 0 && s.height % 2 == 0);
    let per_file = if s.split == 0 { s.frames } else { s.split };
    let mut mask = focus::Mask::new(s.width, s.height);
    let crop_rec = s.raw_height < 900 && s.sampling != (3, 5);
    if let Some((p, _)) = focus::find(s.camera, s.raw_width, s.raw_height, crop_rec, &[]) {
        mask.add_sensor(&p, s.pan, s.width, s.height);
    }
    let hot = hot_pixels(s);
    let shift = 14 - s.bits;
    let period = 1e6 * s.fps.1 as f64 / s.fps.0 as f64;
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());

    let mut file: Option<BufWriter<File>> = None;
    let numbers: Vec<u32> = (0..s.frames).collect();
    for batch in numbers.chunks(threads) {
        let encoded: Vec<Vec<u8>> = std::thread::scope(|sc| {
            let jobs: Vec<_> = batch
                .iter()
                .map(|&n| {
                    let (mask, hot) = (&mask, &hot);
                    sc.spawn(move || {
                        let px = render(s, n, mask, hot);
                        if s.lossless {
                            lj92::encode(&px, s.width as usize, s.height as usize, 2, 1, 14)
                        } else {
                            decode::pack(&px, s.bits)
                        }
                    })
                })
                .collect();
            jobs.into_iter().map(|j| j.join().unwrap()).collect()
        });
        for (&n, data) in batch.iter().zip(encoded) {
            if n % per_file == 0 {
                let part = n / per_file;
                let p = if part == 0 { path.to_path_buf() } else { path.with_extension(format!("M{:02}", part - 1)) };
                if let Some(mut f) = file.take() {
                    f.flush()?;
                }
                let mut f = BufWriter::new(File::create(p)?);
                header(s, part as u16, s.frames.div_ceil(per_file) as u16, shift, &mut f)?;
                file = Some(f);
            }
            let f = file.as_mut().unwrap();
            let time = 10_000 + (n as f64 * period) as u64;
            if !s.dropped.contains(&n) {
                let pad = 48;
                let mut b = Block::new(b"VIDF", time)
                    .u32(&[n])
                    .u16(&[s.pan.0 & !7, s.pan.1 & !1, s.pan.0, s.pan.1])
                    .u32(&[pad])
                    .u8(&vec![0; pad as usize])
                    .u8(&data);
                b.0.resize(b.0.len().next_multiple_of(16), 0);
                b.write(f)?;
            }
            if s.audio {
                // A tick at every full second over a quiet tone.
                let at = |n: u32| (n as f64 * period * 48e-3).round() as u32;
                let pcm: Vec<u16> = (at(n)..at(n + 1))
                    .flat_map(|i| {
                        let t = i as f32 / 48000.0;
                        let tick = if t.fract() < 0.03 { (t * 1000.0 * 6.283).sin() * 12000.0 } else { 0.0 };
                        let v = ((t * 220.0 * 6.283).sin() * 1500.0 + tick) as i16 as u16;
                        [v, v]
                    })
                    .collect();
                Block::new(b"AUDF", time).u32(&[n, 0]).u16(&pcm).write(f)?;
            }
        }
    }
    if let Some(mut f) = file {
        f.flush()?;
    }
    Ok(())
}

fn header(s: &Spec, part: u16, parts: u16, shift: u32, f: &mut impl Write) -> io::Result<()> {
    let class = 1 | if s.lossless { 0x20 } else { 0 };
    let mut b = b"MLVI\x34\0\0\0v2.0\0\0\0\0".to_vec();
    b.extend(0x1234_5678_9abc_def0u64.to_le_bytes());
    for v in [part, parts, 0, 0, class, s.audio as u16] {
        b.extend(v.to_le_bytes());
    }
    for v in [s.frames, if s.audio { s.frames } else { 0 }, s.fps.0, s.fps.1] {
        b.extend(v.to_le_bytes());
    }
    f.write_all(&b)?;
    let (w, h) = (s.raw_width, s.raw_height);
    let bits = if s.lossless { 14 } else { s.bits };
    Block::new(b"RAWI", 1)
        .u16(&[s.width as u16, s.height as u16])
        .u32(&[1, 0, h, w, w * bits / 8, w * h * bits / 8, bits])
        .u32(&[BLACK as u32 >> shift, (BLACK + s.range as f32 * s.white_error) as u32 >> shift, 0, 0, w, h, 0, 0, h, w, 0, 0, 0x0201_0100, 21])
        .u32(&[0; 18])
        .u32(&[1100])
        .write(f)?;
    let (bx, by) = (s.sampling.0, s.sampling.1);
    Block::new(b"RAWC", 1).u16(&[5184, 3456, 162, 0]).u8(&[bx, 0, 1, by - 1]).u16(&[0, 0]).write(f)?;
    if s.audio {
        Block::new(b"WAVI", 1).u16(&[1, 2]).u32(&[48000, 192_000]).u16(&[4, 16]).write(f)?;
    }
    let name = Camera::find(s.camera).name;
    Block::new(b"IDNT", 1).text(name, 32).u32(&[s.camera]).text("000000000000", 32).write(f)?;
    Block::new(b"EXPO", 1).u32(&[0, 100, 100, 1024, 20_833, 0]).write(f)?;
    Block::new(b"LENS", 1).u16(&[22, 1000, 200]).u8(&[0, 0]).u32(&[0, 0]).text("EF-M22mm f/2 STM", 32).text("", 32).write(f)?;
    Block::new(b"RTCI", 1).u16(&[0, 30, 10, 21, 11, 126, 1, 354, 0, 0]).text("", 8).write(f)?;
    Block::new(b"WBAL", 1).u32(&[9, KELVIN as u32, 1024, 1024, 1024, 0, 0]).write(f)?;
    if s.dual_iso > 1.0 {
        Block::new(b"DISO", 1).u32(&[2, (100.0 * s.dual_iso) as u32]).write(f)?;
    }
    Ok(())
}
