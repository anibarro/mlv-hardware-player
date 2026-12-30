//! Focus pixel positions. On the EOS M, M2, 100D, 650D and 700D some sensor
//! pixels are used for autofocus and record the wrong brightness.
//!
//! Positions come from the community-made maps shipped with MLVApp, packed by
//! `tools/pack_focus_maps.py`. Modes without a map use the pattern generators
//! from MLVApp. [`only_wrong`] then picks the ones that need a repair in a clip.

use std::path::Path;
use std::sync::OnceLock;

type Pixels = Vec<(u16, u16)>;

struct Map {
    camera: u32,
    width: u16,
    height: u16,
    pixels: Pixels,
}

fn maps() -> &'static [Map] {
    static MAPS: OnceLock<Vec<Map>> = OnceLock::new();
    MAPS.get_or_init(|| {
        let blob = miniz_oxide::inflate::decompress_to_vec(include_bytes!("../assets/focus_maps.bin"))
            .expect("built-in focus pixel maps");
        let mut words = blob.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]]));
        let mut next = || words.next().expect("built-in focus pixel maps");
        (0..next())
            .map(|_| {
                let camera = next() as u32 | (next() as u32) << 16;
                let (width, height, rows) = (next(), next(), next());
                let mut pixels = vec![];
                for _ in 0..rows {
                    let (y, runs) = (next(), next());
                    for _ in 0..runs {
                        let (x0, step, n) = (next(), next(), next());
                        pixels.extend((0..n).map(|i| (x0 + i * step, y)));
                    }
                }
                Map { camera, width, height, pixels }
            })
            .collect()
    })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Source {
    File,
    Map,
    NearbyMap,
    Pattern,
}

pub fn has_focus_pixels(camera: u32) -> bool {
    matches!(camera, 0x8000_0331 | 0x8000_0355 | 0x8000_0346 | 0x8000_0301 | 0x8000_0326)
}

/// Positions in full raw buffer coordinates. `dirs` may hold user-supplied
/// `.fpm` files, which win over the built-in maps.
pub fn find(camera: u32, raw_w: u32, raw_h: u32, crop_rec: bool, dirs: &[&Path]) -> Option<(Pixels, Source)> {
    let name = format!("{camera:x}_{raw_w}x{raw_h}.fpm");
    for d in dirs {
        if let Some(p) = std::fs::read_to_string(d.join(&name)).ok().and_then(|t| parse_map(&t)) {
            return Some((p, Source::File));
        }
    }
    if !has_focus_pixels(camera) {
        return None;
    }
    let same_width = || maps().iter().filter(|m| m.camera == camera && m.width as u32 == raw_w);
    if let Some(m) = same_width().find(|m| m.height as u32 == raw_h) {
        return Some((m.pixels.clone(), Source::Map));
    }
    // Patterns are anchored at the top, so a few rows more or less don't matter.
    let near = same_width().min_by_key(|m| (m.height as u32).abs_diff(raw_h));
    if let Some(m) = near.filter(|m| (m.height as u32).abs_diff(raw_h) <= 4) {
        return Some((m.pixels.clone(), Source::NearbyMap));
    }
    let p = generate(camera, raw_w, raw_h, crop_rec);
    (!p.is_empty()).then_some((p, Source::Pattern))
}

/// Text map: one `x y` pair per line, `#` starts a comment.
pub fn parse_map(text: &str) -> Option<Pixels> {
    let mut out = vec![];
    for l in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let mut n = l.split_whitespace().map(|v| v.parse().ok());
        out.push((n.next()??, n.next()??));
    }
    (!out.is_empty()).then_some(out)
}

/// `rules` are (row offset, column shift): rows where (y + offset) % y_rep == 0
/// have pixels where (x + shift) % x_rep == 0.
fn rows(out: &mut Pixels, w: u32, y0: u32, y1: u32, x_rep: u32, y_rep: u32, rules: &[(u32, u32)]) {
    for y in y0..=y1 {
        if let Some(&(_, shift)) = rules.iter().find(|r| (y + r.0) % y_rep == 0) {
            out.extend((72..w).filter(|x| (x + shift) % x_rep == 0).map(|x| (x as u16, y as u16)));
        }
    }
}

