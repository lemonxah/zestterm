struct Screen {
    size: vec2<f32>,
    atlas: vec2<f32>,
};

@group(0) @binding(0) var<uniform> screen: Screen;
@group(0) @binding(1) var atlas: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;

struct Instance {
    @builtin(vertex_index) vertex: u32,
    @location(0) rect: vec4<f32>,
    @location(1) source: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) kind: u32,
};

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) color: vec4<f32>,
    @location(2) @interpolate(flat) kind: u32,
};

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let low = c / 12.92;
    let high = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(high, low, c <= vec3<f32>(0.04045));
}

@vertex
fn vs(in: Instance) -> VsOut {
    let corner = vec2<f32>(f32(in.vertex & 1u), f32(in.vertex >> 1u));
    let pixel = in.rect.xy + corner * in.rect.zw;
    let ndc = pixel / screen.size * 2.0 - 1.0;
    var out: VsOut;
    out.pos = vec4<f32>(ndc.x, -ndc.y, 0.0, 1.0);
    out.uv = (in.source + corner * in.rect.zw) / screen.atlas;
    out.color = vec4<f32>(srgb_to_linear(in.color.rgb), in.color.a);
    out.kind = in.kind;
    return out;
}

@fragment
fn fs(in: VsOut) -> @location(0) vec4<f32> {
    let texel = textureSampleLevel(atlas, samp, in.uv, 0.0);
    switch in.kind {
        case 1u: {
            return vec4<f32>(in.color.rgb, 1.0) * (in.color.a * texel.a);
        }
        case 2u: {
            return vec4<f32>(texel.rgb, 1.0) * (texel.a * in.color.a);
        }
        default: {
            return vec4<f32>(in.color.rgb, 1.0) * in.color.a;
        }
    }
}
