// Zero-allocation instanced 8x8 pixel-font HUD overlay shader.

struct HudUniforms {
    screen_size: vec2<f32>,
    _pad: vec2<f32>,
};

@group(0) @binding(0) var font_tex: texture_2d<f32>;
@group(0) @binding(1) var font_sampler: sampler;
@group(0) @binding(2) var<uniform> hud: HudUniforms;

struct GlyphIn {
    @location(0) rect_px: vec4<f32>, // x, y, w, h in physical pixels
    @location(1) uv_rect: vec4<f32>, // u0, v0, u1, v1 (negative u0 = solid background quad)
    @location(2) color: vec4<f32>,
};

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) is_solid: f32,
};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32, inst: GlyphIn) -> VsOut {
    var unit = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 1.0),
    );
    let u = unit[vid];
    let px = inst.rect_px.xy + u * inst.rect_px.zw;
    let ndc_x = (px.x / max(hud.screen_size.x, 1.0)) * 2.0 - 1.0;
    let ndc_y = 1.0 - (px.y / max(hud.screen_size.y, 1.0)) * 2.0;

    var out: VsOut;
    out.pos = vec4<f32>(ndc_x, ndc_y, 0.0, 1.0);
    out.uv = mix(inst.uv_rect.xy, inst.uv_rect.zw, u);
    out.color = inst.color;
    out.is_solid = select(0.0, 1.0, inst.uv_rect.x < 0.0);
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    if in.is_solid > 0.5 {
        return in.color;
    }
    let alpha = textureSample(font_tex, font_sampler, in.uv).r;
    return vec4<f32>(in.color.rgb, in.color.a * alpha);
}
