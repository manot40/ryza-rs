//! Y-up camera framing, player pan/zoom, character placement, and rig bounds (ports of
//! `legacy/src/lib/avatar/engine/camera.ts` and the pan/zoom/`placeCharacter`/
//! `screenToWorld` parts of `avatar-engine.ts`).

use glam::Vec2;
use rusty_spine::{Physics, Skeleton, Slot};

use super::exp_smoothing;
use crate::types::{CamParams, CameraView, PostureCameraCatalog};

/// Reference camera zoom of the sitting framing.
pub const REF_ZOOM: f32 = 1.93;
/// Reference visible world height at [`REF_ZOOM`].
pub const REF_H: f32 = 1720.0;
/// Minimum player zoom.
pub const PLAYER_ZOOM_MIN: f32 = 1.0;
/// Maximum player zoom.
pub const PLAYER_ZOOM_MAX: f32 = 2.5;
/// Player zoom step for buttons/wheel notches.
pub const PLAYER_ZOOM_STEP: f32 = 0.25;
/// Pan always allowed either way, as a fraction of the visible world span.
pub const PLAYER_PAN_LIMIT: f32 = 0.35;
/// Time constant easing the displayed pan/zoom toward the player's target (seconds).
pub const PLAYER_CAMERA_TAU: f32 = 0.08;
/// Default posture key.
pub const POSTURE_SITTING: &str = "posture_sitting";
/// Cross-legged sitting posture key (`sitting_agura`).
pub const POSTURE_SITTING_AGURA: &str = "posture_sitting_agura";
/// Standing posture key.
pub const POSTURE_STANDING: &str = "posture_standing";

/// Default outfit id when none is configured.
pub const DEFAULT_OUTFIT: &str = "crf_skn_002_0001";

/// Posture encoded by a skin id suffix (`_99` standing, `_01` sitting).
#[must_use]
pub fn posture_of_skin_id(skin_id: &str) -> Option<&'static str> {
    if skin_id.ends_with("_99") {
        Some(POSTURE_STANDING)
    } else if skin_id.ends_with("_01") {
        Some(POSTURE_SITTING)
    } else {
        None
    }
}

/// Outfit id of a skin (posture suffix stripped; legacy `outfitOf`).
#[must_use]
pub fn outfit_of(skin_id: &str) -> &str {
    let id = if skin_id.is_empty() {
        DEFAULT_OUTFIT
    } else {
        skin_id
    };
    id.strip_suffix("_01")
        .or_else(|| id.strip_suffix("_99"))
        .unwrap_or(id)
}

