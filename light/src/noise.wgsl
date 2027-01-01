// Two kinds of soft noise that repeat without a seam: billows with swirls, and swirls alone
@group(0) @binding(0) var out: texture_storage_3d<rgba8unorm, write>;
const N = 128.0;
fn h3(p: vec3f, per: f32) -> vec3f {
    let q = vec3u(vec3i((p % per + per) % per)) * vec3u(1597334673u, 3812015801u, 2798796415u);
    var k = (q.x ^ q.y ^ q.z) * vec3u(1597334673u, 3812015801u, 2798796415u);
    k ^= k >> vec3u(16u); k *= vec3u(2246822519u, 3266489917u, 668265263u); k ^= k >> vec3u(13u);
    return vec3f(k) / 4294967295.0;
}
fn grad(p: vec3f, per: f32) -> f32 {
    let i = floor(p); let f = p - i; let w = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
    var v = array<f32, 8>();
    for (var k = 0; k < 8; k += 1) { let o = vec3f(f32(k & 1), f32((k >> 1) & 1), f32(k >> 2)); v[k] = dot(h3(i + o, per) * 2.0 - 1.0, f - o); }
    return mix(mix(mix(v[0], v[1], w.x), mix(v[2], v[3], w.x), w.y), mix(mix(v[4], v[5], w.x), mix(v[6], v[7], w.x), w.y), w.z);
}
fn cell(p: vec3f, per: f32) -> f32 {
    let i = floor(p); let f = p - i; var d = 9.0;
    for (var z = -1; z <= 1; z += 1) { for (var y = -1; y <= 1; y += 1) { for (var x = -1; x <= 1; x += 1) {
        let o = vec3f(f32(x), f32(y), f32(z)); let q = o + h3(i + o, per) - f; d = min(d, dot(q, q));
    } } }
    return 1.0 - sqrt(d);
}
@compute @workgroup_size(4, 4, 4) fn main(@builtin(global_invocation_id) g: vec3u) {
    let p = (vec3f(g) + 0.5) / N;
    var a = 0.0; var b = 0.0; var k = 0.5; var s = 4.0;
    for (var i = 0; i < 5; i += 1) { a += grad(p * s, s) * k; b += cell(p * s, s) * k; k *= 0.5; s *= 2.0; }
    let per = clamp(a * 1.1 + 0.5, 0.0, 1.0);
    let wor = clamp(b * 1.15, 0.0, 1.0);
    textureStore(out, vec3i(g), vec4f(clamp(per * 0.55 + wor * 0.45, 0.0, 1.0), clamp(per * 0.5 + wor * 0.5, 0.0, 1.0), per, 1.0));
}
