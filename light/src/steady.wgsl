// The game drops a shadow of the sun for a few frames and brings it back, again and again. Every place of the map
// remembers how it looks in the shade: a gap as short as that is filled. A shadow that goes for good goes a moment later,
// and only where a gap was seen just before. The map knows nothing of what casts them: ropes and things that hang.
@group(0) @binding(1) var raw: texture_2d<f32>;
@group(0) @binding(2) var map_t: texture_2d<f32>;
@group(0) @binding(3) var rec_t: texture_2d<f32>;
@group(0) @binding(5) var off0: texture_2d<f32>; // the frame before, see geo.wgsl
@group(0) @binding(6) var mem0: texture_2d<f32>; // colour in the shade, seconds since it was last seen
@group(0) @binding(7) var mem1: texture_storage_2d<rgba16float, write>;
@group(0) @binding(8) var was0: texture_2d<f32>; // is anything remembered and how much brighter it was, seconds for which gaps are expected, is this one, how long the last one was
@group(0) @binding(9) var was1: texture_storage_2d<rgba16float, write>;
@group(0) @binding(10) var samp: sampler;
@group(0) @binding(11) var out: texture_storage_2d<rgba16float, write>; // how much darker it has to be, is that known
@group(0) @binding(20) var<storage, read> L: array<vec4f>;
const BACK = 1.25;  // this much brighter: the shadow is gone
const THIN = 1.5;   // the same for a shadow that is only a few pixels wide
const EDGE = 1.06;  // the same where gaps are expected
const SHORT = 0.018; // what comes back sooner isn't the game leaving a shadow out, seconds
const EXPECT = 0.6; // after a gap more of them are expected for so long
const SPREAD = 0.025; // and a little less a pixel farther

