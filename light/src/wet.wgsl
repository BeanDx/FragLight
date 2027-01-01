// After the rain: dark damp stone, puddles in the low places, and what is seen in them.
@group(0) @binding(1) var nrm: texture_2d<f32>;
@group(0) @binding(2) var zt: texture_2d<f32>;
@group(0) @binding(3) var hdr: texture_2d<f32>;
@group(0) @binding(4) var pic: texture_2d<f32>;
@group(0) @binding(5) var samp: sampler;
@group(0) @binding(6) var smoke: texture_2d<f32>;
@group(0) @binding(7) var sunv: texture_2d<f32>;
@group(0) @binding(8) var rain_t: texture_depth_2d;
@group(0) @binding(9) var cmp: sampler_comparison;
@group(0) @binding(10) var noise_t: texture_3d<f32>;
@group(0) @binding(11) var wrap: sampler;
@group(0) @binding(12) var mir: texture_2d<f32>;
@group(0) @binding(13) var dome: texture_2d<f32>;
@group(0) @binding(14) var out: texture_storage_2d<rgba16float, write>;  // what is seen in the floor, w = how much of it
@group(0) @binding(15) var out2: texture_storage_2d<rgba16float, write>; // damp, puddle, roughness

@group(0) @binding(16) var apart: texture_2d<f32>;

