//! Focus pixel positions. On the EOS M, M2, 100D, 650D and 700D some sensor
//! pixels are used for autofocus and record the wrong brightness.
//!
//! Positions come from the community-made maps shipped with MLVApp, packed by
//! `tools/pack_focus_maps.py`. Modes without a map use the pattern generators
//! from MLVApp.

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
        let (cx, cy) = ((pan.0 as i32 + 7) & !7, pan.1 as i32 & !1);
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

    #[test]
    fn nearby_heights_reuse_a_map() {
        assert_eq!(find(0x8000_0331, 1808, 1193, false, &[]).unwrap().1, Source::NearbyMap);
        assert!(find(0x8000_0285, 1808, 1190, false, &[]).is_none());
    }
}
