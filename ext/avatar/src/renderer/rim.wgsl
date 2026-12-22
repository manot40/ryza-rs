// Standalone screen-space rim light (Pattern 1 additive overlay).
//
// Port of legacy/src/lib/avatar/engine/rim/shader.wgsl without the PixiJS global
// filter uniform block: a full-screen triangle samples the half-resolution avatar
// silhouette (`rim_texture`) and emits premultiplied additive glow. The pipeline blends
// it onto the resolved main target with `Src = One, Dst = One`.

struct RimUniforms {
    // 1 / viewport size in logical (CSS) pixels.
    u_texel: vec2<f32>,
    // Light direction scaled by glow width, in logical pixels (UV Y-down).
    u_light: vec2<f32>,
    u_rim_color: vec3<f32>,
    u_rim_opacity: f32,
    u_glow_power: f32,
};

@group(0) @binding(0) var<uniform> rim: RimUniforms;
@group(0) @binding(1) var rim_texture: texture_2d<f32>;
@group(0) @binding(2) var rim_sampler: sampler;

struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

// Full-screen triangle: vertex 0 → uv (0, 0), 1 → (2, 0), 2 → (0, 2); no vertex buffer.
@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> VsOut {
    let uv = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    var out: VsOut;
    out.position = vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0);
    out.uv = uv;
    return out;
}

const TAPS: i32 = 12;

// `u_rim_opacity` at the lit edge, fading to 0 across the glow width as
// `(1 - distance / width) ^ u_glow_power`: each tap that lands outside the silhouette adds
// its slice of that curve, so the slices sum to 1. Legacy averaged the raw powers instead,
// which left the edge at 3-20% of the scene's opacity (invisible in the morning scenes).
@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let coverage = textureSampleLevel(rim_texture, rim_sampler, in.uv, 0.0).a;
    if (coverage < 0.02) {
        return vec4<f32>(0.0);
    }
    let reach = rim.u_light * rim.u_texel;
    var glow = 0.0;
    var near = 1.0;
    for (var i = 0; i < TAPS; i++) {
        let t = (f32(i) + 0.5) / f32(TAPS);
        let far = pow(1.0 - f32(i + 1) / f32(TAPS), rim.u_glow_power);
        let covered = textureSampleLevel(rim_texture, rim_sampler, in.uv + reach * t, 0.0).a;
        glow += (1.0 - covered) * (near - far);
        near = far;
    }
    let alpha = glow * rim.u_rim_opacity * coverage;
    return vec4<f32>(rim.u_rim_color * alpha, alpha);
}
