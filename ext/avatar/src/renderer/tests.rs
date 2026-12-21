//! Renderer tests: CPU batching, uniform layouts, matrix math, blend states, WGSL
//! validation (always), and headless GPU rendering (skipped when no adapter exists).

use std::mem::offset_of;

use glam::Vec4;
use rusty_spine::BlendMode;
use rusty_spine::draw::CombinedDrawBuffer;

use super::rim::{
    DEFAULT_RIM_DIRECTION_DEG, DEFAULT_RIM_GLOW_POWER, DEFAULT_RIM_GLOW_WIDTH, DEFAULT_RIM_OPACITY,
    RIM_BLEND, RIM_SHADER, RimUniforms, rim_color_rgb, rim_target_size,
};
use super::spine_pass::{
    BatchError, MeshInput, RigLayer, SPINE_SHADER, SpineBatcher, SpineBlendMode, SpineUniforms,
    SpineVertex, pack_unorm8x4, view_projection, view_projection_for,
};
use super::texture::{AtlasTextureSlot, AtlasTextureUploader, CpuTexture};
use super::*;
use crate::types::{CamParams, LightConfig};

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

const WHITE: [f32; 4] = [1.0, 1.0, 1.0, 1.0];
/// PMA dark tint with no darkening (`dark.rgb = 0`, `dark.a = 1`).
const NO_DARK: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

struct Quad {
    positions: [[f32; 2]; 4],
    uvs: [[f32; 2]; 4],
    colors: [[f32; 4]; 4],
    dark_colors: [[f32; 4]; 4],
    indices: [u16; 6],
}

impl Quad {
    /// Axis-aligned world quad `[x0, x1] × [y0, y1]` (Y-up) mapping the whole texture.
    fn new(x0: f32, y0: f32, x1: f32, y1: f32, light: [f32; 4], dark: [f32; 4]) -> Self {
        Self {
            positions: [[x0, y0], [x1, y0], [x1, y1], [x0, y1]],
            // Texture space is Y-down: world bottom edge samples v = 1.
            uvs: [[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]],
            colors: [light; 4],
            dark_colors: [dark; 4],
            indices: [0, 1, 2, 2, 3, 0],
        }
    }

    fn mesh(&self) -> MeshInput<'_> {
        MeshInput {
            positions: &self.positions,
            uvs: &self.uvs,
            colors: &self.colors,
            dark_colors: &self.dark_colors,
            indices: &self.indices,
        }
    }
}

fn unit_quad() -> Quad {
    Quad::new(0.0, 0.0, 1.0, 1.0, WHITE, NO_DARK)
}

fn rim_light(direction: f32) -> LightConfig {
    LightConfig {
        rim_enabled: Some(true),
        color: Some(16_777_215.0), // 0xFFFFFF
        direction: Some(direction),
        rim_glow_width: Some(12.0),
        rim_glow_power: Some(2.4),
        rim_opacity: Some(0.7),
    }
}

fn assert_close(actual: f32, expected: f32, what: &str) {
    assert!(
        (actual - expected).abs() < 1e-5,
        "{what}: expected {expected}, got {actual}"
    );
}

// ---------------------------------------------------------------------------
// Blend states
// ---------------------------------------------------------------------------

#[test]
fn normal_blend_is_premultiplied_source_over() {
    let state = SpineBlendMode::Normal.blend_state();
    assert_eq!(
        (state.color.src_factor, state.color.dst_factor),
        (wgpu::BlendFactor::One, wgpu::BlendFactor::OneMinusSrcAlpha)
    );
    assert_eq!(
        (state.alpha.src_factor, state.alpha.dst_factor),
        (wgpu::BlendFactor::One, wgpu::BlendFactor::OneMinusSrcAlpha)
    );
}

#[test]
fn additive_blend_adds_premultiplied_source() {
    let state = SpineBlendMode::Additive.blend_state();
    assert_eq!(
        (state.color.src_factor, state.color.dst_factor),
        (wgpu::BlendFactor::One, wgpu::BlendFactor::One)
    );
    assert_eq!(
        (state.alpha.src_factor, state.alpha.dst_factor),
        (wgpu::BlendFactor::One, wgpu::BlendFactor::One)
    );
}

#[test]
fn multiply_blend_uses_destination_color_with_pma_alpha() {
    let state = SpineBlendMode::Multiply.blend_state();
    assert_eq!(
        (state.color.src_factor, state.color.dst_factor),
        (wgpu::BlendFactor::Dst, wgpu::BlendFactor::OneMinusSrcAlpha)
    );
    assert_eq!(
        (state.alpha.src_factor, state.alpha.dst_factor),
        (wgpu::BlendFactor::One, wgpu::BlendFactor::OneMinusSrcAlpha)
    );
}

#[test]
fn screen_blend_uses_one_minus_source_color() {
    let state = SpineBlendMode::Screen.blend_state();
    assert_eq!(
        (state.color.src_factor, state.color.dst_factor),
        (wgpu::BlendFactor::One, wgpu::BlendFactor::OneMinusSrc)
    );
    assert_eq!(
        (state.alpha.src_factor, state.alpha.dst_factor),
        (wgpu::BlendFactor::One, wgpu::BlendFactor::OneMinusSrcAlpha)
    );
}

