// and goes back the same way: four pixels in a number, the planes one after another
@group(0) @binding(0) var pic: texture_2d<f32>;
@group(0) @binding(1) var<storage, read_write> out: array<u32>;
fn at(p: vec2u) -> vec3f { return textureLoad(pic, p, 0).rgb; }
fn b(v: f32, k: u32) -> u32 { return u32(clamp(v + 0.5, 0.0, 255.0)) << (k * 8u); }
@compute @workgroup_size(16, 8) fn light(@builtin(global_invocation_id) g: vec3u) {
    let d = textureDimensions(pic);
    if g.x * 4u >= d.x || g.y >= d.y { return; }
    var v = 0u;
    for (var k = 0u; k < 4u; k += 1u) { v |= b(16.0 + 219.0 * dot(at(vec2u(g.x * 4u + k, g.y)), vec3f(0.299, 0.587, 0.114)), k); }
    out[g.y * d.x / 4u + g.x] = v;
}
@compute @workgroup_size(16, 8) fn colour(@builtin(global_invocation_id) g: vec3u) {
    let d = textureDimensions(pic);
    if g.x * 8u >= d.x || g.y * 2u >= d.y { return; }
    var cu = 0u; var cv = 0u;
    for (var k = 0u; k < 4u; k += 1u) {
        let p = vec2u(g.x * 8u + k * 2u, g.y * 2u);
        let l = vec2u(max(p.x, 1u) - 1u, p.y);
        let c = (at(l) + 2.0 * at(p) + at(p + vec2u(1u, 0u)) + at(l + vec2u(0u, 1u)) + 2.0 * at(p + vec2u(0u, 1u)) + at(p + 1u)) / 8.0;
        cu |= b(128.0 + 224.0 * dot(c, vec3f(-0.168736, -0.331264, 0.5)), k);
        cv |= b(128.0 + 224.0 * dot(c, vec3f(0.5, -0.418688, -0.081312)), k);
    }
    let n = d.x * d.y / 4u;
    out[n + g.y * d.x / 8u + g.x] = cu;
    out[n + n / 4u + g.y * d.x / 8u + g.x] = cv;
}
