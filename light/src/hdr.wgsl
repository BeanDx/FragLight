// The picture of the game with the range of light it had before it was squeezed into a screen, and the new sun on it.
@group(0) @binding(1) var pic: texture_2d<f32>;
@group(0) @binding(2) var nrm: texture_2d<f32>;
@group(0) @binding(3) var sunv: texture_2d<f32>;
@group(0) @binding(4) var out: texture_storage_2d<rgba16float, write>;
@group(0) @binding(5) var smoke: texture_2d<f32>;
@group(0) @binding(6) var samp: sampler;
@group(0) @binding(7) var zt: texture_2d<f32>;
fn open(c: vec3f) -> vec3f {
    let m = max(c.r, max(c.g, c.b));
    return c / (1.10 - 0.50 * m);
}
@compute @workgroup_size(8, 8) fn main(@builtin(global_invocation_id) g: vec3u) {
    let p = vec2i(g.xy);
    let c = textureLoad(pic, p, 0).rgb;
    var h = open(to_lin(c));
    let n = textureLoad(nrm, p, 0);
    let s = textureLoad(sunv, p, 0).r;
    if n.w > 0.0 {
        // fire and flashes shine by themselves
        // (gold on a skin doesn't)
        let hot = smoothstep(0.75, 0.97, c.r) * smoothstep(0.12, 0.45, c.r - c.b) * f32(n.w < 2.5) * burning(world((vec2f(p) + 0.5) * u.size.zw, textureLoad(zt, p, 0).r));
        // a white wall is white already
        let warm = u.sun_col.rgb * mix(u.a.x, 0.90, smoothstep(0.62, 0.95, max(c.r, max(c.g, c.b))));
        let cool = vec3f(0.95, 0.99, 1.07) * u.a.y;
        let fog = textureSampleLevel(smoke, samp, (vec2f(p) + 0.5) * u.size.zw, 0.0).r;
        let soft = mix(1.0, 0.4, thing(n.w)) * (1.0 - smoothstep(0.0, 0.75, fog)) * select(1.0, 0.0, n.w > 2.5 && s > 0.5);
        let k = mix(vec3f(1.0), mix(cool, warm, s * step(0.001, u.sun_col.g)), soft);
        h *= mix(k, vec3f(1.3), hot);
        if u.d.x > 0.0 && n.w < 2.5 {
            let uv = (vec2f(p) + 0.5) * u.size.zw;
            let at = world(uv, textureLoad(zt, p, 0).r);
            let alb = clamp(to_lin(c) / mix(0.55, 1.0, s), vec3f(0.0), vec3f(0.85)) * (1.0 - hot);
            let cloudy = smoothstep(0.1, 0.75, fog);
            let a = hash(vec2f(p)) * 6.283;
            var e = vec3f(0.0);
            for (var i = 0; i < i32(u.d.x); i += 1) {
                let k = lreach(i, at);
                if k <= 0.0 { continue; }
                let l = L[i * 4].xyz - at; let d = length(l);
                // things have a rough shape only, smoke has none
                let sl = dot(n.xyz, l / max(d, 1.0));
                let lam = mix(mix(max(sl, 0.0), clamp(sl * 0.6 + 0.4, 0.0, 1.0), thing(n.w)), 0.45, cloudy);
                if lam <= 0.0 { continue; }
                var v = 0.0;
                let r = L[i * 4 + 1].w * 0.55 * min(d / 300.0, 1.0);
                for (var j = 0; j < 6; j += 1) {
                    let t = a + f32(j) * 2.399963; let q = sqrt((f32(j) + 0.5) / 6.0) * (r + 1.5);
                    v += lshade(i, at + n.xyz * 2.0 * (1.0 - cloudy), vec2f(cos(t), sin(t)) * q);
                }
                e += L[i * 4 + 1].rgb * k * lam * v / 6.0;
            }
            h += alb * e;
        }
    }
    textureStore(out, p, vec4f(h, 1.0));
}
