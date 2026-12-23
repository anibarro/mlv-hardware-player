//! Thumbnails and clip details for the Finder add-ons in `mac/`, which are
//! written in Objective-C. `mac/mlv.h` declares the same functions.

use mlvplay::mlv::Mlv;
use mlvplay::player::Clip;
use mlvplay::thumbnail::{self, Thumbnail};
use std::ffi::{CStr, OsStr, c_char};
use std::fs::File;
use std::os::unix::ffi::OsStrExt;
use std::panic::catch_unwind;
use std::path::Path;

/// Cameras start a new file just before this size on most cards.
const LARGEST_PART: u64 = 1 << 32;

/// What isn't known is 0 or empty.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Details {
    pub width: u32,
    pub height: u32,
    pub iso: u32,
    pub channels: u32,
    pub sample_rate: u32,
    pub fps: f64,
    pub seconds: f64,
    pub focal_length: f64,
    pub f_number: f64,
    pub exposure: f64,
    pub camera: [u8; 64],
    pub lens: [u8; 64],
    /// "2026-12-21 10:30:00", in the camera's time.
    pub date: [u8; 32],
}

/// macOS lets the add-ons read only the file they are asked about, so the other
/// parts of a split recording are left out.
fn open(path: &Path) -> Result<(Mlv, u64), String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let size = file.metadata().map_err(|e| e.to_string())?.len();
    Ok((Mlv::from_sources(path.into(), vec![Box::new(file)])?, size))
}

/// Text as C wants it, cut between characters if it is too long.
fn text<const N: usize>(s: &str) -> [u8; N] {
    let s = s.trim();
    let end = (0..N).rev().find(|&i| s.is_char_boundary(i)).unwrap_or(0).min(s.len());
    let mut out = [0; N];
    out[..end].copy_from_slice(&s.as_bytes()[..end]);
    out
}

fn details(path: &Path) -> Result<Details, String> {
    let (m, size) = open(path)?;
    // The first part of a split recording would show too short a length.
    let split = (LARGEST_PART / 100 * 95..=LARGEST_PART).contains(&size);
    Ok(Details {
        width: m.width,
        height: m.height,
        iso: m.meta.iso,
        channels: m.audio.map_or(0, |a| a.channels.into()),
        sample_rate: m.audio.map_or(0, |a| a.rate),
        fps: m.fps,
        seconds: if split { 0.0 } else { m.duration_slots() as f64 / m.fps },
        focal_length: m.meta.focal_length.into(),
        f_number: f64::from(m.meta.aperture) / 100.0,
        exposure: m.meta.shutter_us as f64 / 1e6,
        camera: text(&m.meta.camera_name),
        lens: text(&m.meta.lens),
        date: text(&m.meta.date),
    })
}

fn picture(path: &Path, max: u32) -> Result<Thumbnail, String> {
    let clip = Clip::from_mlv(open(path)?.0)?;
    thumbnail::render(&clip, thumbnail::best_frame(&clip), max)
}

/// # Safety
/// `path` is a C string.
unsafe fn run<T>(path: *const c_char, work: impl FnOnce(&Path) -> Result<T, String>) -> Option<T> {
    // SAFETY: promised by the caller.
    let path = Path::new(OsStr::from_bytes(unsafe { CStr::from_ptr(path) }.to_bytes()));
    // A panic must not reach the caller.
    catch_unwind(std::panic::AssertUnwindSafe(|| work(path))).ok()?.ok()
}

/// # Safety
/// `path` is a C string, and `out` has room for the details.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mlv_details(path: *const c_char, out: *mut Details) -> bool {
    // SAFETY: promised by the caller.
    unsafe {
        let Some(d) = run(path, details) else { return false };
        out.write(d);
    }
    true
}

/// A picture of the clip, at most `max` pixels on a side, as rows of RGBA.
/// Null if there is none. Goes back with `mlv_free_picture`.
///
/// # Safety
/// `path` is a C string, and `width` and `height` can be written to.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mlv_picture(path: *const c_char, max: u32, width: *mut u32, height: *mut u32) -> *mut u8 {
    // SAFETY: promised by the caller.
    unsafe {
        let Some(t) = run(path, |p| picture(p, max)) else { return std::ptr::null_mut() };
        width.write(t.width);
        height.write(t.height);
        Box::into_raw(t.rgba.into_boxed_slice()).cast()
    }
}

/// # Safety
/// The picture came from `mlv_picture` with this size, and isn't used again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mlv_free_picture(rgba: *mut u8, width: u32, height: u32) {
    let len = width as usize * height as usize * 4;
    // SAFETY: promised by the caller.
    drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(rgba, len)) });
}

#[cfg(test)]
mod tests {
    use super::*;
    use mlvplay::synth;
    use std::ffi::CString;

    #[test]
    fn long_text_is_cut_between_characters() {
        assert_eq!(text::<4>(" ab "), *b"ab\0\0");
        assert_eq!(text::<4>("abéd"), *b"ab\0\0");
        assert_eq!(text::<4>("abcdef"), *b"abc\0");
    }

    #[test]
    fn clips_give_a_picture_and_details() {
        let path = std::env::temp_dir().join(format!("mlv-finder-{}.MLV", std::process::id()));
        synth::write(&synth::Spec::default(), &path).unwrap();
        let name = CString::new(path.as_os_str().as_bytes()).unwrap();
        let mut d = std::mem::MaybeUninit::uninit();
        let (mut w, mut h) = (0, 0);
        // SAFETY: valid pointers, and the picture is freed once.
        unsafe {
            assert!(mlv_details(name.as_ptr(), d.as_mut_ptr()));
            let d = d.assume_init();
            assert!(d.width > 0 && d.seconds > 0.0 && d.camera[0] != 0);
            let p = mlv_picture(name.as_ptr(), 256, &mut w, &mut h);
            assert!(!p.is_null() && w.max(h) == 256);
            mlv_free_picture(p, w, h);
            std::fs::remove_file(&path).unwrap();
            assert!(mlv_picture(name.as_ptr(), 256, &mut w, &mut h).is_null());
        }
    }
}
