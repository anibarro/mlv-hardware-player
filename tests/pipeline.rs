//! End to end: write a synthetic clip, play it through the GPU, compare with
//! the scene it was made from. Needs a Vulkan, Metal or DirectX 12 device; a
//! software one such as llvmpipe or WARP is fine.

use mlvplay::color;
use mlvplay::gpu::{Gpu, headless, headless_within, limits};
use mlvplay::player::Clip;
use mlvplay::settings::{Auto, Curve, Demosaic, Fixes, Look};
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
    gpu.develop(clip, &f, fixes, false);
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
    assert!((d.gain / 8.0 - 1.0).abs() < 0.03 && d.low_black.abs() < 3.0 && d.dark_row == 0, "{d:?}");
    let want = truth(&s, &clip, 1);
    let off = psnr(&render(&clip, &Fixes { dual_iso: Auto::Off, ..Fixes::default() }, &linear(&clip), 1), &want);
    let on = psnr(&render(&clip, &Fixes::default(), &linear(&clip), 1), &want);
    println!("dual ISO: {off:.1} -> {on:.1} dB");
    // Without the merge, the base ISO alone has less detail and more noise.
    assert!(on > 41.5 && off > 38.0 && on > off + 1.0, "{off:.1} -> {on:.1} dB");
    assert!(dir.clip(&Spec { noise: 6.0, ..plain() }).analysis.dual_iso.is_none());
}

/// Lossless modes with fewer bits have so few levels that noise in the low ISO
/// weighs a lot. It once passed for a wrong black level, which took red and blue
/// away from the shadows.
#[test]
fn dual_iso_with_few_levels_keeps_shadows_neutral() {
    let dir = Temp::new("diso-few");
    let s = Spec { dual_iso: 8.0, noise: 3.0, range: 853, ..plain() };
    let clip = dir.clip(&s);
    let d = clip.analysis.dual_iso.expect("detected");
    println!("{d:?}");
    assert!((d.gain / 8.0 - 1.0).abs() < 0.03 && d.low_black.abs() < 1.0, "{d:?}");
    let look = linear(&clip);
    let img = render(&clip, &Fixes::default(), &look, 1);
    // The dark end of the grey ramp at the bottom.
    let (w, h) = (s.width as usize, s.height as usize);
    let mut sum = [0f32; 3];
    for y in h * 88 / 100..h * 98 / 100 {
        for x in w / 10..w / 2 {
            (0..3).for_each(|c| sum[c] += img[(y * w + x) * 4 + c] as f32);
        }
    }
    println!("{sum:?}");
    assert!((sum[0] / sum[1] - 1.0).abs() < 0.1 && (sum[2] / sum[1] - 1.0).abs() < 0.1, "{sum:?}");
}

#[test]
fn frames_before_dual_iso_starts() {
    let dir = Temp::new("late");
    let s = Spec { dual_iso: 8.0, noise: 6.0, frames: 9, camera: 0x8000_0285, ..plain() };
    // A usable frame with one exposure, which has nothing to merge.
    let clip = dir.clip(&Spec { single_iso: 1, ..s.clone() });
    assert!((clip.analysis.dual_iso.expect("detected").gain / 8.0 - 1.0).abs() < 0.03);
    assert_eq!(clip.analysis.first_settled, 0);
    let single = psnr(&render(&clip, &Fixes::default(), &linear(&clip), 0), &truth(&Spec { dual_iso: 1.0, ..s.clone() }, &clip, 0));
    println!("one exposure: {single:.1} dB");
    assert!(single > 39.0, "{single:.1} dB");
    // Two frames with other levels than the rest.
    let clip = dir.clip(&Spec { late_start: true, range: 800, noise: 0.5, ..s });
    assert!((clip.analysis.dual_iso.expect("detected").gain / 8.0 - 1.0).abs() < 0.05);
    assert_eq!(clip.analysis.first_settled, 2);
    let look = linear(&clip);
    let good = render(&clip, &Fixes::default(), &look, 2);
    for early in 0..2 {
        assert_eq!(clip.decode(early).unwrap().index, early);
        assert!(render(&clip, &Fixes::default(), &look, early) == good);
    }
}