#[test]
fn no_spine_blend_mode_uses_straight_alpha_source_factor() {
    for mode in SpineBlendMode::ALL {
        let state = mode.blend_state();
        assert_ne!(
            state.color.src_factor,
            wgpu::BlendFactor::SrcAlpha,
            "{mode:?} must not re-multiply premultiplied RGB by alpha"
        );
        assert_eq!(state.color.operation, wgpu::BlendOperation::Add);
        assert_eq!(state.alpha.operation, wgpu::BlendOperation::Add);
    }
}

#[test]
fn rusty_spine_blend_modes_map_one_to_one() {
    let mapped = [
        BlendMode::Normal,
        BlendMode::Additive,
        BlendMode::Multiply,
        BlendMode::Screen,
    ]
    .map(SpineBlendMode::from);
    assert_eq!(mapped, SpineBlendMode::ALL);
    assert_eq!(SpineBlendMode::ALL.map(SpineBlendMode::index), [0, 1, 2, 3]);
}

#[test]
fn rim_composite_blend_is_pure_additive() {
    for component in [RIM_BLEND.color, RIM_BLEND.alpha] {
        assert_eq!(
            (component.src_factor, component.dst_factor),
            (wgpu::BlendFactor::One, wgpu::BlendFactor::One)
        );
    }
}

// ---------------------------------------------------------------------------
// Layouts and math
// ---------------------------------------------------------------------------

#[test]
fn spine_vertex_is_24_bytes_with_packed_tints() {
    assert_eq!(size_of::<SpineVertex>(), 24);
    assert_eq!(offset_of!(SpineVertex, uv), 8);
    assert_eq!(offset_of!(SpineVertex, light), 16);
    assert_eq!(offset_of!(SpineVertex, dark), 20);
    let offsets = SpineVertex::ATTRIBUTES.map(|a| a.offset);
    assert_eq!(offsets, [0, 8, 16, 20]);
    assert_eq!(SpineVertex::layout().array_stride, 24);
}

#[test]
fn spine_uniforms_hold_one_mat4() {
    assert_eq!(size_of::<SpineUniforms>(), 64);
}

#[test]
fn rim_uniforms_match_wgsl_uniform_layout() {
    assert_eq!(size_of::<RimUniforms>(), 48);
    assert_eq!(size_of::<RimUniforms>() % 16, 0);
    assert_eq!(offset_of!(RimUniforms, u_texel), 0);
    assert_eq!(offset_of!(RimUniforms, u_light), 8);
    assert_eq!(offset_of!(RimUniforms, u_rim_color), 16);
    assert_eq!(offset_of!(RimUniforms, u_rim_opacity), 28);
    assert_eq!(offset_of!(RimUniforms, u_glow_power), 32);
}

#[test]
fn view_projection_maps_world_rect_to_clip_space_y_up() {
    let m = view_projection(-10.0, 20.0, 40.0, 80.0);
    let bottom_left = m * Vec4::new(-10.0, 20.0, 0.0, 1.0);
    let top_right = m * Vec4::new(30.0, 100.0, 0.0, 1.0);
    let centre = m * Vec4::new(10.0, 60.0, 0.0, 1.0);
    assert_close(bottom_left.x, -1.0, "left edge x");
    assert_close(bottom_left.y, -1.0, "bottom edge y");
    assert_close(top_right.x, 1.0, "right edge x");
    assert_close(top_right.y, 1.0, "top edge y");
    assert_close(centre.x, 0.0, "centre x");
    assert_close(centre.y, 0.0, "centre y");
    assert!(
        (0.0..=1.0).contains(&centre.z),
        "z must land in wgpu depth range, got {}",
        centre.z
    );
}

#[test]
fn view_projection_for_cam_params_uses_left_bottom_and_world_size() {
    let cam = CamParams {
        offset_x: 0.0,
        offset_y: 0.0,
        scale: 1.0,
        zoom: 1.0,
        pan_x: 0.0,
        pan_y: 0.0,
        world_w: 200.0,
        world_h: 100.0,
        left: -100.0,
        bottom: 0.0,
    };
    assert_eq!(
        view_projection_for(&cam),
        view_projection(-100.0, 0.0, 200.0, 100.0)
    );
}

#[test]
fn view_projection_with_zero_world_size_stays_finite() {
    let m = view_projection(0.0, 0.0, 0.0, 0.0);
    assert!(
        m.to_cols_array().iter().all(|v| v.is_finite()),
        "degenerate framing produced {m:?}"
    );
}

#[test]
fn pack_unorm8x4_rounds_and_clamps() {
    assert_eq!(pack_unorm8x4(&[0.0, 0.5, 1.0, 2.0]), [0, 128, 255, 255]);
    assert_eq!(
        pack_unorm8x4(&[-1.0, f32::NAN, 0.25, 0.999]),
        [0, 0, 64, 255]
    );
}

#[test]
fn scene_clear_color_matches_legacy_background() {
    let [_, r, g, b] = SCENE_BACKGROUND_RGB.to_be_bytes();
    assert_eq!([r, g, b], [41, 28, 18]);
    let expected = [r, g, b].map(|c| f64::from(c) / 255.0);
    let actual = [
        SCENE_CLEAR_COLOR.r,
        SCENE_CLEAR_COLOR.g,
        SCENE_CLEAR_COLOR.b,
    ];
    assert!(
        expected
            .iter()
            .zip(actual)
            .all(|(e, a)| (e - a).abs() < 1e-12),
        "clear colour {actual:?} should equal {expected:?}"
    );
    assert_eq!(SCENE_CLEAR_COLOR.a, 1.0, "clear alpha");
}

