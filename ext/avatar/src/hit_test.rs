//! `BoundingBoxAttachment` tap hit-testing (port of `hitPartAt` / `pointInPoly` in
//! `legacy/src/lib/avatar/engine/avatar-engine.ts`).
//!
//! Taps are mapped to Spine world space, tested against the `BB_*` bounding-box polygons,
//! and resolved in legacy priority order (`head, breast, weast, arm_l, arm_r, body`).
//! `BB_head`'s top edge is pushed outward along its side edges to cover hair ribbons and
//! hats, and a `head`-bone-relative box catches taps that still miss every polygon.

use std::collections::HashMap;

use glam::Vec2;
use rusty_spine::Skeleton;

use crate::controllers::SkeletonBones;
use crate::controllers::camera::screen_to_world;
use crate::types::{CameraView, HitZone};

/// Fraction of the side edges by which `BB_head`'s top edge is extended outward.
pub const HEAD_EXTENSION: f32 = 0.25;
/// Head-bone fallback half-width (world units at skeleton scale 1).
pub const HEAD_FALLBACK_HALF_WIDTH: f32 = 380.0;
/// Head-bone fallback reach below the bone.
pub const HEAD_FALLBACK_BELOW: f32 = 130.0;
/// Head-bone fallback reach above the bone.
pub const HEAD_FALLBACK_ABOVE: f32 = 680.0;
/// Bone used by the fallback.
pub const HEAD_BONE: &str = "head";

