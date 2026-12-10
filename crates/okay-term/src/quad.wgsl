// Instanced anti-aliased rounded rectangles (cells, selection, cursor, particles, UI) and
// the background image. Output is premultiplied alpha.

struct Globals {
    screen: vec2<f32>,
    srgb_target: f32,
    _pad: f32,
};

@group(0) @binding(0) var<uniform> g: Globals;
@group(0) @binding(1) var img: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;

struct VIn {
    @builtin(vertex_index) vi: u32,
    @location(0) rect: vec4<f32>,   // x, y, w, h (physical px)
    @location(1) color: vec4<f32>,  // straight-alpha sRGB
    @location(2) params: vec4<f32>, // radius, softness, mode (0 fill, 1 image, 2 ring), ring width
    @location(3) uv: vec4<f32>,     // image uv rect (u0, v0, u1, v1)
};

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) size: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) params: vec4<f32>,
    @location(4) uv: vec2<f32>,
};

@vertex
fn vs(v: VIn) -> VOut {
    let corner = vec2<f32>(f32(v.vi & 1u), f32((v.vi >> 1u) & 1u));
    let pad = v.params.y + 1.0;
    let p = v.rect.xy - vec2<f32>(pad) + corner * (v.rect.zw + vec2<f32>(2.0 * pad));
    var o: VOut;
    o.pos = vec4<f32>(p.x / g.screen.x * 2.0 - 1.0, 1.0 - p.y / g.screen.y * 2.0, 0.0, 1.0);
    o.local = p - v.rect.xy - v.rect.zw * 0.5;
    o.size = v.rect.zw;
    o.color = v.color;
    o.params = v.params;
    let t = (p - v.rect.xy) / max(v.rect.zw, vec2<f32>(1.0));
    o.uv = mix(v.uv.xy, v.uv.zw, t);
    return o;
}

fn sd_round_rect(p: vec2<f32>, half: vec2<f32>, r: f32) -> f32 {
    let q = abs(p) - half + vec2<f32>(r);
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
}

fn to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

@fragment
fn fs(i: VOut) -> @location(0) vec4<f32> {
    let half = i.size * 0.5;
    let r = min(i.params.x, min(half.x, half.y));
    var d = sd_round_rect(i.local, half, r);
    if (i.params.z > 1.5) {
        // Ring: hollow outline of width params.w.
        d = abs(d + i.params.w * 0.5) - i.params.w * 0.5;
    }
    let soft = i.params.y;
    var cov: f32;
    if (soft > 0.0) {
        cov = 1.0 - smoothstep(-soft, soft, d);
    } else {
        cov = clamp(0.5 - d, 0.0, 1.0);
    }
    var c = i.color;
    if (i.params.z > 0.5 && i.params.z < 1.5) {
        let t = textureSampleLevel(img, samp, i.uv, 0.0);
        c = vec4<f32>(t.rgb * c.rgb, t.a * c.a);
    }
    var rgb = c.rgb;
    if (g.srgb_target > 0.5) {
        rgb = to_linear(rgb);
    }
    let a = c.a * cov;
    return vec4<f32>(rgb * a, a);
}
