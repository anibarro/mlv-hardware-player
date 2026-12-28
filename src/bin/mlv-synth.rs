//! Writes a synthetic MLV clip.

use mlvplay::synth::{Spec, write};

const HELP: &str = "usage: mlv-synth OUT.MLV [option=value ...]
  size=1736x976  raw=1808x1190  pan=64,100  camera=80000331  bits=10|12|14
  lossless=1  frames=48  fps=23976/1000  audio=1  focus=1  stripes=0  hot=40
  noise=3  dual_iso=1 (ratio)  sampling=3,3  split=0 (frames per file)
  range=12952 (levels above black)  white_error=1 (header against real)
  single_iso=0 (frames before dual ISO starts)  late_start=0  sun=0  dark_row=0";

fn pair<T: std::str::FromStr>(v: &str, sep: char) -> Option<(T, T)> {
    let (a, b) = v.split_once(sep)?;
    Some((a.parse().ok()?, b.parse().ok()?))
}

fn set(s: &mut Spec, key: &str, v: &str) -> Option<()> {
    match key {
        "size" => (s.width, s.height) = pair(v, 'x')?,
        "raw" => (s.raw_width, s.raw_height) = pair(v, 'x')?,
        "pan" => s.pan = pair(v, ',')?,
        "camera" => s.camera = u32::from_str_radix(v, 16).ok()?,
        "bits" => s.bits = v.parse().ok()?,
        "lossless" => s.lossless = v == "1",
        "frames" => s.frames = v.parse().ok()?,
        "fps" => s.fps = pair(v, '/')?,
        "audio" => s.audio = v == "1",
        "focus" => s.focus_pixels = v == "1",
        "stripes" => s.stripes = v == "1",
        "hot" => s.hot_pixels = v.parse().ok()?,
        "noise" => s.noise = v.parse().ok()?,
        "dual_iso" => s.dual_iso = v.parse().ok()?,
        "dark_row" => s.dark_row = v.parse().ok()?,
        "single_iso" => s.single_iso = v.parse().ok()?,
        "sun" => s.sun = v == "1",
        "late_start" => s.late_start = v == "1",
        "sampling" => s.sampling = pair(v, ',')?,
        "split" => s.split = v.parse().ok()?,
        "range" => s.range = v.parse().ok()?,
        "white_error" => s.white_error = v.parse().ok()?,
        _ => return None,
    }
    Some(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut spec = Spec::default();
    let ok = args.first().is_some_and(|a| !a.starts_with('-'))
        && args[1..].iter().all(|a| a.split_once('=').and_then(|(k, v)| set(&mut spec, k, v)).is_some());
    if !ok {
        eprintln!("{HELP}");
        std::process::exit(2);
    }
    if let Err(e) = write(&spec, args[0].as_ref()) {
        eprintln!("{}: {e}", args[0]);
        std::process::exit(1);
    }
}