#[test]
fn sample_count_honours_android_two_only_with_adapter_specific_formats() {
    use wgpu::TextureFormatFeatureFlags as Flags;
    let msaa = Flags::MULTISAMPLE_X2 | Flags::MULTISAMPLE_X4;
    assert_eq!(pick_sample_count(msaa, true, 2), 2);
    assert_eq!(pick_sample_count(msaa, false, 2), 4);
    assert_eq!(pick_sample_count(Flags::MULTISAMPLE_X4, false, 4), 4);
    assert_eq!(pick_sample_count(Flags::empty(), true, 4), 1);
    assert_eq!(pick_sample_count(Flags::empty(), false, 1), 1);
}

#[test]
fn default_config_renders_rgba8_unorm_with_platform_msaa() {
    let config = RendererConfig::default();
    assert_eq!(config.target_format, wgpu::TextureFormat::Rgba8Unorm);
    assert_eq!(config.target_format, texture::ATLAS_TEXTURE_FORMAT);
    let expected = if cfg!(target_os = "android") { 2 } else { 4 };
    assert_eq!(config.sample_count, expected);
}

#[test]
fn rim_runs_only_with_light_avatar_and_toggle() {
    fn frame(light: Option<&LightConfig>, rim_enabled: bool) -> FrameParams<'_> {
        FrameParams {
            view_proj: Mat4::IDENTITY,
            logical_size: [1.0, 1.0],
            light,
            rim_enabled,
        }
    }
    let light = rim_light(0.0);
    let disabled = LightConfig {
        rim_enabled: Some(false),
        ..rim_light(0.0)
    };
    assert!(frame(Some(&light), true).rim_active(true));
    assert!(!frame(Some(&light), true).rim_active(false), "no avatar");
    assert!(!frame(Some(&light), false).rim_active(true), "app toggle");
    assert!(!frame(None, true).rim_active(true), "no light block");
    assert!(
        !frame(Some(&disabled), true).rim_active(true),
        "rimEnabled false"
    );
}

// ---------------------------------------------------------------------------
// Rim uniforms (legacy `RimFilter.updateLight`)
// ---------------------------------------------------------------------------

#[test]
fn rim_uniforms_without_light_use_legacy_defaults_and_black() {
    let u = RimUniforms::from_light(800.0, 600.0, None);
    let rad = DEFAULT_RIM_DIRECTION_DEG.to_radians();
    assert_close(u.u_texel[0], 1.0 / 800.0, "texel x");
    assert_close(u.u_texel[1], 1.0 / 600.0, "texel y");
    assert_close(u.u_light[0], rad.cos() * DEFAULT_RIM_GLOW_WIDTH, "light x");
    assert_close(u.u_light[1], rad.sin() * DEFAULT_RIM_GLOW_WIDTH, "light y");
    assert_eq!(u.u_rim_color, [0.0, 0.0, 0.0]);
    assert_close(u.u_rim_opacity, DEFAULT_RIM_OPACITY, "opacity");
    assert_close(u.u_glow_power, DEFAULT_RIM_GLOW_POWER, "power");
}

#[test]
fn rim_uniforms_apply_scene_light_values() {
    let light = LightConfig {
        rim_enabled: None,
        color: Some(16_744_512.0), // 0xFF8040
        direction: Some(90.0),
        rim_glow_width: Some(10.0),
        rim_glow_power: Some(3.0),
        rim_opacity: Some(0.25),
    };
    let u = RimUniforms::from_light(100.0, 50.0, Some(&light));
    assert_close(u.u_light[0], 0.0, "light x at 90°");
    assert_close(u.u_light[1], 10.0, "light y at 90° (UV Y-down)");
    assert_close(u.u_rim_color[0], 1.0, "red");
    assert_close(u.u_rim_color[1], 128.0 / 255.0, "green");
    assert_close(u.u_rim_color[2], 64.0 / 255.0, "blue");
    assert_close(u.u_rim_opacity, 0.25, "opacity");
    assert_close(u.u_glow_power, 3.0, "power");
}

#[test]
fn rim_uniforms_replace_invalid_values_with_defaults() {
    let light = LightConfig {
        rim_enabled: Some(true),
        color: Some(f32::NAN),
        direction: Some(f32::NAN),
        rim_glow_width: Some(0.0),
        rim_glow_power: Some(-1.0),
        rim_opacity: Some(-0.5),
    };
    let u = RimUniforms::from_light(0.0, -5.0, Some(&light));
    let rad = DEFAULT_RIM_DIRECTION_DEG.to_radians();
    assert_eq!(u.u_texel, [1.0, 1.0], "viewport clamps to at least 1px");
    assert_close(u.u_light[0], rad.cos() * DEFAULT_RIM_GLOW_WIDTH, "light x");
    assert_eq!(u.u_rim_color, [0.0, 0.0, 0.0]);
    assert_close(u.u_rim_opacity, DEFAULT_RIM_OPACITY, "opacity");
    assert_close(u.u_glow_power, DEFAULT_RIM_GLOW_POWER, "power");
}