#[test]
fn the_sun_is_white_in_dual_iso() {
    let dir = Temp::new("sun");
    let s = Spec { dual_iso: 8.0, noise: 6.0, camera: 0x8000_0285, sun: true, ..plain() };
    let clip = dir.clip(&s);
    assert!((clip.analysis.dual_iso.expect("detected").gain / 8.0 - 1.0).abs() < 0.03);
    let (cx, cy, r) = synth::sun(&s);
    let picture = render(&clip, &Fixes::default(), &clip.default_look(), 1);
    let small = thumbnail::render(&clip, 1, 320).unwrap();
    for (name, rgba, w, size) in [("picture", &picture, s.width, 1.0), ("thumbnail", &small.rgba, small.width, small.width as f32 / s.width as f32)] {
        let (mut darkest, mut colour) = (255, 0);
        for (i, px) in rgba.chunks_exact(4).enumerate() {
            let (x, y) = ((i as u32 % w) as f32 / size, (i as u32 / w) as f32 / size);
            if (x - cx).hypot(y - cy) < 0.8 * r {
                let (low, high) = (px[..3].iter().min().unwrap(), px[..3].iter().max().unwrap());
                darkest = darkest.min(*low);
                colour = colour.max(high - low);
            }
        }
        println!("{name}: darkest {darkest}, colour {colour}");
        assert!(darkest > 240 && colour <= 4, "{name}: darkest {darkest}, colour {colour}");
    }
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
        gpu.develop(&clip, &f, &Fixes::default(), false);
        let full = gpu.render_image(&clip, &clip.default_look(), t.width, t.height).unwrap();
        let db = psnr(&t.rgba, &full);
        assert!(db > 24.0, "{db} for {spec:?}");
    }
}

/// Shrinking must not mix clipped and unclipped pixels before the clipped ones
/// are turned white.
#[test]
fn small_pictures_keep_highlights_white() {
    let dir = Temp::new("small");
    let clip = dir.clip(&plain());
    let look = clip.default_look();
    let (_, device, queue) = headless().unwrap();
    let mut gpu = Gpu::new(&device, &queue, eframe::wgpu::TextureFormat::Rgba8Unorm);
    gpu.set_clip(&clip).unwrap();
    let mut f = clip.decode(0).unwrap();
    // Neutral stripes, eight pixels wide each: blown and dark.
    let (w, h) = (clip.mlv.width as usize, clip.mlv.height as usize);
    let g = color::transform(clip.camera, look.kelvin as f64, look.tint as f64).gains;
    let (black, range) = (clip.mlv.black as f32, (clip.mlv.white - clip.mlv.black) as f32);
    let px = (0..w * h).map(|i| {
        let (x, y) = (i % w, i / w);
        let level = if x / 8 % 2 == 0 { 9.0 } else { 0.05 };
        (black + (level / g[(x & 1) + (y & 1)]).min(1.0) * range) as u16
    });
    f.samples = mlvplay::decode::Samples::Unpacked(px.collect());
    f.bits = 16;
    gpu.develop(&clip, &f, &Fixes { enabled: false, ..Fixes::default() }, false);
    // One pixel for a pair of stripes.
    let img = gpu.render_image(&clip, &look, w as u32 / 16, h as u32 / 16).unwrap();
    for p in img.chunks_exact(4) {
        let (lo, hi) = (p[..3].iter().min().unwrap(), p[..3].iter().max().unwrap());
        assert!(*lo > 100 && hi - lo < 12, "{p:?}");
    }
}

/// What Mesa's driver for the Raspberry Pi 5 reports, as far as it is less than
/// the defaults.
#[test]
fn works_within_the_limits_of_a_raspberry_pi() {
    let pi = eframe::wgpu::Limits {
        max_texture_dimension_1d: 4096,
        max_texture_dimension_2d: 4096,
        max_texture_dimension_3d: 4096,
        max_compute_workgroup_storage_size: 16384,
        max_compute_invocations_per_workgroup: 256,
        max_storage_textures_per_shader_stage: 4,
        max_uniform_buffer_binding_size: 1 << 27,
        ..Default::default()
    };
    assert!(limits(&pi).check_limits(&pi));
    let shared = eframe::wgpu::Features::MAPPABLE_PRIMARY_BUFFERS;
    let (_, device, queue) = headless_within(Some(&pi), shared).unwrap();
    assert!(device.features().contains(shared));
    let dir = Temp::new("pi");
    let clip = dir.clip(&plain());
    let mut gpu = Gpu::new(&device, &queue, eframe::wgpu::TextureFormat::Rgba8Unorm);
    gpu.set_clip(&clip).unwrap();
    let fixes = Fixes::default();
    // More frames than there are buffers to take turns with, some without
    // waiting for the one before.
    for i in [0, 1, 2, 0, 2, 1] {
        for i in [(i + 1) % 3, i] {
            let f = clip.decode(i).unwrap();
            gpu.develop(&clip, &f, &fixes, false);
        }
        let img = gpu.render_image(&clip, &linear(&clip), clip.mlv.width, clip.mlv.height).unwrap();
        assert!(img == render(&clip, &fixes, &linear(&clip), i), "frame {i}");
    }
}

