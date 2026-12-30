//! Statistics gathered once per clip: column gain, defective pixels, dual ISO
//! exposure match and a white balance estimate.
//!
//! All levels here are on a 14-bit scale relative to black.

use crate::color;
use crate::decode::{Frame, decode_frame};
use crate::focus::{self, Mask};
use crate::mlv::Mlv;
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DualIso {
    /// high ISO row = gain * (low ISO row - low_black)
    pub gain: f32,
    /// How far black is off in the low ISO rows. The high ISO sets the black
    /// level: its own error shrinks with the gain when it is scaled down.
    pub low_black: f32,
    pub dark_row: u32,
}

#[derive(Clone, Debug)]
pub struct Analysis {
    /// Frames before this one are unusable, see [`first_settled`].
    pub first_settled: usize,
    pub stripes: [f32; 8],
    pub stripes_needed: bool,
    /// Sensor coordinates.
    pub bad_pixels: Vec<(u16, u16)>,
    /// The focus pixels that need a repair, in sensor coordinates.
    pub focus_pixels: Vec<(u16, u16)>,
    pub dual_iso: Option<DualIso>,
    /// Kelvin and tint.
    pub auto_wb: (f32, f32),
}

struct Image {
    px: Vec<i32>,
    w: usize,
    h: usize,
    white: i32,
    /// Distance between recorded levels.
    step: f32,
}

impl Image {
    fn new(m: &Mlv, f: &Frame) -> Image {
        let k = m.scale14();
        let raw = f.to_u16((m.width * m.height) as usize);
        Image {
            px: raw.iter().map(|&v| ((v as i32 - m.black) as f32 * k) as i32).collect(),
            w: m.width as usize,
            h: m.height as usize,
            white: ((m.white - m.black) as f32 * k) as i32,
            step: k.max(1.0),
        }
    }
}

/// The first frame with levels that fit the clip. Cameras can take a frame or two
/// to switch to a mode with fewer bits: those hold other levels, or garbage.
pub fn first_settled(m: &Mlv) -> usize {
    const MOST: usize = 5;
    let fits = |i: usize| {
        // Damaged frames are not hidden.
        let Ok(f) = decode_frame(m, i) else { return true };
        let (w, h) = (m.width as usize, m.height as usize);
        let range = m.white - m.black;
        let limits = m.black - range / 4..=m.white + range / 4;
        // An odd step, to meet all colours.
        let all = (0..w * h).step_by((w * h / 20_000) | 1);
        let count = all.clone().count();
        all.filter(|&i| !limits.contains(&(f.sample(i) as i32))).count() < count / 200 + 1
    };
    (0..m.frames.len().min(MOST)).find(|&i| fits(i)).unwrap_or(0)
}

/// Frames spread over the clip, for everything measured when it opens.
pub struct Samples {
    /// Unreadable frames are left out.
    frames: Vec<Frame>,
    first: usize,
    last: usize,
}

impl Samples {
    const COUNT: usize = 9;

    pub fn new(m: &Mlv, first: usize) -> Samples {
        let last = m.frames.len() - 1;
        let mut picks: Vec<usize> = (0..Samples::COUNT).map(|i| first + i * (last - first) / (Samples::COUNT - 1)).collect();
        picks.dedup();
        let frames = in_parallel(&picks, |&i| decode_frame(m, i).ok()).into_iter().flatten().collect();
        Samples { frames, first, last }
    }

    fn at(&self, index: usize) -> Option<&Frame> {
        self.frames.iter().find(|f| f.index == index)
    }
}

/// Like `map`, with one thread per processor.
fn in_parallel<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let next = AtomicUsize::new(0);
    let mut out: Vec<(usize, R)> = std::thread::scope(|s| {
        let work = || {
            let mut mine = vec![];
            while let i = next.fetch_add(1, Ordering::Relaxed)
                && let Some(item) = items.get(i)
            {
                mine.push((i, f(item)));
            }
            mine
        };
        let jobs: Vec<_> = (0..threads.min(items.len())).map(|_| s.spawn(work)).collect();
        jobs.into_iter().flat_map(|j| j.join().unwrap()).collect()
    });
    out.sort_unstable_by_key(|r| r.0);
    out.into_iter().map(|r| r.1).collect()
}

