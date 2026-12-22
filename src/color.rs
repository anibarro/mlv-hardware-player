//! White balance and camera to display colour, following the DNG colour model.

use crate::camera::Camera;
use crate::mlv::WhiteBalance;

type M3 = [f64; 9];

pub fn mul(a: &M3, b: &M3) -> M3 {
    std::array::from_fn(|i| (0..3).map(|k| a[i / 3 * 3 + k] * b[k * 3 + i % 3]).sum())
}

fn apply(m: &M3, v: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|r| (0..3).map(|c| m[r * 3 + c] * v[c]).sum())
}

/// XYZ (D50) to linear sRGB / Rec.709.
const XYZ_D50_TO_SRGB: M3 = [
    3.1338561, -1.6168667, -0.4906146, -0.9787684, 1.9161415, 0.0334540, 0.0719453, -0.2289914, 1.4052427,
];

/// Chromaticity of daylight or a black body, moved off the locus by `tint`
/// (positive is more magenta in the result, the usual convention).
fn white_xy(kelvin: f64, tint: f64) -> (f64, f64) {
    let t = kelvin.clamp(1700.0, 25000.0);
    let planck = |t: f64| {
        let i = 1e3 / t;
        let x = if t <= 4000.0 {
            -0.2661239 * i.powi(3) - 0.2343589 * i.powi(2) + 0.8776956 * i + 0.179910
        } else {
            -3.0258469 * i.powi(3) + 2.1070379 * i.powi(2) + 0.2226347 * i + 0.240390
        };
        let y = if t <= 2222.0 {
            -1.1063814 * x.powi(3) - 1.34811020 * x.powi(2) + 2.18555832 * x - 0.20219683
        } else if t <= 4000.0 {
            -0.9549476 * x.powi(3) - 1.37418593 * x.powi(2) + 2.09137015 * x - 0.16748867
        } else {
            3.0817580 * x.powi(3) - 5.87338670 * x.powi(2) + 3.75112997 * x - 0.37001483
        };
        (x, y)
    };
    let daylight = |t: f64| {
        let i = 1e3 / t;
        let x = if t <= 7000.0 {
            -4.6070 * i.powi(3) + 2.9678 * i.powi(2) + 0.09911 * i + 0.244063
        } else {
            -2.0064 * i.powi(3) + 1.9018 * i.powi(2) + 0.24748 * i + 0.237040
        };
        (x, -3.0 * x * x + 2.87 * x - 0.275)
    };
    // Lamps below 4000 K, daylight above 5000 K, a smooth change between them.
    let locus = |t: f64| {
        let k = ((t - 4000.0) / 1000.0).clamp(0.0, 1.0);
        let (p, d) = (planck(t), daylight(t.max(4000.0)));
        (p.0 + (d.0 - p.0) * k, p.1 + (d.1 - p.1) * k)
    };
    let uv = |(x, y): (f64, f64)| {
        let d = -2.0 * x + 12.0 * y + 3.0;
        (4.0 * x / d, 6.0 * y / d)
    };
    let (u, v) = uv(locus(t));
    let (u2, v2) = uv(locus(t * 1.01));
    let (du, dv) = (u2 - u, v2 - v);
    let len = du.hypot(dv);
    // Perpendicular to the locus, pointing towards green (larger v).
    let (nu, nv) = if -du / len > 0.0 { (dv / len, -du / len) } else { (-dv / len, du / len) };
    let (u, v) = (u + nu * tint / 3000.0, v + nv * tint / 3000.0);
    let d = 2.0 * u - 8.0 * v + 4.0;
    (3.0 * u / d, 2.0 * v / d)
}

fn blend(a: &M3, b: &M3, kelvin: f64) -> M3 {
    // Interpolated in reciprocal temperature between illuminant A and D65.
    let k = ((1.0 / kelvin - 1.0 / 2856.0) / (1.0 / 6504.0 - 1.0 / 2856.0)).clamp(0.0, 1.0);
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * k)
}

/// Camera response to a white object under the given light, green = 1.
pub fn neutral(cam: &Camera, kelvin: f64, tint: f64) -> [f64; 3] {
    let (x, y) = white_xy(kelvin, tint);
    let n = apply(&blend(&cam.cm1, &cam.cm2, kelvin), [x / y, 1.0, (1.0 - x - y) / y]);
    n.map(|v| (v / n[1]).max(0.05))
}

/// Closest temperature and tint for a measured camera neutral.
pub fn kelvin_from_neutral(cam: &Camera, n: [f64; 3]) -> (f64, f64) {
    let target = [(n[0] / n[1]).ln(), (n[2] / n[1]).ln()];
    let cost = |k: f64, t: f64| {
        let m = neutral(cam, k, t);
        (m[0].ln() - target[0]).powi(2) + (m[2].ln() - target[1]).powi(2)
    };
    let (mut best, mut bk, mut bt) = (f64::MAX, 5500.0, 0.0);
    // Coarse grid in mireds, then refine around the winner.
    let (mut cm, mut ct, mut sm, mut st) = (290.0, 0.0, 25.0, 15.0);
    for _ in 0..8 {
        for i in -10..=10 {
            for j in -10..=10 {
                let k = 1e6 / f64::clamp(cm + i as f64 * sm, 40.0, 580.0);
                let t = f64::clamp(ct + j as f64 * st, -150.0, 150.0);
                let c = cost(k, t);
                if c < best {
                    (best, bk, bt) = (c, k, t);
                }
            }
        }
        (cm, ct, sm, st) = (1e6 / bk, bt, sm / 4.0, st / 4.0);
    }
    (bk, bt)
}

