//! Avatar stage crate: dual Spine 4.2 rigs, premultiplied texture upload, `.crf` store,
//! procedural controllers, bounding-box hit-testing, and the multi-pass Spine + rim renderer.

/// Registered component name ("ryza.avatarStage").
pub const AVATAR_STAGE_NAME: &str = "ryza.avatarStage";

/// Home stage id, re-exported for the stage loader.
pub use shared::HOME_STAGE;

pub mod controllers;
pub mod crfstore;
pub mod hit_test;
pub mod renderer;
pub mod spine_rig;
pub mod types;

pub use crfstore::{
    CrfError, CrfManifestEntry, CrfRecord, CrfStore, CrfValidation, MAX_CRF_BYTES, MAX_CRF_ENTRIES,
    parse_crf_archive, png_size, safe_name, skeleton_version_ok, validate_crf,
};
pub use hit_test::{HitGeometry, HitTester};
pub use renderer::rim::{RIM_TEXTURE_FORMAT, RimPass, RimUniforms, rim_color_rgb, rim_target_size};
pub use renderer::spine_pass::{
    BatchError, MeshInput, RigLayer, SpineBatch, SpineBatcher, SpineBlendMode, SpinePass,
    SpineVertex, view_projection, view_projection_for,
};
pub use renderer::texture::{
    ATLAS_TEXTURE_FORMAT, AtlasTextureSlot, AtlasTextureUploader, CpuTexture, TextureError,
    apply_max_dim, atlas_bind_group_layout, atlas_sampler, decode_png_premultiplied,
    decode_png_straight_rgba8, downsample_2x2_premultiplied, png_dimensions,
    premultiply_rgba_in_place,
};
pub use renderer::{
    AvatarRenderer, FrameParams, FrameReport, GpuContext, RendererConfig, RendererError,
    SCENE_BACKGROUND_RGB, SCENE_CLEAR_COLOR,
};
pub use spine_rig::{
    DualRigStage, RigTexturePage, SCENE_CHARA_ROOT_BONE, SCENE_MID_BONE, SpineRig, SpineRigError,
    VariantSwapResult,
};
pub use types::{GestureData, HitZone, MaxFps};

use nsh_core::prelude::*;

/// Empty registration until the stage component exists to register.
#[native_module("avatar")]
fn native(_registry: &mut Registry) {}

#[cfg(test)]
mod tests {
    #[test]
    fn stage_name_matches_spec() {
        assert_eq!(super::AVATAR_STAGE_NAME, "ryza.avatarStage");
    }
}
