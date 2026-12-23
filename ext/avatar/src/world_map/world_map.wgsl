struct MapUniforms {
    viewport: vec2<f32>,
    plate_size: vec2<f32>,
    // xy = pan (CSS pt), z = zoom, w = blackout (0..=1)
    camera: vec4<f32>,
    // xy = center UV, z = radius UV, w = strength (0..=1)
    spotlight: vec4<f32>,
}

@group(0) @binding(0)
var<uniform> u: MapUniforms;

@group(0) @binding(1)
var plate_tex: texture_2d<f32>;

@group(0) @binding(2)
var plate_sampler: sampler;

struct VertexOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) screen_uv: vec2<f32>,
}

@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> VertexOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    let pos = positions[idx];
    var out: VertexOut;
    out.clip_pos = vec4<f32>(pos, 0.0, 1.0);
    // Top-left origin UV matching CSS screen coordinates.
    out.screen_uv = vec2<f32>((pos.x + 1.0) * 0.5, (1.0 - pos.y) * 0.5);
    return out;
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    let vp = max(u.viewport, vec2<f32>(1.0, 1.0));
    let plate = max(u.plate_size, vec2<f32>(1.0, 1.0));
    let zoom = max(u.camera.z, 0.001);

    let css_pos = in.screen_uv * vp;
    let plate_uv = (css_pos - vp * 0.5 - u.camera.xy) / (plate * zoom) + vec2<f32>(0.5, 0.5);
    let texel = textureSample(plate_tex, plate_sampler, plate_uv);
    let rgb = texel.rgb;

    let aspect = plate.x / plate.y;
    let delta = (plate_uv - u.spotlight.xy) * vec2<f32>(aspect, 1.0);
    let dist = length(delta);
    let radius = max(u.spotlight.z, 0.001);
    let outside = smoothstep(radius * 0.65, radius * 1.15, dist) * clamp(u.spotlight.w, 0.0, 1.0);

    let luma = dot(rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
    let desat = mix(rgb, vec3<f32>(luma), outside * 0.55);
    let dimmed = desat * (1.0 - outside * 0.55);
    let final_rgb = mix(dimmed, vec3<f32>(0.0), clamp(u.camera.w, 0.0, 1.0));

    return vec4<f32>(final_rgb, 1.0);
}