const MV720: &[(u32, u32)] = &[(3, 7), (4, 6), (9, 3), (10, 2)];
const MV1080: &[(u32, u32)] = &[(0, 0), (1, 1), (5, 5), (6, 4)];
const CROP: &[(u32, u32)] = &[
    (7, 3), (11, 5), (12, 2), (14, 4), (26, 0), (29, 1), (37, 7), (41, 5), (42, 6), (44, 4), (56, 0), (59, 1),
];
const CROP_100D: &[(u32, u32)] = &[(2, 0), (5, 1), (6, 6), (7, 7)];

/// MLVApp's "unified" patterns, which cover the positions of all variants.
fn generate(camera: u32, w: u32, h: u32, crop_rec: bool) -> Pixels {
    let mut p = vec![];
    if camera == 0x8000_0355 {
        return p; // no known pattern for the EOS M2 beyond its maps
    }
    let is_100d = camera == 0x8000_0346;
    let shifted = |r: &[(u32, u32)], by: u32, rep: u32| -> Vec<_> { r.iter().map(|&(y, s)| (y, (s + by) % rep)).collect() };
    match w {
        1808 if h < 900 => {
            rows(&mut p, w, 28, 726, 8, 12, MV720);
            if crop_rec {
                rows(&mut p, w, 28, 726, 8, 10, MV1080);
            }
        }
        1808 => rows(&mut p, w, 28, 1189, 8, 10, MV1080),
        1872 if is_100d => {
            rows(&mut p, w, 28, 1058, 12, 6, CROP_100D);
            rows(&mut p, w, 28, 1058, 12, 6, &shifted(CROP_100D, 11, 12));
        }
        1872 => {
            rows(&mut p, w, 28, 1058, 8, 60, CROP);
            rows(&mut p, w, 28, 1058, 8, 60, &shifted(CROP, 7, 8));
        }
        2592 if is_100d => {
            rows(&mut p, w, 28, h - 1, 12, 6, CROP_100D);
            rows(&mut p, w, 28, h - 1, 12, 6, &shifted(CROP_100D, 4, 12));
        }
        2592 => rows(&mut p, w, 28, h - 1, 8, 60, CROP),
        _ => {}
    }
    p.sort_unstable_by_key(|&(x, y)| (y, x));
    p.dedup();
    p
}

/// A decoded frame for [`only_wrong`]. Levels are on a 14-bit scale.
pub struct View<'a> {
    pub px: &'a [i32],
    pub w: usize,
    pub pan: (u16, u16),
    pub white: i32,
    /// Distance between recorded levels.
    pub step: f32,
}

/// What the frames say about one position of a map.
#[derive(Clone, Copy, Default)]
struct Evidence {
    /// Relative error divided by its uncertainty. Limited, so that a single
    /// pixel can't decide.
    z: f32,
    /// How well an error would show here.
    info: f32,
}

