//! Y-up camera framing, player pan/zoom, character placement, scene cover bounds, and
//! facial effect overlays (ports of `legacy/src/lib/avatar/engine/camera.ts`, `effects.ts`,
//! and the pan/zoom/`placeCharacter`/`screenToWorld` parts of `avatar-engine.ts`).

use glam::Vec2;
use rusty_spine::{Physics, Skeleton};

use super::{AnimationTracks, EntryParams, RandomSource, exp_smoothing, pick_anim, weighted};
use crate::types::{
    CamParams, CameraView, IntensityProfile, PostureCameraCatalog, ProjectConfig, SkinEntry,
};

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
/// Pan limit as a fraction of the visible world span.
pub const PLAYER_PAN_LIMIT: f32 = 0.35;
/// Time constant easing the displayed pan/zoom toward the player's target (seconds).
pub const PLAYER_CAMERA_TAU: f32 = 0.08;
/// Default posture key.
pub const POSTURE_SITTING: &str = "posture_sitting";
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

/// Postures an outfit ships rigs for, in index order (legacy `outfitPostures`).
#[must_use]
pub fn outfit_postures(outfit_id: &str, skins: &[SkinEntry]) -> Vec<&'static str> {
    let base = outfit_of(outfit_id);
    let mut out = Vec::new();
    for skin in skins {
        if !skin.has_spine
            || skin.skel.as_deref().is_none_or(str::is_empty)
            || !skin.id.starts_with(base)
        {
            continue;
        }
        if let Some(posture) = posture_of_skin_id(&skin.id)
            && !out.contains(&posture)
        {
            out.push(posture);
        }
    }
    out
}

/// The outfit can switch between sitting and standing (legacy `postureSwitchable`).
#[must_use]
pub fn posture_switchable(postures: &[&str]) -> bool {
    postures.len() > 1
}

