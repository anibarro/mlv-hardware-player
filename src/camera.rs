//! Per-camera colour data.

use crate::cameras_table::CAMERAS;

/// DNG-style calibration: `cm*` map XYZ to camera RGB, `fm*` map white-balanced
/// camera RGB to XYZ (D50). 1 = illuminant A, 2 = D65.
pub struct Camera {
    pub model: u32,
    pub name: &'static str,
    pub cm1: [f64; 9],
    pub cm2: [f64; 9],
    pub fm1: [f64; 9],
    pub fm2: [f64; 9],
}

impl Camera {
    /// Falls back to the 5D Mark III matrices for unlisted bodies, as MLVApp does.
    pub fn find(model: u32) -> &'static Camera {
        CAMERAS.iter().find(|c| c.model == model).unwrap_or(&CAMERAS[CAMERAS.len() - 1])
    }

    pub fn is_known(&self) -> bool {
        self.model != 0
    }
}
