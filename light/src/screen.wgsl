// Back to a screen: film curve, colour, a little sharpness
@group(0) @binding(1) var hdr: texture_2d<f32>;
@group(0) @binding(2) var bloom: texture_2d<f32>;
@group(0) @binding(3) var samp: sampler;
@group(0) @binding(4) var out: texture_storage_2d<rgba8unorm, write>;
fn film(x: vec3f) -> vec3f {
    // straight in the middle, a toe below and a long shoulder above
    let P = 1.0; let a = 1.02; let m = 0.24; let l = 0.38; let c = 1.22; let b = 0.0;
    let l0 = (P - m) * l / a;
    let S0 = m + l0; let S1 = m + a * l0;
    let C2 = a * P / (P - S1);
    let w0 = 1.0 - smoothstep(vec3f(0.0), vec3f(m), x);
    let w2 = step(vec3f(m + l0), x);
    let w1 = 1.0 - w0 - w2;
    let T = m * pow(max(x, vec3f(0.0)) / m, vec3f(c)) + b;
    let L = m + a * (x - m);
    let S = P - (P - S1) * exp(-C2 * (x - S0) / P);
    return T * w0 + L * w1 + S * w2;
}
fn tone(h: vec3f) -> vec3f {
    let x = h * u.b.w * vec3f(0.975, 1.0, 1.04);
    // very bright colours go to white, as on film
    let m = max(x.r, max(x.g, x.b));
    let w = mix(x, vec3f(lum(x)), smoothstep(1.2, 9.0, m) * 0.7);
    // but a flame stays orange: strong colours keep their hue
    let s = (m - min(x.r, min(x.g, x.b))) / max(m, 1e-4);
    return mix(film(w), x / max(m, 1e-4) * film(vec3f(m)).r, smoothstep(0.50, 0.95, s) * 0.5);
}
@compute @workgroup_size(8, 8) fn main(@builtin(global_invocation_id) g: vec3u) {
    let p = vec2i(g.xy);
    if any(vec2f(g.xy) >= u.size.xy) { return; }
    let uv = (vec2f(p) + 0.5) * u.size.zw;
    var h = textureLoad(hdr, p, 0).rgb;
    // small details a little clearer, the grain of the recording isn't touched
    let hi = vec2i(u.size.xy) - 1;
    let m4 = (textureLoad(hdr, min(p + vec2i(1, 0), hi), 0).rgb + textureLoad(hdr, max(p - vec2i(1, 0), vec2i(0)), 0).rgb + textureLoad(hdr, min(p + vec2i(0, 1), hi), 0).rgb + textureLoad(hdr, max(p - vec2i(0, 1), vec2i(0)), 0).rgb) * 0.25;
    let l0 = lum(h); let l4 = lum(m4);
    h *= clamp(1.0 + 0.35 * (l0 - l4) / (max(l0, l4) + 0.02), 0.85, 1.15);
    h += textureSampleLevel(bloom, samp, uv, 0.0).rgb * u.b.z;
    var c = tone(h);
    let l = lum(c);
    let sat = max(c.r, max(c.g, c.b)) - min(c.r, min(c.g, c.b));
    c = mix(vec3f(l), c, u.c.y + 0.12 * (1.0 - sat));
    var s = to_srgb(clamp(c, vec3f(0.0), vec3f(1.0)));
    s = mix(s, s * s * (3.0 - 2.0 * s), u.c.z);
    s += (hash(vec2f(p) + 11.0) - 0.5) / 255.0;
    textureStore(out, p, vec4f(s, 1.0));
}