#[test]
fn rim_uniforms_zero_opacity_when_scene_disables_rim() {
    let light = LightConfig {
        rim_enabled: Some(false),
        ..rim_light(0.0)
    };
    assert_eq!(
        RimUniforms::from_light(10.0, 10.0, Some(&light)).u_rim_opacity,
        0.0
    );
}

#[test]
fn rim_color_follows_javascript_to_uint32() {
    assert_eq!(rim_color_rgb(None), [0.0, 0.0, 0.0]);
    assert_eq!(rim_color_rgb(Some(f32::INFINITY)), [0.0, 0.0, 0.0]);
    assert_eq!(
        rim_color_rgb(Some(-1.0)),
        [1.0, 1.0, 1.0],
        "-1 >>> 0 = 0xFFFFFFFF"
    );
    assert_eq!(rim_color_rgb(Some(255.9)), [0.0, 0.0, 1.0], "truncates");
}

#[test]
fn rim_target_is_half_resolution_and_never_empty() {
    assert_eq!(rim_target_size([1920, 1080]), [960, 540]);
    assert_eq!(rim_target_size([801, 3]), [400, 1]);
    assert_eq!(rim_target_size([1, 0]), [1, 1]);
}

// ---------------------------------------------------------------------------
// Batcher
// ---------------------------------------------------------------------------

#[test]
fn batcher_merges_contiguous_drawables_with_same_page_and_blend() {
    let mut batcher = SpineBatcher::new();
    let quad = unit_quad();
    for _ in 0..3 {
        batcher
            .push_mesh(RigLayer::Avatar, 0, SpineBlendMode::Normal, quad.mesh())
            .unwrap();
    }
    assert_eq!(batcher.batches().len(), 1);
    assert_eq!(batcher.batches()[0].indices, 0..18);
    assert_eq!(batcher.vertices().len(), 12);
}

#[test]
fn batcher_splits_on_blend_page_or_layer_change() {
    let mut batcher = SpineBatcher::new();
    let quad = unit_quad();
    let keys = [
        (RigLayer::Scene, 0, SpineBlendMode::Normal),
        (RigLayer::Scene, 0, SpineBlendMode::Additive),
        (RigLayer::Scene, 1, SpineBlendMode::Additive),
        (RigLayer::Avatar, 1, SpineBlendMode::Additive),
    ];
    for (layer, page, blend) in keys {
        batcher.push_mesh(layer, page, blend, quad.mesh()).unwrap();
    }
    let got: Vec<_> = batcher
        .batches()
        .iter()
        .map(|b| (b.layer, b.page, b.blend, b.indices.clone()))
        .collect();
    assert_eq!(
        got,
        vec![
            (RigLayer::Scene, 0, SpineBlendMode::Normal, 0..6),
            (RigLayer::Scene, 0, SpineBlendMode::Additive, 6..12),
            (RigLayer::Scene, 1, SpineBlendMode::Additive, 12..18),
            (RigLayer::Avatar, 1, SpineBlendMode::Additive, 18..24),
        ]
    );
    assert!(batcher.has_layer(RigLayer::Avatar));
}

#[test]
fn batcher_rebases_local_indices_onto_the_shared_vertex_stream() {
    let mut batcher = SpineBatcher::new();
    let quad = unit_quad();
    batcher
        .push_mesh(RigLayer::Scene, 0, SpineBlendMode::Normal, quad.mesh())
        .unwrap();
    batcher
        .push_mesh(RigLayer::Avatar, 0, SpineBlendMode::Normal, quad.mesh())
        .unwrap();
    assert_eq!(&batcher.indices()[6..], &[4, 5, 6, 6, 7, 4]);
}

#[test]
fn batcher_packs_light_and_dark_tints() {
    let mut batcher = SpineBatcher::new();
    let quad = Quad::new(
        0.0,
        0.0,
        1.0,
        1.0,
        [0.5, 0.25, 1.0, 1.0],
        [1.0, 0.0, 0.0, 1.0],
    );
    batcher
        .push_mesh(RigLayer::Avatar, 0, SpineBlendMode::Normal, quad.mesh())
        .unwrap();
    let v = batcher.vertices()[2];
    assert_eq!(v.position, [1.0, 1.0]);
    assert_eq!(v.uv, [1.0, 0.0]);
    assert_eq!(v.light, [128, 64, 255, 255]);
    assert_eq!(v.dark, [255, 0, 0, 255]);
}

#[test]
fn batcher_rejects_mismatched_attribute_lengths_without_mutating() {
    let mut batcher = SpineBatcher::new();
    let quad = unit_quad();
    let bad = MeshInput {
        uvs: &quad.uvs[..3],
        ..quad.mesh()
    };
    let err = batcher
        .push_mesh(RigLayer::Avatar, 0, SpineBlendMode::Normal, bad)
        .unwrap_err();
    assert_eq!(
        err,
        BatchError::AttributeLengthMismatch {
            positions: 4,
            uvs: 3,
            colors: 4,
            dark_colors: 4
        }
    );
    assert!(batcher.vertices().is_empty() && batcher.batches().is_empty());
}

