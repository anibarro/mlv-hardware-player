//! Everything the viewer can adjust.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Auto {
    Off,
    /// On when the clip needs it.
    Auto,
    On,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Demosaic {
    Bilinear,
    /// Malvar-He-Cutler 5x5 linear filters.
    Malvar,
    /// Ratio Corrected Demosaicing.
    Rcd,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Curve {
    Standard,
    Rec709,
    Log,
    Linear,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Fixes {
    /// Master switch for everything below except demosaicing.
    pub enabled: bool,
    pub focus_pixels: bool,
    pub bad_pixels: bool,
    pub stripes: Auto,
    pub dual_iso: Auto,
    pub pattern_noise: bool,
    /// Median size over 2x2 cells: 0 (off), 2, 3 or 5.
    pub chroma_smooth: u32,
    pub dark_frame: bool,
    pub demosaic: Demosaic,
}

impl Default for Fixes {
    fn default() -> Self {
        Fixes {
            enabled: true,
            focus_pixels: true,
            bad_pixels: true,
            stripes: Auto::Auto,
            dual_iso: Auto::Auto,
            pattern_noise: false,
            chroma_smooth: 0,
            dark_frame: true,
            demosaic: Demosaic::Rcd,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Look {
    pub kelvin: f32,
    pub tint: f32,
    /// Stops.
    pub exposure: f32,
    pub contrast: f32,
    pub saturation: f32,
    pub sharpen: f32,
    pub rebuild_highlights: bool,
    pub curve: Curve,
    pub use_lut: bool,
}

impl Default for Look {
    fn default() -> Self {
        Look {
            kelvin: 5500.0,
            tint: 0.0,
            exposure: 0.0,
            contrast: 0.0,
            saturation: 1.0,
            sharpen: 0.0,
            rebuild_highlights: true,
            curve: Curve::Standard,
            use_lut: true,
        }
    }
}