/// Even-odd ray-cast point-in-polygon test over interleaved `[x, y, …]` vertices.
#[must_use]
pub fn point_in_polygon(px: f32, py: f32, verts: &[f32]) -> bool {
    let n = verts.len() / 2;
    if n < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = n - 1;
    for i in 0..n {
        let (xi, yi) = (verts[2 * i], verts[2 * i + 1]);
        let (xj, yj) = (verts[2 * j], verts[2 * j + 1]);
        if (yi > py) != (yj > py) && px < (xj - xi) * (py - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Pushes the first edge (vertices 0–1, the top edge of the rig's `BB_head`) outward by
/// [`HEAD_EXTENSION`] of the adjoining side edges (`v0 += (v0 - v3)·k`, `v1 += (v1 - v2)·k`).
///
/// No-op for polygons with fewer than four vertices.
pub fn extend_head_polygon(verts: &mut [f32]) {
    if verts.len() < 8 {
        return;
    }
    verts[0] += (verts[0] - verts[6]) * HEAD_EXTENSION;
    verts[1] += (verts[1] - verts[7]) * HEAD_EXTENSION;
    verts[2] += (verts[2] - verts[4]) * HEAD_EXTENSION;
    verts[3] += (verts[3] - verts[5]) * HEAD_EXTENSION;
}

/// Bone-relative head box: `|dx| < 380·s`, `-130·s <= dy <= 680·s` with `s = |scaleY|`.
#[must_use]
pub fn head_bone_fallback(world: Vec2, head: Vec2, skeleton_scale_y: f32) -> bool {
    let s = if skeleton_scale_y == 0.0 || !skeleton_scale_y.is_finite() {
        1.0
    } else {
        skeleton_scale_y.abs()
    };
    let dx = (world.x - head.x).abs();
    let dy = world.y - head.y;
    dx < HEAD_FALLBACK_HALF_WIDTH * s
        && dy >= -HEAD_FALLBACK_BELOW * s
        && dy <= HEAD_FALLBACK_ABOVE * s
}

/// Hit geometry source (a posed Spine skeleton).
pub trait HitGeometry: SkeletonBones {
    /// Writes the world vertices of slot `slot_name`'s bounding-box attachment into `out`;
    /// `false` when the slot is missing or holds no bounding box.
    fn bounding_box_world_vertices(&self, slot_name: &str, out: &mut Vec<f32>) -> bool;
    /// Skeleton root Y scale.
    fn skeleton_scale_y(&self) -> f32;
}

impl HitGeometry for Skeleton {
    fn bounding_box_world_vertices(&self, slot_name: &str, out: &mut Vec<f32>) -> bool {
        let Some(slot) = self.find_slot(slot_name) else {
            return false;
        };
        let Some(bbox) = slot.attachment().and_then(|a| a.as_bounding_box()) else {
            return false;
        };
        let count = bbox.world_vertices_length();
        let Ok(len) = usize::try_from(count) else {
            return false;
        };
        if len == 0 {
            return false;
        }
        out.clear();
        out.resize(len, 0.0);
        // SAFETY: `bbox` is the attachment currently bound to `slot` (the slot it was read
        // from), and `out` holds exactly `world_vertices_length` floats written with stride 2.
        #[expect(
            unsafe_code,
            reason = "rusty_spine exposes world vertices only as unsafe"
        )]
        unsafe {
            bbox.compute_world_vertices(&slot, 0, count, out, 0, 2);
        }
        true
    }

    fn skeleton_scale_y(&self) -> f32 {
        self.scale_y()
    }
}

/// Legacy slot-name fallbacks: exact, lowercase, uppercase, then `_L`/`_R` → `_l`/`_r`.
fn slot_name_variants(slot: &str) -> [String; 3] {
    [
        slot.to_ascii_lowercase(),
        slot.to_ascii_uppercase(),
        slot.replacen("_L", "_l", 1).replacen("_R", "_r", 1),
    ]
}

/// Reusable hit tester (keeps a scratch vertex buffer across taps).
#[derive(Debug, Clone, Default)]
pub struct HitTester {
    verts: Vec<f32>,
}

impl HitTester {
    /// Creates a tester.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn slot_vertices<G: HitGeometry + ?Sized>(&mut self, geometry: &G, slot: &str) -> bool {
        if geometry.bounding_box_world_vertices(slot, &mut self.verts) {
            return true;
        }
        slot_name_variants(slot)
            .iter()
            .any(|name| geometry.bounding_box_world_vertices(name, &mut self.verts))
    }

    /// Zone under a world-space point (legacy `hitPartAt` after `screenToWorld`).
    ///
    /// `hit_part_names` is `projectConfig.hitPartNames` (slot → part); `None` uses the
    /// default `BB_*` slots. Parts outside [`HitZone`] are ignored.
    pub fn zone_at_world<G: HitGeometry + ?Sized>(
        &mut self,
        geometry: &G,
        world: Vec2,
        hit_part_names: Option<&HashMap<String, String>>,
    ) -> Option<HitZone> {
        let mut hits = [false; HitZone::PRIORITY.len()];
        let mut test = |this: &mut Self, slot: &str, zone: HitZone| {
            if !this.slot_vertices(geometry, slot) {
                return;
            }
            if slot == "BB_head" {
                extend_head_polygon(&mut this.verts);
            }
            if this.verts.len() >= 6 && point_in_polygon(world.x, world.y, &this.verts) {
                hits[zone.priority_index()] = true;
            }
        };
        match hit_part_names {
            Some(map) => {
                for (slot, part) in map {
                    if let Some(zone) = HitZone::from_part_name(part) {
                        test(self, slot, zone);
                    }
                }
            }
            None => {
                for zone in HitZone::PRIORITY {
                    test(self, zone.default_slot(), zone);
                }
            }
        }
        if let Some(zone) = HitZone::PRIORITY
            .into_iter()
            .find(|z| hits[z.priority_index()])
        {
            return Some(zone);
        }
        let head = geometry.bone_world(HEAD_BONE)?;
        head_bone_fallback(world, head, geometry.skeleton_scale_y()).then_some(HitZone::Head)
    }

    /// Zone under a CSS-pixel tap, mapping through `view` (Y-down → Y-up).
    pub fn zone_at_screen<G: HitGeometry + ?Sized>(
        &mut self,
        geometry: &G,
        view: &CameraView,
        css: Vec2,
        hit_part_names: Option<&HashMap<String, String>>,
    ) -> Option<HitZone> {
        self.zone_at_world(geometry, screen_to_world(view, css), hit_part_names)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Axis-aligned rect as a 4-vertex polygon, top edge first (TL, TR, BR, BL) like the
    /// rig's `BB_head`.
    fn rect(x0: f32, y0: f32, x1: f32, y1: f32) -> Vec<f32> {
        vec![x0, y1, x1, y1, x1, y0, x0, y0]
    }

    #[derive(Default)]
    struct FakeGeometry {
        boxes: HashMap<String, Vec<f32>>,
        head: Option<Vec2>,
        scale_y: f32,
    }

    impl FakeGeometry {
        fn with(boxes: &[(&str, Vec<f32>)]) -> Self {
            Self {
                boxes: boxes
                    .iter()
                    .map(|(n, v)| ((*n).to_owned(), v.clone()))
                    .collect(),
                head: None,
                scale_y: 1.0,
            }
        }
    }

    impl SkeletonBones for FakeGeometry {
        fn bone_world(&self, name: &str) -> Option<Vec2> {
            (name == HEAD_BONE).then_some(self.head).flatten()
        }

        fn offset_bone(&mut self, _: &str, _: f32, _: f32) -> bool {
            false
        }

        fn rotate_bone(&mut self, _: &str, _: f32) -> bool {
            false
        }
    }

    impl HitGeometry for FakeGeometry {
        fn bounding_box_world_vertices(&self, slot_name: &str, out: &mut Vec<f32>) -> bool {
            match self.boxes.get(slot_name) {
                Some(v) => {
                    out.clear();
                    out.extend_from_slice(v);
                    true
                }
                None => false,
            }
        }

        fn skeleton_scale_y(&self) -> f32 {
            self.scale_y
        }
    }

    #[test]
    fn point_in_polygon_square_inside_outside() {
        let sq = rect(0.0, 0.0, 10.0, 10.0);
        assert!(point_in_polygon(5.0, 5.0, &sq));
        assert!(!point_in_polygon(15.0, 5.0, &sq));
        assert!(!point_in_polygon(5.0, -1.0, &sq));
    }

    #[test]
    fn point_in_polygon_handles_concave_shapes() {
        // U shape: the notch (5, 8) is outside.
        let u = vec![
            0.0, 0.0, 10.0, 0.0, 10.0, 10.0, 7.0, 10.0, 7.0, 3.0, 3.0, 3.0, 3.0, 10.0, 0.0, 10.0,
        ];
        assert!(point_in_polygon(1.0, 8.0, &u));
        assert!(!point_in_polygon(5.0, 8.0, &u));
        assert!(point_in_polygon(5.0, 1.0, &u));
    }

    #[test]
    fn point_in_polygon_rejects_degenerate_input() {
        assert!(!point_in_polygon(0.0, 0.0, &[0.0, 0.0, 1.0, 1.0]));
    }

    #[test]
    fn head_extension_pushes_top_edge_outward() {
        let mut v = rect(0.0, 0.0, 10.0, 100.0);
        extend_head_polygon(&mut v);
        // Top edge (y = 100) moves up by 25% of the 100-unit side edges.
        assert_eq!(&v[..4], &[0.0, 125.0, 10.0, 125.0]);
        assert_eq!(&v[4..], &[10.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn head_extension_ignores_triangles() {
        let mut tri = vec![0.0, 0.0, 1.0, 0.0, 0.0, 1.0];
        let before = tri.clone();
        extend_head_polygon(&mut tri);
        assert_eq!(tri, before);
    }

    #[test]
    fn extended_head_catches_tap_above_its_polygon() {
        let geo = FakeGeometry::with(&[("BB_head", rect(0.0, 0.0, 10.0, 100.0))]);
        let mut tester = HitTester::new();
        assert_eq!(
            tester.zone_at_world(&geo, Vec2::new(5.0, 120.0), None),
            Some(HitZone::Head)
        );
        assert_eq!(
            tester.zone_at_world(&geo, Vec2::new(5.0, 130.0), None),
            None
        );
    }

    #[test]
    fn overlapping_zones_resolve_in_priority_order() {
        let geo = FakeGeometry::with(&[
            ("BB_body", rect(0.0, 0.0, 100.0, 100.0)),
            ("BB_arm_L", rect(0.0, 0.0, 50.0, 50.0)),
            ("BB_breast", rect(0.0, 0.0, 20.0, 20.0)),
        ]);
        let mut tester = HitTester::new();
        assert_eq!(
            tester.zone_at_world(&geo, Vec2::new(10.0, 10.0), None),
            Some(HitZone::Breast)
        );
        assert_eq!(
            tester.zone_at_world(&geo, Vec2::new(40.0, 40.0), None),
            Some(HitZone::ArmL)
        );
        assert_eq!(
            tester.zone_at_world(&geo, Vec2::new(80.0, 80.0), None),
            Some(HitZone::Body)
        );
    }

    #[test]
    fn slot_name_case_fallbacks_are_tried() {
        let geo = FakeGeometry::with(&[
            ("bb_weast", rect(0.0, 0.0, 10.0, 10.0)),
            ("BB_arm_r", rect(20.0, 0.0, 30.0, 10.0)),
        ]);
        let mut tester = HitTester::new();
        assert_eq!(
            tester.zone_at_world(&geo, Vec2::new(5.0, 5.0), None),
            Some(HitZone::Weast)
        );
        assert_eq!(
            tester.zone_at_world(&geo, Vec2::new(25.0, 5.0), None),
            Some(HitZone::ArmR)
        );
    }

    #[test]
    fn custom_hit_part_names_remap_slots() {
        let geo = FakeGeometry::with(&[("BB_custom", rect(0.0, 0.0, 10.0, 10.0))]);
        let names: HashMap<String, String> = [
            ("BB_custom".to_owned(), "breast".to_owned()),
            ("BB_x".to_owned(), "tail".to_owned()),
        ]
        .into_iter()
        .collect();
        let mut tester = HitTester::new();
        assert_eq!(
            tester.zone_at_world(&geo, Vec2::new(5.0, 5.0), Some(&names)),
            Some(HitZone::Breast)
        );
    }

    #[test]
    fn head_bone_fallback_box_scales_with_skeleton() {
        let head = Vec2::new(0.0, 1000.0);
        assert!(head_bone_fallback(Vec2::new(379.0, 1000.0), head, 1.0));
        assert!(!head_bone_fallback(Vec2::new(381.0, 1000.0), head, 1.0));
        assert!(head_bone_fallback(Vec2::new(0.0, 870.0), head, 1.0));
        assert!(!head_bone_fallback(Vec2::new(0.0, 860.0), head, 1.0));
        assert!(head_bone_fallback(Vec2::new(0.0, 2300.0), head, -2.0));
        assert!(
            head_bone_fallback(Vec2::new(0.0, 1500.0), head, 0.0),
            "zero scale treated as 1"
        );
    }

    #[test]
    fn misses_fall_back_to_head_bone_box() {
        let mut geo = FakeGeometry::with(&[("BB_body", rect(0.0, 0.0, 10.0, 10.0))]);
        geo.head = Some(Vec2::new(500.0, 500.0));
        let mut tester = HitTester::new();
        assert_eq!(
            tester.zone_at_world(&geo, Vec2::new(500.0, 900.0), None),
            Some(HitZone::Head)
        );
        assert_eq!(
            tester.zone_at_world(&geo, Vec2::new(2000.0, 2000.0), None),
            None
        );
    }

    #[test]
    fn screen_taps_map_through_y_up_view() {
        let geo = FakeGeometry::with(&[("BB_body", rect(0.0, 0.0, 100.0, 100.0))]);
        let view = CameraView {
            left: 0.0,
            bottom: 0.0,
            world_w: 200.0,
            world_h: 200.0,
            css_w: 200.0,
            css_h: 200.0,
        };
        let mut tester = HitTester::new();
        // CSS (50, 150) → world (50, 50): bottom-left quadrant.
        assert_eq!(
            tester.zone_at_screen(&geo, &view, Vec2::new(50.0, 150.0), None),
            Some(HitZone::Body)
        );
        assert_eq!(
            tester.zone_at_screen(&geo, &view, Vec2::new(50.0, 50.0), None),
            None
        );
    }
}