#[test]
fn batcher_rejects_out_of_range_indices() {
    let mut batcher = SpineBatcher::new();
    let quad = unit_quad();
    let indices = [0_u16, 1, 4];
    let bad = MeshInput {
        indices: &indices,
        ..quad.mesh()
    };
    assert_eq!(
        batcher.push_mesh(RigLayer::Avatar, 0, SpineBlendMode::Normal, bad),
        Err(BatchError::IndexOutOfRange {
            index: 4,
            vertex_count: 4
        })
    );
    assert_eq!(batcher.indices(), &[] as &[u32]);
}

#[test]
fn batcher_ignores_drawables_without_triangles() {
    let mut batcher = SpineBatcher::new();
    let quad = unit_quad();
    let empty = MeshInput {
        indices: &[],
        ..quad.mesh()
    };
    batcher
        .push_mesh(RigLayer::Avatar, 0, SpineBlendMode::Normal, empty)
        .unwrap();
    assert!(batcher.vertices().is_empty() && batcher.batches().is_empty());
}

#[test]
fn batcher_steady_state_frames_reuse_allocations() {
    let mut batcher = SpineBatcher::new();
    let quad = unit_quad();
    let fill = |batcher: &mut SpineBatcher| {
        batcher.begin();
        for i in 0..64 {
            let blend = if i % 2 == 0 {
                SpineBlendMode::Normal
            } else {
                SpineBlendMode::Additive
            };
            batcher
                .push_mesh(RigLayer::Avatar, 0, blend, quad.mesh())
                .unwrap();
        }
    };
    fill(&mut batcher);
    let capacities = batcher.capacities();
    let pointers = (batcher.vertices().as_ptr(), batcher.indices().as_ptr());
    for _ in 0..10 {
        fill(&mut batcher);
    }
    assert_eq!(batcher.capacities(), capacities);
    assert_eq!(
        (batcher.vertices().as_ptr(), batcher.indices().as_ptr()),
        pointers
    );
    assert_eq!(batcher.batches().len(), 64);
}

// ---------------------------------------------------------------------------
// WGSL validation (no GPU required)
// ---------------------------------------------------------------------------

fn validate_wgsl(source: &str) -> naga::Module {
    let module = naga::front::wgsl::parse_str(source).unwrap_or_else(|err| {
        panic!("WGSL parse error:\n{}", err.emit_to_string(source));
    });
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap_or_else(|err| panic!("WGSL validation error: {err:?}"));
    module
}

fn entry_points(module: &naga::Module) -> Vec<(&str, naga::ShaderStage)> {
    module
        .entry_points
        .iter()
        .map(|ep| (ep.name.as_str(), ep.stage))
        .collect()
}

#[test]
fn spine_shader_validates_with_vertex_and_fragment_entry_points() {
    let module = validate_wgsl(SPINE_SHADER);
    assert_eq!(
        entry_points(&module),
        vec![
            ("vs_main", naga::ShaderStage::Vertex),
            ("fs_main", naga::ShaderStage::Fragment)
        ]
    );
}

#[test]
fn rim_shader_validates_and_has_no_pixi_globals() {
    let module = validate_wgsl(RIM_SHADER);
    assert_eq!(
        entry_points(&module),
        vec![
            ("vs_main", naga::ShaderStage::Vertex),
            ("fs_main", naga::ShaderStage::Fragment)
        ]
    );
    assert!(
        !RIM_SHADER.contains("GlobalFilterUniforms"),
        "rim.wgsl must be standalone"
    );
    let rim_struct = module
        .types
        .iter()
        .find(|(_, ty)| ty.name.as_deref() == Some("RimUniforms"))
        .map(|(_, ty)| ty.inner.size(module.to_ctx()));
    assert_eq!(
        rim_struct,
        Some(48),
        "WGSL RimUniforms size must match Rust"
    );
}

// ---------------------------------------------------------------------------
// Headless GPU rendering
// ---------------------------------------------------------------------------

const SIZE: u32 = 64;
const SIZE_F: f32 = 64.0;

fn gpu() -> Option<GpuContext> {
    match GpuContext::new_headless() {
        Ok(gpu) => Some(gpu),
        Err(err) => {
            eprintln!("skipping GPU test: {err}");
            None
        }
    }
}

fn solid_texture(gpu: &GpuContext, rgba: [u8; 4]) -> (AtlasTextureUploader, AtlasTextureSlot) {
    let uploader = AtlasTextureUploader::new(gpu.device.clone(), gpu.queue.clone());
    let mut slot = AtlasTextureSlot::new();
    let image = CpuTexture {
        width: 4,
        height: 4,
        rgba: rgba.repeat(16),
    };
    slot.upload(&uploader, "test-atlas", &image);
    (uploader, slot)
}

fn output_texture(gpu: &GpuContext, format: wgpu::TextureFormat) -> wgpu::Texture {
    gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("test-output"),
        size: wgpu::Extent3d {
            width: SIZE,
            height: SIZE,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

/// Pixels as rows of RGBA8 (row 0 = top of the image).
struct Pixels(Vec<u8>);

impl Pixels {
    fn at(&self, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * SIZE + x) * 4) as usize;
        [self.0[i], self.0[i + 1], self.0[i + 2], self.0[i + 3]]
    }
}

