// Takes the grain away without going over the edges of things
@group(0) @binding(1) var src: texture_2d<f32>;
@group(0) @binding(2) var nrm: texture_2d<f32>;
@group(0) @binding(3) var zt: texture_2d<f32>;
@group(0) @binding(4) var out: texture_storage_2d<rgba16float, write>;
override STEP: i32 = 1;
override FLAT: bool = false; // air: only the distance counts
@compute @workgroup_size(8, 8) fn main(@builtin(global_invocation_id) g: vec3u) {
    let p = vec2i(g.xy);
    let hi = vec2i(textureDimensions(src)) - 1;
    let n = textureLoad(nrm, p * 2, 0);
    let z = textureLoad(zt, p * 2, 0).r;
    var s = vec4f(0.0); var w = 0.0;
    for (var y = -2; y <= 2; y += 1) { for (var x = -2; x <= 2; x += 1) {
        let q = clamp(p + vec2i(x, y) * STEP, vec2i(0), hi);
        let qn = textureLoad(nrm, q * 2, 0);
        let qz = textureLoad(zt, q * 2, 0).r;
        let near = exp(-abs(qz - z) / (select(0.018, 0.06, FLAT) * z + 1.0));
        var k = exp(-f32(x * x + y * y) * 0.28) * near;
        if !FLAT { k *= pow(max(dot(n.xyz, qn.xyz), 0.0), 12.0) + 1e-4; }
        s += textureLoad(src, q, 0) * k; w += k;
    } }
    textureStore(out, p, s / max(w, 1e-5));
}
