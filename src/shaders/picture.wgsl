@group(0) @binding(0) var picture: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) bounds: vec4<f32>,
};

@vertex
fn vs(
    @builtin(vertex_index) index: u32,
    @location(0) rect: vec4<f32>,
    @location(1) source: vec4<f32>,
) -> VsOut {
    let corner = vec2<f32>(f32(index & 1u), f32(index >> 1u));
    let ndc = rect.xy + corner * rect.zw;
    var out: VsOut;
    out.pos = vec4<f32>(ndc.x, ndc.y, 0.0, 1.0);
    out.uv = source.xy + corner * source.zw;
    out.bounds = vec4<f32>(source.xy, source.xy + source.zw);
    return out;
}

@fragment
fn fs(in: VsOut) -> @location(0) vec4<f32> {
    let half = 0.5 / vec2<f32>(textureDimensions(picture));
    let low = min(in.bounds.xy + half, in.bounds.zw);
    let high = max(in.bounds.zw - half, in.bounds.xy);
    let uv = clamp(in.uv, min(low, high), max(low, high));
    return textureSampleGrad(picture, samp, uv, dpdx(in.uv), dpdy(in.uv));
}
