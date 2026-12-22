// GPU-side BT.709 NV12 (Y + interleaved UV) -> RGB full-screen video shader with letterbox UV framing.

struct VideoUniforms {
    // [scale_x, scale_y, offset_x, offset_y] mapping NDC [-1,1] to letterboxed video quad.
    rect: vec4<f32>,
};

@group(0) @binding(0) var y_tex: texture_2d<f32>;
@group(0) @binding(1) var uv_tex: texture_2d<f32>;
@group(0) @binding(2) var lin_sampler: sampler;
@group(0) @binding(3) var<uniform> uniforms: VideoUniforms;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> VsOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0,  1.0),
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 1.0,  1.0),
        vec2<f32>( 1.0,  1.0),
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 1.0, -1.0),
    );
    var uvs = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 1.0),
    );

    let p = corners[vid];
    var out: VsOut;
    out.pos = vec4<f32>(
        p.x * uniforms.rect.x + uniforms.rect.z,
        p.y * uniforms.rect.y + uniforms.rect.w,
        0.0,
        1.0
    );
    out.uv = uvs[vid];
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let y_raw = textureSample(y_tex, lin_sampler, in.uv).r;
    let uv_raw = textureSample(uv_tex, lin_sampler, in.uv).rg;

    // BT.709 limited-range NV12 -> RGB conversion directly on GPU (zero CPU color conversion).
    let y = (y_raw - 0.0627451) * 1.16438356;
    let u = uv_raw.x - 0.5;
    let v = uv_raw.y - 0.5;

    let r = clamp(y + 1.792741 * v, 0.0, 1.0);
    let g = clamp(y - 0.213249 * u - 0.532909 * v, 0.0, 1.0);
    let b = clamp(y + 2.112402 * u, 0.0, 1.0);
    return vec4<f32>(r, g, b, 1.0);
}
