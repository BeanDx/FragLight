@group(0) @binding(1) var src: texture_2d<f32>;
@group(0) @binding(2) var add: texture_2d<f32>;
@group(0) @binding(3) var out: texture_storage_2d<rgba16float, write>;
@group(0) @binding(4) var samp: sampler;
override FIRST: bool = false;
@compute @workgroup_size(8, 8) fn down(@builtin(global_invocation_id) g: vec3u) {
    let sz = vec2f(textureDimensions(out));
    let t = 1.0 / vec2f(textureDimensions(src));
    let uv = (vec2f(g.xy) + 0.5) / sz;
    var c = vec3f(0.0); var w = 0.0;
    for (var y = -1; y <= 1; y += 1) { for (var x = -1; x <= 1; x += 1) {
        let s = textureSampleLevel(src, samp, uv + vec2f(f32(x), f32(y)) * t * 1.5, 0.0).rgb;
        // single bright points don't flicker
        let k = (2.0 - f32(abs(x))) * (2.0 - f32(abs(y))) * select(1.0, 1.0 / (1.0 + max(s.r, max(s.g, s.b))), FIRST);
        c += s * k; w += k;
    } }
    c /= w;
    if FIRST { c *= smoothstep(0.9, 2.6, max(c.r, max(c.g, c.b))); }
    textureStore(out, vec2i(g.xy), vec4f(c, 1.0) + 0.0 * textureLoad(add, vec2i(0), 0));
}
@compute @workgroup_size(8, 8) fn upw(@builtin(global_invocation_id) g: vec3u) {
    let sz = vec2f(textureDimensions(out));
    let t = 1.0 / vec2f(textureDimensions(src));
    let uv = (vec2f(g.xy) + 0.5) / sz;
    var c = vec3f(0.0);
    for (var y = -1; y <= 1; y += 1) { for (var x = -1; x <= 1; x += 1) {
        c += textureSampleLevel(src, samp, uv + vec2f(f32(x), f32(y)) * t, 0.0).rgb * (2.0 - f32(abs(x))) * (2.0 - f32(abs(y))) / 16.0;
    } }
    textureStore(out, vec2i(g.xy), vec4f(c * 0.85 + textureLoad(add, vec2i(g.xy), 0).rgb, 1.0));
}
