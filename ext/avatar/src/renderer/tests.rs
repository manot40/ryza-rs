//! Renderer tests: CPU batching, uniform layouts, matrix math, blend states, WGSL
//! validation (always), and headless GPU rendering (skipped when no adapter exists).

use std::mem::offset_of;

use glam::Vec4;
use rusty_spine::BlendMode;

use super::rim::{
    DEFAULT_RIM_DIRECTION_DEG, DEFAULT_RIM_GLOW_POWER, DEFAULT_RIM_GLOW_WIDTH, DEFAULT_RIM_OPACITY,
    RIM_SHADER, RimUniforms, rim_target_size,
};
use super::spine_pass::{
    BLEND_MODES, BatchError, MeshInput, RigLayer, SPINE_SHADER, SpineBatcher, SpineUniforms,
    SpineVertex, blend_state, pack_unorm8x4, view_projection,
};
use super::test_gpu::{TestGpu, block_on, gpu};
use super::texture::{ATLAS_TEXTURE_FORMAT, AtlasTextureUploader, CpuTexture};
use super::*;
use crate::types::LightConfig;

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
        color: Some(0xFFFF_FFFF),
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
    let state = blend_state(BlendMode::Normal);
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
    let state = blend_state(BlendMode::Additive);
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
    let state = blend_state(BlendMode::Multiply);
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
    let state = blend_state(BlendMode::Screen);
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
    for (index, mode) in BLEND_MODES.into_iter().enumerate() {
        assert_eq!(mode as usize, index, "pipeline table order");
        let state = blend_state(mode);
        assert_ne!(
            state.color.src_factor,
            wgpu::BlendFactor::SrcAlpha,
            "{mode:?} must not re-multiply premultiplied RGB by alpha"
        );
        assert_eq!(state.color.operation, wgpu::BlendOperation::Add);
        assert_eq!(state.alpha.operation, wgpu::BlendOperation::Add);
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

// ---------------------------------------------------------------------------
// Rim uniforms (legacy `RimFilter.updateLight`)
// ---------------------------------------------------------------------------

#[test]
fn rim_uniforms_apply_scene_light_values() {
    let light = LightConfig {
        rim_enabled: None,
        color: Some(0xFFFF_8040),
        direction: Some(90.0),
        rim_glow_width: Some(10.0),
        rim_glow_power: Some(3.0),
        rim_opacity: Some(0.25),
    };
    let u = RimUniforms::new([100.0, 50.0], &light);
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
        color: None,
        direction: Some(f32::NAN),
        rim_glow_width: Some(0.0),
        rim_glow_power: Some(-1.0),
        rim_opacity: Some(-0.5),
    };
    let u = RimUniforms::new([0.0, -5.0], &light);
    let rad = DEFAULT_RIM_DIRECTION_DEG.to_radians();
    assert_eq!(u.u_texel, [1.0, 1.0], "viewport clamps to at least 1px");
    assert_close(u.u_light[0], rad.cos() * DEFAULT_RIM_GLOW_WIDTH, "light x");
    assert_eq!(u.u_rim_color, [0.0, 0.0, 0.0]);
    assert_close(u.u_rim_opacity, DEFAULT_RIM_OPACITY, "opacity");
    assert_close(u.u_glow_power, DEFAULT_RIM_GLOW_POWER, "power");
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
fn batcher_merges_contiguous_drawables_with_the_same_blend() {
    let mut batcher = SpineBatcher::new();
    let quad = unit_quad();
    for _ in 0..3 {
        batcher
            .push_mesh(RigLayer::Avatar, BlendMode::Normal, quad.mesh())
            .unwrap();
    }
    assert_eq!(batcher.batches().len(), 1);
    assert_eq!(batcher.batches()[0].indices, 0..18);
    assert_eq!(batcher.vertices().len(), 12);
}

#[test]
fn batcher_splits_on_blend_or_layer_change() {
    let mut batcher = SpineBatcher::new();
    let quad = unit_quad();
    let keys = [
        (RigLayer::Scene, BlendMode::Normal),
        (RigLayer::Scene, BlendMode::Additive),
        (RigLayer::Avatar, BlendMode::Additive),
    ];
    for (layer, blend) in keys {
        batcher.push_mesh(layer, blend, quad.mesh()).unwrap();
    }
    let got: Vec<_> = batcher
        .batches()
        .iter()
        .map(|b| (b.layer, b.blend, b.indices.clone()))
        .collect();
    assert_eq!(
        got,
        vec![
            (RigLayer::Scene, BlendMode::Normal, 0..6),
            (RigLayer::Scene, BlendMode::Additive, 6..12),
            (RigLayer::Avatar, BlendMode::Additive, 12..18),
        ]
    );
    assert!(batcher.has_layer(RigLayer::Avatar));
}

#[test]
fn batcher_rebases_local_indices_onto_the_shared_vertex_stream() {
    let mut batcher = SpineBatcher::new();
    let quad = unit_quad();
    batcher
        .push_mesh(RigLayer::Scene, BlendMode::Normal, quad.mesh())
        .unwrap();
    batcher
        .push_mesh(RigLayer::Avatar, BlendMode::Normal, quad.mesh())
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
        .push_mesh(RigLayer::Avatar, BlendMode::Normal, quad.mesh())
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
        .push_mesh(RigLayer::Avatar, BlendMode::Normal, bad)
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
        batcher.push_mesh(RigLayer::Avatar, BlendMode::Normal, bad),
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
        .push_mesh(RigLayer::Avatar, BlendMode::Normal, empty)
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
                BlendMode::Normal
            } else {
                BlendMode::Additive
            };
            batcher
                .push_mesh(RigLayer::Avatar, blend, quad.mesh())
                .unwrap();
        }
    };
    fill(&mut batcher);
    let pointers = (batcher.vertices().as_ptr(), batcher.indices().as_ptr());
    for _ in 0..10 {
        fill(&mut batcher);
    }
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