/// Finds the level where the sensor clips, if that is below the white level in
/// the file. Some lossless modes with fewer bits record one that is never
/// reached, which would leave blown areas pink.
///
/// Clipped pixels pile up on the highest level, while the brightest parts of
/// an ordinary picture thin out towards it.
pub fn white_level(m: &Mlv, samples: &Samples) -> Option<i32> {
    let (w, h) = (m.width as usize, m.height as usize);
    let counts = in_parallel(&samples.frames, |f| {
        let mut hist = vec![0u32; 1 << 16];
        let raw = f.to_u16(w * h);
        // Greens, which clip first in most light.
        for (y, row) in raw.chunks_exact(w).enumerate() {
            row[(y + 1) % 2..].iter().step_by(2).for_each(|&v| hist[v as usize] += 1);
        }
        hist
    });
    let mut hist = vec![0u32; 1 << 16];
    for one in counts {
        hist.iter_mut().zip(one).for_each(|(a, b)| *a += b);
    }
    clip_level(&hist, m.black, m.white)
}

fn clip_level(hist: &[u32], black: i32, white: i32) -> Option<i32> {
    // Enough to rule out sparks and defective pixels.
    const LEAST: u32 = 100;
    let range = white - black;
    // The highest level that holds a real pile all by itself.
    let top = hist.iter().rposition(|&n| n >= LEAST)?;
    let pile = hist[top];
    // Close to the recorded level, that one is as good. Far below, it is more
    // likely something odd in the picture than the sensor.
    if top as i32 > white - range / 50 || (top as i32) < black + range / 2 {
        return None;
    }
    // Light can't get past a clipped sensor.
    if hist[top + 1..].iter().sum::<u32>() > pile / 50 {
        return None;
    }
    let band = (range / 500 + 1) as usize;
    let below = (1..=9).map(|i| hist[top - i * band..top - (i - 1) * band].iter().sum::<u32>()).max()?;
    (pile > 4 * below).then_some(top as i32)
}