/// Effective posture: the stored choice if the outfit has it, else standing, else the
/// outfit's first posture (legacy `postureKey`).
#[must_use]
pub fn resolve_posture_key(stored: Option<&str>, available: &[&'static str]) -> &'static str {
    let want = match stored {
        Some(POSTURE_SITTING) => POSTURE_SITTING,
        _ => POSTURE_STANDING,
    };
    if available.is_empty() || available.contains(&want) {
        return want;
    }
    if available.contains(&POSTURE_STANDING) {
        POSTURE_STANDING
    } else {
        available[0]
    }
}

/// Posture toggle should offer "reset to standing" (legacy `shouldResetPosture`).
#[must_use]
pub fn should_reset_posture(posture_key: &str) -> bool {
    posture_key != POSTURE_STANDING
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
            world_h *= 1.53;
        } else if posture_key == POSTURE_SITTING {
            world_h *= 1.45;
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

/// Inverse of [`screen_to_world`].
#[must_use]
pub fn world_to_screen(view: &CameraView, world: Vec2) -> Vec2 {
    let ww = if view.world_w == 0.0 {
        1.0
    } else {
        view.world_w
    };
    let wh = if view.world_h == 0.0 {
        1.0
    } else {
        view.world_h
    };
    Vec2::new(
        (world.x - view.left) / ww * view.css_w.max(1.0),
        view.css_h - (world.y - view.bottom) / wh * view.css_h.max(1.0),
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

fn clamp_pan(value: f32, span: f32) -> f32 {
    let lim = span * PLAYER_PAN_LIMIT;
    let v = if value.is_finite() { value } else { 0.0 };
    v.clamp(-lim.abs(), lim.abs())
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

    /// Drags the character by CSS pixels; returns the clamped target pan (legacy `panBy`).
    ///
    /// Screen Y grows downward and world Y upward, so the sprite follows the pointer.
    pub fn pan_by(&mut self, view: &CameraView, drag_px: Vec2) -> Vec2 {
        if view.world_w == 0.0 || view.css_w == 0.0 || view.css_h == 0.0 {
            return self.pan;
        }
        let world_per_px = Vec2::new(view.world_w / view.css_w, view.world_h / view.css_h);
        self.pan.x = clamp_pan(self.pan.x + drag_px.x * world_per_px.x, view.world_w);
        self.pan.y = clamp_pan(self.pan.y - drag_px.y * world_per_px.y, view.world_h);
        self.pan
    }

    /// Re-clamps the pan after a viewport change (legacy `clampCharPan`).
    pub fn clamp_to_view(&mut self, view: &CameraView) {
        if view.world_w == 0.0 {
            return;
        }
        self.pan.x = clamp_pan(self.pan.x, view.world_w);
        self.pan.y = clamp_pan(self.pan.y, view.world_h);
    }

    /// Adds `delta` to the zoom within `1.0..=2.5`; returns the new target (legacy `zoomBy`).
    pub fn zoom_by(&mut self, delta: f32) -> f32 {
        let z = if self.zoom > 0.0 { self.zoom } else { 1.0 };
        self.zoom = (z + delta).clamp(PLAYER_ZOOM_MIN, PLAYER_ZOOM_MAX);
        self.zoom
    }

    /// Resets zoom to 1 and pan to 0 (legacy `zoomReset`).
    pub fn zoom_reset(&mut self) -> f32 {
        self.zoom = 1.0;
        self.pan = Vec2::ZERO;
        1.0
    }

    /// Eases the displayed pan/zoom toward the targets.
    pub fn update(&mut self, dt: f32) {
        let k = exp_smoothing(dt, PLAYER_CAMERA_TAU);
        self.shown_pan += (self.pan - self.shown_pan) * k;
        self.shown_zoom += (self.zoom - self.shown_zoom) * k;
    }

    /// Jumps the displayed values to the targets.
    pub fn snap(&mut self) {
        self.shown_pan = self.pan;
        self.shown_zoom = self.zoom;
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
// coverFor
// ---------------------------------------------------------------------------

/// Axis-aligned world bounds of the largest visible attachment (legacy `coverFor`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CoverRect {
    /// Left.
    pub x0: f32,
    /// Right.
    pub x1: f32,
    /// Bottom.
    pub y0: f32,
    /// Top.
    pub y1: f32,
    /// Width.
    pub w: f32,
    /// Height.
    pub h: f32,
}

impl CoverRect {
    fn from_bounds(x0: f32, x1: f32, y0: f32, y1: f32) -> Option<Self> {
        (x1 > x0 && y1 > y0).then_some(Self {
            x0,
            x1,
            y0,
            y1,
            w: x1 - x0,
            h: y1 - y0,
        })
    }

    fn area(&self) -> f32 {
        self.w * self.h
    }
}

/// Bounds of interleaved `[x, y, …]` world vertices; `None` when degenerate, shorter than
/// a triangle, or containing non-finite values.
#[must_use]
pub fn vertex_bounds(verts: &[f32]) -> Option<CoverRect> {
    if verts.len() < 6 {
        return None;
    }
    let (mut x0, mut x1, mut y0, mut y1) = (1e9_f32, -1e9_f32, 1e9_f32, -1e9_f32);
    let (pairs, _) = verts.as_chunks::<2>();
    for &[x, y] in pairs {
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        x0 = x0.min(x);
        x1 = x1.max(x);
        y0 = y0.min(y);
        y1 = y1.max(y);
    }
    CoverRect::from_bounds(x0, x1, y0, y1)
}

/// Bounds of a `width × height` region quad under a bone's world matrix (legacy fallback
/// for regions whose computed vertices degenerate).
#[must_use]
pub fn region_corner_bounds(width: f32, height: f32, matrix: [f32; 6]) -> Option<CoverRect> {
    let [a, b, c, d, wx, wy] = matrix;
    if width == 0.0 || height == 0.0 || !a.is_finite() {
        return None;
    }
    let (hw, hh) = (width / 2.0, height / 2.0);
    let (mut x0, mut x1, mut y0, mut y1) = (1e9_f32, -1e9_f32, 1e9_f32, -1e9_f32);
    for (cx, cy) in [(-hw, -hh), (hw, -hh), (hw, hh), (-hw, hh)] {
        let px = cx * a + cy * b + wx;
        let py = cx * c + cy * d + wy;
        x0 = x0.min(px);
        x1 = x1.max(px);
        y0 = y0.min(py);
        y1 = y1.max(py);
    }
    CoverRect::from_bounds(x0, x1, y0, y1)
}

/// Keeps the larger-area rect.
#[must_use]
pub fn larger_cover(best: Option<CoverRect>, candidate: CoverRect) -> CoverRect {
    match best {
        Some(b) if b.area() >= candidate.area() => b,
        _ => candidate,
    }
}

/// Largest visible region/mesh attachment bounds of a scene skeleton in its setup world
/// transform. Callers cache the result per loaded scene (legacy `_coverDone`).
pub fn cover_for(skeleton: &mut Skeleton) -> Option<CoverRect> {
    skeleton.update_world_transform(Physics::None);
    let mut best: Option<CoverRect> = None;
    let mut verts: Vec<f32> = Vec::new();
    for slot in skeleton.slots() {
        if !slot.bone().active() {
            continue;
        }
        let Some(attachment) = slot.attachment() else {
            continue;
        };
        let rect = if let Some(region) = attachment.as_region() {
            verts.clear();
            verts.resize(8, 0.0);
            // SAFETY: `region` is the attachment currently bound to `slot`, which is the
            // slot it was resolved from, and `verts` holds the 8 floats it writes.
            #[expect(
                unsafe_code,
                reason = "rusty_spine exposes world vertices only as unsafe"
            )]
            unsafe {
                region.compute_world_vertices(&slot, &mut verts, 0, 2);
            }
            vertex_bounds(&verts).or_else(|| {
                let bone = slot.bone();
                region_corner_bounds(
                    region.width(),
                    region.height(),
                    [
                        bone.a(),
                        bone.b(),
                        bone.c(),
                        bone.d(),
                        bone.world_x(),
                        bone.world_y(),
                    ],
                )
            })
        } else if let Some(mesh) = attachment.as_mesh() {
            let Ok(len) = usize::try_from(mesh.world_vertices_length()) else {
                continue;
            };
            if len < 6 {
                continue;
            }
            verts.clear();
            verts.resize(len, 0.0);
            // SAFETY: `mesh` is the attachment bound to `slot`; `verts` is sized to
            // `world_vertices_length`, the exact float count written with stride 2.
            #[expect(
                unsafe_code,
                reason = "rusty_spine exposes world vertices only as unsafe"
            )]
            unsafe {
                mesh.compute_world_vertices(
                    &slot,
                    0,
                    mesh.world_vertices_length(),
                    &mut verts,
                    0,
                    2,
                );
            }
            vertex_bounds(&verts)
        } else {
            None
        };
        if let Some(rect) = rect {
            best = Some(larger_cover(best, rect));
        }
    }
    best
}

// ---------------------------------------------------------------------------
// effects.ts
// ---------------------------------------------------------------------------

/// Primary effect overlay track.
pub const FX_TRACK: usize = 5;
/// Extra effect overlay tracks.
pub const FX_EXTRA_TRACKS: [usize; 3] = [7, 15, 16];
/// Crossfade for effect changes.
pub const FX_MIX: f32 = 0.28;
/// Fallback "blush off" clip.
pub const FX_OFF_FALLBACK: &str = "facial_add_blush_000_off";

/// Slot is always hidden (`nose_hi`, `cheek_line`) or hidden while effects are off.
#[must_use]
pub fn is_fx_slot_hidden(slot_name: &str, keep_on: bool) -> bool {
    if slot_name.contains("nose_hi") || slot_name.contains("cheek_line") {
        return true;
    }
    !keep_on
        && [
            "face_cheek",
            "face_pale",
            "face_tear",
            "face_sweat",
            "mouth_drool",
        ]
        .iter()
        .any(|p| slot_name.contains(p))
}

/// Clears attachments of effect slots that should be hidden (legacy `hideFxSlots`, run
/// before world transforms each frame).
pub fn hide_fx_slots(skeleton: &mut Skeleton, keep_on: bool) {
    for mut slot in skeleton.slots_mut() {
        if is_fx_slot_hidden(slot.data().name(), keep_on) {
            // SAFETY: clearing to `None` attaches nothing, so no foreign attachment can be
            // bound to this slot.
            #[expect(
                unsafe_code,
                reason = "rusty_spine exposes Slot::set_attachment as unsafe"
            )]
            unsafe {
                slot.set_attachment(None);
            }
        }
    }
}