/// Pixels as rows of RGBA8 (row 0 = top of the image).
struct Pixels(Vec<u8>);

impl Pixels {
    fn at(&self, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * SIZE + x) * 4) as usize;
        [self.0[i], self.0[i + 1], self.0[i + 2], self.0[i + 3]]
    }
}

struct Scene {
    light: Option<LightConfig>,
    quad: Quad,
    sample_count: u32,
}

impl Scene {
    /// Opaque mid-gray quad covering pixels 16..48 of a 64×64 world-unit-per-pixel view.
    fn centered_gray_quad(light: Option<LightConfig>) -> Self {
        Self {
            light,
            quad: Quad::new(-16.0, -16.0, 16.0, 16.0, WHITE, NO_DARK),
            sample_count: 4,
        }
    }
}

fn gray_atlas(gpu: &TestGpu) -> (AtlasTextureUploader, wgpu::BindGroup) {
    let uploader = AtlasTextureUploader::new(gpu.device.clone(), gpu.queue.clone());
    let image = CpuTexture {
        width: 4,
        height: 4,
        rgba: [128, 128, 128, 255].repeat(16),
    };
    let atlas = uploader.upload("test-atlas", &image);
    (uploader, atlas)
}

fn render(gpu: &TestGpu, scene: &Scene) -> Pixels {
    let (uploader, atlas) = gray_atlas(gpu);
    let half = SIZE_F / 2.0;
    let mut frame = FrameSnapshot {
        view_proj: view_projection(-half, -half, SIZE_F, SIZE_F),
        logical_size: [SIZE_F, SIZE_F],
        rim: scene.light,
        avatar_atlas: Some(atlas),
        ..FrameSnapshot::default()
    };
    frame
        .batcher
        .push_mesh(RigLayer::Avatar, BlendMode::Normal, scene.quad.mesh())
        .unwrap();
    let config = RendererConfig {
        target_format: ATLAS_TEXTURE_FORMAT,
        sample_count: scene.sample_count,
    };
    let output = gpu.output(config.target_format, SIZE, SIZE);
    let view = output.create_view(&wgpu::TextureViewDescriptor::default());
    let scope = gpu.device.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut renderer = AvatarRenderer::new(&gpu.device, uploader.layout(), config);
    let mut encoder = gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    let size = [SIZE, SIZE];
    renderer.encode(&gpu.device, &gpu.queue, &mut encoder, &view, size, &frame);
    let pixels = Pixels(gpu.submit_and_read(encoder, &output));
    if let Some(err) = block_on(scope.pop()) {
        panic!("wgpu validation error: {err}");
    }
    pixels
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
    for format in [
        wgpu::TextureFormat::Rgba8Unorm,
        wgpu::TextureFormat::Bgra8Unorm,
    ] {
        let config = RendererConfig::for_target(&gpu.device, format);
        assert_eq!(config.sample_count, SAMPLE_COUNT, "{format:?}");
        let scope = gpu.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let _ = AvatarRenderer::new(&gpu.device, uploader.layout(), config);
        if let Some(err) = block_on(scope.pop()) {
            panic!("pipeline creation for {format:?} failed: {err}");
        }
    }
}

