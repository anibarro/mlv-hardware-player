//! Magic Lantern MLV playback: container parsing, raw decoding, sensor defect
//! analysis and a wgpu compute pipeline that develops the raw frames.

pub mod analysis;
pub mod app;
pub mod audio;
pub mod camera;
mod cameras_table;
pub mod color;
pub mod decode;
pub mod focus;
pub mod gpu;
pub mod lj92;
pub mod lut;
pub mod mlv;
pub mod player;
pub mod settings;
pub mod synth;