/// Derives camera framing for a posture (legacy `getCamParams`).
///
/// Falls back to the `posture_sitting` entry, then to built-in defaults
/// (`zoom = REF_ZOOM`, `panY = 900`). ASMR close-ups raise the pan and skip the posture
/// height multipliers.
#[must_use]
pub fn get_cam_params(
    posture_key: &str,
    asmr: bool,
    catalog: Option<&PostureCameraCatalog>,
    css_w: f32,
    css_h: f32,
) -> CamParams {
    let pack = catalog.and_then(|c| c.get(posture_key).or_else(|| c.get(POSTURE_SITTING)));
    let base = pack.and_then(|p| p.base.as_ref());
    let (offset_x, offset_y, scale, base_zoom, mut pan_x, mut pan_y) = match base {
        Some(b) => (
            b.offset_x.unwrap_or(0.0),
            b.offset_y.unwrap_or(0.0),
            b.scale.filter(|s| *s != 0.0).unwrap_or(1.0),
            b.camera_zoom,
            b.camera_pan_x.unwrap_or(0.0),
            b.camera_pan_y.unwrap_or(0.0),
        ),
        None => (0.0, 0.0, 1.0, Some(REF_ZOOM), 0.0, 900.0),
    };
    let mut zoom = match base_zoom {
        Some(z) if z > 0.2 => z,
        _ => REF_ZOOM,
    };

    let asmr_pack = if asmr {
        pack.and_then(|p| p.asmr.as_ref())
    } else {
        None
    };
    if let Some(a) = asmr_pack {
        if let Some(az) = a.camera_zoom.filter(|z| *z > 0.2) {
            pan_y += (az / zoom - 1.0) * 280.0;
            zoom = az;
        }
        if let Some(px) = a.camera_pan_x {
            pan_x = px;
        }
    }

    let tight = zoom / REF_ZOOM;
    if tight > 1.05 {
        pan_y += (tight - 1.0) * 140.0;
    }
    let mut world_h = REF_H / tight.max(0.45);
    if asmr_pack.is_none() {
        if posture_key == POSTURE_STANDING {
            world_h *= 1.75;
        } else if posture_key == POSTURE_SITTING || posture_key == POSTURE_SITTING_AGURA {
            world_h *= 1.65;
        }
    }

    let aspect = if css_w > 0.0 && css_h > 0.0 {
        css_w / css_h
    } else {
        0.5
    };
    let world_w = world_h * aspect;

    CamParams {
        offset_x,
        offset_y,
        scale,
        zoom,
        pan_x,
        pan_y,
        world_w,
        world_h,
        left: pan_x - world_w / 2.0,
        bottom: pan_y - world_h / 2.0,
    }
}

/// Maps CSS pixels (Y-down) to Spine world units (Y-up) (legacy `screenToWorld`).
#[must_use]
pub fn screen_to_world(view: &CameraView, css: Vec2) -> Vec2 {
    Vec2::new(
        view.left + (css.x / view.css_w.max(1.0)) * view.world_w,
        view.bottom + ((view.css_h - css.y) / view.css_h.max(1.0)) * view.world_h,
    )
}

/// Player-controlled character pan (world units) and zoom, with eased display values.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayerCamera {
    pan: Vec2,
    zoom: f32,
    shown_pan: Vec2,
    shown_zoom: f32,
}

impl Default for PlayerCamera {
    fn default() -> Self {
        Self {
            pan: Vec2::ZERO,
            zoom: 1.0,
            shown_pan: Vec2::ZERO,
            shown_zoom: 1.0,
        }
    }
}

/// How far the character may be panned, in world units.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PanLimits {
    min: Vec2,
    max: Vec2,
}

impl PanLimits {
    /// Lets every edge of the unpanned `character` (at the target zoom) reach the middle of
    /// the view, and always at least [`PLAYER_PAN_LIMIT`] of the view.
    ///
    /// Legacy stopped at [`PLAYER_PAN_LIMIT`] whatever the zoom, which left most of a
    /// zoomed-in character out of reach.
    #[must_use]
    pub fn new(view: &CameraView, character: Option<Bounds>) -> Self {
        let span = Vec2::new(view.world_w, view.world_h);
        let middle = Vec2::new(view.left, view.bottom) + span / 2.0;
        let least = span * PLAYER_PAN_LIMIT;
        character.map_or(
            Self {
                min: -least,
                max: least,
            },
            |c| Self {
                min: (middle - c.max).min(-least),
                max: (middle - c.min).max(least),
            },
        )
    }
}

impl PlayerCamera {
    /// Centred, unzoomed camera.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Target zoom (legacy `playerZoom`).
    #[must_use]
    pub fn zoom(&self) -> f32 {
        self.zoom
    }

    /// Target pan in world units (legacy `charPan`).
    #[must_use]
    pub fn pan(&self) -> Vec2 {
        self.pan
    }

    /// Eased zoom used for placement.
    #[must_use]
    pub fn shown_zoom(&self) -> f32 {
        self.shown_zoom
    }

    /// Eased pan used for placement.
    #[must_use]
    pub fn shown_pan(&self) -> Vec2 {
        self.shown_pan
    }