/// Leaves out the positions that record the right brightness.
///
/// Maps list every position that can be a focus pixel, but a camera uses only
/// some areas of them. Rebuilding the others costs detail and leaves coloured
/// dots. Real ones are all off by a similar factor along a stretch of a row,
/// unlike detail in the picture, which goes both ways. `dual_iso` keeps
/// the comparison within a row.
///
/// Positions the frames say nothing about, for example in the dark, stay in.
pub fn only_wrong(px: &[(u16, u16)], views: &[View], dual_iso: bool) -> Pixels {
    let mut sorted: Pixels = px.to_vec();
    sorted.sort_unstable_by_key(|&(x, y)| (y, x));
    sorted.dedup();
    let masks: Vec<(Mask, f32)> = views
        .iter()
        .map(|v| {
            let (w, h) = (v.w as u32, (v.px.len() / v.w) as u32);
            let mut m = Mask::new(w, h);
            m.add_sensor(&sorted, v.pan, w, h);
            (m, noise(v))
        })
        .collect();
    let lines: Vec<&[(u16, u16)]> = sorted.chunk_by(|a, b| a.1 == b.1).collect();
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let check = |line: &&[(u16, u16)]| {
        let seen: Vec<Evidence> = line.iter().map(|&p| evidence(p, views, &masks, dual_iso)).collect();
        let wrong = wrong_stretches(&seen);
        (seen, wrong)
    };
    let checked: Vec<(Vec<Evidence>, Vec<bool>)> = std::thread::scope(|s| {
        let jobs: Vec<_> = lines
            .chunks(lines.len().div_ceil(threads).max(1))
            .map(|part| s.spawn(move || part.iter().map(check).collect::<Vec<_>>()))
            .collect();
        jobs.into_iter().flat_map(|j| j.join().unwrap()).collect()
    });

    // What is known about the surroundings, in tiles, for those with little
    // evidence of their own.
    const TILE: (usize, usize) = (128, 64);
    const REACH: usize = 2;
    let columns = sorted.iter().map(|p| p.0 as usize / TILE.0 + 1).max().unwrap_or(0);
    let tile_rows = sorted.last().map_or(0, |p| p.1 as usize / TILE.1 + 1);
    let mut tiles = vec![(0f32, false); columns * tile_rows];
    let tile = |p: &(u16, u16)| p.1 as usize / TILE.1 * columns + p.0 as usize / TILE.0;
    for (line, (seen, wrong)) in lines.iter().zip(&checked) {
        for ((p, e), &bad) in line.iter().zip(seen).zip(wrong) {
            let t = &mut tiles[tile(p)];
            t.0 += e.info;
            t.1 |= bad;
        }
    }

    const NEAR: usize = 12;
    const ENOUGH: f32 = 40.0;
    // Look further out until there is enough to go by.
    let unclear: Vec<bool> = (0..tiles.len())
        .map(|i| {
            let (x, y) = (i % columns, i / columns);
            for reach in 0..=REACH {
                let (mut info, mut bad) = (0.0, false);
                for ty in y.saturating_sub(reach)..(y + reach + 1).min(tile_rows) {
                    for t in &tiles[ty * columns..][x.saturating_sub(reach)..(x + reach + 1).min(columns)] {
                        info += t.0;
                        bad |= t.1;
                    }
                }
                if bad || info > ENOUGH {
                    return bad;
                }
            }
            true
        })
        .collect();
    let mut out = vec![];
    for (line, (seen, wrong)) in lines.iter().zip(&checked) {
        for (i, p) in line.iter().enumerate() {
            let near = i.saturating_sub(NEAR)..(i + NEAR + 1).min(line.len());
            let known = || seen[near].iter().map(|e| e.info).sum::<f32>() > ENOUGH;
            if wrong[i] || !known() && unclear[tile(p)] {
                out.push(*p);
            }
        }
    }
    out
}

/// Noise in the quietest parts of a frame, at least 2 levels.
fn noise(v: &View) -> f32 {
    let mut quiet: Vec<f32> = v
        .px
        .chunks_exact(34)
        .step_by(37)
        // Clipped areas have none.
        .filter(|c| c.iter().all(|&p| p < v.white / 10 * 9))
        .map(|c| (0..32).map(|i| (c[i] - c[i + 2]).abs()).sum::<i32>() as f32 / 32.0)
        .collect();
    if quiet.is_empty() {
        return 2.0;
    }
    let tenth = quiet.len() / 10;
    // The mean difference of two samples is 1.13 times the noise of one.
    (*quiet.select_nth_unstable_by(tenth, f32::total_cmp).1 / 1.13).max(2.0)
}

