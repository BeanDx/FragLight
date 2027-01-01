// Light in the air, half the size: along the way from the camera the sun is asked at every step whether it gets there.
@group(0) @binding(1) var nrm: texture_2d<f32>;
@group(0) @binding(2) var zt: texture_2d<f32>;
@group(0) @binding(3) var shadow_t: texture_depth_2d;
@group(0) @binding(4) var shadow_s: sampler_comparison;
@group(0) @binding(5) var noise_t: texture_3d<f32>;
@group(0) @binding(6) var samp: sampler;
@group(0) @binding(7) var out: texture_storage_2d<rgba16float, write>;
@group(0) @binding(8) var out_sky: texture_storage_2d<rgba16float, write>;
const STEPS = 56;
fn hg(c: f32, k: f32) -> f32 { return (1.0 - k * k) / (4.0 * PI * pow(1.0 + k * k - 2.0 * k * c, 1.5)); }

// ---- clouds: a layer above the map
const LOW = 26000.0;
const HIGH = 40000.0;
fn cloud(p: vec3f, fine: bool) -> f32 {
    let h = (p.z - LOW) / (HIGH - LOW);
    if h < 0.0 || h > 1.0 { return 0.0; }
    let q = p + vec3f(u.pos.w * 90.0, u.pos.w * 40.0, 0.0);
    let big = textureSampleLevel(noise_t, samp, q / 92000.0 + vec3f(0.13, 0.41, 0.2), 0.0).r;
    let mid = textureSampleLevel(noise_t, samp, q / 31000.0, 0.0).g;
    var d = big * 0.72 + mid * 0.28;
    let shape = smoothstep(0.0, 0.12, h) * (1.0 - smoothstep(0.35, 1.0, h));
    d = d - mix(0.72, 0.50, shape) ;
    if d <= 0.0 { return 0.0; }
    if fine {
        let small = textureSampleLevel(noise_t, samp, q / 11000.0, 0.0).g * 0.6 + textureSampleLevel(noise_t, samp, q / 4100.0, 0.0).g * 0.4;
        d -= (1.0 - small) * 0.16 - 0.03;
    }
    return clamp(d * 11.0, 0.0, 1.0);
}
fn clouds(dir: vec3f, j: f32) -> vec4f {
    if dir.z < 0.03 { return vec4f(0.0, 0.0, 0.0, 1.0); }
    let a = LOW / dir.z; let b = min(HIGH / dir.z, a + 60000.0);
    let st = (b - a) / 40.0;
    var tr = 1.0; var c = vec3f(0.0);
    let mu = dot(dir, u.sun.xyz);
    let ph = mix(hg(mu, 0.75), hg(mu, -0.2), 0.45) * 4.0 * PI;
    for (var i = 0; i < 40; i += 1) {
        let p = dir * (a + (f32(i) + j) * st);
        let d = cloud(p, true);
        if d > 0.0 {
            var od = 0.0;
            for (var k = 1; k <= 5; k += 1) { od += cloud(p + u.sun.xyz * f32(k * k) * 420.0, false) * f32(2 * k - 1); }
            let h = (p.z - LOW) / (HIGH - LOW);
            // light that bounced inside many times keeps a cloud white
            let sun = (exp(-od * 0.55) + 0.45 * exp(-od * 0.14)) * (0.55 + 0.45 * ph) * (1.0 - 0.6 * exp(-d * 5.0));
            let amb = mix(vec3f(0.42, 0.53, 0.70), vec3f(0.72, 0.84, 1.0), h);
            let e = 1.0 - exp(-d * st * 0.0011);
            c += tr * e * (u.sun_col.rgb * sun * 2.1 + amb * 0.62);
            tr *= 1.0 - e;
            if tr < 0.01 { break; }
        }
    }
    // far ones sink into the air
    let fade = smoothstep(0.03, 0.17, dir.z);
    return vec4f(c * fade, mix(1.0, tr, fade));
}

