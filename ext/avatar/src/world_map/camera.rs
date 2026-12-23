//! Camera projection math for the full-screen world map plate.
//!
//! Mirrors `src/views/world/camera.ts` and `world_map.wgsl` so the GPU quad and
//! screen-projected TSX pins share a single coordinate formula.

/// Aspect ratio of bundled `world_map/areas/area_0*.jpg` plates (`2048 / 1152`).
pub const MAP_ASPECT: f32 = 2048.0 / 1152.0;

/// Minimum allowed zoom factor (cover-fit plate fills the viewport).
pub const ZOOM_MIN: f32 = 1.0;

/// Maximum allowed zoom factor.
pub const ZOOM_MAX: f32 = 3.2;

/// World map camera state in CSS points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MapCamera {
    /// Horizontal pan offset from viewport center (CSS pt).
    pub pan_x: f32,
    /// Vertical pan offset from viewport center (CSS pt).
    pub pan_y: f32,
    /// Zoom factor (`ZOOM_MIN..=ZOOM_MAX`, or higher transiently during dive).
    pub zoom: f32,
}

impl Default for MapCamera {
    fn default() -> Self {
        Self {
            pan_x: 0.0,
            pan_y: 0.0,
            zoom: ZOOM_MIN,
        }
    }
}

/// Cover-fit plate dimensions `(layer_w, layer_h)` for viewport `(vw, vh)`.
/// Non-finite or non-positive inputs return `(0.0, 0.0)`.
#[must_use]
pub fn cover_size(vw: f32, vh: f32) -> (f32, f32) {
    if !vw.is_finite() || !vh.is_finite() || vw <= 0.0 || vh <= 0.0 {
        return (0.0, 0.0);
    }
    if vw / vh >= MAP_ASPECT {
        (vw, vw / MAP_ASPECT)
    } else {
        (vh * MAP_ASPECT, vh)
    }
}

/// Clamps `(pan_x, pan_y)` so the scaled plate never detaches from viewport edges.
#[must_use]
pub fn clamp_pan(pan_x: f32, pan_y: f32, zoom: f32, vw: f32, vh: f32) -> (f32, f32) {
    let (layer_w, layer_h) = cover_size(vw, vh);
    if layer_w <= 0.0 || layer_h <= 0.0 {
        return (0.0, 0.0);
    }
    let z = if zoom.is_finite() {
        zoom.max(ZOOM_MIN)
    } else {
        ZOOM_MIN
    };
    let max_x = ((layer_w * z - vw) * 0.5).max(0.0);
    let max_y = ((layer_h * z - vh) * 0.5).max(0.0);
    let px = if pan_x.is_finite() {
        pan_x.clamp(-max_x, max_x)
    } else {
        0.0
    };
    let py = if pan_y.is_finite() {
        pan_y.clamp(-max_y, max_y)
    } else {
        0.0
    };
    (px, py)
}

/// Projects normalized plate UV `(u, v)` into screen CSS coordinates `(x, y)`.
#[must_use]
pub fn uv_to_screen(u: f32, v: f32, camera: MapCamera, vw: f32, vh: f32) -> (f32, f32) {
    let (layer_w, layer_h) = cover_size(vw, vh);
    if layer_w <= 0.0 || layer_h <= 0.0 {
        return (0.0, 0.0);
    }
    let zoom = if camera.zoom.is_finite() {
        camera.zoom.max(ZOOM_MIN)
    } else {
        ZOOM_MIN
    };
    let screen_x = vw * 0.5 + camera.pan_x + (u - 0.5) * layer_w * zoom;
    let screen_y = vh * 0.5 + camera.pan_y + (v - 0.5) * layer_h * zoom;
    (screen_x, screen_y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cover_size_and_clamp_pan_handle_wide_narrow_and_zero_viewports() {
        let (lw, lh) = cover_size(1920.0, 800.0);
        assert!((lw - 1920.0).abs() < 1e-2);
        assert!((lh - 1080.0).abs() < 1e-2);
        assert_eq!(clamp_pan(500.0, 0.0, 1.0, 1920.0, 800.0).0, 0.0);
        assert!((clamp_pan(0.0, 500.0, 1.0, 1920.0, 800.0).1 - 140.0).abs() < 1e-2);

        let (nw, nh) = cover_size(390.0, 844.0);
        assert!((nh - 844.0).abs() < 1e-2);
        assert!((nw - 844.0 * MAP_ASPECT).abs() < 1e-2);
        assert_eq!(clamp_pan(0.0, -500.0, 1.0, 390.0, 844.0).1, 0.0);

        let (zw, zh) = cover_size(0.0, 0.0);
        assert_eq!((zw, zh), (0.0, 0.0));
        assert_eq!(
            clamp_pan(f32::NAN, f32::INFINITY, f32::NAN, 0.0, -1.0),
            (0.0, 0.0)
        );
    }

    #[test]
    fn uv_to_screen_center_maps_to_viewport_center_plus_pan() {
        let cam = MapCamera {
            pan_x: 20.0,
            pan_y: -10.0,
            zoom: 2.0,
        };
        let (x, y) = uv_to_screen(0.5, 0.5, cam, 800.0, 600.0);
        assert!((x - 420.0).abs() < 1e-3);
        assert!((y - 290.0).abs() < 1e-3);
    }
}