    /// Drags the character by CSS pixels (legacy `panBy`); callers then [`Self::clamp_pan`].
    ///
    /// Screen Y grows downward and world Y upward, so the sprite follows the pointer.
    pub fn pan_by(&mut self, view: &CameraView, drag_px: Vec2) {
        if view.css_w > 0.0 && view.css_h > 0.0 && drag_px.is_finite() {
            self.pan.x += drag_px.x * view.world_w / view.css_w;
            self.pan.y -= drag_px.y * view.world_h / view.css_h;
        }
    }

    /// Keeps the pan within `limits` after a drag, zoom, or layout change (legacy
    /// `clampCharPan`).
    pub fn clamp_pan(&mut self, limits: &PanLimits) {
        self.pan = self.pan.clamp(limits.min, limits.max);
    }

    /// Adds `delta` to the zoom within `1.0..=2.5` (legacy `zoomBy`).
    pub fn zoom_by(&mut self, delta: f32) {
        self.zoom = (self.zoom + delta).clamp(PLAYER_ZOOM_MIN, PLAYER_ZOOM_MAX);
    }

    /// Resets zoom to 1 and pan to 0 (legacy `zoomReset`).
    pub fn zoom_reset(&mut self) {
        self.zoom = 1.0;
        self.pan = Vec2::ZERO;
    }

    /// Eases the displayed pan/zoom toward the targets.
    pub fn update(&mut self, dt: f32) {
        let k = exp_smoothing(dt, PLAYER_CAMERA_TAU);
        self.shown_pan += (self.pan - self.shown_pan) * k;
        self.shown_zoom += (self.zoom - self.shown_zoom) * k;
    }
}

/// Vertical head-centre target as a fraction of the view height.
#[must_use]
pub fn head_target_fraction(asmr: bool, posture_key: &str) -> f32 {
    if asmr {
        0.5
    } else if posture_key == POSTURE_STANDING {
        0.7
    } else {
        0.71
    }
}

/// Inputs to [`place_character`].
#[derive(Debug, Clone, Copy)]
pub struct PlacementInput<'a> {
    /// Posture camera framing.
    pub cam: &'a CamParams,
    /// Avatar anchor: camera offset plus scene `chara_root` (and `sofa_root` delta).
    pub anchor: Vec2,
    /// Seated on the scene midground (`sofa_root`): place at the anchor directly.
    pub seated_on_mid: bool,
    /// Live view.
    pub view: Option<&'a CameraView>,
    /// View the scene was authored against (`viewAuth`).
    pub view_auth: Option<&'a CameraView>,
    /// Head height in skeleton-local units, if measured.
    pub head_local: Option<f32>,
    /// Head-centre target fraction ([`head_target_fraction`]).
    pub head_target: f32,
    /// Player zoom (eased).
    pub zoom: f32,
    /// Player pan (eased).
    pub pan: Vec2,
}

/// Avatar skeleton root position and uniform scale.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    /// Skeleton X.
    pub x: f32,
    /// Skeleton Y.
    pub y: f32,
    /// Skeleton scale (X and Y).
    pub scale: f32,
}

impl Placement {
    /// At the origin, unscaled.
    pub const IDENTITY: Self = Self {
        x: 0.0,
        y: 0.0,
        scale: 1.0,
    };
}

