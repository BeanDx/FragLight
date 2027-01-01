// Light from one surface to another and the dark of corners, half the size. Along lines over the picture the sky around a
// point is split into 32 parts, and every surface on the way covers some of them.
@group(0) @binding(1) var nrm: texture_2d<f32>;
@group(0) @binding(2) var zt: texture_2d<f32>;
@group(0) @binding(3) var hdr: texture_2d<f32>;
@group(0) @binding(4) var out: texture_storage_2d<rgba16float, write>;
@group(0) @binding(5) var samp: sampler;
const SLICES = 4;
const STEPS = 10;
fn view(uv: vec2f, z: f32) -> vec3f {
    let n = vec2f(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    return vec3f(n.x * u.fwd.w * z, n.y * u.right.w * z, -z);
}
fn zat(uv: vec2f) -> f32 { return textureLoad(zt, clamp(vec2i(uv * u.size.xy), vec2i(0), vec2i(u.size.xy) - 1), 0).r; }
fn fast_acos(x: f32) -> f32 { let a = abs(x); let r = (-0.156583 * a + 1.570796) * sqrt(max(1.0 - a, 0.0)); return select(PI - r, r, x >= 0.0); }
fn sector(lo: f32, hi: f32) -> u32 {
    let a = u32(floor(clamp(lo, 0.0, 1.0) * 32.0));
    let n = u32(ceil(max(clamp(hi, 0.0, 1.0) - clamp(lo, 0.0, 1.0), 0.0) * 32.0));
    if n == 0u || a >= 32u { return 0u; }
    return select((1u << n) - 1u, 0xffffffffu, n >= 32u) << a;
}
@compute @workgroup_size(8, 8) fn main(@builtin(global_invocation_id) g: vec3u) {
    let p = vec2i(g.xy);
    let full = p * 2;
    let uv = (vec2f(full) + 1.0) * u.size.zw;
    let gn = textureLoad(nrm, full, 0);
    let z = textureLoad(zt, full, 0).r;
    if gn.w == 0.0 || gn.w == 3.0 { textureStore(out, p, vec4f(0.0, 0.0, 0.0, 1.0)); return; }
    let n = vec3f(dot(gn.xyz, u.right.xyz), dot(gn.xyz, u.up.xyz), -dot(gn.xyz, u.fwd.xyz));
    let at = view(uv, z * 0.998);
    let v = normalize(-at);
    let r = 150.0;
    let px = clamp(r / (z * u.fwd.w * 2.0), 0.01, 0.28); // part of the width
    let j = hash(vec2f(p));
    let j2 = hash(vec2f(p) + 37.0);
    var vis = 0.0; var col = vec3f(0.0);
    for (var s = 0; s < SLICES; s += 1) {
        let a = (f32(s) + j) * PI / f32(SLICES);
        let om = vec2f(cos(a), sin(a));
        let dir = vec3f(om.x, om.y, 0.0);
        let od = dir - dot(dir, v) * v;
        let axis = normalize(cross(dir, v));
        let pn = n - axis * dot(n, axis);
        let pl = max(length(pn), 1e-4);
        let sgn = sign(dot(od, pn));
        let na = sgn * fast_acos(clamp(dot(pn, v) / pl, -1.0, 1.0));
        var bits = 0u;
        for (var side = -1.0; side <= 1.0; side += 2.0) {
            for (var i = 0; i < STEPS; i += 1) {
                let t = (f32(i) + j2 + 0.15) / f32(STEPS);
                let suv = uv + side * vec2f(om.x, -om.y * u.size.x * u.size.w) * px * t * t;
                if any(suv < vec2f(0.0)) || any(suv > vec2f(1.0)) { break; }
                let sz = zat(suv);
                if sz > 50000.0 || sz < 20.0 { continue; }
                let d = view(suv, sz) - at;
                let l = length(d);
                let thick = 14.0 + 0.05 * sz;
                let dn = d / max(l, 1e-3);
                let db = normalize(d - v * thick);
                var fb = vec2f(fast_acos(dot(dn, v)), fast_acos(dot(db, v)));
                fb = clamp((side * fb - na + PI * 0.5) / PI, vec2f(0.0), vec2f(1.0));
                let fade = 1.0 - smoothstep(r * 0.6, r * 1.6, l);
                if fade <= 0.0 { continue; }
                let b = sector(min(fb.x, fb.y), max(fb.x, fb.y));
                let fresh = f32(countOneBits(b & ~bits)) / 32.0;
                if fresh > 0.0 {
                    let sn = textureLoad(nrm, clamp(vec2i(suv * u.size.xy), vec2i(0), vec2i(u.size.xy) - 1), 0).xyz;
                    let back = vec3f(dot(sn, u.right.xyz), dot(sn, u.up.xyz), -dot(sn, u.fwd.xyz));
                    let li = min(textureSampleLevel(hdr, samp, suv, 0.0).rgb, vec3f(6.0));
                    col += fresh * li * clamp(dot(n, dn), 0.0, 1.0) * clamp(dot(back, -dn) + 0.1, 0.0, 1.0) * fade;
                }
                if hash(vec2f(p) + f32(i * 7 + s * 3)) < fade { bits |= b; }
            }
        }
        vis += 1.0 - f32(countOneBits(bits)) / 32.0;
    }
    textureStore(out, p, vec4f(col / f32(SLICES), vis / f32(SLICES)));
}