/// Runs on a few of the frames. `focus` lists where focus pixels
/// can be; `check` drops the ones that turn out to be fine.
pub fn analyse(m: &Mlv, samples: &Samples, focus: &[(u16, u16)], check: bool) -> Result<Analysis, String> {
    let (first_settled, last) = (samples.first, samples.last);
    let mut picks = vec![first_settled, last.midpoint(first_settled), last];
    picks.dedup();
    // A few unreadable frames shouldn't stop the clip from opening.
    let mut frames: Vec<&Frame> = picks.iter().filter_map(|&i| samples.at(i)).collect();
    if frames.is_empty() {
        return Err(decode_frame(m, 0).err().unwrap_or_else(|| "no readable frames".into()));
    }
    let pan = m.frames[0].pan;
    let tagged = matches!(m.meta.dual_iso, Some((mode, _)) if mode != 0);
    let ratio = if tagged { 1.25 } else { 1.8 };
    // Cameras can record a frame or two before dual ISO takes effect.
    let dual: Vec<bool> = frames.iter().map(|f| dark_row(m, f, ratio).is_some()).collect();
    if let [false, true, rest @ ..] = &dual[..]
        && rest.iter().all(|&d| d)
    {
        match samples.at(first_settled + (last - first_settled) / 4) {
            Some(f) if dark_row(m, f, ratio).is_some() => frames[0] = f,
            _ => drop(frames.remove(0)),
        }
    }
    let first = frames[0];
    let images = in_parallel(&frames, |f| Image::new(m, f));
    let img = &images[0];

    let dual_iso = dark_row(m, first, ratio)
        .and_then(|row| match_exposures(img, row))
        .filter(|d| d.gain > if tagged { 1.2 } else { 1.8 });
    let focus_pixels = if check && !focus.is_empty() {
        // More frames than for the rest: movement tells detail from errors.
        let others: Vec<&Frame> = samples.frames.iter().filter(|f| frames.iter().all(|g| g.index != f.index)).collect();
        let more = in_parallel(&others, |f| Image::new(m, f));
        let views: Vec<_> = frames
            .iter()
            .zip(&images)
            .chain(others.iter().zip(&more))
            .map(|(f, i)| focus::View { px: &i.px, w: i.w, pan: f.pan, white: i.white, step: i.step })
            .collect();
        focus::only_wrong(focus, &views, dual_iso.is_some())
    } else {
        focus.to_vec()
    };
    let mut known = Mask::new(m.width, m.height);
    known.add_sensor(&focus_pixels, pan, m.width, m.height);
    let known = &known;
    let ((stripes, stripes_needed), auto_wb, defects) = std::thread::scope(|s| {
        let stripes = s.spawn(|| if dual_iso.is_some() { ([1.0; 8], false) } else { stripes(img) });
        let wb = s.spawn(|| auto_wb(m, img, dual_iso));
        let defects: Vec<Vec<usize>> = frames
            .iter()
            .zip(&images)
            .map(|(f, img)| {
                let skip = if f.pan == pan { Some(known) } else { None };
                find_bad_pixels(img, skip, dual_iso.is_some(), frames.len() >= 3)
            })
            .collect();
        (stripes.join().unwrap(), wb.join().unwrap(), defects)
    });

    let mut bad: Option<Vec<(u16, u16)>> = None;
    for (f, defects) in frames.iter().zip(&defects) {
        let (cx, cy) = ((f.pan.0 + 7) & !7, f.pan.1 & !1);
        let found: Vec<_> = defects
            .iter()
            .map(|&i| ((i % img.w) as u16 + cx, (i / img.w) as u16 + cy))
            .collect();
        // Real defects stay put; sparks and stars don't.
        bad = Some(match bad {
            None => found,
            Some(prev) => prev.into_iter().filter(|p| found.binary_search_by_key(&(p.1, p.0), |q| (q.1, q.0)).is_ok()).collect(),
        });
    }
    Ok(Analysis {
        first_settled,
        stripes,
        stripes_needed,
        bad_pixels: bad.unwrap_or_default(),
        focus_pixels,
        dual_iso,
        auto_wb,
    })
}

/// Gain per column (period 8) relative to the first, from neighbouring greens.
/// Port of the vertical stripe fix from raw2dng/MLVApp.
fn stripes(img: &Image) -> ([f32; 8], bool) {
    const BINS: usize = 2048;
    let (w, mut hist, mut total) = (img.w, vec![[0u32; BINS]; 8], [0u64; 8]);
    let mut seed = 1u32;
    let mut dither = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        ((seed >> 22) as f32 / 1024.0 - 0.5) * img.step
    };
    let bright = (img.white as f32 / 1.1) as i32;
    for y in (0..img.h.saturating_sub(1)).step_by(2) {
        let (rg, gb) = (&img.px[y * w..(y + 1) * w], &img.px[(y + 1) * w..(y + 2) * w]);
        for x in (0..w.saturating_sub(15)).step_by(8) {
            let a = gb[x + 8];
            if a < 32 || a > bright {
                continue;
            }
            for c in 1..8 {
                // Greens sit in odd columns of the first row, even ones of the second.
                let r = if c % 2 == 1 { rg } else { gb };
                let b = (r[x + c] * c as i32 + r[x + 8 + c] * (8 - c as i32)) / 8;
                if b < 32 || b > bright {
                    continue;
                }
                // Dithering keeps integer levels from biasing the median.
                let ev = ((a as f32 + dither()) / (b as f32 + dither())).log2();
                let bin = ((ev + 1.0) * (BINS / 2) as f32).clamp(0.0, BINS as f32 - 1.0) as usize;
                let weight = a.ilog2();
                hist[c][bin] += weight;
                total[c] += weight as u64;
            }
        }
    }
    let mut k = [1.0; 8];
    for c in 1..8 {
        if total[c] < (img.px.len() / 64) as u64 {
            continue;
        }
        let mut acc = 0;
        for (i, &n) in hist[c].iter().enumerate() {
            acc += n as u64;
            if acc >= total[c] / 2 {
                k[c] = ((i as f32 + 0.5) / (BINS / 2) as f32 - 1.0).exp2();
                break;
            }
        }
    }
    (k, k.iter().any(|c| (c - 1.0).abs() > 0.002))
}