fn evidence((x, y): (u16, u16), views: &[View], masks: &[(Mask, f32)], dual_iso: bool) -> Evidence {
    let (mut sum, mut weight) = (0.0, 0.0);
    for (v, (mask, noise)) in views.iter().zip(masks) {
        let h = v.px.len() / v.w;
        let (cx, cy) = origin(v.pan);
        let (x, y) = (x as i32 - cx, y as i32 - cy);
        if x < 14 || y < 2 || x + 14 >= v.w as i32 || y + 2 >= h as i32 {
            continue;
        }
        let i = y as usize * v.w + x as usize;
        // Difference between a pixel and its neighbours in the same colour, their
        // level, and how uncertain the difference is.
        let compare = |i: usize| {
            let around = [i - 2, i + 2, i - 2 * v.w, i + 2 * v.w];
            let (mut n, mut mean, mut lo, mut hi) = (0, 0.0, i32::MAX, i32::MIN);
            for j in around.into_iter().take(if dual_iso { 2 } else { 4 }).filter(|&j| !mask.get(j)) {
                let q = v.px[j];
                (n, mean, lo, hi) = (n + 1, mean + q as f32, lo.min(q), hi.max(q));
            }
            mean /= n as f32;
            // Nothing to learn in the dark and next to clipped pixels.
            (n >= 2 && mean > noise.max(4.0) && hi < v.white / 10 * 9).then(|| {
                let spread = (hi - lo) as f32;
                let var = spread * spread / 8.0 + noise * noise + v.step * v.step + mean / 4.0;
                (v.px[i] as f32 - mean, mean, var)
            })
        };
        let Some((off, mut level, mut var)) = compare(i) else { continue };
        // The pixels beside it that are fine show what the picture does here:
        // a thin horizontal line looks like an error in all of them, and fine
        // detail like errors that go both ways. All count alike for the weight:
        // anything else would favour one direction.
        let (mut n, mut others, mut square) = (0.0, 0.0, off * off);
        for (d, l, u) in [i - 12, i - 4, i + 4, i + 12].into_iter().filter(|&j| !mask.get(j)).filter_map(compare) {
            n += 1.0;
            others += d;
            square += d * d;
            level += l;
            var += u;
        }
        if n == 0.0 {
            continue;
        }
        level /= n + 1.0;
        let e = (off - others / n) / level;
        let var = (var + square / 2.0) / (n + 1.0) * (1.0 + 1.0 / n) / (level * level);
        sum += e / var;
        weight += 1.0 / var;
    }
    if weight == 0.0 {
        return Evidence::default();
    }
    // An error below 2 % doesn't show.
    let sd = (1.0 / weight + 0.02f32.powi(2)).sqrt();
    Evidence { z: (sum / weight / sd).clamp(-5.0, 5.0), info: (0.15 / sd).powi(2).min(25.0) }
}

/// Splits a row into stretches with a common error and stretches without, the
/// split that explains the evidence best at a fixed price per stretch.
fn wrong_stretches(seen: &[Evidence]) -> Vec<bool> {
    const PRICE: f32 = 40.0;
    let n = seen.len();
    // Best score up to each position, and where the stretch ending there began.
    let mut best = vec![(0.0f32, usize::MAX); n + 1];
    for end in 1..=n {
        let mut top = (best[end - 1].0, usize::MAX);
        // Of a mean in which clear evidence counts more.
        let (mut sum, mut weight) = (0.0, 1e-6);
        for start in (0..end).rev() {
            sum += seen[start].z * seen[start].info.sqrt();
            weight += seen[start].info;
            let score = best[start].0 + sum * sum / weight - PRICE;
            if score > top.0 {
                top = (score, start);
            }
        }
        best[end] = top;
    }
    let mut wrong = vec![false; n];
    let mut end = n;
    while end > 0 {
        let start = best[end].1;
        if start == usize::MAX {
            end -= 1;
        } else {
            wrong[start..end].fill(true);
            end = start;
        }
    }
    wrong
}

/// Sensor position of a frame's first pixel.
fn origin(pan: (u16, u16)) -> (i32, i32) {
    ((pan.0 as i32 + 7) & !7, pan.1 as i32 & !1)
}

/// One bit per frame pixel, set where the pixel has to be rebuilt.
pub struct Mask {
    pub bits: Vec<u32>,
    pub count: usize,
}

impl Mask {
    pub fn new(w: u32, h: u32) -> Mask {
        Mask { bits: vec![0; ((w * h) as usize).div_ceil(32)], count: 0 }
    }

    fn set(&mut self, i: usize) {
        let bit = 1 << (i % 32);
        self.count += (self.bits[i / 32] & bit == 0) as usize;
        self.bits[i / 32] |= bit;
    }

    pub fn get(&self, i: usize) -> bool {
        self.bits[i / 32] >> (i % 32) & 1 != 0
    }

