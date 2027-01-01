// Puts the reflection on the floor; on damp stone it is smoothed, on water it stays sharp
@group(0) @binding(1) var src: texture_2d<f32>;
@group(0) @binding(2) var refl: texture_2d<f32>;
@group(0) @binding(3) var what: texture_2d<f32>;
@group(0) @binding(4) var zt: texture_2d<f32>;
@group(0) @binding(5) var out: texture_storage_2d<rgba16float, write>;
// every ray went its own way: wide, a few far points
@compute @workgroup_size(8, 8) fn soften(@builtin(global_invocation_id) g: vec3u) {
    let p = vec2i(g.xy);
    if any(vec2f(g.xy) >= u.size.xy) { return; }
    let w = textureLoad(what, p, 0);
    let me = textureLoad(refl, p, 0);
    if w.x <= 0.0 { textureStore(out, p, vec4f(0.0)); return; }
    let z = textureLoad(zt, p, 0).r;
    var s = vec4f(me.rgb, me.a / w.x); var k = 1.0;
    let by = w.z * clamp(9000.0 / z, 9.0, 30.0) * u.size.y / 960.0;
    if by > 0.3 {
        for (var i = 0; i < 28; i += 1) {
            let a = f32(i) * 2.399963 + hash(vec2f(p)) * 6.283; let d = sqrt((f32(i) + 0.5) / 28.0) * by;
            let q = clamp(p + vec2i(round(vec2f(cos(a), sin(a) * 1.6) * d)), vec2i(0), vec2i(u.size.xy) - 1);
            let o = textureLoad(refl, q, 0); let ow = textureLoad(what, q, 0);
            let t = f32(ow.x > 0.0) * exp(-abs(textureLoad(zt, q, 0).r - z) / (0.04 * z + 2.0)) * exp(-abs(ow.z - w.z) * 12.0);
            s += vec4f(min(o.rgb, vec3f(6.0)), o.a / max(ow.x, 1e-3)) * t; k += t;
        }
    }
    textureStore(out, p, s / k);
}
// then all the near ones, or the dots of the noise would stay in a picture that isn't blurred by motion
@compute @workgroup_size(8, 8) fn main(@builtin(global_invocation_id) g: vec3u) {
    let p = vec2i(g.xy);
    if any(vec2f(g.xy) >= u.size.xy) { return; }
    var h = textureLoad(src, p, 0).rgb;
    let w = textureLoad(what, p, 0);
    if w.x > 0.0 {
        let me = textureLoad(refl, p, 0);
        let z = textureLoad(zt, p, 0).r;
        let wide = smoothstep(0.0, 0.05, w.z);
        var s = me; var k = 1.0;
        var lo = vec4f(1e9); var hi = vec4f(-1e9);
        for (var y = -2; y <= 2; y += 1) { for (var x = -2; x <= 2; x += 1) {
            if x == 0 && y == 0 { continue; }
            let q = clamp(p + vec2i(x, y), vec2i(0), vec2i(u.size.xy) - 1);
            let o = textureLoad(refl, q, 0); let ow = textureLoad(what, q, 0);
            if ow.x <= 0.0 { continue; }
            let t = exp(-abs(textureLoad(zt, q, 0).r - z) / (0.04 * z + 2.0)) * exp(-abs(ow.z - w.z) * 30.0);
            s += o * t * wide; k += t * wide;
            if abs(x) + abs(y) == 1 { lo = min(lo, o); hi = max(hi, o); }
        } }
        s /= k;
        // a lone dot on water is a ray that went wrong
        if lo.x <= hi.x { s = mix(clamp(s, lo, hi), s, wide); }
        // wet stone is darker and its colour deeper
        let l = lum(h);
        let deep = max(mix(vec3f(l), h, 0.86), vec3f(0.0)) * mix(0.60, 0.42, w.y);
        h = mix(mix(h, deep, w.x), s.rgb, s.a * w.x);
    }
    textureStore(out, p, vec4f(h, 1.0));
}
