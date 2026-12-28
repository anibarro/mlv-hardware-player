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
#[cfg(all(windows, feature = "setup"))]
pub mod install;
#[cfg(all(target_os = "linux", feature = "player"))]
pub mod linux;
pub mod lj92;
pub mod lut;
#[cfg(all(target_os = "macos", feature = "player"))]
mod mac;
pub mod mlv;
pub mod player;
pub mod settings;
pub mod synth;
pub mod thumbnail;
#[cfg(feature = "player")]
mod ui;

/// COM class of the thumbnail maker in `explorer/`.
pub const EXPLORER_CLASS: u128 = 0x6e1d3b52_8a0c_4f3e_9b57_2c4d61f0a9e7;
/// COM class that reads clip details, from the same library.
pub const DETAILS_CLASS: u128 = 0xb3f0c7a4_5d21_4e68_8c9a_71e2d84b6f35;