/// Emotion inputs for [`EffectsController::sync_fx`].
#[derive(Debug, Clone, Copy)]
pub struct FxContext<'a> {
    /// Current emotion id.
    pub emotion: &'a str,
    /// Current tension band.
    pub band: &'a str,
    /// Active intensity tables.
    pub intensity: Option<&'a IntensityProfile>,
    /// Project configuration (`fxOnAnimNames` / `fxOffAnimNames`).
    pub project: Option<&'a ProjectConfig>,
}

/// Facial effect overlay state (legacy `EffectsController`).
#[derive(Debug, Clone, Default)]
pub struct EffectsController {
    fx_on: bool,
    fx_key: String,
    memo_key: String,
    memo_names: Option<Vec<String>>,
}

impl EffectsController {
    /// Creates a controller with effects off.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Resets state (legacy `reset`).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Effect overlays are currently on.
    #[must_use]
    pub fn fx_on(&self) -> bool {
        self.fx_on
    }

    /// Effect names for `emotion|band`, rolled once and memoized (legacy `effectNames`).
    pub fn effect_names(
        &mut self,
        emotion: &str,
        band: &str,
        intensity: Option<&IntensityProfile>,
        rng: &mut impl RandomSource,
    ) -> &[String] {
        let key = format!("{emotion}|{band}");
        if self.memo_names.is_none() || self.memo_key != key {
            let sets = intensity.map_or(&[][..], |i| i.effect_sets.as_slice());
            let live: Vec<_> = sets
                .iter()
                .filter(|s| !s.names.is_empty() && s.weight.is_none_or(|w| w > 0.0))
                .collect();
            let names = weighted(&live, |s| s.weight.filter(|w| *w > 0.0).unwrap_or(1.0), rng)
                .map_or_else(Vec::new, |s| s.names.clone());
            self.memo_key = key;
            self.memo_names = Some(names);
        }
        self.memo_names.as_deref().unwrap_or(&[])
    }