/// `confirmed` means other frames will be checked too, which allows a finer net:
/// a single frame can't tell a mild defect from a small light.
fn find_bad_pixels(img: &Image, skip: Option<&Mask>, dual_iso: bool, confirmed: bool) -> Vec<usize> {
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let rows: Vec<usize> = (6..img.h.saturating_sub(6)).collect();
    let out = std::thread::scope(|s| {
        let jobs: Vec<_> = rows
            .chunks(rows.len().div_ceil(threads).max(1))
            .map(|r| s.spawn(move || bad_pixels_in(img, r[0]..r[0] + r.len(), skip, dual_iso, confirmed)))
            .collect();
        jobs.into_iter().flat_map(|j| j.join().unwrap()).collect::<Vec<_>>()
    });
    // A flood of hits means a wrong black level or pure noise, not defects.
    if out.len() > img.px.len() / 200 { vec![] } else { out }
}

fn bad_pixels_in(img: &Image, rows: std::ops::Range<usize>, skip: Option<&Mask>, dual_iso: bool, confirmed: bool) -> Vec<usize> {
    // Fixed guess of 12 levels of dark noise, as in MLVApp.
    const DARK: i32 = 12 * 8;
    let (w, mut out) = (img.w as isize, vec![]);
    // Rows two apart have different exposures in dual ISO, so stay in the row.
    let near: &[isize] = if dual_iso {
        &[-4, -2, 2, 4]
    } else {
        &[-2 * w - 2, -2 * w, -2 * w + 2, -2, 2, 2 * w - 2, 2 * w, 2 * w + 2]
    };
    for y in rows {
        for x in 6..img.w.saturating_sub(6) {
            let i = y * img.w + x;
            let p = img.px[i];
            if p < -DARK {
                if !skip.is_some_and(|m| m.get(i)) {
                    out.push(i);
                }
                continue;
            }
            let bad = {
                let (mut m1, mut m2, mut least) = (0, 0, i32::MAX);
                for d in near {
                    let q = img.px[(i as isize + d) as usize];
                    least = least.min(q);
                    if q > m1 {
                        (m1, m2) = (q, m1);
                    } else if q > m2 {
                        m2 = q;
                    }
                }
                // More than two stops above the second brightest neighbour.
                (p > DARK && p > 4 * m2.max(1))
                    || confirmed && {
                        // Fine detail shows in the other colours next to it, a defect doesn't.
                        let (mut hi, mut lo) = (0, i32::MAX);
                        for d in [-1, 1, -w, w] {
                            let q = img.px[(i as isize + d) as usize];
                            (hi, lo) = (hi.max(q), lo.min(q));
                        }
                        (p > 2 * DARK && p * 2 > m1 * 5 && p * 2 > hi * 3)
                            || (least > 2 * DARK && p * 4 < least && p * 3 < lo)
                    }
            };
            if bad && !skip.is_some_and(|m| m.get(i)) {
                out.push(i);
            }
        }
    }
    out
}

