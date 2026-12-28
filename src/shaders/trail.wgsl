struct Trail {
    corners: array<vec4<f32>, 2>,
    color: vec4<f32>,
    screen: vec4<f32>,
};

@group(0) @binding(0) var<uniform> trail: Trail;

fn corner(index: u32) -> vec2<f32> {
    let pair = trail.corners[index / 2u];
    return select(pair.zw, pair.xy, index % 2u == 0u);
}

@vertex
fn vs(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let low = min(min(corner(0u), corner(1u)), min(corner(2u), corner(3u))) - 1.0;
    let high = max(max(corner(0u), corner(1u)), max(corner(2u), corner(3u))) + 1.0;
    let at = vec2<f32>(f32(index & 1u), f32(index >> 1u));
    let ndc = mix(low, high, at) / trail.screen.xy * 2.0 - 1.0;
    return vec4<f32>(ndc.x, -ndc.y, 0.0, 1.0);
}

@fragment
fn fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    var outside = -1.0e9;
    for (var i = 0u; i < 4u; i++) {
        let start = corner(i);
        let along = corner((i + 1u) % 4u) - start;
        let size = length(along);
        if size > 0.001 {
            let normal = vec2<f32>(along.y, -along.x) / size;
            outside = max(outside, dot(pos.xy - start, normal));
        }
    }
    let cover = clamp(0.5 - outside, 0.0, 1.0);
    return vec4<f32>(trail.color.rgb, 1.0) * (trail.color.a * cover);
}
