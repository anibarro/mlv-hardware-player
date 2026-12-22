//! Conversion to the planar video format other players take.

/// I420, limited range. `bt709` picks the matrix, BT.601 otherwise. Both sides
/// must be even. Chroma sits between the rows, on the left column.
pub fn i420(rgba: &[u8], w: usize, h: usize, bt709: bool) -> Vec<u8> {
    let k: [[f32; 3]; 3] = if bt709 {
        [[0.18259, 0.61423, 0.06201], [-0.10064, -0.33857, 0.43922], [0.43922, -0.39894, -0.04027]]
    } else {
        [[0.25679, 0.50413, 0.09791], [-0.14822, -0.29099, 0.43922], [0.43922, -0.36779, -0.07143]]
    };
    // 16.16 fixed point. The chroma sums run over two pixels.
    let [ky, kb, kr] = k.map(|r| r.map(|v| (v * 65536.0).round() as i32));
    let mut out = vec![0; w * h * 3 / 2];
    let (luma, chroma) = out.split_at_mut(w * h);
    let (cb, cr) = chroma.split_at_mut(w * h / 4);
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, 8);
    let pairs = (h / 2).div_ceil(threads).max(1);
    std::thread::scope(|s| {
        let parts = rgba.chunks(pairs * w * 8).zip(luma.chunks_mut(pairs * w * 2));
        for ((src, y), (u, v)) in parts.zip(cb.chunks_mut(pairs * w / 2).zip(cr.chunks_mut(pairs * w / 2))) {
            s.spawn(move || {
                let dot = |k: &[i32; 3], p: &[u8]| k[0] * p[0] as i32 + k[1] * p[1] as i32 + k[2] * p[2] as i32;
                for (o, p) in y.iter_mut().zip(src.chunks_exact(4)) {
                    *o = ((dot(&ky, p) + (16 << 16) + 32768) >> 16) as u8;
                }
                let rows = u.chunks_exact_mut(w / 2).zip(v.chunks_exact_mut(w / 2)).zip(src.chunks_exact(w * 8));
                for ((u, v), two) in rows {
                    let (a, b) = two.split_at(w * 4);
                    let cells = a.chunks_exact(8).zip(b.chunks_exact(8));
                    for ((u, v), (a, b)) in u.iter_mut().zip(v).zip(cells) {
                        *u = ((dot(&kb, a) + dot(&kb, b) + (128 << 17) + 65536) >> 17) as u8;
                        *v = ((dot(&kr, a) + dot(&kr, b) + (128 << 17) + 65536) >> 17) as u8;
                    }
                }
            });
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_colours() {
        for (rgb, yuv) in [([0, 0, 0], [16, 128, 128]), ([255, 255, 255], [235, 128, 128]), ([255, 0, 0], [63, 102, 240])] {
            let px = [rgb[0], rgb[1], rgb[2], 255].repeat(6 * 14);
            let o = i420(&px, 6, 14, true);
            assert!(o[..84].iter().all(|&v| v == yuv[0]), "{o:?}");
            assert!(o[84..105].iter().all(|&v| v == yuv[1]) && o[105..].iter().all(|&v| v == yuv[2]), "{o:?}");
        }
    }
}