// fire, shots and blasts light up the shade for a moment as well
fn flash(at: vec3f) -> bool {
    for (var i = 0; i < i32(u.d.x); i += 1) {
        if L[i * 4 + 3].w > 0.0 && length(L[i * 4].xyz - at) < L[i * 4].w * 1.5 { return true; }
    }
    return false;
}
// the game leaves a shadow out all at once, one that walks away goes bit by bit: has it been gone for as long all around
fn at_once(o: vec2i, age: f32) -> bool {
    var yes = 0; var no = 0;
    for (var i = 0; i < 24; i += 1) {
        let a = f32(i) * 0.7854 + f32(i / 8) * 0.39;
        let q = o + vec2i(round(vec2f(cos(a), sin(a)) * (3.0 + 3.0 * f32(i / 8))));
        let t = textureLoad(mem0, clamp(q, vec2i(0), vec2i(u.size.xy) - 1), 0).w;
        if t < SHORT * 0.4 { continue; }
        if abs(t - age) < 1.4 * u.f.y { yes += 1; } else { no += 1; }
    }
    return yes >= 3 && no * 5 <= yes;
}
fn mapz(p: vec2i) -> f32 { return textureLoad(map_t, clamp(p, vec2i(0), vec2i(u.size.xy) - 1), 0).w; }
// leaves move in the wind and edges hide what is behind them: only what is flat can be compared with the frame before
fn flat(p: vec2i, z: f32) -> bool {
    let m = 0.4 + 0.0025 * z; let i = 1.0 / z;
    let a = mapz(p + vec2i(3, 0)); let b = mapz(p - vec2i(3, 0)); let c = mapz(p + vec2i(0, 3)); let d = mapz(p - vec2i(0, 3));
    // one over the distance is even on a plane
    return min(min(a, b), min(c, d)) > 0.0 && abs(1.0 / a + 1.0 / b - 2.0 * i) < m * i * i && abs(1.0 / c + 1.0 / d - 2.0 * i) < m * i * i;
}
@compute @workgroup_size(8, 8) fn main(@builtin(global_invocation_id) g: vec3u) {
    let p = vec2i(g.xy);
    if any(vec2f(g.xy) >= u.size.xy) { return; }
    let mz = mapz(p);
    let zr = textureLoad(rec_t, p, 0).r * 255.0 * 8.0;
    var gain = vec4f(1.0, 1.0, 1.0, 0.0); var mem = vec4f(0.0); var was = vec4f(0.0);
    if mz > 0.0 && zr >= 20.0 && zr < 2030.0 && abs(zr - mz) < 9.0 + 0.006 * mz && flat(p, mz) {
        let lc = to_lin(textureLoad(raw, p, 0).rgb);
        let at = world((vec2f(p) + 0.5) * u.size.zw, mz);
        mem = vec4f(lc, 0.0); was.x = 1.0; gain.a = 1.0;
        let q = u.prev_vp * vec4f(at, 1.0);
        let pv = vec2f(q.x / q.w * 0.5 + 0.5, 0.5 - q.y / q.w * 0.5);
        let o = vec2i(floor(pv * u.size.xy));
        if u.e.w > 0.0 && q.w > 1.0 && all(o >= vec2i(1)) && all(o < vec2i(u.size.xy) - 1) {
            let h = textureLoad(off0, o, 0);
            let before = textureLoad(was0, o, 0);
            if before.x > 0.5 && h.z > 0.5 && abs(h.y - q.w) < 2.0 + 0.02 * q.w {
                var m3 = vec3f(0.0); var c3 = vec3f(0.0); var expect = 0.0; var least = 100.0; var most = 0.0;
                // the faster the view turns, the less exact is the way back to the frame before
                let far = 1.8 + 0.12 * length(pv * u.size.xy - vec2f(p) - 0.5);
                for (var i = 0; i < 9; i += 1) {
                    let d = vec2i(i % 3 - 1, i / 3 - 1);
                    m3 += textureSampleLevel(mem0, samp, pv + vec2f(d) * u.size.zw, 0.0).rgb;
                    c3 += to_lin(textureLoad(raw, clamp(p + d, vec2i(0), vec2i(u.size.xy) - 1), 0).rgb);
                    let m = textureSampleLevel(mem0, samp, pv + vec2f(d) * far * u.size.zw, 0.0);
                    let n = to_lin(textureSampleLevel(raw, samp, (vec2f(p) + 0.5 + vec2f(d) * far) * u.size.zw, 0.0).rgb);
                    let b = select(0.0, (lum(n) + 0.004) / (lum(m.rgb) + 0.004), lum(m.rgb) > 0.0);
                    least = min(least, b); most = max(most, b);
                    expect = max(expect, textureLoad(was0, o + d, 0).y - u.f.y - SPREAD * length(vec2f(d)));
                }
                let old = textureSampleLevel(mem0, samp, pv, 0.0).rgb;
                let age = textureLoad(mem0, o, 0).w;
                let r = (lum(c3) + 0.01) / (lum(m3) + 0.01);
                // an edge that moves a little brightens some of the pixels around, a shadow that goes all of them (2). That of
                // a rope is too thin for it (1): there two gaps of the same length have to be seen
                let real = select(before.z, select(select(0.0, 1.0, r > THIN && least > 0.9 && far < 2.2), 2.0, least > BACK), age == 0.0);
                let gone = select(BACK, EDGE, expect > 0.0);
                // the sun is nearly white, and only so much brighter than the shade
                let k = (c3 + 0.03) / (m3 + 0.03);
                let sun = max(k.r, max(k.g, k.b)) < min(min(k.r, min(k.g, k.b)) * 1.9, 7.0);
                was.x = max(r, 1.0); was.y = expect; was.w = before.w;
                if r > gone && sun && (real > 0.5 || expect > 0.0) && age + u.f.y < u.f.z && !flash(at) {
                    mem = vec4f(old, age + u.f.y); was.z = real;
                    if expect > 0.0 {
                        let t = (m3 + 0.01) / (c3 + 0.01);
                        gain = vec4f(clamp((old + 0.003) / (lc + 0.003), max(t * 0.8, vec3f(0.15)), min(t * 1.25, vec3f(1.0))), 1.0);
                    }
                } else if r > 1.0 / BACK && r <= gone {
                    mem = vec4f(mix(old, lc, 0.6), 0.0);
                    // it came back just as it was and not at once: flames and the shadow of somebody who runs by don't
                    if real > 0.5 && before.x > BACK && age > SHORT && r > 0.85 && r < 1.18 {
                        var same = 0;
                        for (var i = 0; i < 9; i += 1) { same += i32(abs(age - textureLoad(was0, o + vec2i(i % 3 - 1, i / 3 - 1), 0).w) < 1.6 * u.f.y); }
                        if (expect > 0.0 || u.f.x == 0.0) && at_once(o, age) && (same > 2 || (real > 1.5 && least > 0.88 && most < 1.14)) { was.y = EXPECT; }
                        was.w = age;
                    }
                }
            }
        }
    }
    textureStore(mem1, p, mem);
    textureStore(was1, p, was);
    textureStore(out, p, gain);
}

// what isn't flat goes with what is next to it
@group(0) @binding(12) var gains: texture_2d<f32>;
@group(0) @binding(13) var pic: texture_storage_2d<rgba8unorm, write>;
@compute @workgroup_size(8, 8) fn fill(@builtin(global_invocation_id) g: vec3u) {
    let p = vec2i(g.xy);
    if any(vec2f(g.xy) >= u.size.xy) { return; }
    let c = textureLoad(raw, p, 0).rgb;
    var k = textureLoad(gains, p, 0);
    if k.a < 0.5 {
        let z = textureLoad(rec_t, p, 0).r * 255.0 * 8.0;
        k = vec4f(0.0);
        for (var y = -3; y <= 3; y += 1) { for (var x = -3; x <= 3; x += 1) {
            let q = clamp(p + vec2i(x, y), vec2i(0), vec2i(u.size.xy) - 1); let n = textureLoad(gains, q, 0);
            if n.a < 0.5 || abs(textureLoad(rec_t, q, 0).r * 255.0 * 8.0 - z) > 9.0 + 0.01 * z { continue; }
            k += vec4f(n.rgb, 1.0) / (1.0 + f32(x * x + y * y));
        } }
        k = select(vec4f(1.0), k / max(k.a, 1e-3), k.a > 0.0 && z >= 20.0);
    }
    if all(k.rgb > vec3f(0.995)) { textureStore(pic, p, vec4f(c, 1.0)); return; }
    textureStore(pic, p, vec4f(to_srgb(to_lin(c) * k.rgb), 1.0));
}
