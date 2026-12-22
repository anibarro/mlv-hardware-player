//! Magic Lantern MLV playback: container parsing, raw decoding, sensor defect
//! analysis and a wgpu compute pipeline that develops the raw frames.

pub mod analysis;
#[cfg(feature = "player")]
pub mod app;
#[cfg(feature = "player")]
pub mod audio;
pub mod camera;
mod cameras_table;
pub mod color;
pub mod decode;
pub mod focus;
#[cfg(feature = "player")]
pub mod gpu;
#[cfg(all(windows, feature = "player"))]
pub mod install;
pub mod lj92;
pub mod lut;
pub mod mlv;
pub mod player;
pub mod settings;
#[cfg(feature = "player")]
pub mod stream;
pub mod synth;
pub mod thumbnail;
pub mod yuv;

/// COM class of the thumbnail maker in `explorer/`.
pub const EXPLORER_CLASS: u128 = 0x6e1d3b52_8a0c_4f3e_9b57_2c4d61f0a9e7;