#[test]
fn pass1_clears_to_scene_background_outside_the_quad() {
    let Some(gpu) = gpu() else { return };
    let pixels = render(&gpu, &Scene::centered_gray_quad(None));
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
    let pixels = render(&gpu, &Scene::centered_gray_quad(None));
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
        ..Scene::centered_gray_quad(None)
    };
    let pixels = render(&gpu, &scene);
    // rgb = (texA - tex) * dark + tex * light with tex = 128/255, light = 128/255.
    assert_rgb_near(pixels.at(32, 32), [191, 64, 64], 2, "tinted quad centre");
}

#[test]
fn rim_brightens_the_lit_silhouette_edge_additively() {
    let Some(gpu) = gpu() else { return };
    let without = render(&gpu, &Scene::centered_gray_quad(None));
    let with = render(&gpu, &Scene::centered_gray_quad(Some(rim_light(0.0))));
    // Light at 0° points +X, so the right interior edge (x = 47) faces open space.
    let edge_before = luma(without.at(47, 32));
    let edge_after = luma(with.at(47, 32));
    assert!(
        // The edge pixel gets the light's own opacity: 0.7 × 255 on each channel, clipped.
        edge_after >= edge_before + 3 * 100,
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
    let with = render(&gpu, &Scene::centered_gray_quad(Some(rim_light(0.0))));
    let edge = luma(with.at(47, 32));
    let inner = luma(with.at(42, 32));
    assert!(
        edge > inner,
        "glow should peak at the edge: edge {edge}, inner {inner}"
    );
}

#[test]
fn single_sample_config_renders_without_msaa_target() {
    let Some(gpu) = gpu() else { return };
    let scene = Scene {
        sample_count: 1,
        ..Scene::centered_gray_quad(Some(rim_light(0.0)))
    };
    let pixels = render(&gpu, &scene);
    assert_rgb_near(pixels.at(2, 2), [41, 28, 18], 1, "background");
    assert_rgb_near(pixels.at(32, 32), [128, 128, 128], 1, "quad centre");
}

#[test]
fn geometry_beyond_the_initial_buffers_still_draws() {
    let Some(gpu) = gpu() else { return };
    let (uploader, atlas) = gray_atlas(&gpu);
    let mut frame = FrameSnapshot {
        avatar_atlas: Some(atlas),
        ..FrameSnapshot::default()
    };
    // 5000 empty quads = 20 000 vertices / 30 000 indices, then the one that covers the view.
    let empty = Quad::new(0.0, 0.0, 0.0, 0.0, WHITE, NO_DARK);
    let cover = Quad::new(-1.0, -1.0, 1.0, 1.0, WHITE, NO_DARK);
    for quad in std::iter::repeat_n(&empty, 5000).chain([&cover]) {
        frame
            .batcher
            .push_mesh(RigLayer::Avatar, BlendMode::Normal, quad.mesh())
            .unwrap();
    }
    let config = RendererConfig {
        target_format: ATLAS_TEXTURE_FORMAT,
        sample_count: 1,
    };
    let output = gpu.output(config.target_format, SIZE, SIZE);
    let view = output.create_view(&wgpu::TextureViewDescriptor::default());
    let mut renderer = AvatarRenderer::new(&gpu.device, uploader.layout(), config);
    let mut encoder = gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    let size = [SIZE, SIZE];
    renderer.encode(&gpu.device, &gpu.queue, &mut encoder, &view, size, &frame);

    let pixels = Pixels(gpu.submit_and_read(encoder, &output));

    assert_rgb_near(pixels.at(32, 32), [128, 128, 128], 1, "covering quad");
}