/// White balance recorded by the camera, if it says anything definite. `guess`
/// is an estimate from the picture, to tell whether automatic gains make sense.
pub fn as_shot(cam: &Camera, wb: &WhiteBalance, guess: (f32, f32)) -> Option<(f32, f32)> {
    // The gains are the camera's response to white, not multipliers.
    let gains = wb.gains.map(|g| g as f64 / 1024.0);
    let plausible = gains.iter().all(|g| (0.06..=16.0).contains(g));
    let k = match wb.mode {
        1 => 5200.0,
        2 => 6000.0,
        3 => 3200.0,
        4 => 4000.0,
        5 => 6000.0,
        8 => 7000.0,
        9 if (1500..=15000).contains(&wb.kelvin) => wb.kelvin as f32,
        6 if plausible => {
            let (k, t) = kelvin_from_neutral(cam, gains);
            return Some((k as f32, t as f32));
        }
        0 if plausible => {
            // Many cameras leave an old custom setting here, so the gains have
            // to agree roughly with the picture: half a stop per channel.
            let seen = neutral(cam, guess.0 as f64, guess.1 as f64);
            let off = |c: usize| (gains[c] / gains[1] / seen[c]).log2().abs();
            if off(0) > 0.5 || off(2) > 0.5 {
                return None;
            }
            let (k, t) = kelvin_from_neutral(cam, gains);
            return Some((k as f32, t as f32));
        }
        _ => return None,
    };
    Some((k, 0.0))
}

pub struct Transform {
    /// Per-channel multipliers, smallest = 1 so that clipped areas stay white.
    pub gains: [f32; 3],
    /// White-balanced camera RGB to linear Rec.709, row major.
    pub matrix: [f32; 9],
}

pub fn transform(cam: &Camera, kelvin: f64, tint: f64) -> Transform {
    let n = neutral(cam, kelvin, tint);
    let top = n[0].max(n[1]).max(n[2]);
    let mut m = mul(&XYZ_D50_TO_SRGB, &blend(&cam.fm1, &cam.fm2, kelvin));
    // Published matrices are rounded; make white exactly neutral.
    for r in 0..3 {
        let s: f64 = m[r * 3..r * 3 + 3].iter().sum();
        m[r * 3..r * 3 + 3].iter_mut().for_each(|v| *v /= s);
    }
    Transform { gains: n.map(|v| (top / v) as f32), matrix: m.map(|v| v as f32) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kelvin_round_trip() {
        let cam = Camera::find(0x8000_0331);
        for (k, t) in [(2800.0, 0.0), (3200.0, 10.0), (4500.0, -8.0), (5600.0, 0.0), (7500.0, 20.0)] {
            let (k2, t2) = kelvin_from_neutral(cam, neutral(cam, k, t));
            assert!((k2 / k - 1.0).abs() < 0.01 && (t2 - t).abs() < 1.0, "{k} {t} -> {k2} {t2}");
        }
    }

    #[test]
    fn recorded_gains() {
        let wb = |mode, gains| WhiteBalance { mode, kelvin: 5200, gains };
        // An EOS 6D on automatic, in daylight.
        let cam = Camera::find(0x8000_0302);
        let (k, t) = as_shot(cam, &wb(0, [496, 1024, 616]), (6372.0, 20.0)).unwrap();
        assert!((4800.0..6000.0).contains(&k) && t.abs() < 20.0, "{k} {t}");
        assert_eq!(as_shot(cam, &wb(6, [496, 1024, 616]), (3000.0, 0.0)), Some((k, t)));
        // Leftovers that have nothing to do with the picture.
        assert_eq!(as_shot(cam, &wb(0, [228, 1024, 744]), (5500.0, 0.0)), None);
        assert_eq!(as_shot(cam, &wb(9, [228, 1024, 744]), (3000.0, 0.0)), Some((5200.0, 0.0)));
    }

    #[test]
    fn warm_light_needs_more_blue() {
        for model in [0x8000_0331, 0x8000_0285, 0x8000_0218] {
            let cam = Camera::find(model);
            let (warm, cool) = (transform(cam, 3000.0, 0.0), transform(cam, 6500.0, 0.0));
            assert!(warm.gains[2] > cool.gains[2] && warm.gains[0] < cool.gains[0]);
            assert!(warm.gains.iter().all(|g| *g >= 1.0));
            // Greener light means the picture is pushed towards magenta.
            let green = transform(cam, 5500.0, 30.0);
            let plain = transform(cam, 5500.0, 0.0);
            assert!(green.gains[0] / green.gains[1] > plain.gains[0] / plain.gains[1]);
        }
    }
}
