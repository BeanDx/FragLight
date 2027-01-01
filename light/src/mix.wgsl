// Everything together, still with the full range of light
@group(0) @binding(1) var nrm: texture_2d<f32>;
@group(0) @binding(2) var zt: texture_2d<f32>;
@group(0) @binding(3) var hdr: texture_2d<f32>;
@group(0) @binding(4) var gi: texture_2d<f32>;
@group(0) @binding(5) var air: texture_2d<f32>;
@group(0) @binding(6) var sky: texture_2d<f32>;
@group(0) @binding(7) var pic: texture_2d<f32>;
@group(0) @binding(8) var out: texture_storage_2d<rgba16float, write>;
@group(0) @binding(9) var samp: sampler;
@group(0) @binding(10) var smoke: texture_2d<f32>;
@group(0) @binding(11) var sunv: texture_2d<f32>;
@group(0) @binding(20) var<storage, read> L: array<vec4f>;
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
struct Up { gi: vec4f, air: vec3f }
fn upscale(p: vec2i, z: f32, n: vec4f) -> Up {
    let hi = vec2i(textureDimensions(gi)) - 1;
    let f = (vec2f(p) + 0.5) * 0.5 - 0.5;
    let b = vec2i(floor(f)); let fr = f - floor(f);
    var o: Up; var w = 0.0; var wa = 0.0;
    for (var i = 0; i < 4; i += 1) {
        let d = vec2i(i & 1, i >> 1);
        let q = clamp(b + d, vec2i(0), hi);
        let bl = mix(1.0 - fr.x, fr.x, f32(d.x)) * mix(1.0 - fr.y, fr.y, f32(d.y)) + 0.02;
        let near = exp(-abs(textureLoad(zt, q * 2, 0).r - z) / (0.02 * z + 1.0)) + 1e-4;
        let k = bl * near * (pow(max(dot(textureLoad(nrm, q * 2, 0).xyz, n.xyz), 0.0), 8.0) + 1e-3);
        o.gi += textureLoad(gi, q, 0) * k; w += k;
        o.air += textureLoad(air, q, 0).rgb * bl * near; wa += bl * near;
    }
    o.gi /= w; o.air /= wa;
    return o;
}
@compute @workgroup_size(8, 8) fn main(@builtin(global_invocation_id) g: vec3u) {
    let p = vec2i(g.xy);
    if any(vec2f(g.xy) >= u.size.xy) { return; }
    let uv = (vec2f(p) + 0.5) * u.size.zw;
    let n = textureLoad(nrm, p, 0);
    let z = textureLoad(zt, p, 0).r;
    var h = textureLoad(hdr, p, 0).rgb;
    let dir = normalize(ray(uv));
    let mu = max(dot(dir, u.sun.xyz), 0.0);
    let q = upscale(p, z, n);
    // the picture a little blurred: what is bright or orange here mustn't hang on a single pixel of the recording
    var pc = vec3f(0.0);
    for (var i = 0; i < 16; i += 1) { let a = f32(i) * 2.399963; pc += textureSampleLevel(pic, samp, uv + vec2f(cos(a), sin(a)) * sqrt((f32(i) + 0.5) / 16.0) * 7.0 * u.size.zw, 0.0).rgb / 16.0; }
    let clear = 1.0 - smoothstep(0.0, 0.75, textureSampleLevel(smoke, samp, uv, 0.0).r);
    if n.w > 0.0 {
        let c = textureLoad(pic, p, 0).rgb;
        let hot = smoothstep(0.75, 0.97, c.r) * smoothstep(0.12, 0.45, c.r - c.b) * burning(world(uv, z));
        // dark corners keep the colour of what is around them
        let alb = clamp(to_lin(c) * 1.1, vec3f(0.0), vec3f(0.9));
        let ao = mix(1.0, pow(q.gi.a, 1.25), u.a.z * (1.0 - hot) * clear * mix(1.0, 0.3, thing(n.w)));
        let a2 = max(vec3f(ao), ((ao * (2.0404 * alb - 0.3324) + (-4.7951 * alb + 0.6417)) * ao + (2.7552 * alb + 0.6903)) * ao);
        h = h * a2 + alb * q.gi.rgb * u.a.w * (1.0 - hot) * clear;
    } else {
        let s = textureSampleLevel(sky, samp, uv, 0.0);
        // the sky of the game: deeper up high, the clouds go behind houses that are only painted on it
        let c = textureLoad(pic, p, 0).rgb;
        // over some pixels, the recording is packed in blocks
        var cb = 0.0; var cw = 0.0;
        for (var i = 0; i < 9; i += 1) {
            let o = clamp(p + vec2i(i % 3 - 1, i / 3 - 1) * 4, vec2i(0), vec2i(u.size.xy) - 1);
            if textureLoad(nrm, o, 0).w == 0.0 { let t = textureLoad(pic, o, 0).rgb; cb += t.b - t.r; cw += 1.0; }
        }
        let blue = smoothstep(0.02, 0.12, cb / max(cw, 1.0));
        // and black smoke goes before the clouds
        let bare = smoothstep(0.10, 0.45, lum(pc));
        let deep = mix(vec3f(1.0), vec3f(0.50, 0.70, 0.95), smoothstep(0.0, 0.5, dir.z) * blue);
        h = mix(h, h * deep * 0.55 * s.a + s.rgb * 0.95, blue * bare * u.c.x);
        h += u.sun_col.rgb * (pow(mu, 1800.0) * 20.0 + pow(mu, 90.0) * 0.35) * s.a * blue * bare;
    }
    // smoke: the side to the sun is lighter, and its thin edge shines when the sun is behind it
    var fog = 0.0;
    if clear < 0.95 && u.e.x > 0.0 {
        // only where the demo has a smoke: dark clothes look as plain as smoke does
        let at = world(uv, z); var near = 0.0;
        for (var k = 0; k < i32(u.d.y); k += 1) {
            let b = L[128 + k]; let o = b.xyz - u.pos.xyz; let m = clamp(dot(o, dir), 0.0, length(at - u.pos.xyz));
            near = max(near, 1.0 - smoothstep(1.3, 2.0, length(o - dir * m) / b.w));
        }
        fog = smoothstep(0.08, 0.6, 1.0 - clear) * near;
    }
    if fog > 0.0 && n.w < 2.5 && n.w > 0.0 && u.e.x > 0.0 {
        let to = vec2f(dot(u.sun.xyz, u.right.xyz) / u.fwd.w, -dot(u.sun.xyz, u.up.xyz) / u.right.w) * 0.5;
        var od = 0.0; var sv = 0.0;
        for (var i = 1; i <= 7; i += 1) { od += textureSampleLevel(smoke, samp, uv + to * (f32(i) - 0.5 + hash(vec2f(p)) * 0.5) * 22.0 / z, 0.0).r * f32(all(uv + to * f32(i) * 22.0 / z > vec2f(0.0)));
            let a = f32(i) * 2.399963 + hash(vec2f(p)) * 6.283; let q = vec2i((uv + vec2f(cos(a), sin(a)) * sqrt(f32(i) / 7.0) * 34.0 / z) * u.size.xy);
            sv += textureLoad(sunv, clamp(q, vec2i(0), vec2i(u.size.xy) - 1), 0).g / 7.0; }
        let lit = exp(-od * 0.27) * sv;
        let back = pow(mu, 3.0);
        h *= mix(1.0, mix(0.86, 1.14, lit), fog * u.e.x);
        h += u.sun_col.rgb * lit * fog * (0.12 + 0.5 * back) * u.e.x;
    }
    // air: far things get the colour of the sky, and light shafts on top
    let d = select(z * length(ray(uv)), 5200.0 * (1.0 - smoothstep(0.0, 0.25, dir.z)), n.w == 0.0);
    let haze = 1.0 - exp(-max(d - 250.0, 0.0) * 0.00005 * u.b.y * exp(-max(dir.z, 0.0) * 2.5));
    let hc = mix(vec3f(0.50, 0.68, 0.92), u.sun_col.rgb * 1.5, pow(mu, 5.0) * 0.5 * step(0.001, u.sun_col.g)) * 0.7;
    // black smoke of a fire isn't in the depth, it hides the light behind it
    var seen = mix(0.03, 1.0, smoothstep(0.03, 0.34, lum(pc)));
    seen *= 1.0 - smoothstep(0.06, 0.35, pc.r - pc.b) * burning(world(uv, min(z, 4000.0)));
    h = mix(h, hc, select(haze * seen, 0.0, n.w == 3.0));
    h += q.air * seen * u.b.x * select(1.0, 0.6, n.w == 0.0);
    textureStore(out, p, vec4f(max(h, vec3f(0.0)), 1.0));
}