/// Places the avatar skeleton (legacy `placeCharacter`).
#[must_use]
pub fn place_character(input: &PlacementInput<'_>) -> Placement {
    let PlacementInput {
        cam,
        anchor,
        seated_on_mid,
        view,
        view_auth,
        head_local,
        head_target,
        zoom,
        pan,
    } = *input;
    let k = match (view, view_auth) {
        (Some(v), Some(a)) if v.world_h != 0.0 && a.world_h != 0.0 => v.world_h / a.world_h,
        _ => 1.0,
    };
    let sc = cam.scale * k;
    let (sx, mut sy) = if seated_on_mid {
        (anchor.x, anchor.y)
    } else {
        match (view, view_auth) {
            (Some(v), Some(a)) => (
                v.left + (anchor.x - a.left) * k,
                v.bottom + (anchor.y - a.bottom) * k,
            ),
            _ => (anchor.x, anchor.y),
        }
    };
    if !seated_on_mid
        && let (Some(head), Some(v)) = (head_local, view)
        && v.world_h > 0.0
    {
        let frac = (sy + head * sc - v.bottom) / v.world_h;
        if (frac - head_target).abs() > 0.1 {
            sy += (head_target - frac) * v.world_h;
        }
    }

    let zoom = if zoom > 0.0 { zoom } else { 1.0 };
    let focal_y = match (head_local, view) {
        (Some(head), _) => sy + head * sc * 0.7,
        (None, Some(v)) => v.bottom + v.world_h * 0.6,
        (None, None) => sy,
    };
    Placement {
        x: sx + pan.x,
        y: focal_y + (sy - focal_y) * zoom + pan.y,
        scale: sc * zoom,
    }
}

// ---------------------------------------------------------------------------
// Rig bounds
// ---------------------------------------------------------------------------

/// Axis-aligned bounds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bounds {
    /// Bottom-left corner.
    pub min: Vec2,
    /// Top-right corner.
    pub max: Vec2,
}

impl Bounds {
    /// Bounds of `points`; `None` when empty in either axis or not finite.
    fn of(points: impl IntoIterator<Item = Vec2>) -> Option<Self> {
        let mut bounds = Self {
            min: Vec2::INFINITY,
            max: Vec2::NEG_INFINITY,
        };
        for point in points {
            if !point.is_finite() {
                return None;
            }
            bounds.min = bounds.min.min(point);
            bounds.max = bounds.max.max(point);
        }
        bounds.min.cmplt(bounds.max).all().then_some(bounds)
    }

    /// Width and height.
    #[must_use]
    pub fn size(&self) -> Vec2 {
        self.max - self.min
    }

    /// Skeleton-local bounds as drawn at `placement`.
    #[must_use]
    pub fn placed(&self, placement: &Placement) -> Self {
        let root = Vec2::new(placement.x, placement.y);
        Self {
            min: root + self.min * placement.scale,
            max: root + self.max * placement.scale,
        }
    }
}

/// Bounds of the region or mesh attached to `slot`.
fn attachment_bounds(slot: &Slot) -> Option<Bounds> {
    let attachment = slot.attachment()?;
    let mut verts = Vec::new();
    if let Some(region) = attachment.as_region() {
        verts.resize(8, 0.0);
        // SAFETY: `region` is the attachment currently bound to `slot`, and `verts` holds the
        // 8 floats it writes.
        #[expect(
            unsafe_code,
            reason = "rusty_spine exposes world vertices only as unsafe"
        )]
        unsafe {
            region.compute_world_vertices(slot, &mut verts, 0, 2);
        }
    } else if let Some(mesh) = attachment.as_mesh() {
        let len = mesh.world_vertices_length();
        verts.resize(usize::try_from(len).ok()?, 0.0);
        // SAFETY: `mesh` is the attachment bound to `slot`; `verts` is sized to
        // `world_vertices_length`, the exact float count written with stride 2.
        #[expect(
            unsafe_code,
            reason = "rusty_spine exposes world vertices only as unsafe"
        )]
        unsafe {
            mesh.compute_world_vertices(slot, 0, len, &mut verts, 0, 2);
        }
    }
    Bounds::of(verts.as_chunks().0.iter().copied().map(Vec2::from_array))
}

/// Bounds of every visible attachment in the skeleton's current pose.
fn visible_bounds(skeleton: &mut Skeleton) -> Vec<Bounds> {
    skeleton.update_world_transform(Physics::None);
    skeleton
        .slots()
        .filter(|slot| slot.bone().active())
        .filter_map(|slot| attachment_bounds(&slot))
        .collect()
}