fn read_back(gpu: &GpuContext, texture: &wgpu::Texture) -> Pixels {
    // 64 px × 4 B = 256 B rows already satisfy COPY_BYTES_PER_ROW_ALIGNMENT.
    let bytes_per_row = SIZE * 4;
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("test-readback"),
        size: u64::from(bytes_per_row * SIZE),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bytes_per_row),
                rows_per_image: Some(SIZE),
            },
        },
        wgpu::Extent3d {
            width: SIZE,
            height: SIZE,
            depth_or_array_layers: 1,
        },
    );
    gpu.queue.submit([encoder.finish()]);
    let slice = buffer.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        tx.send(result).unwrap();
    });
    gpu.device
        .poll(wgpu::PollType::wait_indefinitely())
        .unwrap();
    rx.recv().unwrap().unwrap();
    let data = slice.get_mapped_range().unwrap().to_vec();
    buffer.unmap();
    Pixels(data)
}

struct Scene {
    light: LightConfig,
    texel: [u8; 4],
    quad: Quad,
    sample_count: u32,
    rim_enabled: bool,
}

impl Scene {
    /// Opaque mid-gray quad covering pixels 16..48 of a 64×64 world-unit-per-pixel view.
    fn centered_gray_quad(rim_enabled: bool) -> Self {
        Self {
            light: rim_light(0.0),
            texel: [128, 128, 128, 255],
            quad: Quad::new(-16.0, -16.0, 16.0, 16.0, WHITE, NO_DARK),
            sample_count: 4,
            rim_enabled,
        }
    }
}

fn render(gpu: &GpuContext, scene: &Scene) -> (Pixels, FrameReport) {
    let (uploader, slot) = solid_texture(gpu, scene.texel);
    let scope = gpu.device.push_error_scope(wgpu::ErrorFilter::Validation);
    let config = RendererConfig {
        target_format: DEFAULT_TARGET_FORMAT,
        sample_count: gpu.resolve_sample_count(DEFAULT_TARGET_FORMAT, scene.sample_count),
    };
    let mut renderer = AvatarRenderer::new(&gpu.device, uploader.layout(), config);
    renderer
        .begin_frame()
        .push_mesh(
            RigLayer::Avatar,
            0,
            SpineBlendMode::Normal,
            scene.quad.mesh(),
        )
        .unwrap();
    let output = output_texture(gpu, DEFAULT_TARGET_FORMAT);
    let view = output.create_view(&wgpu::TextureViewDescriptor::default());
    let half = SIZE_F / 2.0;
    let frame = FrameParams {
        view_proj: view_projection(-half, -half, SIZE_F, SIZE_F),
        logical_size: [SIZE_F, SIZE_F],
        light: Some(&scene.light),
        rim_enabled: scene.rim_enabled,
    };
    let mut encoder = gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    let report = renderer.encode(
        &gpu.device,
        &gpu.queue,
        &mut encoder,
        &view,
        [SIZE, SIZE],
        &frame,
        |_, page| (page == 0).then(|| slot.bind_group()).flatten(),
    );
    gpu.queue.submit([encoder.finish()]);
    let pixels = read_back(gpu, &output);
    if let Some(err) = block_on(scope.pop()) {
        panic!("wgpu validation error: {err}");
    }
    (pixels, report)
}

fn luma(px: [u8; 4]) -> u32 {
    u32::from(px[0]) + u32::from(px[1]) + u32::from(px[2])
}

fn assert_rgb_near(actual: [u8; 4], expected: [u8; 3], tolerance: u8, what: &str) {
    let ok = actual[..3]
        .iter()
        .zip(expected)
        .all(|(&a, e)| a.abs_diff(e) <= tolerance);
    assert!(ok, "{what}: expected ~{expected:?}, got {actual:?}");
}

#[test]
fn upload_cap_never_exceeds_the_device_texture_limit() {
    let Some(gpu) = gpu() else { return };
    let uploader = AtlasTextureUploader::new(gpu.device.clone(), gpu.queue.clone());
    let device_max = gpu.device.limits().max_texture_dimension_2d;

    assert_eq!(uploader.clamp_max_dim(None), Some(device_max));
    assert_eq!(
        uploader.clamp_max_dim(Some(2048)),
        Some(2048.min(device_max))
    );
    assert_eq!(uploader.clamp_max_dim(Some(u32::MAX)), Some(device_max));
}

#[test]
fn pipelines_build_without_validation_errors_for_rgba_and_bgra_targets() {
    let Some(gpu) = gpu() else { return };
    let uploader = AtlasTextureUploader::new(gpu.device.clone(), gpu.queue.clone());
    for (format, requested) in [
        (wgpu::TextureFormat::Rgba8Unorm, DESKTOP_SAMPLE_COUNT),
        (wgpu::TextureFormat::Rgba8Unorm, ANDROID_SAMPLE_COUNT),
        // Adapter-specific count: exercises the `pick_sample_count` fallback path.
        (wgpu::TextureFormat::Rgba8Unorm, 2),
        (wgpu::TextureFormat::Bgra8Unorm, 1),
    ] {
        let scope = gpu.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let config = RendererConfig {
            target_format: format,
            sample_count: gpu.resolve_sample_count(format, requested),
        };
        let renderer = AvatarRenderer::new(&gpu.device, uploader.layout(), config);
        assert_eq!(renderer.config(), config);
        if let Some(err) = block_on(scope.pop()) {
            panic!("pipeline creation for {format:?} x{requested} failed: {err}");
        }
    }
}

