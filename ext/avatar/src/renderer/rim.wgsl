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

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let c = textureSampleLevel(rim_texture, rim_sampler, in.uv, 0.0);
    if (c.a < 0.02) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    var acc: f32 = 0.0;
    for (var i: i32 = 1; i <= 6; i = i + 1) {
        let t = f32(i) / 6.0;
        let a2 = textureSampleLevel(rim_texture, rim_sampler, in.uv + rim.u_light * t * rim.u_texel, 0.0).a;
        acc = acc + (1.0 - a2) * pow(1.0 - t, rim.u_glow_power);
    }
    acc = acc / 6.0;
    let alpha = acc * rim.u_rim_opacity;
    return vec4<f32>(rim.u_rim_color * alpha, alpha);
}