@compute @workgroup_size(8, 8) fn main(@builtin(global_invocation_id) g: vec3u) {
    let p = vec2i(g.xy);
    let full = p * 2;
    let uv = (vec2f(full) + 1.0) * u.size.zw;
    let z = textureLoad(zt, full, 0).r;
    let kind = textureLoad(nrm, full, 0).w;
    let v = ray(uv);
    let dir = normalize(v);
    let j = hash(vec2f(p));
    let end = min(z * length(v), 3600.0);
    let mu = dot(dir, u.sun.xyz);
    let ph = (hg(mu, 0.72) * 0.55 + hg(mu, 0.15) * 0.45) * 4.0 * PI;
    var lit = 0.0; var t0 = 0.0;
    for (var i = 0; i < STEPS; i += 1) {
        // short steps near the camera
        let f = (f32(i) + 1.0) / f32(STEPS);
        let t1 = end * f * f * (0.35 + 0.65 * f);
        let t = mix(t0, t1, j);
        let at = u.pos.xyz + dir * t;
        let q = u.sun_vp * vec4f(at, 1.0);
        var s = textureSampleCompareLevel(shadow_t, shadow_s, vec2f(q.x * 0.5 + 0.5, 0.5 - q.y * 0.5), q.z);
        if s > 0.0 {
            for (var k = 0; k < i32(u.d.y); k += 1) {
                let b = L[128 + k]; let o = b.xyz - at; let m = dot(o, u.sun.xyz);
                let far = sqrt(max(dot(o, o) - m * m, 0.0)) / b.w;
                s *= 1.0 - 0.9 * u.e.x * (1.0 - smoothstep(0.55, 1.1, far)) * smoothstep(-b.w, b.w * 0.5, m);
            }
            let w = at + vec3f(u.pos.w * 7.0, u.pos.w * 4.0, -u.pos.w * 2.0);
            let dust = textureSampleLevel(noise_t, samp, w / 620.0, 0.0).g * 0.6 + textureSampleLevel(noise_t, samp, w / 170.0, 0.0).g * 0.4;
            lit += s * (t1 - t0) * mix(1.0, smoothstep(0.25, 0.75, dust) * 2.0, 0.55) * exp(-t * 0.00022);
        }
        t0 = t1;
    }
    var glow = vec3f(0.0);
    for (var i = 0; i < i32(u.d.x); i += 1) {
        let c = L[i * 4]; let g = L[i * 4 + 3].z;
        if g <= 0.0 { continue; }
        // the part of the way inside its reach, more steps where it is closest
        let o = c.xyz - u.pos.xyz; let m = dot(o, dir); let h2 = max(dot(o, o) - m * m, 0.0);
        let r = min(c.w, 420.0);
        if h2 > r * r { continue; }
        let hh = sqrt(h2) + 6.0;
        let lo = atan2(-min(m, r), hh); let hi = atan2(min(end, m + r) - m, hh);
        if hi <= lo { continue; }
        var sum = 0.0;
        for (var k = 0; k < 8; k += 1) {
            let an = mix(lo, hi, (f32(k) + j) / 8.0);
            let at = u.pos.xyz + dir * (m + hh * tan(an));
            let d2 = dot(at - c.xyz, at - c.xyz);
            let e = lreach(i, at);
            if e > 0.0 { sum += e * (d2 + 36.0) * lshade(i, at, vec2f(0.0)); }
        }
        glow += L[i * 4 + 1].rgb * sum / 8.0 * (hi - lo) / hh * g;
    }
    textureStore(out, p, vec4f(u.sun_col.rgb * lit * ph * 0.00008 + glow * u.e.y * 0.0006, end));
    var sky = vec4f(0.0, 0.0, 0.0, 1.0);
    if kind == 0.0 && u.c.x > 0.0 { sky = clouds(dir, j); }
    textureStore(out_sky, p, sky);
}
// the whole sky above, for puddles: straight up in the middle, the horizon on the edge
@compute @workgroup_size(8, 8) fn dome(@builtin(global_invocation_id) g: vec3u) {
    let q = (vec2f(g.xy) + 0.5) / vec2f(textureDimensions(out_sky)) * 2.0 - 1.0;
    let r2 = dot(q, q);
    if r2 > 1.1 { textureStore(out_sky, vec2i(g.xy), vec4f(0.6, 0.72, 0.85, 1.0)); return; }
    let dir = normalize(vec3f(2.0 * q, max(1.0 - r2, 0.02)));
    let s = clouds(dir, hash(vec2f(g.xy)));
    let base = mix(vec3f(0.62, 0.76, 0.92), vec3f(0.16, 0.33, 0.66), sqrt(dir.z));
    textureStore(out_sky, vec2i(g.xy), vec4f(base * s.a + s.rgb * 0.95, 1.0));
}