#[test]
fn pass1_clears_to_scene_background_outside_the_quad() {
    let Some(gpu) = gpu() else { return };
    let (pixels, report) = render(&gpu, &Scene::centered_gray_quad(false));
    assert_eq!(report.main_batches, 1);
    assert!(!report.rim_drawn);
    assert!(
        pixels.0.iter().any(|&b| b != 0),
        "readback must be non-empty"
    );
    for (x, y) in [(2, 2), (61, 2), (2, 61), (61, 61), (8, 32)] {
        let px = pixels.at(x, y);
        assert_rgb_near(px, [41, 28, 18], 1, &format!("background at ({x},{y})"));
        assert_eq!(px[3], 255, "background alpha at ({x},{y})");
    }
}

#[test]
fn pass1_draws_the_textured_quad_interior() {
    let Some(gpu) = gpu() else { return };
    let (pixels, _) = render(&gpu, &Scene::centered_gray_quad(false));
    for (x, y) in [(32, 32), (17, 17), (46, 46)] {
        assert_rgb_near(
            pixels.at(x, y),
            [128, 128, 128],
            1,
            &format!("quad at ({x},{y})"),
        );
    }
}

#[test]
fn pass1_applies_spine_premultiplied_two_color_tint() {
    let Some(gpu) = gpu() else { return };
    let scene = Scene {
        quad: Quad::new(
            -16.0,
            -16.0,
            16.0,
            16.0,
            [0.5, 0.5, 0.5, 1.0],
            [1.0, 0.0, 0.0, 1.0],
        ),
        ..Scene::centered_gray_quad(false)
    };
    let (pixels, _) = render(&gpu, &scene);
    // rgb = (texA - tex) * dark + tex * light with tex = 128/255, light = 128/255.
    assert_rgb_near(pixels.at(32, 32), [191, 64, 64], 2, "tinted quad centre");
}

#[test]
fn rim_brightens_the_lit_silhouette_edge_additively() {
    let Some(gpu) = gpu() else { return };
    let (without, _) = render(&gpu, &Scene::centered_gray_quad(false));
    let (with, report) = render(&gpu, &Scene::centered_gray_quad(true));
    assert!(report.rim_drawn);
    // Light at 0° points +X, so the right interior edge (x = 47) faces open space.
    let edge_before = luma(without.at(47, 32));
    let edge_after = luma(with.at(47, 32));
    assert!(
        edge_after >= edge_before + 30,
        "lit edge should brighten: {edge_before} → {edge_after}"
    );
    for (x, y, what) in [
        (32, 32, "quad centre (light taps stay inside)"),
        (17, 32, "unlit left edge"),
        (56, 32, "background beyond the lit edge"),
        (2, 2, "background corner"),
    ] {
        let before = luma(without.at(x, y));
        let after = luma(with.at(x, y));
        assert!(
            after.abs_diff(before) <= 3,
            "{what} at ({x},{y}) should be unchanged: {before} → {after}"
        );
    }
}

#[test]
fn rim_glow_falls_off_away_from_the_edge() {
    let Some(gpu) = gpu() else { return };
    let (with, _) = render(&gpu, &Scene::centered_gray_quad(true));
    let edge = luma(with.at(47, 32));
    let inner = luma(with.at(42, 32));
    assert!(
        edge > inner,
        "glow should peak at the edge: edge {edge}, inner {inner}"
    );
}

#[test]
fn rim_is_skipped_when_scene_light_disables_it() {
    let Some(gpu) = gpu() else { return };
    let scene = Scene {
        light: LightConfig {
            rim_enabled: Some(false),
            ..rim_light(0.0)
        },
        ..Scene::centered_gray_quad(true)
    };
    let (pixels, report) = render(&gpu, &scene);
    assert!(!report.rim_drawn);
    assert_rgb_near(pixels.at(47, 32), [128, 128, 128], 1, "unlit edge");
}

#[test]
fn single_sample_config_renders_without_msaa_target() {
    let Some(gpu) = gpu() else { return };
    let scene = Scene {
        sample_count: 1,
        ..Scene::centered_gray_quad(true)
    };
    let (pixels, report) = render(&gpu, &scene);
    assert!(report.rim_drawn);
    assert_rgb_near(pixels.at(2, 2), [41, 28, 18], 1, "background");
    assert_rgb_near(pixels.at(32, 32), [128, 128, 128], 1, "quad centre");
}

#[test]
fn gpu_buffers_grow_once_then_stay_stable() {
    let Some(gpu) = gpu() else { return };
    let (uploader, slot) = solid_texture(&gpu, [255, 255, 255, 255]);
    let mut renderer = AvatarRenderer::new(
        &gpu.device,
        uploader.layout(),
        RendererConfig {
            target_format: DEFAULT_TARGET_FORMAT,
            sample_count: 1,
        },
    );
    let output = output_texture(&gpu, DEFAULT_TARGET_FORMAT);
    let view = output.create_view(&wgpu::TextureViewDescriptor::default());
    let quad = unit_quad();
    let frame = FrameParams {
        view_proj: Mat4::IDENTITY,
        logical_size: [SIZE_F; 2],
        light: None,
        rim_enabled: false,
    };
    let mut frame_capacities = Vec::new();
    for _ in 0..3 {
        let batcher = renderer.begin_frame();
        // 5000 quads = 20 000 vertices / 30 000 indices, above the initial capacities.
        for _ in 0..5000 {
            batcher
                .push_mesh(RigLayer::Avatar, 0, SpineBlendMode::Normal, quad.mesh())
                .unwrap();
        }
        let mut encoder = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        renderer.encode(
            &gpu.device,
            &gpu.queue,
            &mut encoder,
            &view,
            [SIZE, SIZE],
            &frame,
            |_, _| slot.bind_group(),
        );
        gpu.queue.submit([encoder.finish()]);
        frame_capacities.push(renderer.spine_pass().buffer_capacities());
    }
    assert_eq!(frame_capacities[0], (32_768, 32_768));
    assert!(frame_capacities.iter().all(|&c| c == frame_capacities[0]));
}

