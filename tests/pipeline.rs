//! End to end: write a synthetic clip, play it through the GPU, compare with
//! the scene it was made from. Needs a Vulkan, Metal or DirectX 12 device; a
//! software one such as llvmpipe or WARP is fine.

use mlvplay::color;
use mlvplay::gpu::{Gpu, headless};
use mlvplay::player::Clip;
use mlvplay::settings::{Auto, Curve, Demosaic, Fixes, Look};
use mlvplay::stream::Virtual;
use mlvplay::synth::{self, Spec};
use mlvplay::thumbnail;
use std::path::PathBuf;

struct Temp(PathBuf);
impl Temp {
    fn new(name: &str) -> Temp {
        let d = std::env::temp_dir().join(format!("mlvplay-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        Temp(d)
    }
    fn clip(&self, s: &Spec) -> Clip {
        let p = self.0.join("T.MLV");
        synth::write(s, &p).unwrap();
        Clip::open(&p).unwrap()
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Small frames, no defects and no noise.
fn plain() -> Spec {
    Spec {
        width: 640,
        height: 360,
        frames: 3,
        audio: false,
        focus_pixels: false,
        hot_pixels: 0,
        noise: 0.0,
        ..Spec::default()
    }
}

fn linear(clip: &Clip) -> Look {
    let (kelvin, tint) = clip.white_balance();
    Look { kelvin, tint, curve: Curve::Linear, rebuild_highlights: false, ..Look::default() }
}

fn render(clip: &Clip, fixes: &Fixes, look: &Look, index: usize) -> Vec<u8> {
    let (_, device, queue) = headless().expect("a graphics device");
    let mut gpu = Gpu::new(&device, &queue, eframe::wgpu::TextureFormat::Rgba8Unorm);
    gpu.set_clip(clip).unwrap();
    let f = clip.decode(index).unwrap();
    gpu.upload(&f);
    gpu.develop(clip, &f, fixes);
    gpu.render_image(clip, look, clip.mlv.width, clip.mlv.height).unwrap()
}

/// What `render` with the linear look would give for a perfect camera.
fn truth(s: &Spec, clip: &Clip, index: u32) -> Vec<u8> {
    let look = linear(clip);
    let m = color::transform(clip.camera, look.kelvin as f64, look.tint as f64).matrix;
    let t = index as f32 * s.fps.1 as f32 / s.fps.0 as f32;
    let dim = 1.0 / s.dual_iso.sqrt();
    let mut out = vec![];
    for y in 0..s.height {
        for x in 0..s.width {
            let c = synth::scene(x as f32, y as f32, s.width as f32, s.height as f32, t).map(|v| (v * dim).min(1.0));
            for r in 0..3 {
                let v: f32 = (0..3).map(|k| m[r * 3 + k] * c[k]).sum();
                out.push((v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
            }
            out.push(255);
        }
    }
    out
}

fn psnr(a: &[u8], b: &[u8]) -> f64 {
    assert_eq!(a.len(), b.len());
    let se: f64 = a.iter().zip(b).map(|(a, b)| (*a as f64 - *b as f64).powi(2)).sum();
    10.0 * (255.0 * 255.0 * a.len() as f64 / se.max(1.0)).log10()
}

#[test]
fn demosaicing_matches_the_scene() {
    let s = plain();
    let dir = Temp::new("demosaic");
    let clip = dir.clip(&s);
    let want = truth(&s, &clip, 1);
    let score = |d| psnr(&render(&clip, &Fixes { demosaic: d, ..Fixes::default() }, &linear(&clip), 1), &want);
    let (bilinear, malvar, rcd) = (score(Demosaic::Bilinear), score(Demosaic::Malvar), score(Demosaic::Rcd));
    println!("PSNR: bilinear {bilinear:.1}, malvar {malvar:.1}, rcd {rcd:.1}");
    assert!(bilinear > 24.0 && malvar > bilinear && rcd > malvar);
}

#[test]
fn every_storage_format_gives_the_same_picture() {
    let base = plain();
    let dir = Temp::new("formats");
    let clip = dir.clip(&base);
    let want = render(&clip, &Fixes::default(), &linear(&clip), 2);
    for (bits, least) in [(14, 90.0), (12, 50.0), (10, 45.0)] {
        let clip = dir.clip(&Spec { lossless: false, bits, ..base.clone() });
        let p = psnr(&render(&clip, &Fixes::default(), &linear(&clip), 2), &want);
        println!("{bits} bit: {p:.1}");
        assert!(p > least, "{bits} bit: {p}");
    }
    // Lossless with everything scaled down, as on the EOS 1100D.
    let clip = dir.clip(&Spec { bits: 10, ..base });
    assert_eq!(clip.mlv.scale14(), 16.0);
    let p = psnr(&render(&clip, &Fixes::default(), &linear(&clip), 2), &want);
    assert!(p > 45.0, "10 bit lossless: {p}");
}

#[test]
fn defects_are_repaired() {
    let dir = Temp::new("defects");
    let raw = Fixes { enabled: false, ..Fixes::default() };
    // Focus pixels exist on the EOS M but not on the 5D Mark III.
    let (eos_m, mark3) = (plain(), Spec { camera: 0x8000_0285, ..plain() });
    let cases = [
        ("focus pixels", Spec { focus_pixels: true, ..eos_m }, 10.0),
        ("hot pixels", Spec { hot_pixels: 60, ..mark3.clone() }, 6.0),
        ("stripes", Spec { stripes: true, ..mark3 }, 10.0),
    ];
    for (name, spec, gain) in cases {
        let clean = dir.clip(&Spec { focus_pixels: false, hot_pixels: 0, stripes: false, ..spec.clone() });
        let want = render(&clean, &raw, &linear(&clean), 1);
        let clip = dir.clip(&spec);
        let off = psnr(&render(&clip, &raw, &linear(&clip), 1), &want);
        let on = psnr(&render(&clip, &Fixes::default(), &linear(&clip), 1), &want);
        println!("{name}: {off:.1} -> {on:.1} dB, {} bad pixels", clip.analysis.bad_pixels.len());
        assert!(on > off + gain, "{name}: {off:.1} -> {on:.1} dB");
    }
}

#[test]
fn stripe_gains_are_measured() {
    let dir = Temp::new("stripes");
    let clip = dir.clip(&Spec { stripes: true, noise: 3.0, ..plain() });
    assert!(clip.analysis.stripes_needed);
    for (got, want) in clip.analysis.stripes.iter().zip(synth::STRIPE_GAIN) {
        assert!((got - want).abs() < 0.004, "{:?}", clip.analysis.stripes);
    }
    // Coarse levels must not look like stripes.
    for bits in [14, 12, 10] {
        for lossless in [true, false] {
            let a = dir.clip(&Spec { noise: 3.0, bits, lossless, ..plain() }).analysis;
            assert!(!a.stripes_needed, "{bits} bit: {:?}", a.stripes);
        }
    }
}

#[test]
fn blown_areas_stay_white() {
    let dir = Temp::new("white");
    // The brightest patch of the grey ramp is far beyond clipping.
    let corner = |clip: &Clip| {
        let look = clip.default_look();
        let img = render(clip, &Fixes::default(), &look, 1);
        let (w, h) = (clip.mlv.width as usize, clip.mlv.height as usize);
        let i = ((h - 10) * w + w - 5) * 4;
        [img[i], img[i + 1], img[i + 2]]
    };
    for (range, bits, lossless) in [(12952, 14, true), (2885, 14, true), (1443, 14, true), (180, 14, true), (12952, 12, false), (12952, 10, false)] {
        for noise in [0.0, 3.0] {
            // Header levels as seen in EOS M clips, 1 / 0.815.
            let s = Spec { range, bits, lossless, noise, white_error: if range < 9000 { 1.2266 } else { 1.0 }, ..plain() };
            let clip = dir.clip(&s);
            let real = (2048 + range as i32) >> (14 - bits);
            assert!((clip.mlv.white - real).abs() <= 1, "{} instead of {real}", clip.mlv.white);
            let c = corner(&clip);
            let (lo, hi) = (c.iter().min().unwrap(), c.iter().max().unwrap());
            assert!(*lo > 240 && hi - lo <= 3, "range {range}, {bits} bit: {c:?}");
        }
    }
    // Too far off to be the sensor's limit.
    let s = Spec { range: 1443, white_error: 3.0, ..plain() };
    assert_eq!(dir.clip(&s).mlv.white, dir.clip(&s).mlv.file_white);
}

#[test]
fn dual_iso_is_merged() {
    let dir = Temp::new("diso");
    let s = Spec { dual_iso: 8.0, noise: 6.0, camera: 0x8000_0285, ..plain() };
    let clip = dir.clip(&s);
    let d = clip.analysis.dual_iso.expect("detected");
    assert!((d.gain / 8.0 - 1.0).abs() < 0.03 && d.offset.abs() < 20.0 && d.dark_row == 0, "{d:?}");
    let want = truth(&s, &clip, 1);
    let off = psnr(&render(&clip, &Fixes { dual_iso: Auto::Off, ..Fixes::default() }, &linear(&clip), 1), &want);
    let on = psnr(&render(&clip, &Fixes::default(), &linear(&clip), 1), &want);
    println!("dual ISO: {off:.1} -> {on:.1} dB");
    assert!(on > 28.0 && on > off + 10.0, "{off:.1} -> {on:.1} dB");
    assert!(dir.clip(&Spec { noise: 6.0, ..plain() }).analysis.dual_iso.is_none());
}

#[test]
fn optional_filters_keep_the_picture() {
    let dir = Temp::new("filters");
    let s = Spec { noise: 12.0, ..plain() };
    let clip = dir.clip(&s);
    let want = truth(&s, &clip, 1);
    let base = psnr(&render(&clip, &Fixes::default(), &linear(&clip), 1), &want);
    for (pattern_noise, chroma_smooth) in [(true, 0), (false, 2), (false, 3), (false, 5), (true, 5)] {
        let f = Fixes { pattern_noise, chroma_smooth, ..Fixes::default() };
        let p = psnr(&render(&clip, &f, &linear(&clip), 1), &want);
        println!("pattern {pattern_noise} chroma {chroma_smooth}: {p:.1} (none {base:.1})");
        assert!(p > base - 4.0, "pattern {pattern_noise} chroma {chroma_smooth}: {p:.1} vs {base:.1}");
    }
}

#[test]
fn split_recordings_and_dropped_frames() {
    let dir = Temp::new("split");
    let s = Spec { frames: 10, split: 4, dropped: vec![5, 6], audio: true, lossless: false, ..plain() };
    let clip = dir.clip(&s);
    let m = &clip.mlv;
    assert_eq!((m.frames.len(), m.duration_slots()), (8, 10));
    assert_eq!(m.slots, [0, 1, 2, 3, 4, 7, 8, 9]);
    assert_eq!((m.frame_at_slot(6), m.frame_at_slot(7)), (4, 5));
    let samples = m.read_audio().unwrap().len() / 2;
    assert!((samples as f64 / 48000.0 - 10.0 / m.fps).abs() < 0.001);
    // Any part opens the whole recording.
    assert_eq!(Clip::open(&dir.0.join("T.M01")).unwrap().mlv.frames.len(), 8);
}

#[test]
fn damaged_files_open_as_far_as_possible() {
    let dir = Temp::new("damaged");
    let p = dir.0.join("T.MLV");
    let clip = dir.clip(&Spec { frames: 6, ..plain() });
    let third = clip.mlv.frames[2];
    let mut data = std::fs::read(&p).unwrap();
    // Wreck the header of the third frame and cut the file in the last one.
    let at = third.offset as usize - 32 - 48;
    assert_eq!(&data[at..at + 4], b"VIDF");
    data[at..at + 8].fill(0x55);
    data.truncate(data.len() - 100);
    std::fs::write(&p, &data).unwrap();
    let clip = Clip::open(&p).unwrap();
    assert_eq!(clip.mlv.frames.len(), 4);
    assert_eq!(clip.mlv.warnings.len(), 2, "{:?}", clip.mlv.warnings);

    for junk in [&b""[..], b"MLVI", b"RIFF0000000000000000000", &data[..300]] {
        std::fs::write(&p, junk).unwrap();
        assert!(Clip::open(&p).is_err());
    }
}

/// The bytes other players see: sizes add up, the index points at clusters,
/// and any part read on its own equals the same part of the whole.
#[test]
fn virtual_file_is_consistent() {
    let dir = Temp::new("virtual");
    let spec = Spec { frames: 8, audio: true, dropped: vec![3, 4], ..plain() };
    let v = Virtual::new(dir.clip(&spec));
    let read = |a: u64, b: u64| {
        let mut o = vec![];
        v.copy(a..b, &mut o).unwrap();
        o
    };
    let all = read(0, v.len());
    assert_eq!(all.len() as u64, v.len());
    for (a, b) in [(0, 10), (100, 900), (5, v.len() / 2), (v.len() / 3, v.len() / 3 + 7), (v.len() - 1, v.len())] {
        assert_eq!(read(a, b), all[a as usize..b as usize], "{a}..{b}");
    }

    // Every number in the file is stored in eight bytes after its size.
    let number = |b: &[u8]| u64::from_be_bytes(b[..8].try_into().unwrap());
    let segment = all.windows(4).position(|w| w == [0x18, 0x53, 0x80, 0x67]).unwrap() + 12;
    assert_eq!(number(&all[segment - 8..]) & !(0xff << 56), (all.len() - segment) as u64);
    let cues = all.windows(4).position(|w| w == [0x1c, 0x53, 0xbb, 0x6b]).unwrap() + 12;
    let end = cues + (number(&all[cues - 8..]) & !(0xff << 56)) as usize;
    let mut found = 0;
    for i in cues..end - 9 {
        if all[i] == 0xf1 && all[i + 1] == 1 && all[i + 8] == 8 {
            let at = segment + number(&all[i + 9..]) as usize;
            assert_eq!(all[at..at + 4], [0x1f, 0x43, 0xb6, 0x75]);
            found += 1;
        }
    }
    assert_eq!(found, 6);
}

#[test]
fn thumbnail_matches_the_player() {
    let dir = Temp::new("thumbnail");
    for spec in [plain(), Spec { sampling: (3, 5), ..plain() }, Spec { dual_iso: 4.0, frames: 3, ..plain() }] {
        let clip = dir.clip(&spec);
        let t = thumbnail::render(&clip, 1, 160).unwrap();
        let (w, h) = clip.display_size();
        assert_eq!(t.width.max(t.height), 160);
        assert!((t.width as f32 / t.height as f32 / (w / h) - 1.0).abs() < 0.02);
        let (_, device, queue) = headless().unwrap();
        let mut gpu = Gpu::new(&device, &queue, eframe::wgpu::TextureFormat::Rgba8Unorm);
        gpu.set_clip(&clip).unwrap();
        let f = clip.decode(1).unwrap();
        gpu.upload(&f);
        gpu.develop(&clip, &f, &Fixes::default());
        let full = gpu.render_image(&clip, &clip.default_look(), t.width, t.height).unwrap();
        let db = psnr(&t.rgba, &full);
        assert!(db > 24.0, "{db} for {spec:?}");
    }
}

#[test]
fn video_has_the_colours_of_the_picture() {
    let dir = Temp::new("i420");
    let clip = dir.clip(&Spec { width: 648, height: 362, ..plain() });
    let (_, device, queue) = headless().unwrap();
    let mut gpu = Gpu::new(&device, &queue, eframe::wgpu::TextureFormat::Rgba8Unorm);
    gpu.set_clip(&clip).unwrap();
    let look = clip.default_look();
    // Not a multiple of four, which the packing has to cope with.
    let (w, h) = (646, 362);
    let mut show = |i: usize| {
        let f = clip.decode(i).unwrap();
        gpu.upload(&f);
        gpu.develop(&clip, &f, &Fixes::default());
        let rgba = gpu.render_image(&clip, &look, w, h).unwrap();
        (rgba, gpu.start_i420(&clip, &look, w, h, true))
    };
    // Both are under way at once.
    let (a, b) = (show(0), show(2));
    for (rgba, pending) in [b, a] {
        let yuv = gpu.finish_i420(pending).unwrap();
        let (w, h) = (w as usize, h as usize);
        assert_eq!(yuv.len(), w * h * 3 / 2);
        for y in (0..h).step_by(2) {
            for x in (0..w).step_by(2) {
                let px = |y: usize| &rgba[(y * w + x) * 4..][..3];
                let mean: Vec<f32> = px(y).iter().zip(px(y + 1)).map(|(a, b)| (*a as f32 + *b as f32) / 2.0).collect();
                let dot = |k: [f32; 3], v: &[f32]| k[0] * v[0] + k[1] * v[1] + k[2] * v[2];
                let top: Vec<f32> = px(y).iter().map(|&v| v as f32).collect();
                let c = y / 2 * (w / 2) + x / 2;
                let want = [
                    (yuv[y * w + x], 16.0 + dot([0.18259, 0.61423, 0.06201], &top)),
                    (yuv[w * h + c], 128.0 + dot([-0.10064, -0.33857, 0.43922], &mean)),
                    (yuv[w * h * 5 / 4 + c], 128.0 + dot([0.43922, -0.39894, -0.04027], &mean)),
                ];
                for (got, want) in want {
                    assert!((got as f32 - want).abs() < 1.0, "{x} {y}: {got} {want}");
                }
            }
        }
    }
}
