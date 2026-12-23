//! Full-screen world map plate decoder, camera math, and `world_map.wgsl` shader.

use bytemuck::{Pod, Zeroable};

pub mod camera;
pub mod decode;
pub mod renderer;

pub use renderer::{MapCameraState, WORLD_MAP_NAME, WorldMapGpuRenderer, set_map_camera};

/// Standalone WGSL shader for the cover-fit world map plate, `FieldSpotlight`, and dive blackout.
pub const WORLD_MAP_WGSL: &str = include_str!("world_map.wgsl");

/// Clear color shown while an area plate is loading or missing (`#0d1016`).
pub const MAP_CLEAR_COLOR: wgpu::Color = wgpu::Color {
    r: 13.0 / 255.0,
    g: 16.0 / 255.0,
    b: 22.0 / 255.0,
    a: 1.0,
};

/// Uniform buffer uploaded each rendered frame to `world_map.wgsl`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Pod, Zeroable)]
pub struct MapUniforms {
    /// Viewport size `(vw, vh)` in CSS points.
    pub viewport: [f32; 2],
    /// Cover-fit plate dimensions `(layer_w, layer_h)` in CSS points.
    pub plate_size: [f32; 2],
    /// Camera `(pan_x, pan_y, zoom, blackout)`.
    pub camera: [f32; 4],
    /// Spotlight `(center_u, center_v, radius_uv, strength)`.
    pub spotlight: [f32; 4],
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn world_map_wgsl_validates_with_naga() {
        let module = naga::front::wgsl::parse_str(WORLD_MAP_WGSL).expect("parse world_map.wgsl");
        let mut validator = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        );
        validator
            .validate(&module)
            .expect("validate world_map.wgsl");
    }
}