    /// Adds sensor positions for a frame cropped at `pan`.
    pub fn add_sensor(&mut self, px: &[(u16, u16)], pan: (u16, u16), w: u32, h: u32) {
        let (cx, cy) = origin(pan);
        for &(x, y) in px {
            let (x, y) = (x as i32 - cx, y as i32 - cy);
            if x >= 0 && y >= 0 && x < w as i32 && y < h as i32 {
                self.set((y as u32 * w + x as u32) as usize);
            }
        }
    }

    pub fn add_frame(&mut self, px: &[u32]) {
        px.iter().for_each(|&i| self.set(i as usize));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn built_in_maps_load() {
        assert_eq!(maps().len(), 283);
        let (p, s) = find(0x8000_0331, 1808, 1190, false, &[]).unwrap();
        assert_eq!((p.len(), s), (107_576, Source::Map));
    }

    #[test]
    fn patterns_agree_with_maps() {
        // The hand-made maps also list columns left of 72 and some extra rows.
        for (cam, w, h) in [(0x8000_0331, 1808, 1190), (0x8000_0326, 1808, 1190), (0x8000_0331, 1808, 727)] {
            let map: HashSet<_> = find(cam, w, h, true, &[]).unwrap().0.into_iter().collect();
            let made = generate(cam, w, h, true);
            let hit = made.iter().filter(|p| map.contains(p)).count();
            assert!(made.len() > 30_000 && hit * 100 >= made.len() * 98, "{cam:x} {w}x{h}: {hit}/{}", made.len());
        }
    }

    /// A flat, noisy frame with detail in one half, where only the positions in
    /// the middle are off.
    #[test]
    fn only_wrong_positions_stay() {
        let (map, _) = find(0x8000_0331, 1808, 1190, false, &[]).unwrap();
        let (w, h) = (1736, 976);
        let middle = |x: usize, y: usize| (700..900).contains(&x) && (400..600).contains(&y);
        for gain in [1.8, 1.3, 0.85] {
            let mut mask = Mask::new(w as u32, h as u32);
            mask.add_sensor(&map, (72, 28), w as u32, h as u32);
            let mut seed = 7u32;
            let mut random = || {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed >> 16) as f32 / 65536.0
            };
            let frames: Vec<Vec<i32>> = (0..3)
                .map(|_| {
                    (0..w * h)
                        .map(|i| {
                            let (x, y) = (i % w, i / w);
                            let detail = if x > 800 { 0.7 + 0.6 * random() } else { 1.0 };
                            // Nothing to see at the bottom.
                            let light = if y < 800 { 1000.0 } else { 0.0 };
                            let g = if mask.get(i) && middle(x, y) { gain } else { 1.0 };
                            (light * detail * g + 40.0 * (random() - 0.5)) as i32
                        })
                        .collect()
                })
                .collect();
            let views: Vec<View> =
                frames.iter().map(|px| View { px, w, pan: (72, 28), white: 12000, step: 1.0 }).collect();
            let left = only_wrong(&map, &views, false);
            let mut kept = Mask::new(w as u32, h as u32);
            kept.add_sensor(&left, (72, 28), w as u32, h as u32);
            let share = |area: &dyn Fn(usize, usize) -> bool| {
                let all: Vec<usize> = (0..w * h).filter(|&i| mask.get(i) && area(i % w, i / w)).collect();
                all.iter().filter(|&&i| kept.get(i)).count() as f32 / all.len() as f32
            };
            let wrong = share(&middle);
            let fine = share(&|x, y| (20..w - 20).contains(&x) && (4..300).contains(&y));
            let dark = share(&|_, y| y > 950);
            println!("gain {gain}: keeps {wrong:.3} of the wrong ones, {fine:.3} of the fine ones, {dark:.3} in the dark");
            assert!(wrong > 0.9 && fine < 0.01 && dark == 1.0, "gain {gain}: {wrong} {fine} {dark}");
        }
    }

    #[test]
    fn nearby_heights_reuse_a_map() {
        assert_eq!(find(0x8000_0331, 1808, 1193, false, &[]).unwrap().1, Source::NearbyMap);
        assert!(find(0x8000_0285, 1808, 1190, false, &[]).is_none());
    }
}