/// Typical green above black, for each row mod 4. Cheap enough to run on every
/// frame.
fn row_levels(m: &Mlv, f: &Frame) -> [f32; 4] {
    let (w, h) = (m.width as usize, m.height as usize);
    let groups = (h / 4).min(48);
    let cols = (w / 2).min(64);
    let mut level = [0f32; 4];
    for (k, l) in level.iter_mut().enumerate() {
        let mut v: Vec<u16> = Vec::with_capacity(groups * cols);
        for g in 0..groups {
            let y = g * (h / 4) / groups * 4 + k;
            for c in 0..cols {
                v.push(f.sample(y * w + c * (w / 2) / cols * 2 + (y + 1) % 2));
            }
        }
        let mid = v.len() / 2;
        *l = (*v.select_nth_unstable(mid).1 as f32 - m.black as f32).max(1.0);
    }
    level
}

/// Finds which rows (mod 4) of a dual ISO frame hold the low ISO exposure.
pub fn dark_row(m: &Mlv, f: &Frame, min_ratio: f32) -> Option<u32> {
    let level = row_levels(m, f);
    let ratio = |d: usize| {
        level[(d + 2) % 4].min(level[(d + 3) % 4]) / level[d].max(level[(d + 1) % 4])
    };
    let best = (0..4).max_by(|&a, &b| ratio(a).total_cmp(&ratio(b)))?;
    (ratio(best) > min_ratio).then_some(best as u32)
}

/// Whether a frame of a dual ISO clip surely has one exposure. Where most of it is
/// black or blown, nothing can be said.
pub fn is_single_iso(m: &Mlv, f: &Frame) -> bool {
    let level = row_levels(m, f);
    let (low, high) = level.iter().fold((f32::MAX, 0f32), |(a, b), &v| (a.min(v), b.max(v)));
    low * m.scale14() > 100.0 && high < 0.8 * (m.white - m.black) as f32 && high < 1.1 * low
}

/// Every threshold follows the clip's own range: lossless modes with fewer bits
/// may have less than a thousand levels between black and white.
fn match_exposures(img: &Image, dark_row: u32) -> Option<DualIso> {
    let white = img.white as f32;
    // Low ISO rows above and below, and the high ISO one between them. Pairs are
    // only ever picked by the high ISO, which has far less noise. Picking by the
    // other one keeps its noise peaks, and that looks like a wrong black level.
    let mut pairs: Vec<(f32, f32, f32)> = vec![];
    for y in 4..img.h.saturating_sub(4) {
        if (y as u32 + 4 - dark_row) % 4 < 2 {
            continue;
        }
        for x in (y % 7..img.w).step_by(7) {
            let i = y * img.w + x;
            let b = img.px[i] as f32;
            if b > white * 0.02 && b < white * 0.8 {
                pairs.push((img.px[i - 2 * img.w] as f32, img.px[i + 2 * img.w] as f32, b));
            }
        }
    }
    if pairs.len() < 200 {
        return None;
    }
    let mut r: Vec<f32> = pairs.iter().map(|p| (p.0 + p.1) / 2.0 / p.2).collect();
    let mid = r.len() / 2;
    let median = *r.select_nth_unstable_by(mid, f32::total_cmp).1;
    if median <= 0.0 {
        return None;
    }
    // Refine with a straight line through the well-behaved pairs: the low ISO as
    // a function of the high one, as the noise is in the former.
    let (mut n, mut sx, mut sy, mut sxx, mut sxy) = (0f64, 0f64, 0f64, 0f64, 0f64);
    for &(up, dn, b) in &pairs {
        let (d, expected) = ((up + dn) / 2.0, b * median);
        let near = 0.15 * expected + 4.0 * img.step;
        if (up - dn).abs() > near || (d - expected).abs() > near {
            continue;
        }
        let (d, b) = (d as f64, b as f64);
        n += 1.0;
        sx += b;
        sy += d;
        sxx += b * b;
        sxy += b * d;
    }
    let det = n * sxx - sx * sx;
    let slope = (n * sxy - sx * sy) / det;
    let low_black = ((sy - slope * sx) / n) as f32;
    let fits = n >= 200.0 && det > 0.0 && (slope as f32 / median - 1.0).abs() < 0.25 && low_black.abs() < white * 0.003;
    let (slope, low_black) = if fits { (slope as f32, low_black) } else { (median, 0.0) };
    Some(DualIso { gain: 1.0 / slope, low_black, dark_row })
}

