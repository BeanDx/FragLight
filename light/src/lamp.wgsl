// Lights that aren't the sun: fire, blasts, shots, lamps. Four numbers each: where + reach, colour + size,
// which way + cosine of the outer angle, shadow number + cosine of the inner angle + glow in the air.
// After them, from 128 on: clouds of smoke, where + radius.
@group(0) @binding(20) var<storage, read> L: array<vec4f>;
@group(0) @binding(21) var lsh: texture_depth_2d_array;
@group(0) @binding(22) var lcmp: sampler_comparison;
const LNEAR = 12.0;
const LFAR = 3000.0;
fn lshade(i: i32, p: vec3f, off: vec2f) -> f32 {
    let slot = i32(L[i * 4 + 3].x);
    if slot < 0 { return 1.0; }
    let d = p - L[i * 4].xyz; let a = abs(d);
    var f: i32; var t: vec2f; var w: f32;
    if a.x >= a.y && a.x >= a.z { f = select(1, 0, d.x > 0.0); t = d.yz; w = a.x; }
    else if a.y >= a.z { f = select(3, 2, d.y > 0.0); t = d.zx; w = a.y; }
    else { f = select(5, 4, d.z > 0.0); t = d.xy; w = a.z; }
    if w < LNEAR + 1.0 { return 1.0; }
    let k = w - 2.0 - w * 0.012;
    let z = LFAR / (LFAR - LNEAR) * (1.0 - LNEAR / max(k, LNEAR));
    let q = (t + off) / w;
    return textureSampleCompareLevel(lsh, lcmp, vec2f(q.x, -q.y) * 0.5 + 0.5, slot * 6 + f, z);
}
// light that comes to a point, without the slope of the surface; the way to it goes back in w
fn lreach(i: i32, p: vec3f) -> f32 {
    let at = L[i * 4]; let s = L[i * 4 + 1].w; let d = at.xyz - p; let q = dot(d, d);
    let r2 = at.w * at.w;
    if q >= r2 { return 0.0; }
    let w = 1.0 - q * q / (r2 * r2);
    let dir = L[i * 4 + 2];
    var c = 1.0;
    if dir.w > -1.5 { c = smoothstep(dir.w, L[i * 4 + 3].y, dot(dir.xyz, -d) / sqrt(q + 1.0)); }
    return w * w * c / (q + s * s);
}
// a wall at a lamp is as orange as fire is: fire is only where the demo has one
fn burning(at: vec3f) -> f32 {
    let way = at - u.pos.xyz; let far = length(way); let dir = way / max(far, 1.0); var b = 0.0;
    for (var i = 0; i < i32(u.d.x); i += 1) {
        let r = L[i * 4 + 3].w;
        if r <= 0.0 { continue; }
        let o = L[i * 4].xyz - u.pos.xyz; let m = clamp(dot(o, dir), 0.0, far + 60.0);
        b = max(b, 1.0 - smoothstep(0.7, 1.2, length(o - dir * m) / r));
    }
    return b;
}