/// Frame 1, small enough not to need any of the pixels that half size leaves out.
fn shrink(clip: &Clip, fixes: &Fixes, half: bool) -> Vec<u8> {
    let (_, device, queue) = headless().unwrap();
    let mut gpu = Gpu::new(&device, &queue, eframe::wgpu::TextureFormat::Rgba8Unorm);
    gpu.set_clip(clip).unwrap();
    let f = clip.decode(1).unwrap();
    assert!(Gpu::can_halve(clip, fixes));
    gpu.develop(clip, &f, fixes, half);
    gpu.render_image(clip, &linear(clip), clip.mlv.width / 4, clip.mlv.height / 4).unwrap()
}

#[test]
fn half_size_matches_full_size() {
    let dir = Temp::new("half");
    for (bits, lossless) in [(14, true), (12, false), (10, false)] {
        let clean = Spec { bits, lossless, ..plain() };
        let clip = dir.clip(&clean);
        let fixes = Fixes::default();
        let p = psnr(&shrink(&clip, &fixes, true), &shrink(&clip, &fixes, false));
        println!("{bits} bit: {p:.1} dB");
        assert!(p > 33.0, "{bits} bit: {p:.1} dB");
        // Focus and hot pixels are repaired there too.
        let clip = dir.clip(&Spec { focus_pixels: true, hot_pixels: 40, ..clean });
        let full = shrink(&clip, &fixes, false);
        let p = psnr(&shrink(&clip, &fixes, true), &full);
        let off = psnr(&shrink(&clip, &Fixes { enabled: false, ..fixes }, true), &full);
        println!("repaired {p:.1} dB, untouched {off:.1} dB");
        assert!(p > 33.0 && p > off + 1.0, "repaired {p:.1} dB, untouched {off:.1} dB");
    }
}

#[test]
fn half_size_merges_dual_iso() {
    let dir = Temp::new("half-diso");
    let fixes = Fixes::default();
    let apart = Fixes { dual_iso: Auto::Off, ..fixes };
    for (dark_row, sun, bits, lossless) in [(0, false, 14, true), (1, false, 14, true), (2, true, 14, true), (3, false, 12, false)] {
        let s = Spec { dual_iso: 8.0, dark_row, sun, bits, lossless, noise: 6.0, camera: 0x8000_0285, ..plain() };
        let clip = dir.clip(&Spec { focus_pixels: true, hot_pixels: 40, ..s });
        assert_eq!(clip.analysis.dual_iso.expect("detected").dark_row, dark_row);
        let full = shrink(&clip, &fixes, false);
        let on = psnr(&shrink(&clip, &fixes, true), &full);
        let off = psnr(&shrink(&clip, &apart, true), &full);
        println!("dark row {dark_row}: merged {on:.1} dB, not merged {off:.1} dB");
        assert!(on > 38.0 && off > 32.0 && on > off, "dark row {dark_row}: merged {on:.1} dB, not merged {off:.1} dB");
    }
}

/// Without the merge, the rows of both exposures must not show as lines or
/// bands, whatever the size of the window.
#[test]
fn unmerged_dual_iso_looks_the_same_at_any_size() {
    let dir = Temp::new("base");
    for dark_row in [0, 1] {
        let s = Spec { dual_iso: 8.0, dark_row, camera: 0x8000_0285, ..plain() };
        let clip = dir.clip(&s);
        let (w, h) = (clip.mlv.width, clip.mlv.height);
        let (_, device, queue) = headless().unwrap();
        let mut gpu = Gpu::new(&device, &queue, eframe::wgpu::TextureFormat::Rgba8Unorm);
        gpu.set_clip(&clip).unwrap();
        let f = clip.decode(1).unwrap();
        for (demosaic, half) in [(Demosaic::Bilinear, true), (Demosaic::Bilinear, false), (Demosaic::Malvar, false), (Demosaic::Rcd, false)] {
            gpu.develop(&clip, &f, &Fixes { enabled: false, demosaic, ..Fixes::default() }, half);
            let mut worst = 0;
            for percent in [35, 47, 53, 61, 74, 88, 97, 100, 112, 137] {
                let (w, h) = (w * percent / 100, h * percent / 100);
                let img = gpu.render_image(&clip, &linear(&clip), w, h).unwrap();
                // Down the plain sky, where brightness only changes slowly.
                let x = w / 40;
                for c in 0..3 {
                    let column: Vec<i32> = (0..h / 3).map(|y| img[((y * w + x) * 4 + c) as usize] as i32).collect();
                    worst = column.windows(2).map(|v| (v[0] - v[1]).abs()).max().unwrap().max(worst);
                }
            }
            println!("dark row {dark_row}, {demosaic:?}, half {half}: steps up to {worst}");
            assert!(worst <= 2, "dark row {dark_row}, {demosaic:?}, half {half}: steps up to {worst}");
        }
    }
}