    /// Applies effect overlays for the current emotion (legacy `syncFx`).
    ///
    /// No-op when the effect set is unchanged unless `immediate`.
    pub fn sync_fx<T: AnimationTracks + ?Sized>(
        &mut self,
        immediate: bool,
        tracks: &mut T,
        ctx: &FxContext<'_>,
        rng: &mut impl RandomSource,
    ) {
        let pc = ctx.project;
        let names = self
            .effect_names(ctx.emotion, ctx.band, ctx.intensity, rng)
            .to_vec();
        let mut sorted: Vec<&str> = names.iter().map(String::as_str).collect();
        sorted.sort_unstable();
        let key = sorted.join(",");
        if key == self.fx_key && !immediate {
            return;
        }
        self.fx_key = key;

        let mix = if immediate { 0.0 } else { FX_MIX };
        let on_map = pc.map(|c| &c.fx_on_anim_names);
        let off_map = pc.map(|c| &c.fx_off_anim_names);

        if names.is_empty() {
            self.fx_on = false;
            let off_name = off_map.and_then(|m| m.get("blush001")).map(String::as_str);
            let clip = pick_anim(tracks, off_name)
                .or_else(|| pick_anim(tracks, Some(FX_OFF_FALLBACK)))
                .map(std::borrow::Cow::into_owned);
            match clip {
                Some(clip) => {
                    tracks.set_animation(FX_TRACK, &clip, false, EntryParams::mix(mix));
                }
                None => tracks.set_empty_animation(FX_TRACK, mix),
            }
            for track in FX_EXTRA_TRACKS {
                tracks.set_empty_animation(track, mix);
            }
            return;
        }

        self.fx_on = true;
        let resolve = |tracks: &T, name: &str| {
            let mapped = on_map
                .and_then(|m| m.get(name))
                .map_or(name, String::as_str);
            pick_anim(tracks, Some(mapped)).map(std::borrow::Cow::into_owned)
        };
        match resolve(tracks, &names[0]) {
            Some(clip) => {
                tracks.set_animation(FX_TRACK, &clip, true, EntryParams::mix(mix));
            }
            None => tracks.set_empty_animation(FX_TRACK, mix),
        }
        for (i, track) in FX_EXTRA_TRACKS.into_iter().enumerate() {
            match names.get(i + 1).and_then(|n| resolve(tracks, n)) {
                Some(clip) => {
                    tracks.set_animation(track, &clip, true, EntryParams::mix(mix));
                }
                None => tracks.set_empty_animation(track, mix),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::controllers::test_support::{FakeTracks, SeqRandom, TrackOp};
    use crate::types::{EffectSet, PostureCamAsmr, PostureCamBase, PostureCamEntry};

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
            (p.world_h - REF_H * 1.45).abs() < 0.1,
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
            (p.world_h - REF_H * 1.53).abs() < 0.1,
            "world_h {}",
            p.world_h
        );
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
    fn screen_world_round_trip_is_y_up() {
        let v = view(-500.0, -1000.0, 1000.0, 2000.0, 500.0, 1000.0);
        let bottom_left = screen_to_world(&v, Vec2::new(0.0, 1000.0));
        assert_eq!(bottom_left, Vec2::new(-500.0, -1000.0));
        let top = screen_to_world(&v, Vec2::new(250.0, 0.0));
        assert_eq!(top, Vec2::new(0.0, 1000.0));
        let back = world_to_screen(&v, Vec2::new(123.0, -456.0));
        let again = screen_to_world(&v, back);
        assert!((again - Vec2::new(123.0, -456.0)).length() < 1e-3);
    }

    // ---- pan-posture.test.ts ----

    fn skins() -> Vec<SkinEntry> {
        let skin = |id: &str| SkinEntry {
            id: id.into(),
            has_spine: true,
            skel: Some("skel".into()),
            ..SkinEntry::default()
        };
        vec![
            skin("crf_skn_002_0001_01"),
            skin("crf_skn_002_0001_99"),
            skin("crf_skn_002_0002_01"),
        ]
    }

    #[test]
    fn outfit_postures_detects_available_postures() {
        let dual = outfit_postures("crf_skn_002_0001", &skins());
        assert_eq!(dual.len(), 2);
        assert!(dual.contains(&POSTURE_STANDING) && dual.contains(&POSTURE_SITTING));
        assert_eq!(
            outfit_postures("crf_skn_002_0002", &skins()),
            vec![POSTURE_SITTING]
        );
    }

    #[test]
    fn posture_switchable_requires_two_postures() {
        assert!(posture_switchable(&outfit_postures(
            "crf_skn_002_0001_99",
            &skins()
        )));
        assert!(!posture_switchable(&outfit_postures(
            "crf_skn_002_0002_01",
            &skins()
        )));
    }

    #[test]
    fn posture_key_falls_back_when_outfit_lacks_stored_posture() {
        let single = outfit_postures("crf_skn_002_0002_01", &skins());
        assert_eq!(
            resolve_posture_key(Some(POSTURE_STANDING), &single),
            POSTURE_SITTING
        );
        let dual = outfit_postures("crf_skn_002_0001_99", &skins());
        assert_eq!(
            resolve_posture_key(Some(POSTURE_SITTING), &dual),
            POSTURE_SITTING
        );
        assert_eq!(resolve_posture_key(None, &dual), POSTURE_STANDING);
    }

    #[test]
    fn should_reset_posture_only_when_not_standing() {
        let dual = outfit_postures("crf_skn_002_0001_99", &skins());
        assert!(!should_reset_posture(resolve_posture_key(
            Some(POSTURE_STANDING),
            &dual
        )));
        assert!(should_reset_posture(resolve_posture_key(
            Some(POSTURE_SITTING),
            &dual
        )));
    }

    #[test]
    fn outfit_of_strips_posture_suffix_and_defaults() {
        assert_eq!(outfit_of("crf_skn_002_0001_99"), "crf_skn_002_0001");
        assert_eq!(outfit_of(""), DEFAULT_OUTFIT);
        assert_eq!(outfit_of("custom_outfit"), "custom_outfit");
        assert_eq!(posture_of_skin_id("x_01"), Some(POSTURE_SITTING));
        assert_eq!(posture_of_skin_id("x_02"), None);
    }

    #[test]
    fn pan_by_moves_with_pointer_and_clamps_to_limit() {
        let mut cam = PlayerCamera::new();
        assert_eq!(cam.pan(), Vec2::ZERO);
        let v = view(-500.0, -1000.0, 1000.0, 2000.0, 500.0, 1000.0);
        let pan = cam.pan_by(&v, Vec2::new(50.0, -30.0));
        assert!(pan.x > 0.0 && pan.y > 0.0, "pan {pan}");
        let clamped = cam.pan_by(&v, Vec2::new(99_999.0, 99_999.0));
        assert!(clamped.x <= 1000.0 * PLAYER_PAN_LIMIT);
        assert!(clamped.y.abs() <= 2000.0 * PLAYER_PAN_LIMIT);
        cam.zoom_reset();
        assert_eq!(cam.pan(), Vec2::ZERO);
        assert_eq!(cam.zoom(), 1.0);
    }

    #[test]
    fn pan_by_ignores_degenerate_view() {
        let mut cam = PlayerCamera::new();
        let v = view(0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
        assert_eq!(cam.pan_by(&v, Vec2::new(10.0, 10.0)), Vec2::ZERO);
    }

    #[test]
    fn zoom_by_clamps_to_player_range() {
        let mut cam = PlayerCamera::new();
        assert_eq!(cam.zoom_by(PLAYER_ZOOM_STEP), 1.25);
        assert_eq!(cam.zoom_by(10.0), PLAYER_ZOOM_MAX);
        assert_eq!(cam.zoom_by(-10.0), PLAYER_ZOOM_MIN);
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
        let mut cam = PlayerCamera::new();
        cam.zoom_by(1.0);
        cam.snap();
        assert_eq!(cam.shown_zoom(), 2.0);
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

    // ---- coverFor geometry ----

    #[test]
    fn vertex_bounds_rejects_degenerate_and_non_finite() {
        assert!(vertex_bounds(&[0.0, 0.0, 1.0, 1.0]).is_none());
        assert!(vertex_bounds(&[0.0, 0.0, 1.0, 0.0, 2.0, 0.0]).is_none());
        assert!(vertex_bounds(&[0.0, 0.0, f32::NAN, 1.0, 2.0, 2.0]).is_none());
        let r = vertex_bounds(&[0.0, 0.0, 4.0, 0.0, 4.0, 2.0]).unwrap();
        assert_eq!((r.w, r.h), (4.0, 2.0));
    }

    #[test]
    fn region_corner_bounds_applies_bone_matrix() {
        let r = region_corner_bounds(4.0, 2.0, [1.0, 0.0, 0.0, 1.0, 10.0, 20.0]).unwrap();
        assert_eq!((r.x0, r.x1, r.y0, r.y1), (8.0, 12.0, 19.0, 21.0));
        assert!(region_corner_bounds(0.0, 2.0, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]).is_none());
    }

    #[test]
    fn larger_cover_keeps_biggest_area() {
        let small = vertex_bounds(&[0.0, 0.0, 1.0, 0.0, 1.0, 1.0]).unwrap();
        let big = vertex_bounds(&[0.0, 0.0, 5.0, 0.0, 5.0, 5.0]).unwrap();
        assert_eq!(larger_cover(Some(big), small), big);
        assert_eq!(larger_cover(Some(small), big), big);
        assert_eq!(larger_cover(None, small), small);
    }

    // ---- effects.ts ----

    #[test]
    fn fx_slot_rules_match_legacy_patterns() {
        assert!(is_fx_slot_hidden("face_nose_hi", true));
        assert!(is_fx_slot_hidden("cheek_line_L", true));
        assert!(is_fx_slot_hidden("face_tear_L", false));
        assert!(!is_fx_slot_hidden("face_tear_L", true));
        assert!(!is_fx_slot_hidden("arm_L", false));
    }

    fn intensity_with(sets: Vec<EffectSet>) -> IntensityProfile {
        IntensityProfile {
            effect_sets: sets,
            ..IntensityProfile::default()
        }
    }

    #[test]
    fn effect_names_are_memoized_per_emotion_band() {
        let ip = intensity_with(vec![
            EffectSet {
                weight: Some(1.0),
                names: vec!["tear001".into()],
            },
            EffectSet {
                weight: Some(1.0),
                names: vec!["blush001".into()],
            },
        ]);
        let mut fx = EffectsController::new();
        let first = fx
            .effect_names("sad", "low", Some(&ip), &mut SeqRandom::constant(0.1))
            .to_vec();
        let again = fx
            .effect_names("sad", "low", Some(&ip), &mut SeqRandom::constant(0.9))
            .to_vec();
        assert_eq!(first, again);
        let other = fx
            .effect_names("sad", "high", Some(&ip), &mut SeqRandom::constant(0.9))
            .to_vec();
        assert_eq!(other, vec!["blush001".to_owned()]);
    }

    #[test]
    fn sync_fx_without_effects_plays_off_clip_and_clears_extras() {
        let mut tracks = FakeTracks::with_animations(&[FX_OFF_FALLBACK]);
        let mut fx = EffectsController::new();
        let ctx = FxContext {
            emotion: "neutral",
            band: "low",
            intensity: None,
            project: None,
        };
        fx.sync_fx(true, &mut tracks, &ctx, &mut SeqRandom::constant(0.5));
        assert!(!fx.fx_on());
        assert_eq!(
            tracks.ops,
            vec![
                TrackOp::Set {
                    track: FX_TRACK,
                    name: FX_OFF_FALLBACK.into(),
                    looping: false,
                    params: EntryParams::mix(0.0),
                },
                TrackOp::SetEmpty { track: 7, mix: 0.0 },
                TrackOp::SetEmpty {
                    track: 15,
                    mix: 0.0
                },
                TrackOp::SetEmpty {
                    track: 16,
                    mix: 0.0
                },
            ]
        );
    }

    #[test]
    fn sync_fx_maps_effect_names_and_skips_unchanged_sets() {
        let ip = intensity_with(vec![EffectSet {
            weight: None,
            names: vec!["tear001".into(), "blush001".into()],
        }]);
        let mut pc = ProjectConfig::default();
        pc.fx_on_anim_names
            .insert("tear001".into(), "facial_add_tear_001_on".into());
        let mut tracks = FakeTracks::with_animations(&["facial_add_tear_001_on", "blush001"]);
        let mut fx = EffectsController::new();
        let mut rng = SeqRandom::constant(0.5);
        let ctx = FxContext {
            emotion: "sad",
            band: "low",
            intensity: Some(&ip),
            project: Some(&pc),
        };
        fx.sync_fx(false, &mut tracks, &ctx, &mut rng);
        assert!(fx.fx_on());
        assert_eq!(
            tracks.ops[..2],
            [
                TrackOp::Set {
                    track: FX_TRACK,
                    name: "facial_add_tear_001_on".into(),
                    looping: true,
                    params: EntryParams::mix(FX_MIX),
                },
                TrackOp::Set {
                    track: 7,
                    name: "blush001".into(),
                    looping: true,
                    params: EntryParams::mix(FX_MIX),
                },
            ]
        );
        assert_eq!(tracks.ops.len(), 4);
        tracks.ops.clear();
        fx.sync_fx(false, &mut tracks, &ctx, &mut rng);
        assert_eq!(
            tracks.ops,
            Vec::new(),
            "unchanged effect set must not requeue"
        );
    }
}