fn open_sky(p: vec3f, r: f32) -> f32 {
    let q = u.rain_vp * vec4f(p, 1.0);
    let uv = vec2f(q.x * 0.5 + 0.5, 0.5 - q.y * 0.5);
    let t = r * u.rain_vp[0].x * 0.5;
    var s = 0.0;
    for (var i = 0; i < 8; i += 1) { let a = f32(i) * 2.399963; s += textureSampleCompareLevel(rain_t, cmp, uv + vec2f(cos(a), sin(a)) * sqrt((f32(i) + 0.5) / 8.0) * t, q.z); }
    return s / 8.0;
}
fn n3(p: vec2f, s: f32, l: f32) -> vec2f { return textureSampleLevel(noise_t, wrap, vec3f(p / s, l), 0.0).bg; }
fn sky(d: vec3f) -> vec3f {
    let z = max(d.z, 0.0);
    return textureSampleLevel(dome, samp, d.xy / (1.0 + z) * 0.5 + 0.5, 0.0).rgb;
}
fn zat(uv: vec2f) -> f32 {
    let z = textureLoad(zt, clamp(vec2i(uv * u.size.xy), vec2i(0), vec2i(u.size.xy) - 1), 0).r;
    return select(z, 90000.0, z < 21.0); // the weapon is not in the world
}
fn place(w: vec3f) -> vec3f {
    let d = w - u.pos.xyz; let z = dot(d, u.fwd.xyz);
    return vec3f(dot(d, u.right.xyz) / (z * u.fwd.w) * 0.5 + 0.5, 0.5 - dot(d, u.up.xyz) / (z * u.right.w) * 0.5, z);
}
// neither the screen nor the mirror has it: the map from above says whether a house is in the way of the sky
fn beyond(at: vec3f, r: vec3f, uv: vec2f) -> vec3f {
    let size = vec2f(textureDimensions(rain_t));
    var t = 10.0; var way = 0.0;
    for (var i = 0; i < 28; i += 1) {
        let q = u.rain_vp * vec4f(at + r * t, 1.0);
        let m = vec2f(q.x * 0.5 + 0.5, 0.5 - q.y * 0.5);
        if any(m < vec2f(0.0)) || any(m > vec2f(1.0)) { break; }
        if textureLoad(rain_t, vec2i(m * size), 0) < q.z { way = 1.0; break; }
        t *= 1.25;
    }
    let s = sky(r);
    if way == 0.0 { return s; }
    let c = textureSampleLevel(mir, samp, clamp(uv, vec2f(0.02), vec2f(0.98)), 0.0);
    return select(vec3f(0.30, 0.26, 0.21), c.rgb, c.w > 0.0) * 0.8;
}
// the map in the mirror; from other floors than the one under the camera the way is found in a few steps
fn mirror(at: vec3f, r: vec3f) -> vec3f {
    var t = 700.0; var c = vec4f(0.0);
    for (var i = 0; i < 4; i += 1) {
        let q = u.mir_vp * vec4f(at + r * t, 1.0);
        if q.w <= 0.0 { return sky(r); }
        let uv = vec2f(q.x / q.w * 0.5 + 0.5, 0.5 - q.y / q.w * 0.5);
        if any(uv < vec2f(0.0)) || any(uv > vec2f(1.0)) { return beyond(at, r, uv); }
        c = textureSampleLevel(mir, samp, uv, 0.0);
        let hit = textureLoad(mir, vec2i(uv * vec2f(textureDimensions(mir))), 0).w;
        if hit <= 0.0 { return beyond(at, r, uv); }
        let d = normalize(ray((uv - 0.5) * WIDE_MIR + 0.5));
        let there = vec3f(u.pos.xy, 2.0 * u.d.w - u.pos.z) + vec3f(d.xy, -d.z) * hit;
        if there.z < at.z + 2.0 { return beyond(at, r, uv); }
        t = max(dot(there - at, r), 5.0);
    }
    return c.rgb;
}
fn look(at: vec3f, r: vec3f, j: f32) -> vec3f {
    let fall = mirror(at, r);
    var t0 = 0.0; var t = 4.0;
    for (var i = 0; i < 44; i += 1) {
        t = t0 + (3.0 + t0 * 0.13) * (0.7 + 0.6 * j);
        let s = place(at + r * t);
        if s.z < 2.0 || any(s.xy < vec2f(0.0)) || any(s.xy > vec2f(1.0)) { return fall; }
        let z = zat(s.xy);
        if z < s.z - 0.5 {
            if s.z - z > 26.0 + (t - t0) * 1.5 + 0.03 * z { t0 = t; continue; } // passes behind a thing
            var a = t0; var b = t;
            for (var k = 0; k < 5; k += 1) { let m = (a + b) * 0.5; let q = place(at + r * m); if zat(q.xy) < q.z - 0.3 { b = m; } else { a = m; } }
            let q = place(at + r * b).xy;
            let e = min(min(q.x, 1.0 - q.x) * 8.0, min(q.y, 1.0 - q.y) * 8.0);
            return mix(fall, min(textureSampleLevel(hdr, samp, q, 0.0).rgb, vec3f(14.0)), clamp(e, 0.0, 1.0));
        }
        t0 = t;
        if t > 5000.0 { break; }
    }
    return fall;
}
@compute @workgroup_size(8, 8) fn main(@builtin(global_invocation_id) g: vec3u) {
    let p = vec2i(g.xy);
    if any(vec2f(g.xy) >= u.size.xy) { return; }
    var o = vec4f(0.0); var w = vec4f(0.0);
    let n = textureLoad(nrm, p, 0);
    if n.w > 0.5 && n.w < 1.5 {
        let uv = (vec2f(p) + 0.5) * u.size.zw;
        let z = textureLoad(zt, p, 0).r;
        let at = world(uv, z);
        // nothing shines through the black smoke of a fire
        // who lies on the floor is nearer than the floor: how high that is above it
        let dark = 1.0 - smoothstep(0.01, 0.06, lum(to_lin(textureLoad(pic, p, 0).rgb)));
        let off = textureLoad(apart, p, 0); let slope = abs(dot(ray(uv), n.xyz));
        // half a step of the recorded depth is no height, until enough frames have gone into the average
        let high = (-off.x - 4.5 * mix(1.0, 0.1, smoothstep(6.0, 40.0, off.z))) * slope;
        let free = (1.0 - smoothstep(1.0, 1.8, high + dark * 0.6)) * (1.0 - smoothstep(1.0, 1.4, n.w)) * max(1.0 - u.e.z, smoothstep(0.002, 0.018, lum(to_lin(textureSampleLevel(pic, samp, uv, 0.0).rgb)))) * (1.0 - smoothstep(0.0, 0.6, textureSampleLevel(smoke, samp, uv, 0.0).r));
        let up = smoothstep(0.55, 0.85, n.z);
        if up > 0.0 && free > 0.0 {
            let l = lum(to_lin(textureLoad(pic, p, 0).rgb));
            let damp = up * open_sky(at + vec3f(0.0, 0.0, 6.0), 26.0);
            // water stays on flat ground that has no edge near, in the low stones first
            var basin = smoothstep(0.985, 0.997, n.z) * damp;
            if basin > 0.0 { basin *= 1.0 - smoothstep(0.1, 0.6, open_sky(at + vec3f(0.0, 0.0, -14.0), 46.0)); }
            let big = n3(at.xy, 2300.0, 0.37); let mid = n3(at.xy + 91.0, 620.0, 0.71);
            let level = big.x * 0.55 + mid.x * 0.35 + mid.y * 0.10 - clamp(l, 0.0, 0.6) * 0.10;
            let pud = basin * smoothstep(0.440, 0.470, level);
            let v = normalize(ray(uv));
            let rough = mix(0.24, 0.0, pud);
            // tiny waves on water, the grain of stone beside it
            let wave = (n3(at.xy + u.pos.w * 9.0, 97.0, u.pos.w * 0.05) - 0.5) * 0.010;
            let j = vec2f(hash(vec2f(p)), hash(vec2f(p) + 51.0));
            let stone = (sqrt(j.x) * vec2f(cos(j.y * 6.283), sin(j.y * 6.283))) * rough * 0.45;
            var m = normalize(mix(n.xyz, vec3f(0.0, 0.0, 1.0), pud) + vec3f(wave * pud + stone, 0.0));
            var r = reflect(v, m);
            r.z = max(r.z, 0.01); r = normalize(r);
            let c = clamp(-dot(v, m), 0.0, 1.0);
            let f = mix((0.05 + 0.85 * pow(1.0 - c, 3.8)) * 0.75, 0.05 + 0.95 * pow(1.0 - c, 3.6), pud);
            var col = look(at + vec3f(0.0, 0.0, 0.6), r, hash(vec2f(p) + 17.0));
            // the sun itself
            let sun = textureLoad(sunv, p, 0).g;
            let hv = normalize(u.sun.xyz - v); let a2 = mix(0.05, 0.0009, pud);
            let nh = max(dot(mix(n.xyz, vec3f(0.0, 0.0, 1.0), pud), hv), 0.0); let dd = nh * nh * (a2 - 1.0) + 1.0;
            col += u.sun_col.rgb * sun * min(a2 / (PI * dd * dd) * 0.5, 18.0);
            o = vec4f(col, f * damp * free);
            w = vec4f(damp * free, pud * free, rough, 0.0);
        }
    }
    textureStore(out, p, o);
    textureStore(out2, p, w);
}
