//! Sound output. The picture follows the system clock and the sound follows
//! the picture: the callback jumps when it has drifted audibly.

use crate::player::Clock;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::sync::{Arc, Mutex};

pub struct Track {
    pub pcm: Vec<i16>,
    pub channels: usize,
    pub rate: f64,
}

struct Shared {
    track: Option<Arc<Track>>,
    clock: Clock,
    volume: f32,
    /// Next source frame to play.
    pos: f64,
}

pub struct Audio {
    shared: Arc<Mutex<Shared>>,
    _stream: cpal::Stream,
}

const MAX_DRIFT_SECONDS: f64 = 0.06;

impl Audio {
    pub fn new() -> Result<Audio, String> {
        let device = cpal::default_host().default_output_device().ok_or("no sound output device")?;
        let config = device.default_output_config().map_err(|e| e.to_string())?;
        let shared = Arc::new(Mutex::new(Shared { track: None, clock: Clock::new(24.0), volume: 1.0, pos: 0.0 }));
        let s = shared.clone();
        let (ch, rate) = (config.channels() as usize, config.sample_rate() as f64);
        // Shared-mode mixers accept f32 everywhere we run.
        let stream = device
            .build_output_stream(
                config.config(),
                move |out: &mut [f32], _: &_| fill(&mut s.lock().unwrap(), out, ch, rate),
                |e| log::warn!("sound: {e}"),
                None,
            )
            .map_err(|e| e.to_string())?;
        stream.play().map_err(|e| e.to_string())?;
        Ok(Audio { shared, _stream: stream })
    }

    pub fn set_track(&self, track: Option<Arc<Track>>) {
        self.shared.lock().unwrap().track = track;
    }

    pub fn sync(&self, clock: Clock, volume: f32) {
        let mut s = self.shared.lock().unwrap();
        s.clock = clock;
        s.volume = volume;
    }
}

fn fill(s: &mut Shared, out: &mut [f32], channels: usize, rate: f64) {
    out.fill(0.0);
    let Some(t) = s.track.clone() else { return };
    if !s.clock.playing() || s.volume <= 0.0 {
        return;
    }
    let target = s.clock.seconds() * t.rate;
    if (target - s.pos).abs() > MAX_DRIFT_SECONDS * t.rate * s.clock.speed.max(1.0) {
        s.pos = target;
    }
    let step = t.rate * s.clock.speed / rate;
    let n = t.pcm.len() / t.channels;
    for o in out.chunks_mut(channels) {
        let i = s.pos.max(0.0) as usize;
        if i + 1 < n {
            let f = (s.pos - i as f64) as f32;
            for (c, o) in o.iter_mut().take(channels.min(2)).enumerate() {
                let c = c.min(t.channels - 1);
                let (a, b) = (t.pcm[i * t.channels + c] as f32, t.pcm[(i + 1) * t.channels + c] as f32);
                *o = (a + (b - a) * f) / 32768.0 * s.volume;
            }
        }
        s.pos += step;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_the_clock_and_resamples() {
        let pcm: Vec<i16> = (0..48000).flat_map(|i| [(i / 2) as i16, -(i as i32 / 2) as i16]).collect();
        let mut clock = Clock::new(25.0);
        clock.seek(12.5); // half a second in
        clock.set_playing(true);
        let track = Arc::new(Track { pcm, channels: 2, rate: 48000.0 });
        let mut s = Shared { track: Some(track), clock, volume: 1.0, pos: 0.0 };
        let mut out = vec![0f32; 200];
        fill(&mut s, &mut out, 2, 96000.0);
        assert!((out[0] * 32768.0 - 12000.0).abs() < 200.0, "{}", out[0] * 32768.0);
        assert!((out[0] + out[1]).abs() < 1e-3);
        // Twice the output rate: half a source frame per output frame.
        assert!(((out[198] - out[0]) * 32768.0 - 99.0 * 0.25).abs() < 2.0);
    }
}