/// Grey-world estimate, limited to plausible light sources.
fn auto_wb(m: &Mlv, img: &Image, dual: Option<DualIso>) -> (f32, f32) {
    let cam = crate::camera::Camera::find(m.meta.camera_model);
    let (mut rg, mut bg) = (vec![], vec![]);
    for by in (0..img.h.saturating_sub(16)).step_by(16) {
        for bx in (0..img.w.saturating_sub(16)).step_by(16) {
            let (mut s, mut clipped) = ([0i64; 3], false);
            for y in by..by + 16 {
                if dual.is_some_and(|d| (y as u32 + 4 - d.dark_row) % 4 >= 2) {
                    continue;
                }
                for x in bx..bx + 16 {
                    let v = img.px[y * img.w + x];
                    clipped |= v > img.white * 9 / 10;
                    s[(x & 1) + (y & 1)] += v as i64;
                }
            }
            // There are twice as many greens.
            let (r, g, b) = (s[0] as f32 * 2.0, s[1] as f32, s[2] as f32 * 2.0);
            if !clipped && g > 128.0 * 40.0 && r > 0.0 && b > 0.0 {
                rg.push((r / g).ln());
                bg.push((b / g).ln());
            }
        }
    }
    if rg.len() < 16 {
        return (5500.0, 0.0);
    }
    let mean = |v: &[f32]| v.iter().sum::<f32>() / v.len() as f32;
    let neutral = [mean(&rg).exp() as f64, 1.0, mean(&bg).exp() as f64];
    let (k, t) = color::kelvin_from_neutral(cam, neutral);
    (k.clamp(2500.0, 9000.0) as f32, t.clamp(-20.0, 20.0) as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipping_is_told_from_bright_areas() {
        let hist = |f: &dyn Fn(f32) -> f32| -> Vec<u32> { (0..5000).map(|v| f(v as f32) as u32).collect() };
        let bell = |v: f32, at: f32, sd: f32, n: f32| n * (-((v - at) / sd).powi(2) / 2.0).exp();
        // An evenly lit bright wall that doesn't clip, on top of a wide spread.
        let wall = hist(&|v| bell(v, 3300.0, 12.0, 4000.0) + bell(v, 2500.0, 200.0, 900.0));
        assert_eq!(clip_level(&wall, 2047, 3817), None);
        // The same, cut off where the sensor clips.
        let mut clipped = hist(&|v| if v < 3490.0 { bell(v, 2500.0, 400.0, 900.0) } else { 0.0 });
        clipped[3490] = 9000;
        assert_eq!(clip_level(&clipped, 2047, 3817), Some(3490));
        // A few highlights that thin out over many levels.
        let tail: [u32; 17] = std::array::from_fn(|i| (1200.0 * (-(i as f32 / 5.0).powi(2)).exp()) as u32 + 2);
        let mut seed = 1u32;
        let mut sparse = vec![0; 1 << 14];
        for (i, &n) in tail.iter().enumerate() {
            for _ in 0..n {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                sparse[(12000 + i * 250 + (seed >> 16) as usize % 250).min(16382)] += 1;
            }
        }
        assert_eq!(clip_level(&sparse, 2047, 16200), None);
        sparse[16382] = 0;
        assert_eq!(clip_level(&sparse, 2047, 16200), None);
        // Already right.
        assert_eq!(clip_level(&clipped, 2047, 3495), None);
        assert_eq!(clip_level(&[0; 5000], 2047, 3817), None);
    }
}