/// The largest visible attachment of a scene, which backs the whole view (legacy
/// `coverFor`).
pub fn cover_for(skeleton: &mut Skeleton) -> Option<Bounds> {
    visible_bounds(skeleton).into_iter().max_by(|a, b| {
        a.size()
            .element_product()
            .total_cmp(&b.size().element_product())
    })
}

/// Bounds of the whole character, feet to hair.
pub fn character_bounds(skeleton: &mut Skeleton) -> Option<Bounds> {
    Bounds::of(
        visible_bounds(skeleton)
            .into_iter()
            .flat_map(|b| [b.min, b.max]),
    )
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::types::{PostureCamAsmr, PostureCamBase, PostureCamEntry};

    fn view(
        left: f32,
        bottom: f32,
        world_w: f32,
        world_h: f32,
        css_w: f32,
        css_h: f32,
    ) -> CameraView {
        CameraView {
            left,
            bottom,
            world_w,
            world_h,
            css_w,
            css_h,
        }
    }

    // ---- camera.test.ts ----

    #[test]
    fn cam_params_default_without_catalog() {
        let p = get_cam_params(POSTURE_SITTING, false, None, 1000.0, 2000.0);
        assert_eq!(p.zoom, REF_ZOOM);
        assert_eq!(p.pan_x, 0.0);
        assert_eq!(p.pan_y, 900.0);
        assert!(
            (p.world_h - REF_H * 1.65).abs() < 0.1,
            "world_h {}",
            p.world_h
        );
        assert!((p.world_w - p.world_h * 0.5).abs() < 0.1);
        assert!((p.left - (-p.world_w / 2.0)).abs() < 0.1);
        assert!((p.bottom - (900.0 - p.world_h / 2.0)).abs() < 0.1);
    }

    #[test]
    fn cam_params_standing_scales_world_height() {
        let p = get_cam_params(POSTURE_STANDING, false, None, 1000.0, 2000.0);
        assert!(
            (p.world_h - REF_H * 1.75).abs() < 0.1,
            "world_h {}",
            p.world_h
        );
    }

    #[test]
    fn cam_params_agura_uses_sitting_framing() {
        let sit = get_cam_params(POSTURE_SITTING, false, None, 1000.0, 2000.0);
        let agura = get_cam_params(POSTURE_SITTING_AGURA, false, None, 1000.0, 2000.0);
        assert_eq!(sit, agura);
    }

    #[test]
    fn cam_params_asmr_adjusts_zoom_and_pan() {
        let mut catalog: PostureCameraCatalog = HashMap::new();
        catalog.insert(
            POSTURE_SITTING.into(),
            PostureCamEntry {
                base: Some(PostureCamBase {
                    camera_zoom: Some(1.93),
                    camera_pan_x: Some(0.0),
                    camera_pan_y: Some(900.0),
                    ..PostureCamBase::default()
                }),
                asmr: Some(PostureCamAsmr {
                    camera_zoom: Some(3.5),
                    camera_pan_x: Some(50.0),
                }),
            },
        );
        let p = get_cam_params(POSTURE_SITTING, true, Some(&catalog), 1000.0, 2000.0);
        assert_eq!(p.zoom, 3.5);
        assert_eq!(p.pan_x, 50.0);
        assert!(p.pan_y > 900.0, "pan_y {}", p.pan_y);
        // ASMR skips the sitting 1.45 multiplier.
        assert!(
            (p.world_h - REF_H / (3.5 / REF_ZOOM)).abs() < 0.1,
            "world_h {}",
            p.world_h
        );
    }

    #[test]
    fn cam_params_unknown_posture_falls_back_to_sitting_entry() {
        let mut catalog: PostureCameraCatalog = HashMap::new();
        catalog.insert(
            POSTURE_SITTING.into(),
            PostureCamEntry {
                base: Some(PostureCamBase {
                    scale: Some(1.2),
                    camera_zoom: Some(1.93),
                    ..PostureCamBase::default()
                }),
                asmr: None,
            },
        );
        let p = get_cam_params("posture_kneeling", false, Some(&catalog), 0.0, 0.0);
        assert_eq!(p.scale, 1.2);
        assert_eq!(p.pan_y, 0.0, "present base with missing pan Y coerces to 0");
        assert!(
            (p.world_w - p.world_h * 0.5).abs() < 1e-3,
            "zero css size → 0.5 aspect"
        );
    }

    #[test]
    fn screen_to_world_is_y_up() {
        let v = view(-500.0, -1000.0, 1000.0, 2000.0, 500.0, 1000.0);
        let bottom_left = screen_to_world(&v, Vec2::new(0.0, 1000.0));
        assert_eq!(bottom_left, Vec2::new(-500.0, -1000.0));
        let top = screen_to_world(&v, Vec2::new(250.0, 0.0));
        assert_eq!(top, Vec2::new(0.0, 1000.0));
    }

    // ---- pan-posture.test.ts ----

    #[test]
    fn outfit_of_strips_posture_suffix_and_defaults() {
        assert_eq!(outfit_of("crf_skn_002_0001_99"), "crf_skn_002_0001");
        assert_eq!(outfit_of(""), DEFAULT_OUTFIT);
        assert_eq!(outfit_of("custom_outfit"), "custom_outfit");
        assert_eq!(posture_of_skin_id("x_01"), Some(POSTURE_SITTING));
        assert_eq!(posture_of_skin_id("x_02"), None);
    }

    fn bounds(min: [f32; 2], max: [f32; 2]) -> Bounds {
        Bounds {
            min: Vec2::from_array(min),
            max: Vec2::from_array(max),
        }
    }

    #[test]
    fn pan_by_follows_the_pointer_in_world_units() {
        let mut cam = PlayerCamera::new();
        let v = view(-500.0, -1000.0, 1000.0, 2000.0, 500.0, 1000.0);
        cam.pan_by(&v, Vec2::new(50.0, -30.0));
        assert_eq!(cam.pan(), Vec2::new(100.0, 60.0));
        cam.zoom_reset();
        assert_eq!(cam.pan(), Vec2::ZERO);
    }

    #[test]
    fn pan_by_ignores_degenerate_view() {
        let mut cam = PlayerCamera::new();
        let v = view(0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
        cam.pan_by(&v, Vec2::new(10.0, 10.0));
        assert_eq!(cam.pan(), Vec2::ZERO);
    }

    #[test]
    fn pan_limits_let_each_character_edge_reach_the_middle_of_the_view() {
        let v = view(-500.0, 0.0, 1000.0, 2000.0, 500.0, 1000.0);
        let mut cam = PlayerCamera::new();
        cam.pan = Vec2::splat(1e6);
        cam.clamp_pan(&PanLimits::new(
            &v,
            Some(bounds([-100.0, -3000.0], [800.0, 1800.0])),
        ));
        // Feet at -3000 rise to the middle (1000); the left edge is close, so the minimum wins.
        assert_eq!(cam.pan(), Vec2::new(350.0, 4000.0));
        cam.pan = Vec2::splat(-1e6);
        cam.clamp_pan(&PanLimits::new(
            &v,
            Some(bounds([-100.0, -3000.0], [800.0, 1800.0])),
        ));
        assert_eq!(cam.pan(), Vec2::new(-800.0, -800.0));
    }

    #[test]
    fn pan_limits_without_a_character_are_a_fraction_of_the_view() {
        let v = view(-500.0, 0.0, 1000.0, 2000.0, 500.0, 1000.0);
        let limits = PanLimits::new(&v, None);
        assert_eq!(limits.max, Vec2::new(350.0, 700.0));
        assert_eq!(limits.min, -limits.max);
    }

    #[test]
    fn zoom_by_clamps_to_player_range() {
        let mut cam = PlayerCamera::new();
        cam.zoom_by(PLAYER_ZOOM_STEP);
        assert_eq!(cam.zoom(), 1.25);
        cam.zoom_by(10.0);
        assert_eq!(cam.zoom(), PLAYER_ZOOM_MAX);
        cam.zoom_by(-10.0);
        assert_eq!(cam.zoom(), PLAYER_ZOOM_MIN);
    }

    #[test]
    fn displayed_camera_eases_identically_at_60_and_120_hz() {
        let run = |hz: f32, frames: usize| {
            let mut cam = PlayerCamera::new();
            cam.zoom_by(1.0);
            for _ in 0..frames {
                cam.update(1.0 / hz);
            }
            cam.shown_zoom()
        };
        assert!((run(60.0, 15) - run(120.0, 30)).abs() < 1e-4);
    }

    #[test]
    fn placement_scales_around_head_focal_point() {
        let cam = get_cam_params(POSTURE_SITTING, false, None, 500.0, 1000.0);
        let input = PlacementInput {
            cam: &cam,
            anchor: Vec2::new(10.0, 20.0),
            seated_on_mid: true,
            view: None,
            view_auth: None,
            head_local: Some(100.0),
            head_target: 0.71,
            zoom: 2.0,
            pan: Vec2::new(5.0, -5.0),
        };
        let placed = place_character(&input);
        let focal = 20.0 + 100.0 * 0.7;
        assert_eq!(placed.x, 15.0);
        assert!((placed.y - (focal + (20.0 - focal) * 2.0 - 5.0)).abs() < 1e-4);
        assert_eq!(placed.scale, 2.0);
    }

    #[test]
    fn placement_rescales_into_live_view_and_recentres_head() {
        let cam = get_cam_params(POSTURE_SITTING, false, None, 500.0, 1000.0);
        let auth = view(-100.0, 0.0, 200.0, 400.0, 500.0, 1000.0);
        let live = view(-200.0, 0.0, 400.0, 800.0, 500.0, 1000.0);
        let input = PlacementInput {
            cam: &cam,
            anchor: Vec2::new(0.0, 100.0),
            seated_on_mid: false,
            view: Some(&live),
            view_auth: Some(&auth),
            head_local: Some(0.0),
            head_target: 0.71,
            zoom: 1.0,
            pan: Vec2::ZERO,
        };
        let placed = place_character(&input);
        assert_eq!(placed.scale, 2.0);
        assert_eq!(placed.x, 0.0);
        // sy = 200 → frac 0.25, re-centred to 0.71 of 800.
        assert!((placed.y - 0.71 * 800.0).abs() < 1e-3, "y {}", placed.y);
    }

    // ---- Rig bounds ----

    #[test]
    fn bounds_reject_degenerate_and_non_finite_points() {
        let of = |points: &[[f32; 2]]| Bounds::of(points.iter().copied().map(Vec2::from_array));
        assert_eq!(of(&[]), None);
        assert_eq!(of(&[[0.0, 0.0], [1.0, 0.0], [2.0, 0.0]]), None);
        assert_eq!(of(&[[0.0, 0.0], [f32::NAN, 1.0], [2.0, 2.0]]), None);
        assert_eq!(
            of(&[[0.0, 0.0], [4.0, 0.0], [4.0, 2.0]]),
            Some(bounds([0.0, 0.0], [4.0, 2.0]))
        );
    }

    #[test]
    fn placed_bounds_scale_around_the_skeleton_root() {
        let placement = Placement {
            x: 10.0,
            y: 100.0,
            scale: 2.0,
        };
        assert_eq!(
            bounds([-1.0, -5.0], [1.0, 5.0]).placed(&placement),
            bounds([8.0, 90.0], [12.0, 110.0])
        );
    }
}