#[test]
fn zero_sized_output_records_nothing() {
    let Some(gpu) = gpu() else { return };
    let uploader = AtlasTextureUploader::new(gpu.device.clone(), gpu.queue.clone());
    let mut renderer =
        AvatarRenderer::new(&gpu.device, uploader.layout(), RendererConfig::default());
    let output = output_texture(&gpu, DEFAULT_TARGET_FORMAT);
    let view = output.create_view(&wgpu::TextureViewDescriptor::default());
    let mut encoder = gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    let frame = FrameParams {
        view_proj: Mat4::IDENTITY,
        logical_size: [0.0, 0.0],
        light: None,
        rim_enabled: true,
    };
    let report = renderer.encode(
        &gpu.device,
        &gpu.queue,
        &mut encoder,
        &view,
        [0, SIZE],
        &frame,
        |_, _| None,
    );
    assert_eq!(report, FrameReport::default());
    assert!(renderer.rim_pass().target_size().is_none());
}

#[test]
#[ignore = "requires local .assets/ and a GPU adapter"]
fn renders_real_character_rig_with_rim_from_assets() {
    use std::path::PathBuf;
    use std::sync::Arc as StdArc;

    use shared::{AssetStore, FsAssetStore};

    use crate::spine_rig::SpineRig;

    let Some(gpu) = gpu() else { return };
    let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.assets");
    assert!(assets.is_dir(), "missing {}", assets.display());
    let store: StdArc<dyn AssetStore> = StdArc::new(FsAssetStore::new(assets));
    let uploader = AtlasTextureUploader::new(gpu.device.clone(), gpu.queue.clone());
    let dir = "spine/crf_chr_002/crf_skn_002_0001_99";
    let base = "crf_skn_002_0001_99";
    let mut avatar = SpineRig::load_from_store(
        store,
        &format!("{dir}/{base}.skel"),
        &format!("{dir}/{base}.atlas"),
        None,
        Some(&uploader),
        Some(2048),
    )
    .expect("load real character rig");

    // Frame the setup pose's bounds.
    let renderables = avatar.controller_mut().combined_renderables();
    let (mut min, mut max) = ([f32::MAX; 2], [f32::MIN; 2]);
    for v in renderables.iter().flat_map(|r| r.vertices.iter()) {
        min = [min[0].min(v[0]), min[1].min(v[1])];
        max = [max[0].max(v[0]), max[1].max(v[1])];
    }
    assert!(min[0] < max[0] && min[1] < max[1], "rig has no geometry");
    let extent = (max[0] - min[0]).max(max[1] - min[1]) * 1.1;
    let centre = [f32::midpoint(min[0], max[0]), f32::midpoint(min[1], max[1])];

    let mut stage = DualRigStage::new();
    stage.set_avatar(Some(avatar));
    let light = rim_light(DEFAULT_RIM_DIRECTION_DEG);
    let mut renderer = AvatarRenderer::new(
        &gpu.device,
        uploader.layout(),
        RendererConfig {
            target_format: DEFAULT_TARGET_FORMAT,
            sample_count: gpu.resolve_sample_count(DEFAULT_TARGET_FORMAT, DESKTOP_SAMPLE_COUNT),
        },
    );
    let output = output_texture(&gpu, DEFAULT_TARGET_FORMAT);
    let view = output.create_view(&wgpu::TextureViewDescriptor::default());
    let frame = FrameParams {
        view_proj: view_projection(
            centre[0] - extent / 2.0,
            centre[1] - extent / 2.0,
            extent,
            extent,
        ),
        logical_size: [SIZE_F; 2],
        light: Some(&light),
        rim_enabled: true,
    };
    let scope = gpu.device.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut encoder = gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    let mut combined = CombinedDrawBuffer::new();
    let report = renderer.encode_stage(
        &gpu,
        &mut encoder,
        &view,
        [SIZE, SIZE],
        &frame,
        &mut stage,
        &mut combined,
    );
    gpu.queue.submit([encoder.finish()]);
    let pixels = read_back(&gpu, &output);
    if let Some(err) = block_on(scope.pop()) {
        panic!("wgpu validation error: {err}");
    }
    assert!(report.main_batches > 0 && report.rim_drawn, "{report:?}");
    let drawn = (0..SIZE * SIZE)
        .map(|i| pixels.at(i % SIZE, i / SIZE))
        .filter(|&px| luma(px).abs_diff(41 + 28 + 18) > 12)
        .count();
    assert!(
        drawn > 200,
        "character should cover the frame, only {drawn} px drawn"
    );
}
