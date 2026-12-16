struct SpineUniforms {
    view_proj: mat4x4<f32>,
};

@group(0) @binding(0) var<uniform> spine: SpineUniforms;
@group(1) @binding(0) var atlas_texture: texture_2d<f32>;
@group(1) @binding(1) var atlas_sampler: sampler;

struct VsIn {
    @location(0) position: vec2<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) light: vec4<f32>,
    @location(3) dark: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) light: vec4<f32>,
    @location(2) dark: vec4<f32>,
};

@vertex
fn vs_main(v: VsIn) -> VsOut {
    var out: VsOut;
    out.clip = spine.view_proj * vec4<f32>(v.position, 0.0, 1.0);
    out.uv = v.uv;
    out.light = v.light;
    out.dark = v.dark;
    return out;
}

// Spine premultiplied two-color tint (spine-webgl `Shader.newTwoColoredTextured`):
// `light` is premultiplied, `dark.rgb` is pre-scaled by `light.a`, and `dark.a == 1`.
@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let tex = textureSample(atlas_texture, atlas_sampler, in.uv);
    let alpha = tex.a * in.light.a;
    let rgb = ((tex.a - 1.0) * in.dark.a + 1.0 - tex.rgb) * in.dark.rgb + tex.rgb * in.light.rgb;
    return vec4<f32>(rgb, alpha);
}
