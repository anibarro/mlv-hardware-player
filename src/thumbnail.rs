//! Small pictures for file managers, made without a graphics card.

use crate::color;
use crate::player::Clip;
use crate::settings::Look;

pub struct Thumbnail {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Clips often start with a shaky or dark moment.
pub fn best_frame(clip: &Clip) -> usize {
    clip.mlv.frames.len() / 10
}

/// Develops one frame to fit a square of `max` pixels. Each picture element
/// averages whole colour cells of the sensor, so nothing has to be demosaiced
/// and the picture is at most half as large as the frame.
pub fn render(clip: &Clip, index: usize, max: u32) -> Result<Thumbnail, String> {
    let (w, h) = (clip.mlv.width as usize, clip.mlv.height as usize);
    let (dw, dh) = clip.display_size();
    let f = clip.decode(index)?;
    let dual = clip.analysis.dual_iso.filter(|_| !f.single_iso);
    // Dual ISO frames give one colour cell for every four rows.
    let rows = if dual.is_some() { 4.0 } else { 2.0 };
    let k = (max as f32 / dw.max(dh)).min(w as f32 / 2.0 / dw).min(h as f32 / rows / dh);
    let (tw, th) = (((dw * k) as usize).max(1), ((dh * k) as usize).max(1));

    let raw = f.to_u16(w * h);
    let mask = clip.mask(f.pan, true, true);
    let scale = clip.mlv.scale14();
    let white = (clip.mlv.white - clip.mlv.black) as f32 * scale;
    let gain = if clip.analysis.stripes_needed { clip.analysis.stripes } else { [1.0; 8] };
    let dark_row = f.dark_row.or(dual.map(|d| d.dark_row)).unwrap_or(0) as usize;

    let look = clip.default_look();
    let develop = Develop::new(clip, &look);
    // Blown highlights are only recognised pixel by pixel, so the white balance
    // comes before averaging. Otherwise their edges would turn pink.
    let mut sums = vec![([0f32; 3], 0u32); tw * th];
    let (first, step) = if dual.is_some() { (dark_row, 4) } else { (0, 2) };
    let mut last = [0f32; 3];
    for y in (first..h - 1).step_by(step) {
        let row = y * th / h * tw;
        for x in (0..w - 1).step_by(2) {
            let cell_at = |y: usize| {
                let (mut cell, mut top) = ([(0f32, 0u32); 3], 0f32);
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let (x, y) = (x + dx, y + dy);
                    let i = y * w + x;
                    if !mask.get(i) {
                        let v = ((raw[i] as f32 - clip.mlv.black as f32) * scale * gain[x & 7]).min(white);
                        let c = &mut cell[(x & 1) + (y & 1)];
                        c.0 += v / white;
                        c.1 += 1;
                        top = top.max(v / white);
                    }
                }
                (cell, top)
            };
            let mut cell = cell_at(y).0;
            // All colours alike is the sun, see `sun` in raw.wgsl.
            let sun = dual.is_some() && cell.iter().all(|&(v, n)| n == 0 || v / n as f32 > 0.74);
            // The brighter exposure has far less noise, as long as it isn't blown.
            if let Some(d) = dual.filter(|_| !sun && y + 3 < h) {
                let (bright, top) = cell_at(y + 2);
                cell = if top < 0.8 {
                    bright.map(|(v, n)| (v / d.gain, n))
                } else {
                    cell.map(|(v, n)| (v - n as f32 * d.low_black / white, n))
                };
            }
            for c in 0..3 {
                // A repaired pixel takes its neighbour's value.
                if cell[c].1 > 0 {
                    last[c] = cell[c].0 / cell[c].1 as f32;
                }
            }
            let sum = &mut sums[row + x * tw / w];
            sum.0.iter_mut().zip(develop.balance(if sun { [1.0; 3] } else { last })).for_each(|(s, v)| *s += v);
            sum.1 += 1;
        }
    }

    let mut rgba = Vec::with_capacity(tw * th * 4);
    let mut last = [0f32; 3];
    for (sum, n) in &sums {
        if *n > 0 {
            last = sum.map(|v| v / *n as f32);
        }
        rgba.extend(develop.finish(last));
        rgba.push(255);
    }
    Ok(Thumbnail { width: tw as u32, height: th as u32, rgba })
}

/// The part of `display.wgsl` that the default look uses.
struct Develop {
    gains: [f32; 3],
    matrix: [f32; 9],
    exposure: f32,
    top: f32,
    norm: f32,
}

fn shoulder(x: f32) -> f32 {
    if x > 0.5 { 1.0 - 0.5 * (1.0 - 2.0 * x).exp() } else { x }
}

impl Develop {
    fn new(clip: &Clip, look: &Look) -> Develop {
        let t = color::transform(clip.camera, look.kelvin as f64, look.tint as f64);
        let top = t.gains.iter().copied().fold(0.0, f32::max);
        let exposure = look.exposure.exp2();
        Develop { gains: t.gains, matrix: t.matrix, exposure, top, norm: 1.0 / shoulder(top * exposure.max(1.0)) }
    }

    fn balance(&self, raw: [f32; 3]) -> [f32; 3] {
        let c: [f32; 3] = std::array::from_fn(|i| raw[i] * self.gains[i]);
        let clip = raw.map(|v| {
            let t = ((v - 0.90) / 0.09).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        });
        let gone = clip.iter().copied().fold(1.0, f32::min);
        std::array::from_fn(|i| {
            let others = 0.5 * (c[(i + 1) % 3] + c[(i + 2) % 3]);
            let guess = c[i] + (c[i].max(others) - c[i]) * clip[i];
            guess + (self.top - guess) * gone
        })
    }

    fn finish(&self, c: [f32; 3]) -> [u8; 3] {
        std::array::from_fn(|r| {
            let lin = (0..3).map(|k| self.matrix[r * 3 + k] * c[k]).sum::<f32>() * self.exposure;
            let v = (shoulder(lin.max(0.0)) * self.norm).clamp(0.0, 1.0);
            let o = if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
            let o = o + o * (1.0 - o) * (o - 0.45);
            (o.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
        })
    }
}
