// Puts the map and the recorded depth together: what a pixel is, where it is and whether the sun gets there.
@group(0) @binding(1) var map_t: texture_2d<f32>;
@group(0) @binding(2) var rec_t: texture_2d<f32>;
@group(0) @binding(3) var shadow_t: texture_depth_2d;
@group(0) @binding(4) var shadow_s: sampler_comparison;
@group(0) @binding(5) var out_n: texture_storage_2d<rgba16float, write>; // normal, kind: 0 sky, 1 map, 2 thing, 3 weapon
@group(0) @binding(6) var out_z: texture_storage_2d<r32float, write>;
@group(0) @binding(7) var out_s: texture_storage_2d<rgba16float, write>; // sun, sun before the slope

@group(0) @binding(8) var off0: texture_2d<f32>; // the frame before: apart, depth of the map, how many frames
@group(0) @binding(9) var off1: texture_storage_2d<rgba16float, write>;

fn rec(p: vec2i) -> f32 {
    return textureLoad(rec_t, clamp(p, vec2i(0), vec2i(u.size.xy) - 1), 0).r * 255.0 * 8.0;
}
// the recorded depth has steps of 8 units: an average over the same surface takes them away
fn rec_soft(p: vec2i) -> f32 {
    let m = rec(p);
    var s = 0.0; var w = 0.0;
    for (var y = -4; y <= 4; y += 1) { for (var x = -4; x <= 4; x += 1) {
        let v = rec(p + vec2i(x, y));
        if abs(v - m) < 9.0 + m * 0.01 { s += v; w += 1.0; }
    } }
    return s / w;
}
// How much farther than the map the recording is. It comes in steps of 8 units that run over the walls while the camera
// moves, so it is an average over the last frames at the same place of the map.
fn apart(at: vec3f, mz: f32, d: f32) -> vec3f {
    let c = u.prev_vp * vec4f(at, 1.0);
    if u.e.w <= 0.0 || c.w < 1.0 { return vec3f(d, mz, 1.0); }
    let q = vec2f(c.x / c.w * 0.5 + 0.5, 0.5 - c.y / c.w * 0.5) * u.size.xy - 0.5;
    let f = fract(q); var o = 0.0; var k = 0.0; var n = 0.0;
    for (var i = 0; i < 4; i += 1) {
        let s = vec2i(i & 1, i >> 1); let p = vec2i(floor(q)) + s;
        if any(p < vec2i(0)) || any(p >= vec2i(u.size.xy)) { continue; }
        let h = textureLoad(off0, p, 0);
        if h.z < 0.5 || abs(h.y - c.w) > 2.0 + 0.02 * c.w || abs(h.x - d) > 9.0 + 0.004 * mz { continue; }
        let g = mix(1.0 - f, f, vec2f(s)); let v = g.x * g.y + 1e-3;
        o += h.x * v; n += h.z * v; k += v;
    }
    if k < 0.05 { return vec3f(d, mz, 1.0); }
    n = min(n / k + 1.0, 1000.0);
    return vec3f(mix(o / k, d, max(1.0 / n, u.e.w)), mz, n);
}
fn sunlit(p: vec3f, n: vec3f, r: f32, ang: f32) -> f32 {
    let q = u.sun_vp * vec4f(p + n * 2.0 + u.sun.xyz * 2.0, 1.0);
    let uv = vec2f(q.x * 0.5 + 0.5, 0.5 - q.y * 0.5);
    let texel = 1.0 / vec2f(textureDimensions(shadow_t));
    var s = 0.0;
    for (var i = 0; i < 16; i += 1) {
        let a = f32(i) * 2.399963 + ang;
        let d = sqrt((f32(i) + 0.5) / 16.0) * r / u.sun.w;
        s += textureSampleCompareLevel(shadow_t, shadow_s, uv + vec2f(cos(a), sin(a)) * d * texel, q.z);
    }
    return s / 16.0;
}
@compute @workgroup_size(8, 8) fn main(@builtin(global_invocation_id) g: vec3u) {
    let p = vec2i(g.xy);
    if any(vec2f(g.xy) >= u.size.xy) { return; }
    let uv = (vec2f(p) + 0.5) * u.size.zw;
    let m = textureLoad(map_t, p, 0);
    let zr = rec(p);
    var z = m.w; var n = m.xyz; var kind = 1.0;
    let far = zr > 2030.0;
    var w = select(smoothstep(20.0 + 0.015 * m.w, 34.0 + 0.02 * m.w, abs(m.w - zr)), 1.0, m.w <= 0.0);
    if far && m.w > 1950.0 { w = 0.0; }
    var keep = vec3f(0.0);
    if m.w > 0.0 && !far && zr >= 20.0 {
        keep = apart(world(uv, m.w), m.w, zr - m.w);
        let d = abs(keep.x);
        z = m.w + keep.x * smoothstep(3.0, 6.5, d);
        w = smoothstep(20.0 + 0.015 * m.w, 34.0 + 0.02 * m.w, d);
    }
    textureStore(off1, p, vec4f(keep, 0.0));
    if w > 0.0 {
        if far { kind = 0.0; z = 60000.0; n = vec3f(0.0); }
        else {
            if zr < 20.0 { w = 1.0; }
            kind = select(1.0 + w, 3.0, zr < 20.0);
            z = mix(z, select(max(rec_soft(p), 6.0), m.w + keep.x, keep.z > 8.0), w);
            // a smooth normal over some distance
            let h = 3;
            let px = world(uv + vec2f(f32(h), 0.0) * u.size.zw, rec_soft(p + vec2i(h, 0))) - world(uv - vec2f(f32(h), 0.0) * u.size.zw, rec_soft(p - vec2i(h, 0)));
            let py = world(uv + vec2f(0.0, f32(h)) * u.size.zw, rec_soft(p + vec2i(0, h))) - world(uv - vec2f(0.0, f32(h)) * u.size.zw, rec_soft(p - vec2i(0, h)));
            var t = normalize(cross(py, px) + vec3f(0.0, 0.0, 1e-4));
            if dot(t, ray(uv)) > 0.0 { t = -t; }
            n = normalize(mix(select(n, -n, dot(n, ray(uv)) > 0.0), t, w * w) + vec3f(0.0, 0.0, 1e-5));
        }
    }
    let v = normalize(ray(uv));
    if kind > 0.0 && dot(n, v) > 0.0 { n = -n; }
    var s = 0.0; var s0 = 0.0;
    if kind > 0.0 {
        let at = select(world(uv, z), u.pos.xyz + u.fwd.xyz * 20.0, kind == 3.0);
        s0 = sunlit(at, normalize(mix(n, u.sun.xyz, thing(kind)) + vec3f(0.0, 0.0, 1e-5)), mix(1.6, 14.0, thing(kind)), hash(vec2f(p)) * 6.283);
        s = s0 * mix(smoothstep(0.0, 0.12, dot(n, u.sun.xyz)), 1.0, thing(kind));
    }
    textureStore(out_n, p, vec4f(n, kind));
    textureStore(out_z, p, vec4f(z));
    textureStore(out_s, p, vec4f(s, s0, 0.0, 0.0));
}
