// Smoke and dust: things in the recorded depth without any small details. They have light of their own, and the map
// behind and below them mustn't show through as light and shadow. Half the size, 1 = smoke.
@group(0) @binding(1) var nrm: texture_2d<f32>;
@group(0) @binding(2) var pic: texture_2d<f32>;
@group(0) @binding(3) var src: texture_2d<f32>;
@group(0) @binding(4) var out: texture_storage_2d<rgba16float, write>;
@group(0) @binding(5) var zt: texture_2d<f32>;
@group(0) @binding(20) var<storage, read> L: array<vec4f>;
override WIDE: bool = true;
// a plain wall beside a smoke isn't smoke: the demo says how far it goes
fn inside(p: vec2i) -> f32 {
    let v = ray((vec2f(p) + 0.5) * u.size.zw); let far = length(v) * textureLoad(zt, p, 0).r; let dir = normalize(v); var near = 0.0;
    for (var k = 0; k < i32(u.d.y); k += 1) {
        let b = L[128 + k]; let o = b.xyz - u.pos.xyz; let m = clamp(dot(o, dir), 0.0, far);
        near = max(near, 1.0 - smoothstep(1.0, 1.25, length(o - dir * m) / b.w));
    }
    return near;
}
fn flat(p: vec2i) -> f32 {
    let hi = vec2i(u.size.xy) - 1;
    var m = 0.0; var q = 0.0;
    for (var y = -2; y <= 2; y += 1) { for (var x = -2; x <= 2; x += 1) {
        let l = lum(textureLoad(pic, clamp(p + vec2i(x, y) * 2, vec2i(0), hi), 0).rgb);
        m += l; q += l * l;
    } }
    m /= 25.0;
    return 1.0 - smoothstep(0.011, 0.030, sqrt(max(q / 25.0 - m * m, 0.0)));
}
@compute @workgroup_size(8, 8) fn find(@builtin(global_invocation_id) g: vec3u) {
    let p = vec2i(g.xy);
    let k = textureLoad(nrm, p * 2, 0).w;
    let f = flat(p * 2);
    // the first time only things, then also the map right next to smoke
    let near = textureLoad(src, p, 0).r;
    let solid = f32(k > 1.5 && k < 2.5) * max(u.f.x, inside(p * 2)); // the cloth of a player is as plain as smoke
    let v = select(max(solid, f32(k > 0.5 && k <= 1.5) * smoothstep(0.06, 0.30, near) * max(inside(p * 2), smoothstep(0.5, 0.8, textureLoad(nrm, p * 2, 0).z))) * f * smoothstep(0.04, 0.20, near), solid * f, WIDE);
    textureStore(out, p, vec4f(v));
}
override DX: i32 = 1;
override DY: i32 = 0;
override R: i32 = 24;
override WAY: i32 = 1;
@compute @workgroup_size(8, 8) fn blur(@builtin(global_invocation_id) g: vec3u) {
    let p = vec2i(g.xy);
    let hi = vec2i(textureDimensions(src)) - 1;
    var s = 0.0; var w = 0.0;
    for (var i = -R; i <= R; i += 1) {
        let t = f32(i) / f32(R);
        let k = exp(-t * t * 3.5);
        s += textureLoad(src, clamp(p + vec2i(DX, DY) * i * WAY, vec2i(0), hi), 0).r * k; w += k;
    }
    textureStore(out, p, vec4f(s / w));
}
